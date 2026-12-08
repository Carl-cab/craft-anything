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

#[derive(Default)]
pub struct LoginLimiter {
    failures: Mutex<HashMap<String, Vec<Instant>>>,
}

fn key(email: &str) -> String {
    email.trim().to_lowercase()
}

impl LoginLimiter {
    async fn with<T>(&self, f: impl FnOnce(&mut HashMap<String, Vec<Instant>>) -> T) -> T {
        let mut map = self.failures.lock().await;
        f(&mut map)
    }

    /// Takes one of the account's attempts for a sign-in that is about to be checked, or says how
    /// long to wait if none are left. The attempt counts as a failure until [`Self::record_success`]
    /// clears the account, so sign-ins sent at the same time can't all slip under the limit.
    pub async fn begin_attempt(&self, email: &str) -> Result<(), Duration> {
        let now = Instant::now();
        self.with(|map| {
            if map.len() > PRUNE_ABOVE {
                map.retain(|_, list| list.iter().any(|t| now.duration_since(*t) < WINDOW));
            }
            let list = map.entry(key(email)).or_default();
            list.retain(|t| now.duration_since(*t) < WINDOW);
            if list.len() >= MAX_FAILURES {
                let oldest = list.first().copied().unwrap_or(now);
                return Err(WINDOW.saturating_sub(now.duration_since(oldest)));
            }
            list.push(now);
            Ok(())
        })
        .await
    }

    pub async fn record_success(&self, email: &str) {
        self.with(|map| map.remove(&key(email))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn locks_an_account_after_too_many_failures_without_affecting_others() {
        let l = LoginLimiter::default();
        for _ in 0..MAX_FAILURES {
            assert!(l.begin_attempt("a@x.example ").await.is_ok());
        }
        assert!(l.begin_attempt("A@x.example").await.is_err_and(|d| d <= WINDOW));
        assert!(l.begin_attempt("b@x.example").await.is_ok());
        l.record_success("a@x.example").await;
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
}
