//! Reorg detection for Stage 3 scan cursors.
//!
//! Ancestor discovery is a network operation and happens before any SQLite
//! transaction. The local invalidation itself stays short and idempotent:
//! [`SqliteStore::orphan_after_block`] resets windows/observations, then the
//! per-source cursor is rewound to the common ancestor.

use alloy::primitives::B256;
use anyhow::Context;

use crate::cache::SqliteStore;
use crate::rpc::RpcClient;

const DEFAULT_ANCESTOR_DEPTH: u64 = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReorgInspection {
    pub chain_id: u64,
    pub source: String,
    pub cursor_block: u64,
    pub ancestor: u64,
    pub old_head_hash: String,
    pub new_head_hash: String,
}

/// Check the source cursor against the current canonical chain and invalidate
/// affected windows when the cursor's block hash no longer exists on the
/// canonical chain.
pub async fn detect_and_invalidate(
    rpc: &RpcClient,
    cache: &SqliteStore,
    chain_id: u64,
    source: &str,
    scan_type: &str,
    subject: &str,
    request_kind: &str,
    observed_head: u64,
    observed_hash: B256,
) -> anyhow::Result<Option<ReorgInspection>> {
    let cursor = cache
        .scan_cursor(chain_id, source, scan_type, subject, request_kind)
        .with_context(|| format!("read {source} scan cursor for reorg check"))?;
    let (Some(cursor_block), Some(old_hash_text)) = (
        cursor.as_ref().and_then(|c| c.cursor_block),
        cursor.as_ref().and_then(|c| c.head_hash.as_deref()),
    ) else {
        return Ok(None);
    };
    let old_hash: B256 = old_hash_text
        .parse()
        .with_context(|| format!("invalid cached head hash '{old_hash_text}' for {source}"))?;
    let canonical_at_cursor = rpc.get_block_hash(cursor_block).await.with_context(|| {
        format!("fetch canonical hash at cursor block {cursor_block} for {source}")
    })?;
    if canonical_at_cursor == old_hash {
        return Ok(None);
    }

    let ancestor = find_common_ancestor(
        rpc,
        cache,
        chain_id,
        source,
        cursor_block.min(observed_head),
        DEFAULT_ANCESTOR_DEPTH,
    )
    .await?;
    let Some(ancestor) = ancestor else {
        anyhow::bail!(
            "{source} cursor {cursor_block} is no longer canonical but no common ancestor was \
             found within {DEFAULT_ANCESTOR_DEPTH} blocks; refusing to advance a stale cursor"
        );
    };
    let new_head_hash = format!("{observed_hash:?}");
    let ancestor_hash = rpc
        .get_block_hash(ancestor)
        .await
        .with_context(|| format!("fetch common ancestor hash at block {ancestor}"))?;

    // Network work is finished; the invalidation below is one short local
    // transaction and never performs RPC calls.
    let affected = cache.orphan_after_block(chain_id, ancestor, old_hash_text, &new_head_hash)?;
    cache.rewind_scan_cursor(
        chain_id,
        source,
        scan_type,
        subject,
        request_kind,
        ancestor.checked_sub(1),
        Some(&format!("{ancestor_hash:?}")),
    )?;
    tracing::warn!(
        chain_id,
        source,
        cursor_block,
        ancestor,
        affected_windows = affected,
        "reorg detected; invalidated scan windows and rewound cursor"
    );
    Ok(Some(ReorgInspection {
        chain_id,
        source: source.to_string(),
        cursor_block,
        ancestor,
        old_head_hash: old_hash_text.to_string(),
        new_head_hash,
    }))
}

async fn find_common_ancestor(
    rpc: &RpcClient,
    cache: &SqliteStore,
    chain_id: u64,
    source: &str,
    start: u64,
    max_depth: u64,
) -> anyhow::Result<Option<u64>> {
    let min_depth = start.saturating_sub(max_depth.saturating_sub(1));
    for block in (min_depth..=start).rev() {
        let canonical = rpc.get_block_hash(block).await.with_context(|| {
            format!("fetch canonical hash at candidate ancestor {block} for {source}")
        })?;
        let canonical_text = format!("{canonical:?}");
        let cached = cache.canonical_hash_for_block(chain_id, source, block)?;
        if cached.as_deref() == Some(canonical_text.as_str()) {
            return Ok(Some(block));
        }
    }
    Ok(None)
}
