//! Ward Leadership Planner: an independent planning tool for a ward's leaders.
//!
//! The web server renders HTML on the server; PostgreSQL row-level security enforces the same
//! permissions the handlers check (see `migrations/0002_security.sql` and `PERMISSIONS.md`).

pub mod auth;
pub mod config;
pub mod db;
pub mod domain;
pub mod error;
pub mod perms;
pub mod seed;
pub mod web;

pub use config::Config;
pub use web::{AppState, router};
