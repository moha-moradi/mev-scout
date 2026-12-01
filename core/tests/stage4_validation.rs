//! Stage 4 acceptance tests: additive v16 migration, evidence-backed status
//! revisions, scoped readiness capabilities, quote-probe freshness, admission
//! invalidation, and Master Inventory retention of unsupported/zero-liquidity
//! pools.
//!
//! Every fixture uses a temporary SQLite file. No production cache or network
//! endpoint is touched.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use alloy::primitives::{address, Address};
use mev_scout_core::cache::{
    Admission, CapabilityEvidence, CapabilityState, LiveDeferral, MetricEvidence, QuoteProbe,
    SqliteStore, Stage4Status, ValidationEvidence, ValidationState,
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
        "mev-scout-stage4-{name}-{}-{}.sqlite",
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

fn seed_pool(store: &SqliteStore, pool: &DiscoveredPool, authority: &str) -> PoolKey {
    store
        .record_discovered_pool(pool, "test", "unit", authority, Some(500))
        .unwrap();
    let info: PoolInfo = pool.clone().into();
    PoolKey::from_pool_info(store.chain_id(), &info)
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

fn metrics(observation_id: i64, tvl: Option<f64>) -> Vec<MetricEvidence> {
    let mut result = vec![MetricEvidence {
        observation_id,
        metric: "liquidity",
        value: Some(0.0),
        value_text: Some("0".to_string()),
        block_number: Some(500),
        source: "onchain",
        provenance: Some("liquidity()".to_string()),
    }];
    if let Some(value) = tvl {
        result.push(MetricEvidence {
            observation_id,
            metric: "tvl_usd",
            value: Some(value),
            value_text: Some(value.to_string()),
            block_number: None,
            source: "defillama",
            provenance: Some("defillama:pools".to_string()),
        });
    }
    result
}

fn verified_evidence(
    key: &PoolKey,
    observation_id: i64,
    capabilities: Vec<CapabilityEvidence>,
    metric_list: Vec<MetricEvidence>,
) -> ValidationEvidence {
    ValidationEvidence {
        pool_key: key.clone(),
        state: ValidationState::Verified,
        reason: Some("verified by test".to_string()),
        observation_id: Some(observation_id),
        block_number: Some(500),
        block_hash: Some("0xabc".to_string()),
        capabilities,
        metrics: metric_list,
    }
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

#[test]
fn v16_migration_is_additive_and_idempotent() {
    let path = temp_db("migration");
    let pool = test_pool(
        address!("1111111111111111111111111111111111111111"),
        DexType::UniswapV2,
    );
    {
        let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        seed_pool(&store, &pool, "onchain");
        assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 17);
    }

    // Reopening must be idempotent and must not duplicate views/triggers.
    {
        let _store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
        let conn = Connection::open(&path).unwrap();
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        let mut fk = conn.prepare("PRAGMA foreign_key_check").unwrap();
        let mut rows = fk.query([]).unwrap();
        let mut violations = 0;
        while rows.next().unwrap().is_some() {
            violations += 1;
        }
        assert_eq!(violations, 0);
    }

    let conn = Connection::open(&path).unwrap();
    let columns: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(pool_status)").unwrap();
        stmt.query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert!(columns.iter().any(|c| c == "status_revision"));
    for table in [
        "observation_metric",
        "pool_capability",
        "pool_quote_probe",
        "live_admission",
        "live_admission_reason",
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                params![table],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exists, 1, "missing table {table}");
    }
    for view in [
        "quoteable_pool_scope",
        "simulation_ready_pool_scope",
        "quoteable_pool_registry",
        "simulation_ready_pool_registry",
        "execution_ready_pool_scope",
        "execution_ready_pool_registry",
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='view' AND name=?1",
                params![view],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exists, 1, "missing view {view}");
    }
}

#[test]
fn zero_liquidity_pool_stays_in_master_with_suspended_readiness() {
    let path = temp_db("zero-liquidity");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("2222222222222222222222222222222222222222"),
        DexType::UniswapV3,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);

    let revision = store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Unsupported),
            ],
            metrics(obs, Some(0.0)),
        ))
        .unwrap();
    assert_eq!(revision, 1);

    // A zero-liquidity pool can never become Quoteable even with all caps.
    assert!(store.quoteable_pool_keys().unwrap().is_empty());
    assert!(store.simulation_ready_pool_keys().unwrap().is_empty());
    // But it remains in Master Inventory.
    assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
    let status = status(&store, &key);
    assert_eq!(status.validation_state, "verified");
    assert!(!status.quoteable);
}

#[test]
fn readiness_requires_caps_and_fresh_probe_and_advances_revision() {
    let path = temp_db("readiness");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("3333333333333333333333333333333333333333"),
        DexType::UniswapV2,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);

    store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Unknown),
                cap(&key, "swap_replay", CapabilityState::Unsupported),
            ],
            metrics(obs, None),
        ))
        .unwrap();
    assert!(store.quoteable_pool_keys().unwrap().is_empty());

    // Recording a probe alone must not admit: quote_math is still Unknown.
    store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    assert!(store.quoteable_pool_keys().unwrap().is_empty());

    // Upgrading quote_math makes it Quoteable, but not Simulation-ready.
    let revision = store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Unsupported),
            ],
            metrics(obs, None),
        ))
        .unwrap();
    assert_eq!(revision, 2, "material capability change advances revision");
    assert_eq!(store.quoteable_pool_keys().unwrap(), vec![key.to_string()]);
    assert!(store.simulation_ready_pool_keys().unwrap().is_empty());

    // Simulation-ready additionally requires swap_replay.
    store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Verified),
            ],
            metrics(obs, None),
        ))
        .unwrap();
    assert_eq!(
        store.simulation_ready_pool_keys().unwrap(),
        vec![key.to_string()]
    );

    // Identical evidence is a no-op for status_revision.
    let before = status(&store, &key);
    let same = store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Verified),
            ],
            metrics(obs, None),
        ))
        .unwrap();
    assert_eq!(same, before.status_revision);
}

#[test]
fn stale_and_orphaned_probes_suspend_readiness_without_deleting_rows() {
    let path = temp_db("freshness");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("4444444444444444444444444444444444444444"),
        DexType::UniswapV3,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);

    store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Unsupported),
            ],
            metrics(obs, None),
        ))
        .unwrap();
    let probe_id = store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    assert_eq!(store.quoteable_pool_keys().unwrap(), vec![key.to_string()]);

    // Stale probe => readiness suspended, Master row retained.
    store.refresh_quote_probe_freshness(600, 0).unwrap();
    assert!(store.quoteable_pool_keys().unwrap().is_empty());
    assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
    let stale_status = status(&store, &key);
    assert!(!stale_status.quoteable);

    // Fresh again, then orphan on a reorg.
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    assert_eq!(store.quoteable_pool_keys().unwrap(), vec![key.to_string()]);
    let orphaned = store.orphan_quote_probes_after_block(400).unwrap();
    assert!(orphaned >= 1);
    assert!(store.quoteable_pool_keys().unwrap().is_empty());
    assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
    // CA-13: the legacy compatibility read is explicitly orphan-agnostic. The
    // row stays visible for replay/backtest, while readiness above is suspended;
    // callers must not infer admission from this Some value.
    assert!(store
        .get_discovered_pool(&key.legacy_address())
        .unwrap()
        .is_some());

    let conn = Connection::open(&path).unwrap();
    let state: String = conn
        .query_row(
            "SELECT state FROM pool_quote_probe WHERE probe_id=?1",
            params![probe_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "orphaned");
}

#[test]
fn status_revision_invalidates_current_admissions() {
    let path = temp_db("admission");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("5555555555555555555555555555555555555555"),
        DexType::UniswapV2,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);

    let r1 = store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Unsupported),
            ],
            metrics(obs, None),
        ))
        .unwrap();
    let probe_id = store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    let r2 = status(&store, &key).status_revision;
    assert!(r2 > r1, "readiness transition advances revision");

    store
        .record_admission(&Admission {
            pool_key: &key,
            scope: "test",
            state: "admitted",
            status_revision: r2,
            quote_probe_id: Some(probe_id),
            reason: None,
        })
        .unwrap();
    assert_eq!(store.current_admission_revisions(&key).unwrap(), vec![r2]);

    // A material state change advances the revision and suspends the admission.
    let r3 = store
        .record_validation_evidence(&ValidationEvidence {
            state: ValidationState::Rejected,
            reason: Some("identity mismatch".to_string()),
            ..verified_evidence(
                &key,
                obs,
                vec![
                    cap(&key, "state_init", CapabilityState::Unknown),
                    cap(&key, "quote_math", CapabilityState::Unknown),
                    cap(&key, "swap_replay", CapabilityState::Unsupported),
                ],
                metrics(obs, None),
            )
        })
        .unwrap();
    assert!(r3 > r2);
    assert!(store.current_admission_revisions(&key).unwrap().is_empty());

    let conn = Connection::open(&path).unwrap();
    let (state, reason_code): (String, String) = conn
        .query_row(
            "SELECT a.state, r.code FROM live_admission a
             JOIN live_admission_reason r ON r.admission_id = a.id
             WHERE a.pool_key=?1 ORDER BY a.id DESC LIMIT 1",
            params![key.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "suspended");
    assert_eq!(reason_code, "status_revision_advanced");
}

#[test]
fn unsupported_family_retains_master_row_without_quoteability() {
    let path = temp_db("unsupported");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("6666666666666666666666666666666666666666"),
        DexType::Metric,
    );
    let key = seed_pool(&store, &pool, "external");
    let obs = seed_observation(&store, &key);

    store
        .record_validation_evidence(&ValidationEvidence {
            state: ValidationState::Unsupported,
            reason: Some("no verified on-chain state probe".to_string()),
            ..verified_evidence(
                &key,
                obs,
                vec![
                    cap(&key, "state_init", CapabilityState::Unsupported),
                    cap(&key, "quote_math", CapabilityState::Unsupported),
                    cap(&key, "swap_replay", CapabilityState::Unsupported),
                ],
                metrics(obs, None),
            )
        })
        .unwrap();

    store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    assert!(store.quoteable_pool_keys().unwrap().is_empty());
    assert!(store.simulation_ready_pool_keys().unwrap().is_empty());
    assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
    let status = status(&store, &key);
    assert_eq!(status.validation_state, "unsupported");
    assert!(!status.quoteable);
}

#[test]
fn tvl_provenance_is_stored_per_observation_not_as_global_claim() {
    let path = temp_db("tvl-provenance");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("7777777777777777777777777777777777777777"),
        DexType::UniswapV2,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);

    store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Unsupported),
            ],
            metrics(obs, Some(1234567.0)),
        ))
        .unwrap();

    let conn = Connection::open(&path).unwrap();
    let (source, provenance, value): (String, String, f64) = conn
        .query_row(
            "SELECT source, provenance, value FROM observation_metric
             WHERE observation_id=?1 AND metric='tvl_usd'",
            params![obs],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(source, "defillama");
    assert_eq!(provenance, "defillama:pools");
    assert_eq!(value, 1234567.0);

    // External market data never makes the pool verified on its own.
    assert!(store.quoteable_pool_keys().unwrap().is_empty());
}

#[test]
fn readiness_requires_the_probe_and_capabilities_to_share_a_scope() {
    let path = temp_db("scope-match");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("6666666666666666666666666666666666666666"),
        DexType::UniswapV2,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);
    let capabilities = [
        ("state_init", CapabilityState::Verified),
        ("quote_math", CapabilityState::Verified),
        ("swap_replay", CapabilityState::Verified),
    ]
    .into_iter()
    .map(|(capability, state)| CapabilityEvidence {
        pool_key: key.clone(),
        capability,
        scope: "amm_v2",
        state,
        evidence_observation_id: Some(obs),
        block_number: Some(500),
        reason: None,
    })
    .collect();
    store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            capabilities,
            metrics(obs, None),
        ))
        .unwrap();

    let mut wrong_scope = probe(&key, 500);
    wrong_scope.scope = "other".to_string();
    store.record_quote_probe(&wrong_scope).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    assert!(store.quoteable_pool_keys().unwrap().is_empty());
    assert!(store.simulation_ready_pool_keys().unwrap().is_empty());

    let mut matching = probe(&key, 500);
    matching.scope = "amm_v2".to_string();
    store.record_quote_probe(&matching).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    assert_eq!(store.quoteable_pool_keys().unwrap(), vec![key.to_string()]);
    assert_eq!(
        store.simulation_ready_pool_keys().unwrap(),
        vec![key.to_string()]
    );

    let conn = Connection::open(&path).unwrap();
    let (direction, amount, block): (String, String, i64) = conn
        .query_row(
            "SELECT direction, amount_in, block_number FROM quoteable_pool_scope
             WHERE pool_key=?1 AND scope='amm_v2'",
            params![key.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(direction, "token0->token1");
    assert_eq!(amount, "1000");
    assert_eq!(block, 500);
}

#[test]
fn reorg_orphans_probes_and_suspends_admissions_atomically() {
    let path = temp_db("reorg-probe");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("7777777777777777777777777777777777777777"),
        DexType::UniswapV2,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);
    store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Verified),
            ],
            metrics(obs, None),
        ))
        .unwrap();
    let probe_id = store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    let revision = status(&store, &key).status_revision;
    store
        .record_admission(&Admission {
            pool_key: &key,
            scope: "test",
            state: "admitted",
            status_revision: revision,
            quote_probe_id: Some(probe_id),
            reason: None,
        })
        .unwrap();

    assert_eq!(
        store
            .orphan_after_block(43114, 400, "0xold", "0xnew")
            .unwrap(),
        1
    );
    assert!(store.current_admission_revisions(&key).unwrap().is_empty());
    assert!(store.quoteable_pool_keys().unwrap().is_empty());
    assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
    let conn = Connection::open(&path).unwrap();
    let state: String = conn
        .query_row(
            "SELECT state FROM pool_quote_probe WHERE probe_id=?1",
            params![probe_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "orphaned");
}

#[test]
fn execution_ready_requires_verified_execution_and_current_admission() {
    let path = temp_db("execution-ready");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("8888888888888888888888888888888888888888"),
        DexType::UniswapV2,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);
    store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Verified),
                CapabilityEvidence {
                    pool_key: key.clone(),
                    capability: "execution",
                    scope: "test",
                    state: CapabilityState::Verified,
                    evidence_observation_id: Some(obs),
                    block_number: Some(500),
                    reason: None,
                },
            ],
            metrics(obs, None),
        ))
        .unwrap();
    store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    assert!(status(&store, &key).execution_ready);
    assert!(store.execution_ready_scopes().unwrap().is_empty());

    assert_eq!(store.admit_execution_scopes(0).unwrap(), 1);
    assert_eq!(
        store.execution_ready_pool_keys().unwrap(),
        vec![key.to_string()]
    );
    assert!(store.execution_ready_scopes().unwrap()[0]
        .admission_id
        .is_some());

    store.refresh_quote_probe_freshness(600, 0).unwrap();
    assert!(store.execution_ready_scopes().unwrap().is_empty());
    assert!(store.current_admission_revisions(&key).unwrap().is_empty());
}

#[test]
fn read_only_inventory_connection_rejects_writes() {
    let path = temp_db("readonly-store");
    let pool = test_pool(
        address!("9999999999999999999999999999999999999999"),
        DexType::UniswapV2,
    );
    {
        let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        seed_pool(&store, &pool, "onchain");
    }
    let store = SqliteStore::open_read_only_with_chain_id(&path, 43114).unwrap();
    assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
    assert!(store.put_discovered_pool(&pool.clone().into()).is_err());
}

#[test]
fn views_are_read_only() {
    let path = temp_db("readonly");
    let _store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let conn = Connection::open(&path).unwrap();
    for view in [
        "quoteable_pool_scope",
        "simulation_ready_pool_scope",
        "quoteable_pool_registry",
        "simulation_ready_pool_registry",
        "execution_ready_pool_scope",
        "execution_ready_pool_registry",
    ] {
        let result = conn.execute(&format!("INSERT INTO {view} (pool_key) VALUES ('x')"), []);
        assert!(result.is_err(), "{view} must be read-only");
    }
}

fn fully_capable_evidence(key: &PoolKey, obs: i64) -> ValidationEvidence {
    verified_evidence(
        key,
        obs,
        vec![
            cap(key, "state_init", CapabilityState::Verified),
            cap(key, "quote_math", CapabilityState::Verified),
            cap(key, "swap_replay", CapabilityState::Verified),
        ],
        metrics(obs, None),
    )
}

#[test]
fn multiple_amounts_and_directions_create_distinct_quoteable_scopes() {
    let path = temp_db("multi-amount");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab"),
        DexType::UniswapV2,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);
    store
        .record_validation_evidence(&fully_capable_evidence(&key, obs))
        .unwrap();

    let mut probe_ids = Vec::new();
    for amount in ["1000", "1000000", "50000000"] {
        for direction in ["token0->token1", "token1->token0"] {
            let mut p = probe(&key, 500);
            p.amount_in = amount.to_string();
            p.direction = direction.to_string();
            probe_ids.push(store.record_quote_probe(&p).unwrap());
        }
    }
    store.refresh_quote_probe_freshness(500, 0).unwrap();

    let scopes = store.quoteable_scopes().unwrap();
    assert_eq!(scopes.len(), 6, "2 directions x 3 amounts");
    let unique: std::collections::HashSet<_> = scopes
        .iter()
        .map(|s| (s.direction.clone(), s.amount_in.clone()))
        .collect();
    assert_eq!(unique.len(), 6);
    assert_eq!(store.quoteable_pool_keys().unwrap(), vec![key.to_string()]);

    // Every probe is retained as separate evidence, never overwritten.
    let conn = Connection::open(&path).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pool_quote_probe WHERE pool_key=?1",
            params![key.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 6);
}

#[test]
fn probes_at_different_blocks_keep_freshness_scoped_to_the_newer_block() {
    let path = temp_db("multi-block");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaac"),
        DexType::UniswapV2,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);
    store
        .record_validation_evidence(&fully_capable_evidence(&key, obs))
        .unwrap();

    let old_probe = store.record_quote_probe(&probe(&key, 400)).unwrap();
    let new_probe = store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();

    // The older probe is stale; the newer one keeps the pool Quoteable.
    let conn = Connection::open(&path).unwrap();
    let old_state: String = conn
        .query_row(
            "SELECT state FROM pool_quote_probe WHERE probe_id=?1",
            params![old_probe],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old_state, "stale");
    let scopes = store.quoteable_scopes().unwrap();
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0].probe_id, new_probe);
    assert_eq!(scopes[0].block_number, 500);

    // A lag policy that still covers the old block revives both probes.
    store.refresh_quote_probe_freshness(500, 100).unwrap();
    assert_eq!(store.quoteable_scopes().unwrap().len(), 2);

    // Advancing the head beyond both blocks suspends readiness without
    // deleting any evidence row.
    store.refresh_quote_probe_freshness(600, 0).unwrap();
    assert!(store.quoteable_pool_keys().unwrap().is_empty());
    let retained: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pool_quote_probe WHERE pool_key=?1",
            params![key.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(retained, 2);
    assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
}

fn execution_ready_pool(store: &SqliteStore, address: Address) -> PoolKey {
    let pool = test_pool(address, DexType::UniswapV2);
    let key = seed_pool(store, &pool, "onchain");
    let obs = seed_observation(store, &key);
    store
        .record_validation_evidence(&verified_evidence(
            &key,
            obs,
            vec![
                cap(&key, "state_init", CapabilityState::Verified),
                cap(&key, "quote_math", CapabilityState::Verified),
                cap(&key, "swap_replay", CapabilityState::Verified),
                CapabilityEvidence {
                    pool_key: key.clone(),
                    capability: "execution",
                    scope: "test",
                    state: CapabilityState::Verified,
                    evidence_observation_id: Some(obs),
                    block_number: Some(500),
                    reason: None,
                },
            ],
            metrics(obs, None),
        ))
        .unwrap();
    store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    key
}

#[test]
fn admission_budget_deferrals_and_suspensions_have_durable_reasons() {
    let path = temp_db("admission-reasons");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let key_a = execution_ready_pool(&store, address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1"));
    let key_b = execution_ready_pool(&store, address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa2"));

    // Budget of one: the second eligible scope is deferred with a reason.
    assert_eq!(store.admit_execution_scopes(1).unwrap(), 1);
    let conn = Connection::open(&path).unwrap();
    let (deferred_state, deferred_code): (String, String) = conn
        .query_row(
            "SELECT a.state, r.code FROM live_admission a
             JOIN live_admission_reason r ON r.admission_id = a.id
             WHERE a.state = 'deferred'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(deferred_state, "deferred");
    assert_eq!(deferred_code, "pool_budget");
    let current_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM live_admission WHERE current = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(current_count, 1);
    drop(conn);

    // Lifting the budget admits the deferred scope; the deferral row remains
    // as history.
    assert_eq!(store.admit_execution_scopes(0).unwrap(), 2);
    assert_eq!(store.current_admission_revisions(&key_a).unwrap().len(), 1);
    assert_eq!(store.current_admission_revisions(&key_b).unwrap().len(), 1);

    // An admission bound to a newer probe than the policy selects is
    // suspended with an explicit not-selected reason.
    let new_probe = store.record_quote_probe(&probe(&key_a, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    let revision = status(&store, &key_a).status_revision;
    store
        .record_admission(&Admission {
            pool_key: &key_a,
            scope: "test",
            state: "admitted",
            status_revision: revision,
            quote_probe_id: Some(new_probe),
            reason: None,
        })
        .unwrap();
    store.admit_execution_scopes(0).unwrap();
    let conn = Connection::open(&path).unwrap();
    let not_selected: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM live_admission a
             JOIN live_admission_reason r ON r.admission_id = a.id
             WHERE a.state = 'suspended' AND r.code = 'not_selected_by_policy'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(not_selected >= 1);
}

#[test]
fn drained_verdict_stales_probes_and_suspends_readiness_without_deletion() {
    let path = temp_db("drained");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let pool = test_pool(
        address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaad"),
        DexType::UniswapV2,
    );
    let key = seed_pool(&store, &pool, "onchain");
    let obs = seed_observation(&store, &key);
    store
        .record_validation_evidence(&fully_capable_evidence(&key, obs))
        .unwrap();
    store.record_quote_probe(&probe(&key, 500)).unwrap();
    store.refresh_quote_probe_freshness(500, 0).unwrap();
    assert_eq!(store.quoteable_pool_keys().unwrap(), vec![key.to_string()]);
    let revision_before = status(&store, &key).status_revision;

    // Drained verdict: probes become stale, readiness suspends, rows stay.
    assert_eq!(store.mark_pool_probes_stale(&key).unwrap(), 1);
    assert!(store.quoteable_pool_keys().unwrap().is_empty());
    assert!(store.simulation_ready_pool_keys().unwrap().is_empty());
    assert_eq!(store.list_discovered_pools().unwrap().len(), 1);
    let after = status(&store, &key);
    assert!(!after.quoteable);
    assert!(after.status_revision > revision_before);
    let conn = Connection::open(&path).unwrap();
    let probe_state: String = conn
        .query_row(
            "SELECT state FROM pool_quote_probe WHERE pool_key=?1",
            params![key.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(probe_state, "stale", "evidence retained, not deleted");
    drop(conn);

    // Fresh verification revives the pool.
    store.record_quote_probe(&probe(&key, 600)).unwrap();
    store.refresh_quote_probe_freshness(600, 0).unwrap();
    assert_eq!(store.quoteable_pool_keys().unwrap(), vec![key.to_string()]);
}

#[test]
fn v17_live_deferrals_are_durable_and_read_only_safe() {
    let path = temp_db("live-deferrals");
    let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
    let conn = Connection::open(&path).unwrap();
    let version: i64 = conn
        .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 17);
    drop(conn);

    let deferrals = [
        LiveDeferral {
            session_run_id: "live_test",
            pool_key: "43114:evm_pool_address:0x1111111111111111111111111111111111111111",
            scope: "amm_v2",
            code: "max_live_pools",
            detail: Some("live pool budget"),
            registry_revision: 7,
        },
        LiveDeferral {
            session_run_id: "live_test",
            pool_key: "*",
            scope: "*",
            code: "refresh_timeout",
            detail: Some("registry refresh timed out"),
            registry_revision: 7,
        },
    ];
    assert_eq!(store.record_live_deferrals(&deferrals).unwrap(), 2);
    let records = store.live_deferrals("live_test").unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].code, "max_live_pools");
    assert_eq!(records[0].registry_revision, 7);
    assert_eq!(records[1].code, "refresh_timeout");
    assert!(store.live_deferrals("other_session").unwrap().is_empty());

    // The read-only inventory handle can read deferrals but never write them.
    let ro = SqliteStore::open_read_only_with_chain_id(&path, 43114).unwrap();
    assert_eq!(ro.live_deferrals("live_test").unwrap().len(), 2);
    assert!(ro.record_live_deferrals(&deferrals).is_err());
}
