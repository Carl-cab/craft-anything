//! Test harness: each test gets its own database copied from a migrated, seeded template, and
//! talks to the app through its HTTP router as a signed-in leader would.

use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Days, NaiveDate};
use http_body_util::BodyExt;
use tokio_postgres::{Client, NoTls};
use tower::ServiceExt;
use uuid::Uuid;
use ward_leadership_planner::config::Settings;
use ward_leadership_planner::{AppState, Config, db, router, seed};

const TEMPLATE_DB: &str = "wlp_it_template";

static PREPARED: tokio::sync::Mutex<bool> = tokio::sync::Mutex::const_new(false);

fn settings() -> (String, String) {
    let s = Settings::load(Path::new(".env"));
    let owner = s
        .get("WLP_TEST_OWNER_URL")
        .expect("WLP_TEST_OWNER_URL is not set. Start the local database (scripts/dev-db.sh start) and copy dev.env.example to .env.");
    let app = s.get("WLP_TEST_APP_URL").expect("WLP_TEST_APP_URL is not set; see dev.env.example.");
    (owner, app)
}

fn with_db(url: &str, db: &str) -> String {
    // URLs here have no query string: replace or add the path.
    let base = match url.find("://").and_then(|i| url[i + 3..].find('/').map(|j| i + 3 + j)) {
        Some(slash) => &url[..slash],
        None => url,
    };
    format!("{base}/{db}")
}

/// Connects and returns the client plus the task driving it, so callers can wait for the
/// connection to close (CREATE DATABASE ... TEMPLATE needs the template to have no sessions).
async fn connect(url: &str) -> (Client, tokio::task::JoinHandle<()>) {
    let (client, conn) = tokio_postgres::connect(url, NoTls).await.expect("connect to test database");
    let handle = tokio::spawn(async move {
        let _ = conn.await;
    });
    (client, handle)
}

async fn close(client: Client, handle: tokio::task::JoinHandle<()>) {
    drop(client);
    let _ = handle.await;
}

pub struct TestApp {
    pub router: Router,
    pub owner: Client,
    pub owner_url: String,
    pub app_url: String,
    pub maple: Uuid,
    pub riverbend: Uuid,
    pub next_sunday: NaiveDate,
    pub last_sunday: NaiveDate,
    _owner_conn: tokio::task::JoinHandle<()>,
}

pub async fn app() -> TestApp {
    app_with(|_| {}).await
}

/// A test app whose configuration `change` adjusts first.
pub async fn app_with(change: impl FnOnce(&mut Config)) -> TestApp {
    let (owner_url, app_url) = settings();
    let name = format!("wlp_it_t_{}", Uuid::new_v4().simple());
    {
        let mut prepared = PREPARED.lock().await;
        let (admin, h) = connect(&owner_url).await;
        if !*prepared {
            // Leftovers from earlier runs, then a fresh template.
            let old = admin.query("select datname from pg_database where datname like 'wlp_it_%'", &[]).await.expect("list old test databases");
            for r in old {
                let n: String = r.get(0);
                admin.batch_execute(&format!("drop database if exists \"{n}\" with (force)")).await.expect("drop old");
            }
            admin.batch_execute(&format!("create database {TEMPLATE_DB}")).await.expect("create template");
            let (mut t, th) = connect(&with_db(&owner_url, TEMPLATE_DB)).await;
            db::migrate(&mut t).await.expect("migrate template");
            seed::seed(&mut t).await.expect("seed template");
            close(t, th).await;
            *prepared = true;
        }
        admin.batch_execute(&format!("create database {name} template {TEMPLATE_DB}")).await.expect("copy template");
        close(admin, h).await;
    }
    let (owner, owner_conn) = connect(&with_db(&owner_url, &name)).await;
    let app_db_url = with_db(&app_url, &name);
    let pool = db::pool(&app_db_url, 8).expect("pool");
    let mut config = Config {
        database_url: app_db_url.clone(),
        owner_database_url: None,
        bind_addr: "127.0.0.1:0".into(),
        public_base_url: "http://planner.test".into(),
        cookie_secure: false,
        app_password: None,
        demo_mode: false,
        login_budget_per_minute: 1_000,
    };
    change(&mut config);
    let maple = owner_ref_query_uuid(&owner, "select id from wards where name = $1", seed::MAPLE).await;
    let riverbend = owner_ref_query_uuid(&owner, "select id from wards where name = $1", seed::RIVERBEND).await;
    let today: NaiveDate = owner.query_one("select (now() at time zone 'America/Denver')::date", &[]).await.expect("today").get(0);
    let next_sunday = ward_leadership_planner::domain::program::sunday_on_or_after(today);
    let last_sunday = next_sunday.checked_sub_days(Days::new(7)).expect("date");
    TestApp {
        router: router(AppState::new(pool, config)),
        owner,
        owner_url: with_db(&owner_url, &name),
        app_url: app_db_url,
        maple,
        riverbend,
        next_sunday,
        last_sunday,
        _owner_conn: owner_conn,
    }
}

async fn owner_ref_query_uuid(owner: &Client, sql: &str, arg: &str) -> Uuid {
    owner.query_one(sql, &[&arg]).await.unwrap_or_else(|e| panic!("{sql}: {e}")).get(0)
}

impl TestApp {
    pub async fn uuid(&self, sql: &str, arg: &str) -> Uuid {
        owner_ref_query_uuid(&self.owner, sql, arg).await
    }

    pub async fn item(&self, person: &str) -> Uuid {
        self.uuid("select id from business_items where person_name = $1", person).await
    }

    pub async fn user(&self, email: &str) -> Uuid {
        self.uuid("select id from users where email = $1", email).await
    }

    pub async fn meeting(&self, ward: Uuid, date: NaiveDate) -> Uuid {
        self.owner.query_one("select id from meetings where ward_id = $1 and meeting_date = $2", &[&ward, &date]).await.expect("meeting").get(0)
    }

    pub async fn count(&self, sql: &str, id: Uuid) -> i64 {
        self.owner.query_one(sql, &[&id]).await.unwrap_or_else(|e| panic!("{sql}: {e}")).get(0)
    }

    pub async fn text(&self, sql: &str, id: Uuid) -> String {
        self.owner.query_one(sql, &[&id]).await.unwrap_or_else(|e| panic!("{sql}: {e}")).get(0)
    }

    /// The item's current step label and status.
    pub async fn state(&self, item: Uuid) -> (String, String) {
        let r = self
            .owner
            .query_one(
                "select s.label, b.status from business_items b join template_steps s on s.id = b.current_step_id
                 where b.id = $1",
                &[&item],
            )
            .await
            .expect("state");
        (r.get(0), r.get(1))
    }

    pub async fn events(&self, item: Uuid, kind: &str) -> i64 {
        self.owner.query_one("select count(*) from business_events where item_id = $1 and event_type = $2", &[&item, &kind]).await.expect("events").get(0)
    }

    /// A direct database session as the app role, acting as `user`.
    pub async fn as_app_user(&self, user: Uuid) -> (Client, tokio::task::JoinHandle<()>) {
        let (c, h) = connect(&self.app_url).await;
        c.execute("select set_config('app.user_id', $1, false)", &[&user.to_string()]).await.expect("set user");
        (c, h)
    }

    pub async fn login(&self, email: &str) -> Session {
        let res = self
            .router
            .clone()
            .oneshot(
                Request::post("/login")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(form(&[("email", email), ("password", seed::DEMO_PASSWORD), ("next", "/")])))
                    .expect("request"),
            )
            .await
            .expect("login");
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "sign in as {email}");
        let cookie = res.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()).and_then(|v| v.split(';').next()).expect("session cookie").to_string();
        let mut s = Session { router: self.router.clone(), cookie, csrf: String::new() };
        let home = s.get("/").await;
        s.csrf = home.field("csrf").expect("csrf token on home page");
        s
    }

    /// One sign-in attempt; returns the response status.
    pub async fn try_login(&self, email: &str, password: &str) -> StatusCode {
        self.try_login_response(email, password).await.status()
    }

    pub async fn try_login_response(&self, email: &str, password: &str) -> axum::response::Response {
        self.router
            .clone()
            .oneshot(
                Request::post("/login")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(form(&[("email", email), ("password", password), ("next", "/")])))
                    .expect("request"),
            )
            .await
            .expect("login")
    }

    pub async fn signup(&self, email: &str, name: &str) -> Session {
        let res = self
            .router
            .clone()
            .oneshot(
                Request::post("/signup")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(form(&[("email", email), ("name", name), ("password", seed::DEMO_PASSWORD), ("next", "/")])))
                    .expect("request"),
            )
            .await
            .expect("signup");
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "sign up as {email}");
        drop(res);
        self.login(email).await
    }
}

pub fn form(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", ward_leadership_planner::web::urlencode(k), ward_leadership_planner::web::urlencode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub struct Page {
    pub status: StatusCode,
    pub body: String,
    pub location: Option<String>,
}

impl Page {
    /// The value of the first input with this name.
    pub fn field(&self, name: &str) -> Option<String> {
        let marker = format!("name=\"{name}\" value=\"");
        let start = self.body.find(&marker)? + marker.len();
        let end = self.body[start..].find('"')? + start;
        Some(self.body[start..end].to_string())
    }

    /// Text with tags removed and entities for quotes decoded, for "contains" checks.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let mut in_tag = false;
        for ch in self.body.chars() {
            match ch {
                '<' => in_tag = true,
                '>' => {
                    in_tag = false;
                    out.push(' ');
                }
                c if !in_tag => out.push(c),
                _ => {}
            }
        }
        out.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'")
    }

    pub fn notice(&self) -> Option<String> {
        let loc = self.location.as_deref()?;
        let i = loc.find("notice=")? + "notice=".len();
        Some(loc[i..].split(['&', '#']).next().unwrap_or("").to_string())
    }
}

pub struct Session {
    router: Router,
    cookie: String,
    pub csrf: String,
}

impl Session {
    async fn send(&self, req: Request<Body>) -> Page {
        let res = self.router.clone().oneshot(req).await.expect("request");
        let status = res.status();
        let location = res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string);
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        Page { status, body: String::from_utf8_lossy(&bytes).into_owned(), location }
    }

    pub async fn get(&self, path: &str) -> Page {
        self.send(Request::get(path).header(header::COOKIE, &self.cookie).body(Body::empty()).expect("request")).await
    }

    /// Posts a form, adding this session's CSRF token.
    pub async fn post(&self, path: &str, fields: &[(&str, &str)]) -> Page {
        let mut all = vec![("csrf", self.csrf.as_str())];
        all.extend_from_slice(fields);
        self.send(
            Request::post(path)
                .header(header::COOKIE, &self.cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form(&all)))
                .expect("request"),
        )
        .await
    }

    /// Posts the editor form exactly as a browser would from `page`, with `changes` applied.
    pub async fn post_program(&self, path: &str, page: &Page, changes: &[(&str, &str)], action: &str) -> Page {
        let mut fields: Vec<(String, String)> = input_values(&page.body).into_iter().filter(|(k, _)| k != "csrf" && k != "action").collect();
        for (k, v) in changes {
            match fields.iter_mut().find(|(fk, _)| fk == k) {
                Some(f) => f.1 = (*v).to_string(),
                None => fields.push(((*k).to_string(), (*v).to_string())),
            }
        }
        fields.push(("action".into(), action.into()));
        let borrowed: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        self.post(path, &borrowed).await
    }
}

/// Named text inputs, hidden inputs, checked checkboxes and textareas in an HTML page: enough
/// to resubmit the program editor the way a browser would.
pub fn input_values(html: &str) -> Vec<(String, String)> {
    let attr = |tag: &str, name: &str| -> Option<String> {
        let m = format!(" {name}=\"");
        let s = tag.find(&m)? + m.len();
        let e = tag[s..].find('"')? + s;
        Some(tag[s..e].replace("&quot;", "\"").replace("&amp;", "&"))
    };
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        rest = &rest[i..];
        let end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..end];
        if tag.starts_with("<input") {
            if let Some(name) = attr(tag, "name") {
                let ty = attr(tag, "type").unwrap_or_default();
                if ty == "checkbox" {
                    if tag.contains(" checked") {
                        out.push((name, attr(tag, "value").unwrap_or_else(|| "on".into())));
                    }
                } else {
                    out.push((name, attr(tag, "value").unwrap_or_default()));
                }
            }
        } else if tag.starts_with("<textarea")
            && let Some(name) = attr(tag, "name")
        {
            let body_start = end + 1;
            let close = rest[body_start..].find("</textarea>").map_or(body_start, |c| body_start + c);
            out.push((name, rest[body_start..close].replace("&amp;", "&")));
        }
        rest = &rest[end.min(rest.len())..];
        if rest.len() <= 1 {
            break;
        }
        rest = &rest[1..];
    }
    out
}
