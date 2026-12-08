//! Announcements, shown in any program whose date falls within their start and end dates.

use axum::Form;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDate;
use maud::html;
use serde::Deserialize;
use uuid::Uuid;

use super::layout::{Chrome, Section, csrf, empty, page, short_date};
use super::{AppState, bounded, load_ward, parse_date, required, with_notice};
use crate::auth::CurrentUser;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::perms::Perm;

#[derive(Deserialize, Default)]
pub struct NoticeQuery {
    notice: Option<String>,
}

pub async fn list(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Query(q): Query<NoticeQuery>) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ViewPrograms)?;
    let rows = tx
        .query(
            "select id, title, body, starts_on, ends_on from announcements
             where ward_id = $1 and ends_on >= $2::date - 30 order by starts_on, title",
            &[&ward.id, &ward.today],
        )
        .await?;
    tx.commit().await?;
    let can_edit = ward.can(Perm::ManageAnnouncements);
    let today = ward.today;
    let groups: [(&str, Vec<_>); 3] = [
        ("Current", rows.iter().filter(|r| r.get::<_, NaiveDate>(3) <= today && r.get::<_, NaiveDate>(4) >= today).collect()),
        ("Scheduled", rows.iter().filter(|r| r.get::<_, NaiveDate>(3) > today).collect()),
        ("Ended recently", rows.iter().filter(|r| r.get::<_, NaiveDate>(4) < today).collect()),
    ];
    let body = html! {
        h1 { "Announcements" }
        p class="hint" { "A program's announcements item lists every announcement whose dates include the meeting date." }
        @for (title, list) in &groups {
            section aria-label=(title) {
                h2 { (title) }
                @if list.is_empty() { (empty("None.")) } @else {
                    ul class="cards" {
                        @for r in list {
                            li class="card item" {
                                p { strong { (r.get::<_, &str>(1)) } }
                                @if !r.get::<_, &str>(2).is_empty() { p { (r.get::<_, &str>(2)) } }
                                p class="meta" { (short_date(r.get(3))) " to " (short_date(r.get(4))) }
                                @if can_edit {
                                    form method="post" action=(ward.path(&format!("/announcements/{}/delete", r.get::<_, Uuid>(0)))) class="inline" {
                                        (csrf(&user))
                                        button class="danger-link" type="submit" aria-label=(format!("Delete announcement {}", r.get::<_, &str>(1))) { "Delete" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        @if can_edit {
            section class="card" aria-labelledby="add-h" {
                h2 id="add-h" { "Add an announcement" }
                form method="post" action=(ward.path("/announcements")) {
                    (csrf(&user))
                    label for="title" { "Title" }
                    input id="title" name="title" required maxlength="160";
                    label for="body" { "Details (optional)" }
                    textarea id="body" name="body" rows="3" maxlength="2000" {}
                    div class="grid-form" {
                        div { label for="starts_on" { "First Sunday to include" }
                            input id="starts_on" name="starts_on" type="date" required value=(today.format("%Y-%m-%d")); }
                        div { label for="ends_on" { "Last Sunday to include" }
                            input id="ends_on" name="ends_on" type="date" required; }
                    }
                    button class="primary" type="submit" data-busy="Saving…" { "Add announcement" }
                }
            }
        }
    };
    Ok(page(&Chrome::ward(&user, &ward, Section::Announcements).notice(q.notice.as_deref()), "Announcements", body).into_response())
}

#[derive(Deserialize)]
pub struct AddForm {
    csrf: String,
    title: String,
    body: String,
    starts_on: String,
    ends_on: String,
}

pub async fn create(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Form(f): Form<AddForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let title = required(&f.title, 160, "Title")?;
    let body = bounded(&f.body, 2000, "Details")?;
    let starts = parse_date(&f.starts_on, "First Sunday")?;
    let ends = parse_date(&f.ends_on, "Last Sunday")?;
    if ends < starts {
        return Err(AppError::BadRequest("The last Sunday must be on or after the first.".into()));
    }
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageAnnouncements)?;
    tx.execute(
        "insert into announcements (ward_id, title, body, starts_on, ends_on, created_by) values ($1, $2, $3, $4, $5, $6)",
        &[&ward.id, &title, &body, &starts, &ends, &user.id],
    )
    .await?;
    tx.commit().await?;
    Ok(with_notice(&ward.path("/announcements"), "announcement_added"))
}

#[derive(Deserialize)]
pub struct CsrfForm {
    csrf: String,
}

pub async fn delete(State(state): State<AppState>, user: CurrentUser, Path((ward_id, id)): Path<(Uuid, Uuid)>, Form(f): Form<CsrfForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageAnnouncements)?;
    let n = tx.execute("delete from announcements where id = $1 and ward_id = $2", &[&id, &ward.id]).await?;
    if n == 0 {
        return Err(AppError::NotFound);
    }
    tx.commit().await?;
    Ok(with_notice(&ward.path("/announcements"), "announcement_deleted"))
}
