//! HTTP routes and shared request plumbing.

pub mod layout;
pub mod limit;

mod access;
mod announcements;
mod auth_pages;
mod business;
mod dashboard;
mod programs;
mod templates;
mod wards;

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use chrono::NaiveDate;
use deadpool_postgres::{Pool, Transaction};
use uuid::Uuid;

use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::perms::{Perm, RoleKind};

#[derive(Clone)]
pub struct AppState {
    pub pool: Pool,
    pub config: Arc<Config>,
    pub logins: Arc<limit::LoginLimiter>,
}

impl AppState {
    pub fn new(pool: Pool, config: Config) -> Self {
        let logins = Arc::new(limit::LoginLimiter::new(config.login_budget_per_minute));
        Self { pool, config: Arc::new(config), logins }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(wards::home))
        .route("/about", get(wards::about))
        .route("/healthz", get(|| async { "ok" }))
        .route("/static/app.css", get(static_css))
        .route("/static/app.js", get(static_js))
        .route("/login", get(auth_pages::login_form).post(auth_pages::login))
        .route("/signup", get(auth_pages::signup_form).post(auth_pages::signup))
        .route("/logout", post(auth_pages::logout))
        .route("/wards/new", get(wards::new_form))
        .route("/wards", post(wards::create))
        .route("/invite/{token}", get(access::invite_page).post(access::redeem))
        .route("/w/{ward}", get(dashboard::show))
        .route("/w/{ward}/programs", get(programs::list).post(programs::create))
        .route("/w/{ward}/programs/{meeting}", get(programs::edit).post(programs::save))
        .route("/w/{ward}/programs/{meeting}/conduct", get(programs::conduct))
        .route("/w/{ward}/programs/{meeting}/items/{item}/present", post(programs::confirm_presented))
        .route("/w/{ward}/announcements", get(announcements::list).post(announcements::create))
        .route("/w/{ward}/announcements/{id}/delete", post(announcements::delete))
        .route("/w/{ward}/business", get(business::list).post(business::create))
        .route("/w/{ward}/business/new", get(business::new_form))
        .route("/w/{ward}/business/{id}", get(business::show))
        .route("/w/{ward}/business/{id}/action", post(business::act))
        .route("/w/{ward}/business/{id}/record", post(business::record))
        .route("/w/{ward}/records", get(business::clerk_queue))
        .route("/w/{ward}/templates", get(templates::list))
        .route("/w/{ward}/templates/{id}", get(templates::edit).post(templates::save))
        .route("/w/{ward}/access", get(access::show))
        .route("/w/{ward}/access/invite", post(access::invite))
        .route("/w/{ward}/access/invitations/{id}/revoke", post(access::revoke_invitation))
        .route("/w/{ward}/access/assign", post(access::assign))
        .route("/w/{ward}/access/holders/{id}/end", post(access::end_holding))
        .route("/w/{ward}/access/members/{id}/remove", post(access::remove_member))
        .route("/w/{ward}/access/roles", post(access::add_role))
        .layer(middleware::from_fn_with_state(state.clone(), security_headers))
        .with_state(state)
}

async fn security_headers(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // Invitation links carry a secret in the path.
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"));
    // Only when served over HTTPS: pinning HTTPS on a plain-HTTP localhost would break other local servers.
    if state.config.cookie_secure {
        h.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
    }
    res
}

async fn static_css() -> Response {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=300")], include_str!("../../static/app.css")).into_response()
}

async fn static_js() -> Response {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=300")], include_str!("../../static/app.js"))
        .into_response()
}

// Ward context ----------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct HeldRole {
    pub id: Uuid,
    pub name: String,
    pub kind: RoleKind,
}

/// The ward a request is about, as the signed-in user may see it.
#[derive(Clone, Debug)]
pub struct WardCtx {
    pub id: Uuid,
    pub name: String,
    /// Today in the ward's time zone.
    pub today: NaiveDate,
    pub roles: Vec<HeldRole>,
    pub perms: BTreeSet<Perm>,
}

impl WardCtx {
    pub fn can(&self, p: Perm) -> bool {
        self.perms.contains(&p)
    }

    pub fn require(&self, p: Perm) -> AppResult<()> {
        if self.can(p) { Ok(()) } else { Err(AppError::Forbidden) }
    }

    pub fn role_ids(&self) -> Vec<Uuid> {
        self.roles.iter().map(|r| r.id).collect()
    }

    /// The role to credit in history for an action needing `p`: the first held role that grants
    /// it.
    pub fn acting_role(&self, p: Perm) -> String {
        self.roles.iter().find(|r| r.kind.perms().contains(&p)).map(|r| r.name.clone()).unwrap_or_default()
    }

    pub fn path(&self, rest: &str) -> String {
        format!("/w/{}{rest}", self.id)
    }
}

/// Loads the ward for the transaction's user. A ward the user does not currently belong to is
/// reported as not found: row-level security hides it.
pub async fn load_ward(tx: &Transaction<'_>, ward: Uuid) -> AppResult<WardCtx> {
    let row = tx.query_opt("select id, name, (now() at time zone timezone)::date from wards where id = $1", &[&ward]).await?.ok_or(AppError::NotFound)?;
    let roles: Vec<HeldRole> = tx
        .query(
            "select r.id, r.name, r.kind::text from role_holders h
             join ward_roles r on r.id = h.ward_role_id
             where h.ward_id = $1 and h.user_id = app.uid() and h.ended_at is null
               and r.archived_at is null
             order by r.sort, r.name",
            &[&ward],
        )
        .await?
        .iter()
        .filter_map(|r| Some(HeldRole { id: r.get(0), name: r.get(1), kind: RoleKind::from_db(r.get::<_, &str>(2))? }))
        .collect();
    if roles.is_empty() {
        return Err(AppError::NotFound);
    }
    let perms = roles.iter().flat_map(|r| r.kind.perms().iter().copied()).collect();
    Ok(WardCtx { id: row.get(0), name: row.get(1), today: row.get(2), roles, perms })
}

// Notices ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Success,
    Warning,
}

/// Messages shown after a redirect, chosen by a fixed code so a URL cannot inject text.
pub fn notice(code: Option<&str>) -> Option<(NoticeKind, &'static str)> {
    use NoticeKind::*;
    Some(match code? {
        "saved" => (Success, "Saved."),
        "created" => (Success, "Program created."),
        "copied" => (Success, "Program copied. Recurring roles were kept; one-time participants, hymns and notes were cleared."),
        "program_exists" => (Warning, "A program for that date already exists, so it was opened instead."),
        "presented" => (Success, "Presentation confirmed. The item moved to its next step."),
        "already_presented" => (Success, "This was already confirmed. Nothing else changed."),
        "not_eligible" => (Warning, "This item is no longer waiting to be presented (it may have been deferred or presented elsewhere). Nothing changed."),
        "item_created" => (Success, "Item added to the tracker."),
        "advanced" => (Success, "Moved to the next step."),
        "deferred" => (Success, "Deferred. It will not appear in programs or action lists until resumed."),
        "resumed" => (Success, "Resumed."),
        "cancelled" => (Success, "Cancelled."),
        "reassigned" => (Success, "Responsible role changed."),
        "recorded" => (Success, "Marked as recorded in this planner. Remember to record it in official Church records separately."),
        "already_recorded" => (Success, "This was already marked as recorded. Nothing else changed."),
        "stale" => (Warning, "Someone else changed this item after you opened it, so your action was not applied. Review its current step below."),
        "announcement_added" => (Success, "Announcement added."),
        "announcement_deleted" => (Success, "Announcement deleted."),
        "template_saved" => (Success, "Template saved. Items already in progress keep their current step."),
        "ward_created" => (Success, "Ward created. Invite your leaders from Access."),
        "joined" => (Success, "Invitation accepted. Welcome."),
        "assigned" => (Success, "Role assigned."),
        "ended" => (Success, "Role ended. Its open work now shows for whoever holds the role next."),
        "removed" => (Success, "Access removed. Their sessions no longer reach this ward."),
        "invite_revoked" => (Success, "Invitation revoked."),
        "role_added" => (Success, "Role added."),
        "signed_out" => (Success, "You are signed out."),
        _ => return None,
    })
}

// Small helpers ---------------------------------------------------------------------------------

pub fn see_other(path: &str) -> Response {
    Redirect::to(path).into_response()
}

pub fn with_notice(path: &str, code: &str) -> Response {
    let sep = if path.contains('?') { '&' } else { '?' };
    see_other(&format!("{path}{sep}notice={code}"))
}

/// Percent-encodes everything but unreserved characters and `/`.
pub fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A post-sign-in destination: only a path on this site.
pub fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(n) if n.starts_with('/') && !n.starts_with("//") && !n.contains('\\') => n.to_string(),
        _ => "/".to_string(),
    }
}

/// A form posted as name/value pairs.
pub struct Fields(pub Vec<(String, String)>);

impl Fields {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn text(&self, key: &str) -> String {
        self.get(key).unwrap_or("").trim().to_string()
    }

    pub fn uuid(&self, key: &str) -> Option<Uuid> {
        self.get(key).and_then(|v| Uuid::parse_str(v.trim()).ok())
    }

    pub fn checked(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
}

/// Text limited to `max` characters, or an error naming the field.
pub fn bounded(value: &str, max: usize, field: &str) -> AppResult<String> {
    let v = value.trim();
    if v.chars().count() > max { Err(AppError::BadRequest(format!("{field} can be at most {max} characters."))) } else { Ok(v.to_string()) }
}

pub fn required(value: &str, max: usize, field: &str) -> AppResult<String> {
    let v = bounded(value, max, field)?;
    if v.is_empty() { Err(AppError::BadRequest(format!("{field} is required."))) } else { Ok(v) }
}

pub fn parse_date(value: &str, field: &str) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d").map_err(|_| AppError::BadRequest(format!("{field} must be a date.")))
}

pub fn optional_date(value: &str, field: &str) -> AppResult<Option<NaiveDate>> {
    if value.trim().is_empty() { Ok(None) } else { parse_date(value, field).map(Some) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_redirects_stay_on_this_site() {
        assert_eq!(safe_next(Some("/w/abc")), "/w/abc");
        for bad in ["//evil.example", "https://evil.example", "/\\evil", ""] {
            assert_eq!(safe_next(Some(bad)), "/");
        }
    }
}
