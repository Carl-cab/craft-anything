//! Workflow templates: local planning aids each ward can adjust.

use axum::Form;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use deadpool_postgres::Transaction;
use maud::html;
use serde::Deserialize;
use uuid::Uuid;

use super::business::{StepInfo, load_steps};
use super::layout::{Chrome, Section, csrf, page};
use super::{AppState, Fields, load_ward, required, with_notice};
use crate::auth::CurrentUser;
use crate::db;
use crate::domain::workflow::{StepType, kind_label};
use crate::error::{AppError, AppResult};
use crate::perms::Perm;

/// A fingerprint of the steps as the editor showed them. A save from an editor opened before
/// someone else's change no longer matches, and is refused rather than treating steps it never
/// showed as turned off.
fn revision(steps: &[StepInfo]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for s in steps {
        h.update(format!("{}|{}|{}|{}|{};", s.step.id, s.step.position, s.label, s.role_id, s.step.enabled));
    }
    hex::encode(h.finalize())
}

const AID_NOTE: &str =
    "Local planning aid. These steps help your ward coordinate; they are not official instructions. Follow the Church's handbook and your presiding leaders.";

#[derive(Deserialize, Default)]
pub struct NoticeQuery {
    notice: Option<String>,
}

fn step_type_text(t: StepType) -> &'static str {
    match t {
        StepType::Task => "Task",
        StepType::Presentation => "Presented in sacrament meeting",
        StepType::Recording => "Clerk records",
    }
}

/// Roles that can see callings, and so can be responsible for a step.
async fn eligible_roles(tx: &Transaction<'_>, ward: Uuid) -> AppResult<Vec<(Uuid, String)>> {
    Ok(tx
        .query(
            "select id, name from ward_roles where ward_id = $1 and archived_at is null
               and kind = any(array['bishopric','exec_secretary','clerk']::role_kind[])
             order by sort, name",
            &[&ward],
        )
        .await?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect())
}

pub async fn list(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Query(q): Query<NoticeQuery>) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ViewCallings)?;
    let templates = tx
        .query(
            "select id, kind, name from workflow_templates where ward_id = $1
             order by array_position(array['calling','release','ordination'], kind)",
            &[&ward.id],
        )
        .await?;
    let mut sections = Vec::new();
    for t in &templates {
        let steps = load_steps(&tx, ward.id, t.get(0)).await?;
        sections.push((t.get::<_, Uuid>(0), t.get::<_, String>(2), steps));
    }
    tx.commit().await?;
    let body = html! {
        h1 { "Workflows" }
        p class="notice info" { (AID_NOTE) }
        @for (id, name, steps) in &sections {
            section class="card" {
                h2 { (name) " " span class="badge muted" { "Local planning aid" } }
                ol class="steps" {
                    @for s in steps {
                        li class=(if s.step.enabled { "" } else { "off" }) {
                            (s.label) span class="meta" { " — " (s.role_name)
                                @if s.step.step_type != StepType::Task { " · " (step_type_text(s.step.step_type)) }
                                @if !s.step.enabled { " · turned off" } }
                        }
                    }
                }
                @if ward.can(Perm::ConfigureTemplates) {
                    a class="button" href=(ward.path(&format!("/templates/{id}"))) { "Adjust " (name.to_lowercase()) " steps" }
                }
            }
        }
    };
    Ok(page(&Chrome::ward(&user, &ward, Section::Templates).notice(q.notice.as_deref()), "Workflows", body).into_response())
}

pub async fn edit(State(state): State<AppState>, user: CurrentUser, Path((ward_id, id)): Path<(Uuid, Uuid)>) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ConfigureTemplates)?;
    let t = tx.query_opt("select kind, name from workflow_templates where id = $1 and ward_id = $2", &[&id, &ward.id]).await?.ok_or(AppError::NotFound)?;
    let steps = load_steps(&tx, ward.id, id).await?;
    let roles = eligible_roles(&tx, ward.id).await?;
    tx.commit().await?;
    let kind: String = t.get(0);
    let body = html! {
        p class="crumbs" { a href=(ward.path("/templates")) { "← Workflows" } }
        h1 { (kind_label(&kind)) " workflow" }
        p class="notice info" { (AID_NOTE) }
        form method="post" action=(ward.path(&format!("/templates/{id}"))) {
            (csrf(&user))
            input type="hidden" name="rev" value=(revision(&steps));
            ol class="program" {
                @for s in &steps {
                    li class="pitem" {
                        fieldset {
                            legend { (s.label) " " span class="meta" { "(" (step_type_text(s.step.step_type)) ")" } }
                            label class="choice" {
                                input type="checkbox" name=(format!("enabled:{}", s.step.id)) value="on" checked[s.step.enabled];
                                " This step applies in our ward"
                            }
                            label for=(format!("label-{}", s.step.id)) { "Step name" }
                            input id=(format!("label-{}", s.step.id)) name=(format!("label:{}", s.step.id)) value=(s.label) required maxlength="80";
                            label for=(format!("role-{}", s.step.id)) { "Responsible role" }
                            select id=(format!("role-{}", s.step.id)) name=(format!("role:{}", s.step.id)) {
                                @for (rid, rname) in &roles { option value=(rid) selected[*rid == s.role_id] { (rname) } }
                            }
                        }
                    }
                }
            }
            fieldset class="card" {
                legend { "Add a task step (optional)" }
                label for="new_label" { "Step name" }
                input id="new_label" name="new_label" maxlength="80";
                label for="new_role" { "Responsible role" }
                select id="new_role" name="new_role" { @for (rid, rname) in &roles { option value=(rid) { (rname) } } }
                label for="new_before" { "Place it before" }
                select id="new_before" name="new_before" {
                    @for s in &steps { option value=(s.step.id) selected[s.step.step_type == StepType::Recording] { (s.label) } }
                    @if !steps.iter().any(|s| s.step.step_type == StepType::Recording) { option value="end" { "the end" } }
                }
            }
            p class="hint" { "Items already in progress keep their current step. Turned-off steps are skipped when an item moves forward." }
            button class="primary" type="submit" data-busy="Saving…" { "Save workflow" }
        }
    };
    Ok(page(&Chrome::ward(&user, &ward, Section::Templates), "Adjust workflow", body).into_response())
}

pub async fn save(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, id)): Path<(Uuid, Uuid)>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> AppResult<Response> {
    let f = Fields(pairs);
    user.check_csrf(f.get("csrf").unwrap_or(""))?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ConfigureTemplates)?;
    tx.query_opt("select 1 from workflow_templates where id = $1 and ward_id = $2 for update", &[&id, &ward.id]).await?.ok_or(AppError::NotFound)?;
    let steps = load_steps(&tx, ward.id, id).await?;
    if f.get("rev") != Some(revision(&steps).as_str()) {
        return Err(AppError::BadRequest(
            "Not saved: someone else changed this workflow after you opened it. Reload the page to see their changes, then make yours again.".into(),
        ));
    }
    let roles = eligible_roles(&tx, ward.id).await?;
    let role_ok = |r: Option<Uuid>| {
        r.filter(|r| roles.iter().any(|(id, _)| id == r)).ok_or_else(|| AppError::BadRequest("Choose a responsible role from the list.".into()))
    };
    let mut enabled_count = 0;
    for s in &steps {
        let label = required(f.get(&format!("label:{}", s.step.id)).unwrap_or(&s.label), 80, "Step name")?;
        let role = role_ok(f.uuid(&format!("role:{}", s.step.id)).or(Some(s.role_id)))?;
        let enabled = f.checked(&format!("enabled:{}", s.step.id));
        enabled_count += usize::from(enabled);
        tx.execute(
            "update template_steps set label = $1, responsible_role_id = $2, enabled = $3 where id = $4 and ward_id = $5",
            &[&label, &role, &enabled, &s.step.id, &ward.id],
        )
        .await?;
    }
    let mut order: Vec<Uuid> = steps.iter().map(|s| s.step.id).collect();
    let new_label = f.text("new_label");
    if !new_label.is_empty() {
        let label = required(&new_label, 80, "Step name")?;
        let role = role_ok(f.uuid("new_role"))?;
        let new_id: Uuid = tx
            .query_one(
                "insert into template_steps (ward_id, template_id, position, label, step_type, responsible_role_id)
                 values ($1, $2, 0, $3, 'task', $4) returning id",
                &[&ward.id, &id, &label, &role],
            )
            .await?
            .get(0);
        let at = f.uuid("new_before").and_then(|b| order.iter().position(|x| *x == b)).unwrap_or(order.len());
        // Recording completes an item, so a step after it would never be reached.
        let recording = steps.iter().position(|s| s.step.step_type == StepType::Recording);
        if recording.is_some_and(|r| at > r) {
            return Err(AppError::BadRequest("Recording is the last step. Place the new step before it.".into()));
        }
        order.insert(at, new_id);
        enabled_count += 1;
    }
    if enabled_count == 0 {
        return Err(AppError::BadRequest("Keep at least one step turned on.".into()));
    }
    for (i, sid) in order.iter().enumerate() {
        let pos = 10 * i32::try_from(i + 1).unwrap_or(i32::MAX / 10);
        tx.execute("update template_steps set position = $1 where id = $2 and ward_id = $3", &[&pos, sid, &ward.id]).await?;
    }
    tx.commit().await?;
    Ok(with_notice(&ward.path("/templates"), "template_saved"))
}
