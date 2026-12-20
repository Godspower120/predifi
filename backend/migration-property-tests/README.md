# Migration property tests

Deterministic upgrade tests for the backend SQL migrations. Every supported
prior-release schema is reproduced from `backend/migration-property-tests/baselines/`, seeded
with generated data, upgraded with the remaining migrations, and compared with a
fresh full apply.

## What a run proves

For each baseline in `baselines/manifest.json`:

- the baseline dump matches the migrations it claims to represent;
- upgrading it reaches exactly the same schema as a fresh apply of every
  migration (columns and defaults, indexes, constraints, triggers, functions,
  sequences);
- every index is valid (`pg_index.indisvalid`);
- seeded `pools`, `predictions`, and `referrals` rows survive unchanged,
  comparing amounts as `NUMERIC(32, 7)`;
- `referrer_stats`, `user_stats`, `user_pool_stats`, and `user_outcomes` agree
  with the rows they aggregate;
- two runs with the same dataset produce the same schema and the same data.

The property suite generates datasets that include empty tables, zero and
maximum amounts, `BIGINT`/`NUMERIC(32, 7)` boundaries, seven-decimal values, and
mixed pool states, so value-dependent migration bugs fail the build.

## Prerequisites

- PostgreSQL 13 or newer, reachable through `DATABASE_URL`.
- A role that can create and drop databases (the harness creates one scratch
  database per upgrade).
- `DATABASE_URL` must point at a maintenance database such as `postgres`; the
  harness replaces the database name for each scratch database.

```bash
export DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/postgres
```

## Run

```bash
cargo test --manifest-path backend/migration-property-tests/Cargo.toml
```

Useful subsets:

```bash
cargo test --manifest-path backend/migration-property-tests/Cargo.toml --test baselines
cargo test --manifest-path backend/migration-property-tests/Cargo.toml --test properties
```

## Why migrations are executed as raw SQL

The repository has duplicate `004_`, `009_`, and `011_` version prefixes. The
sqlx migrator keys applied migrations on the integer version and therefore fails
on an empty database when it reaches the second file of a group (documented in
[`backend/migrations/README.md`](../migrations/README.md)). Release upgrades run
the SQL files themselves, so this harness applies them directly in lexicographic
filename order and validates the resulting schema.

## Layout

```text
backend/
├── migrations/
│   └── *.sql                  # forward migrations
└── migration-property-tests/
    ├── baselines/
    │   ├── manifest.json      # supported releases and their migration lists
    │   ├── v0.1.0.sql         # schema-only dump of the v0.1.0 release
    │   ├── v0.2.0.sql
    │   └── v0.3.0.sql
    ├── src/lib.rs             # database helpers, fingerprints, invariants
    ├── tests/baselines.rs     # deterministic baseline/upgrade checks
    ├── tests/properties.rs    # proptest-driven upgrade checks
    └── tests/support/mod.rs   # dataset strategies
```

## Adding a release baseline

1. Create a database and apply exactly the migrations that release shipped.
2. Dump the schema:

   ```bash
   pg_dump --schema-only --no-owner --no-privileges --no-comments \
     --no-tablespaces <database> > backend/migration-property-tests/baselines/v<release>.sql
   ```

3. Add the release to `backend/migration-property-tests/baselines/manifest.json`: dump
   filename, the migration files it already contains (in application order), and
   whether amounts are stored as `NUMERIC(32, 7)` (`numeric_amounts`) or `BIGINT`.
4. Run the suite. A dump that does not match its declared migrations fails
   immediately.
