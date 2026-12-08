//! Connection pools, migrations and per-request transactions.

use deadpool_postgres::{Manager, ManagerConfig, Object, Pool, RecyclingMethod, Transaction};
use tokio_postgres::NoTls;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

/// Migrations, applied in order by the schema owner.
pub const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_schema", include_str!("../migrations/0001_schema.sql")),
    ("0002_security", include_str!("../migrations/0002_security.sql")),
    ("0003_review_fixes", include_str!("../migrations/0003_review_fixes.sql")),
];

pub fn pool(url: &str, max_size: usize) -> Result<Pool, String> {
    let pg: tokio_postgres::Config = url.parse().map_err(|e| format!("bad database URL: {e}"))?;
    let mgr = Manager::from_config(pg, NoTls, ManagerConfig { recycling_method: RecyclingMethod::Fast });
    Pool::builder(mgr).max_size(max_size).build().map_err(|e| e.to_string())
}

/// Connects once, as the schema owner.
pub async fn connect_owner(url: &str) -> Result<tokio_postgres::Client, String> {
    let (client, conn) = tokio_postgres::connect(url, NoTls).await.map_err(|e| format!("could not connect as the schema owner: {e}"))?;
    tokio::spawn(async move {
        if let Err(e) = conn.await {
            eprintln!("owner connection error: {e}");
        }
    });
    Ok(client)
}

/// Applies any migrations not yet applied. Returns the names it applied.
pub async fn migrate(owner: &mut tokio_postgres::Client) -> Result<Vec<&'static str>, String> {
    owner
        .batch_execute(
            "create table if not exists schema_migrations (
                name text primary key, applied_at timestamptz not null default now())",
        )
        .await
        .map_err(|e| e.to_string())?;
    let mut applied = Vec::new();
    for (name, sql) in MIGRATIONS {
        let done = owner.query_opt("select 1 from schema_migrations where name = $1", &[name]).await.map_err(|e| e.to_string())?.is_some();
        if done {
            continue;
        }
        let tx = owner.transaction().await.map_err(|e| e.to_string())?;
        tx.batch_execute(sql).await.map_err(|e| format!("migration {name} failed: {e}"))?;
        tx.execute("insert into schema_migrations (name) values ($1)", &[name]).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        applied.push(*name);
    }
    Ok(applied)
}

/// Creates the web server's role, or resets its password, so a hosted database needs only the
/// owner's connection. The role owns nothing and cannot bypass row-level security. Run before
/// `migrate`, which grants to it.
pub async fn ensure_app_role(owner: &tokio_postgres::Client, password: &str) -> Result<(), String> {
    let role = crate::config::APP_ROLE;
    let exists = owner.query_opt("select 1 from pg_roles where rolname = $1", &[&role]).await.map_err(|e| e.to_string())?.is_some();
    // DDL takes no parameters: quote the password as a literal.
    let literal = format!("'{}'", password.replace('\'', "''"));
    // An existing role only gets its password changed: PostgreSQL lets a non-superuser change
    // that but not restate attributes such as NOBYPASSRLS. The check below covers attributes.
    let sql = if exists {
        format!("alter role {role} with password {literal}")
    } else {
        format!("create role {role} with login password {literal} nosuperuser nobypassrls nocreatedb nocreaterole")
    };
    owner.batch_execute(&sql).await.map_err(|e| format!("could not create or update role {role} (the owner needs CREATEROLE): {}", db_message(&e)))?;
    let row = owner.query_one("select rolsuper or rolbypassrls, rolcanlogin from pg_roles where rolname = $1", &[&role]).await.map_err(|e| e.to_string())?;
    let (privileged, can_login): (bool, bool) = (row.get(0), row.get(1));
    if privileged || !can_login {
        return Err(format!("role {role} exists but can bypass row-level security or cannot log in; fix or drop it first."));
    }
    Ok(())
}

/// PostgreSQL's own message for a database error, which `Display` leaves out.
fn db_message(e: &tokio_postgres::Error) -> String {
    e.as_db_error().map(|d| d.message().to_string()).unwrap_or_else(|| e.to_string())
}

/// Refuses to serve over a connection that row-level security would not apply to.
pub async fn check_app_connection(pool: &Pool) -> Result<(), String> {
    let c = client(pool).await.map_err(|e| format!("cannot reach the database: {e}"))?;
    let row = c
        .query_one(
            "select r.rolsuper or r.rolbypassrls,
                    exists (select 1 from pg_tables where schemaname = 'public' and tableowner = current_user)
             from pg_roles r where r.rolname = current_user",
            &[],
        )
        .await
        .map_err(|e| e.to_string())?;
    let (privileged, owns_tables): (bool, bool) = (row.get(0), row.get(1));
    if privileged || owns_tables {
        return Err(
            "DATABASE_URL connects as a role that owns tables or bypasses row-level security, so ward data would not be isolated. Connect as wlp_app instead."
                .into(),
        );
    }
    Ok(())
}

/// Deletes every account, ward and record but keeps the schema. Used by the demo's nightly reset.
pub async fn clear_data(owner: &tokio_postgres::Client) -> Result<(), String> {
    owner
        .batch_execute(
            "truncate business_events, program_items, meetings, business_items, template_steps,
                      workflow_templates, announcements, invitations, role_holders, ward_roles,
                      wards, sessions, users",
        )
        .await
        .map_err(|e| e.to_string())
}

/// Drops everything this app created in the database. Development only.
pub async fn drop_all(owner: &tokio_postgres::Client) -> Result<(), String> {
    owner
        .batch_execute(
            "drop schema if exists app cascade;
             drop schema if exists public cascade;
             create schema public;",
        )
        .await
        .map_err(|e| e.to_string())
}

/// Starts a transaction acting as `user`: row-level security sees this user for its duration.
pub async fn begin(client: &mut Object, user: Option<Uuid>) -> AppResult<Transaction<'_>> {
    let tx = client.transaction().await?;
    let id = user.map(|u| u.to_string()).unwrap_or_default();
    tx.execute("select set_config('app.user_id', $1, true)", &[&id]).await?;
    Ok(tx)
}

pub async fn client(pool: &Pool) -> AppResult<Object> {
    pool.get().await.map_err(|e| match e {
        deadpool_postgres::PoolError::Backend(b) => AppError::Db(b),
        other => AppError::Pool(other),
    })
}
