//! Stage 5 live-acceptance tests: deterministic, temp-SQLite only.
//!
//! These tests pin the hand-off from evidence-backed readiness to the Live
//! loop: a pool is admitted only with fresh probes and verified execution
//! capability, a drained verdict suspends it without deleting evidence, and a
//! remote bootstrap window can never masquerade as exhaustive block coverage.
//! No network endpoint and no production cache is touched.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use alloy::primitives::{address, Address};
use mev_scout_core::cache::{
    CapabilityEvidence, CapabilityState, LiveDeferral, MetricEvidence, QuoteProbe, SqliteStore,
    Stage4Status, ValidationEvidence, ValidationState, WindowFinalize,
};
use mev_scout_core::dex_type::DexType;
use mev_scout_core::pool::discovery::DiscoveredPool;
use mev_scout_core::pool::identity::PoolKey;
use mev_scout_core::pool::state::PoolInfo;
use rusqlite::{params, Connection};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_db(name: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!(
        "mev-scout-stage5-{name}-{}-{}.sqlite",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    path
}

fn test_pool(address: Address, dex_type: DexType) -> DiscoveredPool {
    let mut pool = DiscoveredPool::new(
        address,
        address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        3000,
        dex_type,
        100,
    );
    pool.tick_spacing = Some(60);
    pool
}

fn seed_pool(store: &SqliteStore, pool: &DiscoveredPool) -> PoolKey {
    store
        .record_discovered_pool(pool, "test", "unit", "onchain", Some(500))
        .unwrap();
    PoolKey::from_pool_info(store.chain_id(), &PoolInfo::from(pool.clone()))
}

fn seed_observation(store: &SqliteStore, key: &PoolKey) -> i64 {
    store
        .latest_observation_id(key)
        .unwrap()
        .expect("observation")
}

fn cap(key: &PoolKey, capability: &'static str, state: CapabilityState) -> CapabilityEvidence {
    CapabilityEvidence {
        pool_key: key.clone(),
        capability,
        scope: "test",
        state,
        evidence_observation_id: None,
        block_number: Some(500),
        reason: None,
    }
}

fn metrics(observation_id: i64) -> Vec<MetricEvidence> {
    vec![MetricEvidence {
        observation_id,
        metric: "liquidity",
        value: Some(1.0),
        value_text: Some("1".to_string()),
        block_number: Some(500),
        source: "onchain",
        provenance: Some("liquidity()".to_string()),
    }]
}

fn probe(key: &PoolKey, block: u64) -> QuoteProbe {
    QuoteProbe {
        pool_key: key.clone(),
        scope: "test".to_string(),
        direction: "token0->token1".to_string(),
        amount_in: "1000".to_string(),
        amount_out: "990".to_string(),
        slippage_bps: 0,
        block_number: block,
        block_hash: Some("0xdef".to_string()),
        capability: "quote_math".to_string(),
    }
}

fn status(store: &SqliteStore, key: &PoolKey) -> Stage4Status {
    store.pool_stage4_status(key).unwrap().expect("status")
}

fn execution_ready_pool(store: &SqliteStore, address: Address) -> PoolKey {
    let pool = test_pool(address, DexType::UniswapV2);
    let key = seed_pool(store, &pool);
    let obs = seed_observation(store, &key);
    store
        .record_validation_evidence(&ValidationEvidence {
            pool_key: key.clone(),
            state: ValidationState::Verified,
            reason: Some("stage5 acceptance".to_string()),
            observation_id: Some(obs),
            block_number: Some(500),
            block_hash: Some("0xabc".to_string()),
            capabilities: vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Verified),
                cap(&key, "execution", CapabilityState::Verified),
            ],
            metrics: metrics(obs),
        })
        .unwrap();
    store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    key
}

#[test]
fn stage5_admission_is_fresh_probe_and_execution_capability_gated() {
    let path = temp_db("admission");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let key = execution_ready_pool(&store, address!("1111111111111111111111111111111111111111"));

    let status = status(&store, &key);
    assert!(status.execution_ready);
    // Capability/evidence alone is not an admission: Live must admit a probe.
    assert!(store.execution_ready_scopes().unwrap().is_empty());
    assert_eq!(store.admit_execution_scopes(0).unwrap(), 1);
    let scopes = store.execution_ready_scopes().unwrap();
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0].pool_key, key);
    assert!(scopes[0].probe_id > 0);

    // A newer status revision invalidates the old admission on the next pass.
    store.record_quote_probe(&probe(&key, 501)).unwrap();
    store.refresh_quote_probe_freshness(501, 0).unwrap();
    store.admit_execution_scopes(0).unwrap();
    assert_eq!(store.current_admission_revisions(&key).unwrap().len(), 1);
}

#[test]
fn stage5_drained_verdict_suspends_then_revives_deterministically() {
    let path = temp_db("drain");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let key = execution_ready_pool(&store, address!("2222222222222222222222222222222222222222"));
    store.admit_execution_scopes(0).unwrap();
    assert_eq!(store.execution_ready_scopes().unwrap().len(), 1);

    // Live's refresh feedback: suspend the drained scope, retain the row.
    let staled = store.mark_pool_probes_stale(&key).unwrap();
    assert!(staled >= 1);
    assert!(store.execution_ready_scopes().unwrap().is_empty());
    assert!(!status(&store, &key).execution_ready);
    assert_eq!(store.list_discovered_pools().unwrap().len(), 1);

    let conn = Connection::open(&path).unwrap();
    let state: String = conn
        .query_row(
            "SELECT state FROM pool_quote_probe WHERE pool_key=?1 ORDER BY probe_id DESC LIMIT 1",
            params![key.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(state, "stale");
    drop(conn);

    // A fresh probe revives readiness, and the next admission pass restores it.
    store.record_quote_probe(&probe(&key, 600)).unwrap();
    store.refresh_quote_probe_freshness(600, 0).unwrap();
    assert!(status(&store, &key).execution_ready);
    assert_eq!(store.admit_execution_scopes(0).unwrap(), 1);
    assert_eq!(store.execution_ready_scopes().unwrap().len(), 1);

    // Deferrals are durable diagnostics, readable per Live session.
    store
        .record_live_deferrals(&[LiveDeferral {
            session_run_id: "session-1",
            pool_key: &key.to_string(),
            scope: "*",
            code: "drained_at_init",
            detail: Some("quote-scoped state is drained or paused"),
            registry_revision: 7,
        }])
        .unwrap();
    let records = store.live_deferrals("session-1").unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].code, "drained_at_init");
    assert_eq!(records[0].pool_key, key.to_string());
}

#[test]
fn stage5_remote_bootstrap_window_is_bounded_and_keeps_metrics() {
    let path = temp_db("remote-window");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    store
        .register_source("remote", "external", Some("stage5 test"))
        .unwrap();
    store
        .start_source_run(
            "run-1",
            43114,
            "remote",
            "snapshot",
            None,
            None,
            None,
            Some("0xabc"),
        )
        .unwrap();
    let claim = store
        .claim_window(43114, "remote", "remote_bootstrap", "discovery", 500, 500)
        .unwrap();
    let attempt = store
        .begin_scan_attempt(&claim.window_key, Some("run-1"))
        .unwrap();
    let successful = [(500u64, 500u64)];
    let metrics_json = r#"{"cost":{"requests":3},"cursor_key":"page-2","snapshot_hash":"0xfeed"}"#;
    let outcome = store
        .finalize_scan_window(
            &claim.window_key,
            WindowFinalize {
                chain_id: 43114,
                source: "remote",
                scan_type: "remote_bootstrap",
                subject: "discovery",
                request_kind: "snapshot",
                run_id: Some("run-1"),
                attempt_no: Some(attempt),
                head_hash: Some("0xabc"),
                coverage: "bounded",
                cursor_key: Some("page-2"),
                successful: &successful,
                failed: &[],
                error: None,
                metrics_json: Some(metrics_json),
            },
        )
        .unwrap();
    assert_eq!(outcome.state, "complete");
    assert_eq!(outcome.coverage, "bounded");
    assert!(
        !outcome.cursor_advanced,
        "remote coverage must never advance the exhaustive cursor"
    );
    assert!(store
        .exhaustive_scan_ranges(43114, "remote", "remote_bootstrap", "discovery")
        .unwrap()
        .is_empty());

    let conn = Connection::open(&path).unwrap();
    let stored: String = conn
        .query_row(
            "SELECT metrics_json FROM scan_attempt WHERE window_key=?1 AND attempt_no=?2",
            params![claim.window_key, attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, metrics_json);
}
