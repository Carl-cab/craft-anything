//! Callings, releases and ordinations: the tracker, item pages and the clerk's queue.

use axum::Form;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDate;
use deadpool_postgres::Transaction;
use maud::{Markup, html};
use serde::Deserialize;
use uuid::Uuid;

use super::layout::{Chrome, Section, csrf, empty, idempotency_key, page, relative, short_date};
use super::{AppState, WardCtx, bounded, load_ward, optional_date, required, with_notice};
use crate::auth::CurrentUser;
use crate::db;
use crate::domain::workflow::{self, Status, Step, StepType, kind_label};
use crate::error::{AppError, AppResult};
use crate::perms::{Perm, RoleKind};

// Shared queries --------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct BusinessRow {
    pub id: Uuid,
    pub kind: String,
    pub person: String,
    pub action: String,
    pub status: Status,
    pub step_id: Uuid,
    pub step_label: String,
    pub step_type: StepType,
    pub role_id: Uuid,
    pub role_name: String,
    pub due_on: Option<NaiveDate>,
    pub template_id: Uuid,
    /// Ward-local date of the presentation, if it has been presented.
    pub presented_on: Option<NaiveDate>,
}

const BUSINESS_SELECT: &str = "
    select b.id, b.kind, b.person_name, b.proposed_action, b.status, s.id, s.label, s.step_type,
           r.id, r.name, b.due_on, b.template_id,
           (select (max(e.occurred_at) at time zone w.timezone)::date from business_events e
             where e.item_id = b.id and e.event_type = 'presented')
    from business_items b
    join wards w on w.id = b.ward_id
    join template_steps s on s.id = b.current_step_id
    join ward_roles r on r.id = b.responsible_role_id
    where b.ward_id = $1";

fn business_row(r: &tokio_postgres::Row) -> BusinessRow {
    BusinessRow {
        id: r.get(0),
        kind: r.get(1),
        person: r.get(2),
        action: r.get(3),
        status: Status::from_db(r.get(4)),
        step_id: r.get(5),
        step_label: r.get(6),
        step_type: StepType::from_db(r.get(7)),
        role_id: r.get(8),
        role_name: r.get(9),
        due_on: r.get(10),
        template_id: r.get(11),
        presented_on: r.get(12),
    }
}

/// Items in the ward matching `filter`, a fixed SQL fragment (never user input) that may use $2.
pub async fn query_items(
    tx: &Transaction<'_>,
    ward: Uuid,
    filter: &str,
    arg: Option<&(dyn tokio_postgres::types::ToSql + Sync)>,
) -> AppResult<Vec<BusinessRow>> {
    let sql = format!("{BUSINESS_SELECT} {filter}");
    let rows = match arg {
        Some(a) => tx.query(&sql, &[&ward, a]).await?,
        None => tx.query(&sql, &[&ward]).await?,
    };
    Ok(rows.iter().map(business_row).collect())
}

pub const READY_FOR_PRESENTATION: &str = "and b.status = 'active' and s.step_type = 'presentation' order by b.created_at";

/// Open work assigned to any of the roles in $2.
pub const ASSIGNED_TO_ROLES: &str = "and b.status = 'active' and b.responsible_role_id = any($2) order by b.due_on nulls last, b.created_at";

pub async fn load_item(tx: &Transaction<'_>, ward: Uuid, id: Uuid) -> AppResult<BusinessRow> {
    query_items(tx, ward, "and b.id = $2", Some(&id)).await?.into_iter().next().ok_or(AppError::NotFound)
}

#[derive(Clone, Debug)]
pub struct StepInfo {
    pub step: Step,
    pub label: String,
    pub role_id: Uuid,
    pub role_name: String,
}

pub async fn load_steps(tx: &Transaction<'_>, ward: Uuid, template: Uuid) -> AppResult<Vec<StepInfo>> {
    let rows = tx
        .query(
            "select s.id, s.position, s.enabled, s.step_type, s.label, r.id, r.name
             from template_steps s join ward_roles r on r.id = s.responsible_role_id
             where s.ward_id = $1 and s.template_id = $2 order by s.position",
            &[&ward, &template],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| StepInfo {
            step: Step { id: r.get(0), position: r.get(1), enabled: r.get(2), step_type: StepType::from_db(r.get(3)) },
            label: r.get(4),
            role_id: r.get(5),
            role_name: r.get(6),
        })
        .collect())
}

/// The next step after `current`, with its label and role.
pub fn next_info(steps: &[StepInfo], current: Uuid) -> Option<&StepInfo> {
    let plain: Vec<Step> = steps.iter().map(|s| s.step.clone()).collect();
    let next = workflow::next_step(&plain, current)?.id;
    steps.iter().find(|s| s.step.id == next)
}

/// Whether a request with this idempotency key was already applied.
pub async fn already_applied(tx: &Transaction<'_>, ward: Uuid, idem: Uuid) -> AppResult<bool> {
    Ok(tx.query_opt("select 1 from business_events where ward_id = $1 and idempotency_key = $2", &[&ward, &idem]).await?.is_some())
}

pub struct NewEvent<'a> {
    pub item: Uuid,
    pub event_type: &'a str,
    pub from_step: Option<Uuid>,
    pub to_step: Option<Uuid>,
    pub note: &'a str,
    pub meeting: Option<Uuid>,
    pub idem: Option<Uuid>,
}

/// Appends to an item's history. Returns false when the idempotency key or the one-presentation
/// rule says it already happened.
pub async fn add_event(tx: &Transaction<'_>, ward: &WardCtx, user: &CurrentUser, role_name: &str, e: NewEvent<'_>) -> AppResult<bool> {
    let n = tx
        .execute(
            "insert into business_events (ward_id, item_id, event_type, from_step_id, to_step_id, note,
                 actor_user_id, actor_name, actor_role_name, meeting_id, idempotency_key)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             on conflict do nothing",
            &[&ward.id, &e.item, &e.event_type, &e.from_step, &e.to_step, &e.note, &user.id, &user.display_name, &role_name, &e.meeting, &e.idem],
        )
        .await?;
    Ok(n == 1)
}

/// Locks an item for a state change and returns (status, current step, template).
async fn lock_item(tx: &Transaction<'_>, ward: Uuid, id: Uuid) -> AppResult<(Status, Uuid, Uuid)> {
    let r = tx
        .query_opt(
            "select status, current_step_id, template_id from business_items
             where id = $1 and ward_id = $2 for update",
            &[&id, &ward],
        )
        .await?
        .ok_or(AppError::NotFound)?;
    Ok((Status::from_db(r.get(0)), r.get(1), r.get(2)))
}

/// Moves a locked item to its next step (or completes it). Returns the step it moved to.
pub async fn move_to_next(tx: &Transaction<'_>, ward: Uuid, item: Uuid, steps: &[StepInfo], current: Uuid) -> AppResult<Option<StepInfo>> {
    match next_info(steps, current) {
        Some(next) => {
            tx.execute(
                "update business_items set current_step_id = $1, responsible_role_id = $2, updated_at = now()
                 where id = $3 and ward_id = $4",
                &[&next.step.id, &next.role_id, &item, &ward],
            )
            .await?;
            Ok(Some(next.clone()))
        }
        None => {
            tx.execute("update business_items set status = 'completed', updated_at = now() where id = $1 and ward_id = $2", &[&item, &ward]).await?;
            Ok(None)
        }
    }
}

/// Wording a leader can read when presenting. Plain suggestions in our own words.
pub fn presentation_text(kind: &str, person: &str, action: &str) -> String {
    match kind {
        "release" => format!("{person} has been released as {action}. All who wish to thank them for their service may show it."),
        "ordination" => format!("We propose that {person} be ordained {action}. All in favor may show it. Any opposed may show it."),
        _ => format!("{person} has been called as {action}, and we propose that they be sustained. All in favor may show it. Any opposed may show it."),
    }
}

fn status_badge(row: &BusinessRow) -> Markup {
    let (class, text) = match row.status {
        Status::Active if row.step_type == StepType::Presentation => ("badge ready", "Ready to present".to_string()),
        Status::Active if row.step_type == StepType::Recording => ("badge ready", "Ready to record".to_string()),
        Status::Active => ("badge", row.step_label.clone()),
        Status::Deferred => ("badge muted", "Deferred".to_string()),
        Status::Cancelled => ("badge muted", "Cancelled".to_string()),
        Status::Completed => ("badge done", "Completed".to_string()),
    };
    html! { span class=(class) { (text) } }
}

pub fn due_text(due: Option<NaiveDate>, today: NaiveDate) -> Markup {
    html! {
        @if let Some(d) = due {
            @if d < today {
                span class="overdue" { "Overdue: due " (short_date(d)) }
            } @else {
                span { "Due " (short_date(d)) " (" (relative(d, today)) ")" }
            }
        }
    }
}

pub fn item_card(ward: &WardCtx, row: &BusinessRow) -> Markup {
    html! {
        li class="card item" {
            a class="card-link" href=(ward.path(&format!("/business/{}", row.id))) {
                strong { (row.person) }
                span class="sep" { " · " }
                span { (kind_label(&row.kind)) ": " (row.action) }
            }
            p class="meta" {
                (status_badge(row))
                " Next: " (row.step_label) " — " (row.role_name)
                @if row.due_on.is_some() { " · " (due_text(row.due_on, ward.today)) }
            }
        }
    }
}

// Tracker ---------------------------------------------------------------------------------------

#[derive(Deserialize, Default)]
pub struct ListQuery {
    show: Option<String>,
    notice: Option<String>,
}

pub async fn list(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Query(q): Query<ListQuery>) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ViewCallings)?;
    let show = q.show.as_deref().unwrap_or("open");
    let filter = match show {
        "ready" => READY_FOR_PRESENTATION,
        "done" => "and b.status in ('completed', 'cancelled') order by b.updated_at desc limit 100",
        "all" => "order by b.updated_at desc limit 200",
        _ => "and b.status in ('active', 'deferred') order by b.status, b.due_on nulls last, b.created_at",
    };
    let rows = query_items(&tx, ward.id, filter, None).await?;
    tx.commit().await?;
    let tab = |key: &str, label: &str| {
        let href = ward.path(&format!("/business?show={key}"));
        html! {
            li { @if show == key { a href=(href) aria-current="page" { (label) } } @else { a href=(href) { (label) } } }
        }
    };
    let body = html! {
        div class="title-row" {
            h1 { "Callings, releases & ordinations" }
            @if ward.can(Perm::ManageCallings) {
                a class="button primary" href=(ward.path("/business/new")) { "Add an item" }
            }
        }
        nav class="tabs" aria-label="Filter items" {
            ul { (tab("open", "Open")) (tab("ready", "Ready to present")) (tab("done", "Finished")) (tab("all", "All")) }
        }
        @if rows.is_empty() {
            (empty(match show {
                "ready" => "Nothing is ready to present. Items appear here when they reach their presentation step.",
                "done" => "No finished items yet.",
                _ => "No open items. Add a calling, release or ordination to start tracking it.",
            }))
        } @else {
            ul class="cards" { @for r in &rows { (item_card(&ward, r)) } }
        }
    };
    Ok(page(&Chrome::ward(&user, &ward, Section::Business).notice(q.notice.as_deref()), "Callings", body).into_response())
}

pub async fn new_form(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageCallings)?;
    tx.commit().await?;
    let body = html! {
        section class="card narrow" {
            h1 { "Add an item" }
            form method="post" action=(ward.path("/business")) {
                (csrf(&user)) (idempotency_key())
                fieldset {
                    legend { "Type" }
                    label class="choice" { input type="radio" name="kind" value="calling" checked; " Calling" }
                    label class="choice" { input type="radio" name="kind" value="release"; " Release" }
                    label class="choice" { input type="radio" name="kind" value="ordination"; " Ordination" }
                }
                label for="person" { "Person's name" }
                input id="person" name="person" required maxlength="120" autocomplete="off";
                label for="action" { "Calling, release or office" }
                input id="action" name="action" required maxlength="200" aria-describedby="action-hint" autocomplete="off";
                p id="action-hint" class="hint" { "For example: Primary teacher, Ward choir director, or to the office of teacher." }
                label for="due" { "Due date (optional)" }
                input id="due" name="due" type="date";
                p class="hint" { "Do not enter confidential interview notes. This planner keeps only what is needed to coordinate." }
                button class="primary" type="submit" data-busy="Adding…" { "Add item" }
            }
        }
    };
    Ok(page(&Chrome::ward(&user, &ward, Section::Business), "Add an item", body).into_response())
}

#[derive(Deserialize)]
pub struct CreateForm {
    csrf: String,
    idem: Uuid,
    kind: String,
    person: String,
    action: String,
    due: String,
}

pub async fn create(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Form(f): Form<CreateForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    if !matches!(f.kind.as_str(), "calling" | "release" | "ordination") {
        return Err(AppError::BadRequest("Choose calling, release or ordination.".into()));
    }
    let person = required(&f.person, 120, "Person's name")?;
    let action = required(&f.action, 200, "Calling, release or office")?;
    let due = optional_date(&f.due, "Due date")?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageCallings)?;
    // Two submissions of the same form (a double tap, a retry) wait for each other here, so the
    // second finds the first one's item instead of creating another.
    tx.execute("select pg_advisory_xact_lock(hashtextextended('wlp-idem:' || $1::uuid::text, 0))", &[&f.idem]).await?;
    if let Some(r) = tx.query_opt("select item_id from business_events where ward_id = $1 and idempotency_key = $2", &[&ward.id, &f.idem]).await? {
        let id: Uuid = r.get(0);
        return Ok(with_notice(&ward.path(&format!("/business/{id}")), "item_created"));
    }
    let template: Uuid =
        tx.query_opt("select id from workflow_templates where ward_id = $1 and kind = $2", &[&ward.id, &f.kind]).await?.ok_or(AppError::NotFound)?.get(0);
    let steps = load_steps(&tx, ward.id, template).await?;
    let plain: Vec<Step> = steps.iter().map(|s| s.step.clone()).collect();
    let first_id =
        workflow::first_step(&plain).ok_or_else(|| AppError::BadRequest("This workflow has no enabled steps. Turn one on under Workflows.".into()))?.id;
    let first = steps.iter().find(|s| s.step.id == first_id).ok_or(AppError::NotFound)?;
    let id: Uuid = tx
        .query_one(
            "insert into business_items (ward_id, template_id, kind, person_name, proposed_action,
                 responsible_role_id, current_step_id, due_on, created_by)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9) returning id",
            &[&ward.id, &template, &f.kind, &person, &action, &first.role_id, &first.step.id, &due, &user.id],
        )
        .await?
        .get(0);
    let role = ward.acting_role(Perm::ManageCallings);
    add_event(
        &tx,
        &ward,
        &user,
        &role,
        NewEvent { item: id, event_type: "created", from_step: None, to_step: Some(first.step.id), note: "", meeting: None, idem: Some(f.idem) },
    )
    .await?;
    tx.commit().await?;
    Ok(with_notice(&ward.path(&format!("/business/{id}")), "item_created"))
}

// Item page -------------------------------------------------------------------------------------

#[derive(Deserialize, Default)]
pub struct NoticeQuery {
    notice: Option<String>,
}

fn event_text(kind: &str, from: Option<&str>, to: Option<&str>, meeting: Option<NaiveDate>) -> String {
    match kind {
        "created" => format!("Added at step: {}", to.unwrap_or("—")),
        "advanced" => match to {
            Some(t) => format!("{} done; moved to {t}", from.unwrap_or("Step")),
            None => format!("{} done; item completed", from.unwrap_or("Last step")),
        },
        "presented" => {
            let when = meeting.map(|d| format!(" in sacrament meeting on {}", short_date(d))).unwrap_or_default();
            match to {
                Some(t) => format!("Presented{when}; moved to {t}"),
                None => format!("Presented{when}; item completed"),
            }
        }
        "recorded" => "Marked as recorded in this planner (not an official Church record)".into(),
        "deferred" => "Deferred".into(),
        "resumed" => "Resumed".into(),
        "cancelled" => "Cancelled".into(),
        "reassigned" => "Responsible role changed".into(),
        other => other.to_string(),
    }
}

pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, id)): Path<(Uuid, Uuid)>,
    Query(q): Query<NoticeQuery>,
) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ViewCallings)?;
    let item = load_item(&tx, ward.id, id).await?;
    let steps = load_steps(&tx, ward.id, item.template_id).await?;
    let history = tx
        .query(
            "select e.event_type, e.note, e.actor_name, e.actor_role_name,
                    to_char(e.occurred_at at time zone w.timezone, 'Mon FMDD, YYYY \"at\" FMHH12:MI AM'),
                    fs.label, ts.label, m.meeting_date
             from business_events e
             join wards w on w.id = e.ward_id
             left join template_steps fs on fs.id = e.from_step_id
             left join template_steps ts on ts.id = e.to_step_id
             left join meetings m on m.id = e.meeting_id
             where e.item_id = $1 and e.ward_id = $2
             order by e.occurred_at, e.event_type = 'created' desc",
            &[&item.id, &ward.id],
        )
        .await?;
    let roles = tx
        .query(
            "select id, name from ward_roles where ward_id = $1 and archived_at is null
               and kind = any(array['bishopric','exec_secretary','clerk']::role_kind[])
             order by sort, name",
            &[&ward.id],
        )
        .await?;
    tx.commit().await?;

    let allowed = workflow::allowed(item.status, item.step_type);
    let manage = ward.can(Perm::ManageCallings);
    let next = next_info(&steps, item.step_id);
    let current_pos = steps.iter().find(|s| s.step.id == item.step_id).map(|s| s.step.position);
    let action_form = |action: &str, label: &str, class: &str| {
        html! {
            form method="post" action=(ward.path(&format!("/business/{}/action", item.id))) class="inline" {
                (csrf(&user)) (idempotency_key())
                input type="hidden" name="expected_step" value=(item.step_id);
                input type="hidden" name="expected_status" value=(item.status.as_db());
                input type="hidden" name="action" value=(action);
                button class=(class) type="submit" data-busy="Saving…" { (label) }
            }
        }
    };
    let body = html! {
        p class="crumbs" { a href=(ward.path("/business")) { "← All items" } }
        h1 { (item.person) }
        p class="lead" { (kind_label(&item.kind)) ": " (item.action) }
        dl class="facts" {
            dt { "Status" } dd { (status_badge(&item)) " " (item.status.label()) }
            dt { "Current step" } dd { (item.step_label) }
            dt { "Responsible role" } dd { (item.role_name) }
            @if item.due_on.is_some() { dt { "Due" } dd { (due_text(item.due_on, ward.today)) } }
        }
        @if item.status == Status::Active && item.step_type == StepType::Presentation {
            p class="notice info" { "Ready to present. It appears in the next program's ward business; confirm it from the conducting view after presenting." }
        }
        @if item.status == Status::Active && item.step_type == StepType::Recording {
            p class="notice info" { "Ready for the clerk to record. It is in the clerk queue." }
        }
        @if manage && (allowed.advance || allowed.defer || allowed.resume || allowed.cancel) {
            section class="card" aria-labelledby="actions-h" {
                h2 id="actions-h" { "Actions" }
                div class="actions" {
                    @if allowed.advance {
                        (action_form("advance", &match next {
                            Some(n) => format!("Mark “{}” done → {}", item.step_label, n.label),
                            None => format!("Mark “{}” done and complete", item.step_label),
                        }, "primary"))
                    }
                    @if allowed.resume { (action_form("resume", "Resume", "primary")) }
                    @if allowed.defer { (action_form("defer", "Defer", "secondary")) }
                    @if allowed.cancel { (action_form("cancel", "Cancel item", "danger")) }
                }
                @if item.status == Status::Active {
                    form method="post" action=(ward.path(&format!("/business/{}/action", item.id))) class="row-form" {
                        (csrf(&user)) (idempotency_key())
                        input type="hidden" name="expected_step" value=(item.step_id);
                        input type="hidden" name="expected_status" value=(item.status.as_db());
                        input type="hidden" name="action" value="reassign";
                        label for="role" { "Assign this step to" }
                        select id="role" name="role" {
                            @for r in &roles {
                                option value=(r.get::<_, Uuid>(0)) selected[r.get::<_, Uuid>(0) == item.role_id] { (r.get::<_, &str>(1)) }
                            }
                        }
                        button class="secondary" type="submit" data-busy="Saving…" { "Change role" }
                    }
                }
            }
        }
        section aria-labelledby="steps-h" {
            h2 id="steps-h" { "Steps" }
            ol class="steps" {
                @for s in steps.iter().filter(|s| s.step.enabled || s.step.id == item.step_id) {
                    @let done = item.status == Status::Completed || current_pos.is_some_and(|p| s.step.position < p);
                    @let current = s.step.id == item.step_id && item.status != Status::Completed;
                    li class=(if current { "current" } else if done { "done" } else { "" }) aria-current=[current.then_some("step")] {
                        span class="step-label" { (s.label) }
                        span class="meta" { " — " (s.role_name)
                            @if done { " · done" } @if current { " · current" } }
                    }
                }
            }
        }
        section aria-labelledby="hist-h" {
            h2 id="hist-h" { "History" }
            ol class="history" {
                @for h in &history {
                    li {
                        span class="when" { (h.get::<_, &str>(4)) }
                        " " (event_text(h.get(0), h.get(5), h.get(6), h.get(7)))
                        span class="who" { " — " (h.get::<_, &str>(2))
                            @if !h.get::<_, &str>(3).is_empty() { " (" (h.get::<_, &str>(3)) ")" } }
                        @if !h.get::<_, &str>(1).is_empty() { p class="note" { (h.get::<_, &str>(1)) } }
                    }
                }
            }
        }
    };
    Ok(page(&Chrome::ward(&user, &ward, Section::Business).notice(q.notice.as_deref()), &item.person, body).into_response())
}

#[derive(Deserialize)]
pub struct ActForm {
    csrf: String,
    idem: Uuid,
    action: String,
    expected_step: Uuid,
    expected_status: String,
    note: Option<String>,
    role: Option<Uuid>,
}

pub async fn act(State(state): State<AppState>, user: CurrentUser, Path((ward_id, id)): Path<(Uuid, Uuid)>, Form(f): Form<ActForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let note = bounded(f.note.as_deref().unwrap_or(""), 500, "Note")?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageCallings)?;
    let back = ward.path(&format!("/business/{id}"));
    let (status, step, template) = lock_item(&tx, ward.id, id).await?;
    if already_applied(&tx, ward.id, f.idem).await? {
        return Ok(with_notice(&back, "saved"));
    }
    if step != f.expected_step || status.as_db() != f.expected_status {
        return Ok(with_notice(&back, "stale"));
    }
    let steps = load_steps(&tx, ward.id, template).await?;
    let step_type = steps.iter().find(|s| s.step.id == step).map_or(StepType::Task, |s| s.step.step_type);
    let allowed = workflow::allowed(status, step_type);
    let role = ward.acting_role(Perm::ManageCallings);
    let event = |event_type, to_step| NewEvent { item: id, event_type, from_step: Some(step), to_step, note: &note, meeting: None, idem: Some(f.idem) };
    let code = match f.action.as_str() {
        "advance" if allowed.advance => {
            let next = move_to_next(&tx, ward.id, id, &steps, step).await?;
            add_event(&tx, &ward, &user, &role, event("advanced", next.map(|n| n.step.id))).await?;
            "advanced"
        }
        "defer" if allowed.defer => {
            tx.execute("update business_items set status = 'deferred', updated_at = now() where id = $1", &[&id]).await?;
            add_event(&tx, &ward, &user, &role, event("deferred", None)).await?;
            "deferred"
        }
        "resume" if allowed.resume => {
            tx.execute("update business_items set status = 'active', updated_at = now() where id = $1", &[&id]).await?;
            add_event(&tx, &ward, &user, &role, event("resumed", None)).await?;
            "resumed"
        }
        "cancel" if allowed.cancel => {
            tx.execute("update business_items set status = 'cancelled', updated_at = now() where id = $1", &[&id]).await?;
            add_event(&tx, &ward, &user, &role, event("cancelled", None)).await?;
            "cancelled"
        }
        "reassign" if status == Status::Active => {
            let new_role = f.role.ok_or_else(|| AppError::BadRequest("Choose a role.".into()))?;
            let row = tx
                .query_opt("select name, kind::text from ward_roles where id = $1 and ward_id = $2", &[&new_role, &ward.id])
                .await?
                .ok_or_else(|| AppError::BadRequest("Choose a role from this ward.".into()))?;
            let kind = RoleKind::from_db(row.get(1));
            if !kind.is_some_and(|k| k.perms().contains(&Perm::ViewCallings)) {
                return Err(AppError::BadRequest("That role cannot see callings, so it cannot be responsible for one.".into()));
            }
            tx.execute("update business_items set responsible_role_id = $1, updated_at = now() where id = $2", &[&new_role, &id]).await?;
            let text = format!("Now assigned to {}", row.get::<_, &str>(0));
            add_event(&tx, &ward, &user, &role, NewEvent { note: &text, ..event("reassigned", Some(step)) }).await?;
            "reassigned"
        }
        _ => return Ok(with_notice(&back, "stale")),
    };
    tx.commit().await?;
    Ok(with_notice(&back, code))
}

// Clerk queue -----------------------------------------------------------------------------------

pub async fn clerk_queue(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Query(q): Query<NoticeQuery>) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ViewCallings)?;
    let ready = query_items(&tx, ward.id, "and b.status = 'active' and s.step_type = 'recording' order by b.updated_at", None).await?;
    let waiting = query_items(
        &tx,
        ward.id,
        "and b.status in ('active', 'deferred') and s.step_type = 'task'
         and exists (select 1 from business_events e where e.item_id = b.id and e.event_type = 'presented')
         order by b.updated_at",
        None,
    )
    .await?;
    let recorded = query_items(
        &tx,
        ward.id,
        "and b.status = 'completed'
         and exists (select 1 from business_events e where e.item_id = b.id and e.event_type = 'recorded'
                     and e.occurred_at > now() - interval '60 days')
         order by b.updated_at desc",
        None,
    )
    .await?;
    tx.commit().await?;
    let can_record = ward.can(Perm::RecordCallings);
    let body = html! {
        h1 { "Clerk queue" }
        p class="notice info" {
            "“Recorded” here is a note in this planner only. It does not update official Church records; record each change in the Church's official system as you normally would."
        }
        section aria-labelledby="ready-h" {
            h2 id="ready-h" { "Ready to record (" (ready.len()) ")" }
            @if ready.is_empty() {
                (empty("Nothing is ready to record."))
            } @else {
                ul class="cards" {
                    @for r in &ready {
                        li class="card item" id=(format!("item-{}", r.id)) {
                            p { strong { (r.person) } " · " (kind_label(&r.kind)) ": " (r.action) }
                            p class="meta" {
                                span class="badge ready" { "Ready to record" }
                                @if let Some(d) = r.presented_on { " Presented " (short_date(d)) }
                            }
                            @if can_record {
                                form method="post" action=(ward.path(&format!("/business/{}/record", r.id))) class="confirm-form" {
                                    (csrf(&user)) (idempotency_key())
                                    input type="hidden" name="expected_step" value=(r.step_id);
                                    button class="primary" type="submit" data-busy="Saving…" { "Mark as recorded" }
                                }
                            }
                        }
                    }
                }
            }
        }
        section aria-labelledby="waiting-h" {
            h2 id="waiting-h" { "Presented, not ready to record yet (" (waiting.len()) ")" }
            @if waiting.is_empty() {
                (empty("Nothing is waiting on another step."))
            } @else {
                ul class="cards" {
                    @for r in &waiting {
                        li class="card item" {
                            p { strong { (r.person) } " · " (kind_label(&r.kind)) ": " (r.action) }
                            p class="meta" {
                                span class="badge waiting" { "Awaiting " (r.step_label.to_lowercase()) }
                                " " (r.role_name)
                                @if r.status == Status::Deferred { " · deferred" }
                            }
                        }
                    }
                }
            }
        }
        section aria-labelledby="done-h" {
            h2 id="done-h" { "Recorded in the last 60 days" }
            @if recorded.is_empty() { (empty("None yet.")) } @else {
                ul class="plain" { @for r in &recorded { li { (r.person) " · " (r.action) } } }
            }
        }
    };
    Ok(page(&Chrome::ward(&user, &ward, Section::Records).notice(q.notice.as_deref()), "Clerk queue", body).into_response())
}

#[derive(Deserialize)]
pub struct RecordForm {
    csrf: String,
    idem: Uuid,
    expected_step: Uuid,
}

pub async fn record(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, id)): Path<(Uuid, Uuid)>,
    Form(f): Form<RecordForm>,
) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::RecordCallings)?;
    let back = ward.path("/records");
    if already_applied(&tx, ward.id, f.idem).await? {
        return Ok(with_notice(&back, "already_recorded"));
    }
    // Check readiness before locking: a clerk's row lock only reaches items at their recording
    // step (row-level security), so an item that moved on would otherwise look "not found".
    let seen = load_item(&tx, ward.id, id).await?;
    if seen.status == Status::Completed && seen.step_id == f.expected_step {
        return Ok(with_notice(&back, "already_recorded"));
    }
    if seen.step_id != f.expected_step || !workflow::ready_for_recording(seen.status, seen.step_type) {
        return Ok(with_notice(&back, "stale"));
    }
    let (status, step) = match lock_item(&tx, ward.id, id).await {
        Ok((status, step, _)) => (status, step),
        Err(AppError::NotFound) => return Ok(with_notice(&back, "stale")),
        Err(e) => return Err(e),
    };
    if step != f.expected_step || status != Status::Active {
        return Ok(with_notice(&back, "stale"));
    }
    tx.execute("update business_items set status = 'completed', updated_at = now() where id = $1 and ward_id = $2", &[&id, &ward.id]).await?;
    let role = ward.acting_role(Perm::RecordCallings);
    add_event(
        &tx,
        &ward,
        &user,
        &role,
        NewEvent { item: id, event_type: "recorded", from_step: Some(step), to_step: None, note: "", meeting: None, idem: Some(f.idem) },
    )
    .await?;
    tx.commit().await?;
    Ok(with_notice(&back, "recorded"))
}
