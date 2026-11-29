//! Log bloom prefilter with conservative (no-false-negative) matching.
//!
//! A block bloom can rule out a log only when neither its address nor any of
//! its topics are present. Discovery uses the creation-topic set from the
//! decoders, so a `false` result is always safe: no pool-creation event
//! recognized by this build can exist in that block.

use alloy::primitives::{Address, Bloom, BloomInput, B256};

use super::creation_event_topics;

/// True when the block bloom may contain at least one recognized pool-creation
/// event. False means the block can be skipped without losing a pool.
pub fn bloom_may_contain_creation_log(bloom: &Bloom) -> bool {
    creation_event_topics()
        .iter()
        .any(|topic| bloom.contains_input(BloomInput::Raw(topic.as_slice())))
}

/// General-purpose address/topic check. An address match is enough: indexed
/// fields other than topic0 may vary while the emitting factory stays fixed.
pub fn bloom_may_contain_log(bloom: &Bloom, address: Address, topics: &[B256]) -> bool {
    bloom.contains_input(BloomInput::Raw(address.as_slice()))
        || topics
            .iter()
            .any(|topic| bloom.contains_input(BloomInput::Raw(topic.as_slice())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::address;

    #[test]
    fn bloom_prefilter_never_rejects_an_accrued_creation_topic() {
        for topic in creation_event_topics() {
            let mut bloom = Bloom::ZERO;
            bloom.accrue(BloomInput::Raw(topic.as_slice()));
            assert!(
                bloom_may_contain_creation_log(&bloom),
                "accrued creation topic {topic} must never be filtered out"
            );
        }
    }

    #[test]
    fn empty_bloom_rejects_creation_events() {
        assert!(!bloom_may_contain_creation_log(&Bloom::ZERO));
    }

    #[test]
    fn address_or_topic_match_is_conservative() {
        let factory = address!("1111111111111111111111111111111111111111");
        let mut bloom = Bloom::ZERO;
        bloom.accrue(BloomInput::Raw(factory.as_slice()));
        assert!(bloom_may_contain_log(&bloom, factory, &[]));
        assert!(!bloom_may_contain_log(&Bloom::ZERO, factory, &[B256::ZERO]));
    }
}
