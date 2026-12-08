#![allow(dead_code)]
//! ERC-20 Transfer and UniV2 Sync/Mint/Burn exclusion facts.
use crate::utils::topic_address;
use alloy::primitives::U256;

use crate::chain::events::TRANSFER_TOPIC;
use crate::data::LogData;
use crate::explorer::types::TransferFact;

/// Decode an ERC-20 Transfer fact from a receipt log.
pub fn decode_transfer(log: &LogData) -> Option<TransferFact> {
    if log.topics.len() < 3 || log.topics[0] != TRANSFER_TOPIC {
        return None;
    }
    if log.data.len() < 32 {
        return None;
    }
    Some(TransferFact {
        tx_index: 0,  // stamped by caller
        log_index: 0, // stamped by caller
        token: log.address,
        from: topic_address(log.topics[1]),
        to: topic_address(log.topics[2]),
        amount: U256::from_be_slice(&log.data[0..32]),
    })
}
