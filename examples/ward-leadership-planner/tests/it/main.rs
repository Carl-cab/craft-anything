//! Integration tests: the app through its HTTP routes, against a real PostgreSQL database.
//!
//! Needs the local database (scripts/dev-db.sh start) and WLP_TEST_* settings (dev.env.example).

mod access;
mod deploy;
mod harness;
mod permissions;
mod programs;
mod workflow;
