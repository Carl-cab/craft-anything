//! Access administration: roles, holders, invitations, removal; and redeeming an invitation.
//!
//! Nothing here shows calling details: managing access is a separate permission.

use axum::Form;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use deadpool_postgres::Transaction;
use maud::html;
use serde::Deserialize;
use uuid::Uuid;

use super::layout::{Chrome, Section, csrf, empty, page};
use super::{AppState, WardCtx, load_ward, required, urlencode, with_notice};
use crate::auth::{self, CurrentUser, MaybeUser};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::perms::{Perm, RoleKind};

pub const INVITE_DAYS: i32 = 7;

#[derive(Deserialize, Default)]
pub struct NoticeQuery {
    notice: Option<String>,
}

struct Holder {
    id: Uuid,
    role_id: Uuid,
    user_id: Uuid,
    name: String,
    email: String,
    since: String,
}

async fn holders(tx: &Transaction<'_>, ward: Uuid) -> AppResult<Vec<Holder>> {
    Ok(tx
        .query(
            "select h.id, h.ward_role_id, u.id, u.display_name, u.email,
                    to_char(h.started_at at time zone w.timezone, 'Mon FMDD, YYYY')
             from role_holders h join users u on u.id = h.user_id join wards w on w.id = h.ward_id
             where h.ward_id = $1 and h.ended_at is null order by u.display_name",
            &[&ward],
        )
        .await?
        .iter()
        .map(|r| Holder { id: r.get(0), role_id: r.get(1), user_id: r.get(2), name: r.get(3), email: r.get(4), since: r.get(5) })
        .collect())
}

pub async fn page_inner(
    tx: &Transaction<'_>,
    user: &CurrentUser,
    ward: &WardCtx,
    notice: Option<&str>,
    created_link: Option<(String, String)>,
) -> AppResult<maud::Markup> {
    let roles: Vec<(Uuid, String, Option<RoleKind>)> = tx
        .query("select id, name, kind::text from ward_roles where ward_id = $1 and archived_at is null order by sort, name", &[&ward.id])
        .await?
        .iter()
        .map(|r| (r.get(0), r.get(1), RoleKind::from_db(r.get(2))))
        .collect();
    let held = holders(tx, ward.id).await?;
    let mut members: Vec<(Uuid, String, String)> = held.iter().map(|h| (h.user_id, h.name.clone(), h.email.clone())).collect();
    members.sort_by(|a, b| a.1.cmp(&b.1));
    members.dedup_by_key(|m| m.0);
    let candidates = tx
        .query(
            "select distinct u.id, u.display_name from role_holders h join users u on u.id = h.user_id
             where h.ward_id = $1 order by u.display_name",
            &[&ward.id],
        )
        .await?;
    let invites = tx
        .query(
            "select i.id, i.email, r.name, to_char(i.expires_at at time zone w.timezone, 'Mon FMDD, YYYY'),
                    i.expires_at <= now()
             from invitations i join ward_roles r on r.id = i.ward_role_id join wards w on w.id = i.ward_id
             where i.ward_id = $1 and i.redeemed_at is null and i.revoked_at is null
             order by i.created_at desc",
            &[&ward.id],
        )
        .await?;
    let ended = tx
        .query(
            "select u.display_name, r.name, to_char(h.ended_at at time zone w.timezone, 'Mon FMDD, YYYY')
             from role_holders h join users u on u.id = h.user_id join ward_roles r on r.id = h.ward_role_id
             join wards w on w.id = h.ward_id
             where h.ward_id = $1 and h.ended_at is not null order by h.ended_at desc limit 15",
            &[&ward.id],
        )
        .await?;
    let role_name = |id: Uuid| roles.iter().find(|r| r.0 == id).map(|r| r.1.clone()).unwrap_or_default();
    let body = html! {
        h1 { "Access" }
        p class="hint" { "Access administration is separate from calling details: this page never shows them. Roles decide what each leader can see and do — see PERMISSIONS.md for the full matrix." }
        @if let Some((email, link)) = &created_link {
            div class="notice success" role="status" {
                h2 { "Invitation created for " (email) }
                p { "Send this link to them yourself. It works once, only for " (email) ", and expires in " (INVITE_DAYS) " days. It is shown only now." }
                label for="invite-link" { "Invitation link" }
                input id="invite-link" readonly value=(link);
            }
        }
        section aria-labelledby="leaders-h" {
            h2 id="leaders-h" { "Leaders" }
            @if members.is_empty() { (empty("No leaders yet.")) }
            ul class="cards" {
                @for (uid, name, email) in &members {
                    li class="card item" {
                        p { strong { (name) } " " span class="meta" { (email) } }
                        ul class="plain" {
                            @for h in held.iter().filter(|h| h.user_id == *uid) {
                                li {
                                    (role_name(h.role_id)) span class="meta" { " since " (h.since) }
                                    form method="post" action=(ward.path(&format!("/access/holders/{}/end", h.id))) class="inline" {
                                        (csrf(user))
                                        button class="danger-link" type="submit" aria-label=(format!("End {} as {}", name, role_name(h.role_id))) { "End role" }
                                    }
                                }
                            }
                        }
                        form method="post" action=(ward.path(&format!("/access/members/{uid}/remove"))) class="inline" {
                            (csrf(user))
                            button class="danger" type="submit" aria-label=(format!("Remove {name} from this ward")) { "Remove from ward" }
                        }
                    }
                }
            }
        }
        section class="card" aria-labelledby="invite-h" {
            h2 id="invite-h" { "Invite a leader" }
            form method="post" action=(ward.path("/access/invite")) {
                (csrf(user))
                label for="inv-email" { "Their email" }
                input id="inv-email" name="email" type="email" required autocomplete="off";
                label for="inv-role" { "Role" }
                select id="inv-role" name="role" {
                    @for (id, name, kind) in &roles {
                        option value=(id) { (name) @if let Some(k) = kind { " (" (k.label()) ")" } }
                    }
                }
                button class="primary" type="submit" data-busy="Creating…" { "Create invitation link" }
            }
        }
        section class="card" aria-labelledby="assign-h" {
            h2 id="assign-h" { "Give a role to an existing leader" }
            p class="hint" { "Use this when a role changes hands. The role's open work appears for its new holder right away. You cannot give roles to yourself." }
            form method="post" action=(ward.path("/access/assign")) class="grid-form" {
                (csrf(user))
                div {
                    label for="as-user" { "Leader" }
                    select id="as-user" name="user" {
                        @for c in &candidates {
                            @if c.get::<_, Uuid>(0) != user.id { option value=(c.get::<_, Uuid>(0)) { (c.get::<_, &str>(1)) } }
                        }
                    }
                }
                div {
                    label for="as-role" { "Role" }
                    select id="as-role" name="role" { @for (id, name, _) in &roles { option value=(id) { (name) } } }
                }
                button class="secondary" type="submit" { "Assign role" }
            }
        }
        section aria-labelledby="pending-h" {
            h2 id="pending-h" { "Open invitations" }
            @if invites.is_empty() { (empty("No open invitations.")) }
            ul class="plain" {
                @for i in &invites {
                    li {
                        (i.get::<_, &str>(1)) " · " (i.get::<_, &str>(2)) " · "
                        @if i.get::<_, bool>(4) { span class="overdue" { "expired " (i.get::<_, &str>(3)) } } @else { "expires " (i.get::<_, &str>(3)) }
                        form method="post" action=(ward.path(&format!("/access/invitations/{}/revoke", i.get::<_, Uuid>(0)))) class="inline" {
                            (csrf(user))
                            button class="danger-link" type="submit" aria-label=(format!("Revoke invitation for {}", i.get::<_, &str>(1))) { "Revoke" }
                        }
                    }
                }
            }
        }
        section aria-labelledby="roles-h" {
            h2 id="roles-h" { "Roles" }
            table {
                caption class="visually-hidden" { "Roles and who holds them" }
                thead { tr { th scope="col" { "Role" } th scope="col" { "Kind" } th scope="col" { "Held by" } } }
                tbody {
                    @for (id, name, kind) in &roles {
                        tr {
                            th scope="row" { (name) }
                            td { (kind.map(RoleKind::label).unwrap_or("")) }
                            td {
                                @let names: Vec<&str> = held.iter().filter(|h| h.role_id == *id).map(|h| h.name.as_str()).collect();
                                @if names.is_empty() { span class="muted" { "Vacant" } } @else { (names.join(", ")) }
                            }
                        }
                    }
                }
            }
            form method="post" action=(ward.path("/access/roles")) class="grid-form card" {
                (csrf(user))
                div { label for="nr-name" { "New role name" } input id="nr-name" name="name" required maxlength="80"; }
                div {
                    label for="nr-kind" { "Permissions like" }
                    select id="nr-kind" name="kind" { @for k in RoleKind::ALL { option value=(k.as_db()) { (k.label()) } } }
                }
                button class="secondary" type="submit" { "Add role" }
            }
        }
        section aria-labelledby="ended-h" {
            h2 id="ended-h" { "Recently ended roles" }
            @if ended.is_empty() { (empty("None.")) }
            ul class="plain" { @for e in &ended { li { (e.get::<_, &str>(0)) " · " (e.get::<_, &str>(1)) " · ended " (e.get::<_, &str>(2)) } } }
        }
    };
    Ok(page(&Chrome::ward(user, ward, Section::Access).notice(notice), "Access", body))
}

pub async fn show(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Query(q): Query<NoticeQuery>) -> AppResult<Response> {
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageAccess)?;
    let page = page_inner(&tx, &user, &ward, q.notice.as_deref(), None).await?;
    tx.commit().await?;
    Ok(page.into_response())
}

#[derive(Deserialize)]
pub struct InviteForm {
    csrf: String,
    email: String,
    role: Uuid,
}

pub async fn invite(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Form(f): Form<InviteForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let email = required(&f.email, 254, "Email")?;
    if !email.contains('@') {
        return Err(AppError::BadRequest("Enter a valid email address.".into()));
    }
    if email.eq_ignore_ascii_case(&user.email) {
        return Err(AppError::BadRequest("You can't invite yourself. Another access administrator has to give you a role.".into()));
    }
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageAccess)?;
    tx.query_opt("select 1 from ward_roles where id = $1 and ward_id = $2 and archived_at is null", &[&f.role, &ward.id])
        .await?
        .ok_or_else(|| AppError::BadRequest("Choose a role from this ward.".into()))?;
    let (token, hash) = auth::new_token();
    let days = format!("{INVITE_DAYS} days");
    tx.execute(
        "insert into invitations (ward_id, ward_role_id, email, token_hash, created_by, expires_at)
         values ($1, $2, $3, $4, $5, now() + $6::text::interval)",
        &[&ward.id, &f.role, &email, &hash, &user.id, &days],
    )
    .await?;
    let link = format!("{}/invite/{token}", state.config.public_base_url);
    let page = page_inner(&tx, &user, &ward, None, Some((email, link))).await?;
    tx.commit().await?;
    Ok(page.into_response())
}

#[derive(Deserialize)]
pub struct CsrfForm {
    csrf: String,
}

pub async fn revoke_invitation(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, id)): Path<(Uuid, Uuid)>,
    Form(f): Form<CsrfForm>,
) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageAccess)?;
    let n = tx
        .execute(
            "update invitations set revoked_at = now(), revoked_by = $1
             where id = $2 and ward_id = $3 and redeemed_at is null and revoked_at is null",
            &[&user.id, &id, &ward.id],
        )
        .await?;
    if n == 0 {
        return Err(AppError::NotFound);
    }
    tx.commit().await?;
    Ok(with_notice(&ward.path("/access"), "invite_revoked"))
}

#[derive(Deserialize)]
pub struct AssignForm {
    csrf: String,
    user: Uuid,
    role: Uuid,
}

pub async fn assign(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Form(f): Form<AssignForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    if f.user == user.id {
        return Err(AppError::BadRequest("You cannot give a role to yourself. Ask another access administrator, or use an invitation.".into()));
    }
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageAccess)?;
    tx.query_opt("select 1 from ward_roles where id = $1 and ward_id = $2 and archived_at is null", &[&f.role, &ward.id])
        .await?
        .ok_or_else(|| AppError::BadRequest("Choose a role from this ward.".into()))?;
    // Only people who have been leaders in this ward; others are invited.
    tx.query_opt("select 1 from role_holders where ward_id = $1 and user_id = $2 limit 1", &[&ward.id, &f.user])
        .await?
        .ok_or_else(|| AppError::BadRequest("Invite people who are new to this ward.".into()))?;
    tx.execute(
        "insert into role_holders (ward_id, ward_role_id, user_id, assigned_by) values ($1, $2, $3, $4)
         on conflict do nothing",
        &[&ward.id, &f.role, &f.user, &user.id],
    )
    .await?;
    tx.commit().await?;
    Ok(with_notice(&ward.path("/access"), "assigned"))
}

/// Active administrators other than those in `excluding`.
async fn other_admins(tx: &Transaction<'_>, ward: Uuid, excluding: &[Uuid]) -> AppResult<i64> {
    Ok(tx
        .query_one(
            "select count(*) from role_holders h join ward_roles r on r.id = h.ward_role_id
             where h.ward_id = $1 and h.ended_at is null and r.kind = 'ward_admin' and r.archived_at is null
               and not (h.id = any($2))",
            &[&ward, &excluding],
        )
        .await?
        .get(0))
}

/// Takes the ward's administrator-change lock, then checks again that the signed-in person is
/// still an access administrator: another administrator may have removed them while they waited.
async fn lock_admin_changes(tx: &Transaction<'_>, ward: Uuid) -> AppResult<()> {
    tx.execute("select pg_advisory_xact_lock(hashtextextended('wlp-admins:' || $1::uuid::text, 0))", &[&ward]).await?;
    let still_admin: bool = tx.query_one("select app.has_perm($1, 'manage_access')", &[&ward]).await?.get(0);
    if still_admin { Ok(()) } else { Err(AppError::Forbidden) }
}

const LAST_ADMIN: &str = "This is the ward's last access administrator. Give the role to someone else first, so the ward is not left without one.";

pub async fn end_holding(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, id)): Path<(Uuid, Uuid)>,
    Form(f): Form<CsrfForm>,
) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageAccess)?;
    // One administrator change at a time per ward, so two removals racing cannot both see the
    // other administrator as still active and leave the ward with none.
    lock_admin_changes(&tx, ward.id).await?;
    let kind: String = tx
        .query_opt(
            "select r.kind::text from role_holders h join ward_roles r on r.id = h.ward_role_id
             where h.id = $1 and h.ward_id = $2 and h.ended_at is null for update of h",
            &[&id, &ward.id],
        )
        .await?
        .ok_or(AppError::NotFound)?
        .get(0);
    if kind == "ward_admin" && other_admins(&tx, ward.id, &[id]).await? == 0 {
        return Err(AppError::BadRequest(LAST_ADMIN.into()));
    }
    tx.execute("update role_holders set ended_at = now(), ended_by = $1 where id = $2", &[&user.id, &id]).await?;
    tx.commit().await?;
    Ok(with_notice(&ward.path("/access"), "ended"))
}

pub async fn remove_member(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((ward_id, member)): Path<(Uuid, Uuid)>,
    Form(f): Form<CsrfForm>,
) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageAccess)?;
    // One administrator change at a time per ward, so two removals racing cannot both see the
    // other administrator as still active and leave the ward with none.
    lock_admin_changes(&tx, ward.id).await?;
    let theirs: Vec<Uuid> = tx
        .query("select id from role_holders where ward_id = $1 and user_id = $2 and ended_at is null for update", &[&ward.id, &member])
        .await?
        .iter()
        .map(|r| r.get(0))
        .collect();
    if theirs.is_empty() {
        return Err(AppError::NotFound);
    }
    if other_admins(&tx, ward.id, &theirs).await? == 0 {
        return Err(AppError::BadRequest(LAST_ADMIN.into()));
    }
    tx.execute("update role_holders set ended_at = now(), ended_by = $1 where id = any($2)", &[&user.id, &theirs]).await?;
    tx.commit().await?;
    if member == user.id {
        return Ok(with_notice("/", "removed"));
    }
    Ok(with_notice(&ward.path("/access"), "removed"))
}

#[derive(Deserialize)]
pub struct RoleForm {
    csrf: String,
    name: String,
    kind: String,
}

pub async fn add_role(State(state): State<AppState>, user: CurrentUser, Path(ward_id): Path<Uuid>, Form(f): Form<RoleForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    let name = required(&f.name, 80, "Role name")?;
    let kind = RoleKind::from_db(&f.kind).ok_or_else(|| AppError::BadRequest("Choose a kind of role.".into()))?;
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let ward = load_ward(&tx, ward_id).await?;
    ward.require(Perm::ManageAccess)?;
    let r = tx.execute("insert into ward_roles (ward_id, name, kind, sort) values ($1, $2, $3::text::role_kind, 200)", &[&ward.id, &name, &kind.as_db()]).await;
    match r {
        Err(e) if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) => {
            return Err(AppError::BadRequest("This ward already has a role with that name.".into()));
        }
        other => {
            other?;
        }
    }
    tx.commit().await?;
    Ok(with_notice(&ward.path("/access"), "role_added"))
}

// Redeeming an invitation -----------------------------------------------------------------------

fn valid_token(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

pub async fn invite_page(State(state): State<AppState>, MaybeUser(user): MaybeUser, Path(token): Path<String>) -> AppResult<Response> {
    if !valid_token(&token) {
        return Err(AppError::NotFound);
    }
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, None).await?;
    let row = tx
        .query_opt("select ward_name, role_name, email, state from app.invitation_preview($1)", &[&auth::token_hash(&token)])
        .await?
        .ok_or(AppError::NotFound)?;
    tx.commit().await?;
    let (ward_name, role_name, email, inv_state): (String, String, String, String) = (row.get(0), row.get(1), row.get(2), row.get(3));
    let here = format!("/invite/{token}");
    let chrome = match &user {
        Some(u) => Chrome::user(u),
        None => Chrome::bare(),
    };
    let body = html! {
        section class="card narrow" {
            h1 { "Invitation to " (ward_name) }
            p class="lead" { "Role: " (role_name) }
            @match inv_state.as_str() {
                "open" => {
                    @match &user {
                        Some(u) if u.email.eq_ignore_ascii_case(&email) => {
                            form method="post" action=(here) {
                                (csrf(u))
                                button class="primary" type="submit" data-busy="Accepting…" { "Accept invitation" }
                            }
                        }
                        Some(u) => {
                            p class="notice warning" role="alert" {
                                "This invitation is for " (email) ", but you are signed in as " (u.email) ". Sign out, then sign in or create an account with " (email) "."
                            }
                        }
                        None => {
                            p { "This invitation is for " strong { (email) } ". Sign in with that email, or create an account with it, to accept." }
                            div class="actions" {
                                a class="button primary" href=(format!("/login?next={}&email={}", urlencode(&here), urlencode(&email))) { "Sign in" }
                                a class="button" href=(format!("/signup?next={}&email={}", urlencode(&here), urlencode(&email))) { "Create an account" }
                            }
                        }
                    }
                }
                "used" => { p class="notice warning" role="alert" { "This invitation has already been used. Ask your ward access administrator for a new one if you need it." } }
                "expired" => { p class="notice warning" role="alert" { "This invitation has expired. Ask your ward access administrator for a new one." } }
                _ => { p class="notice warning" role="alert" { "This invitation was revoked." } }
            }
        }
    };
    Ok(page(&chrome, "Invitation", body).into_response())
}

pub async fn redeem(State(state): State<AppState>, user: CurrentUser, Path(token): Path<String>, Form(f): Form<CsrfForm>) -> AppResult<Response> {
    user.check_csrf(&f.csrf)?;
    if !valid_token(&token) {
        return Err(AppError::NotFound);
    }
    let mut c = db::client(&state.pool).await?;
    let tx = db::begin(&mut c, Some(user.id)).await?;
    let row = tx.query_one("select outcome, ward_id from app.redeem_invitation($1)", &[&auth::token_hash(&token)]).await?;
    tx.commit().await?;
    let outcome: String = row.get(0);
    match (outcome.as_str(), row.get::<_, Option<Uuid>>(1)) {
        ("ok", Some(ward)) => Ok(with_notice(&format!("/w/{ward}"), "joined")),
        ("wrong_recipient", _) => {
            Err(AppError::BadRequest("This invitation was sent to a different email address than the one you are signed in with.".into()))
        }
        ("own_invitation", _) => {
            Err(AppError::BadRequest("You created this invitation, so you can't accept it. Another access administrator has to give you a role.".into()))
        }
        ("used", _) => Err(AppError::BadRequest("This invitation has already been used.".into())),
        ("expired", _) => Err(AppError::BadRequest("This invitation has expired.".into())),
        ("revoked", _) => Err(AppError::BadRequest("This invitation was revoked.".into())),
        _ => Err(AppError::NotFound),
    }
}
