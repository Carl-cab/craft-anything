#!/usr/bin/env bash
# Runs a private PostgreSQL cluster for local development: no Docker, account or credentials
# beyond the fixed local-only passwords below. Data lives in .dev/pg (gitignored).
#
#   scripts/dev-db.sh start    create the cluster on first use, then start it
#   scripts/dev-db.sh stop     stop it
#   scripts/dev-db.sh status   show whether it is running
#   scripts/dev-db.sh destroy  stop it and delete .dev/pg
set -euo pipefail
cd "$(dirname "$0")/.."

PORT="${WLP_PG_PORT:-54329}"
DATA="${WLP_PG_DATA:-$PWD/.dev/pg}"
OWNER_PW="${WLP_OWNER_PASSWORD:-wlp_owner_dev}"
APP_PW="${WLP_APP_PASSWORD:-wlp_app_dev}"

find_bin() {
  if [ -n "${PG_BIN:-}" ]; then echo "$PG_BIN"; return; fi
  if command -v pg_config >/dev/null 2>&1 && [ -x "$(pg_config --bindir)/initdb" ]; then
    pg_config --bindir; return
  fi
  for d in /usr/lib/postgresql/*/bin /opt/homebrew/opt/postgresql@*/bin /usr/local/opt/postgresql@*/bin; do
    if [ -x "$d/initdb" ]; then echo "$d"; return; fi
  done
  if command -v initdb >/dev/null 2>&1; then dirname "$(command -v initdb)"; return; fi
  echo "PostgreSQL 15 or later was not found. Install it, set PG_BIN, or use docker compose up -d." >&2
  exit 1
}
BIN="$(find_bin)"
MAJOR="$("$BIN/postgres" --version | grep -oE '[0-9]+' | head -1)"
if [ "${MAJOR:-0}" -lt 15 ]; then
  echo "PostgreSQL $MAJOR is too old: the schema needs 15 or later. Install a newer version, set PG_BIN, or use docker compose up -d." >&2
  exit 1
fi

init() {
  [ -f "$DATA/PG_VERSION" ] && return
  mkdir -p "$DATA"
  "$BIN/initdb" -D "$DATA" -U postgres --auth=trust --encoding=UTF8 --no-locale >/dev/null
  echo "Created a local cluster in $DATA"
  FRESH=1
}

start() {
  init
  if "$BIN/pg_ctl" -D "$DATA" status >/dev/null 2>&1; then
    echo "Already running on port $PORT"
  else
    "$BIN/pg_ctl" -D "$DATA" -l "$DATA/server.log" -o "-p $PORT -k /tmp -c listen_addresses=127.0.0.1" -w start >/dev/null
    echo "Started PostgreSQL on 127.0.0.1:$PORT"
  fi
  if [ "${FRESH:-0}" = 1 ]; then
    "$BIN/psql" -h 127.0.0.1 -p "$PORT" -U postgres -d postgres -v ON_ERROR_STOP=1 -q <<SQL
create role wlp_owner login password '$OWNER_PW' createdb;
create role wlp_app login password '$APP_PW' nosuperuser nobypassrls nocreatedb nocreaterole;
create database ward_planner owner wlp_owner;
SQL
    echo "Created roles wlp_owner and wlp_app and database ward_planner"
  fi
}

case "${1:-start}" in
  start) start ;;
  stop) "$BIN/pg_ctl" -D "$DATA" -m fast stop ;;
  status) "$BIN/pg_ctl" -D "$DATA" status ;;
  destroy)
    "$BIN/pg_ctl" -D "$DATA" -m fast stop >/dev/null 2>&1 || true
    rm -rf "$DATA"
    echo "Deleted $DATA" ;;
  *) echo "usage: $0 start|stop|status|destroy" >&2; exit 2 ;;
esac
