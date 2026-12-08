//! Limits sign-in attempts, so passwords can't be guessed quickly.
//!
//! Two limits, both checked before any database or password work:
//!
//! - per account: failed attempts within [`WINDOW`];
//! - for the whole server: every attempt within [`BUDGET_WINDOW`], whatever the account and
//!   whether it succeeds. This bounds guessing spread across many accounts, and the password
//!   hashing it costs, without trusting a client address, which a hosting proxy hides.
//!
//! Kept in memory: a restart clears it, which is acceptable for a single server.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

/// Failed attempts allowed per account within [`WINDOW`].
pub const MAX_FAILURES: usize = 10;
pub const WINDOW: Duration = Duration::from_secs(15 * 60);
/// The server-wide budget counts attempts within this window.
pub const BUDGET_WINDOW: Duration = Duration::from_secs(60);
/// Server-wide attempts allowed per [`BUDGET_WINDOW`] unless configured otherwise.
pub const DEFAULT_BUDGET: usize = 60;
/// Above this many tracked accounts, expired entries are dropped.
const PRUNE_ABOVE: usize = 10_000;

/// One sign-in attempt. A pending attempt (still being checked) counts against the limit just
/// like a failed one.
struct Entry {
    id: u64,
    at: Instant,
    pending: bool,
}

/// An attempt taken by [`LoginLimiter::begin_attempt`], to be finished as a failure or success.
#[derive(Clone, Copy, Debug)]
pub struct Attempt(u64);

/// Why an attempt was refused, and how long until one may be tried again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// This account has had too many failed attempts.
    Account(Duration),
    /// The server has had too many attempts across all accounts.
    Busy(Duration),
}

#[derive(Default)]
struct State {
    next_id: u64,
    accounts: HashMap<String, Vec<Entry>>,
    recent: VecDeque<Instant>,
}

pub struct LoginLimiter {
    budget: usize,
    state: Mutex<State>,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self::new(DEFAULT_BUDGET)
    }
}

fn key(email: &str) -> String {
    email.trim().to_lowercase()
}

impl LoginLimiter {
    #[cfg(test)]
    async fn tracked_accounts(&self) -> usize {
        self.state.lock().await.accounts.len()
    }

    /// `budget` is the number of attempts the whole server accepts per [`BUDGET_WINDOW`]; at
    /// least one is always allowed.
    pub fn new(budget: usize) -> Self {
        Self { budget: budget.max(1), state: Mutex::default() }
    }

    /// Takes an attempt for a sign-in that is about to be checked: one of the account's and one
    /// from the server-wide budget. If either has none left, nothing is taken and the refusal says
    /// how long to wait. Checking and taking are one step, so sign-ins sent at the same time can't
    /// all slip under a limit.
    pub async fn begin_attempt(&self, email: &str) -> Result<Attempt, Refused> {
        let mut guard = self.state.lock().await;
        // Read under the lock, so attempts enter the budget queue in time order and expire from
        // its front.
        let now = Instant::now();
        self.take(&mut guard, email, now)
    }

    fn take(&self, s: &mut State, email: &str, now: Instant) -> Result<Attempt, Refused> {
        if s.accounts.len() > PRUNE_ABOVE {
            s.accounts.retain(|_, list| list.iter().any(|e| now.duration_since(e.at) < WINDOW));
        }
        let k = key(email);
        // Both limits are checked before anything is stored, so a refused attempt adds no entry.
        if let Some(list) = s.accounts.get_mut(&k) {
            list.retain(|e| now.duration_since(e.at) < WINDOW);
            if list.len() >= MAX_FAILURES {
                let oldest = list.iter().map(|e| e.at).min().unwrap_or(now);
                return Err(Refused::Account(WINDOW.saturating_sub(now.duration_since(oldest))));
            }
        }
        while s.recent.front().is_some_and(|t| now.duration_since(*t) >= BUDGET_WINDOW) {
            s.recent.pop_front();
        }
        if s.recent.len() >= self.budget {
            let oldest = s.recent.front().copied().unwrap_or(now);
            return Err(Refused::Busy(BUDGET_WINDOW.saturating_sub(now.duration_since(oldest))));
        }
        let id = s.next_id;
        s.next_id += 1;
        s.accounts.entry(k).or_default().push(Entry { id, at: now, pending: true });
        s.recent.push_back(now);
        Ok(Attempt(id))
    }

    /// The attempt failed: it keeps counting until it leaves the window.
    pub async fn record_failure(&self, email: &str, attempt: Attempt) {
        let mut s = self.state.lock().await;
        if let Some(e) = s.accounts.get_mut(&key(email)).and_then(|list| list.iter_mut().find(|e| e.id == attempt.0)) {
            e.pending = false;
        }
    }

    /// The attempt succeeded: it and the account's finished failures are cleared. Attempts still
    /// being checked keep counting, so a success can't make room for them.
    pub async fn record_success(&self, email: &str, attempt: Attempt) {
        let mut s = self.state.lock().await;
        let k = key(email);
        if let Some(list) = s.accounts.get_mut(&k) {
            list.retain(|e| e.pending && e.id != attempt.0);
            if list.is_empty() {
                s.accounts.remove(&k);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn locks_an_account_after_too_many_failures_without_affecting_others() {
        let l = LoginLimiter::new(MAX_FAILURES * 4);
        let mut last = None;
        for _ in 0..MAX_FAILURES {
            let a = l.begin_attempt("a@x.example ").await;
            assert!(a.is_ok());
            last = a.ok();
        }
        assert!(matches!(l.begin_attempt("A@x.example").await, Err(Refused::Account(d)) if d <= WINDOW));
        assert!(l.begin_attempt("b@x.example").await.is_ok());
        if let Some(a) = last {
            l.record_success("a@x.example", a).await;
        }
        assert!(l.begin_attempt("a@x.example").await.is_ok());
    }

    #[tokio::test]
    async fn attempts_in_flight_at_once_are_limited_before_any_result_is_known() {
        let l = std::sync::Arc::new(LoginLimiter::new(MAX_FAILURES * 4));
        let tasks: Vec<_> = (0..MAX_FAILURES * 3)
            .map(|_| {
                let l = l.clone();
                tokio::spawn(async move { l.begin_attempt("a@x.example").await.is_ok() })
            })
            .collect();
        let mut allowed = 0;
        for t in tasks {
            if t.await.is_ok_and(|ok| ok) {
                allowed += 1;
            }
        }
        assert!(allowed <= MAX_FAILURES, "{allowed} concurrent attempts got through");
    }

    #[tokio::test]
    async fn a_success_does_not_make_room_for_attempts_still_being_checked() {
        let l = LoginLimiter::new(MAX_FAILURES * 4);
        let mut in_flight = Vec::new();
        for _ in 0..MAX_FAILURES - 1 {
            in_flight.extend(l.begin_attempt("a@x.example").await.ok());
        }
        let good = l.begin_attempt("a@x.example").await;
        assert!(good.is_ok());
        if let Ok(good) = good {
            l.record_success("a@x.example", good).await;
        }
        for a in in_flight {
            l.record_failure("a@x.example", a).await;
        }
        // The success freed only its own slot, so one more attempt fits and then the limit holds.
        assert!(l.begin_attempt("a@x.example").await.is_ok());
        assert!(l.begin_attempt("a@x.example").await.is_err());
    }

    #[tokio::test]
    async fn the_server_budget_spans_accounts_and_a_success_does_not_refund_it() {
        let l = LoginLimiter::new(3);
        for n in 0..3 {
            let a = l.begin_attempt(&format!("user{n}@x.example")).await;
            assert!(a.is_ok());
            if let Ok(a) = a {
                l.record_success(&format!("user{n}@x.example"), a).await;
            }
        }
        // A fresh account, never tried before, is still refused: the budget is server-wide.
        assert!(matches!(l.begin_attempt("fresh@x.example").await, Err(Refused::Busy(d)) if d <= BUDGET_WINDOW));
    }

    #[tokio::test]
    async fn a_refused_attempt_takes_nothing_from_either_limit() {
        let l = LoginLimiter::new(MAX_FAILURES + 1);
        for _ in 0..MAX_FAILURES {
            assert!(l.begin_attempt("a@x.example").await.is_ok());
        }
        for _ in 0..5 {
            assert!(matches!(l.begin_attempt("a@x.example").await, Err(Refused::Account(_))));
        }
        // The locked account's refusals didn't use up the server budget.
        assert!(l.begin_attempt("b@x.example").await.is_ok());
    }

    #[tokio::test]
    async fn the_budget_frees_up_once_its_oldest_attempts_leave_the_window() {
        let l = LoginLimiter::new(2);
        let mut s = l.state.lock().await;
        let start = Instant::now();
        let later = |secs| start + Duration::from_secs(secs);
        assert!(l.take(&mut s, "a@x.example", start).is_ok());
        assert!(l.take(&mut s, "b@x.example", later(30)).is_ok());
        assert!(matches!(l.take(&mut s, "c@x.example", later(59)), Err(Refused::Busy(_))));
        // The first attempt has left the window, the second hasn't.
        assert!(l.take(&mut s, "c@x.example", later(61)).is_ok());
        assert!(matches!(l.take(&mut s, "d@x.example", later(62)), Err(Refused::Busy(_))));
    }

    #[tokio::test]
    async fn concurrent_sign_ins_across_accounts_stay_within_the_budget() {
        let budget = 10;
        let l = std::sync::Arc::new(LoginLimiter::new(budget));
        let tasks: Vec<_> = (0..budget * 3)
            .map(|n| {
                let l = l.clone();
                tokio::spawn(async move { l.begin_attempt(&format!("user{n}@x.example")).await.is_ok() })
            })
            .collect();
        let mut allowed = 0;
        for t in tasks {
            if t.await.is_ok_and(|ok| ok) {
                allowed += 1;
            }
        }
        assert!(allowed <= budget, "{allowed} concurrent sign-ins got through");
    }

    #[tokio::test]
    async fn sign_ins_refused_by_the_budget_store_nothing_for_their_accounts() {
        let l = LoginLimiter::new(2);
        for n in 0..2 {
            assert!(l.begin_attempt(&format!("user{n}@x.example")).await.is_ok());
        }
        for n in 0..500 {
            assert!(l.begin_attempt(&format!("spray{n}@x.example")).await.is_err());
        }
        assert_eq!(l.tracked_accounts().await, 2, "refused sign-ins must not add accounts");
    }
}
