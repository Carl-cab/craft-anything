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

impl Config {
    pub fn from_settings(s: &Settings) -> Result<Self, String> {
        let database_url = s.get("DATABASE_URL").ok_or_else(|| "DATABASE_URL is not set. Copy dev.env.example to .env.".to_string())?;
        Ok(Self {
            database_url,
            owner_database_url: s.get("DATABASE_OWNER_URL"),
            bind_addr: s.get("BIND_ADDR").unwrap_or_else(|| "127.0.0.1:3000".into()),
            public_base_url: s.get("PUBLIC_BASE_URL").unwrap_or_else(|| "http://localhost:3000".into()).trim_end_matches('/').to_string(),
            cookie_secure: matches!(s.get("COOKIE_SECURE").as_deref(), Some("1" | "true" | "yes")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::parse_dotenv;

    #[test]
    fn dotenv_ignores_comments_and_strips_quotes() {
        let m = parse_dotenv("# c\nexport A=\"x=y\"\n\nB = 'z'\nnoequals\n");
        assert_eq!(m.get("A").map(String::as_str), Some("x=y"));
        assert_eq!(m.get("B").map(String::as_str), Some("z"));
        assert_eq!(m.len(), 2);
    }
}
