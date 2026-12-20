//! Property tests: for generated datasets, every supported schema history
//! upgrades without losing rows, invalidating indexes, or breaking the
//! aggregate tables that later migrations derive from those rows.
//!
//! Each case runs twice with the same dataset and asserts the two runs agree,
//! which pins determinism as well as correctness.

use proptest::prelude::*;

use predifi_migration_property_tests as harness;
use predifi_migration_property_tests::{Baseline, Dataset, MigrationFile};

mod support;

struct UpgradeOutcome {
    data: harness::DataFingerprint,
    schema: String,
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build tokio runtime")
}

async fn upgrade_once(
    admin: &sqlx::PgPool,
    baseline: &Baseline,
    all: &[MigrationFile],
    dataset: &Dataset,
    reference_schema: &str,
) -> Result<UpgradeOutcome, String> {
    let database = harness::create_database(admin, &baseline.release).await;
    let dump = std::fs::read_to_string(baseline.schema_path())
        .map_err(|error| format!("read {}: {error}", baseline.schema))?;
    harness::apply_sql(&database.pool, &harness::sanitize_dump(&dump))
        .await
        .map_err(|error| format!("load {}: {error}", baseline.schema))?;

    harness::seed(&database.pool, dataset).await;
    let before = harness::data_fingerprint(&database.pool).await;

    harness::apply_all(&database.pool, &baseline.remaining(all)).await;

    let after = harness::data_fingerprint(&database.pool).await;
    let schema = harness::schema_fingerprint(&database.pool).await;
    let invalid_indexes = harness::invalid_index_count(&database.pool).await;
    let violations = harness::derived_table_violations(&database.pool).await;
    database.cleanup().await;

    if before != after {
        return Err(format!(
            "{} lost or mutated rows: {before:?} -> {after:?}",
            baseline.release
        ));
    }
    if schema != reference_schema {
        return Err(format!(
            "{} did not reach the fresh-apply schema",
            baseline.release
        ));
    }
    if invalid_indexes != 0 {
        return Err(format!(
            "{} left {invalid_indexes} invalid indexes",
            baseline.release
        ));
    }
    if !violations.is_empty() {
        return Err(format!(
            "{} derived-table violations: {}",
            baseline.release,
            violations.join("; ")
        ));
    }

    Ok(UpgradeOutcome {
        data: after,
        schema,
    })
}

fn check_histories(numeric: bool, dataset: Dataset) -> Result<(), TestCaseError> {
    let runtime = runtime();
    let result: Result<(), String> = runtime.block_on(async {
        let admin = harness::admin_pool().await;
        let all = harness::migration_files();

        let reference = harness::create_database(&admin, "reference").await;
        harness::apply_all(&reference.pool, &all).await;
        let reference_schema = harness::schema_fingerprint(&reference.pool).await;

        for baseline in harness::baselines()
            .into_iter()
            .filter(|baseline| baseline.numeric_amounts == numeric)
        {
            let first = upgrade_once(&admin, &baseline, &all, &dataset, &reference_schema).await?;
            let second = upgrade_once(&admin, &baseline, &all, &dataset, &reference_schema).await?;
            if first.data != second.data {
                return Err(format!(
                    "{} produced different data on two runs with the same seed",
                    baseline.release
                ));
            }
            if first.schema != second.schema {
                return Err(format!(
                    "{} produced different schemas on two runs with the same seed",
                    baseline.release
                ));
            }
        }

        reference.cleanup().await;
        Ok(())
    });

    prop_assert!(result.is_ok(), "{}", result.err().unwrap_or_default());
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 8,
        max_shrink_iters: 8,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn numeric_histories_upgrade_generated_data(dataset in support::dataset_strategy(true)) {
        check_histories(true, dataset)?;
    }

    #[test]
    fn legacy_bigint_history_upgrades_generated_data(dataset in support::dataset_strategy(false)) {
        check_histories(false, dataset)?;
    }
}
