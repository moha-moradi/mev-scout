//! Stage 3 acceptance tests: segmented windows, per-source cursors, attempt
//! provenance, and additive v14 -> v16 migration. All fixtures are temporary
//! SQLite files; no production cache is touched.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use alloy::primitives::address;
use mev_scout_core::cache::{ObservationContext, SqliteStore, WindowFinalize};
use mev_scout_core::dex_type::DexType;
use mev_scout_core::pool::discovery::DiscoveredPool;
use rusqlite::params;

const CHAIN: u64 = 43114;
const SCAN_TYPE: &str = "pool_discovery";
const SUBJECT: &str = "*";
static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_db(name: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!(
        "mev-scout-stage3-{name}-{}-{}.sqlite",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    path
}

fn ensure_run(store: &SqliteStore, run_id: &str) {
    store
        .register_source("getlogs", "onchain", Some("event log scanner"))
        .unwrap();
    store
        .start_source_run(
            run_id,
            CHAIN,
            "getlogs",
            "block_range",
            None,
            None,
            None,
            Some("0xabc"),
        )
        .unwrap();
}

fn finalize(
    store: &SqliteStore,
    window_key: &str,
    run_id: Option<&str>,
    coverage: &'static str,
    successful: &[(u64, u64)],
    failed: &[(u64, u64)],
    attempt: Option<i64>,
) -> mev_scout_core::cache::WindowFinalizeOutcome {
    if let Some(run_id) = run_id {
        ensure_run(store, run_id);
    }
    store
        .finalize_scan_window(
            window_key,
            WindowFinalize {
                chain_id: CHAIN,
                source: "getlogs",
                scan_type: SCAN_TYPE,
                subject: SUBJECT,
                request_kind: "block_range",
                run_id,
                attempt_no: attempt,
                head_hash: Some("0xabc"),
                coverage,
                cursor_key: None,
                successful,
                failed,
                error: (!failed.is_empty()).then_some("provider returned a failed range"),
                metrics_json: None,
            },
        )
        .unwrap()
}

fn window_state(store: &SqliteStore, window_key: &str) -> (String, String, Option<i64>) {
    let conn = store.raw_connection_for_test();
    conn.query_row(
        "SELECT state, coverage, cursor_block FROM scan_window WHERE window_key = ?1",
        params![window_key],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .unwrap()
}

#[test]
fn schema_v15_adds_provenance_tables() {
    let store = SqliteStore::open_with_chain_id(temp_db("schema"), CHAIN).unwrap();
    let conn = store.raw_connection_for_test();
    let version: i64 = conn
        .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 17);
    for table in [
        "discovery_source",
        "source_run",
        "scan_attempt",
        "scan_segment",
        "scan_cursor",
    ] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "missing Stage 3 table {table}");
    }
}

#[test]
fn contiguous_complete_segments_advance_the_per_source_cursor() {
    let store = SqliteStore::open_with_chain_id(temp_db("contiguous"), CHAIN).unwrap();
    let claim = store
        .claim_window(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, 100, 200)
        .unwrap();
    ensure_run(&store, "run-1");
    let attempt = store
        .begin_scan_attempt(&claim.window_key, Some("run-1"))
        .unwrap();

    let outcome = finalize(
        &store,
        &claim.window_key,
        Some("run-1"),
        "exhaustive",
        &[(100, 150), (151, 200)],
        &[],
        Some(attempt),
    );
    assert_eq!(outcome.state, "complete");
    assert_eq!(outcome.coverage, "exhaustive");
    assert!(outcome.cursor_advanced);
    assert_eq!(outcome.cursor_block, Some(200));
    assert_eq!(
        store
            .scan_cursor(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, "block_range")
            .unwrap()
            .unwrap()
            .cursor_block,
        Some(200)
    );

    let conn = store.raw_connection_for_test();
    let segments: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM scan_segment WHERE window_key = ?1 AND state = 'complete'",
            params![&claim.window_key],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(segments, 2);
    let attempt_state: (String, String) = conn
        .query_row(
            "SELECT state, coverage FROM scan_attempt WHERE window_key = ?1 AND attempt_no = ?2",
            params![&claim.window_key, attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(attempt_state, ("complete".into(), "exhaustive".into()));
}

#[test]
fn partial_and_failed_windows_are_retryable_and_do_not_advance_the_cursor() {
    let store = SqliteStore::open_with_chain_id(temp_db("retryable"), CHAIN).unwrap();
    let first = store
        .claim_window(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, 100, 200)
        .unwrap();
    ensure_run(&store, "run-1");
    let attempt1 = store
        .begin_scan_attempt(&first.window_key, Some("run-1"))
        .unwrap();
    let partial = finalize(
        &store,
        &first.window_key,
        Some("run-1"),
        "exhaustive",
        &[(100, 150)],
        &[],
        Some(attempt1),
    );
    assert_eq!(partial.state, "partial");
    assert!(!partial.cursor_advanced);
    assert_eq!(window_state(&store, &first.window_key).1, "unknown");
    assert!(store
        .scan_cursor(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, "block_range")
        .unwrap()
        .is_none());

    store
        .retry_failed_windows(CHAIN, "getlogs", SCAN_TYPE)
        .unwrap();
    let retry = store
        .claim_window(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, 100, 200)
        .unwrap();
    ensure_run(&store, "run-2");
    let attempt2 = store
        .begin_scan_attempt(&retry.window_key, Some("run-2"))
        .unwrap();
    let complete = finalize(
        &store,
        &retry.window_key,
        Some("run-2"),
        "exhaustive",
        &[(100, 200)],
        &[],
        Some(attempt2),
    );
    assert_eq!(complete.state, "complete");
    assert!(complete.cursor_advanced);
    assert_eq!(complete.cursor_block, Some(200));

    let failed = store
        .claim_window(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, 201, 300)
        .unwrap();
    ensure_run(&store, "run-3");
    let attempt3 = store
        .begin_scan_attempt(&failed.window_key, Some("run-3"))
        .unwrap();
    let outcome = finalize(
        &store,
        &failed.window_key,
        Some("run-3"),
        "unknown",
        &[],
        &[(201, 300)],
        Some(attempt3),
    );
    assert_eq!(outcome.state, "failed");
    assert!(!outcome.cursor_advanced);
    let (state, coverage, cursor) = window_state(&store, &failed.window_key);
    assert_eq!(state, "failed");
    assert_eq!(coverage, "unknown");
    assert_eq!(cursor, None);
    assert_eq!(
        store
            .scan_cursor(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, "block_range")
            .unwrap()
            .unwrap()
            .cursor_block,
        Some(200)
    );

    let conn = store.raw_connection_for_test();
    let attempt_states: Vec<String> = conn
        .prepare("SELECT state FROM scan_attempt WHERE window_key = ?1 ORDER BY attempt_no")
        .unwrap()
        .query_map(params![&retry.window_key], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(attempt_states, vec!["partial", "complete"]);
}

#[test]
fn bounded_coverage_is_complete_but_never_exhaustive_chain_coverage() {
    let store = SqliteStore::open_with_chain_id(temp_db("bounded"), CHAIN).unwrap();
    let claim = store
        .claim_window(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, 400, 500)
        .unwrap();
    let outcome = finalize(
        &store,
        &claim.window_key,
        None,
        "bounded",
        &[(400, 500)],
        &[],
        None,
    );
    assert_eq!(outcome.state, "complete");
    assert_eq!(outcome.coverage, "bounded");
    assert!(!outcome.cursor_advanced);
    assert!(store
        .exhaustive_scan_ranges(CHAIN, "getlogs", SCAN_TYPE, SUBJECT)
        .unwrap()
        .is_empty());
}

#[test]
fn time_range_cursors_are_separate_from_block_range_cursors() {
    const TIME_SCAN_TYPE: &str = "pool_discovery_time_range";
    let store = SqliteStore::open_with_chain_id(temp_db("time-cursor"), CHAIN).unwrap();

    let blocks = store
        .claim_window(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, 100, 200)
        .unwrap();
    store
        .finalize_scan_window(
            &blocks.window_key,
            WindowFinalize {
                chain_id: CHAIN,
                source: "getlogs",
                scan_type: SCAN_TYPE,
                subject: SUBJECT,
                request_kind: "block_range",
                run_id: None,
                attempt_no: None,
                head_hash: None,
                coverage: "exhaustive",
                cursor_key: None,
                successful: &[(100, 200)],
                failed: &[],
                error: None,
                metrics_json: None,
            },
        )
        .unwrap();

    let times = store
        .claim_window(CHAIN, "getlogs", TIME_SCAN_TYPE, SUBJECT, 300, 400)
        .unwrap();
    store
        .finalize_scan_window(
            &times.window_key,
            WindowFinalize {
                chain_id: CHAIN,
                source: "getlogs",
                scan_type: TIME_SCAN_TYPE,
                subject: SUBJECT,
                request_kind: "time_range",
                run_id: None,
                attempt_no: None,
                head_hash: None,
                coverage: "exhaustive",
                cursor_key: None,
                successful: &[(300, 400)],
                failed: &[],
                error: None,
                metrics_json: None,
            },
        )
        .unwrap();

    let block_cursor = store
        .scan_cursor(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, "block_range")
        .unwrap()
        .unwrap();
    let time_cursor = store
        .scan_cursor(CHAIN, "getlogs", TIME_SCAN_TYPE, SUBJECT, "time_range")
        .unwrap()
        .unwrap();
    assert_eq!(block_cursor.cursor_block, Some(200));
    assert_eq!(time_cursor.cursor_block, Some(400));
    assert!(store
        .scan_cursor(CHAIN, "getlogs", TIME_SCAN_TYPE, SUBJECT, "block_range")
        .unwrap()
        .is_none());
}

#[test]
fn cursor_key_is_persisted_only_with_a_verified_advance() {
    const CURSOR_SCAN_TYPE: &str = "pool_discovery_cursor";
    let store = SqliteStore::open_with_chain_id(temp_db("cursor-key"), CHAIN).unwrap();
    ensure_run(&store, "run-1");

    let bounded = store
        .claim_window(CHAIN, "getlogs", CURSOR_SCAN_TYPE, SUBJECT, 100, 200)
        .unwrap();
    let bounded_outcome = store
        .finalize_scan_window(
            &bounded.window_key,
            WindowFinalize {
                chain_id: CHAIN,
                source: "getlogs",
                scan_type: CURSOR_SCAN_TYPE,
                subject: SUBJECT,
                request_kind: "cursor",
                run_id: Some("run-1"),
                attempt_no: None,
                head_hash: None,
                coverage: "bounded",
                cursor_key: Some("unverified-page"),
                successful: &[(100, 200)],
                failed: &[],
                error: None,
                metrics_json: None,
            },
        )
        .unwrap();
    assert!(!bounded_outcome.cursor_advanced);
    assert!(store
        .scan_cursor(CHAIN, "getlogs", CURSOR_SCAN_TYPE, SUBJECT, "cursor")
        .unwrap()
        .is_none());

    let verified = store
        .claim_window(CHAIN, "getlogs", CURSOR_SCAN_TYPE, SUBJECT, 201, 300)
        .unwrap();
    let verified_outcome = store
        .finalize_scan_window(
            &verified.window_key,
            WindowFinalize {
                chain_id: CHAIN,
                source: "getlogs",
                scan_type: CURSOR_SCAN_TYPE,
                subject: SUBJECT,
                request_kind: "cursor",
                run_id: Some("run-1"),
                attempt_no: None,
                head_hash: None,
                coverage: "exhaustive",
                cursor_key: Some("page-2"),
                successful: &[(201, 300)],
                failed: &[],
                error: None,
                metrics_json: None,
            },
        )
        .unwrap();
    assert!(verified_outcome.cursor_advanced);
    let state = store
        .scan_cursor(CHAIN, "getlogs", CURSOR_SCAN_TYPE, SUBJECT, "cursor")
        .unwrap()
        .unwrap();
    assert_eq!(state.cursor_block, Some(300));
    assert_eq!(state.cursor_key.as_deref(), Some("page-2"));
}

#[test]
fn older_completed_window_never_rewinds_a_cursor() {
    let store = SqliteStore::open_with_chain_id(temp_db("no-rewind"), CHAIN).unwrap();
    let newer = store
        .claim_window(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, 100, 200)
        .unwrap();
    finalize(
        &store,
        &newer.window_key,
        None,
        "exhaustive",
        &[(100, 200)],
        &[],
        None,
    );

    let older = store
        .claim_window(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, 50, 90)
        .unwrap();
    let outcome = finalize(
        &store,
        &older.window_key,
        None,
        "exhaustive",
        &[(50, 90)],
        &[],
        None,
    );
    assert_eq!(outcome.state, "complete");
    assert!(!outcome.cursor_advanced);
    assert_eq!(
        store
            .scan_cursor(CHAIN, "getlogs", SCAN_TYPE, SUBJECT, "block_range")
            .unwrap()
            .unwrap()
            .cursor_block,
        Some(200)
    );
}

#[test]
fn source_run_and_observation_keep_run_and_block_provenance() {
    let store = SqliteStore::open_with_chain_id(temp_db("provenance"), CHAIN).unwrap();
    store
        .register_source("getlogs", "onchain", Some("event log scanner"))
        .unwrap();
    store
        .start_source_run(
            "run-1",
            CHAIN,
            "getlogs",
            "block_range",
            Some(100),
            Some(200),
            None,
            Some("0xabc"),
        )
        .unwrap();
    let pool = DiscoveredPool::new(
        address!("1111111111111111111111111111111111111111"),
        address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        500,
        DexType::UniswapV3,
        150,
    );
    store
        .record_discovered_pool_with_context(
            &pool,
            "getlogs",
            "factory_scan",
            "onchain",
            Some(150),
            ObservationContext {
                run_id: Some("run-1"),
                block_hash: Some("0xabc"),
                ..Default::default()
            },
        )
        .unwrap();
    store
        .finish_source_run("run-1", "complete", Some(r#"{"pools":1}"#))
        .unwrap();

    let conn = store.raw_connection_for_test();
    let (run_id, block_hash, status): (String, String, String) = conn
        .query_row(
            "SELECT o.run_id, o.block_hash, r.status
             FROM pool_observation o JOIN source_run r ON r.run_id = o.run_id
             WHERE o.source = 'getlogs'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(run_id, "run-1");
    assert_eq!(block_hash, "0xabc");
    assert_eq!(status, "complete");
}

#[test]
fn v14_database_upgrades_without_losing_inventory_rows() {
    let path = temp_db("migration");
    {
        let store = SqliteStore::open_with_chain_id(&path, CHAIN).unwrap();
        let pool = DiscoveredPool::new(
            address!("2222222222222222222222222222222222222222"),
            address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            500,
            DexType::UniswapV3,
            120,
        );
        store
            .record_discovered_pool(&pool, "getlogs", "factory_scan", "onchain", Some(120))
            .unwrap();

        let conn = store.raw_connection_for_test();
        conn.execute_batch(
            "DROP TABLE IF EXISTS scan_attempt;
             DROP TABLE IF EXISTS scan_segment;
             DROP TABLE IF EXISTS scan_cursor;
             DROP TABLE IF EXISTS source_run;
             DROP TABLE IF EXISTS discovery_source;
             DELETE FROM schema_version;
             INSERT INTO schema_version(version) VALUES (14);",
        )
        .unwrap();
    }

    let store = SqliteStore::open_with_chain_id(&path, CHAIN).unwrap();
    let conn = store.raw_connection_for_test();
    let version: i64 = conn
        .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 17);
    let tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND name IN
               ('discovery_source','source_run','scan_attempt','scan_segment','scan_cursor')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 5);
    drop(conn);
    assert!(
        store
            .get_discovered_pool(&address!("2222222222222222222222222222222222222222"))
            .unwrap()
            .is_some(),
        "v16 migration must preserve existing inventory rows"
    );
}
