//! Runtime RPC capability detection for local acquisition backends.
//!
//! Node support is never assumed. Every backend used by discovery is probed
//! against the configured provider pool before a job selects it, and an
//! unavailable method is reported as `false` rather than as zero throughput.

use alloy::primitives::B256;
use serde_json::json;

use crate::rpc::RpcClient;

/// Backends observed on the current node setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendCapabilities {
    /// `eth_getBlockReceipts` is callable for a concrete block number.
    pub block_receipts: bool,
    /// `eth_getTransactionReceipt` is callable (batched fallback is possible).
    pub transaction_receipts: bool,
    /// `eth_getLogs` is callable.
    pub get_logs: bool,
}

/// Backend selected from observed capabilities, with an explicit fallback
/// order. `Unavailable` is a reported state, not an empty successful result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptBackend {
    BlockReceipts,
    TransactionReceiptFallback,
    GetLogs,
    Unavailable,
}

impl BackendCapabilities {
    /// Probe all methods used by local pool discovery at `at_block`.
    pub async fn detect(rpc: &RpcClient, at_block: u64) -> Self {
        let block = format!("0x{at_block:x}");
        Self {
            block_receipts: rpc
                .supports_method("eth_getBlockReceipts", json!([block]))
                .await,
            transaction_receipts: rpc
                .supports_method("eth_getTransactionReceipt", json!([B256::ZERO.to_string()]))
                .await,
            get_logs: rpc
                .supports_method(
                    "eth_getLogs",
                    json!([{
                        "fromBlock": block,
                        "toBlock": block,
                        "topics": [],
                    }]),
                )
                .await,
        }
    }

    /// Select the receipt acquisition backend. `eth_getBlockReceipts` is the
    /// measured fast path; per-transaction receipts are the explicit fallback;
    /// `getLogs` remains the last resort because it is already deployed and
    /// measured in the existing pipeline.
    pub fn receipt_backend(self) -> ReceiptBackend {
        if self.block_receipts {
            ReceiptBackend::BlockReceipts
        } else if self.transaction_receipts {
            ReceiptBackend::TransactionReceiptFallback
        } else if self.get_logs {
            ReceiptBackend::GetLogs
        } else {
            ReceiptBackend::Unavailable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_order_is_explicit() {
        assert_eq!(
            BackendCapabilities {
                block_receipts: true,
                transaction_receipts: false,
                get_logs: true,
            }
            .receipt_backend(),
            ReceiptBackend::BlockReceipts
        );
        assert_eq!(
            BackendCapabilities {
                block_receipts: false,
                transaction_receipts: true,
                get_logs: true,
            }
            .receipt_backend(),
            ReceiptBackend::TransactionReceiptFallback
        );
        assert_eq!(
            BackendCapabilities {
                block_receipts: false,
                transaction_receipts: false,
                get_logs: true,
            }
            .receipt_backend(),
            ReceiptBackend::GetLogs
        );
        assert_eq!(
            BackendCapabilities {
                block_receipts: false,
                transaction_receipts: false,
                get_logs: false,
            }
            .receipt_backend(),
            ReceiptBackend::Unavailable
        );
    }
}
