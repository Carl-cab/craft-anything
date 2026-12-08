//! Sacrament meeting planning: copying, conflicts, reordering, and a conducting view that only
//! looks.

use axum::http::StatusCode;
use chrono::Days;

use crate::harness::app;

#[tokio::test]
async fn copying_last_sunday_clears_one_time_names_and_shows_only_current_announcements() {
    let t = app().await;
    let counselor = t.login("counselor1@maple.example").await;
    let m = t.maple;
    let last = t.meeting(m, t.last_sunday).await;
    let date = t.next_sunday.checked_add_days(Days::new(7)).expect("date");

    let created = counselor.post(&format!("/w/{m}/programs"), &[("date", &date.format("%Y-%m-%d").to_string()), ("copy_from", &last.to_string())]).await;
    assert_eq!(created.status, StatusCode::SEE_OTHER);
    assert_eq!(created.notice().as_deref(), Some("copied"));
    let new_meeting = t.meeting(m, date).await;
    let page = counselor.get(created.location.as_deref().expect("redirect")).await;
    assert_eq!(page.status, StatusCode::OK);
    let text = page.text();

    // Recurring roles stay; one-time participants, hymns and notes are cleared.
    assert!(text.contains("Program copied"));
    assert!(page.body.contains("value=\"Bishop Daniel Okafor\""));
    assert!(page.body.contains("value=\"Elena Marsh\""));
    for gone in [
        "Sister Mae Thornton",
        "Owen Lister",
        "Brother Isaac Lowell",
        "Brother Ken Abara",
        "Primary children",
        "Morning Comes Over the Valley",
        "Topic: gratitude",
    ] {
        assert!(!text.contains(gone), "{gone} should have been cleared");
    }
    // Only announcements whose dates cover the new meeting.
    assert!(text.contains("Ward temple night"));
    for not_current in ["Youth conference sign-ups", "Food drive drop-off", "Christmas program rehearsal"] {
        assert!(!text.contains(not_current), "{not_current} is not current on {date}");
    }
    // Last week's completed business is dropped; business ready now is included.
    assert!(!text.contains("Leo Fairbanks"));
    assert!(text.contains("Ana Whitaker"));

    // Same order of headings as the source.
    let headings = |id| {
        let owner = &t.owner;
        async move {
            owner
                .query("select label from program_items where meeting_id = $1 order by position", &[&id])
                .await
                .expect("labels")
                .iter()
                .map(|r| r.get::<_, String>(0))
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(headings(last).await, headings(new_meeting).await);

    // Asking again for the same date opens the existing program instead of making a second.
    let again = counselor.post(&format!("/w/{m}/programs"), &[("date", &date.format("%Y-%m-%d").to_string()), ("copy_from", &last.to_string())]).await;
    assert_eq!(again.notice().as_deref(), Some("program_exists"));
}

#[tokio::test]
async fn two_leaders_editing_one_program_get_a_conflict_instead_of_a_silent_overwrite() {
    let t = app().await;
    let m = t.maple;
    let meeting = t.meeting(m, t.next_sunday).await;
    let path = format!("/w/{m}/programs/{meeting}");
    let elena = t.login("counselor1@maple.example").await;
    let priya = t.login("secretary@maple.example").await;
    let elena_page = elena.get(&path).await;
    let priya_page = priya.get(&path).await;
    let slot: uuid::Uuid = t
        .owner
        .query_one("select id from program_items where meeting_id = $1 and kind = 'speaker' and person_name = ''", &[&meeting])
        .await
        .expect("open speaker slot")
        .get(0);
    let field = format!("person:{slot}");

    let saved = elena.post_program(&path, &elena_page, &[(&field, "Sister Rosa Delgado")], "save").await;
    assert_eq!(saved.status, StatusCode::SEE_OTHER);
    assert_eq!(saved.notice().as_deref(), Some("saved"));

    let conflict = priya.post_program(&path, &priya_page, &[(&field, "Brother Theo Park")], "save").await;
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    let text = conflict.text();
    assert!(text.contains("Not saved: someone else changed this program"));
    assert!(text.contains("Elena Marsh"), "the message names who saved first");
    assert!(text.contains("Brother Theo Park"), "the message lists the change that was not saved");
    assert_eq!(t.text("select person_name from program_items where id = $1", slot).await, "Sister Rosa Delgado");

    // Working from the current version succeeds.
    let retry = priya.post_program(&path, &conflict, &[(&field, "Brother Theo Park")], "save").await;
    assert_eq!(retry.status, StatusCode::SEE_OTHER);
    assert_eq!(t.text("select person_name from program_items where id = $1", slot).await, "Brother Theo Park");
}

#[tokio::test]
async fn moving_an_item_changes_the_saved_order() {
    let t = app().await;
    let m = t.maple;
    let meeting = t.meeting(m, t.next_sunday).await;
    let path = format!("/w/{m}/programs/{meeting}");
    let s = t.login("counselor2@maple.example").await;
    let order = || async {
        t.owner
            .query("select label from program_items where meeting_id = $1 order by position", &[&meeting])
            .await
            .expect("order")
            .iter()
            .map(|r| r.get::<_, String>(0))
            .collect::<Vec<_>>()
    };
    let before = order().await;
    let invocation: uuid::Uuid =
        t.owner.query_one("select id from program_items where meeting_id = $1 and label = 'Invocation'", &[&meeting]).await.expect("invocation").get(0);
    let page = s.get(&path).await;
    let moved = s.post_program(&path, &page, &[], &format!("up:{invocation}")).await;
    assert_eq!(moved.status, StatusCode::SEE_OTHER);
    let after = order().await;
    let at = |v: &[String], l: &str| v.iter().position(|x| x == l).expect("label");
    assert!(at(&after, "Invocation") < at(&before, "Invocation"));
    assert!(at(&after, "Invocation") < at(&after, "Opening hymn"));
}

#[tokio::test]
async fn opening_and_paging_through_the_conducting_view_changes_nothing() {
    let t = app().await;
    let m = t.maple;
    let meeting = t.meeting(m, t.next_sunday).await;
    let ana = t.item("Ana Whitaker").await;
    let s = t.login("counselor1@maple.example").await;
    let before = (t.state(ana).await, t.count("select count(*) from business_events where item_id = $1", ana).await);
    let first = s.get(&format!("/w/{m}/programs/{meeting}/conduct")).await;
    assert_eq!(first.status, StatusCode::OK);
    assert!(first.body.contains("aria-current=\"step\""));
    for n in 1..=15 {
        let p = s.get(&format!("/w/{m}/programs/{meeting}/conduct?n={n}")).await;
        assert_eq!(p.status, StatusCode::OK);
    }
    let after = (t.state(ana).await, t.count("select count(*) from business_events where item_id = $1", ana).await);
    assert_eq!(before, after);
    let presented: i64 = t.count("select count(*) from program_items where meeting_id = $1 and presented_at is not null", meeting).await;
    assert_eq!(presented, 0);
}

#[tokio::test]
async fn confirming_a_presentation_makes_an_editor_opened_earlier_reload() {
    let t = app().await;
    let m = t.maple;
    let meeting = t.meeting(m, t.next_sunday).await;
    let ana = t.item("Ana Whitaker").await;
    let item: uuid::Uuid = t
        .owner
        .query_one("select id from program_items where business_item_id = $1 and meeting_id = $2", &[&ana, &meeting])
        .await
        .expect("program item")
        .get(0);
    let program = format!("/w/{m}/programs/{meeting}");
    let priya = t.login("secretary@maple.example").await;
    let editor = priya.get(&program).await;

    let elena = t.login("counselor1@maple.example").await;
    let confirmed =
        elena.post(&format!("{program}/items/{item}/present"), &[("idem", &uuid::Uuid::new_v4().to_string()), ("n", "6"), ("confirm", "yes")]).await;
    assert_eq!(confirmed.notice().as_deref(), Some("presented"));

    // The editor opened before the confirmation is refused, and the item stays on the program.
    let stale = priya.post_program(&program, &editor, &[], &format!("remove:{item}")).await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(t.count("select count(*) from program_items where id = $1", item).await, 1);
    // A current editor cannot remove it either: it was presented.
    let fresh = priya.get(&program).await;
    let refused = priya.post_program(&program, &fresh, &[], &format!("remove:{item}")).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(t.count("select count(*) from program_items where id = $1", item).await, 1);
}
