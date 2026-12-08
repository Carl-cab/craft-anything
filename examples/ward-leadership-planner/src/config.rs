//! Settings from the environment, falling back to a `.env` file in the working directory.

use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Config {
    /// Connection for the web server, as the non-owner `wlp_app` role.
    pub database_url: String,
    /// Connection as the schema owner, for `migrate`, `seed` and `reset` only.
    pub owner_database_url: Option<String>,
    pub bind_addr: String,
    /// Used to build invitation links.
    pub public_base_url: String,
    /// Mark the session cookie `Secure`. Turn on whenever the app is served over HTTPS.
    pub cookie_secure: bool,
    /// Password for the `wlp_app` role. When set, `start` creates the role (or updates its
    /// password), so a hosted database needs only the owner's connection string.
    pub app_password: Option<String>,
    /// A public demo: the sign-in page lists the demo accounts, sign-up warns that data is
    /// erased, and `start` reloads the demo data every night.
    pub demo_mode: bool,
    /// Sign-in attempts the whole server accepts per minute, across all accounts.
    pub login_budget_per_minute: usize,
}

/// Process environment first, then values read from a `.env` file.
pub struct Settings {
    file: HashMap<String, String>,
}

impl Settings {
    pub fn load(dotenv: &Path) -> Self {
        Self { file: parse_dotenv(&std::fs::read_to_string(dotenv).unwrap_or_default()) }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        std::env::var(key).ok().or_else(|| self.file.get(key).cloned())
    }
}

fn parse_dotenv(text: &str) -> HashMap<String, String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| {
            let k = k.trim().trim_start_matches("export ").trim().to_string();
            let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
            (k, v)
        })
        .collect()
}

/// The role the web server connects as. Migrations grant to this name.
pub const APP_ROLE: &str = "wlp_app";

fn flag(s: &Settings, key: &str) -> bool {
    matches!(s.get(key).as_deref(), Some("1" | "true" | "yes"))
}

impl Config {
    pub fn from_settings(s: &Settings) -> Result<Self, String> {
        let owner_database_url = s.get("DATABASE_OWNER_URL");
        let app_password = s.get("WLP_APP_PASSWORD").filter(|p| !p.is_empty());
        let database_url = match (s.get("DATABASE_URL"), &owner_database_url, &app_password) {
            (Some(url), _, _) => url,
            (None, Some(owner), Some(pw)) => app_url_from_owner(owner, pw)?,
            _ => return Err("DATABASE_URL is not set. Copy dev.env.example to .env, or set DATABASE_OWNER_URL and WLP_APP_PASSWORD.".into()),
        };
        // Hosts such as Render set PORT and expect the app on every interface.
        let bind_addr = s.get("BIND_ADDR").or_else(|| s.get("PORT").map(|p| format!("0.0.0.0:{p}"))).unwrap_or_else(|| "127.0.0.1:3000".into());
        let public_base_url = s
            .get("PUBLIC_BASE_URL")
            .or_else(|| s.get("RENDER_EXTERNAL_URL"))
            .unwrap_or_else(|| "http://localhost:3000".into())
            .trim_end_matches('/')
            .to_string();
        let login_budget_per_minute = match s.get("WLP_LOGIN_BUDGET_PER_MINUTE") {
            None => crate::web::limit::DEFAULT_BUDGET,
            Some(v) => v.trim().parse::<usize>().ok().filter(|n| *n > 0).ok_or("WLP_LOGIN_BUDGET_PER_MINUTE must be a whole number above 0.")?,
        };
        Ok(Self {
            database_url,
            owner_database_url,
            bind_addr,
            public_base_url,
            cookie_secure: flag(s, "COOKIE_SECURE"),
            app_password,
            demo_mode: flag(s, "WLP_DEMO_MODE"),
            login_budget_per_minute,
        })
    }
}

/// The owner's URL with the app role's name and password in place of the owner's.
fn app_url_from_owner(owner: &str, password: &str) -> Result<String, String> {
    let (scheme, rest) = owner.split_once("://").ok_or("DATABASE_OWNER_URL must be a postgres:// URL")?;
    let (_, host_part) = rest.rsplit_once('@').ok_or("DATABASE_OWNER_URL has no user name")?;
    Ok(format!("{scheme}://{APP_ROLE}:{}@{host_part}", percent_encode(password)))
}

fn percent_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::{app_url_from_owner, parse_dotenv};

    #[test]
    fn app_url_keeps_the_host_and_database_and_swaps_the_credentials() {
        let url = app_url_from_owner("postgres://owner_x:s3cr%40t@dpg-abc-a:5432/ward_db", "p@ss/word").expect("url");
        assert_eq!(url, "postgres://wlp_app:p%40ss%2Fword@dpg-abc-a:5432/ward_db");
        assert!(app_url_from_owner("not a url", "x").is_err());
    }

    #[test]
    fn dotenv_ignores_comments_and_strips_quotes() {
        let m = parse_dotenv("# c\nexport A=\"x=y\"\n\nB = 'z'\nnoequals\n");
        assert_eq!(m.get("A").map(String::as_str), Some("x=y"));
        assert_eq!(m.get("B").map(String::as_str), Some("z"));
        assert_eq!(m.len(), 2);
    }
}
