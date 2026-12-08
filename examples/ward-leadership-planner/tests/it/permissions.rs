//! Ward isolation and the permission matrix, at the HTTP and data layers.

use axum::http::StatusCode;
use ward_leadership_planner::perms::{Perm, RoleKind};

use crate::harness::app;

#[tokio::test]
async fn permission_matrix_in_code_matches_the_database() {
    let t = app().await;
    let rows = t.owner.query("select kind::text, perm from role_permissions", &[]).await.expect("matrix");
    let mut db: Vec<(String, String)> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
    let mut code: Vec<(String, String)> =
        RoleKind::ALL.iter().flat_map(|k| k.perms().iter().map(move |p| (k.as_db().to_string(), p.as_db().to_string()))).collect();
    db.sort();
    code.sort();
    assert_eq!(db, code);
    assert!(db.iter().all(|(_, p)| Perm::from_db(p).is_some()));
}

#[tokio::test]
async fn a_leader_in_another_ward_cannot_read_or_change_records_even_by_id() {
    let t = app().await;
    let other = t.login("bishop@riverbend.example").await;
    let ana = t.item("Ana Whitaker").await;
    let meeting = t.meeting(t.maple, t.next_sunday).await;
    let program_item: uuid::Uuid = t.owner.query_one("select id from program_items where business_item_id = $1", &[&ana]).await.expect("program item").get(0);
    let (m, r) = (t.maple, t.riverbend);
    let events_before = t.count("select count(*) from business_events where item_id = $1", ana).await;

    // Direct URLs into the first ward, and the first ward's ids under the second ward's path.
    for path in [
        format!("/w/{m}"),
        format!("/w/{m}/business/{ana}"),
        format!("/w/{r}/business/{ana}"),
        format!("/w/{m}/programs/{meeting}"),
        format!("/w/{r}/programs/{meeting}"),
        format!("/w/{r}/programs/{meeting}/conduct"),
        format!("/w/{m}/records"),
    ] {
        let page = other.get(&path).await;
        assert_eq!(page.status, StatusCode::NOT_FOUND, "GET {path}");
        assert!(!page.text().contains("Ana Whitaker"), "GET {path} leaked a name");
    }
    let step = t.text("select current_step_id::text from business_items where id = $1", ana).await;
    for path in [format!("/w/{m}/business/{ana}/action"), format!("/w/{r}/business/{ana}/action")] {
        let page = other
            .post(&path, &[("idem", &uuid::Uuid::new_v4().to_string()), ("action", "cancel"), ("expected_step", &step), ("expected_status", "active")])
            .await;
        assert_eq!(page.status, StatusCode::NOT_FOUND, "POST {path}");
    }
    for path in [format!("/w/{m}/programs/{meeting}/items/{program_item}/present"), format!("/w/{r}/programs/{meeting}/items/{program_item}/present")] {
        let page = other.post(&path, &[("idem", &uuid::Uuid::new_v4().to_string()), ("confirm", "yes")]).await;
        assert_eq!(page.status, StatusCode::NOT_FOUND, "POST {path}");
    }
    // Copying another ward's program into one's own ward.
    let copy = other.post(&format!("/w/{r}/programs"), &[("date", "2099-01-04"), ("copy_from", &meeting.to_string())]).await;
    assert_eq!(copy.status, StatusCode::NOT_FOUND);
    assert_eq!(t.count("select count(*) from business_events where item_id = $1", ana).await, events_before);
    assert_eq!(t.state(ana).await, ("Presentation for sustaining".to_string(), "active".to_string()));
}

#[tokio::test]
async fn the_database_itself_refuses_cross_ward_access() {
    let t = app().await;
    let other = t.user("bishop@riverbend.example").await;
    let ana = t.item("Ana Whitaker").await;
    let (c, _h) = t.as_app_user(other).await;
    let seen = c.query("select id from business_items where id = $1", &[&ana]).await.expect("select");
    assert!(seen.is_empty());
    let changed = c.execute("update business_items set person_name = 'Changed' where id = $1", &[&ana]).await.expect("update");
    assert_eq!(changed, 0);
    let insert = c
        .execute(
            "insert into business_events (ward_id, item_id, event_type, actor_user_id, actor_name)
             values ((select ward_id from business_items where id = $1), $1, 'presented', $2, 'x')",
            &[&ana, &other],
        )
        .await;
    assert!(insert.is_err(), "insert into another ward's history must fail");
    let programs = c.query("select 1 from program_items where ward_id = $1", &[&t.maple]).await.expect("select programs");
    assert!(programs.is_empty());
    // The app role cannot read password hashes or sessions at all.
    assert!(c.query("select password_hash from users", &[]).await.is_err());
    assert!(c.query("select * from sessions", &[]).await.is_err());
}

#[tokio::test]
async fn access_administration_does_not_include_calling_details() {
    let t = app().await;
    let admin = t.login("admin@maple.example").await;
    let m = t.maple;
    assert_eq!(admin.get(&format!("/w/{m}/business")).await.status, StatusCode::FORBIDDEN);
    assert_eq!(admin.get(&format!("/w/{m}/records")).await.status, StatusCode::FORBIDDEN);
    let access = admin.get(&format!("/w/{m}/access")).await;
    assert_eq!(access.status, StatusCode::OK);
    let text = access.text();
    assert!(text.contains("Elena Marsh") && text.contains("First Counselor"));
    assert!(!text.contains("Ana Whitaker") && !text.contains("Primary teacher"));
    let dash = admin.get(&format!("/w/{m}")).await.text();
    assert!(!dash.contains("Ana Whitaker"));
}

#[tokio::test]
async fn organization_presidents_see_programs_but_not_calling_details() {
    let t = app().await;
    let rs = t.login("rspresident@maple.example").await;
    let m = t.maple;
    let meeting = t.meeting(m, t.next_sunday).await;
    assert_eq!(rs.get(&format!("/w/{m}/business")).await.status, StatusCode::FORBIDDEN);
    let program = rs.get(&format!("/w/{m}/programs/{meeting}")).await;
    assert_eq!(program.status, StatusCode::OK);
    assert!(program.text().contains("Brother Felix Grant"));
    assert!(!program.text().contains("Ana Whitaker"));
    let conduct = rs.get(&format!("/w/{m}/programs/{meeting}/conduct?n=6")).await;
    assert!(!conduct.text().contains("Ana Whitaker"));
    let save = rs.post_program(&format!("/w/{m}/programs/{meeting}"), &program, &[], "save").await;
    assert_eq!(save.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn clerks_cannot_edit_programs_or_move_items_forward() {
    let t = app().await;
    let clerk = t.login("clerk@maple.example").await;
    let m = t.maple;
    let meeting = t.meeting(m, t.next_sunday).await;
    let hazel = t.item("Hazel Monroe").await;
    let step = t.text("select current_step_id::text from business_items where id = $1", hazel).await;
    let page = clerk.get(&format!("/w/{m}/programs/{meeting}")).await;
    let save = clerk.post_program(&format!("/w/{m}/programs/{meeting}"), &page, &[], "save").await;
    assert_eq!(save.status, StatusCode::FORBIDDEN);
    let act = clerk
        .post(
            &format!("/w/{m}/business/{hazel}/action"),
            &[("idem", &uuid::Uuid::new_v4().to_string()), ("action", "advance"), ("expected_step", &step), ("expected_status", "active")],
        )
        .await;
    assert_eq!(act.status, StatusCode::FORBIDDEN);
    assert_eq!(t.state(hazel).await.0, "Proposal");
}

#[tokio::test]
async fn forms_without_the_session_token_are_refused() {
    let t = app().await;
    let mut s = t.login("secretary@maple.example").await;
    s.csrf = "forged".into();
    let m = t.maple;
    let page = s.post(&format!("/w/{m}/announcements"), &[("title", "Forged"), ("body", ""), ("starts_on", "2026-01-01"), ("ends_on", "2026-01-02")]).await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);
    let n: i64 = t.owner.query_one("select count(*) from announcements where title = 'Forged'", &[]).await.expect("count").get(0);
    assert_eq!(n, 0);
}
