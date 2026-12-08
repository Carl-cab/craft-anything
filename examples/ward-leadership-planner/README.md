# Ward Leadership Planner

A mobile-friendly planning workspace for one ward's bishopric, executive secretary and clerks:
sacrament meeting programs, a pulpit view for conducting, and callings, releases and ordinations
from proposal to the clerk's queue. One installation serves any number of wards, and each ward's
records are kept apart.

**Ward Leadership Planner is an independent tool.** It is not made, endorsed or supported by any
church. Nothing done in it changes official Church records: marking an item "Recorded" is a note
in this planner only. Workflow templates are local planning aids that each ward configures. Every
person and ward in the demo data is fictional.

- [PERMISSIONS.md](PERMISSIONS.md): who can do what, and how it is enforced
- [ROADMAP.md](ROADMAP.md): what later releases will add

## What you need

- Rust 1.97 or later (`rustup` installs it)
- PostgreSQL 15 or later, **either** installed locally (the server binaries, for example the
  `postgresql` package on Linux or `brew install postgresql@16` on macOS) **or** Docker

No paid account, cloud service or production credential is needed. Everything runs on
`127.0.0.1`.

## Start it

From this folder (`examples/ward-leadership-planner`):

```bash
scripts/dev-db.sh start
```

```bash
cp dev.env.example .env
```

```bash
cargo run -- setup
```

```bash
cargo run -- serve
```

Then open http://localhost:3000.

`scripts/dev-db.sh start` creates a private PostgreSQL cluster in `.dev/pg` on port 54329 the
first time, with two local roles: `wlp_owner` (owns the schema) and `wlp_app` (what the web server
uses; row-level security always applies to it). `setup` applies the migrations and loads the demo
wards if the database has no accounts yet.

With Docker instead of a local PostgreSQL, replace the first command with:

```bash
docker compose up -d
```

## Demo sign-in

Every demo account uses the password **`sunday-demo-2026`**.

**Maple Grove Ward** (the main demo ward)

| Email | Person | Role |
|---|---|---|
| `bishop@maple.example` | Daniel Okafor | Bishop |
| `counselor1@maple.example` | Elena Marsh | First Counselor |
| `counselor2@maple.example` | Tomás Reyes | Second Counselor |
| `secretary@maple.example` | Priya Hale | Executive Secretary |
| `clerk@maple.example` | Jonah Whitfield | Ward Clerk |
| `admin@maple.example` | Grace Lindqvist | Ward Access Administrator |
| `rspresident@maple.example` | Hannah Cole | Relief Society President |
| `newcounselor@maple.example` | Marcus Bell | No role yet (use this account to try a hand-over) |

**Riverbend Ward** (a second ward, to show isolation)

| Email | Person | Role |
|---|---|---|
| `bishop@riverbend.example` | Samuel Ito | Bishop and access administrator |
| `counselor1@riverbend.example` | Naomi Clarke | First Counselor |

Maple Grove starts with:

- a complete program for last Sunday
- a partly planned program for next Sunday
- a current announcement, plus scheduled and expired ones
- Ana Whitaker's calling, ready to sustain next Sunday
- Leo Fairbanks's calling, sustained last Sunday and awaiting setting apart
- Ruth Calder's calling, ready to record
- a release, an ordination and a new proposal at earlier steps

Dates are relative to the day you load the data.

## A Sunday from counselor to clerk

1. **Plan.** Sign in as `counselor1@maple.example`, open **Maple Grove Ward**, then **Programs**.
   The plan form suggests the next free Sunday and "Copy of" the most recent program. **Create
   program** keeps the order and the recurring roles (presiding, conducting). It clears one-time
   names, hymns and finished business, puts in business that is ready to present, and shows the
   announcements that run on that date. Fill in names and hymns, then **Save program**.
2. **Conduct.** On Sunday, open the program's **Conducting view** on a phone. Use the large
   **Next** and **Previous** buttons, or the outline. Moving between items never confirms
   anything. At **Ward business** the sustaining text for Ana Whitaker is shown. After presenting
   it, tick **I presented this in the meeting**, then **Confirm presented**. A second tap, a
   retry on a poor connection, or a second device does not record it twice.
3. **Follow up.** Ana's item moves to **Setting apart**, assigned to the Second Counselor role.
   It appears on Tomás Reyes's dashboard under **Actions for your roles**. When Ana has been set
   apart, the Second Counselor opens the item and chooses **Mark “Setting apart” done → Recording**.
4. **Record.** Sign in as `clerk@maple.example` and open **Clerk queue**. **Ready to record**
   lists items whose last step is recording (Ruth Calder now, Ana after step 3). **Presented,
   not ready to record yet** lists items still awaiting setting apart (Leo, and Ana before step
   3), so the clerk can tell the two apart. After entering the change in the Church's official
   system, the clerk chooses **Mark as recorded**.

## Settings

All settings come from the environment, or from `.env` in this folder (gitignored; the
environment wins). `dev.env.example` has working local values.

| Variable | Needed by | Meaning |
|---|---|---|
| `DATABASE_URL` | `serve` | Connection for the web server, as the non-owner `wlp_app` role. If unset, it is built from `DATABASE_OWNER_URL` and `WLP_APP_PASSWORD` |
| `DATABASE_OWNER_URL` | `migrate`, `seed`, `setup`, `reset`, `start` | Connection as the schema owner (`wlp_owner` locally) |
| `WLP_APP_PASSWORD` | `start` | Password for `wlp_app`. When set, `start` creates the role or changes its password |
| `BIND_ADDR` | `serve` | Address to listen on. Default: `0.0.0.0:$PORT` if `PORT` is set, else `127.0.0.1:3000` |
| `PUBLIC_BASE_URL` | `serve` | Start of the invitation links the app shows. Falls back to `RENDER_EXTERNAL_URL` |
| `COOKIE_SECURE` | `serve` | `true` whenever the app is served over HTTPS. Also makes every response send `Strict-Transport-Security` (one year), so browsers use HTTPS only |
| `WLP_DEMO_MODE` | `serve`, `start` | `true` for a public demo: lists the demo accounts on the sign-in page, warns on sign-up, and `start` reloads the demo data every day at 09:00 UTC |
| `WLP_LOGIN_BUDGET_PER_MINUTE` | `serve`, `start` | Sign-in attempts the whole server accepts per minute, across all accounts (default 60). Beyond it, sign-ins get "try again" (HTTP 429) until the minute passes |
| `WLP_TEST_OWNER_URL` | tests | Owner connection to the server's `postgres` database (tests create their own databases) |
| `WLP_TEST_APP_URL` | tests | The `wlp_app` connection without a database name |

The passwords in `dev.env.example` are fixed, local-only development values. Do not reuse them for
any server other people can reach. `.env` and `.dev/` are gitignored; keep real secrets out of
source control.

## Commands

```bash
cargo run -- help
```

| Command | What it does |
|---|---|
| `serve` | Runs the web app (the default). Refuses to start if `DATABASE_URL` connects as a role that owns tables or bypasses row-level security |
| `start` | For a hosted server: creates `wlp_app` if `WLP_APP_PASSWORD` is set, migrates, loads the demo into an empty database, then serves |
| `migrate` | Applies new migrations |
| `seed` | Loads the demo wards into an empty database |
| `setup` | `migrate`, then `seed` if there are no accounts |
| `reset --yes` | Deletes every ward, account and record, then migrates and seeds again |

### Reset the demo data

```bash
cargo run -- reset --yes
```

To delete the local database cluster entirely:

```bash
scripts/dev-db.sh destroy
```

With Docker, use `docker compose down -v` instead.

## Deploy a public demo on Render

The repository includes a [Render](https://render.com) Blueprint (`render.yaml`) and a
`Dockerfile`. They create a web service and a PostgreSQL database under your Render account,
load the fictional demo wards, and reload them every day at 09:00 UTC.

1. Sign in to Render and connect your GitHub account, with access to this repository.
2. Choose **New**, then **Blueprint**. Pick this repository and the branch to deploy.
3. Set **Blueprint Path** to `examples/ward-leadership-planner/render.yaml`.
4. Review the service and database, then choose **Apply**. The first build takes several minutes.
5. Open the service's `onrender.com` address. The sign-in page lists the demo accounts.

What it sets up:

- The web service builds the `Dockerfile` and runs `ward-planner start`. That creates the
  restricted `wlp_app` role (Render generates its password), applies migrations, and loads the
  demo when the database is empty. The server refuses to start if its connection could bypass
  row-level security.
- The database accepts connections only from inside Render (`ipAllowList: []`).
- Cookies are marked `Secure`, since Render serves the app over HTTPS.

Things to know:

- On Render's free plan, the web service sleeps after a while without visitors, so the first
  visit after a quiet spell can take about a minute. If it slept through 09:00 UTC, it reloads
  the demo when it wakes, once the data is more than a day old. The free database expires after
  30 days; Render's paid plans don't.
- Sign-ins are limited per account (10 failures in 15 minutes) and for the whole server
  (`WLP_LOGIN_BUDGET_PER_MINUTE`, default 60), so guessing across many accounts is slowed too.
  Under heavy guessing, real visitors may briefly be asked to try again. Limits by client address
  are not used, because Render's proxy stands in front of the app. Both limits are kept in
  memory by each server process, so they reset on restart, and with several instances each has
  its own budget.
- The demo password is public, so anyone can change the demo wards until the next reset. Don't
  store real member information in a demo deployment.
- For real use, set `WLP_DEMO_MODE` to `false` before the first deploy (so no demo wards are
  loaded) and use a paid database plan with backups.

## Verify

The integration tests need the local database running and `.env` in place (see "Start it"). Each
test creates and drops its own database, so they don't touch your demo data.

```bash
cargo fmt --check
```

```bash
cargo clippy --all-targets -- -D warnings
```

```bash
cargo test
```

```bash
cargo build --release
```

The release binary is `target/release/ward-planner`. Run it from this folder so it finds `.env`.

The tests cover:

- **Permissions** (`tests/it/permissions.rs`): the role matrix, isolation between wards over
  HTTP and directly in the database, administrators not seeing calling details, CSRF.
- **Workflow transitions** (`tests/it/workflow.rs`): a sustaining confirmed twice, concurrently
  and on retry, gives one event and one next action. They also cover the clerk queue states,
  defer, resume and cancel, stale pages, and disabled steps.
- **Programs** (`tests/it/programs.rs`): copying last Sunday, two editors getting a conflict,
  reordering, and the conducting view changing nothing until something is confirmed.
- **Access** (`tests/it/access.rs`): a released leader's open session losing access while the
  successor sees the role's work, single-use invitations bound to their recipient,
  self-grant and last-administrator protection, and the sign-in limits.

## How it is built

- One Rust binary: [axum](https://github.com/tokio-rs/axum) for HTTP, server-rendered HTML with
  [maud](https://maud.lambda.xyz), and PostgreSQL through `tokio-postgres`.
- Pages work without JavaScript. A tiny script (`static/app.js`) only shows a busy state and
  blocks accidental double submits; the server is idempotent either way.
- The schema and its row-level security policies are plain SQL in `migrations/`.
- `src/domain/` holds the program-copy and workflow rules as pure functions with unit tests;
  `src/web/` holds the pages.
