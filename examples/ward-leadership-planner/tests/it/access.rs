//! Invitations, role handover and removal.

use axum::http::StatusCode;

use crate::harness::{app, app_with};

fn invite_token(body: &str) -> String {
    let marker = "/invite/";
    let start = body.find(marker).expect("invitation link") + marker.len();
    body[start..start + 64].to_string()
}

#[tokio::test]
async fn a_released_leader_loses_access_at_once_and_the_successor_sees_the_open_work() {
    let t = app().await;
    let m = t.maple;
    let elena = t.login("counselor1@maple.example").await;
    let meeting = t.meeting(m, t.next_sunday).await;
    assert_eq!(elena.get(&format!("/w/{m}")).await.status, StatusCode::OK);

    // The access administrator releases Elena from First Counselor.
    let admin = t.login("admin@maple.example").await;
    let holding = t
        .uuid(
            "select h.id from role_holders h join users u on u.id = h.user_id
             where u.email = $1 and h.ended_at is null",
            "counselor1@maple.example",
        )
        .await;
    let ended = admin.post(&format!("/w/{m}/access/holders/{holding}/end"), &[]).await;
    assert_eq!(ended.notice().as_deref(), Some("ended"));

    // Her existing session no longer reaches the ward, by any route.
    for path in [format!("/w/{m}"), format!("/w/{m}/programs/{meeting}"), format!("/w/{m}/programs/{meeting}/conduct")] {
        assert_eq!(elena.get(&path).await.status, StatusCode::NOT_FOUND, "GET {path}");
    }
    let program_item =
        t.uuid("select id from program_items where business_item_id = (select id from business_items where person_name = $1)", "Ana Whitaker").await;
    let present = elena
        .post(&format!("/w/{m}/programs/{meeting}/items/{program_item}/present"), &[("idem", &uuid::Uuid::new_v4().to_string()), ("confirm", "yes")])
        .await;
    assert_eq!(present.status, StatusCode::NOT_FOUND);
    assert!(!elena.get("/").await.text().contains("Maple Grove Ward"));

    // The successor is invited to the same role and sees what the role still owes.
    let invite = admin
        .post(
            &format!("/w/{m}/access/invite"),
            &[
                ("email", "newcounselor@maple.example"),
                (
                    "role",
                    &t.uuid(
                        "select id from ward_roles where name = 'First Counselor' and ward_id = (select id from wards where name = $1)",
                        "Maple Grove Ward",
                    )
                    .await
                    .to_string(),
                ),
            ],
        )
        .await;
    assert_eq!(invite.status, StatusCode::OK);
    let token = invite_token(&invite.body);
    let marcus = t.login("newcounselor@maple.example").await;
    let joined = marcus.post(&format!("/invite/{token}"), &[]).await;
    assert_eq!(joined.location.as_deref(), Some(format!("/w/{m}?notice=joined").as_str()));
    let dash = marcus.get(&format!("/w/{m}")).await.text();
    let mine = &dash[dash.find("Actions for your roles").expect("actions")..dash.find("Business ready").expect("ready")];
    assert!(mine.contains("Ana Whitaker"), "the role's open presentation follows the role");

    // Earlier work is still credited to the leader who did it.
    let ana = t.item("Ana Whitaker").await;
    let history = marcus.get(&format!("/w/{m}/business/{ana}")).await.text();
    assert!(history.contains("Elena Marsh"));
}

#[tokio::test]
async fn an_invitation_works_once_and_only_for_its_recipient() {
    let t = app().await;
    let m = t.maple;
    let admin = t.login("admin@maple.example").await;
    let clerk_role =
        t.uuid("select id from ward_roles where name = 'Assistant Clerk' and ward_id = (select id from wards where name = $1)", "Maple Grove Ward").await;
    let invite = admin.post(&format!("/w/{m}/access/invite"), &[("email", "Pat.Newman@example.org"), ("role", &clerk_role.to_string())]).await;
    let token = invite_token(&invite.body);

    // Someone else, signed in, cannot use it.
    let priya = t.login("secretary@maple.example").await;
    let wrong = priya.post(&format!("/invite/{token}"), &[]).await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    assert!(wrong.text().contains("different email address"));
    let riverbend = t.login("bishop@riverbend.example").await;
    assert_eq!(riverbend.post(&format!("/invite/{token}"), &[]).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(riverbend.get(&format!("/w/{m}")).await.status, StatusCode::NOT_FOUND);

    // The recipient (email case does not matter) can, once.
    let pat = t.signup("pat.newman@example.org", "Pat Newman").await;
    let preview = pat.get(&format!("/invite/{token}")).await;
    assert!(preview.text().contains("Accept invitation"));
    let ok = pat.post(&format!("/invite/{token}"), &[]).await;
    assert_eq!(ok.notice().as_deref(), Some("joined"));
    let again = pat.post(&format!("/invite/{token}"), &[]).await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    assert!(again.text().contains("already been used"));
    assert_eq!(pat.get(&format!("/w/{m}/records")).await.status, StatusCode::OK);

    // An expired invitation is refused.
    let late = admin.post(&format!("/w/{m}/access/invite"), &[("email", "late@example.org"), ("role", &clerk_role.to_string())]).await;
    let late_token = invite_token(&late.body);
    t.owner.execute("update invitations set expires_at = now() - interval '1 minute' where email = 'late@example.org'", &[]).await.expect("expire");
    let late_user = t.signup("late@example.org", "Lee Late").await;
    let expired = late_user.post(&format!("/invite/{late_token}"), &[]).await;
    assert_eq!(expired.status, StatusCode::BAD_REQUEST);
    assert!(expired.text().contains("expired"));
    assert_eq!(late_user.get(&format!("/w/{m}")).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn administrators_cannot_grant_themselves_roles_or_leave_the_ward_without_one() {
    let t = app().await;
    let m = t.maple;
    let admin = t.login("admin@maple.example").await;
    let grace = t.user("admin@maple.example").await;
    let bishop_role = t.uuid("select id from ward_roles where name = 'Bishop' and ward_id = (select id from wards where name = $1)", "Maple Grove Ward").await;
    let selfgrant = admin.post(&format!("/w/{m}/access/assign"), &[("user", &grace.to_string()), ("role", &bishop_role.to_string())]).await;
    assert_eq!(selfgrant.status, StatusCode::BAD_REQUEST);
    // The data layer refuses it as well.
    let (c, _h) = t.as_app_user(grace).await;
    let direct = c.execute("insert into role_holders (ward_id, ward_role_id, user_id) values ($1, $2, $3)", &[&m, &bishop_role, &grace]).await;
    assert!(direct.is_err());

    let own = t.uuid("select h.id from role_holders h join users u on u.id = h.user_id where u.email = $1 and h.ended_at is null", "admin@maple.example").await;
    let last = admin.post(&format!("/w/{m}/access/holders/{own}/end"), &[]).await;
    assert_eq!(last.status, StatusCode::BAD_REQUEST);
    assert!(last.text().contains("last access administrator"));
}

#[tokio::test]
async fn a_new_ward_starts_separate_with_its_creator_as_administrator() {
    let t = app().await;
    let s = t.signup("founder@example.org", "Rae Founder").await;
    let created = s.post("/wards", &[("name", "Cedar Hollow Ward"), ("timezone", "America/Chicago"), ("role", "Bishop")]).await;
    assert_eq!(created.notice().as_deref(), Some("ward_created"));
    let ward_path = created.location.expect("location").split('?').next().expect("path").to_string();
    let dash = s.get(&ward_path).await;
    assert_eq!(dash.status, StatusCode::OK);
    assert!(dash.text().contains("Bishop") && dash.text().contains("Ward Access Administrator"));
    assert!(!dash.text().contains("Ana Whitaker"));
    assert_eq!(s.get(&format!("{ward_path}/access")).await.status, StatusCode::OK);
    assert_eq!(s.get(&format!("/w/{}", t.maple)).await.status, StatusCode::NOT_FOUND);
    let templates = s.get(&format!("{ward_path}/templates")).await.text();
    assert!(templates.contains("Presentation for sustaining") && templates.contains("Local planning aid"));
}

#[tokio::test]
async fn an_administrator_cannot_get_a_role_by_inviting_themselves() {
    let t = app().await;
    let m = t.maple;
    let admin = t.login("admin@maple.example").await;
    let grace = t.user("admin@maple.example").await;
    let bishop_role = t.uuid("select id from ward_roles where name = 'Bishop' and ward_id = (select id from wards where name = $1)", "Maple Grove Ward").await;

    // The form refuses an invitation to their own address.
    let own = admin.post(&format!("/w/{m}/access/invite"), &[("email", "Admin@Maple.example"), ("role", &bishop_role.to_string())]).await;
    assert_eq!(own.status, StatusCode::BAD_REQUEST);

    // And an invitation they created for their own address cannot be accepted by them.
    let (token, hash) = ward_leadership_planner::auth::new_token();
    t.owner
        .execute(
            "insert into invitations (ward_id, ward_role_id, email, token_hash, created_by, expires_at)
             values ($1, $2, 'admin@maple.example', $3, $4, now() + interval '1 day')",
            &[&m, &bishop_role, &hash, &grace],
        )
        .await
        .expect("invitation");
    let accept = admin.post(&format!("/invite/{token}"), &[]).await;
    assert_eq!(accept.status, StatusCode::BAD_REQUEST);
    assert!(accept.text().contains("You created this invitation"));
    assert_eq!(admin.get(&format!("/w/{m}/business")).await.status, StatusCode::FORBIDDEN, "still no calling details");
}

#[tokio::test]
async fn repeated_failed_sign_ins_lock_that_account_only() {
    let t = app().await;
    for _ in 0..ward_leadership_planner::web::limit::MAX_FAILURES {
        assert_eq!(t.try_login("clerk@maple.example", "wrong-password-1").await, StatusCode::UNAUTHORIZED);
    }
    // Locked now, even with the right password.
    assert_eq!(t.try_login("clerk@maple.example", ward_leadership_planner::seed::DEMO_PASSWORD).await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(t.try_login("bishop@maple.example", ward_leadership_planner::seed::DEMO_PASSWORD).await, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn sign_ins_across_many_accounts_hit_the_server_budget() {
    let t = app_with(|c| c.login_budget_per_minute = 5).await;
    for n in 0..5 {
        assert_eq!(t.try_login(&format!("nobody{n}@spray.example"), "guess-1").await, StatusCode::UNAUTHORIZED);
    }
    // A real account with the right password is refused too until the minute passes: the budget
    // counts every attempt, whichever account it names.
    let refused = t.try_login_response("bishop@maple.example", ward_leadership_planner::seed::DEMO_PASSWORD).await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = refused.headers().get(axum::http::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    assert!((1..=60).contains(&retry), "Retry-After should name a wait within the minute, got {retry}");
}

#[tokio::test]
async fn an_overlong_sign_in_email_is_refused_without_using_the_budget() {
    let t = app_with(|c| c.login_budget_per_minute = 1).await;
    let long = format!("{}@spray.example", "x".repeat(300));
    for _ in 0..3 {
        assert_eq!(t.try_login(&long, "guess-1").await, StatusCode::UNAUTHORIZED);
    }
    // The single attempt in the budget is still there for a real sign-in.
    assert_eq!(t.try_login("bishop@maple.example", ward_leadership_planner::seed::DEMO_PASSWORD).await, StatusCode::SEE_OTHER);
}
