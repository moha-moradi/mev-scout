//! Source-adapter result contract for Stage 3.
//!
//! Every adapter returns a `SourceResult` even when it fails. The orchestrator
//! merges successful values and records errors, so one adapter can never zero
//! out a sibling adapter's output. Cursor/snapshot requests are explicit and
//! do not fabricate block ranges or timestamps.

use std::future::Future;

use serde::{Deserialize, Serialize};

use super::DiscoveredPool;

/// Kind of request described by a source run/window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    BlockRange,
    TimeRange,
    Cursor,
    Snapshot,
}

impl RequestKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BlockRange => "block_range",
            Self::TimeRange => "time_range",
            Self::Cursor => "cursor",
            Self::Snapshot => "snapshot",
        }
    }
}

/// What a provider's response actually proves about completeness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    Exhaustive,
    Bounded,
    ProviderLimited,
    Unknown,
}

impl Coverage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exhaustive => "exhaustive",
            Self::Bounded => "bounded",
            Self::ProviderLimited => "provider_limited",
            Self::Unknown => "unknown",
        }
    }
}

/// Failure taxonomy shared by on-chain and external adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    RateLimit,
    Timeout,
    RangeLimit,
    Auth,
    BadSchema,
    ProviderError,
    Cancelled,
}

impl FailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RateLimit => "rate_limit",
            Self::Timeout => "timeout",
            Self::RangeLimit => "range_limit",
            Self::Auth => "auth",
            Self::BadSchema => "bad_schema",
            Self::ProviderError => "provider_error",
            Self::Cancelled => "cancelled",
        }
    }

    /// Classify a provider error message conservatively. Unknown errors are
    /// `provider_error`, never silently treated as success.
    pub fn from_message(message: &str) -> Self {
        let lower = message.to_ascii_lowercase();
        if lower.contains("429") || lower.contains("rate limit") {
            Self::RateLimit
        } else if lower.contains("timeout") || lower.contains("timed out") {
            Self::Timeout
        } else if lower.contains("range") && lower.contains("limit") {
            Self::RangeLimit
        } else if lower.contains("403") || lower.contains("401") || lower.contains("access_denied")
        {
            Self::Auth
        } else if lower.contains("json") || lower.contains("schema") {
            Self::BadSchema
        } else {
            Self::ProviderError
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceError {
    pub kind: FailureKind,
    pub message: String,
}

impl SourceError {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// Observed request cost. Values are optional when a provider/client does not
/// expose the counter; zero never means "not measured".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCost {
    pub requests: Option<u64>,
    pub response_bytes: Option<u64>,
    pub retries: Option<u64>,
}

/// Result of one adapter invocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceResult<T> {
    pub source: String,
    pub request_kind: RequestKind,
    pub coverage: Coverage,
    pub from_block: Option<u64>,
    pub to_block: Option<u64>,
    pub cursor_key: Option<String>,
    pub snapshot_hash: Option<String>,
    pub values: Vec<T>,
    pub errors: Vec<SourceError>,
    pub cost: SourceCost,
}

impl<T> SourceResult<T> {
    pub fn new(source: impl Into<String>, request_kind: RequestKind) -> Self {
        Self {
            source: source.into(),
            request_kind,
            coverage: Coverage::Unknown,
            from_block: None,
            to_block: None,
            cursor_key: None,
            snapshot_hash: None,
            values: Vec::new(),
            errors: Vec::new(),
            cost: SourceCost::default(),
        }
    }

    pub fn ok(source: impl Into<String>, request_kind: RequestKind, values: Vec<T>) -> Self {
        let mut result = Self::new(source, request_kind);
        result.values = values;
        result
    }

    pub fn failed(
        source: impl Into<String>,
        request_kind: RequestKind,
        error: SourceError,
    ) -> Self {
        let mut result = Self::new(source, request_kind);
        result.errors.push(error);
        result
    }

    pub fn with_coverage(mut self, coverage: Coverage) -> Self {
        self.coverage = coverage;
        self
    }

    pub fn with_blocks(mut self, from: u64, to: u64) -> Self {
        self.from_block = Some(from);
        self.to_block = Some(to);
        self
    }

    pub fn add_error(&mut self, error: SourceError) {
        self.errors.push(error);
    }

    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// Append another result's values/errors. Used for per-DEX and provider
    /// shards: a failed shard never erases an already-successful one.
    pub fn extend(&mut self, other: Self) {
        self.values.extend(other.values);
        self.errors.extend(other.errors);
        self.cost.requests = merge_counter(self.cost.requests, other.cost.requests);
        self.cost.response_bytes =
            merge_counter(self.cost.response_bytes, other.cost.response_bytes);
        self.cost.retries = merge_counter(self.cost.retries, other.cost.retries);
        if self.coverage == Coverage::Unknown {
            self.coverage = other.coverage;
        }
    }
}

/// Common shape of a discovery adapter. Adapters return a [`SourceResult`]
/// instead of a bare vector so failures, bounded coverage, and cost remain
/// visible to the orchestrator. The trait is intentionally generic over the
/// snapshot adapters; block-range on-chain scans use the same result contract
/// through their window APIs.
pub trait DiscoveryAdapter: Send + Sync {
    fn name(&self) -> &'static str;

    fn request_kind(&self) -> RequestKind {
        RequestKind::Snapshot
    }

    fn fetch<'a>(
        &'a self,
        chain: &'a str,
        max_pools: Option<usize>,
        min_tvl: Option<f64>,
    ) -> impl Future<Output = SourceResult<DiscoveredPool>> + Send + 'a;
}

fn merge_counter(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_isolation_preserves_successful_values() {
        let mut first = SourceResult::ok("gt", RequestKind::Snapshot, vec![1, 2]);
        let failed = SourceResult::<i32>::failed(
            "dex",
            RequestKind::Cursor,
            SourceError::new(FailureKind::RateLimit, "HTTP 429"),
        );
        first.extend(failed);
        assert_eq!(first.values, vec![1, 2]);
        assert_eq!(first.errors.len(), 1);
        assert_eq!(first.errors[0].kind, FailureKind::RateLimit);
    }

    #[test]
    fn failure_taxonomy_is_conservative() {
        assert_eq!(
            FailureKind::from_message("HTTP 429"),
            FailureKind::RateLimit
        );
        assert_eq!(
            FailureKind::from_message("request timed out"),
            FailureKind::Timeout
        );
        assert_eq!(
            FailureKind::from_message("boom"),
            FailureKind::ProviderError
        );
    }
}
