-- Ward Leadership Planner schema.
--
-- Every ward-owned table carries ward_id, and every reference between ward-owned rows is a
-- composite foreign key on (ward_id, id), so a row in one ward can never point at another ward's
-- row. Access rules are in 0002_security.sql.

create schema if not exists app;

create type role_kind as enum ('ward_admin', 'bishopric', 'exec_secretary', 'clerk', 'org_presidency');

create table users (
    id uuid primary key default gen_random_uuid(),
    email text not null check (position('@' in email) > 1 and length(email) <= 254),
    display_name text not null check (length(trim(display_name)) between 1 and 120),
    password_hash text not null,
    created_at timestamptz not null default now()
);
create unique index users_email_key on users (lower(email));

create table sessions (
    id uuid primary key default gen_random_uuid(),
    user_id uuid not null references users (id) on delete cascade,
    token_hash bytea not null unique,
    csrf_token text not null,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null,
    revoked_at timestamptz
);

create table wards (
    id uuid primary key default gen_random_uuid(),
    name text not null check (length(trim(name)) between 1 and 120),
    timezone text not null default 'America/Denver',
    created_by uuid references users (id),
    created_at timestamptz not null default now()
);

-- The permission matrix. PERMISSIONS.md documents it and src/perms.rs mirrors it for display;
-- a test checks the two agree.
create table role_permissions (
    kind role_kind not null,
    perm text not null,
    primary key (kind, perm)
);
insert into role_permissions (kind, perm) values
    ('ward_admin', 'manage_access'),
    ('bishopric', 'view_programs'),
    ('bishopric', 'edit_programs'),
    ('bishopric', 'conduct'),
    ('bishopric', 'view_callings'),
    ('bishopric', 'manage_callings'),
    ('bishopric', 'configure_templates'),
    ('bishopric', 'manage_announcements'),
    ('exec_secretary', 'view_programs'),
    ('exec_secretary', 'edit_programs'),
    ('exec_secretary', 'view_callings'),
    ('exec_secretary', 'manage_callings'),
    ('exec_secretary', 'manage_announcements'),
    ('clerk', 'view_programs'),
    ('clerk', 'view_callings'),
    ('clerk', 'record_callings'),
    ('clerk', 'manage_announcements'),
    ('org_presidency', 'view_programs');

-- A ward role is a position ("First Counselor", "Ward Clerk"). Work is assigned to the role, so
-- whoever holds it now sees it.
create table ward_roles (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null references wards (id) on delete cascade,
    name text not null check (length(trim(name)) between 1 and 80),
    kind role_kind not null,
    sort integer not null default 100,
    archived_at timestamptz,
    unique (ward_id, name),
    unique (ward_id, id)
);

-- Who holds a role, and when. Ending a holding (release or access removal) sets ended_at; rows
-- are never deleted, so history keeps who held what.
create table role_holders (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null,
    ward_role_id uuid not null,
    user_id uuid not null references users (id),
    started_at timestamptz not null default now(),
    assigned_by uuid references users (id),
    ended_at timestamptz,
    ended_by uuid references users (id),
    foreign key (ward_id, ward_role_id) references ward_roles (ward_id, id) on delete cascade
);
create unique index role_holders_one_active on role_holders (ward_role_id, user_id) where ended_at is null;
create index role_holders_user on role_holders (user_id) where ended_at is null;

create table invitations (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null,
    ward_role_id uuid not null,
    email text not null,
    token_hash bytea not null unique,
    created_by uuid not null references users (id),
    created_at timestamptz not null default now(),
    expires_at timestamptz not null,
    redeemed_at timestamptz,
    redeemed_by uuid references users (id),
    revoked_at timestamptz,
    revoked_by uuid references users (id),
    foreign key (ward_id, ward_role_id) references ward_roles (ward_id, id) on delete cascade
);

create table announcements (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null references wards (id) on delete cascade,
    title text not null check (length(trim(title)) between 1 and 160),
    body text not null default '' check (length(body) <= 2000),
    starts_on date not null,
    ends_on date not null,
    created_by uuid references users (id),
    created_at timestamptz not null default now(),
    check (ends_on >= starts_on)
);

-- Workflow templates are local planning aids, configured per ward.
create table workflow_templates (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null references wards (id) on delete cascade,
    kind text not null check (kind in ('calling', 'release', 'ordination')),
    name text not null check (length(trim(name)) between 1 and 80),
    unique (ward_id, kind),
    unique (ward_id, id),
    unique (ward_id, id, kind)
);

-- step_type: 'task' (ordinary work), 'presentation' (eligible for the conducting view) or
-- 'recording' (the clerk's queue).
create table template_steps (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null,
    template_id uuid not null,
    position integer not null,
    label text not null check (length(trim(label)) between 1 and 80),
    step_type text not null default 'task' check (step_type in ('task', 'presentation', 'recording')),
    responsible_role_id uuid not null,
    enabled boolean not null default true,
    foreign key (ward_id, template_id) references workflow_templates (ward_id, id) on delete cascade,
    foreign key (ward_id, responsible_role_id) references ward_roles (ward_id, id),
    unique (ward_id, id),
    unique (ward_id, template_id, id)
);

-- A calling, release or ordination being worked on. The tracker and the meeting program share
-- this row.
create table business_items (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null,
    template_id uuid not null,
    kind text not null,
    person_name text not null check (length(trim(person_name)) between 1 and 120),
    proposed_action text not null check (length(trim(proposed_action)) between 1 and 200),
    responsible_role_id uuid not null,
    current_step_id uuid not null,
    status text not null default 'active' check (status in ('active', 'deferred', 'cancelled', 'completed')),
    due_on date,
    created_by uuid references users (id),
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    foreign key (ward_id, template_id, kind) references workflow_templates (ward_id, id, kind),
    foreign key (ward_id, template_id, current_step_id) references template_steps (ward_id, template_id, id),
    foreign key (ward_id, responsible_role_id) references ward_roles (ward_id, id),
    unique (ward_id, id)
);
create index business_items_open on business_items (ward_id, status);

create table meetings (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null references wards (id) on delete cascade,
    meeting_date date not null,
    -- Optimistic concurrency: every change to the program bumps the version, and a save that
    -- names an older version is refused.
    version integer not null default 1,
    created_by uuid references users (id),
    created_at timestamptz not null default now(),
    updated_by uuid references users (id),
    updated_at timestamptz not null default now(),
    unique (ward_id, meeting_date),
    unique (ward_id, id)
);

create table program_items (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null,
    meeting_id uuid not null,
    position integer not null,
    kind text not null check (kind in ('presiding', 'conducting', 'announcements', 'hymn', 'prayer',
        'sacrament', 'speaker', 'musical_number', 'ward_business', 'other')),
    label text not null check (length(label) <= 80),
    person_name text not null default '' check (length(person_name) <= 160),
    hymn_number integer check (hymn_number between 1 and 9999),
    hymn_title text not null default '' check (length(hymn_title) <= 160),
    details text not null default '' check (length(details) <= 1000),
    -- A recurring role (presiding, conducting) keeps its name when a program is copied.
    recurring boolean not null default false,
    business_item_id uuid,
    presented_at timestamptz,
    presented_by uuid references users (id),
    foreign key (ward_id, meeting_id) references meetings (ward_id, id) on delete cascade,
    foreign key (ward_id, business_item_id) references business_items (ward_id, id),
    check (business_item_id is null or kind = 'ward_business')
);
create index program_items_meeting on program_items (meeting_id, position);

-- Append-only history. A presentation can be recorded once per item and step, whatever retries
-- or double taps arrive; idempotency_key makes a retried request a no-op.
create table business_events (
    id uuid primary key default gen_random_uuid(),
    ward_id uuid not null,
    item_id uuid not null,
    event_type text not null check (event_type in ('created', 'advanced', 'deferred', 'resumed',
        'cancelled', 'presented', 'recorded', 'reassigned')),
    from_step_id uuid,
    to_step_id uuid,
    note text not null default '' check (length(note) <= 500),
    actor_user_id uuid not null references users (id),
    actor_name text not null,
    actor_role_name text not null default '',
    meeting_id uuid,
    occurred_at timestamptz not null default now(),
    idempotency_key uuid,
    foreign key (ward_id, item_id) references business_items (ward_id, id),
    foreign key (ward_id, meeting_id) references meetings (ward_id, id) on delete set null (meeting_id),
    unique (ward_id, idempotency_key)
);
create unique index business_events_one_presentation on business_events (item_id, from_step_id)
    where event_type = 'presented';
create index business_events_item on business_events (item_id, occurred_at);
