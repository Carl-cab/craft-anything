//! Callings through presentation and recording, exactly once.

use axum::http::StatusCode;
use uuid::Uuid;

use crate::harness::app;

#[tokio::test]
async fn a_ready_sustaining_is_confirmed_once_however_often_it_is_tapped() {
    let t = app().await;
    let m = t.maple;
    let meeting = t.meeting(m, t.next_sunday).await;
    let ana = t.item("Ana Whitaker").await;
    let elena = t.login("counselor1@maple.example").await;

    // It is on the program and in the conducting view, with an explicit confirmation.
    let conduct = elena.get(&format!("/w/{m}/programs/{meeting}/conduct?n=6")).await;
    let text = conduct.text();
    assert!(text.contains("Ana Whitaker") && text.contains("Primary teacher"));
    assert!(text.contains("Confirm presented"));
    let program_item: Uuid = t
        .owner
        .query_one("select id from program_items where business_item_id = $1 and meeting_id = $2", &[&ana, &meeting])
        .await
        .expect("program item")
        .get(0);
    let path = format!("/w/{m}/programs/{meeting}/items/{program_item}/present");

    // Without ticking the confirmation, nothing happens.
    let unticked = elena.post(&path, &[("idem", &Uuid::new_v4().to_string()), ("n", "6")]).await;
    assert_eq!(unticked.status, StatusCode::BAD_REQUEST);
    assert_eq!(t.events(ana, "presented").await, 0);

    // A double tap (two requests at once, same key), a network retry, and a fresh tap.
    let key = Uuid::new_v4().to_string();
    let fields = [("idem", key.as_str()), ("n", "6"), ("confirm", "yes")];
    let (a, b) = tokio::join!(elena.post(&path, &fields), elena.post(&path, &fields));
    let retry = elena.post(&path, &fields).await;
    let other_key = Uuid::new_v4().to_string();
    let fresh = elena.post(&path, &[("idem", &other_key), ("n", "6"), ("confirm", "yes")]).await;
    let mut notices: Vec<_> = [&a, &b, &retry, &fresh].iter().map(|p| p.notice().unwrap_or_default()).collect();
    notices.sort();
    assert_eq!(notices, ["already_presented", "already_presented", "already_presented", "presented"]);

    assert_eq!(t.events(ana, "presented").await, 1);
    let (step, status) = t.state(ana).await;
    assert_eq!((step.as_str(), status.as_str()), ("Setting apart", "active"));
    assert_eq!(t.text("select r.name from business_items b join ward_roles r on r.id = b.responsible_role_id where b.id = $1", ana).await, "Second Counselor");
    let presented_on_program = t.count("select count(*) from program_items where business_item_id = $1 and presented_at is not null", ana).await;
    assert_eq!(presented_on_program, 1);

    // One next action, for the role responsible for setting apart.
    let tomas = t.login("counselor2@maple.example").await;
    let dash = tomas.get(&format!("/w/{m}")).await.text();
    assert_eq!(dash.matches("Ana Whitaker").count(), 1, "one next action for Ana");
    assert!(!elena.get(&format!("/w/{m}")).await.text().contains("Ready to present"));

    // The history names who confirmed, in which meeting.
    let item = elena.get(&format!("/w/{m}/business/{ana}")).await.text();
    assert!(item.contains("Presented in sacrament meeting on"));
    assert!(item.contains("Elena Marsh (First Counselor)"));
}

#[tokio::test]
async fn the_clerk_can_tell_awaiting_setting_apart_from_ready_to_record() {
    let t = app().await;
    let m = t.maple;
    let clerk = t.login("clerk@maple.example").await;
    let page = clerk.get(&format!("/w/{m}/records")).await;
    assert_eq!(page.status, StatusCode::OK);
    let text = page.text();
    let split = text.find("Presented, not ready to record yet").expect("waiting section");
    let (ready, waiting) = text.split_at(split);
    assert!(ready.contains("Ruth Calder") && !ready.contains("Leo Fairbanks"));
    assert!(waiting.contains("Leo Fairbanks") && waiting.contains("Awaiting setting apart"));
    assert!(text.contains("does not update official Church records"));

    // Recording Leo is refused while he awaits setting apart.
    let leo = t.item("Leo Fairbanks").await;
    let leo_step = t.text("select current_step_id::text from business_items where id = $1", leo).await;
    let refused = clerk.post(&format!("/w/{m}/business/{leo}/record"), &[("idem", &Uuid::new_v4().to_string()), ("expected_step", &leo_step)]).await;
    assert_eq!(refused.notice().as_deref(), Some("stale"));
    assert_eq!(t.state(leo).await.1, "active");

    // Recording Ruth twice leaves one acknowledgement.
    let ruth = t.item("Ruth Calder").await;
    let step = t.text("select current_step_id::text from business_items where id = $1", ruth).await;
    let first = clerk.post(&format!("/w/{m}/business/{ruth}/record"), &[("idem", &Uuid::new_v4().to_string()), ("expected_step", &step)]).await;
    assert_eq!(first.notice().as_deref(), Some("recorded"));
    let second = clerk.post(&format!("/w/{m}/business/{ruth}/record"), &[("idem", &Uuid::new_v4().to_string()), ("expected_step", &step)]).await;
    assert_eq!(second.notice().as_deref(), Some("already_recorded"));
    assert_eq!(t.events(ruth, "recorded").await, 1);
    assert_eq!(t.state(ruth).await.1, "completed");
}

async fn act(s: &crate::harness::Session, t: &crate::harness::TestApp, item: Uuid, action: &str) -> Option<String> {
    let step = t.text("select current_step_id::text from business_items where id = $1", item).await;
    let status = t.text("select status from business_items where id = $1", item).await;
    s.post(
        &format!("/w/{}/business/{item}/action", t.maple),
        &[("idem", &Uuid::new_v4().to_string()), ("action", action), ("expected_step", &step), ("expected_status", &status)],
    )
    .await
    .notice()
}

#[tokio::test]
async fn items_advance_defer_resume_and_cancel_and_keep_who_did_what() {
    let t = app().await;
    let hazel = t.item("Hazel Monroe").await;
    let priya = t.login("secretary@maple.example").await;
    let bishop = t.login("bishop@maple.example").await;

    assert_eq!(act(&priya, &t, hazel, "advance").await.as_deref(), Some("advanced"));
    assert_eq!(t.state(hazel).await.0, "Approval");
    let bishop_dash = bishop.get(&format!("/w/{}", t.maple)).await.text();
    assert!(bishop_dash.contains("Hazel Monroe"), "approval is the bishop's next action");

    assert_eq!(act(&bishop, &t, hazel, "defer").await.as_deref(), Some("deferred"));
    assert!(!bishop.get(&format!("/w/{}", t.maple)).await.text().contains("Hazel Monroe"));
    assert_eq!(act(&bishop, &t, hazel, "advance").await.as_deref(), Some("stale"), "deferred items do not advance");
    assert_eq!(act(&bishop, &t, hazel, "resume").await.as_deref(), Some("resumed"));
    assert_eq!(act(&bishop, &t, hazel, "cancel").await.as_deref(), Some("cancelled"));
    assert_eq!(t.state(hazel).await.1, "cancelled");
    assert_eq!(act(&bishop, &t, hazel, "resume").await.as_deref(), Some("stale"), "cancelled is final");

    let actors: Vec<(String, String)> = t
        .owner
        .query("select event_type, actor_name from business_events where item_id = $1 order by occurred_at, id", &[&hazel])
        .await
        .expect("history")
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    assert!(actors.contains(&("advanced".into(), "Priya Hale".into())));
    assert!(actors.contains(&("cancelled".into(), "Daniel Okafor".into())));
}

#[tokio::test]
async fn a_stale_page_cannot_apply_an_action_twice_or_skip_presentation() {
    let t = app().await;
    let hazel = t.item("Hazel Monroe").await;
    let ana = t.item("Ana Whitaker").await;
    let priya = t.login("secretary@maple.example").await;
    let old_step = t.text("select current_step_id::text from business_items where id = $1", hazel).await;
    assert_eq!(act(&priya, &t, hazel, "advance").await.as_deref(), Some("advanced"));
    let stale = priya
        .post(
            &format!("/w/{}/business/{hazel}/action", t.maple),
            &[("idem", &Uuid::new_v4().to_string()), ("action", "advance"), ("expected_step", &old_step), ("expected_status", "active")],
        )
        .await;
    assert_eq!(stale.notice().as_deref(), Some("stale"));
    assert_eq!(t.state(hazel).await.0, "Approval");
    // Presentation is confirmed only from the conducting view.
    assert_eq!(act(&priya, &t, ana, "advance").await.as_deref(), Some("stale"));
    assert_eq!(t.state(ana).await.0, "Presentation for sustaining");
}

#[tokio::test]
async fn a_step_the_ward_turns_off_is_skipped() {
    let t = app().await;
    let m = t.maple;
    let bishop = t.login("bishop@maple.example").await;
    let template =
        t.uuid("select id from workflow_templates where kind = 'calling' and ward_id = (select id from wards where name = $1)", "Maple Grove Ward").await;
    let page = bishop.get(&format!("/w/{m}/templates/{template}")).await;
    assert!(page.text().contains("Local planning aid"));
    let interview = t.uuid("select id from template_steps where label = 'Interview' and template_id = $1::text::uuid", &template.to_string()).await;
    // Resubmit the form with the interview step unticked.
    let mut fields: Vec<(String, String)> =
        crate::harness::input_values(&page.body).into_iter().filter(|(k, _)| k != "csrf" && *k != format!("enabled:{interview}")).collect();
    // Selects are not inputs: keep each step's current role.
    let roles = t.owner.query("select id, responsible_role_id from template_steps where template_id = $1", &[&template]).await.expect("roles");
    for r in &roles {
        fields.push((format!("role:{}", r.get::<_, Uuid>(0)), r.get::<_, Uuid>(1).to_string()));
    }
    let borrowed: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let saved = bishop.post(&format!("/w/{m}/templates/{template}"), &borrowed).await;
    assert_eq!(saved.notice().as_deref(), Some("template_saved"));

    let hazel = t.item("Hazel Monroe").await;
    let priya = t.login("secretary@maple.example").await;
    assert_eq!(act(&priya, &t, hazel, "advance").await.as_deref(), Some("advanced"));
    assert_eq!(act(&bishop, &t, hazel, "advance").await.as_deref(), Some("advanced"));
    assert_eq!(t.state(hazel).await.0, "Presentation for sustaining", "interview was skipped");
}

/// The template editor's fields as a browser would send them, with each step's current role and
/// no new step (callers add one).
async fn template_form(t: &crate::harness::TestApp, page: &crate::harness::Page, template: Uuid) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = crate::harness::input_values(&page.body).into_iter().filter(|(k, _)| k != "csrf" && k != "new_label").collect();
    let roles = t.owner.query("select id, responsible_role_id from template_steps where template_id = $1", &[&template]).await.expect("roles");
    for r in &roles {
        fields.push((format!("role:{}", r.get::<_, Uuid>(0)), r.get::<_, Uuid>(1).to_string()));
    }
    fields
}

#[tokio::test]
async fn a_workflow_form_opened_before_another_leaders_change_is_refused() {
    let t = app().await;
    let m = t.maple;
    let template =
        t.uuid("select id from workflow_templates where kind = 'calling' and ward_id = (select id from wards where name = $1)", "Maple Grove Ward").await;
    let path = format!("/w/{m}/templates/{template}");
    let bishop = t.login("bishop@maple.example").await;
    let elena = t.login("counselor1@maple.example").await;
    let old = bishop.get(&path).await;

    // Elena adds a step before Recording, the choice the form preselects.
    let mut added = template_form(&t, &elena.get(&path).await, template).await;
    let recording = t.uuid("select id from template_steps where step_type = 'recording' and template_id = $1::text::uuid", &template.to_string()).await;
    added.push(("new_before".into(), recording.to_string()));
    added.push(("new_label".into(), "Ward council review".into()));
    added.push(("new_role".into(), t.uuid("select id from ward_roles where name = 'Bishop' and ward_id = $1::text::uuid", &m.to_string()).await.to_string()));
    let borrowed: Vec<(&str, &str)> = added.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(elena.post(&path, &borrowed).await.notice().as_deref(), Some("template_saved"));

    // The bishop's older form never showed that step; saving it must not turn it off.
    let stale = template_form(&t, &old, template).await;
    let borrowed: Vec<(&str, &str)> = stale.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let refused = bishop.post(&path, &borrowed).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    let enabled = t.count("select count(*) from template_steps where template_id = $1 and label = 'Ward council review' and enabled", template).await;
    assert_eq!(enabled, 1);
}

#[tokio::test]
async fn a_step_cannot_be_placed_after_recording() {
    let t = app().await;
    let m = t.maple;
    let template =
        t.uuid("select id from workflow_templates where kind = 'calling' and ward_id = (select id from wards where name = $1)", "Maple Grove Ward").await;
    let path = format!("/w/{m}/templates/{template}");
    let bishop = t.login("bishop@maple.example").await;
    let mut fields = template_form(&t, &bishop.get(&path).await, template).await;
    fields.push(("new_label".into(), "After the end".into()));
    fields.push(("new_role".into(), t.uuid("select id from ward_roles where name = 'Bishop' and ward_id = $1::text::uuid", &m.to_string()).await.to_string()));
    fields.push(("new_before".into(), "end".into()));
    let borrowed: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let refused = bishop.post(&path, &borrowed).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(t.count("select count(*) from template_steps where template_id = $1 and label = 'After the end'", template).await, 0);
}
