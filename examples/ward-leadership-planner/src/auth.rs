//! Passwords, sessions and the signed-in user.

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::extract::{FromRequestParts, OriginalUri};
use axum::http::header;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::db;
use crate::error::{AppError, AppResult};
use crate::web::AppState;

pub const COOKIE: &str = "wlp_session";
pub const SESSION_DAYS: i64 = 14;
/// Longest email address accepted, at sign-up and sign-in (the limit for an address in SMTP).
pub const MAX_EMAIL_LEN: usize = 254;

pub const MIN_PASSWORD_LEN: usize = 10;

pub fn hash_password(password: &str) -> AppResult<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default().hash_password(password.as_bytes(), &salt).map(|h| h.to_string()).map_err(|e| AppError::Internal(format!("password hashing failed: {e}")))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).map(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok()).unwrap_or(false)
}

/// A random secret, as hex, and the SHA-256 the database stores in its place.
pub fn new_token() -> (String, Vec<u8>) {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let token = hex::encode(bytes);
    let hash = token_hash(&token);
    (token, hash)
}

pub fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// Creates a session and returns the `Set-Cookie` value.
pub async fn start_session(state: &AppState, user_id: Uuid) -> AppResult<String> {
    let (token, hash) = new_token();
    let (csrf, _) = new_token();
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, None).await?;
    let ttl = format!("{SESSION_DAYS} days");
    tx.execute("select app.create_session($1, $2, $3, $4::text::interval)", &[&user_id, &hash, &csrf, &ttl]).await?;
    tx.commit().await?;
    Ok(session_cookie(&token, state.config.cookie_secure, SESSION_DAYS * 86_400))
}

pub fn session_cookie(token: &str, secure: bool, max_age: i64) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
}

pub fn read_cookie(parts: &Parts) -> Option<String> {
    parts
        .headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.to_string())
}

#[derive(Clone, Debug)]
pub struct CurrentUser {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub csrf: String,
    pub token: String,
}

impl CurrentUser {
    /// Every form that changes something carries the session's CSRF token.
    pub fn check_csrf(&self, submitted: &str) -> AppResult<()> {
        let a = Sha256::digest(self.csrf.as_bytes());
        let b = Sha256::digest(submitted.as_bytes());
        if a == b { Ok(()) } else { Err(AppError::BadRequest("This form has expired. Go back, reload the page and try again.".into())) }
    }
}

async fn lookup(state: &AppState, parts: &Parts) -> AppResult<Option<CurrentUser>> {
    let Some(token) = read_cookie(parts) else {
        return Ok(None);
    };
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, None).await?;
    let row = tx.query_opt("select user_id, email, display_name, csrf_token from app.session_user($1)", &[&token_hash(&token)]).await?;
    tx.commit().await?;
    Ok(row.map(|r| CurrentUser { id: r.get(0), email: r.get(1), display_name: r.get(2), csrf: r.get(3), token }))
}

/// Rejection for pages that need a signed-in user: back to the sign-in page, then here.
pub struct SignInRequired(String);

impl IntoResponse for SignInRequired {
    fn into_response(self) -> Response {
        Redirect::to(&format!("/login?next={}", crate::web::urlencode(&self.0))).into_response()
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        match lookup(state, parts).await {
            Ok(Some(u)) => Ok(u),
            Ok(None) => {
                let path = parts.extensions.get::<OriginalUri>().map(|u| u.0.path().to_string()).unwrap_or_else(|| parts.uri.path().to_string());
                let path = if parts.method == axum::http::Method::GET { path } else { "/".into() };
                Err(SignInRequired(path).into_response())
            }
            Err(e) => Err(e.into_response()),
        }
    }
}

/// The signed-in user, if any.
pub struct MaybeUser(pub Option<CurrentUser>);

impl FromRequestParts<AppState> for MaybeUser {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        lookup(state, parts).await.map(MaybeUser).map_err(IntoResponse::into_response)
    }
}
