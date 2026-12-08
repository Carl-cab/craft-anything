//! Connection pools, migrations and per-request transactions.

use deadpool_postgres::{Manager, ManagerConfig, Object, Pool, RecyclingMethod, Transaction};
use tokio_postgres::NoTls;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

/// Migrations, applied in order by the schema owner.
pub const MIGRATIONS: &[(&str, &str)] =
    &[("0001_schema", include_str!("../migrations/0001_schema.sql")), ("0002_security", include_str!("../migrations/0002_security.sql"))];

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
