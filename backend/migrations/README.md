# Database migrations

This directory holds the SQL migrations for the PrediFi backend's PostgreSQL
schema, run via [`sqlx migrate`](https://docs.rs/sqlx/latest/sqlx/migrate/index.html).
They are also embedded at compile time via `sqlx::migrate!("./migrations")`
and applied automatically by the server on startup, the `predifi-seed` binary,
and the integration test suite (`src/db_integration_tests.rs`).

## Naming convention

Each file is named:

```text
<NNN>_<description>.sql
```

- `<NNN>` is a zero-padded, monotonically increasing integer prefix (`001`,
  `002`, `003`, ...). sqlx parses the leading digits before the first `_` as
  the migration's numeric version and applies migrations in ascending version
  order.
- `<description>` is a short, snake_case summary of what the migration does.
- Migrations in this project are plain "up" scripts (no separate `.down.sql`
  file). Detailed rollback SQL scripts and forward-fix recovery procedures for
  each migration are documented in the [Migration Deployment Guide](../../docs/MIGRATION_DEPLOYMENT_GUIDE.md)
  and programmatically accessible via `predifi_backend::migration_checks::get_known_migration_catalog()`.

When adding a new migration, use the **next unused integer**, run
`sqlx migrate add <description>` (or create the file by hand) inside this
directory, and never reuse or renumber a prefix that already exists — see
[Duplicate prefixes](#duplicate-004-009-and-011-prefixes-do-not-rename) below.
The next available prefix after `027_participation_statistics.sql`
is **`028_`**.

## Rollback-safe sequencing (required for new migrations)

Every migration after `013` must follow the
[expand–migrate–contract policy](../../docs/migrations/expand-migrate-contract.md)
so the previous application release keeps working after the migration runs.
Start each new file with:

```sql
-- migration-phase: expand
-- compatible-app-versions: previous and current release; <why>
```

(`migration-phase` is one of `expand`, `migrate`, or `contract`.)

Drops, renames, type changes, `SET NOT NULL`, and data deletion are only
allowed in a `contract` migration that names its expand
(`-- contracts: <file>.sql`, already merged) and an approved recovery plan
(`-- recovery-plan: docs/migrations/recovery/<file>.md`). CI
(`.github/workflows/migration-safety.yml`) enforces this and tests that the
previous release's SQL still prepares against the new schema.

## Applying migrations locally

1. Make sure PostgreSQL is running and reachable (see the backend's main
   [README](../README.md#environment-configuration) for `DATABASE_URL`/
   `PREDIFI_DATABASE_URL` defaults).
2. Install the sqlx CLI once, if you don't already have it:

   ```bash
   cargo install sqlx-cli --no-default-features --features postgres,rustls
   ```

3. From the `backend/` directory, apply all pending migrations:

   ```bash
   cd backend
   DATABASE_URL=postgres://postgres:postgres@localhost:5432/predifi \
     sqlx migrate run --source ./migrations
   ```

   Use the same connection string as your `PREDIFI_DATABASE_URL` — sqlx-cli
   reads the plain `DATABASE_URL` variable, not the `PREDIFI_`-prefixed one
   the application itself uses.

The server, the `predifi-seed` binary, and the integration tests all call
`sqlx::migrate!("./migrations").run(&pool)` automatically before doing
anything else, so you normally don't need to run `sqlx migrate run` by hand —
**except** that, as of this writing, running the full migrator against a
truly empty/brand-new database currently fails outright with a duplicate-key
error, because of the duplicate version prefixes described below. See
[Duplicate prefixes](#duplicate-004-009-and-011-prefixes-do-not-rename) for
details before assuming a fresh `sqlx migrate run` (or a fresh
`predifi-seed` run, or the server's own startup migration) will succeed
against a database that has never had any migrations applied to it.

## Migration files & safety classification

For full deployment guidelines, rollback SQL scripts, and interrupted migration recovery procedures, see the [Migration Deployment Guide](../../docs/MIGRATION_DEPLOYMENT_GUIDE.md).

| File | Adds | Lock Level | Data Impact | Safe Online? |
| :--- | :--- | :--- | :--- | :---: |
| `001_create_referrals.sql` | `referrals` table indexing on-chain referral events (a user who staked via a referrer link). | `AccessExclusive` | `MetadataOnly` | **Yes** |
| `002_create_pools.sql` | `pools` table indexing on-chain prediction pool data from the Stellar/Soroban contract. | `AccessExclusive` | `MetadataOnly` | **Yes** |
| `003_create_predictions.sql` | `predictions` table indexing individual user stakes on a pool outcome. | `AccessExclusive` | `MetadataOnly` | **Yes** |
| `004_creator_incentives_templates_and_indexes.sql` | Creator incentive columns + `creator_stats` on pools (#1366), pool templates for recurring markets (#1368), and extra lookup/sort indexes (#1369/#1370). | `Share` | `IndexBuild` | **No** on large tables |
| `004_enhance_schema_precision.sql` | Converts stake/amount columns to `NUMERIC(32, 7)`, adds `contract_id` to `pools`, creates a `stats` table, and adds performance indexes (#706). | `AccessExclusive` | `FullTableRewrite` | **No** (maint window) |
| `005_add_index_pools_created_at.sql` | Index on `pools.created_at` to speed up sorting by creation time. | `Share` | `IndexBuild` | **No** on high-write |
| `006_optimize_user_address_indexes.sql` | Indexes on user-address columns for prediction-history and referral lookups. | `Share` | `IndexBuild` | **No** on large tables |
| `007_optimize_pool_id_indexes.sql` | Indexes on `pool_id` columns for referral earnings and pool-scoped analytics. | `Share` | `IndexBuild` | **Yes** |
| `008_referrer_stats.sql` | Pre-aggregated `referrer_stats`, maintained by trigger, to avoid full-table scans on referral volume reads. | `AccessExclusive` / `RowExclusive` | `DataBackfill` | **No** on large tables |
| `009_add_predictions_indexes.sql` | Targeted indexes on `predictions` for query patterns not yet covered by an index. | `Share` | `IndexBuild` | **No** on large tables |
| `009_create_user_statistics.sql` | Pre-aggregated `user_statistics` table, maintained by triggers, for user betting volume/winnings/prediction counts. | `AccessExclusive` / `RowExclusive` | `DataBackfill` | **No** on large tables |
| `010_tags_claims_notifications.sql` | Multi-tag support on pools, claim tracking, and a notification system. | `AccessExclusive` / `Share` | `IndexBuild` | **Yes** |
| `011_align_market_filter_indexes.sql` | Composite and partial indexes on `pools` for predictable status, time, creator, and outcome query plans. | `Share` | `IndexBuild` | **Yes** |
| `011_create_listener_checkpoints.sql` | Dedicated listener checkpoints table and app_state compatibility table for atomic cursor persistence. | `AccessExclusive` | `MetadataOnly` | **Yes** |
| `011_create_notification_outbox.sql` | Transactional outbox for notification delivery, with claiming and retry indexes. | `AccessExclusive` | `MetadataOnly` | **Yes** |
| `019_notification_inbox_preferences_push.sql` | Versioned wallet preferences, encrypted browser push subscriptions, cursor inbox index, and separated transactional outboxes. | `Share` | `DataBackfill` | **Yes** |
| `020_governed_category_taxonomy.sql` | Stable category/alias registry and additive `pools.category_id` backfill for historic category labels. | `Share` | `MetadataOnly` / `DataBackfill` | **Yes** |
| `021_market_proposals.sql` | Stores market proposal draft metadata used for bounded duplicate detection and distinction notes. | `Share` | `MetadataOnly` | **Yes** |

The entries above document the migrations applicable to these schema areas.

## Duplicate 004, 009, and 011 prefixes (do not rename)

There are two files each starting with `004_` and `009_`, and three starting
with `011_`:

- `004_creator_incentives_templates_and_indexes.sql` and
  `004_enhance_schema_precision.sql`
- `009_add_predictions_indexes.sql` and `009_create_user_statistics.sql`
- `011_align_market_filter_indexes.sql`, `011_create_listener_checkpoints.sql`,
  and `011_create_notification_outbox.sql`

This happened because the migrations in each group were added independently
(different PRs/issues) without noticing the prefix was already taken.

**These files are intentionally left as-is and must not be renamed.** sqlx
records each applied migration by its parsed integer version in the
`_sqlx_migrations` table, keyed on that version. Any database that has
already run one (or both) of a duplicated pair has that version number
permanently recorded against the exact file content it applied. Renaming a
migration to a new prefix, or editing an already-applied file, changes its
checksum/identity from sqlx's point of view and will make sqlx believe the
migration was never applied (or was tampered with), breaking `sqlx migrate
run` on every existing database — local, staging, and production alike.

**Ordering risk:** sqlx resolves migrations by reading this directory
(`std::fs::read_dir`) and then sorting the results by version number only.
For files that share the same version number, their relative order after that
sort depends on the order the filesystem happened to return them in, which is
not guaranteed by any OS to match alphabetical/lexical filename order — you
cannot assume `004_creator_incentives_templates_and_indexes.sql` runs before or
after `004_enhance_schema_precision.sql` (and likewise for the `009_` and
`011_` groups). Never add a migration that depends on a specific ordering
between two files that share a prefix.

In practice this goes beyond an ordering ambiguity: `_sqlx_migrations` tracks
applied migrations with `version` as its **primary key**, so running the
migrator against a genuinely empty database currently fails outright. Whichever
of the two same-numbered files sqlx applies first succeeds and is recorded
under that version; the second one it reaches then fails with `duplicate key
value violates unique constraint "_sqlx_migrations_pkey"`, since sqlx tries to
insert a second row for a version that's already taken. This was confirmed by
running `sqlx::migrate!("./migrations").run(&pool)` against a brand-new
Postgres database — both the `004_` pair and the `009_` pair hit this. It
means the server, `predifi-seed`, and `sqlx migrate run` can all currently
fail to bootstrap a database that has never had any migrations applied to it
(see [Applying migrations locally](#applying-migrations-locally)). Existing
databases that already have one migration of each pair recorded are
unaffected by this — the failure only shows up on a first run from empty.
Fixing it for real would mean consolidating or renumbering one file in each
pair, which is exactly what would break the checksum/version history on
databases that already ran it — hence this issue being documentation-only.

**Convention going forward:** always use the next unused integer prefix, and
double-check this table (or `ls backend/migrations/`) before naming a new
migration file so prefixes are never reused again. The next migration should
be named `028_<description>.sql`.

## Upgrade compatibility matrix

`backend/migration-property-tests/` reproduces each supported prior-release
schema and verifies the forward upgrade against it. Baselines live in
`../migration-property-tests/baselines/`, one schema-only dump per release plus `manifest.json`, which lists
the migration files each dump already represents.

For every baseline the harness:

- loads the dump into a scratch database and checks it matches the migrations
  named in `manifest.json`, so a stale dump fails the build;
- seeds the database with a generated dataset (`pools`, `predictions`,
  `referrals`) covering empty tables, `BIGINT`/`NUMERIC(32, 7)` boundaries,
  seven-decimal amounts, and mixed pool states;
- applies every migration the baseline is missing, in lexicographic filename
  order;
- asserts the resulting schema is identical to a fresh apply of all migrations
  (columns and defaults, indexes, constraints, triggers, functions, sequences);
- asserts every index is valid (`pg_index.indisvalid`);
- asserts the seeded rows are unchanged by comparing row-level checksums before
  and after, with amounts compared as `NUMERIC(32, 7)`;
- asserts the derived tables (`referrer_stats`, `user_stats`,
  `user_pool_stats`, `user_outcomes`) agree with the source rows;
- runs the upgrade twice and asserts both runs produce the same schema and data.

The property suite runs each generated dataset against every applicable
baseline, so a migration that only breaks on some value shapes (for example a
zero amount or a maximum-scale decimal) fails the build.

Run it with a Postgres superuser connection string:

```bash
DATABASE_URL=postgres://postgres:postgres@localhost:5432/postgres \
  cargo test --manifest-path backend/migration-property-tests/Cargo.toml
```

CI runs the same command in `.github/workflows/migration-property-tests.yml`.

### Adding a release baseline

1. Create a database and apply exactly the migrations that release shipped.
2. Dump the schema:

   ```bash
   pg_dump --schema-only --no-owner --no-privileges --no-comments \
     --no-tablespaces <database> > ../migration-property-tests/baselines/v<release>.sql
   ```

3. Add an entry to `../migration-property-tests/baselines/manifest.json` with the release name, dump
   filename, the applied migration list, and whether amounts are already
   `NUMERIC(32, 7)`.
4. Run the suite; it fails if the dump and the manifest disagree.

### Deployment order across multiple migrations

When an application release spans more than one migration, apply them in
ascending version order and deploy in this sequence:

1. Run the migrations (forward-only) against the target database.
2. Deploy the application release that depends on the new schema.
3. Only after the new release is healthy, remove any compatibility shims for
   the previous schema in a follow-up migration.

Because migrations are forward-only and there is no rollback path, a release
that spans multiple migrations must be validated against every supported
baseline in the matrix before it is promoted.
