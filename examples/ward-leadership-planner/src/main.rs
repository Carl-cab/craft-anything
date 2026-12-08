//! `ward-planner`: serve the app, or prepare its database.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use ward_leadership_planner::config::Settings;
use ward_leadership_planner::{AppState, Config, db, router, seed};

const USAGE: &str = "usage: ward-planner <command>

commands:
  serve        run the web app (default)
  migrate      apply database migrations (needs DATABASE_OWNER_URL)
  seed         load the fictional demo wards into an empty database
  setup        migrate, then seed if the database has no accounts
  reset --yes  delete all app data, migrate and seed again (development only)";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let settings = Settings::load(Path::new(".env"));
    let config = match Config::from_settings(&settings) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let result = match args.first().map(String::as_str).unwrap_or("serve") {
        "serve" => serve(config).await,
        "migrate" => migrate(&config, false).await,
        "seed" => seed_only(&config).await,
        "setup" => migrate(&config, true).await,
        "reset" if args.get(1).map(String::as_str) == Some("--yes") => reset(&config).await,
        "reset" => Err("reset deletes every ward, account and record. Run `ward-planner reset --yes` to confirm.".into()),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command `{other}`\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn owner(config: &Config) -> Result<tokio_postgres::Client, String> {
    let url = config.owner_database_url.as_deref().ok_or("DATABASE_OWNER_URL is not set. It is needed to change the schema.")?;
    db::connect_owner(url).await
}

async fn migrate(config: &Config, and_seed: bool) -> Result<(), String> {
    let mut c = owner(config).await?;
    let applied = db::migrate(&mut c).await?;
    if applied.is_empty() {
        println!("Database is up to date.");
    } else {
        println!("Applied migrations: {}", applied.join(", "));
    }
    if and_seed {
        let has_users: i64 = c.query_one("select count(*) from users", &[]).await.map_err(|e| e.to_string())?.get(0);
        if has_users == 0 {
            report(&seed::seed(&mut c).await?);
        } else {
            println!("Accounts already exist; demo data not loaded.");
        }
    }
    Ok(())
}

async fn seed_only(config: &Config) -> Result<(), String> {
    let mut c = owner(config).await?;
    report(&seed::seed(&mut c).await?);
    Ok(())
}

async fn reset(config: &Config) -> Result<(), String> {
    let mut c = owner(config).await?;
    db::drop_all(&c).await?;
    db::migrate(&mut c).await?;
    report(&seed::seed(&mut c).await?);
    Ok(())
}

fn report(s: &seed::Summary) {
    println!("Loaded demo data: {} and {} (next Sunday {}, last Sunday {}).", seed::MAPLE, seed::RIVERBEND, s.next_sunday, s.last_sunday);
    println!("Every demo account's password is: {}", seed::DEMO_PASSWORD);
}

async fn serve(config: Config) -> Result<(), String> {
    let pool = db::pool(&config.database_url, 16)?;
    // Fail early with a clear message if the database is unreachable.
    drop(db::client(&pool).await.map_err(|e| format!("cannot reach the database: {e}"))?);
    let addr = config.bind_addr.clone();
    let app = router(AppState { pool, config: Arc::new(config) });
    let listener = tokio::net::TcpListener::bind(&addr).await.map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    println!("Ward Leadership Planner is running at http://{addr}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| e.to_string())
}
