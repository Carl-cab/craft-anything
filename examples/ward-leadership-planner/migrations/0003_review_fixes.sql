-- An administrator must not be able to grant themselves a role by inviting their own email
-- address and accepting the invitation: that would bypass the rule that another
-- administrator must grant it. Adds the 'own_invitation' outcome.
create or replace function app.redeem_invitation(p_token_hash bytea) returns table (outcome text, ward_id uuid)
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
    if inv.created_by = v_user then return query select 'own_invitation'::text, null::uuid; return; end if;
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
