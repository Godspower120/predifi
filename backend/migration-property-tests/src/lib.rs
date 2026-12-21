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

// ── Representative data volumes and operational budgets ─────────────────────

/// A named, reproducible data volume used to exercise migrations against
/// realistic table sizes.
///
/// The generator is a pure function of the shape and the seed, so the same
/// volume always produces the same rows and the same fingerprint on every
/// machine. Volumes are intentionally small enough to run in CI while still
/// crossing the thresholds where index builds, backfills, and constraint
/// validation change behaviour (thousands of rows rather than a handful).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeShape {
    pub name: &'static str,
    pub pools: usize,
    pub predictions_per_pool: usize,
    pub referrals_per_pool: usize,
    pub seed: u64,
}

impl VolumeShape {
    /// Small volume for fast smoke runs.
    pub const SMALL: VolumeShape = VolumeShape {
        name: "small",
        pools: 8,
        predictions_per_pool: 4,
        referrals_per_pool: 2,
        seed: 0x5eed_0001,
    };

    /// Representative production-like volume: enough rows that a full table
    /// rewrite or a non-concurrent index build is visible in the budget
    /// proxies, but still bounded for CI.
    pub const REPRESENTATIVE: VolumeShape = VolumeShape {
        name: "representative",
        pools: 64,
        predictions_per_pool: 32,
        referrals_per_pool: 8,
        seed: 0x5eed_0002,
    };

    /// Larger volume used to prove the generators and budget checks scale
    /// without changing their determinism.
    pub const LARGE: VolumeShape = VolumeShape {
        name: "large",
        pools: 128,
        predictions_per_pool: 64,
        referrals_per_pool: 16,
        seed: 0x5eed_0003,
    };

    pub fn total_predictions(&self) -> usize {
        self.pools * self.predictions_per_pool
    }

    pub fn total_referrals(&self) -> usize {
        self.pools * self.referrals_per_pool
    }

    /// Deterministic dataset for this volume.
    pub fn dataset(&self) -> Dataset {
        generate_dataset(self)
    }
}

/// Deterministic xorshift64* generator so the dataset does not depend on the
/// `rand` crate version or platform.
struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { 0x9e37_79b9_7f4a_7c15 } else { seed },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn next_range(&mut self, upper: u64) -> u64 {
        if upper == 0 {
            0
        } else {
            self.next_u64() % upper
        }
    }
}

const CATEGORIES: [&str; 4] = ["sports", "politics", "crypto", "culture"];
const STATES: [&str; 3] = ["active", "resolved", "cancelled"];
const TOKENS: [&str; 2] = ["XLM", "USDC"];

fn hex_address(prefix: &str, value: u64) -> String {
    format!("{prefix}{value:016x}")
}

/// Builds a deterministic dataset for a volume shape.
///
/// Every row is derived from the seed and its index, so regenerating the same
/// shape yields byte-identical rows and the same [`Dataset::fingerprint`].
pub fn generate_dataset(shape: &VolumeShape) -> Dataset {
    let mut rng = DeterministicRng::new(shape.seed);
    let mut dataset = Dataset::default();

    let base_time: i64 = 1_700_000_000;

    for pool_index in 0..shape.pools {
        let pool_id = pool_index as i64 + 1;
        let category = CATEGORIES[pool_index % CATEGORIES.len()];
        let state = STATES[pool_index % STATES.len()];
        let token = TOKENS[pool_index % TOKENS.len()];
        let end_time = base_time + 86_400 * (pool_index as i64 + 1);
        let created_at = base_time + 3_600 * pool_index as i64;
        let result = if state == "resolved" {
            Some(if pool_index % 2 == 0 { "yes" } else { "no" }.to_string())
        } else {
            None
        };

        let mut total_stake: i128 = 0;
        for prediction_index in 0..shape.predictions_per_pool {
            let id = (pool_index * shape.predictions_per_pool + prediction_index) as i64 + 1;
            let user_address = hex_address("G", rng.next_range(1_000_000));
            let outcome = (rng.next_range(2)) as i32;
            let amount_units = 1 + rng.next_range(10_000) as i128;
            total_stake += amount_units;
            dataset.predictions.push(PredictionRow {
                id,
                pool_id,
                user_address,
                outcome,
                amount: format_amount(amount_units),
                created_at: created_at + prediction_index as i64,
            });
        }

        for referral_index in 0..shape.referrals_per_pool {
            let id = (pool_index * shape.referrals_per_pool + referral_index) as i64 + 1;
            let referrer = hex_address("R", rng.next_range(1_000_000));
            let user_address = hex_address("G", rng.next_range(1_000_000));
            let amount_units = 1 + rng.next_range(1_000) as i128;
            dataset.referrals.push(ReferralRow {
                id,
                referrer,
                user_address,
                pool_id,
                amount: format_amount(amount_units),
                created_at: created_at + referral_index as i64,
            });
        }

        dataset.pools.push(PoolRow {
            pool_id,
            name: format!("pool-{pool_id}"),
            category: category.to_string(),
            total_stake: format_amount(total_stake),
            end_time,
            state: state.to_string(),
            creator: hex_address("C", pool_index as u64),
            token: token.to_string(),
            result,
            created_at,
        });
    }

    dataset
}

/// Formats a fixed-point amount with seven decimal places, matching the
/// `numeric(32, 7)` columns used by the migrations.
fn format_amount(units: i128) -> String {
    let whole = units / 10_000_000;
    let fraction = units % 10_000_000;
    format!("{whole}.{fraction:07}")
}

/// Operational budgets a migration must stay within on representative data.
///
/// The values are deliberately conservative proxies rather than absolute
/// guarantees: they catch regressions such as a migration that rewrites a
/// large table, holds an exclusive lock for a long time, or leaves the schema
/// in a state that would stall a replica.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationalBudget {
    /// Maximum wall-clock time a single migration may take, in milliseconds.
    pub max_migration_millis: u128,
    /// Maximum number of exclusive locks a migration may hold at once.
    pub max_exclusive_locks: i64,
    /// Maximum ratio of total relation size to live row data (bloat proxy).
    pub max_bloat_ratio: f64,
    /// Maximum number of invalid indexes left behind.
    pub max_invalid_indexes: i64,
    /// Maximum number of long-running transactions observed during the run.
    pub max_long_transactions: i64,
}

impl OperationalBudget {
    /// Default budget used for representative volumes in CI.
    pub const DEFAULT: OperationalBudget = OperationalBudget {
        max_migration_millis: 60_000,
        max_exclusive_locks: 8,
        max_bloat_ratio: 4.0,
        max_invalid_indexes: 0,
        max_long_transactions: 0,
    };

    /// A deliberately tight budget used to prove violations are detected.
    pub const TIGHT: OperationalBudget = OperationalBudget {
        max_migration_millis: 0,
        max_exclusive_locks: 0,
        max_bloat_ratio: 1.0,
        max_invalid_indexes: 0,
        max_long_transactions: 0,
    };
}

/// Measurements collected while applying migrations to a seeded database.
#[derive(Clone, Debug, PartialEq)]
pub struct MigrationMeasurement {
    pub migration: String,
    pub duration_millis: u128,
    pub exclusive_locks: i64,
    pub bloat_ratio: f64,
    pub invalid_indexes: i64,
    pub long_transactions: i64,
}

/// A budget violation with enough context to identify the offending migration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetViolation {
    pub migration: String,
    pub metric: &'static str,
    pub observed: String,
    pub budget: String,
}

impl std::fmt::Display for BudgetViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} exceeded {} budget: observed {}, budget {}",
            self.migration, self.metric, self.observed, self.budget
        )
    }
}

/// Checks a measurement against a budget and returns every violation.
pub fn check_budget(
    measurement: &MigrationMeasurement,
    budget: &OperationalBudget,
) -> Vec<BudgetViolation> {
    let mut violations = Vec::new();

    if measurement.duration_millis > budget.max_migration_millis {
        violations.push(BudgetViolation {
            migration: measurement.migration.clone(),
            metric: "duration_ms",
            observed: measurement.duration_millis.to_string(),
            budget: budget.max_migration_millis.to_string(),
        });
    }
    if measurement.exclusive_locks > budget.max_exclusive_locks {
        violations.push(BudgetViolation {
            migration: measurement.migration.clone(),
            metric: "exclusive_locks",
            observed: measurement.exclusive_locks.to_string(),
            budget: budget.max_exclusive_locks.to_string(),
        });
    }
    if measurement.bloat_ratio > budget.max_bloat_ratio {
        violations.push(BudgetViolation {
            migration: measurement.migration.clone(),
            metric: "bloat_ratio",
            observed: format!("{:.3}", measurement.bloat_ratio),
            budget: format!("{:.3}", budget.max_bloat_ratio),
        });
    }
    if measurement.invalid_indexes > budget.max_invalid_indexes {
        violations.push(BudgetViolation {
            migration: measurement.migration.clone(),
            metric: "invalid_indexes",
            observed: measurement.invalid_indexes.to_string(),
            budget: budget.max_invalid_indexes.to_string(),
        });
    }
    if measurement.long_transactions > budget.max_long_transactions {
        violations.push(BudgetViolation {
            migration: measurement.migration.clone(),
            metric: "long_transactions",
            observed: measurement.long_transactions.to_string(),
            budget: budget.max_long_transactions.to_string(),
        });
    }

    violations
}

/// Ratio of total relation size to live row data for the public schema.
///
/// This is a disk-bloat proxy: a migration that rewrites tables without
/// reclaiming space, or that leaves dead tuples behind, pushes the ratio up.
pub async fn bloat_ratio(pool: &PgPool) -> f64 {
    let row = sqlx::query(
        "SELECT coalesce(sum(pg_total_relation_size(c.oid)), 0)::bigint AS total,
                coalesce(sum(pg_relation_size(c.oid)), 0)::bigint AS heap
         FROM pg_class c
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND c.relkind = 'r'",
    )
    .fetch_one(pool)
    .await
    .expect("query bloat ratio");
    let total: i64 = row.get("total");
    let heap: i64 = row.get("heap");
    if heap <= 0 {
        1.0
    } else {
        total as f64 / heap as f64
    }
}

/// Number of sessions currently holding an exclusive lock on a public table.
///
/// Used as a lock proxy while a migration runs: a migration that takes an
/// `ACCESS EXCLUSIVE` lock on a large table blocks readers and writers.
pub async fn exclusive_lock_count(pool: &PgPool) -> i64 {
    let row = sqlx::query(
        "SELECT count(*)::bigint AS locks
         FROM pg_locks l
         JOIN pg_class c ON c.oid = l.relation
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public'
           AND l.mode = 'AccessExclusiveLock'
           AND l.granted",
    )
    .fetch_one(pool)
    .await
    .expect("query exclusive locks");
    row.get("locks")
}

/// Number of transactions that have been open longer than the given threshold.
///
/// A long-running transaction is the main source of replica lag during a
/// migration, so this doubles as a replica-lag proxy.
pub async fn long_transaction_count(pool: &PgPool, threshold_seconds: f64) -> i64 {
    let row = sqlx::query(
        "SELECT count(*)::bigint AS long_txns
         FROM pg_stat_activity
         WHERE state <> 'idle'
           AND xact_start IS NOT NULL
           AND extract(epoch FROM (now() - xact_start)) > $1",
    )
    .bind(threshold_seconds)
    .fetch_one(pool)
    .await
    .expect("query long transactions");
    row.get("long_txns")
}

/// Applies migrations one at a time, measuring each against the budget.
///
/// Returns the measurements and any budget violations. The caller decides
/// whether violations should fail the test.
pub async fn apply_with_budget(
    pool: &PgPool,
    migrations: &[MigrationFile],
    budget: &OperationalBudget,
) -> (Vec<MigrationMeasurement>, Vec<BudgetViolation>) {
    let mut measurements = Vec::new();
    let mut violations = Vec::new();

    for migration in migrations {
        let started = std::time::Instant::now();
        apply_sql(pool, &migration.sql)
            .await
            .unwrap_or_else(|error| panic!("apply {}: {error}", migration.name));
        let duration_millis = started.elapsed().as_millis();

        let measurement = MigrationMeasurement {
            migration: migration.name.clone(),
            duration_millis,
            exclusive_locks: exclusive_lock_count(pool).await,
            bloat_ratio: bloat_ratio(pool).await,
            invalid_indexes: invalid_index_count(pool).await,
            long_transactions: long_transaction_count(pool, 0.0).await,
        };
        violations.extend(check_budget(&measurement, budget));
        measurements.push(measurement);
    }

    (measurements, violations)
}

/// Verifies that a seeded database survives a migration run without losing
/// rows or breaking derived aggregates.
///
/// Returns a list of human-readable problems; an empty list means the upgrade
/// preserved the data.
pub async fn verify_upgrade_preserves_data(
    pool: &PgPool,
    before: &DataFingerprint,
) -> Vec<String> {
    let mut problems = Vec::new();
    let after = data_fingerprint(pool).await;
    if after.pools != before.pools {
        problems.push(format!(
            "pools changed: before {:?}, after {:?}",
            before.pools, after.pools
        ));
    }
    if after.predictions != before.predictions {
        problems.push(format!(
            "predictions changed: before {:?}, after {:?}",
            before.predictions, after.predictions
        ));
    }
    if after.referrals != before.referrals {
        problems.push(format!(
            "referrals changed: before {:?}, after {:?}",
            before.referrals, after.referrals
        ));
    }
    problems.extend(derived_table_violations(pool).await);
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataset_generation_is_deterministic() {
        let first = VolumeShape::SMALL.dataset();
        let second = VolumeShape::SMALL.dataset();
        assert_eq!(first, second);
        assert_eq!(first.fingerprint(), second.fingerprint());
    }

    #[test]
    fn different_seeds_produce_different_datasets() {
        let mut other = VolumeShape::SMALL.clone();
        other.seed = 0x5eed_9999;
        assert_ne!(
            VolumeShape::SMALL.dataset().fingerprint(),
            other.dataset().fingerprint()
        );
    }

    #[test]
    fn dataset_sizes_match_the_shape() {
        let dataset = VolumeShape::REPRESENTATIVE.dataset();
        assert_eq!(dataset.pools.len(), VolumeShape::REPRESENTATIVE.pools);
        assert_eq!(
            dataset.predictions.len(),
            VolumeShape::REPRESENTATIVE.total_predictions()
        );
        assert_eq!(
            dataset.referrals.len(),
            VolumeShape::REPRESENTATIVE.total_referrals()
        );
    }

    #[test]
    fn large_volume_generation_is_deterministic() {
        let first = VolumeShape::LARGE.dataset();
        let second = VolumeShape::LARGE.dataset();
        assert_eq!(first.fingerprint(), second.fingerprint());
        assert_eq!(first.predictions.len(), VolumeShape::LARGE.total_predictions());
    }

    #[test]
    fn pool_total_stake_matches_prediction_sum() {
        let dataset = VolumeShape::SMALL.dataset();
        for pool in &dataset.pools {
            let sum: i128 = dataset
                .predictions
                .iter()
                .filter(|prediction| prediction.pool_id == pool.pool_id)
                .map(|prediction| parse_amount(&prediction.amount))
                .sum();
            assert_eq!(parse_amount(&pool.total_stake), sum);
        }
    }

    #[test]
    fn amounts_are_formatted_with_seven_decimals() {
        assert_eq!(format_amount(1), "0.0000001");
        assert_eq!(format_amount(10_000_000), "1.0000000");
        assert_eq!(format_amount(12_345_678), "1.2345678");
    }

    #[test]
    fn budget_accepts_a_measurement_within_limits() {
        let measurement = MigrationMeasurement {
            migration: "001_init.sql".to_string(),
            duration_millis: 10,
            exclusive_locks: 1,
            bloat_ratio: 1.5,
            invalid_indexes: 0,
            long_transactions: 0,
        };
        assert!(check_budget(&measurement, &OperationalBudget::DEFAULT).is_empty());
    }

    #[test]
    fn budget_reports_every_violation() {
        let measurement = MigrationMeasurement {
            migration: "002_bad.sql".to_string(),
            duration_millis: 1,
            exclusive_locks: 1,
            bloat_ratio: 2.0,
            invalid_indexes: 1,
            long_transactions: 1,
        };
        let violations = check_budget(&measurement, &OperationalBudget::TIGHT);
        let metrics: Vec<&str> = violations.iter().map(|v| v.metric).collect();
        assert!(metrics.contains(&"duration_ms"));
        assert!(metrics.contains(&"exclusive_locks"));
        assert!(metrics.contains(&"bloat_ratio"));
        assert!(metrics.contains(&"invalid_indexes"));
        assert!(metrics.contains(&"long_transactions"));
    }

    #[test]
    fn budget_violation_display_is_informative() {
        let violation = BudgetViolation {
            migration: "003_slow.sql".to_string(),
            metric: "duration_ms",
            observed: "120000".to_string(),
            budget: "60000".to_string(),
        };
        let rendered = violation.to_string();
        assert!(rendered.contains("003_slow.sql"));
        assert!(rendered.contains("duration_ms"));
    }

    fn parse_amount(value: &str) -> i128 {
        let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
        let whole: i128 = whole.parse().expect("whole part");
        let fraction: i128 = format!("{fraction:0<7}")[..7].parse().expect("fraction part");
        whole * 10_000_000 + fraction
    }
}
