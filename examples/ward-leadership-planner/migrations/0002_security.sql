-- Access rules at the data layer.
--
-- The web server connects as wlp_app, which owns nothing, cannot bypass row-level security and
-- has no access to password hashes or sessions. Each request runs in a transaction that sets
-- app.user_id to the signed-in user; every policy below is evaluated against that user's
-- *current* role holdings, so ending a holding takes effect on that leader's very next request.
--
-- Functions marked SECURITY DEFINER run as the schema owner. They are the only way to touch
-- users, sessions and invitation redemption, and each checks its own caller.

-- Signed-in user for this transaction, or null.
create function app.uid() returns uuid
language sql stable
as $$ select nullif(current_setting('app.user_id', true), '')::uuid $$;

create function app.is_member(p_ward uuid) returns boolean
language sql stable security definer set search_path = public, pg_temp
as $$
    select exists (
        select 1 from role_holders h
        join ward_roles r on r.id = h.ward_role_id
        where h.ward_id = p_ward and h.user_id = app.uid()
          and h.ended_at is null and r.archived_at is null
    )
$$;

create function app.has_perm(p_ward uuid, p_perm text) returns boolean
language sql stable security definer set search_path = public, pg_temp
as $$
    select exists (
        select 1 from role_holders h
        join ward_roles r on r.id = h.ward_role_id
        join role_permissions rp on rp.kind = r.kind
        where h.ward_id = p_ward and h.user_id = app.uid()
          and h.ended_at is null and r.archived_at is null
          and rp.perm = p_perm
    )
$$;

-- True when the other user has ever held a role in a ward the caller currently belongs to.
create function app.shares_ward(p_other uuid) returns boolean
language sql stable security definer set search_path = public, pg_temp
as $$
    select exists (
        select 1 from role_holders mine
        join role_holders theirs on theirs.ward_id = mine.ward_id
        where mine.user_id = app.uid() and mine.ended_at is null and theirs.user_id = p_other
    )
$$;

-- Accounts and sessions -------------------------------------------------------------------------

create function app.register_user(p_email text, p_name text, p_hash text) returns uuid
language plpgsql volatile security definer set search_path = public, pg_temp
as $$
declare v_id uuid;
begin
    insert into users (email, display_name, password_hash)
    values (trim(p_email), trim(p_name), p_hash)
    returning id into v_id;
    return v_id;
end $$;

create function app.login_lookup(p_email text) returns table (user_id uuid, password_hash text)
language sql stable security definer set search_path = public, pg_temp
as $$ select id, password_hash from users where lower(email) = lower(trim(p_email)) $$;

create function app.create_session(p_user uuid, p_token_hash bytea, p_csrf text, p_ttl interval) returns void
language sql volatile security definer set search_path = public, pg_temp
as $$
    insert into sessions (user_id, token_hash, csrf_token, expires_at)
    values (p_user, p_token_hash, p_csrf, now() + p_ttl)
$$;

create function app.session_user(p_token_hash bytea)
returns table (user_id uuid, email text, display_name text, csrf_token text)
language sql stable security definer set search_path = public, pg_temp
as $$
    select u.id, u.email, u.display_name, s.csrf_token
    from sessions s join users u on u.id = s.user_id
    where s.token_hash = p_token_hash and s.revoked_at is null and s.expires_at > now()
$$;

create function app.end_session(p_token_hash bytea) returns void
language sql volatile security definer set search_path = public, pg_temp
as $$ update sessions set revoked_at = now() where token_hash = p_token_hash and revoked_at is null $$;

-- Wards -----------------------------------------------------------------------------------------

-- Default roles and illustrative workflow templates for a new ward.
create function app.init_ward(p_ward uuid) returns void
language plpgsql volatile security definer set search_path = public, pg_temp
as $$
declare
    r_bishop uuid; r_first uuid; r_second uuid; r_exec uuid; r_clerk uuid;
    t uuid;
begin
    insert into ward_roles (ward_id, name, kind, sort) values
        (p_ward, 'Bishop', 'bishopric', 10),
        (p_ward, 'First Counselor', 'bishopric', 20),
        (p_ward, 'Second Counselor', 'bishopric', 30),
        (p_ward, 'Executive Secretary', 'exec_secretary', 40),
        (p_ward, 'Ward Clerk', 'clerk', 50),
        (p_ward, 'Assistant Clerk', 'clerk', 60),
        (p_ward, 'Ward Access Administrator', 'ward_admin', 70),
        (p_ward, 'Relief Society President', 'org_presidency', 80),
        (p_ward, 'Elders Quorum President', 'org_presidency', 90),
        (p_ward, 'Primary President', 'org_presidency', 100),
        (p_ward, 'Young Women President', 'org_presidency', 110);
    select id into r_bishop from ward_roles where ward_id = p_ward and name = 'Bishop';
    select id into r_first from ward_roles where ward_id = p_ward and name = 'First Counselor';
    select id into r_second from ward_roles where ward_id = p_ward and name = 'Second Counselor';
    select id into r_exec from ward_roles where ward_id = p_ward and name = 'Executive Secretary';
    select id into r_clerk from ward_roles where ward_id = p_ward and name = 'Ward Clerk';

    insert into workflow_templates (ward_id, kind, name) values (p_ward, 'calling', 'Calling') returning id into t;
    insert into template_steps (ward_id, template_id, position, label, step_type, responsible_role_id) values
        (p_ward, t, 10, 'Proposal', 'task', r_exec),
        (p_ward, t, 20, 'Approval', 'task', r_bishop),
        (p_ward, t, 30, 'Interview', 'task', r_first),
        (p_ward, t, 40, 'Presentation for sustaining', 'presentation', r_first),
        (p_ward, t, 50, 'Setting apart', 'task', r_second),
        (p_ward, t, 60, 'Recording', 'recording', r_clerk);

    insert into workflow_templates (ward_id, kind, name) values (p_ward, 'release', 'Release') returning id into t;
    insert into template_steps (ward_id, template_id, position, label, step_type, responsible_role_id) values
        (p_ward, t, 10, 'Proposal', 'task', r_exec),
        (p_ward, t, 20, 'Approval', 'task', r_bishop),
        (p_ward, t, 30, 'Visit with the member', 'task', r_first),
        (p_ward, t, 40, 'Presentation of release', 'presentation', r_first),
        (p_ward, t, 50, 'Recording', 'recording', r_clerk);

    insert into workflow_templates (ward_id, kind, name) values (p_ward, 'ordination', 'Ordination') returning id into t;
    insert into template_steps (ward_id, template_id, position, label, step_type, responsible_role_id) values
        (p_ward, t, 10, 'Proposal', 'task', r_exec),
        (p_ward, t, 20, 'Interview', 'task', r_bishop),
        (p_ward, t, 30, 'Presentation for sustaining', 'presentation', r_first),
        (p_ward, t, 40, 'Ordination', 'task', r_bishop),
        (p_ward, t, 50, 'Recording', 'recording', r_clerk);
end $$;

-- Creates a ward. The caller becomes its Ward Access Administrator and also takes p_role_name
-- (one of the default roles), if given.
create function app.create_ward(p_name text, p_timezone text, p_role_name text) returns uuid
language plpgsql volatile security definer set search_path = public, pg_temp
as $$
declare v_ward uuid; v_user uuid := app.uid();
begin
    if v_user is null then raise exception 'not signed in' using errcode = '42501'; end if;
    if not exists (select 1 from pg_timezone_names where name = p_timezone) then
        raise exception 'unknown time zone' using errcode = '22023';
    end if;
    insert into wards (name, timezone, created_by) values (trim(p_name), p_timezone, v_user) returning id into v_ward;
    perform app.init_ward(v_ward);
    insert into role_holders (ward_id, ward_role_id, user_id, assigned_by)
    select v_ward, id, v_user, v_user from ward_roles
    where ward_id = v_ward and (name = 'Ward Access Administrator' or name = p_role_name);
    return v_ward;
end $$;

-- Invitations -----------------------------------------------------------------------------------

create function app.invitation_preview(p_token_hash bytea)
returns table (ward_name text, role_name text, email text, expires_at timestamptz, state text)
language sql stable security definer set search_path = public, pg_temp
as $$
    select w.name, r.name, i.email, i.expires_at,
        case when i.revoked_at is not null then 'revoked'
             when i.redeemed_at is not null then 'used'
             when i.expires_at <= now() then 'expired'
             else 'open' end
    from invitations i
    join wards w on w.id = i.ward_id
    join ward_roles r on r.id = i.ward_role_id
    where i.token_hash = p_token_hash
$$;

-- Redeems an invitation for the signed-in user. Returns 'ok', 'not_found', 'revoked', 'used',
-- 'expired' or 'wrong_recipient', and the ward on success. The row lock makes redemption
-- single-use even when two requests race.
create function app.redeem_invitation(p_token_hash bytea) returns table (outcome text, ward_id uuid)
language plpgsql volatile security definer set search_path = public, pg_temp
as $$
declare inv invitations%rowtype; v_user uuid := app.uid(); v_email text;
begin
    if v_user is null then return query select 'not_signed_in'::text, null::uuid; return; end if;
    select * into inv from invitations where token_hash = p_token_hash for update;
    if not found then return query select 'not_found'::text, null::uuid; return; end if;
    if inv.revoked_at is not null then return query select 'revoked'::text, null::uuid; return; end if;
    if inv.redeemed_at is not null then return query select 'used'::text, null::uuid; return; end if;
    if inv.expires_at <= now() then return query select 'expired'::text, null::uuid; return; end if;
    select email into v_email from users where id = v_user;
    if lower(v_email) <> lower(inv.email) then
        return query select 'wrong_recipient'::text, null::uuid; return;
    end if;
    update invitations set redeemed_at = now(), redeemed_by = v_user where id = inv.id;
    insert into role_holders (ward_id, ward_role_id, user_id, assigned_by)
    values (inv.ward_id, inv.ward_role_id, v_user, inv.created_by)
    on conflict do nothing;
    return query select 'ok'::text, inv.ward_id;
end $$;

-- Grants ----------------------------------------------------------------------------------------

revoke all on all tables in schema public from public;
revoke all on all functions in schema app from public;
grant usage on schema public, app to wlp_app;
grant execute on all functions in schema app to wlp_app;
revoke execute on function app.init_ward(uuid) from wlp_app;

grant select (id, email, display_name, created_at) on users to wlp_app;
grant select on role_permissions, wards to wlp_app;
grant select, insert on ward_roles, role_holders to wlp_app;
-- A role's kind (and so its permissions) is fixed once created; a holding can only be ended.
grant update (name, sort, archived_at) on ward_roles to wlp_app;
grant update (ended_at, ended_by) on role_holders to wlp_app;
grant select, insert, update on invitations to wlp_app;
grant select, insert, update, delete on announcements to wlp_app;
grant select, insert, update on workflow_templates, template_steps to wlp_app;
grant select, insert, update on business_items to wlp_app;
grant select, insert on business_events to wlp_app;
grant select, insert, update, delete on meetings, program_items to wlp_app;

-- Row-level security ----------------------------------------------------------------------------

alter table users enable row level security;
create policy users_read on users for select using (id = app.uid() or app.shares_ward(id));

alter table sessions enable row level security;  -- no policies: definer functions only

alter table wards enable row level security;
create policy wards_read on wards for select using (app.is_member(id));

alter table ward_roles enable row level security;
create policy ward_roles_read on ward_roles for select using (app.is_member(ward_id));
create policy ward_roles_insert on ward_roles for insert with check (app.has_perm(ward_id, 'manage_access'));
create policy ward_roles_update on ward_roles for update
    using (app.has_perm(ward_id, 'manage_access')) with check (app.has_perm(ward_id, 'manage_access'));

alter table role_holders enable row level security;
create policy role_holders_read on role_holders for select using (app.is_member(ward_id));
-- Access administrators cannot grant roles to themselves; another administrator (or an
-- invitation) must.
create policy role_holders_insert on role_holders for insert
    with check (app.has_perm(ward_id, 'manage_access') and user_id <> app.uid());
create policy role_holders_update on role_holders for update
    using (app.has_perm(ward_id, 'manage_access')) with check (app.has_perm(ward_id, 'manage_access'));

alter table invitations enable row level security;
create policy invitations_all on invitations for all
    using (app.has_perm(ward_id, 'manage_access')) with check (app.has_perm(ward_id, 'manage_access'));

alter table announcements enable row level security;
create policy announcements_read on announcements for select using (app.has_perm(ward_id, 'view_programs'));
create policy announcements_insert on announcements for insert with check (app.has_perm(ward_id, 'manage_announcements'));
create policy announcements_update on announcements for update
    using (app.has_perm(ward_id, 'manage_announcements')) with check (app.has_perm(ward_id, 'manage_announcements'));
create policy announcements_delete on announcements for delete using (app.has_perm(ward_id, 'manage_announcements'));

alter table workflow_templates enable row level security;
create policy templates_read on workflow_templates for select using (app.has_perm(ward_id, 'view_callings'));
create policy templates_update on workflow_templates for update
    using (app.has_perm(ward_id, 'configure_templates')) with check (app.has_perm(ward_id, 'configure_templates'));

alter table template_steps enable row level security;
create policy steps_read on template_steps for select using (app.has_perm(ward_id, 'view_callings'));
create policy steps_insert on template_steps for insert with check (app.has_perm(ward_id, 'configure_templates'));
create policy steps_update on template_steps for update
    using (app.has_perm(ward_id, 'configure_templates')) with check (app.has_perm(ward_id, 'configure_templates'));

alter table business_items enable row level security;
create policy business_read on business_items for select using (app.has_perm(ward_id, 'view_callings'));
create policy business_insert on business_items for insert with check (app.has_perm(ward_id, 'manage_callings'));
-- A clerk may only close out an item that has reached its recording step.
create policy business_update on business_items for update
    using (app.has_perm(ward_id, 'manage_callings')
        or (app.has_perm(ward_id, 'record_callings') and status = 'active' and exists (
            select 1 from template_steps s where s.id = current_step_id and s.step_type = 'recording')))
    with check (app.has_perm(ward_id, 'manage_callings')
        or (app.has_perm(ward_id, 'record_callings') and status = 'completed'));

alter table business_events enable row level security;
create policy events_read on business_events for select using (app.has_perm(ward_id, 'view_callings'));
create policy events_insert on business_events for insert with check (
    actor_user_id = app.uid()
    and (app.has_perm(ward_id, 'manage_callings') or app.has_perm(ward_id, 'record_callings')
         or app.has_perm(ward_id, 'conduct')));

alter table meetings enable row level security;
create policy meetings_read on meetings for select using (app.has_perm(ward_id, 'view_programs'));
create policy meetings_insert on meetings for insert with check (app.has_perm(ward_id, 'edit_programs'));
create policy meetings_update on meetings for update
    using (app.has_perm(ward_id, 'edit_programs')) with check (app.has_perm(ward_id, 'edit_programs'));
create policy meetings_delete on meetings for delete using (app.has_perm(ward_id, 'edit_programs'));

alter table program_items enable row level security;
create policy program_items_read on program_items for select using (app.has_perm(ward_id, 'view_programs'));
create policy program_items_insert on program_items for insert with check (app.has_perm(ward_id, 'edit_programs'));
create policy program_items_update on program_items for update
    using (app.has_perm(ward_id, 'edit_programs') or app.has_perm(ward_id, 'conduct'))
    with check (app.has_perm(ward_id, 'edit_programs') or app.has_perm(ward_id, 'conduct'));
create policy program_items_delete on program_items for delete using (app.has_perm(ward_id, 'edit_programs'));
