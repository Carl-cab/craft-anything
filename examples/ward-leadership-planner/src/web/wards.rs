//! The list of the user's wards, ward creation, and the about page.

use axum::Form;
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use maud::html;
use serde::Deserialize;
use uuid::Uuid;

use super::layout::{Chrome, csrf, empty, page};
use super::{AppState, required, see_other, with_notice};
use crate::auth::{CurrentUser, MaybeUser};
use crate::db;
use crate::error::{AppError, AppResult};

#[derive(Deserialize, Default)]
pub struct NoticeQuery {
    notice: Option<String>,
}

pub async fn home(State(state): State<AppState>, MaybeUser(user): MaybeUser, Query(q): Query<NoticeQuery>) -> AppResult<Response> {
    let Some(user) = user else {
        return Ok(see_other("/login"));
    };
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let rows = tx
        .query(
            "select w.id, w.name, string_agg(r.name, ', ' order by r.sort)
             from wards w
             join role_holders h on h.ward_id = w.id and h.user_id = app.uid() and h.ended_at is null
             join ward_roles r on r.id = h.ward_role_id and r.archived_at is null
             group by w.id, w.name order by w.name",
            &[],
        )
        .await?;
    tx.commit().await?;
    let body = html! {
        h1 { "Your wards" }
        @if rows.is_empty() {
            (empty("You are not a leader in any ward yet. If your ward sent you an invitation link, open it while signed in with the invited email. Otherwise you can set up a new ward."))
        } @else {
            ul class="cards" {
                @for r in &rows {
                    li class="card" {
                        a class="card-link" href=(format!("/w/{}", r.get::<_, Uuid>(0))) {
                            strong { (r.get::<_, &str>(1)) }
                        }
                        p class="meta" { (r.get::<_, &str>(2)) }
                    }
                }
            }
        }
        p { a class="button" href="/wards/new" { "Set up a new ward" } }
    };
    Ok(page(&Chrome::user(&user).notice(q.notice.as_deref()), "Your wards", body).into_response())
}

const ROLE_CHOICES: &[&str] = &["Bishop", "First Counselor", "Second Counselor", "Executive Secretary", "Ward Clerk", "Assistant Clerk"];

const TIME_ZONES: &[&str] = &[
    "America/New_York",
    "America/Chicago",
    "America/Denver",
    "America/Phoenix",
    "America/Los_Angeles",
    "America/Anchorage",
    "Pacific/Honolulu",
    "America/Mexico_City",
    "America/Sao_Paulo",
    "Europe/London",
    "Europe/Berlin",
    "Africa/Lagos",
    "Asia/Manila",
    "Asia/Tokyo",
    "Australia/Sydney",
    "Pacific/Auckland",
    "UTC",
];

pub async fn new_form(user: CurrentUser) -> Response {
    let body = html! {
        section class="card narrow" {
            h1 { "Set up a new ward" }
            p { "You become the ward's access administrator, so you can invite the other leaders. Each ward's records are kept separate." }
            form method="post" action="/wards" {
                (csrf(&user))
                label for="name" { "Ward name" }
                input id="name" name="name" required maxlength="120" placeholder="Example: Cedar Hollow Ward";
                label for="timezone" { "Time zone" }
                select id="timezone" name="timezone" {
                    @for tz in TIME_ZONES {
                        option value=(tz) selected[*tz == "America/Denver"] { (tz) }
                    }
                }
                label for="role" { "Your calling in the ward" }
                select id="role" name="role" aria-describedby="role-hint" {
                    @for r in ROLE_CHOICES { option value=(r) { (r) } }
                    option value="" { "None (access administration only)" }
                }
                p id="role-hint" class="hint" { "Access administration alone does not show calling details; this role decides what else you can see." }
                button class="primary" type="submit" data-busy="Creating…" { "Create ward" }
            }
        }
    };
    page(&Chrome::user(&user), "Set up a new ward", body).into_response()
}

#[derive(Deserialize)]
pub struct CreateWard {
    csrf: String,
    name: String,
    timezone: String,
    role: String,
}

pub async fn create(State(state): State<AppState>, user: CurrentUser, Form(f): Form<CreateWard>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let name = required(&f.name, 120, "Ward name")?;
    if !TIME_ZONES.contains(&f.timezone.as_str()) {
        return Err(AppError::BadRequest("Choose a time zone from the list.".into()));
    }
    if !f.role.is_empty() && !ROLE_CHOICES.contains(&f.role.as_str()) {
        return Err(AppError::BadRequest("Choose your calling from the list.".into()));
    }
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward: Uuid = tx.query_one("select app.create_ward($1, $2, $3)", &[&name, &f.timezone, &f.role]).await?.get(0);
    tx.commit().await?;
    Ok(with_notice(&format!("/w/{ward}"), "ward_created"))
}

pub async fn about(MaybeUser(user): MaybeUser) -> Response {
    let chrome = match &user {
        Some(u) => Chrome::user(u),
        None => Chrome::bare(),
    };
    let body = html! {
        section class="card" {
            h1 { "About Ward Leadership Planner" }
            p { "Ward Leadership Planner is an independent tool that helps a ward's leaders plan sacrament meetings and follow callings, releases and ordinations from proposal to recording." }
            ul {
                li { "It is not made, endorsed or supported by any church." }
                li { "Workflow templates are local planning aids. They are not official instructions; follow your Church's handbook and your leaders." }
                li { "Marking an item as recorded is a note in this planner only. It does not update official Church records; record changes in the Church's official systems as usual." }
                li { "Do not store confidential interview notes here. This release has no place for them, on purpose." }
            }
        }
    };
    page(&chrome, "About", body).into_response()
}
