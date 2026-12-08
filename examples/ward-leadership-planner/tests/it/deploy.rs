//! What a hosted deployment relies on: the server refuses a connection row-level security would
//! not apply to, and the demo's nightly reset erases what visitors added.

use ward_leadership_planner::{db, seed};

use crate::harness::app;

#[tokio::test]
async fn the_server_refuses_to_run_as_the_schema_owner() {
    let t = app().await;
    let as_owner = db::pool(&t.owner_url, 1).expect("pool");
    assert!(db::check_app_connection(&as_owner).await.is_err(), "the owner bypasses row-level security");
    let as_app = db::pool(&t.app_url, 1).expect("pool");
    assert!(db::check_app_connection(&as_app).await.is_ok());
}

#[tokio::test]
async fn the_demo_reset_erases_visitor_changes_and_reloads_the_demo() {
    let mut t = app().await;
    let m = t.maple;
    let visitor = t.signup("visitor@elsewhere.example", "A Visitor").await;
    drop(visitor);
    let s = t.login("counselor1@maple.example").await;
    let page =
        s.post(&format!("/w/{m}/announcements"), &[("title", "Visitor note"), ("body", ""), ("starts_on", "2026-01-01"), ("ends_on", "2026-01-02")]).await;
    assert!(page.status.is_redirection(), "announcement saved");

    db::clear_data(&t.owner).await.expect("clear");
    seed::seed(&mut t.owner).await.expect("seed");

    let left: i64 = t
        .owner
        .query_one(
            "select (select count(*) from users where email = 'visitor@elsewhere.example')
                  + (select count(*) from announcements where title = 'Visitor note')",
            &[],
        )
        .await
        .expect("count")
        .get(0);
    assert_eq!(left, 0, "visitor changes are gone");
    // The demo works again: a demo leader can sign in and reach the reloaded ward.
    let ward: uuid::Uuid = t.uuid("select id from wards where name = $1", seed::MAPLE).await;
    let page = t.login("clerk@maple.example").await.get(&format!("/w/{ward}/records")).await;
    assert!(page.text().contains("Ready to record"));
}
