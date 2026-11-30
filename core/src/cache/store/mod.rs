//! Persistent block/state cache backed by SQLite.
//!
//! SqliteStore is the local-first persistence layer for the backtest engine.
//! All fetched block data (headers, transactions, receipts, account state,
//! storage slots, contract code, pool state) is stored in a single SQLite
//! database file for portability and offline querying.

pub(crate) mod accounts;
pub(crate) mod blocks;
pub(crate) mod integrity;
pub(crate) mod inventory;
pub(crate) mod manifests;
pub(crate) mod pools;
pub(crate) mod stage3;
pub(crate) mod stage4;
pub(crate) mod ticks;
pub(crate) mod v14;
pub(crate) mod v16;
pub(crate) mod v17;

pub use inventory::ObservationContext;
pub use stage3::{ScanCursorState, WindowFinalize, WindowFinalizeOutcome};
pub use stage4::{
    Admission, CapabilityEvidence, CapabilityState, MetricEvidence, QuoteProbe, ReadinessScope,
    Stage4Status, ValidationEvidence, ValidationState,
};
pub use v17::{LiveDeferral, LiveDeferralRecord};

use std::path::Path;
use std::sync::{Arc, Mutex};

use alloy::primitives::{Address, B256, U256};
use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::pool::state::PoolInfo;

/// Metadata for a completed simulation run, stored alongside cached block data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunManifest {
    pub run_id: String,
    pub chain: String,
    pub start_block: u64,
    pub end_block: u64,
    pub resolved_at: u64,
    pub range_mode: String,
    pub strategies: Vec<String>,
    pub flash_loan_provider: String,
}

/// Transfer(address,address,uint256) event topic hash
pub use crate::chain::events::TRANSFER_TOPIC as TRANSFER_EVENT_TOPIC;

/// SQLite-backed persistent cache for block data, EVM state, and run metadata.
///
/// Replaces the previous sled-backed cache. All data is stored in a
/// single SQLite database file with proper indexes for fast lookups.
/// Complex fields (logs, access lists, pool state) are stored as bincode BLOBs.
#[derive(Clone)]
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteStore {
    /// Acquire the SQLite connection mutex guard (cache-internal only: a
    /// leaked guard could be held across an `.await`; every query belongs in a
    /// store method instead). Recovers from a poisoned mutex (a panic while
    /// locked must not cascade — the connection itself remains usable).
    pub(super) fn conn(&self) -> std::sync::MutexGuard<'_, rusqlite::Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Read-only test hook for Stage 2 migration/compatibility assertions.
    /// Production code must keep using the store methods above.
    #[doc(hidden)]
    pub fn raw_connection_for_test(&self) -> std::sync::MutexGuard<'_, rusqlite::Connection> {
        self.conn()
    }
}

impl SqliteStore {
    /// Open (or create) a SQLite database at the given path.
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        Self::open_internal(path, None)
    }

    /// Open a chain-specific cache, supplying the chain id before any legacy
    /// v13 pool inventory is imported into the canonical namespace.
    pub fn open_with_chain_id(path: impl AsRef<Path>, chain_id: u64) -> anyhow::Result<Self> {
        anyhow::ensure!(chain_id > 0, "chain id must be non-zero");
        Self::open_internal(path, Some(chain_id))
    }

    pub fn open_read_only_with_chain_id(
        path: impl AsRef<Path>,
        chain_id: u64,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(chain_id > 0, "chain_id must be non-zero");
        let conn = Connection::open_with_flags(
            path.as_ref(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch("PRAGMA query_only=ON; PRAGMA busy_timeout=5000;")?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        let stored = store.chain_id();
        anyhow::ensure!(
            stored == chain_id,
            "cache chain id {stored} does not match requested chain id {chain_id}"
        );
        Ok(store)
    }

    fn open_internal(path: impl AsRef<Path>, chain_id: Option<u64>) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        let store = SqliteStore {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.initialize_tables(chain_id)?;
        Ok(store)
    }

    /// Current schema version. Increment when adding a migration below.
    const SCHEMA_VERSION: u64 = 17;

    /// Create the SQLite schema if it does not exist.
    fn initialize_tables(&self, chain_id: Option<u64>) -> anyhow::Result<()> {
        let conn = self.conn();
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS schema_version (
                version INTEGER PRIMARY KEY
            );

            CREATE TABLE IF NOT EXISTS blocks (
                number     INTEGER PRIMARY KEY,
                hash       BLOB NOT NULL,
                timestamp  INTEGER NOT NULL,
                base_fee_per_gas INTEGER,
                gas_limit  INTEGER NOT NULL,
                gas_used   INTEGER NOT NULL,
                coinbase   BLOB NOT NULL,
                difficulty INTEGER NOT NULL DEFAULT 0,
                mix_hash   BLOB NOT NULL DEFAULT X'0000000000000000000000000000000000000000000000000000000000000000'
            );

            CREATE TABLE IF NOT EXISTS block_meta (
                number      INTEGER PRIMARY KEY,
                txs_fetched INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS transactions (
                hash       BLOB PRIMARY KEY,
                block_number INTEGER NOT NULL,
                tx_index   INTEGER NOT NULL,
                from_addr  BLOB NOT NULL,
                to_addr    BLOB,
                input      BLOB NOT NULL,
                value      BLOB NOT NULL,
                gas_limit  INTEGER NOT NULL,
                max_fee_per_gas INTEGER NOT NULL,
                max_priority_fee_per_gas INTEGER,
                nonce      INTEGER NOT NULL,
                access_list BLOB
            );
            CREATE INDEX IF NOT EXISTS idx_txs_block ON transactions(block_number);

            CREATE TABLE IF NOT EXISTS receipts (
                tx_hash    BLOB PRIMARY KEY,
                tx_index   INTEGER NOT NULL,
                status     INTEGER NOT NULL,
                gas_used   INTEGER NOT NULL,
                cumulative_gas_used INTEGER NOT NULL,
                logs       BLOB NOT NULL,
                contract_address BLOB
            );

            CREATE TABLE IF NOT EXISTS accounts (
                block_number INTEGER NOT NULL,
                address    BLOB NOT NULL,
                nonce      INTEGER NOT NULL,
                balance    BLOB NOT NULL,
                code_hash  BLOB NOT NULL,
                PRIMARY KEY (block_number, address)
            );

            CREATE TABLE IF NOT EXISTS storage_slots (
                block_number INTEGER NOT NULL,
                address    BLOB NOT NULL,
                slot       BLOB NOT NULL,
                value      BLOB NOT NULL,
                PRIMARY KEY (block_number, address, slot)
            );

            CREATE TABLE IF NOT EXISTS contract_code (
                address    BLOB PRIMARY KEY,
                code       BLOB NOT NULL
            );

            -- Base v0 shape; v1-v13 migrations add the remaining columns before
            -- the v14 importer renames this table to `pool_info_v13_archive`.
            CREATE TABLE IF NOT EXISTS pool_info (
                address    BLOB PRIMARY KEY,
                token0     BLOB NOT NULL,
                token1     BLOB NOT NULL,
                fee        INTEGER NOT NULL,
                dex_type   INTEGER NOT NULL,
                tick_spacing INTEGER,
                creation_block INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pool_states (
                address    BLOB NOT NULL,
                block_number INTEGER NOT NULL,
                state_data BLOB NOT NULL,
                PRIMARY KEY (address, block_number)
            );

            CREATE TABLE IF NOT EXISTS v3_tick_cache (
                address     BLOB NOT NULL,
                center_word INTEGER NOT NULL,
                tick_spacing INTEGER NOT NULL,
                ticks       BLOB NOT NULL,
                updated_at  INTEGER NOT NULL,
                PRIMARY KEY (address, center_word)
            );

            CREATE TABLE IF NOT EXISTS run_manifests (
                run_id     TEXT PRIMARY KEY,
                chain      TEXT NOT NULL,
                start_block INTEGER NOT NULL,
                end_block  INTEGER NOT NULL,
                resolved_at INTEGER NOT NULL,
                range_mode TEXT NOT NULL,
                strategies TEXT NOT NULL,
                flash_loan_provider TEXT NOT NULL

            );

            CREATE TABLE IF NOT EXISTS logs (
                block_number INTEGER NOT NULL,
                tx_index     INTEGER NOT NULL,
                log_index    INTEGER NOT NULL,
                address      BLOB NOT NULL,
                topic0       BLOB,
                topic1       BLOB,
                topic2       BLOB,
                topic3       BLOB,
                data         BLOB NOT NULL,
                erc20_amount BLOB,
                event_sig    TEXT,
                PRIMARY KEY (block_number, log_index)
            );
            CREATE INDEX IF NOT EXISTS idx_logs_address ON logs(address);
            CREATE INDEX IF NOT EXISTS idx_logs_topic0 ON logs(topic0);

            CREATE TABLE IF NOT EXISTS token_symbols (
                address    BLOB PRIMARY KEY,
                symbol     TEXT NOT NULL,
                decimals   INTEGER,
                name       TEXT,
                icon_url   TEXT
            );

            CREATE TABLE IF NOT EXISTS discovery_scan_watermark (
                id         INTEGER PRIMARY KEY CHECK (id = 1),
                low_block  INTEGER NOT NULL,
                high_block INTEGER NOT NULL
            );
            ",
        )?;

        let mut current_version = self.detect_schema_version(&conn)?;

        // Old databases can have all v13 columns but an empty/unseeded
        // schema_version. Normalize them before the v14 import instead of
        // trusting MAX(version).
        if current_version < 13 && v14::table_exists(&conn, "pool_info")? {
            self.run_legacy_migrations(&conn, current_version)?;
            current_version = self.detect_schema_version(&conn)?;
        }

        if current_version < Self::SCHEMA_VERSION {
            let has_pool_info = v14::table_exists(&conn, "pool_info")?;
            let legacy_table: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'pool_info'",
                [],
                |row| row.get(0),
            )?;
            let legacy_pool_count = if has_pool_info {
                conn.query_row("SELECT COUNT(*) FROM pool_info", [], |row| {
                    row.get::<_, i64>(0)
                })?
            } else {
                0
            };
            if current_version == 14 && legacy_table == 0 {
                // A v14 database has read-only views, not a legacy table. The
                // v15 tables are additive; preserve every inventory row.
                v14::migrate_v14_to_v15(&conn)?;
                current_version = 15;
                if let Some(chain_id) = chain_id {
                    Self::write_chain_id(&conn, chain_id)?;
                }
            } else if has_pool_info && legacy_pool_count > 0 {
                let existing_chain_id = Self::stored_chain_id(&conn)?;
                let migration_chain_id = match chain_id {
                    Some(chain_id) => {
                        if let Some(existing) = existing_chain_id {
                            anyhow::ensure!(
                                existing == chain_id,
                                "cache chain id {existing} does not match requested chain id {chain_id}"
                            );
                        }
                        chain_id
                    }
                    None => existing_chain_id
                        .filter(|id| *id > 0)
                        .context(
                            "legacy v13 pool cache has no trusted chain id; reopen with SqliteStore::open_with_chain_id",
                        )?,
                };
                v14::migrate_v13_to_v14(&conn, migration_chain_id)?;
            } else {
                if has_pool_info {
                    conn.execute_batch("DROP TABLE pool_info;")?;
                }
                v14::create_schema(&conn)?;
                if let Some(chain_id) = chain_id {
                    Self::write_chain_id(&conn, chain_id)?;
                }
                self.set_schema_version(&conn, Self::SCHEMA_VERSION)?;
            }
        } else {
            // Idempotent: ensures views/triggers exist after an older v14 file.
            v14::create_schema(&conn)?;
            if let Some(chain_id) = chain_id {
                Self::write_chain_id(&conn, chain_id)?;
            }
        }

        // Stage 4 is additive over v15. Every migration path above lands on
        // v15 first (or creates a fresh v15 base), so this single upgrade keeps
        // v13/v14/v15 files on one deterministic path.
        if current_version < 16 {
            v16::migrate_v15_to_v16(&conn)?;
        } else {
            // Re-assert idempotent DDL after any older v15 file was opened.
            v16::create_schema(&conn)?;
        }

        // v17 adds the Live-owned refresh-deferral diagnostics table.
        if current_version < 17 {
            v17::migrate_v16_to_v17(&conn)?;
        } else {
            v17::create_schema(&conn)?;
        }

        Ok(())
    }

    fn stored_chain_id(conn: &Connection) -> anyhow::Result<Option<u64>> {
        if !v14::table_exists(conn, "registry_meta")? {
            return Ok(None);
        }
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM registry_meta WHERE key = 'chain_id'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.and_then(|v| v.parse().ok()))
    }

    fn write_chain_id(conn: &Connection, chain_id: u64) -> anyhow::Result<()> {
        if let Some(existing) = Self::stored_chain_id(conn)? {
            anyhow::ensure!(
                existing == chain_id,
                "cache chain id {existing} does not match requested chain id {chain_id}"
            );
        }
        conn.execute(
            "INSERT INTO registry_meta(key, value) VALUES ('chain_id', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![chain_id.to_string()],
        )?;
        Ok(())
    }

    fn detect_schema_version(&self, conn: &Connection) -> anyhow::Result<u64> {
        let version: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )?;
        Ok(version.max(0) as u64)
    }

    fn set_schema_version(&self, conn: &Connection, version: u64) -> anyhow::Result<()> {
        conn.execute_batch("DELETE FROM schema_version;")?;
        conn.execute(
            "INSERT INTO schema_version(version) VALUES (?1)",
            rusqlite::params![version as i64],
        )?;
        Ok(())
    }

    /// Apply legacy v1–v13 SQLite schema migrations in order.
    fn run_legacy_migrations(&self, conn: &Connection, from: u64) -> anyhow::Result<()> {
        let migrations: Vec<&str> = vec![
            // v1: tx_type column (EIP-7702 support)
            "ALTER TABLE transactions ADD COLUMN tx_type INTEGER NOT NULL DEFAULT 0",
            // v2: is_stable column for Solidly/Camelot stable pools
            "ALTER TABLE pool_info ADD COLUMN is_stable INTEGER",
            // v3: factory column on pool_info
            "ALTER TABLE pool_info ADD COLUMN factory BLOB",
            // v4: extended pool metadata columns
            "ALTER TABLE pool_info ADD COLUMN underlying_tokens TEXT",
            "ALTER TABLE pool_info ADD COLUMN balancer_pool_type INTEGER",
            "ALTER TABLE pool_info ADD COLUMN hook_address BLOB",
            "ALTER TABLE pool_info ADD COLUMN bin_step INTEGER",
            "ALTER TABLE pool_info ADD COLUMN maturity_timestamp INTEGER",
            // v5: human-readable dex name and token symbols
            "ALTER TABLE pool_info ADD COLUMN dex_name TEXT",
            "ALTER TABLE pool_info ADD COLUMN token0_symbol TEXT",
            "ALTER TABLE pool_info ADD COLUMN token1_symbol TEXT",
            // v6: transaction signature columns
            "ALTER TABLE transactions ADD COLUMN sig_hash BLOB",
            "ALTER TABLE transactions ADD COLUMN sig_name TEXT",
            // v7: EIP-7702 authorization list on transactions
            "ALTER TABLE transactions ADD COLUMN authorization_list BLOB",
            // v8: V3 tick bootstrap cache (keyed by tick-bitmap center word)
            "CREATE TABLE IF NOT EXISTS v3_tick_cache (
                address     BLOB NOT NULL,
                center_word INTEGER NOT NULL,
                tick_spacing INTEGER NOT NULL,
                ticks       BLOB NOT NULL,
                updated_at  INTEGER NOT NULL,
                PRIMARY KEY (address, center_word)
            )",
            // v9: difficulty and mix_hash for accurate EVM replay
            "ALTER TABLE blocks ADD COLUMN difficulty INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE blocks ADD COLUMN mix_hash BLOB NOT NULL DEFAULT X'0000000000000000000000000000000000000000000000000000000000000000'",
            // v10: remote-source enrichment metrics (nullable; backfilled by --enrich)
            "ALTER TABLE pool_info ADD COLUMN tvl_usd REAL",
            "ALTER TABLE pool_info ADD COLUMN volume_usd_24h REAL",
            "ALTER TABLE pool_info ADD COLUMN volume_usd_30d REAL",
            // v11: token display metadata (name + icon URL from remote enrichers)
            "ALTER TABLE token_symbols ADD COLUMN name TEXT",
            "ALTER TABLE token_symbols ADD COLUMN icon_url TEXT",
            // v12: real gas — legacy tx gas price + receipt
            // effectiveGasPrice so type-0 txs stop under-counting gas cost.
            "ALTER TABLE transactions ADD COLUMN gas_price INTEGER",
            "ALTER TABLE receipts ADD COLUMN effective_gas_price INTEGER",
            // v13: pool-family inference version. NULL = row predates
            // versioning; the registry loader re-derives instead of trusting it.
            "ALTER TABLE pool_info ADD COLUMN derivation_version INTEGER",
        ];

        for (i, sql) in migrations.iter().enumerate() {
            let version = (i + 1) as u64;
            if version > from {
                // Ignore "duplicate column" on ALTER TABLE, propagate other errors
                let r = conn.execute_batch(sql);
                if let Err(rusqlite::Error::SqliteFailure(_e, Some(msg))) = &r {
                    if !msg.contains("duplicate column") {
                        r?;
                    }
                }
                conn.execute(
                    "UPDATE schema_version SET version = ?1",
                    rusqlite::params![version as i64],
                )?;
            }
        }

        Ok(())
    }

    // ---- Private serialization helpers ----

    fn serialize<T: Serialize + ?Sized>(val: &T) -> anyhow::Result<Vec<u8>> {
        Ok(bincode::serialize(val)?)
    }

    fn deserialize<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> anyhow::Result<T> {
        Ok(bincode::deserialize(bytes)?)
    }

    pub fn serialize_access_list<T: Serialize>(list: &[T]) -> anyhow::Result<Option<Vec<u8>>> {
        if list.is_empty() {
            Ok(None)
        } else {
            Ok(Some(Self::serialize(list)?))
        }
    }

    pub fn deserialize_access_list<T: serde::de::DeserializeOwned>(
        bytes: &[u8],
    ) -> anyhow::Result<Vec<T>> {
        Self::deserialize(bytes)
    }

    fn addr_to_blob(addr: &Address) -> Vec<u8> {
        addr.as_slice().to_vec()
    }

    fn blob_to_addr(blob: &[u8]) -> Address {
        Address::from_slice(blob)
    }

    fn u256_to_blob(val: &U256) -> Vec<u8> {
        val.to_be_bytes::<32>().to_vec()
    }

    fn blob_to_u256(blob: &[u8]) -> U256 {
        U256::from_be_slice(blob)
    }

    fn b256_to_blob(val: &B256) -> Vec<u8> {
        val.as_slice().to_vec()
    }

    fn blob_to_b256(blob: &[u8]) -> B256 {
        B256::from_slice(blob)
    }

    /// Extract ERC20 Transfer amount from a log's data bytes.
    /// Returns None if the log is not an ERC20 Transfer event or if data is too short.
    pub fn decode_erc20_amount(log: &crate::data::LogData) -> Option<U256> {
        if log.topics.first() == Some(&TRANSFER_EVENT_TOPIC) && log.data.len() >= 32 {
            Some(U256::from_be_slice(&log.data[log.data.len() - 32..]))
        } else {
            None
        }
    }

    /// Flush pending writes (WAL checkpoint).
    pub fn flush(&self) -> anyhow::Result<()> {
        let conn = self.conn();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }
}

fn row_to_pool_info(row: &rusqlite::Row) -> anyhow::Result<PoolInfo> {
    let pool_id = row.get::<_, Option<Vec<u8>>>(7)?.map(|v| {
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&v);
        arr
    });
    let factory = row
        .get::<_, Option<Vec<u8>>>(8)?
        .and_then(|bytes| (bytes.len() == 20).then(|| Address::from_slice(&bytes)));
    let is_stable = row.get::<_, Option<i64>>(9)?.map(|v| v != 0);
    // JSON / hex decode failures propagate (schema drift) instead of silently
    // dropping the underlying-tokens field.
    let underlying_tokens: Option<Vec<Address>> = row
        .get::<_, Option<String>>(10)?
        .map(|json_str| -> anyhow::Result<Vec<Address>> {
            let hexes: Vec<String> = serde_json::from_str(&json_str)?;
            hexes
                .iter()
                .map(|h| {
                    let bytes = hex::decode(h.strip_prefix("0x").unwrap_or(h)).map_err(|e| {
                        anyhow::anyhow!("pool_info holds non-hex address '{h}': {e}")
                    })?;
                    if bytes.len() != 20 {
                        anyhow::bail!(
                            "pool_info holds address of length {} (expected 20 bytes)",
                            bytes.len()
                        );
                    }
                    Ok(Address::from_slice(&bytes))
                })
                .collect()
        })
        .transpose()?;
    let balancer_pool_type = row.get::<_, Option<i64>>(11)?.map(|v| v as u8);
    let hook_address = row
        .get::<_, Option<Vec<u8>>>(12)?
        .and_then(|bytes| (bytes.len() == 20).then(|| Address::from_slice(&bytes)));
    let bin_step = row.get::<_, Option<i64>>(13)?.map(|v| v as u32);
    let maturity_timestamp = row.get::<_, Option<i64>>(14)?.map(|v| v as u64);
    let dex_name = row.get::<_, Option<String>>(15)?;
    let token0_symbol = row.get::<_, Option<String>>(16)?;
    let token1_symbol = row.get::<_, Option<String>>(17)?;
    let tvl_usd = row.get::<_, Option<f64>>(18)?;
    let volume_usd_24h = row.get::<_, Option<f64>>(19)?;
    let volume_usd_30d = row.get::<_, Option<f64>>(20)?;
    let derivation_version = row.get::<_, Option<i64>>(21)?.map(|v| v as u32);
    let token0 = SqliteStore::blob_to_addr(&row.get::<_, Vec<u8>>(1)?);
    let token1 = SqliteStore::blob_to_addr(&row.get::<_, Vec<u8>>(2)?);
    let is_fot = Some(
        crate::pool::state::pool_types::is_fee_on_transfer_token(&token0)
            || crate::pool::state::pool_types::is_fee_on_transfer_token(&token1),
    );
    let is_rebase = Some(
        crate::pool::state::pool_types::is_rebase_token(&token0)
            || crate::pool::state::pool_types::is_rebase_token(&token1),
    );
    Ok(PoolInfo {
        address: SqliteStore::blob_to_addr(&row.get::<_, Vec<u8>>(0)?),
        token0,
        token1,
        fee: row.get::<_, i64>(3)? as u32,
        name: None,
        dex_type: dex_type_from_i64(row.get::<_, i64>(4)?)?,
        tick_spacing: row.get::<_, Option<i64>>(5)?.map(|v| v as u32),
        creation_block: row.get::<_, i64>(6)? as u64,
        pool_id,
        factory,
        is_stable,
        is_fot,
        is_rebase,
        underlying_tokens,
        balancer_pool_type,
        hook_address,
        bin_step,
        maturity_timestamp,
        dex_name: dex_name.map(Arc::from),
        derivation_version,
        token0_symbol: token0_symbol.map(Arc::from),
        token1_symbol: token1_symbol.map(Arc::from),
        tvl_usd,
        volume_usd_24h,
        volume_usd_30d,
    })
}

fn row_to_manifest(row: &rusqlite::Row) -> anyhow::Result<RunManifest> {
    Ok(RunManifest {
        run_id: row.get(0)?,
        chain: row.get(1)?,
        start_block: row.get::<_, i64>(2)? as u64,
        end_block: row.get::<_, i64>(3)? as u64,
        resolved_at: row.get::<_, i64>(4)? as u64,
        range_mode: row.get(5)?,
        strategies: row
            .get::<_, String>(6)?
            .split(',')
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        flash_loan_provider: row.get(7)?,
    })
}

fn dex_type_from_i64(v: i64) -> anyhow::Result<crate::dex_type::DexType> {
    match v {
        0 => Ok(crate::dex_type::DexType::UniswapV2),
        1 => Ok(crate::dex_type::DexType::UniswapV3),
        2 => Ok(crate::dex_type::DexType::Curve),
        3 => Ok(crate::dex_type::DexType::Balancer),
        5 => Ok(crate::dex_type::DexType::Solidly),
        6 => Ok(crate::dex_type::DexType::Camelot),
        7 => Ok(crate::dex_type::DexType::UniswapV4),
        8 => Ok(crate::dex_type::DexType::TraderJoeLB),
        9 => Ok(crate::dex_type::DexType::Pendle),
        10 => Ok(crate::dex_type::DexType::PancakeInfinity),
        11 => Ok(crate::dex_type::DexType::Metric),
        12 => Ok(crate::dex_type::DexType::Fluid),
        13 => Ok(crate::dex_type::DexType::Unknown),
        n => anyhow::bail!("invalid dex_type discriminant: {}", n),
    }
}
