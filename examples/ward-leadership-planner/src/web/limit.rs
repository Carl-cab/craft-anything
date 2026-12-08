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

    /// How long until this account may try again, if it is locked out now.
    pub async fn retry_after(&self, email: &str) -> Option<Duration> {
        let now = Instant::now();
        self.with(|map| {
            let list = map.get_mut(&key(email))?;
            list.retain(|t| now.duration_since(*t) < WINDOW);
            if list.len() < MAX_FAILURES {
                return None;
            }
            list.first().map(|oldest| WINDOW.saturating_sub(now.duration_since(*oldest)))
        })
        .await
    }

    pub async fn record_failure(&self, email: &str) {
        let now = Instant::now();
        self.with(|map| {
            if map.len() > PRUNE_ABOVE {
                map.retain(|_, list| list.iter().any(|t| now.duration_since(*t) < WINDOW));
            }
            map.entry(key(email)).or_default().push(now);
        })
        .await;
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
            assert!(l.retry_after("A@x.example").await.is_none());
            l.record_failure("a@x.example ").await;
        }
        assert!(l.retry_after("a@x.example").await.is_some_and(|d| d <= WINDOW));
        assert!(l.retry_after("b@x.example").await.is_none());
    }
}
