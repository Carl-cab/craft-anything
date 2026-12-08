//! The page frame and shared pieces of markup.

use chrono::NaiveDate;
use maud::{DOCTYPE, Markup, html};
use uuid::Uuid;

use super::{NoticeKind, WardCtx, notice};
use crate::auth::CurrentUser;
use crate::perms::Perm;

pub const APP_NAME: &str = "Ward Leadership Planner";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    None,
    Dashboard,
    Programs,
    Business,
    Records,
    Announcements,
    Templates,
    Access,
}

pub struct Chrome<'a> {
    pub user: Option<&'a CurrentUser>,
    pub ward: Option<&'a WardCtx>,
    pub section: Section,
    pub notice: Option<&'a str>,
}

impl<'a> Chrome<'a> {
    pub fn bare() -> Self {
        Self { user: None, ward: None, section: Section::None, notice: None }
    }

    pub fn user(user: &'a CurrentUser) -> Self {
        Self { user: Some(user), ..Self::bare() }
    }

    pub fn ward(user: &'a CurrentUser, ward: &'a WardCtx, section: Section) -> Self {
        Self { user: Some(user), ward: Some(ward), section, notice: None }
    }

    pub fn notice(mut self, code: Option<&'a str>) -> Self {
        self.notice = code;
        self
    }
}

/// The app's mark: a page with three lines and a check. Original artwork.
pub fn mark() -> Markup {
    html! {
        svg class="mark" viewBox="0 0 32 32" width="28" height="28" aria-hidden="true" focusable="false" {
            rect x="3" y="3" width="26" height="26" rx="7" fill="currentColor" {}
            path d="M10 11h12M10 16h8M10 21h5" stroke="#fff" stroke-width="2.4" stroke-linecap="round" fill="none" {}
            path d="M18.5 21.5l2.5 2.5 4.5-5" stroke="#ffd166" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" fill="none" {}
        }
    }
}

fn head(title: &str) -> Markup {
    html! {
        head {
            meta charset="utf-8";
            meta name="viewport" content="width=device-width, initial-scale=1";
            meta name="color-scheme" content="light";
            title { (title) " · " (APP_NAME) }
            link rel="stylesheet" href="/static/app.css";
            script src="/static/app.js" defer {}
        }
    }
}

fn nav_link(ward: &WardCtx, current: Section, section: Section, path: &str, label: &str) -> Markup {
    let href = ward.path(path);
    html! {
        li {
            @if current == section {
                a href=(href) aria-current="page" { (label) }
            } @else {
                a href=(href) { (label) }
            }
        }
    }
}

fn ward_nav(ward: &WardCtx, current: Section) -> Markup {
    html! {
        nav class="ward-nav" aria-label=(format!("{} sections", ward.name)) {
            ul {
                (nav_link(ward, current, Section::Dashboard, "", "Dashboard"))
                @if ward.can(Perm::ViewPrograms) {
                    (nav_link(ward, current, Section::Programs, "/programs", "Programs"))
                }
                @if ward.can(Perm::ViewCallings) {
                    (nav_link(ward, current, Section::Business, "/business", "Callings & releases"))
                    (nav_link(ward, current, Section::Records, "/records", "Clerk queue"))
                }
                @if ward.can(Perm::ViewPrograms) {
                    (nav_link(ward, current, Section::Announcements, "/announcements", "Announcements"))
                }
                @if ward.can(Perm::ViewCallings) {
                    (nav_link(ward, current, Section::Templates, "/templates", "Workflows"))
                }
                @if ward.can(Perm::ManageAccess) {
                    (nav_link(ward, current, Section::Access, "/access", "Access"))
                }
            }
        }
    }
}

pub fn notice_banner(code: Option<&str>) -> Markup {
    html! {
        @if let Some((kind, text)) = notice(code) {
            @match kind {
                NoticeKind::Success => div class="notice success" role="status" { (text) },
                NoticeKind::Warning => div class="notice warning" role="alert" { (text) },
            }
        }
    }
}

pub fn footer() -> Markup {
    html! {
        footer class="site-footer" {
            p {
                strong { (APP_NAME) }
                " is an independent planning tool. It is not made, endorsed or supported by any church, and nothing you do here changes official Church records. "
                a href="/about" { "About this tool" }
            }
        }
    }
}

pub fn page(chrome: &Chrome<'_>, title: &str, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            (head(title))
            body {
                a class="skip" href="#main" { "Skip to content" }
                header class="top" {
                    div class="top-row" {
                        a class="brand" href="/" { (mark()) span { (APP_NAME) } }
                        @if let Some(user) = chrome.user {
                            form class="signout" method="post" action="/logout" {
                                (csrf(user))
                                span class="who" { (user.display_name) }
                                button class="link" type="submit" { "Sign out" }
                            }
                        }
                    }
                    @if let Some(ward) = chrome.ward {
                        p class="ward-name" {
                            a href=(ward.path("")) { (ward.name) }
                            span class="roles" {
                                " · " (ward.roles.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", "))
                            }
                        }
                        (ward_nav(ward, chrome.section))
                    }
                }
                main id="main" tabindex="-1" {
                    div id="live" class="visually-hidden" role="status" aria-live="polite" {}
                    (notice_banner(chrome.notice))
                    (body)
                }
                (footer())
            }
        }
    }
}

/// A frame with no navigation, for the conducting view held at the pulpit.
pub fn pulpit_page(title: &str, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            (head(title))
            body class="pulpit" {
                a class="skip" href="#current" { "Skip to current item" }
                (body)
            }
        }
    }
}

pub fn error_page(title: &str, message: &str) -> Markup {
    page(
        &Chrome::bare(),
        title,
        html! {
            section class="card" {
                h1 { (title) }
                p { (message) }
                p { a href="/" { "Go to your wards" } }
            }
        },
    )
}

pub fn csrf(user: &CurrentUser) -> Markup {
    html! { input type="hidden" name="csrf" value=(user.csrf); }
}

/// A one-time key so a retried or double-tapped submission is applied once.
pub fn idempotency_key() -> Markup {
    html! { input type="hidden" name="idem" value=(Uuid::new_v4()); }
}

pub fn long_date(d: NaiveDate) -> String {
    d.format("%A, %B %-d, %Y").to_string()
}

pub fn short_date(d: NaiveDate) -> String {
    d.format("%b %-d, %Y").to_string()
}

/// "today", "in 3 days", "5 days ago" relative to the ward's today.
pub fn relative(d: NaiveDate, today: NaiveDate) -> String {
    match (d - today).num_days() {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        n if n > 1 => format!("in {n} days"),
        n => format!("{} days ago", -n),
    }
}

pub fn empty(text: &str) -> Markup {
    html! { p class="empty" { (text) } }
}
