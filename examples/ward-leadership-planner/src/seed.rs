//! Demo data: two fictional wards, to show the workflow and that wards are kept apart.
//!
//! Every person, ward and hymn title here is invented. Runs as the schema owner.

use chrono::{Days, NaiveDate};
use tokio_postgres::{Client, Transaction};
use uuid::Uuid;

use crate::auth;
use crate::domain::program::sunday_on_or_after;

/// Password for every demo account. Development data only.
pub const DEMO_PASSWORD: &str = "sunday-demo-2026";

pub struct DemoUser {
    pub email: &'static str,
    pub name: &'static str,
    pub ward: &'static str,
    pub roles: &'static [&'static str],
}

pub const MAPLE: &str = "Maple Grove Ward";
pub const RIVERBEND: &str = "Riverbend Ward";

pub const USERS: &[DemoUser] = &[
    DemoUser { email: "bishop@maple.example", name: "Daniel Okafor", ward: MAPLE, roles: &["Bishop"] },
    DemoUser { email: "counselor1@maple.example", name: "Elena Marsh", ward: MAPLE, roles: &["First Counselor"] },
    DemoUser { email: "counselor2@maple.example", name: "Tomás Reyes", ward: MAPLE, roles: &["Second Counselor"] },
    DemoUser { email: "secretary@maple.example", name: "Priya Hale", ward: MAPLE, roles: &["Executive Secretary"] },
    DemoUser { email: "clerk@maple.example", name: "Jonah Whitfield", ward: MAPLE, roles: &["Ward Clerk"] },
    DemoUser { email: "admin@maple.example", name: "Grace Lindqvist", ward: MAPLE, roles: &["Ward Access Administrator"] },
    DemoUser { email: "rspresident@maple.example", name: "Hannah Cole", ward: MAPLE, roles: &["Relief Society President"] },
    // Has an account but no role yet: use to show a role changing hands.
    DemoUser { email: "newcounselor@maple.example", name: "Marcus Bell", ward: MAPLE, roles: &[] },
    DemoUser { email: "bishop@riverbend.example", name: "Samuel Ito", ward: RIVERBEND, roles: &["Bishop", "Ward Access Administrator"] },
    DemoUser { email: "counselor1@riverbend.example", name: "Naomi Clarke", ward: RIVERBEND, roles: &["First Counselor"] },
];

pub struct Summary {
    pub maple: Uuid,
    pub riverbend: Uuid,
    pub next_sunday: NaiveDate,
    pub last_sunday: NaiveDate,
}

fn err(e: tokio_postgres::Error) -> String {
    e.to_string()
}

pub async fn seed(owner: &mut Client) -> Result<Summary, String> {
    let has_users: i64 = owner.query_one("select count(*) from users", &[]).await.map_err(err)?.get(0);
    if has_users > 0 {
        return Err("The database already has accounts. Use `ward-planner reset --yes` to start over.".into());
    }
    let tx = owner.transaction().await.map_err(err)?;
    let hash = auth::hash_password(DEMO_PASSWORD).map_err(|e| e.to_string())?;

    let mut users = Vec::new();
    for u in USERS {
        let id: Uuid = tx
            .query_one("insert into users (email, display_name, password_hash) values ($1, $2, $3) returning id", &[&u.email, &u.name, &hash])
            .await
            .map_err(err)?
            .get(0);
        users.push((u, id));
    }
    let user = |email: &str| users.iter().find(|(u, _)| u.email == email).map(|(_, id)| *id).unwrap_or_default();

    let mut wards = Vec::new();
    for name in [MAPLE, RIVERBEND] {
        let id: Uuid = tx
            .query_one(
                "insert into wards (name, timezone, created_by) values ($1, 'America/Denver', $2) returning id",
                &[&name, &user(if name == MAPLE { "admin@maple.example" } else { "bishop@riverbend.example" })],
            )
            .await
            .map_err(err)?
            .get(0);
        tx.execute("select app.init_ward($1)", &[&id]).await.map_err(err)?;
        wards.push(id);
    }
    let (maple, riverbend) = (wards[0], wards[1]);
    for (u, id) in &users {
        let ward = if u.ward == MAPLE { maple } else { riverbend };
        for role in u.roles {
            tx.execute(
                "insert into role_holders (ward_id, ward_role_id, user_id, started_at)
                 select $1, id, $2, now() - interval '200 days' from ward_roles where ward_id = $1 and name = $3",
                &[&ward, id, role],
            )
            .await
            .map_err(err)?;
        }
    }

    let today: NaiveDate = tx.query_one("select (now() at time zone 'America/Denver')::date", &[]).await.map_err(err)?.get(0);
    let next_sunday = sunday_on_or_after(today);
    let last_sunday = next_sunday.checked_sub_days(Days::new(7)).unwrap_or(next_sunday);

    let mut s = Seeder { tx: &tx, ward: maple };
    let bishop = user("bishop@maple.example");
    let elena = user("counselor1@maple.example");
    let tomas = user("counselor2@maple.example");
    let priya = user("secretary@maple.example");
    let jonah = user("clerk@maple.example");

    // Last Sunday's program, fully planned; Leo Fairbanks was sustained in it.
    let last = s.meeting(last_sunday, elena).await?;
    let leo = s
        .item(
            "calling",
            "Leo Fairbanks",
            "elders quorum secretary",
            "Setting apart",
            None,
            &[
                ("created", None, Some("Proposal"), priya, 20),
                ("advanced", Some("Proposal"), Some("Approval"), priya, 19),
                ("advanced", Some("Approval"), Some("Interview"), bishop, 17),
                ("advanced", Some("Interview"), Some("Presentation for sustaining"), elena, 12),
            ],
        )
        .await?;
    s.event(
        leo,
        Ev {
            kind: "presented",
            from: Some("Presentation for sustaining"),
            to: Some("Setting apart"),
            actor: elena,
            days_ago: 0,
            meeting: Some((last, last_sunday)),
        },
    )
    .await?;
    s.program(
        last,
        &[
            ("presiding", "Presiding", "Bishop Daniel Okafor", true, None, ""),
            ("conducting", "Conducting", "Elena Marsh", true, None, ""),
            ("announcements", "Announcements", "", false, None, ""),
            ("hymn", "Opening hymn", "", false, Some((14, "Morning Comes Over the Valley")), ""),
            ("prayer", "Invocation", "Sister Mae Thornton", false, None, ""),
            ("ward_business", "Ward business", "", false, None, ""),
            ("hymn", "Sacrament hymn", "", false, Some((203, "Bread of the Quiet Table")), ""),
            ("sacrament", "Administration of the sacrament", "", false, None, ""),
            ("speaker", "Youth speaker", "Owen Lister", false, None, "Topic: gratitude"),
            ("musical_number", "Musical number", "Primary children", false, None, ""),
            ("speaker", "Speaker", "Brother Isaac Lowell", false, None, "Topic: serving neighbors"),
            ("hymn", "Closing hymn", "", false, Some((88, "Lanterns Along the Path")), ""),
            ("prayer", "Benediction", "Brother Ken Abara", false, None, ""),
        ],
        Some((leo, elena)),
    )
    .await?;

    // Ready for presentation next Sunday.
    let ana = s
        .item(
            "calling",
            "Ana Whitaker",
            "Primary teacher (CTR 7 class)",
            "Presentation for sustaining",
            None,
            &[
                ("created", None, Some("Proposal"), priya, 12),
                ("advanced", Some("Proposal"), Some("Approval"), priya, 11),
                ("advanced", Some("Approval"), Some("Interview"), bishop, 9),
                ("advanced", Some("Interview"), Some("Presentation for sustaining"), elena, 4),
            ],
        )
        .await?;
    // Presented and set apart: ready for the clerk.
    let ruth = s
        .item(
            "calling",
            "Ruth Calder",
            "ward choir director",
            "Recording",
            None,
            &[
                ("created", None, Some("Proposal"), priya, 30),
                ("advanced", Some("Proposal"), Some("Approval"), priya, 29),
                ("advanced", Some("Approval"), Some("Interview"), bishop, 27),
                ("advanced", Some("Interview"), Some("Presentation for sustaining"), elena, 22),
            ],
        )
        .await?;
    s.event(ruth, Ev { kind: "presented", from: Some("Presentation for sustaining"), to: Some("Setting apart"), actor: tomas, days_ago: 14, meeting: None })
        .await?;
    s.event(ruth, Ev { kind: "advanced", from: Some("Setting apart"), to: Some("Recording"), actor: tomas, days_ago: 13, meeting: None }).await?;
    s.item(
        "release",
        "Owen Pratt",
        "youth Sunday School teacher",
        "Approval",
        None,
        &[("created", None, Some("Proposal"), priya, 3), ("advanced", Some("Proposal"), Some("Approval"), priya, 2)],
    )
    .await?;
    s.item(
        "ordination",
        "Caleb Nunes",
        "to the office of teacher",
        "Interview",
        next_sunday.checked_sub_days(Days::new(3)),
        &[("created", None, Some("Proposal"), priya, 6), ("advanced", Some("Proposal"), Some("Interview"), priya, 5)],
    )
    .await?;
    s.item("calling", "Hazel Monroe", "activities committee member", "Proposal", None, &[("created", None, Some("Proposal"), priya, 1)]).await?;

    // Next Sunday, partly planned.
    let next = s.meeting(next_sunday, elena).await?;
    s.program(
        next,
        &[
            ("presiding", "Presiding", "Bishop Daniel Okafor", true, None, ""),
            ("conducting", "Conducting", "Elena Marsh", true, None, ""),
            ("announcements", "Announcements", "", false, None, ""),
            ("hymn", "Opening hymn", "", false, Some((52, "Gather In, Gather Near")), ""),
            ("prayer", "Invocation", "Sister June Albright", false, None, ""),
            ("ward_business", "Ward business", "", false, None, ""),
            ("hymn", "Sacrament hymn", "", false, None, ""),
            ("sacrament", "Administration of the sacrament", "", false, None, ""),
            ("speaker", "Speaker", "Brother Felix Grant", false, None, "Topic: keeping the Sabbath"),
            ("speaker", "Speaker", "", false, None, ""),
            ("hymn", "Closing hymn", "", false, None, ""),
            ("prayer", "Benediction", "", false, None, ""),
        ],
        Some((ana, elena)),
    )
    .await?;

    let day = |d: NaiveDate, n: i64| {
        if n >= 0 { d.checked_add_days(Days::new(n.unsigned_abs())).unwrap_or(d) } else { d.checked_sub_days(Days::new(n.unsigned_abs())).unwrap_or(d) }
    };
    for (title, body, start, end) in [
        ("Ward temple night", "Meet at the temple parking lot at 6:30 PM on the second Thursday.", day(last_sunday, 0), day(next_sunday, 14)),
        ("Youth conference sign-ups", "Forms are due to the Young Women and elders quorum presidencies.", day(last_sunday, -7), day(next_sunday, 0)),
        ("Food drive drop-off", "Bring canned goods to the foyer.", day(last_sunday, -21), day(last_sunday, 0)),
        ("Christmas program rehearsal", "Choir and Primary children rehearse in the chapel.", day(next_sunday, 28), day(next_sunday, 35)),
    ] {
        tx.execute(
            "insert into announcements (ward_id, title, body, starts_on, ends_on, created_by) values ($1, $2, $3, $4, $5, $6)",
            &[&maple, &title, &body, &start, &end, &jonah],
        )
        .await
        .map_err(err)?;
    }

    // Riverbend: its own business and program, invisible to Maple Grove's leaders.
    let mut r = Seeder { tx: &tx, ward: riverbend };
    let sam = user("bishop@riverbend.example");
    let mira = r
        .item(
            "calling",
            "Mira Santos",
            "ward organist",
            "Presentation for sustaining",
            None,
            &[("created", None, Some("Proposal"), sam, 8), ("advanced", Some("Proposal"), Some("Presentation for sustaining"), sam, 3)],
        )
        .await?;
    let rnext = r.meeting(next_sunday, sam).await?;
    r.program(
        rnext,
        &[
            ("presiding", "Presiding", "Bishop Samuel Ito", true, None, ""),
            ("conducting", "Conducting", "Naomi Clarke", true, None, ""),
            ("ward_business", "Ward business", "", false, None, ""),
            ("speaker", "Speaker", "Sister Lena Ortiz", false, None, ""),
        ],
        Some((mira, sam)),
    )
    .await?;
    tx.execute(
        "insert into announcements (ward_id, title, starts_on, ends_on) values ($1, 'Riverbend service project', $2, $3)",
        &[&riverbend, &last_sunday, &day(next_sunday, 7)],
    )
    .await
    .map_err(err)?;

    tx.commit().await.map_err(err)?;
    Ok(Summary { maple, riverbend, next_sunday, last_sunday })
}

struct Seeder<'a, 'b> {
    tx: &'a Transaction<'b>,
    ward: Uuid,
}

/// One history entry for the demo data. `days_ago` is ignored when `meeting` gives the time.
struct Ev<'a> {
    kind: &'a str,
    from: Option<&'a str>,
    to: Option<&'a str>,
    actor: Uuid,
    days_ago: i32,
    meeting: Option<(Uuid, NaiveDate)>,
}

type EventSpec<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Uuid, i32);
type ProgramSpec<'a> = (&'a str, &'a str, &'a str, bool, Option<(i32, &'a str)>, &'a str);

impl Seeder<'_, '_> {
    async fn step(&self, kind: &str, label: &str) -> Result<(Uuid, Uuid, Uuid), String> {
        let r = self
            .tx
            .query_one(
                "select s.id, s.template_id, s.responsible_role_id from template_steps s
                 join workflow_templates t on t.id = s.template_id
                 where t.ward_id = $1 and t.kind = $2 and s.label = $3",
                &[&self.ward, &kind, &label],
            )
            .await
            .map_err(|e| format!("step {kind}/{label}: {e}"))?;
        Ok((r.get(0), r.get(1), r.get(2)))
    }

    async fn item(&mut self, kind: &str, person: &str, action: &str, at_step: &str, due: Option<NaiveDate>, events: &[EventSpec<'_>]) -> Result<Uuid, String> {
        let (step, template, role) = self.step(kind, at_step).await?;
        let created_by = events.first().map(|e| e.3);
        let id: Uuid = self
            .tx
            .query_one(
                "insert into business_items (ward_id, template_id, kind, person_name, proposed_action,
                     responsible_role_id, current_step_id, due_on, created_by, created_at)
                 values ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() - make_interval(days => $10))
                 returning id",
                &[&self.ward, &template, &kind, &person, &action, &role, &step, &due, &created_by, &events.first().map_or(0, |e| e.4)],
            )
            .await
            .map_err(err)?
            .get(0);
        for (event_type, from, to, actor, days_ago) in events {
            let ev = Ev { kind: event_type, from: *from, to: *to, actor: *actor, days_ago: *days_ago, meeting: None };
            self.record(id, kind, &ev).await?;
        }
        Ok(id)
    }

    async fn event(&mut self, item: Uuid, ev: Ev<'_>) -> Result<(), String> {
        let kind: String = self.tx.query_one("select kind from business_items where id = $1", &[&item]).await.map_err(err)?.get(0);
        self.record(item, &kind, &ev).await?;
        if let Some(to) = ev.to {
            let (step, _, role) = self.step(&kind, to).await?;
            self.tx
                .execute("update business_items set current_step_id = $1, responsible_role_id = $2 where id = $3", &[&step, &role, &item])
                .await
                .map_err(err)?;
        }
        Ok(())
    }

    async fn record(&mut self, item: Uuid, kind: &str, ev: &Ev<'_>) -> Result<(), String> {
        let from = match ev.from {
            Some(l) => Some(self.step(kind, l).await?.0),
            None => None,
        };
        let to = match ev.to {
            Some(l) => Some(self.step(kind, l).await?.0),
            None => None,
        };
        let (meeting_id, at) = match ev.meeting {
            // Presented during that Sunday's meeting, mid-morning.
            Some((m, d)) => (Some(m), d.and_hms_opt(10, 25, 0)),
            None => (None, None),
        };
        self.tx
            .execute(
                "insert into business_events (ward_id, item_id, event_type, from_step_id, to_step_id,
                     actor_user_id, actor_name, actor_role_name, meeting_id, occurred_at)
                 select $1, $2, $3, $4, $5, u.id, u.display_name,
                        coalesce((select r.name from role_holders h join ward_roles r on r.id = h.ward_role_id
                                  where h.user_id = u.id and h.ward_id = $1 order by r.sort limit 1), ''),
                        $6,
                        coalesce($7::timestamp at time zone 'America/Denver', now() - make_interval(days => $8))
                 from users u where u.id = $9",
                &[&self.ward, &item, &ev.kind, &from, &to, &meeting_id, &at, &ev.days_ago, &ev.actor],
            )
            .await
            .map_err(err)?;
        Ok(())
    }

    async fn meeting(&mut self, date: NaiveDate, by: Uuid) -> Result<Uuid, String> {
        Ok(self
            .tx
            .query_one("insert into meetings (ward_id, meeting_date, created_by, updated_by) values ($1, $2, $3, $3) returning id", &[&self.ward, &date, &by])
            .await
            .map_err(err)?
            .get(0))
    }

    /// `business` links the program's ward business slot to an item; a slot linked to an item
    /// already presented is marked presented by that leader.
    async fn program(&mut self, meeting: Uuid, items: &[ProgramSpec<'_>], business: Option<(Uuid, Uuid)>) -> Result<(), String> {
        for (i, (kind, label, person, recurring, hymn, details)) in items.iter().enumerate() {
            let pos = 10 * i32::try_from(i + 1).unwrap_or(0);
            let linked = if *kind == "ward_business" { business.map(|b| b.0) } else { None };
            self.tx
                .execute(
                    "insert into program_items (ward_id, meeting_id, position, kind, label, person_name,
                         hymn_number, hymn_title, details, recurring, business_item_id, presented_at, presented_by)
                     select $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
                            e.occurred_at, e.actor_user_id
                     from (select 1) one
                     left join business_events e on e.item_id = $11 and e.meeting_id = $2 and e.event_type = 'presented'",
                    &[&self.ward, &meeting, &pos, kind, label, person, &hymn.map(|h| h.0), &hymn.map(|h| h.1).unwrap_or(""), &details, recurring, &linked],
                )
                .await
                .map_err(err)?;
        }
        Ok(())
    }
}
