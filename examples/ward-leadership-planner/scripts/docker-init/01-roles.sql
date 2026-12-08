-- Run once by the postgres image when its data volume is first created.
-- Local-only passwords, the same ones scripts/dev-db.sh and dev.env.example use.
create role wlp_owner login password 'wlp_owner_dev' createdb;
create role wlp_app login password 'wlp_app_dev' nosuperuser nobypassrls nocreatedb nocreaterole;
create database ward_planner owner wlp_owner;
