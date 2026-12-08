//! Sacrament meeting program items and the rules for copying a program.

use chrono::{Datelike, Days, NaiveDate};
use uuid::Uuid;

/// The Sunday on or after `d`.
pub fn sunday_on_or_after(d: NaiveDate) -> NaiveDate {
    let days = (7 - d.weekday().num_days_from_sunday()) % 7;
    d.checked_add_days(Days::new(u64::from(days))).unwrap_or(d)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Presiding,
    Conducting,
    Announcements,
    Hymn,
    Prayer,
    Sacrament,
    Speaker,
    MusicalNumber,
    WardBusiness,
    Other,
}

impl ItemKind {
    pub const ALL: [ItemKind; 10] = [
        Self::Presiding,
        Self::Conducting,
        Self::Announcements,
        Self::Hymn,
        Self::Prayer,
        Self::Sacrament,
        Self::Speaker,
        Self::MusicalNumber,
        Self::WardBusiness,
        Self::Other,
    ];

    pub fn as_db(self) -> &'static str {
        match self {
            Self::Presiding => "presiding",
            Self::Conducting => "conducting",
            Self::Announcements => "announcements",
            Self::Hymn => "hymn",
            Self::Prayer => "prayer",
            Self::Sacrament => "sacrament",
            Self::Speaker => "speaker",
            Self::MusicalNumber => "musical_number",
            Self::WardBusiness => "ward_business",
            Self::Other => "other",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_db() == s)
    }

    pub fn default_label(self) -> &'static str {
        match self {
            Self::Presiding => "Presiding",
            Self::Conducting => "Conducting",
            Self::Announcements => "Announcements",
            Self::Hymn => "Hymn",
            Self::Prayer => "Prayer",
            Self::Sacrament => "Administration of the sacrament",
            Self::Speaker => "Speaker",
            Self::MusicalNumber => "Musical number",
            Self::WardBusiness => "Ward business",
            Self::Other => "Other",
        }
    }

    /// Presiding and conducting are standing roles; everything else is filled in each week.
    pub fn recurring_by_default(self) -> bool {
        matches!(self, Self::Presiding | Self::Conducting)
    }

    pub fn takes_person(self) -> bool {
        !matches!(self, Self::Announcements | Self::WardBusiness)
    }

    pub fn takes_hymn(self) -> bool {
        matches!(self, Self::Hymn)
    }
}

/// A program item as stored.
#[derive(Clone, Debug)]
pub struct Item {
    pub kind: ItemKind,
    pub label: String,
    pub person_name: String,
    pub hymn_number: Option<i32>,
    pub hymn_title: String,
    pub details: String,
    pub recurring: bool,
    pub business_item_id: Option<Uuid>,
}

impl Item {
    pub fn new(kind: ItemKind, label: &str) -> Self {
        Self {
            kind,
            label: label.to_string(),
            person_name: String::new(),
            hymn_number: None,
            hymn_title: String::new(),
            details: String::new(),
            recurring: kind.recurring_by_default(),
            business_item_id: None,
        }
    }

    fn business(id: Option<Uuid>) -> Self {
        Self { business_item_id: id, ..Self::new(ItemKind::WardBusiness, "Ward business") }
    }
}

fn business_block(ready: &[Uuid]) -> Vec<Item> {
    if ready.is_empty() {
        // Keep the slot so the order survives the next copy.
        vec![Item::business(None)]
    } else {
        ready.iter().map(|id| Item::business(Some(*id))).collect()
    }
}

/// A new program copied from `source`: same order and labels; recurring roles keep their
/// names; one-time participants, hymns and notes are cleared; past business is dropped and the
/// business ready now takes its place. Announcements are not copied: the announcements item
/// always shows those whose dates cover the meeting.
pub fn copy_program(source: &[Item], ready: &[Uuid]) -> Vec<Item> {
    let mut out = Vec::with_capacity(source.len() + ready.len());
    let mut business_placed = false;
    for item in source {
        if item.kind == ItemKind::WardBusiness {
            if !business_placed {
                out.extend(business_block(ready));
                business_placed = true;
            }
            continue;
        }
        out.push(Item {
            kind: item.kind,
            label: item.label.clone(),
            person_name: if item.recurring { item.person_name.clone() } else { String::new() },
            hymn_number: None,
            hymn_title: String::new(),
            details: String::new(),
            recurring: item.recurring,
            business_item_id: None,
        });
    }
    if !business_placed && !ready.is_empty() {
        let at = out.iter().position(|i| i.kind == ItemKind::Announcements).map_or(0, |p| p + 1);
        out.splice(at..at, business_block(ready));
    }
    out
}

/// The order a new, blank program starts with.
pub fn default_program(ready: &[Uuid]) -> Vec<Item> {
    use ItemKind::*;
    let mut items = vec![
        Item::new(Presiding, "Presiding"),
        Item::new(Conducting, "Conducting"),
        Item::new(Announcements, "Announcements"),
        Item::new(Hymn, "Opening hymn"),
        Item::new(Prayer, "Invocation"),
    ];
    items.extend(business_block(ready));
    items.extend([
        Item::new(Hymn, "Sacrament hymn"),
        Item::new(Sacrament, "Administration of the sacrament"),
        Item::new(Speaker, "Speaker"),
        Item::new(MusicalNumber, "Musical number"),
        Item::new(Speaker, "Speaker"),
        Item::new(Hymn, "Closing hymn"),
        Item::new(Prayer, "Benediction"),
    ]);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(kind: ItemKind, label: &str, person: &str) -> Item {
        Item { person_name: person.into(), details: "note".into(), ..Item::new(kind, label) }
    }

    fn last_week() -> Vec<Item> {
        vec![
            filled(ItemKind::Presiding, "Presiding", "Bishop A"),
            filled(ItemKind::Conducting, "Conducting", "Counselor B"),
            filled(ItemKind::Announcements, "Announcements", ""),
            Item { hymn_number: Some(12), hymn_title: "A hymn".into(), ..filled(ItemKind::Hymn, "Opening hymn", "") },
            filled(ItemKind::Prayer, "Invocation", "Member C"),
            Item::business(Some(Uuid::from_u128(99))),
            Item::business(Some(Uuid::from_u128(98))),
            filled(ItemKind::Speaker, "Speaker", "Member D"),
        ]
    }

    #[test]
    fn copying_keeps_order_and_recurring_names_and_clears_one_time_details() {
        let ready = [Uuid::from_u128(1)];
        let copy = copy_program(&last_week(), &ready);
        let kinds: Vec<_> = copy.iter().map(|i| i.kind).collect();
        assert_eq!(
            kinds,
            [ItemKind::Presiding, ItemKind::Conducting, ItemKind::Announcements, ItemKind::Hymn, ItemKind::Prayer, ItemKind::WardBusiness, ItemKind::Speaker]
        );
        assert_eq!(copy[0].person_name, "Bishop A");
        assert_eq!(copy[1].person_name, "Counselor B");
        assert!(copy[4].person_name.is_empty() && copy[6].person_name.is_empty());
        assert!(copy[3].hymn_number.is_none() && copy[3].hymn_title.is_empty());
        assert!(copy.iter().all(|i| i.details.is_empty()));
        assert_eq!(copy[3].label, "Opening hymn");
    }

    #[test]
    fn copying_replaces_past_business_with_what_is_ready_now() {
        let ready = [Uuid::from_u128(1), Uuid::from_u128(2)];
        let ids: Vec<_> = copy_program(&last_week(), &ready).iter().filter_map(|i| i.business_item_id).collect();
        assert_eq!(ids, ready);
    }

    #[test]
    fn copying_with_nothing_ready_keeps_an_empty_business_slot() {
        let copy = copy_program(&last_week(), &[]);
        let business: Vec<_> = copy.iter().filter(|i| i.kind == ItemKind::WardBusiness).collect();
        assert_eq!(business.len(), 1);
        assert!(business[0].business_item_id.is_none());
    }

    #[test]
    fn ready_business_goes_after_announcements_when_the_source_had_no_slot() {
        let src: Vec<_> = last_week().into_iter().filter(|i| i.kind != ItemKind::WardBusiness).collect();
        let copy = copy_program(&src, &[Uuid::from_u128(7)]);
        let a = copy.iter().position(|i| i.kind == ItemKind::Announcements);
        let b = copy.iter().position(|i| i.kind == ItemKind::WardBusiness);
        assert_eq!(b, a.map(|p| p + 1));
    }
}
