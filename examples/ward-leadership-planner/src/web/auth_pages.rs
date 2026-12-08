//! Sign in, create an account, sign out.

use axum::Form;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use maud::{Markup, html};
use serde::Deserialize;

use super::layout::{Chrome, page};
use super::limit::Refused;
use super::{AppState, safe_next, see_other, urlencode, with_notice};
use crate::auth::{self, CurrentUser, MAX_EMAIL_LEN, MIN_PASSWORD_LEN, MaybeUser};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::seed::DEMO_PASSWORD;

#[derive(Deserialize, Default)]
pub struct AuthQuery {
    next: Option<String>,
    email: Option<String>,
    notice: Option<String>,
}

fn login_markup(demo: bool, next: &str, email: &str, error: Option<&str>) -> Markup {
    html! {
        section class="card narrow" {
            h1 { "Sign in" }
            @if let Some(e) = error { div class="notice error" role="alert" { (e) } }
            form method="post" action="/login" {
                input type="hidden" name="next" value=(next);
                label for="email" { "Email" }
                input id="email" name="email" type="email" autocomplete="username" required value=(email);
                label for="password" { "Password" }
                input id="password" name="password" type="password" autocomplete="current-password" required;
                button class="primary" type="submit" data-busy="Signing in…" { "Sign in" }
            }
            p { "New here? " a href=(format!("/signup?next={}", urlencode(next))) { "Create an account" } }
        }
        @if demo { (demo_accounts()) }
    }
}

/// Shown on a public demo, so visitors can try each role.
fn demo_accounts() -> Markup {
    const ACCOUNTS: &[(&str, &str)] = &[
        ("counselor1@maple.example", "First Counselor"),
        ("counselor2@maple.example", "Second Counselor"),
        ("clerk@maple.example", "Ward Clerk"),
        ("secretary@maple.example", "Executive Secretary"),
        ("admin@maple.example", "Access administrator"),
        ("bishop@riverbend.example", "Bishop of a second ward"),
    ];
    html! {
        section class="card narrow" aria-labelledby="demo-h" {
            h2 id="demo-h" { "Try the demo" }
            p { "This is a public demo with fictional wards. Every demo account's password is " strong { code { (DEMO_PASSWORD) } } "." }
            ul class="demo-accounts" {
                @for (email, role) in ACCOUNTS { li { code { (email) } span { (role) } } }
            }
            p class="hint" { "Anyone can change the demo, and all of it is erased and reloaded every day at 09:00 UTC." }
        }
    }
}

pub async fn login_form(State(state): State<AppState>, MaybeUser(user): MaybeUser, Query(q): Query<AuthQuery>) -> Response {
    let next = safe_next(q.next.as_deref());
    if user.is_some() {
        return see_other(&next);
    }
    page(&Chrome::bare().notice(q.notice.as_deref()), "Sign in", login_markup(state.config.demo_mode, &next, q.email.as_deref().unwrap_or(""), None))
        .into_response()
}

#[derive(Deserialize)]
pub struct LoginForm {
    email: String,
    password: String,
    next: Option<String>,
}

pub async fn login(State(state): State<AppState>, Form(f): Form<LoginForm>) -> AppResult<Response> {
    let next = safe_next(f.next.as_deref());
    // No account has an address this long (sign-up refuses one), so answer at once, without
    // touching the limits, the database or password hashing.
    if f.email.len() > MAX_EMAIL_LEN {
        let body = login_markup(state.config.demo_mode, &next, "", Some("That email and password do not match an account."));
        return Ok((StatusCode::UNAUTHORIZED, page(&Chrome::bare(), "Sign in", body)).into_response());
    }
    // Takes an attempt before any database or password work.
    let attempt = match state.logins.begin_attempt(&f.email).await {
        Ok(a) => a,
        Err(refused) => {
            let (wait, msg) = match refused {
                Refused::Account(wait) => (wait, format!("Too many failed sign-ins for this account. Try again in {}.", minutes(wait))),
                Refused::Busy(wait) => (wait, format!("Too many sign-in attempts on this site right now. Try again in {}.", minutes(wait))),
            };
            let body = login_markup(state.config.demo_mode, &next, &f.email, Some(&msg));
            let retry = wait.as_secs().max(1).to_string();
            return Ok((StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, retry)], page(&Chrome::bare(), "Sign in", body)).into_response());
        }
    };
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, None).await?;
    let row = tx.query_opt("select user_id, password_hash from app.login_lookup($1)", &[&f.email]).await?;
    tx.commit().await?;
    // Give the connection back before starting a session, which needs one of its own.
    drop(c);
    let user = match row {
        Some(r) if auth::verify_password(&f.password, r.get::<_, &str>(1)) => Some(r.get(0)),
        Some(_) => None,
        None => {
            // Same work as a real check, so response time does not reveal which emails exist.
            let _ = auth::verify_password(&f.password, dummy_hash());
            None
        }
    };
    let Some(user_id) = user else {
        state.logins.record_failure(&f.email, attempt).await;
        let body = login_markup(state.config.demo_mode, &next, &f.email, Some("That email and password do not match an account."));
        return Ok((StatusCode::UNAUTHORIZED, page(&Chrome::bare(), "Sign in", body)).into_response());
    };
    state.logins.record_success(&f.email, attempt).await;
    let cookie = auth::start_session(&state, user_id).await?;
    Ok(([(header::SET_COOKIE, cookie)], see_other(&next)).into_response())
}

fn minutes(wait: std::time::Duration) -> String {
    let m = wait.as_secs().div_ceil(60).max(1);
    if m == 1 { "1 minute".into() } else { format!("{m} minutes") }
}

/// A real Argon2 hash of a throwaway password, used only to equalise timing.
fn dummy_hash() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| auth::hash_password("timing-equaliser").unwrap_or_default())
}

fn signup_markup(demo: bool, next: &str, email: &str, name: &str, error: Option<&str>) -> Markup {
    html! {
        section class="card narrow" {
            h1 { "Create an account" }
            p class="hint" { "If a ward invited you, use the email address the invitation was sent to." }
            @if demo {
                div class="notice" role="note" { "This is a public demo: every account and ward is erased each day. Don't use a real password or real member names." }
            }
            @if let Some(e) = error { div class="notice error" role="alert" { (e) } }
            form method="post" action="/signup" {
                input type="hidden" name="next" value=(next);
                label for="name" { "Your name" }
                input id="name" name="name" autocomplete="name" required maxlength="120" value=(name);
                label for="email" { "Email" }
                input id="email" name="email" type="email" autocomplete="email" required value=(email);
                label for="password" { "Password" }
                input id="password" name="password" type="password" autocomplete="new-password"
                    required minlength=(MIN_PASSWORD_LEN) aria-describedby="pw-hint";
                p id="pw-hint" class="hint" { "At least " (MIN_PASSWORD_LEN) " characters." }
                button class="primary" type="submit" data-busy="Creating…" { "Create account" }
            }
            p { "Already have an account? " a href=(format!("/login?next={}", urlencode(next))) { "Sign in" } }
        }
    }
}

pub async fn signup_form(State(state): State<AppState>, MaybeUser(user): MaybeUser, Query(q): Query<AuthQuery>) -> Response {
    let next = safe_next(q.next.as_deref());
    if user.is_some() {
        return see_other(&next);
    }
    page(&Chrome::bare(), "Create an account", signup_markup(state.config.demo_mode, &next, q.email.as_deref().unwrap_or(""), "", None)).into_response()
}

#[derive(Deserialize)]
pub struct SignupForm {
    name: String,
    email: String,
    password: String,
    next: Option<String>,
}

pub async fn signup(State(state): State<AppState>, Form(f): Form<SignupForm>) -> AppResult<Response> {
    let next = safe_next(f.next.as_deref());
    let fail = |msg: &str| {
        let body = signup_markup(state.config.demo_mode, &next, &f.email, &f.name, Some(msg));
        Ok((StatusCode::BAD_REQUEST, page(&Chrome::bare(), "Create an account", body)).into_response())
    };
    let name = f.name.trim();
    let email = f.email.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return fail("Enter your name (up to 120 characters).");
    }
    if !email.contains('@') || email.len() > MAX_EMAIL_LEN {
        return fail("Enter a valid email address.");
    }
    if f.password.chars().count() < MIN_PASSWORD_LEN {
        return fail(&format!("Use a password of at least {MIN_PASSWORD_LEN} characters."));
    }
    let hash = auth::hash_password(&f.password)?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, None).await?;
    let id = match tx.query_one("select app.register_user($1, $2, $3)", &[&email, &name, &hash]).await {
        Ok(r) => r.get::<_, uuid::Uuid>(0),
        Err(e) if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) => {
            return fail("An account with this email already exists. Sign in instead.");
        }
        Err(e) => return Err(AppError::Db(e)),
    };
    tx.commit().await?;
    drop(c);
    let cookie = auth::start_session(&state, id).await?;
    Ok(([(header::SET_COOKIE, cookie)], see_other(&next)).into_response())
}

#[derive(Deserialize)]
pub struct CsrfForm {
    csrf: String,
}

pub async fn logout(State(state): State<AppState>, user: CurrentUser, Form(f): Form<CsrfForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, None).await?;
    tx.execute("select app.end_session($1)", &[&auth::token_hash(&user.token)]).await?;
    tx.commit().await?;
    let cookie = auth::session_cookie("", state.config.cookie_secure, 0);
    Ok(([(header::SET_COOKIE, cookie)], with_notice("/login", "signed_out")).into_response())
}
