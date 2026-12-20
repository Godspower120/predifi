//! Deterministic checks that the baseline dumps match the migrations they
//! claim to represent and that every supported history upgrades to exactly the
//! same schema as a fresh full apply.

use predifi_migration_property_tests as harness;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baselines_reproduce_their_migrations_and_upgrade_to_current_schema() {
    let admin = harness::admin_pool().await;
    let all = harness::migration_files();
    assert!(
        all.len() >= 15,
        "expected the full migration set, found {}",
        all.len()
    );

    let reference = harness::create_database(&admin, "reference").await;
    harness::apply_all(&reference.pool, &all).await;
    let reference_fingerprint = harness::schema_fingerprint(&reference.pool).await;
    assert!(
        harness::index_count(&reference.pool).await > 0,
        "fresh apply should create indexes"
    );
    assert_eq!(
        harness::invalid_index_count(&reference.pool).await,
        0,
        "fresh apply must leave every index valid"
    );

    for baseline in harness::baselines() {
        assert!(
            !baseline.remaining(&all).is_empty(),
            "{} is already the current schema; a baseline must be a prior release",
            baseline.release
        );

        let from_dump = harness::create_database(&admin, &baseline.release).await;
        let dump = std::fs::read_to_string(baseline.schema_path())
            .unwrap_or_else(|error| panic!("read {}: {error}", baseline.schema));
        harness::apply_sql(&from_dump.pool, &harness::sanitize_dump(&dump))
            .await
            .unwrap_or_else(|error| panic!("load {}: {error}", baseline.schema));

        let from_subset = harness::create_database(&admin, "subset").await;
        let declared: Vec<harness::MigrationFile> =
            baseline.applied(&all).into_iter().cloned().collect();
        harness::apply_all(&from_subset.pool, &declared).await;

        assert_eq!(
            harness::schema_fingerprint(&from_dump.pool).await,
            harness::schema_fingerprint(&from_subset.pool).await,
            "{} does not match the migrations listed in manifest.json; regenerate the dump",
            baseline.schema
        );
        from_subset.cleanup().await;

        harness::apply_all(&from_dump.pool, &baseline.remaining(&all)).await;
        assert_eq!(
            harness::schema_fingerprint(&from_dump.pool).await,
            reference_fingerprint,
            "upgrading {} did not reach the current schema",
            baseline.release
        );
        assert_eq!(
            harness::invalid_index_count(&from_dump.pool).await,
            0,
            "upgrading {} left an invalid index",
            baseline.release
        );
        from_dump.cleanup().await;
    }

    reference.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manifest_lists_existing_files_without_duplicates() {
    let all = harness::migration_files();
    let names: Vec<&str> = all
        .iter()
        .map(|migration| migration.name.as_str())
        .collect();
    let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(names.len(), unique.len(), "duplicate migration filenames");

    for baseline in harness::baselines() {
        assert!(
            baseline.schema_path().exists(),
            "missing schema dump {}",
            baseline.schema
        );
        let mut seen = std::collections::BTreeSet::new();
        for migration in &baseline.migrations {
            assert!(
                names.contains(&migration.as_str()),
                "{} references unknown migration {migration}",
                baseline.release
            );
            assert!(
                seen.insert(migration.clone()),
                "{} lists {migration} twice",
                baseline.release
            );
        }
        assert_eq!(
            baseline.migrations.len(),
            baseline.applied(&all).len(),
            "{} declares migrations that do not exist",
            baseline.release
        );
    }
}

#[test]
fn sanitize_dump_removes_psql_meta_commands() {
    let dump = "\\restrict abc\nSET statement_timeout = 0;\nSET transaction_timeout = 0;\nCREATE TABLE t (id int);\n\\unrestrict abc\n";
    let sanitized = harness::sanitize_dump(dump);
    assert!(!sanitized.contains("\\restrict"));
    assert!(!sanitized.contains("\\unrestrict"));
    assert!(!sanitized.contains("transaction_timeout"));
    assert!(sanitized.contains("CREATE TABLE t (id int);"));
}
