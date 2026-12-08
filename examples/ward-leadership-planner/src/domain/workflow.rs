//! Calling, release and ordination workflows.

use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepType {
    Task,
    /// The item is ready to be presented in sacrament meeting.
    Presentation,
    /// The item is ready for the clerk to record.
    Recording,
}

impl StepType {
    pub fn from_db(s: &str) -> Self {
        match s {
            "presentation" => Self::Presentation,
            "recording" => Self::Recording,
            _ => Self::Task,
        }
    }

    pub fn as_db(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Presentation => "presentation",
            Self::Recording => "recording",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Active,
    Deferred,
    Cancelled,
    Completed,
}

impl Status {
    pub fn from_db(s: &str) -> Self {
        match s {
            "deferred" => Self::Deferred,
            "cancelled" => Self::Cancelled,
            "completed" => Self::Completed,
            _ => Self::Active,
        }
    }

    pub fn as_db(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Deferred => "deferred",
            Self::Cancelled => "cancelled",
            Self::Completed => "completed",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "In progress",
            Self::Deferred => "Deferred",
            Self::Cancelled => "Cancelled",
            Self::Completed => "Completed",
        }
    }
}

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "release" => "Release",
        "ordination" => "Ordination",
        _ => "Calling",
    }
}

#[derive(Clone, Debug)]
pub struct Step {
    pub id: Uuid,
    pub position: i32,
    pub enabled: bool,
    pub step_type: StepType,
}

/// The first enabled step, where a new item starts.
pub fn first_step(steps: &[Step]) -> Option<&Step> {
    steps.iter().filter(|s| s.enabled).min_by_key(|s| s.position)
}

/// The next enabled step after `current`, or `None` when `current` is the last.
/// A step that was disabled after an item reached it still advances normally.
pub fn next_step(steps: &[Step], current: Uuid) -> Option<&Step> {
    let pos = steps.iter().find(|s| s.id == current)?.position;
    steps.iter().filter(|s| s.enabled && s.position > pos).min_by_key(|s| s.position)
}

/// What a leader may do to an item from the tracker. Presentation is confirmed only from the
/// conducting view and recording only from the clerk's queue, so neither step can be skipped
/// here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allowed {
    pub advance: bool,
    pub defer: bool,
    pub resume: bool,
    pub cancel: bool,
}

pub fn allowed(status: Status, step: StepType) -> Allowed {
    let active = status == Status::Active;
    Allowed {
        advance: active && step == StepType::Task,
        defer: active,
        resume: status == Status::Deferred,
        cancel: matches!(status, Status::Active | Status::Deferred),
    }
}

pub fn ready_for_presentation(status: Status, step: StepType) -> bool {
    status == Status::Active && step == StepType::Presentation
}

pub fn ready_for_recording(status: Status, step: StepType) -> bool {
    status == Status::Active && step == StepType::Recording
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps() -> Vec<Step> {
        let mk = |n: u128, position, enabled, step_type| Step { id: Uuid::from_u128(n), position, enabled, step_type };
        vec![
            mk(3, 30, true, StepType::Presentation),
            mk(1, 10, false, StepType::Task),
            mk(2, 20, true, StepType::Task),
            mk(4, 40, false, StepType::Task),
            mk(5, 50, true, StepType::Recording),
        ]
    }

    #[test]
    fn new_items_start_at_the_first_enabled_step() {
        assert_eq!(first_step(&steps()).map(|s| s.id), Some(Uuid::from_u128(2)));
    }

    #[test]
    fn advancing_skips_disabled_steps_whatever_the_stored_order() {
        let s = steps();
        assert_eq!(next_step(&s, Uuid::from_u128(2)).map(|s| s.id), Some(Uuid::from_u128(3)));
        assert_eq!(next_step(&s, Uuid::from_u128(3)).map(|s| s.id), Some(Uuid::from_u128(5)));
        assert!(next_step(&s, Uuid::from_u128(5)).is_none());
    }

    #[test]
    fn an_item_on_a_step_disabled_later_can_still_advance() {
        assert_eq!(next_step(&steps(), Uuid::from_u128(4)).map(|s| s.id), Some(Uuid::from_u128(5)));
    }

    #[test]
    fn the_tracker_cannot_skip_presentation_or_recording() {
        assert!(!allowed(Status::Active, StepType::Presentation).advance);
        assert!(!allowed(Status::Active, StepType::Recording).advance);
        assert!(allowed(Status::Active, StepType::Task).advance);
    }

    #[test]
    fn finished_items_accept_no_actions() {
        for s in [Status::Cancelled, Status::Completed] {
            let a = allowed(s, StepType::Task);
            assert!(!a.advance && !a.defer && !a.resume && !a.cancel);
        }
    }

    #[test]
    fn deferred_items_are_not_presented() {
        assert!(!ready_for_presentation(Status::Deferred, StepType::Presentation));
        assert!(ready_for_presentation(Status::Active, StepType::Presentation));
    }
}
