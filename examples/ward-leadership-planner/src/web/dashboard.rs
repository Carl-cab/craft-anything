//! The ward dashboard: next sacrament meeting, my assigned actions, business ready to present.

use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDate;
use maud::html;
use serde::Deserialize;
use uuid::Uuid;

use super::business::{ASSIGNED_TO_ROLES, READY_FOR_PRESENTATION, item_card, query_items};
use super::layout::{Chrome, Section, empty, long_date, page, relative};
use super::{AppState, load_ward};
use crate::auth::CurrentUser;
use crate::db;
use crate::domain::workflow::kind_label;
use crate::error::AppResult;
use crate::perms::Perm;

#[derive(Deserialize, Default)]
pub struct DashQuery {
    notice: Option<String>,
}

pub async fn show(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Query(q): Query<DashQuery>) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    let next_meeting: Option<(Uuid, NaiveDate, i64, i64)> = if ward.can(Perm::ViewPrograms) {
        tx.query_opt(
            "select m.id, m.meeting_date, count(pi.id),
                    count(pi.id) filter (where pi.kind in ('speaker', 'prayer') and pi.person_name = '')
             from meetings m left join program_items pi on pi.meeting_id = m.id
             where m.ward_id = $1 and m.meeting_date >= $2
             group by m.id order by m.meeting_date limit 1",
            &[&ward.id, &ward.today],
        )
        .await?
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
    } else {
        None
    };
    let (mine, ready, to_record) = if ward.can(Perm::ViewCallings) {
        let roles = ward.role_ids();
        let mine = query_items(&tx, ward.id, ASSIGNED_TO_ROLES, Some(&roles)).await?;
        let ready = query_items(&tx, ward.id, READY_FOR_PRESENTATION, None).await?;
        let to_record: i64 = tx
            .query_one(
                "select count(*) from business_items b join template_steps s on s.id = b.current_step_id
                 where b.ward_id = $1 and b.status = 'active' and s.step_type = 'recording'",
                &[&ward.id],
            )
            .await?
            .get(0);
        (mine, ready, to_record)
    } else {
        (Vec::new(), Vec::new(), 0)
    };
    tx.commit().await?;

    let role_names = ward.roles.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ");
    let body = html! {
        h1 { "Dashboard" }
        @if ward.can(Perm::ViewPrograms) {
            section class="card" aria-labelledby="next-h" {
                h2 id="next-h" { "Next sacrament meeting" }
                @match next_meeting {
                    Some((id, date, count, open)) => {
                        p class="lead" { (long_date(date)) " (" (relative(date, ward.today)) ")" }
                        p class="meta" { (count) " program items"
                            @if open > 0 { " · " span class="overdue" { (open) " speaker or prayer slots still unassigned" } } }
                        div class="actions" {
                            a class="button primary" href=(ward.path(&format!("/programs/{id}"))) { "Open program" }
                            a class="button" href=(ward.path(&format!("/programs/{id}/conduct"))) { "Conducting view" }
                        }
                    }
                    None => {
                        (empty("No upcoming program has been planned yet."))
                        @if ward.can(Perm::EditPrograms) {
                            a class="button primary" href=(ward.path("/programs")) { "Plan the next program" }
                        }
                    }
                }
            }
        }
        @if ward.can(Perm::ViewCallings) {
            section aria-labelledby="mine-h" {
                h2 id="mine-h" { "Actions for your roles (" (mine.len()) ")" }
                p class="hint" { "Assigned to: " (role_names) ". Work follows the role, so whoever holds a role next sees its open items." }
                @if mine.is_empty() { (empty("Nothing is waiting on your roles right now.")) }
                @else { ul class="cards" { @for r in &mine { (item_card(&ward, r)) } } }
            }
            section aria-labelledby="ready-h" {
                h2 id="ready-h" { "Business ready for presentation (" (ready.len()) ")" }
                @if ready.is_empty() { (empty("No callings, releases or ordinations are ready to present.")) }
                @else {
                    ul class="cards" {
                        @for r in &ready {
                            li class="card item" {
                                a class="card-link" href=(ward.path(&format!("/business/{}", r.id))) {
                                    strong { (r.person) } " · " (kind_label(&r.kind)) ": " (r.action)
                                }
                            }
                        }
                    }
                }
            }
            @if to_record > 0 {
                p class="notice info" { (to_record) " item(s) are ready for the clerk to record. "
                    a href=(ward.path("/records")) { "Open the clerk queue" } }
            }
        } @else if !ward.can(Perm::ViewPrograms) {
            section class="card" {
                h2 { "Access administration" }
                p { "Your role manages who can use this ward's planner. It does not include calling details or programs." }
                a class="button primary" href=(ward.path("/access")) { "Manage access" }
            }
        }
    };
    Ok(page(&Chrome::ward(&user, &ward, Section::Dashboard).notice(q.notice.as_deref()), "Dashboard", body).into_response())
}
