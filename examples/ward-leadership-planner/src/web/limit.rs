//! Limits failed sign-ins per account, so passwords can't be guessed quickly.
//!
//! Kept in memory: a restart clears it, which is acceptable for a single server. Counting per
//! account rather than per address also works behind a hosting proxy, where the client address
//! is not reliable.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

/// Failed attempts allowed per account within [`WINDOW`].
pub const MAX_FAILURES: usize = 10;
pub const WINDOW: Duration = Duration::from_secs(15 * 60);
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

#[derive(Default)]
struct State {
    next_id: u64,
    accounts: HashMap<String, Vec<Entry>>,
}

#[derive(Default)]
pub struct LoginLimiter {
    state: Mutex<State>,
}

fn key(email: &str) -> String {
    email.trim().to_lowercase()
}

impl LoginLimiter {
    /// Takes one of the account's attempts for a sign-in that is about to be checked, or says how
    /// long to wait if none are left. Taking it and checking the limit are one step, so sign-ins
    /// sent at the same time can't all slip under the limit.
    pub async fn begin_attempt(&self, email: &str) -> Result<Attempt, Duration> {
        let now = Instant::now();
        let mut s = self.state.lock().await;
        if s.accounts.len() > PRUNE_ABOVE {
            s.accounts.retain(|_, list| list.iter().any(|e| now.duration_since(e.at) < WINDOW));
        }
        let id = s.next_id;
        let list = s.accounts.entry(key(email)).or_default();
        list.retain(|e| now.duration_since(e.at) < WINDOW);
        if list.len() >= MAX_FAILURES {
            let oldest = list.iter().map(|e| e.at).min().unwrap_or(now);
            return Err(WINDOW.saturating_sub(now.duration_since(oldest)));
        }
        list.push(Entry { id, at: now, pending: true });
        s.next_id += 1;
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
        let l = LoginLimiter::default();
        let mut last = None;
        for _ in 0..MAX_FAILURES {
            let a = l.begin_attempt("a@x.example ").await;
            assert!(a.is_ok());
            last = a.ok();
        }
        assert!(l.begin_attempt("A@x.example").await.is_err_and(|d| d <= WINDOW));
        assert!(l.begin_attempt("b@x.example").await.is_ok());
        if let Some(a) = last {
            l.record_success("a@x.example", a).await;
        }
        assert!(l.begin_attempt("a@x.example").await.is_ok());
    }

    #[tokio::test]
    async fn attempts_in_flight_at_once_are_limited_before_any_result_is_known() {
        let l = std::sync::Arc::new(LoginLimiter::default());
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
        let l = LoginLimiter::default();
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
}
