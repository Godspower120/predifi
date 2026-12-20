//! Deterministic property-test harness for the PrediFi SQL migrations.
//!
//! The suite in `tests/` reproduces each supported prior-release schema from
//! `backend/migration-property-tests/baselines/`, seeds it with a generated dataset, applies
//! every remaining migration, and asserts that:
//!
//! - the upgraded schema is identical to a fresh apply of all migrations;
//! - every index is valid and every constraint survives;
//! - `pools`, `predictions`, and `referrals` rows are preserved;
//! - derived tables (`referrer_stats`, `user_stats`, `user_pool_stats`,
//!   `user_outcomes`) agree with the source rows;
//! - the same seed always produces the same dataset and the same result.
//!
//! Migration files are executed directly, in lexicographic filename order,
//! rather than through `sqlx::migrate!`. That is deliberate: the repository has
//! duplicate `004_` and `009_` version prefixes, which make the sqlx migrator
//! fail on an empty database (documented in `backend/migrations/README.md`).
//! This harness validates the SQL itself, which is what a release upgrade runs.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};

/// One migration file, loaded from `backend/migrations`.
#[derive(Clone, Debug)]
pub struct MigrationFile {
    pub name: String,
    pub sql: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Baseline {
    pub release: String,
    pub schema: String,
    pub numeric_amounts: bool,
    pub migrations: Vec<String>,
}

#[derive(Deserialize)]
struct Manifest {
    baselines: Vec<Baseline>,
}

pub fn backend_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate lives under backend/")
        .to_path_buf()
}

pub fn migrations_dir() -> PathBuf {
    backend_dir().join("migrations")
}

pub fn baselines_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("baselines")
}

impl Baseline {
    pub fn schema_path(&self) -> PathBuf {
        baselines_dir().join(&self.schema)
    }

    /// Migration files that a database at this baseline still needs.
    pub fn remaining(&self, all: &[MigrationFile]) -> Vec<MigrationFile> {
        all.iter()
            .filter(|migration| !self.migrations.iter().any(|name| name == &migration.name))
            .cloned()
            .collect()
    }

    /// Migration files already represented by the baseline schema.
    pub fn applied<'a>(&self, all: &'a [MigrationFile]) -> Vec<&'a MigrationFile> {
        all.iter()
            .filter(|migration| self.migrations.iter().any(|name| name == &migration.name))
            .collect()
    }
}

/// All migrations in the deterministic order this harness applies them.
///
/// Sorting by filename keeps the duplicate `004_`/`009_`/`011_` prefixes in a
/// stable order across machines instead of relying on filesystem iteration.
pub fn migration_files() -> Vec<MigrationFile> {
    let mut names: Vec<String> = std::fs::read_dir(migrations_dir())
        .expect("read migrations directory")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".sql"))
        .collect();
    names.sort();

    names
        .into_iter()
        .map(|name| {
            let sql = std::fs::read_to_string(migrations_dir().join(&name))
                .unwrap_or_else(|error| panic!("read {name}: {error}"));
            MigrationFile { name, sql }
        })
        .collect()
}

pub fn baselines() -> Vec<Baseline> {
    let manifest: Manifest = serde_json::from_str(
        &std::fs::read_to_string(baselines_dir().join("manifest.json"))
            .expect("read baselines/manifest.json"),
    )
    .expect("parse baselines/manifest.json");
    manifest.baselines
}

/// Strips psql meta-commands from a `pg_dump` output so it can be sent through
/// the simple query protocol.
///
/// `pg_dump` also pins `search_path` to an empty value; dropping that line keeps
/// deparsed defaults and foreign keys unqualified, which is how they appear
/// when migrations are applied directly.
pub fn sanitize_dump(sql: &str) -> String {
    sql.lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with('\\')
                && !trimmed.starts_with("SET transaction_timeout")
                && !trimmed.contains("set_config('search_path'")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

static DATABASE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn admin_url() -> String {
    std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:5432/postgres".to_string())
}

fn url_for_database(database: &str) -> String {
    let base = admin_url();
    let (prefix, suffix) = match base.rfind('/') {
        Some(index) => (&base[..index], &base[index..]),
        None => (base.as_str(), ""),
    };
    let query = suffix.find('?').map(|index| &suffix[index..]).unwrap_or("");
    format!("{prefix}/{database}{query}")
}

/// A scratch database that is dropped when [`Database::cleanup`] runs.
pub struct Database {
    pub name: String,
    pub pool: PgPool,
    admin: PgPool,
}

impl Database {
    pub async fn cleanup(self) {
        self.pool.close().await;
        let sql = format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.name);
        let _ = sqlx::query(&sql).execute(&self.admin).await;
    }
}

pub async fn admin_pool() -> PgPool {
    PgPoolOptions::new()
        .max_connections(4)
        .connect(&admin_url())
        .await
        .unwrap_or_else(|error| {
            panic!(
                "connect to {}. Set DATABASE_URL to a Postgres superuser database. Error: {error}",
                admin_url()
            )
        })
}

pub async fn create_database(admin: &PgPool, label: &str) -> Database {
    let sequence = DATABASE_COUNTER.fetch_add(1, Ordering::SeqCst);
    let name = format!(
        "predifi_prop_{}_{}_{}",
        std::process::id(),
        sequence,
        label.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
    );
    let drop_sql = format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)");
    let _ = sqlx::query(&drop_sql).execute(admin).await;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(admin)
        .await
        .unwrap_or_else(|error| panic!("create {name}: {error}"));

    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url_for_database(&name))
        .await
        .unwrap_or_else(|error| panic!("connect to {name}: {error}"));

    Database {
        name,
        pool,
        admin: admin.clone(),
    }
}

/// Executes one migration or baseline dump (multiple statements allowed).
pub async fn apply_sql(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sql).execute(pool).await?;
    Ok(())
}

pub async fn apply_all(pool: &PgPool, migrations: &[MigrationFile]) {
    for migration in migrations {
        apply_sql(pool, &migration.sql)
            .await
            .unwrap_or_else(|error| panic!("apply {}: {error}", migration.name));
    }
}

/// Schema-only view used to compare an upgraded database with a fresh one.
pub async fn schema_description(pool: &PgPool) -> String {
    let mut out = String::new();

    let columns: Vec<(String, String, String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT table_name, column_name, data_type, udt_name, is_nullable, column_default
         FROM information_schema.columns
         WHERE table_schema = 'public'
         ORDER BY table_name, ordinal_position",
    )
    .fetch_all(pool)
    .await
    .expect("query columns");
    for (table, column, data_type, udt, nullable, default) in columns {
        writeln!(
            out,
            "column {table}.{column} {data_type}/{udt} null={nullable} default={}",
            default.unwrap_or_default().replace("public.", "")
        )
        .expect("write");
    }

    let indexes: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT tablename, indexname, indexdef
         FROM pg_indexes WHERE schemaname = 'public'
         ORDER BY tablename, indexname",
    )
    .fetch_all(pool)
    .await
    .expect("query indexes");
    for (table, name, definition) in indexes {
        writeln!(out, "index {table}.{name} {definition}").expect("write");
    }

    let constraints: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT c.relname, con.conname, con.contype::text, pg_get_constraintdef(con.oid)
         FROM pg_constraint con
         JOIN pg_class c ON c.oid = con.conrelid
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public'
         ORDER BY c.relname, con.conname",
    )
    .fetch_all(pool)
    .await
    .expect("query constraints");
    for (table, name, kind, definition) in constraints {
        writeln!(
            out,
            "constraint {table}.{name} {kind} {}",
            normalize_definition(&definition)
        )
        .expect("write");
    }

    let triggers: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT event_object_table, trigger_name, action_timing, event_manipulation,
                action_statement
         FROM information_schema.triggers
         WHERE trigger_schema = 'public'
         ORDER BY event_object_table, trigger_name, event_manipulation",
    )
    .fetch_all(pool)
    .await
    .expect("query triggers");
    for (table, name, timing, event, statement) in triggers {
        writeln!(out, "trigger {table}.{name} {timing} {event} {statement}").expect("write");
    }

    let functions: Vec<(String, String)> = sqlx::query_as(
        "SELECT p.proname, pg_get_functiondef(p.oid)
         FROM pg_proc p
         JOIN pg_namespace n ON n.oid = p.pronamespace
         WHERE n.nspname = 'public'
         ORDER BY p.proname, pg_get_functiondef(p.oid)",
    )
    .fetch_all(pool)
    .await
    .expect("query functions");
    for (name, definition) in functions {
        writeln!(out, "function {name}\n{definition}").expect("write");
    }

    let sequences: Vec<(String, String)> = sqlx::query_as(
        "SELECT sequence_name, data_type
         FROM information_schema.sequences
         WHERE sequence_schema = 'public'
         ORDER BY sequence_name",
    )
    .fetch_all(pool)
    .await
    .expect("query sequences");
    for (name, data_type) in sequences {
        writeln!(out, "sequence {name} {data_type}").expect("write");
    }

    out
}

/// Stable hash of [`schema_description`].
pub async fn schema_fingerprint(pool: &PgPool) -> String {
    let description = schema_description(pool).await;
    format!("{:016x}", fnv1a(description.as_bytes()))
}

/// Normalises a constraint definition so equivalent spellings of the same
/// constraint compare equal.
///
/// `pg_get_constraintdef` preserves how the expression was written, so a
/// `CHECK (state IN (...))` created directly and the same constraint restored
/// from `pg_dump` deparse differently. Removing whitespace, parentheses, and
/// redundant text casts collapses both spellings without hiding a change in
/// columns, referenced tables, or the values being compared.
fn normalize_definition(definition: &str) -> String {
    let compact: String = definition
        .chars()
        .filter(|character| !character.is_whitespace() && *character != '(' && *character != ')')
        .collect();
    compact
        .replace("public.", "")
        .replace("::charactervarying", "")
        .replace("::text[]", "")
        .replace("::text", "")
        .replace("::bpchar", "")
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Number of indexes in the public schema that Postgres marks invalid.
pub async fn invalid_index_count(pool: &PgPool) -> i64 {
    let row = sqlx::query(
        "SELECT count(*)::bigint AS invalid
         FROM pg_index i
         JOIN pg_class c ON c.oid = i.indexrelid
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND NOT i.indisvalid",
    )
    .fetch_one(pool)
    .await
    .expect("query invalid indexes");
    row.get("invalid")
}

pub async fn index_count(pool: &PgPool) -> i64 {
    let row = sqlx::query(
        "SELECT count(*)::bigint AS total
         FROM pg_indexes WHERE schemaname = 'public'",
    )
    .fetch_one(pool)
    .await
    .expect("query index count");
    row.get("total")
}

// ── Dataset ─────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolRow {
    pub pool_id: i64,
    pub name: String,
    pub category: String,
    pub total_stake: String,
    pub end_time: i64,
    pub state: String,
    pub creator: String,
    pub token: String,
    pub result: Option<String>,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PredictionRow {
    pub id: i64,
    pub pool_id: i64,
    pub user_address: String,
    pub outcome: i32,
    pub amount: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferralRow {
    pub id: i64,
    pub referrer: String,
    pub user_address: String,
    pub pool_id: i64,
    pub amount: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dataset {
    pub pools: Vec<PoolRow>,
    pub predictions: Vec<PredictionRow>,
    pub referrals: Vec<ReferralRow>,
}

impl Dataset {
    /// Deterministic summary used to prove that a seed reproduces its dataset.
    pub fn fingerprint(&self) -> String {
        let mut out = String::new();
        for pool in &self.pools {
            writeln!(
                out,
                "p{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
                pool.pool_id,
                pool.name,
                pool.category,
                pool.total_stake,
                pool.end_time,
                pool.state,
                pool.creator,
                pool.token,
                pool.result.clone().unwrap_or_default(),
                pool.created_at
            )
            .expect("write");
        }
        for prediction in &self.predictions {
            writeln!(
                out,
                "r{}|{}|{}|{}|{}|{}",
                prediction.id,
                prediction.pool_id,
                prediction.user_address,
                prediction.outcome,
                prediction.amount,
                prediction.created_at
            )
            .expect("write");
        }
        for referral in &self.referrals {
            writeln!(
                out,
                "f{}|{}|{}|{}|{}|{}",
                referral.id,
                referral.referrer,
                referral.user_address,
                referral.pool_id,
                referral.amount,
                referral.created_at
            )
            .expect("write");
        }
        format!("{:016x}", fnv1a(out.as_bytes()))
    }
}

pub async fn seed(pool: &PgPool, dataset: &Dataset) {
    let mut transaction = pool.begin().await.expect("begin seed transaction");
    for row in &dataset.pools {
        sqlx::query(
            "INSERT INTO pools
                 (pool_id, name, category, total_stake, end_time, state, creator, token,
                  result, created_at)
             VALUES ($1, $2, $3, $4::numeric, to_timestamp($5), $6, $7, $8, $9, to_timestamp($10))",
        )
        .bind(row.pool_id)
        .bind(&row.name)
        .bind(&row.category)
        .bind(&row.total_stake)
        .bind(row.end_time)
        .bind(&row.state)
        .bind(&row.creator)
        .bind(&row.token)
        .bind(&row.result)
        .bind(row.created_at)
        .execute(&mut *transaction)
        .await
        .expect("insert pool");
    }
    for row in &dataset.predictions {
        sqlx::query(
            "INSERT INTO predictions
                 (id, pool_id, user_address, outcome, amount, created_at)
             VALUES ($1, $2, $3, $4, $5::numeric, to_timestamp($6))",
        )
        .bind(row.id)
        .bind(row.pool_id)
        .bind(&row.user_address)
        .bind(row.outcome)
        .bind(&row.amount)
        .bind(row.created_at)
        .execute(&mut *transaction)
        .await
        .expect("insert prediction");
    }
    for row in &dataset.referrals {
        sqlx::query(
            "INSERT INTO referrals
                 (id, referrer, user_address, pool_id, amount, created_at)
             VALUES ($1, $2, $3, $4, $5::numeric, to_timestamp($6))",
        )
        .bind(row.id)
        .bind(&row.referrer)
        .bind(&row.user_address)
        .bind(row.pool_id)
        .bind(&row.amount)
        .bind(row.created_at)
        .execute(&mut *transaction)
        .await
        .expect("insert referral");
    }
    transaction.commit().await.expect("commit seed");
}

/// Row-level fingerprints of the tables that migrations must not lose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataFingerprint {
    pub pools: (i64, String),
    pub predictions: (i64, String),
    pub referrals: (i64, String),
}

pub async fn data_fingerprint(pool: &PgPool) -> DataFingerprint {
    DataFingerprint {
        pools: table_fingerprint(
            pool,
            "SELECT count(*)::bigint AS rows,
                    coalesce(md5(string_agg(
                        pool_id::text || ':' || name || ':' || category || ':' ||
                        total_stake::numeric(32, 7)::text || ':' ||
                        extract(epoch FROM end_time)::bigint::text || ':' || state || ':' ||
                        creator || ':' || token || ':' || coalesce(result, '<null>') || ':' ||
                        extract(epoch FROM created_at)::bigint::text,
                        '|' ORDER BY pool_id)), '') AS digest
             FROM pools",
        )
        .await,
        predictions: table_fingerprint(
            pool,
            "SELECT count(*)::bigint AS rows,
                    coalesce(md5(string_agg(
                        id::text || ':' || pool_id::text || ':' || user_address || ':' ||
                        outcome::text || ':' || amount::numeric(32, 7)::text || ':' ||
                        extract(epoch FROM created_at)::bigint::text,
                        '|' ORDER BY id)), '') AS digest
             FROM predictions",
        )
        .await,
        referrals: table_fingerprint(
            pool,
            "SELECT count(*)::bigint AS rows,
                    coalesce(md5(string_agg(
                        id::text || ':' || referrer || ':' || user_address || ':' ||
                        pool_id::text || ':' || amount::numeric(32, 7)::text || ':' ||
                        extract(epoch FROM created_at)::bigint::text,
                        '|' ORDER BY id)), '') AS digest
             FROM referrals",
        )
        .await,
    }
}

async fn table_fingerprint(pool: &PgPool, sql: &str) -> (i64, String) {
    let row = sqlx::query(sql)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("fingerprint query failed: {error}"));
    (row.get("rows"), row.get("digest"))
}

/// Checks that every derived aggregate agrees with the source rows.
///
/// Returns a list of human-readable violations so a failure shows which
/// invariant broke rather than only a mismatched number.
pub async fn derived_table_violations(pool: &PgPool) -> Vec<String> {
    let mut violations = Vec::new();

    let referrer_stats: Vec<(String,)> = sqlx::query_as(
        "SELECT s.referrer
         FROM referrer_stats s
         FULL OUTER JOIN (
             SELECT referrer,
                    sum(amount)::numeric(32, 7) AS total_volume,
                    count(DISTINCT user_address) AS unique_users
             FROM referrals GROUP BY referrer
         ) r ON r.referrer = s.referrer
         WHERE coalesce(s.total_volume, 0) <> coalesce(r.total_volume, 0)
            OR coalesce(s.unique_users, 0) <> coalesce(r.unique_users, 0)
            OR (s.referrer IS NULL) <> (r.referrer IS NULL)",
    )
    .fetch_all(pool)
    .await
    .expect("query referrer_stats");
    for (referrer,) in referrer_stats {
        violations.push(format!("referrer_stats disagrees for referrer {referrer}"));
    }

    let user_stats: Vec<(String,)> = sqlx::query_as(
        "SELECT s.user_address
         FROM user_stats s
         FULL OUTER JOIN (
             SELECT user_address,
                    sum(amount)::numeric(32, 7) AS total_volume,
                    count(*)::bigint AS prediction_count
             FROM predictions GROUP BY user_address
         ) p ON p.user_address = s.user_address
         WHERE coalesce(s.total_volume, 0) <> coalesce(p.total_volume, 0)
            OR coalesce(s.prediction_count, 0) <> coalesce(p.prediction_count, 0)
            OR (s.user_address IS NULL) <> (p.user_address IS NULL)",
    )
    .fetch_all(pool)
    .await
    .expect("query user_stats");
    for (user,) in user_stats {
        violations.push(format!("user_stats disagrees for user {user}"));
    }

    let user_pool_stats: Vec<(String, i64)> = sqlx::query_as(
        "SELECT s.user_address, s.pool_id
         FROM user_pool_stats s
         FULL OUTER JOIN (
             SELECT user_address, pool_id,
                    sum(amount)::numeric(32, 7) AS stake_amount,
                    count(*)::bigint AS prediction_count
             FROM predictions GROUP BY user_address, pool_id
         ) p ON p.user_address = s.user_address AND p.pool_id = s.pool_id
         WHERE coalesce(s.stake_amount, 0) <> coalesce(p.stake_amount, 0)
            OR coalesce(s.prediction_count, 0) <> coalesce(p.prediction_count, 0)
            OR (s.user_address IS NULL) <> (p.user_address IS NULL)",
    )
    .fetch_all(pool)
    .await
    .expect("query user_pool_stats");
    for (user, pool_id) in user_pool_stats {
        violations.push(format!(
            "user_pool_stats disagrees for user {user} pool {pool_id}"
        ));
    }

    let user_outcomes: Vec<(String, i64, i32)> = sqlx::query_as(
        "SELECT s.user_address, s.pool_id, s.outcome
         FROM user_outcomes s
         FULL OUTER JOIN (
             SELECT user_address, pool_id, outcome, count(*)::bigint AS stake_count
             FROM predictions GROUP BY user_address, pool_id, outcome
         ) p ON p.user_address = s.user_address
            AND p.pool_id = s.pool_id
            AND p.outcome = s.outcome
         WHERE coalesce(s.stake_count, 0) <> coalesce(p.stake_count, 0)
            OR (s.user_address IS NULL) <> (p.user_address IS NULL)",
    )
    .fetch_all(pool)
    .await
    .expect("query user_outcomes");
    for (user, pool_id, outcome) in user_outcomes {
        violations.push(format!(
            "user_outcomes disagrees for user {user} pool {pool_id} outcome {outcome}"
        ));
    }

    violations
}

/// Names of tables that exist in the public schema.
pub async fn tables(pool: &PgPool) -> BTreeSet<String> {
    sqlx::query("SELECT tablename FROM pg_tables WHERE schemaname = 'public'")
        .fetch_all(pool)
        .await
        .expect("query tables")
        .into_iter()
        .map(|row| row.get("tablename"))
        .collect()
}
