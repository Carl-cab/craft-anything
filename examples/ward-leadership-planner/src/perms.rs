//! Role kinds and the permission matrix.
//!
//! The database table `role_permissions` is the source of truth and row-level security uses it;
//! this copy decides what the interface offers, and the handlers check it before acting. A test
//! checks the two agree.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RoleKind {
    WardAdmin,
    Bishopric,
    ExecSecretary,
    Clerk,
    OrgPresidency,
}

impl RoleKind {
    pub const ALL: [RoleKind; 5] = [Self::WardAdmin, Self::Bishopric, Self::ExecSecretary, Self::Clerk, Self::OrgPresidency];

    pub fn as_db(self) -> &'static str {
        match self {
            Self::WardAdmin => "ward_admin",
            Self::Bishopric => "bishopric",
            Self::ExecSecretary => "exec_secretary",
            Self::Clerk => "clerk",
            Self::OrgPresidency => "org_presidency",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_db() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WardAdmin => "Ward access administrator",
            Self::Bishopric => "Bishopric member",
            Self::ExecSecretary => "Executive secretary",
            Self::Clerk => "Clerk",
            Self::OrgPresidency => "Organization presidency member",
        }
    }

    pub fn perms(self) -> &'static [Perm] {
        use Perm::*;
        match self {
            Self::WardAdmin => &[ManageAccess],
            Self::Bishopric => &[ViewPrograms, EditPrograms, Conduct, ViewCallings, ManageCallings, ConfigureTemplates, ManageAnnouncements],
            Self::ExecSecretary => &[ViewPrograms, EditPrograms, ViewCallings, ManageCallings, ManageAnnouncements],
            Self::Clerk => &[ViewPrograms, ViewCallings, RecordCallings, ManageAnnouncements],
            Self::OrgPresidency => &[ViewPrograms],
        }
    }
}

impl fmt::Display for RoleKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Perm {
    ManageAccess,
    ViewPrograms,
    EditPrograms,
    Conduct,
    ViewCallings,
    ManageCallings,
    RecordCallings,
    ConfigureTemplates,
    ManageAnnouncements,
}

impl Perm {
    pub const ALL: [Perm; 9] = [
        Self::ManageAccess,
        Self::ViewPrograms,
        Self::EditPrograms,
        Self::Conduct,
        Self::ViewCallings,
        Self::ManageCallings,
        Self::RecordCallings,
        Self::ConfigureTemplates,
        Self::ManageAnnouncements,
    ];

    pub fn as_db(self) -> &'static str {
        match self {
            Self::ManageAccess => "manage_access",
            Self::ViewPrograms => "view_programs",
            Self::EditPrograms => "edit_programs",
            Self::Conduct => "conduct",
            Self::ViewCallings => "view_callings",
            Self::ManageCallings => "manage_callings",
            Self::RecordCallings => "record_callings",
            Self::ConfigureTemplates => "configure_templates",
            Self::ManageAnnouncements => "manage_announcements",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_db() == s)
    }
}
