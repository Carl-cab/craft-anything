# Permissions

Every person reaches a ward only through the **roles** they hold there (Bishop, First Counselor,
Ward Clerk and so on). Each role has a **kind**, and the kind decides what its holder may do. A
ward can add roles (for example a second Assistant Clerk) but cannot change what a kind allows.

## Matrix

| Permission | Ward access administrator | Bishopric member | Executive secretary | Clerk | Organization presidency |
|---|:-:|:-:|:-:|:-:|:-:|
| See the ward's sacrament programs and announcements (`view_programs`) | | ✓ | ✓ | ✓ | ✓ |
| Plan and edit programs (`edit_programs`) | | ✓ | ✓ | | |
| Confirm business at the pulpit (`conduct`) | | ✓ | | | |
| Manage announcements (`manage_announcements`) | | ✓ | ✓ | ✓ | |
| See callings, releases and ordinations (`view_callings`) | | ✓ | ✓ | ✓ | |
| Propose, advance, defer, cancel and reassign them (`manage_callings`) | | ✓ | ✓ | | |
| Mark items as recorded in this planner (`record_callings`) | | | | ✓ | |
| Configure workflow templates (`configure_templates`) | | ✓ | | | |
| Invite people, assign and end roles, remove access (`manage_access`) | ✓ | | | | |

Notes:

- **Access administration is separate from calling details.** A person who is only the ward
  access administrator can manage who has access but cannot see a single calling, release or
  ordination. In a small ward the same person can hold two roles (for example Bishop and access
  administrator), and then they have both sets.
- Every member of a ward can see the ward's name, its role list and who holds each role, so they
  know whom to contact.
- An access administrator **cannot grant a role to themselves**. Another administrator, or an
  invitation sent by another administrator, must do it. The ward's **last access administrator**
  cannot have that role ended or be removed from the ward, so a ward is never left without one.
- A clerk may change a calling item only to close it out, and only once it has reached its
  recording step.
- Organization presidency members see the program (to know who speaks and which announcements
  run) but never see callings.

The same matrix is stored in the `role_permissions` table (migration `0001_schema.sql`) and
mirrored in `src/perms.rs`. The test `permission_matrix_in_code_matches_the_database` fails if the two differ.

## How it is enforced

The rules are enforced twice, so a bug in one layer does not leak another ward's data.

1. **In the web server.** Every page under `/w/{ward}` loads the signed-in person's active roles
   in that ward first. If they hold none, the answer is **404 Not Found**, the same answer as for
   a ward or record that does not exist, so record IDs reveal nothing. If they lack the
   permission a page or action needs, the answer is 403 (or the action is not offered).
2. **In PostgreSQL row-level security.** The web server connects as `wlp_app`, a role that owns
   no tables and cannot bypass row-level security. Each request runs in a transaction that sets
   `app.user_id` to the signed-in person, and every table's policy checks membership and
   permission through `app.is_member` and `app.has_perm`. A query for another ward's record by
   its ID returns no row, and an update to it changes nothing, even if the web layer forgot a
   check. Composite foreign keys on `(ward_id, id)` stop a row in one ward from pointing at a
   row in another. `wlp_app` cannot read password hashes or session tables at all; sign-in and
   session checks go through narrow `security definer` functions.

### Role changes take effect immediately

Permissions are not cached in the session cookie. Every request checks the person's roles that
are active **now**. When an administrator ends someone's role or removes them from the ward, that
person's next click, even in a tab that was already open, is refused. Work is assigned to the
**role**, not the person, so whoever holds the role next sees its open items. Completed actions
keep the name and role of the person who did them.

### Invitations

An invitation is for one ward, one role and one email address. It expires after 7 days, can be
revoked, and can be used once, only by a signed-in account with that email address. The link is
shown once to the administrator who created it; only its SHA-256 hash is stored.

## Other protections

- Passwords are hashed with Argon2id. Session tokens are random 256-bit values; the database
  stores only their SHA-256 hash. Cookies are `HttpOnly` and `SameSite=Lax` (and `Secure` when
  `COOKIE_SECURE=true`).
- Every form that changes something carries a per-session CSRF token.
- Responses send a strict Content-Security-Policy, `nosniff`, `Referrer-Policy: no-referrer` and
  `Cache-Control: no-store`.
- The planner stores no interview notes, and none of its forms has a place for them.
