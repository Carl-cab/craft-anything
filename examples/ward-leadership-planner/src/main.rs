//! `ward-planner`: serve the app, or prepare its database.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use ward_leadership_planner::config::Settings;
use ward_leadership_planner::{AppState, Config, db, router, seed};

const USAGE: &str = "usage: ward-planner <command>

commands:
  serve        run the web app (default)
  start        for a hosted server: prepare the database, then serve (see README, Deploy)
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
        "start" => start(config).await,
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

/// For a hosted server: create the app role if a password is given, migrate, load the demo
/// wards into an empty database, start the nightly demo reset if asked, then serve.
async fn start(config: Config) -> Result<(), String> {
    let mut c = owner(&config).await?;
    if let Some(pw) = &config.app_password {
        db::ensure_app_role(&c, pw).await?;
    }
    migrate_and_seed(&mut c).await?;
    if config.demo_mode {
        reset_if_stale(&mut c).await?;
    }
    drop(c);
    if config.demo_mode
        && let Some(url) = config.owner_database_url.clone()
    {
        tokio::spawn(nightly_demo_reset(url));
    }
    serve(config).await
}

async fn migrate_and_seed(c: &mut tokio_postgres::Client) -> Result<(), String> {
    let applied = db::migrate(c).await?;
    if !applied.is_empty() {
        println!("Applied migrations: {}", applied.join(", "));
    }
    let has_users: i64 = c.query_one("select count(*) from users", &[]).await.map_err(|e| e.to_string())?.get(0);
    if has_users == 0 {
        report(&seed::seed(c).await?);
    }
    Ok(())
}

/// A host may stop the server while no one visits, so the nightly reset can be missed: on
/// start, reload the demo if it was loaded more than a day ago.
async fn reset_if_stale(c: &mut tokio_postgres::Client) -> Result<(), String> {
    let stale: bool =
        c.query_one("select coalesce(min(created_at) < now() - interval '1 day', false) from users", &[]).await.map_err(|e| e.to_string())?.get(0);
    if stale {
        db::clear_data(c).await?;
        seed::seed(c).await?;
        println!("Demo data was over a day old; reloaded it.");
    }
    Ok(())
}

/// Erases the demo and loads it again every day at 09:00 UTC (early morning in the Americas),
/// so a public demo never keeps what visitors typed for more than a day.
async fn nightly_demo_reset(owner_url: String) {
    loop {
        let now = chrono::Utc::now();
        let today_9 = now.date_naive().and_hms_opt(9, 0, 0).map(|t| t.and_utc());
        let next = match today_9 {
            Some(t) if t > now => t,
            Some(t) => t + chrono::Duration::days(1),
            None => now + chrono::Duration::days(1),
        };
        let wait = (next - now).to_std().unwrap_or(std::time::Duration::from_secs(86_400));
        tokio::time::sleep(wait).await;
        let result = async {
            // A fresh connection each night: an idle one may have been closed by the host.
            let mut c = db::connect_owner(&owner_url).await?;
            db::clear_data(&c).await?;
            seed::seed(&mut c).await.map(|_| ())
        }
        .await;
        match result {
            Ok(()) => println!("Demo data reset."),
            Err(e) => eprintln!("demo reset failed: {e}"),
        }
    }
}

async fn serve(config: Config) -> Result<(), String> {
    let pool = db::pool(&config.database_url, 16)?;
    // Fail early with a clear message if the database is unreachable, and never serve over a
    // connection that row-level security would not apply to.
    db::check_app_connection(&pool).await?;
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
