//! Sacrament meeting programs: list, create or copy, edit, conduct, confirm presentation.

use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{Days, NaiveDate};
use deadpool_postgres::Transaction;
use maud::{Markup, html};
use serde::Deserialize;
use uuid::Uuid;

use super::business::{self, NewEvent, READY_FOR_PRESENTATION, add_event, load_steps, move_to_next, presentation_text, query_items};
use super::layout::{Chrome, Section, csrf, empty, idempotency_key, long_date, notice_banner, page, pulpit_page, relative, short_date};
use super::{AppState, Fields, WardCtx, bounded, load_ward, parse_date, see_other, with_notice};
use crate::auth::CurrentUser;
use crate::db;
use crate::domain::program::{self, Item, ItemKind, sunday_on_or_after};
use crate::domain::workflow::{self, Status, StepType, kind_label};
use crate::error::{AppError, AppResult};
use crate::perms::Perm;

// Loading ---------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Meeting {
    id: Uuid,
    date: NaiveDate,
    version: i32,
    updated: String,
}

#[derive(Clone, Debug)]
struct Linked {
    kind: String,
    person: String,
    action: String,
    status: Status,
    step_type: StepType,
    step_label: String,
}

#[derive(Clone, Debug)]
struct PItem {
    id: Uuid,
    kind: ItemKind,
    label: String,
    person: String,
    hymn_number: Option<i32>,
    hymn_title: String,
    details: String,
    recurring: bool,
    business_id: Option<Uuid>,
    /// None when there is no link or the user may not see calling details.
    linked: Option<Linked>,
    presented: Option<String>,
}

impl PItem {
    fn summary(&self) -> String {
        match (&self.linked, self.kind) {
            (Some(l), _) => format!("{} — {}", l.person, l.action),
            (None, ItemKind::Hymn) => match (self.hymn_number, self.hymn_title.as_str()) {
                (Some(n), "") => format!("No. {n}"),
                (Some(n), t) => format!("No. {n}, {t}"),
                (None, t) => t.to_string(),
            },
            _ => self.person.clone(),
        }
    }
}

async fn load_meeting(tx: &Transaction<'_>, ward: Uuid, id: Uuid) -> AppResult<Meeting> {
    let r = tx
        .query_opt(
            "select m.id, m.meeting_date, m.version,
                    coalesce(u.display_name, 'someone') || ', ' ||
                    to_char(m.updated_at at time zone w.timezone, 'Mon FMDD \"at\" FMHH12:MI AM')
             from meetings m join wards w on w.id = m.ward_id
             left join users u on u.id = m.updated_by
             where m.id = $1 and m.ward_id = $2",
            &[&id, &ward],
        )
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Meeting { id: r.get(0), date: r.get(1), version: r.get(2), updated: r.get(3) })
}

async fn load_items(tx: &Transaction<'_>, ward: Uuid, meeting: Uuid) -> AppResult<Vec<PItem>> {
    let rows = tx
        .query(
            "select pi.id, pi.kind, pi.label, pi.person_name, pi.hymn_number, pi.hymn_title, pi.details,
                    pi.recurring, pi.business_item_id,
                    b.kind, b.person_name, b.proposed_action, b.status, s.step_type, s.label,
                    case when pi.presented_at is null then null else
                      coalesce(pu.display_name, 'a leader') || ' at ' ||
                      to_char(pi.presented_at at time zone w.timezone, 'FMHH12:MI AM') end
             from program_items pi
             join wards w on w.id = pi.ward_id
             left join business_items b on b.id = pi.business_item_id
             left join template_steps s on s.id = b.current_step_id
             left join users pu on pu.id = pi.presented_by
             where pi.meeting_id = $1 and pi.ward_id = $2
             order by pi.position, pi.id",
            &[&meeting, &ward],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let linked = r.get::<_, Option<String>>(9).map(|kind| Linked {
                kind,
                person: r.get(10),
                action: r.get(11),
                status: Status::from_db(r.get(12)),
                step_type: StepType::from_db(r.get(13)),
                step_label: r.get(14),
            });
            PItem {
                id: r.get(0),
                kind: ItemKind::from_db(r.get(1)).unwrap_or(ItemKind::Other),
                label: r.get(2),
                person: r.get(3),
                hymn_number: r.get(4),
                hymn_title: r.get(5),
                details: r.get(6),
                recurring: r.get(7),
                business_id: r.get(8),
                linked,
                presented: r.get(15),
            }
        })
        .collect())
}

async fn announcements_for(tx: &Transaction<'_>, ward: Uuid, date: NaiveDate) -> AppResult<Vec<(String, String)>> {
    Ok(tx
        .query(
            "select title, body from announcements
             where ward_id = $1 and starts_on <= $2 and ends_on >= $2 order by starts_on, title",
            &[&ward, &date],
        )
        .await?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect())
}

async fn ready_business(tx: &Transaction<'_>, ward: Uuid) -> AppResult<Vec<Uuid>> {
    Ok(query_items(tx, ward, READY_FOR_PRESENTATION, None).await?.into_iter().map(|r| r.id).collect())
}

async fn insert_items(tx: &Transaction<'_>, ward: Uuid, meeting: Uuid, items: &[Item], start: i32) -> AppResult<()> {
    for (i, it) in items.iter().enumerate() {
        let pos = start + 10 * i32::try_from(i).unwrap_or(0);
        tx.execute(
            "insert into program_items (ward_id, meeting_id, position, kind, label, person_name, hymn_number,
                 hymn_title, details, recurring, business_item_id)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
            &[
                &ward,
                &meeting,
                &pos,
                &it.kind.as_db(),
                &it.label,
                &it.person_name,
                &it.hymn_number,
                &it.hymn_title,
                &it.details,
                &it.recurring,
                &it.business_item_id,
            ],
        )
        .await?;
    }
    Ok(())
}

// List and create -------------------------------------------------------------------------------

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
            "select m.id, m.meeting_date, count(pi.id)
             from meetings m left join program_items pi on pi.meeting_id = m.id
             where m.ward_id = $1 group by m.id order by m.meeting_date desc limit 30",
            &[&ward.id],
        )
        .await?;
    tx.commit().await?;
    let meetings: Vec<(Uuid, NaiveDate, i64)> = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect();
    let mut suggested = sunday_on_or_after(ward.today);
    while meetings.iter().any(|m| m.1 == suggested) {
        suggested = suggested.checked_add_days(Days::new(7)).unwrap_or(suggested);
    }
    let latest_past = meetings.iter().find(|m| m.1 < suggested).map(|m| m.0);
    let (upcoming, past): (Vec<_>, Vec<_>) = meetings.iter().partition(|m| m.1 >= ward.today);
    let row = |m: &(Uuid, NaiveDate, i64)| {
        html! {
            li class="card item" {
                a class="card-link" href=(ward.path(&format!("/programs/{}", m.0))) { strong { (long_date(m.1)) } }
                p class="meta" { (m.2) " items · " (relative(m.1, ward.today))
                    " · " a href=(ward.path(&format!("/programs/{}/conduct", m.0))) { "Conducting view" } }
            }
        }
    };
    let body = html! {
        h1 { "Sacrament meeting programs" }
        @if ward.can(Perm::EditPrograms) {
            section class="card" aria-labelledby="new-h" {
                h2 id="new-h" { "Plan a program" }
                form method="post" action=(ward.path("/programs")) class="grid-form" {
                    (csrf(&user))
                    div {
                        label for="date" { "Meeting date" }
                        input id="date" name="date" type="date" required value=(suggested.format("%Y-%m-%d"));
                    }
                    div {
                        label for="copy_from" { "Start from" }
                        select id="copy_from" name="copy_from" aria-describedby="copy-hint" {
                            @for m in &meetings {
                                option value=(m.0) selected[Some(m.0) == latest_past] { "Copy of " (long_date(m.1)) }
                            }
                            option value="" selected[latest_past.is_none()] { "Standard order (blank)" }
                        }
                        p id="copy-hint" class="hint" { "A copy keeps the order and recurring roles, clears one-time names, hymns and notes, and adds the business ready now." }
                    }
                    button class="primary" type="submit" data-busy="Creating…" { "Create program" }
                }
            }
        }
        h2 { "Upcoming" }
        @if upcoming.is_empty() { (empty("No upcoming programs yet.")) } @else {
            ul class="cards" { @for m in upcoming.iter().rev() { (row(m)) } }
        }
        h2 { "Past" }
        @if past.is_empty() { (empty("No past programs.")) } @else {
            ul class="cards" { @for m in &past { (row(m)) } }
        }
    };
    Ok(page(&Chrome::ward(&user, &ward, Section::Programs).notice(q.notice.as_deref()), "Programs", body).into_response())
}

#[derive(Deserialize)]
pub struct CreateForm {
    csrf: String,
    date: String,
    copy_from: Option<String>,
}

pub async fn create(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Form(f): Form<CreateForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let date = parse_date(&f.date, "Meeting date")?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::EditPrograms)?;
    if let Some(r) = tx.query_opt("select id from meetings where ward_id = $1 and meeting_date = $2", &[&ward.id, &date]).await? {
        let id: Uuid = r.get(0);
        return Ok(with_notice(&ward.path(&format!("/programs/{id}")), "program_exists"));
    }
    let ready = ready_business(&tx, ward.id).await?;
    let source = match f.copy_from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(Uuid::parse_str(s).map_err(|_| AppError::BadRequest("Choose a program to copy.".into()))?),
        None => None,
    };
    let (items, code) = match source {
        Some(src) => {
            // A program from another ward is invisible here, so this is "not found".
            load_meeting(&tx, ward.id, src).await?;
            let src_items: Vec<Item> = load_items(&tx, ward.id, src)
                .await?
                .into_iter()
                .map(|p| Item {
                    kind: p.kind,
                    label: p.label,
                    person_name: p.person,
                    hymn_number: p.hymn_number,
                    hymn_title: p.hymn_title,
                    details: p.details,
                    recurring: p.recurring,
                    business_item_id: p.business_id,
                })
                .collect();
            (program::copy_program(&src_items, &ready), "copied")
        }
        None => (program::default_program(&ready), "created"),
    };
    let id: Uuid = tx
        .query_one("insert into meetings (ward_id, meeting_date, created_by, updated_by) values ($1, $2, $3, $3) returning id", &[&ward.id, &date, &user.id])
        .await?
        .get(0);
    insert_items(&tx, ward.id, id, &items, 10).await?;
    tx.commit().await?;
    Ok(with_notice(&ward.path(&format!("/programs/{id}")), code))
}

// Editor ----------------------------------------------------------------------------------------

fn person_label(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Presiding => "Presiding leader",
        ItemKind::Conducting => "Conducting leader",
        ItemKind::Hymn => "Led by (optional)",
        ItemKind::Prayer => "Offered by",
        ItemKind::Sacrament => "Notes for the priesthood (optional)",
        ItemKind::Speaker => "Speaker",
        ItemKind::MusicalNumber => "Performer",
        _ => "Name",
    }
}

fn kind_options() -> Markup {
    html! {
        @for k in ItemKind::ALL {
            @if k != ItemKind::WardBusiness {
                option value=(k.as_db()) { (k.default_label()) }
            }
        }
    }
}

fn linked_text(item: &PItem, ward: &WardCtx) -> Markup {
    html! {
        @match (&item.linked, item.business_id) {
            (Some(l), Some(id)) => {
                p class="linked" {
                    strong { (l.person) } " — " (kind_label(&l.kind)) ": " (l.action)
                    br;
                    @if let Some(p) = &item.presented {
                        span class="badge done" { "Presented" } " by " (p)
                    } @else if workflow::ready_for_presentation(l.status, l.step_type) {
                        span class="badge ready" { "Ready to present" }
                    } @else {
                        span class="badge muted" { "Not presentable: " (l.status.label()) ", " (l.step_label) }
                        " — it will not show in the conducting view."
                    }
                    " " a href=(ward.path(&format!("/business/{id}"))) { "Open in tracker" }
                }
            }
            (None, Some(_)) => { p class="linked" { "Ward business (details are visible to the bishopric, executive secretary and clerks)." } }
            _ => { p class="linked muted" { "No ward business is linked. Use “Add ready business” to add items that are ready to present." } }
        }
    }
}

fn editor(user: &CurrentUser, ward: &WardCtx, m: &Meeting, items: &[PItem], announcements: &[(String, String)]) -> Markup {
    let n = items.len();
    html! {
        form method="post" action=(ward.path(&format!("/programs/{}", m.id))) class="program-form" {
            (csrf(user))
            input type="hidden" name="version" value=(m.version);
            div class="save-bar" {
                // First submit button in the form, so pressing Enter saves rather than moving an item.
                button class="primary" type="submit" name="action" value="save" data-busy="Saving…" { "Save program" }
                span class="meta" { "Last saved by " (m.updated) }
            }
            label for="meeting_date" { "Meeting date" }
            input id="meeting_date" name="meeting_date" type="date" required value=(m.date.format("%Y-%m-%d"));
            ol class="program" {
                @for (i, it) in items.iter().enumerate() {
                    li class="pitem" id=(format!("item-{}", it.id)) {
                        fieldset {
                            legend { span class="num" { (i + 1) "." } " " (it.label) }
                            @if it.kind != ItemKind::WardBusiness {
                                label for=(format!("label-{}", it.id)) { "Heading" }
                                input id=(format!("label-{}", it.id)) name=(format!("label:{}", it.id)) value=(it.label) maxlength="80";
                            }
                            @if it.kind.takes_hymn() {
                                div class="hymn-row" {
                                    div {
                                        label for=(format!("hn-{}", it.id)) { "Hymn number" }
                                        input id=(format!("hn-{}", it.id)) name=(format!("hymn_number:{}", it.id)) type="number" min="1" max="9999" inputmode="numeric"
                                            value=[it.hymn_number];
                                    }
                                    div {
                                        label for=(format!("ht-{}", it.id)) { "Hymn title" }
                                        input id=(format!("ht-{}", it.id)) name=(format!("hymn_title:{}", it.id)) value=(it.hymn_title) maxlength="160";
                                    }
                                }
                            }
                            @if it.kind.takes_person() {
                                label for=(format!("person-{}", it.id)) { (person_label(it.kind)) }
                                input id=(format!("person-{}", it.id)) name=(format!("person:{}", it.id)) value=(it.person) maxlength="160" autocomplete="off";
                                label class="choice" {
                                    input type="checkbox" name=(format!("recurring:{}", it.id)) value="on" checked[it.recurring];
                                    " Keep this name when the program is copied"
                                }
                            }
                            @if it.kind == ItemKind::Announcements {
                                @if announcements.is_empty() {
                                    p class="linked muted" { "No announcements cover this date. " a href=(ward.path("/announcements")) { "Manage announcements" } }
                                } @else {
                                    ul class="linked" { @for a in announcements { li { (a.0) } } }
                                    p class="hint" { "Shown automatically from announcements whose dates cover this meeting." }
                                }
                            }
                            @if it.kind == ItemKind::WardBusiness { (linked_text(it, ward)) }
                            @if !matches!(it.kind, ItemKind::WardBusiness | ItemKind::Announcements) {
                                label for=(format!("details-{}", it.id)) { "Notes (optional)" }
                                textarea id=(format!("details-{}", it.id)) name=(format!("details:{}", it.id)) rows="2" maxlength="1000" { (it.details) }
                            }
                            div class="item-tools" {
                                button class="secondary" type="submit" name="action" value=(format!("up:{}", it.id))
                                    disabled[i == 0] aria-label=(format!("Move {} up", it.label)) { "↑ Up" }
                                button class="secondary" type="submit" name="action" value=(format!("down:{}", it.id))
                                    disabled[i + 1 == n] aria-label=(format!("Move {} down", it.label)) { "↓ Down" }
                                button class="danger-link" type="submit" name="action" value=(format!("remove:{}", it.id))
                                    aria-label=(format!("Remove {}", it.label)) { "Remove" }
                            }
                        }
                    }
                }
            }
            @if items.is_empty() { (empty("This program has no items yet. Add one below.")) }
            div class="add-row" {
                label for="add_kind" { "Add an item" }
                select id="add_kind" name="add_kind" { (kind_options()) }
                button class="secondary" type="submit" name="action" value="add" { "Add item" }
                button class="secondary" type="submit" name="action" value="add_ready" { "Add ready business" }
            }
            div class="save-bar bottom" {
                button class="primary" type="submit" name="action" value="save" data-busy="Saving…" { "Save program" }
                a class="button" href=(ward.path(&format!("/programs/{}/conduct", m.id))) { "Open conducting view" }
            }
        }
    }
}

fn read_only(ward: &WardCtx, items: &[PItem], announcements: &[(String, String)]) -> Markup {
    html! {
        ol class="program read-only" {
            @for it in items {
                li class="pitem" {
                    strong { (it.label) }
                    @if it.kind == ItemKind::Announcements {
                        ul { @for a in announcements { li { (a.0) } } }
                    } @else if it.kind == ItemKind::WardBusiness {
                        (linked_text(it, ward))
                    } @else if !it.summary().is_empty() {
                        span { " — " (it.summary()) }
                    }
                }
            }
        }
    }
}

async fn render_editor(
    tx: &Transaction<'_>,
    user: &CurrentUser,
    ward: &WardCtx,
    meeting_id: Uuid,
    notice_code: Option<&str>,
    conflict: Option<Markup>,
) -> AppResult<Markup> {
    let m = load_meeting(tx, ward.id, meeting_id).await?;
    let items = load_items(tx, ward.id, m.id).await?;
    let ann = announcements_for(tx, ward.id, m.date).await?;
    let body = html! {
        p class="crumbs" { a href=(ward.path("/programs")) { "← All programs" } }
        div class="title-row" {
            h1 { "Program for " (long_date(m.date)) }
            a class="button" href=(ward.path(&format!("/programs/{}/conduct", m.id))) { "Conducting view" }
        }
        @if let Some(c) = conflict { (c) }
        @if ward.can(Perm::EditPrograms) {
            (editor(user, ward, &m, &items, &ann))
        } @else {
            p class="hint" { "You can view this program. Bishopric members and the executive secretary can edit it." }
            (read_only(ward, &items, &ann))
        }
    };
    Ok(page(&Chrome::ward(user, ward, Section::Programs).notice(notice_code), "Program", body))
}

pub async fn edit(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, meeting_id)): Path<(Uuid, Uuid)>,
    Query(q): Query<NoticeQuery>,
) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ViewPrograms)?;
    let page = render_editor(&tx, &user, &ward, meeting_id, q.notice.as_deref(), None).await?;
    tx.commit().await?;
    Ok(page.into_response())
}

/// One item's submitted values.
struct Submitted {
    label: Option<String>,
    person: Option<String>,
    hymn_number: Option<Option<i32>>,
    hymn_title: Option<String>,
    details: Option<String>,
    recurring: bool,
}

fn submitted(f: &Fields, id: Uuid) -> AppResult<Submitted> {
    let get = |k: &str| f.get(&format!("{k}:{id}"));
    let hymn_number = match get("hymn_number").map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(v) => Some(Some(
            v.parse::<i32>().ok().filter(|n| (1..=9999).contains(n)).ok_or_else(|| AppError::BadRequest("A hymn number must be between 1 and 9999.".into()))?,
        )),
    };
    Ok(Submitted {
        label: get("label").map(|v| bounded(v, 80, "Heading")).transpose()?,
        person: get("person").map(|v| bounded(v, 160, "Name")).transpose()?,
        hymn_number,
        hymn_title: get("hymn_title").map(|v| bounded(v, 160, "Hymn title")).transpose()?,
        details: get("details").map(|v| bounded(v, 1000, "Notes")).transpose()?,
        recurring: get("recurring").is_some(),
    })
}

/// What the user tried to save that differs from what is stored now.
fn lost_changes(f: &Fields, items: &[PItem]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (key, value) in &f.0 {
        let Some((field, id)) = key.split_once(':') else { continue };
        let Ok(id) = Uuid::parse_str(id) else { continue };
        let value = value.trim();
        match items.iter().find(|i| i.id == id) {
            None => {
                if seen.insert(id) && !value.is_empty() {
                    out.push(format!("An item you edited was removed by the other leader (you entered “{value}”)."));
                }
            }
            Some(it) => {
                let (name, current) = match field {
                    "label" => ("heading", it.label.clone()),
                    "person" => (person_label(it.kind), it.person.clone()),
                    "hymn_number" => ("hymn number", it.hymn_number.map(|n| n.to_string()).unwrap_or_default()),
                    "hymn_title" => ("hymn title", it.hymn_title.clone()),
                    "details" => ("notes", it.details.clone()),
                    _ => continue,
                };
                if value != current {
                    let shown = if value.is_empty() { "(blank)" } else { value };
                    out.push(format!("{}: {} → “{}”", it.label, name.to_lowercase(), shown));
                }
            }
        }
    }
    out
}

pub async fn save(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, meeting_id)): Path<(Uuid, Uuid)>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> AppResult<Response> {
    let f = Fields(pairs);
    user.check_csrf(f.get("csrf").unwrap_or(""))?;
    let action = f.get("action").unwrap_or("save").to_string();
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::EditPrograms)?;
    let version: i32 = f
        .get("version")
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| AppError::BadRequest("This form is missing its version. Reload the page.".into()))?;
    let row = tx
        .query_opt("select version, meeting_date from meetings where id = $1 and ward_id = $2 for update", &[&meeting_id, &ward.id])
        .await?
        .ok_or(AppError::NotFound)?;
    let (current_version, current_date): (i32, NaiveDate) = (row.get(0), row.get(1));
    let items = load_items(&tx, ward.id, meeting_id).await?;

    if current_version != version {
        let m = load_meeting(&tx, ward.id, meeting_id).await?;
        let lost = lost_changes(&f, &items);
        let conflict = html! {
            div class="notice conflict" role="alert" {
                h2 { "Not saved: someone else changed this program" }
                p { (m.updated) " saved this program after you opened it. To avoid overwriting their work, your changes were not saved. The page below shows the current version." }
                @if lost.is_empty() {
                    p { "Your form had no field changes to re-enter; repeat the button you pressed if you still need it." }
                } @else {
                    p { "Re-enter these changes if they are still needed:" }
                    ul { @for l in &lost { li { (l) } } }
                }
            }
        };
        let page = render_editor(&tx, &user, &ward, meeting_id, None, Some(conflict)).await?;
        tx.rollback().await?;
        return Ok((StatusCode::CONFLICT, page).into_response());
    }

    // Field edits.
    for it in &items {
        let s = submitted(&f, it.id)?;
        let label = s.label.filter(|l| !l.is_empty()).unwrap_or_else(|| it.label.clone());
        let label = if label.is_empty() { it.kind.default_label().to_string() } else { label };
        let present = f.0.iter().any(|(k, _)| k.ends_with(&format!(":{}", it.id)));
        tx.execute(
            "update program_items set label = $1, person_name = $2, hymn_number = $3, hymn_title = $4,
                 details = $5, recurring = $6
             where id = $7 and ward_id = $8",
            &[
                &label,
                &s.person.unwrap_or_else(|| it.person.clone()),
                &s.hymn_number.unwrap_or(it.hymn_number),
                &s.hymn_title.unwrap_or_else(|| it.hymn_title.clone()),
                &s.details.unwrap_or_else(|| it.details.clone()),
                &(if present && it.kind.takes_person() { s.recurring } else { it.recurring }),
                &it.id,
                &ward.id,
            ],
        )
        .await?;
    }

    if let Some(date) = f.get("meeting_date").filter(|d| !d.trim().is_empty()) {
        let date = parse_date(date, "Meeting date")?;
        if date != current_date {
            let taken =
                tx.query_opt("select 1 from meetings where ward_id = $1 and meeting_date = $2 and id <> $3", &[&ward.id, &date, &meeting_id]).await?.is_some();
            if taken {
                return Err(AppError::BadRequest(format!("Another program is already planned for {}. Choose a different date.", long_date(date))));
            }
            tx.execute("update meetings set meeting_date = $1 where id = $2", &[&date, &meeting_id]).await?;
        }
    }

    // Structural action.
    let mut order: Vec<Uuid> = items.iter().map(|i| i.id).collect();
    let mut focus = None;
    let target = |prefix: &str| action.strip_prefix(prefix).and_then(|id| Uuid::parse_str(id).ok());
    if let Some(id) = target("up:") {
        if let Some(p) = order.iter().position(|x| *x == id).filter(|p| *p > 0) {
            order.swap(p, p - 1);
            focus = Some(id);
        }
    } else if let Some(id) = target("down:") {
        if let Some(p) = order.iter().position(|x| *x == id).filter(|p| p + 1 < order.len()) {
            order.swap(p, p + 1);
            focus = Some(id);
        }
    } else if let Some(id) = target("remove:") {
        if items.iter().any(|i| i.id == id && i.presented.is_some()) {
            return Err(AppError::BadRequest("This business was already presented in the meeting, so it stays on the program.".into()));
        }
        if order.contains(&id) {
            tx.execute("delete from program_items where id = $1 and ward_id = $2", &[&id, &ward.id]).await?;
            order.retain(|x| *x != id);
        }
    } else if action == "add" {
        let kind = f
            .get("add_kind")
            .and_then(ItemKind::from_db)
            .filter(|k| *k != ItemKind::WardBusiness)
            .ok_or_else(|| AppError::BadRequest("Choose the kind of item to add.".into()))?;
        let id = insert_one(&tx, ward.id, meeting_id, &Item::new(kind, kind.default_label())).await?;
        order.push(id);
        focus = Some(id);
    } else if action == "add_ready" {
        let ready = ready_business(&tx, ward.id).await?;
        let have: Vec<Uuid> = items.iter().filter_map(|i| i.business_id).collect();
        let placeholder = items.iter().find(|i| i.kind == ItemKind::WardBusiness && i.business_id.is_none()).map(|i| i.id);
        let at = items
            .iter()
            .rposition(|i| i.kind == ItemKind::WardBusiness)
            .or_else(|| items.iter().position(|i| i.kind == ItemKind::Announcements))
            .map_or(order.len(), |p| p + 1);
        let mut added = Vec::new();
        for b in ready.iter().filter(|b| !have.contains(b)) {
            let item = Item { business_item_id: Some(*b), ..Item::new(ItemKind::WardBusiness, "Ward business") };
            added.push(insert_one(&tx, ward.id, meeting_id, &item).await?);
        }
        let at = at.min(order.len());
        order.splice(at..at, added.iter().copied());
        focus = added.first().copied();
        if let (Some(p), false) = (placeholder, added.is_empty()) {
            tx.execute("delete from program_items where id = $1 and ward_id = $2", &[&p, &ward.id]).await?;
            order.retain(|x| *x != p);
        }
    }
    for (i, id) in order.iter().enumerate() {
        let pos = 10 * i32::try_from(i + 1).unwrap_or(i32::MAX / 10);
        tx.execute("update program_items set position = $1 where id = $2 and ward_id = $3", &[&pos, id, &ward.id]).await?;
    }
    tx.execute("update meetings set version = version + 1, updated_by = $1, updated_at = now() where id = $2", &[&user.id, &meeting_id]).await?;
    tx.commit().await?;
    let anchor = focus.map(|id| format!("#item-{id}")).unwrap_or_default();
    Ok(see_other(&format!("{}?notice=saved{anchor}", ward.path(&format!("/programs/{meeting_id}")))))
}

async fn insert_one(tx: &Transaction<'_>, ward: Uuid, meeting: Uuid, item: &Item) -> AppResult<Uuid> {
    Ok(tx
        .query_one(
            "insert into program_items (ward_id, meeting_id, position, kind, label, recurring, business_item_id)
             values ($1, $2, 1000000, $3, $4, $5, $6) returning id",
            &[&ward, &meeting, &item.kind.as_db(), &item.label, &item.recurring, &item.business_item_id],
        )
        .await?
        .get(0))
}

// Conducting view -------------------------------------------------------------------------------

/// The items shown at the pulpit. Business appears only while it is ready to present (or once
/// it has been presented in this meeting); an empty business slot shows only when no business is.
fn conducting_items(items: &[PItem]) -> Vec<&PItem> {
    let shows = |i: &PItem| match (&i.linked, i.business_id) {
        (Some(l), Some(_)) => i.presented.is_some() || workflow::ready_for_presentation(l.status, l.step_type),
        _ => false,
    };
    let any_business = items.iter().any(shows);
    items
        .iter()
        .filter(|i| match i.kind {
            ItemKind::WardBusiness if i.business_id.is_some() => shows(i),
            ItemKind::WardBusiness => !any_business,
            _ => true,
        })
        .collect()
}

#[derive(Deserialize, Default)]
pub struct ConductQuery {
    n: Option<usize>,
    notice: Option<String>,
}

pub async fn conduct(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, meeting_id)): Path<(Uuid, Uuid)>,
    Query(q): Query<ConductQuery>,
) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ViewPrograms)?;
    let m = load_meeting(&tx, ward.id, meeting_id).await?;
    let all = load_items(&tx, ward.id, m.id).await?;
    let ann = announcements_for(&tx, ward.id, m.date).await?;
    tx.commit().await?;
    let items = conducting_items(&all);
    let total = items.len();
    let n = q.n.unwrap_or(1).clamp(1, total.max(1));
    let base = ward.path(&format!("/programs/{}/conduct", m.id));
    let cur = items.get(n - 1).copied();
    let can_confirm = ward.can(Perm::Conduct);

    let main = html! {
        @match cur {
            None => { h1 id="cur-h" { "This program has no items yet." } }
            Some(it) => {
                p class="kind" { "Item " (n) " of " (total) }
                h1 id="cur-h" { (it.label) }
                @match it.kind {
                    ItemKind::Announcements => {
                        @if ann.is_empty() { p class="big muted" { "No announcements this week." } }
                        @else { ul class="big-list" { @for a in &ann { li { strong { (a.0) } @if !a.1.is_empty() { p { (a.1) } } } } } }
                    }
                    ItemKind::WardBusiness => {
                        @match (&it.linked, it.business_id) {
                            (Some(l), Some(_)) => {
                                p class="big" { strong { (l.person) } br; (kind_label(&l.kind)) ": " (l.action) }
                                p class="script" { (presentation_text(&l.kind, &l.person, &l.action)) }
                                @if let Some(p) = &it.presented {
                                    p class="confirmed" role="status" { "✓ Presented — confirmed by " (p) }
                                } @else if can_confirm {
                                    form method="post" action=(ward.path(&format!("/programs/{}/items/{}/present", m.id, it.id))) class="confirm-form" {
                                        (csrf(&user)) (idempotency_key())
                                        input type="hidden" name="n" value=(n);
                                        label class="check-big" {
                                            input type="checkbox" name="confirm" value="yes" required;
                                            " I presented this in the meeting"
                                        }
                                        button class="primary huge" type="submit" data-busy="Confirming…" { "Confirm presented" }
                                    }
                                    p class="hint" { "Moving to the next item does not confirm anything. Only this button does." }
                                } @else {
                                    p class="hint" { "A bishopric member confirms presentation." }
                                }
                            }
                            _ => { p class="big muted" { "No ward business this week." } }
                        }
                    }
                    ItemKind::Hymn => {
                        @if let Some(num) = it.hymn_number { p class="huge-num" { "No. " (num) } }
                        @if !it.hymn_title.is_empty() { p class="big" { (it.hymn_title) } }
                        @if it.hymn_number.is_none() && it.hymn_title.is_empty() { p class="big muted" { "Hymn not chosen yet." } }
                        @if !it.person.is_empty() { p class="medium" { (it.person) } }
                    }
                    _ => {
                        @if it.person.is_empty() {
                            @if it.kind.takes_person() && it.kind != ItemKind::Sacrament { p class="big muted" { "Not assigned yet." } }
                        } @else { p class="big" { (it.person) } }
                    }
                }
                @if !it.details.is_empty() { p class="medium notes" { (it.details) } }
            }
        }
    };
    let link = |k: usize| format!("{base}?n={k}");
    let body = html! {
        header class="pulpit-bar" {
            a href=(ward.path(&format!("/programs/{}", m.id))) { "Exit" }
            span { (short_date(m.date)) }
            a href="#outline" { "Outline" }
        }
        (notice_banner(q.notice.as_deref()))
        main id="current" tabindex="-1" aria-labelledby="cur-h" class="pulpit-main" { (main) }
        nav class="pulpit-nav" aria-label="Move through the program" {
            @if n > 1 {
                a rel="prev" href=(link(n - 1)) {
                    span { "← Previous" }
                    small { (items.get(n - 2).map(|i| i.label.as_str()).unwrap_or("")) }
                }
            } @else { span class="nav-placeholder" aria-hidden="true" {} }
            @if n < total {
                a rel="next" href=(link(n + 1)) {
                    span { "Next →" }
                    small { (items.get(n).map(|i| i.label.as_str()).unwrap_or("")) }
                }
            } @else { span class="nav-placeholder end" { "End of program" } }
        }
        section id="outline" class="outline" aria-labelledby="outline-h" {
            h2 id="outline-h" { "Program outline" }
            ol {
                @for (i, it) in items.iter().enumerate() {
                    li {
                        a href=(link(i + 1)) aria-current=[(i + 1 == n).then_some("step")] {
                            (it.label)
                            @let s = it.summary();
                            @if !s.is_empty() { span class="meta" { " — " (s) } }
                            @if it.presented.is_some() { span class="meta" { " ✓" } }
                        }
                    }
                }
            }
        }
    };
    Ok(pulpit_page(&format!("Conducting {}", short_date(m.date)), body).into_response())
}

#[derive(Deserialize)]
pub struct ConfirmForm {
    csrf: String,
    idem: Uuid,
    n: Option<usize>,
    confirm: Option<String>,
}

/// Confirms that a business item was presented. Safe to repeat: a double tap, a retried request
/// or a second leader's confirmation all leave exactly one presentation event and one next step.
pub async fn confirm_presented(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, meeting_id, item_id)): Path<(Uuid, Uuid, Uuid)>,
    Form(f): Form<ConfirmForm>,
) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::Conduct)?;
    let back = format!("{}?n={}", ward.path(&format!("/programs/{meeting_id}/conduct")), f.n.unwrap_or(1));
    if f.confirm.as_deref() != Some("yes") {
        return Err(AppError::BadRequest("Tick “I presented this in the meeting” to confirm. Nothing was changed.".into()));
    }
    // Lock the meeting before its item, in the same order as saving the program does, so the
    // two cannot deadlock.
    tx.query_opt("select 1 from meetings where id = $1 and ward_id = $2 for update", &[&meeting_id, &ward.id]).await?.ok_or(AppError::NotFound)?;
    let row = tx
        .query_opt(
            "select business_item_id, presented_at is not null from program_items
             where id = $1 and meeting_id = $2 and ward_id = $3 for update",
            &[&item_id, &meeting_id, &ward.id],
        )
        .await?
        .ok_or(AppError::NotFound)?;
    let business_id: Option<Uuid> = row.get(0);
    let business_id = business_id.ok_or_else(|| AppError::BadRequest("This program item has no business to confirm.".into()))?;
    if row.get::<_, bool>(1) || business::already_applied(&tx, ward.id, f.idem).await? {
        return Ok(with_notice(&back, "already_presented"));
    }
    let b = tx
        .query_opt(
            "select b.status, b.current_step_id, b.template_id, s.step_type
             from business_items b join template_steps s on s.id = b.current_step_id
             where b.id = $1 and b.ward_id = $2 for update of b",
            &[&business_id, &ward.id],
        )
        .await?
        .ok_or(AppError::NotFound)?;
    let (status, step, template) = (Status::from_db(b.get(0)), b.get::<_, Uuid>(1), b.get::<_, Uuid>(2));
    if !workflow::ready_for_presentation(status, StepType::from_db(b.get(3))) {
        return Ok(with_notice(&back, "not_eligible"));
    }
    let steps = load_steps(&tx, ward.id, template).await?;
    let next = business::next_info(&steps, step).map(|s| s.step.id);
    let role = ward.acting_role(Perm::Conduct);
    let inserted = add_event(
        &tx,
        &ward,
        &user,
        &role,
        NewEvent { item: business_id, event_type: "presented", from_step: Some(step), to_step: next, note: "", meeting: Some(meeting_id), idem: Some(f.idem) },
    )
    .await?;
    if !inserted {
        return Ok(with_notice(&back, "already_presented"));
    }
    move_to_next(&tx, ward.id, business_id, &steps, step).await?;
    tx.execute("update program_items set presented_at = now(), presented_by = $1 where id = $2 and ward_id = $3", &[&user.id, &item_id, &ward.id]).await?;
    // The program changed: an editor opened before this must reload rather than overwrite it.
    tx.execute(
        "update meetings set version = version + 1, updated_by = $1, updated_at = now() where id = $2 and ward_id = $3",
        &[&user.id, &meeting_id, &ward.id],
    )
    .await?;
    tx.commit().await?;
    Ok(with_notice(&back, "presented"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    #[test]
    fn next_sunday_is_today_on_a_sunday_and_never_earlier() {
        let sunday = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap_or_default();
        assert_eq!(sunday_on_or_after(sunday), sunday);
        for offset in 1..7 {
            let d = sunday.checked_add_days(Days::new(offset)).unwrap_or(sunday);
            let s = sunday_on_or_after(d);
            assert!(s > d && (s - d).num_days() < 7 && s.weekday() == chrono::Weekday::Sun);
        }
    }
}
