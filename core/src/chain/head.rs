//! Canonical-head observation shared by the live loop and the paper reconciler.
//!
//! Both the detector (`jobs/live.rs`) and the paper ops layer need the same
//! answer to "did the chain move forward, stay put, or get replaced?" Keeping
//! one vocabulary avoids two subtly different reorg definitions drifting apart.

use alloy::primitives::B256;

/// One canonical head as observed by a loop: the tip's number and hash plus its
/// parent hash, all taken from a single header request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadObservation {
    pub number: u64,
    pub hash: B256,
    pub parent_hash: B256,
}

/// Canonical-head transition observed by a loop.
///
/// `rewind_to` is the highest block the caller may still trust, so replay must
/// restart at `rewind_to + 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadTransition {
    First,
    Advanced,
    Unchanged,
    Reorg { rewind_to: u64 },
    Unknown,
}

/// Classify the new head against the last one the loop processed.
///
/// `ancestor_hash` is the canonical hash at the previous head's height, fetched
/// only when polling skipped blocks (`gap > 1`). Without it a gap stays
/// `Advanced`; the discovery-side durable-hash check owns that decision then.
pub fn canonical_head_transition(
    previous: Option<HeadObservation>,
    current: HeadObservation,
    ancestor_hash: Option<B256>,
) -> HeadTransition {
    let Some(previous) = previous else {
        return HeadTransition::First;
    };
    if current.number < previous.number {
        return HeadTransition::Reorg {
            rewind_to: current.number.saturating_sub(1),
        };
    }
    if current.number == previous.number {
        return if current.hash == previous.hash {
            HeadTransition::Unchanged
        } else {
            HeadTransition::Reorg {
                rewind_to: current.number.saturating_sub(1),
            }
        };
    }
    if current.number == previous.number + 1 {
        // A one-block advance must extend the block we already processed.
        return if current.parent_hash == previous.hash {
            HeadTransition::Advanced
        } else {
            HeadTransition::Reorg {
                rewind_to: previous.number.saturating_sub(1),
            }
        };
    }
    // Polling skipped heights: the previous tip's block itself must still be
    // canonical before the gap can be treated as ordinary progress.
    match ancestor_hash {
        Some(hash) if hash != previous.hash => HeadTransition::Reorg {
            rewind_to: previous.number.saturating_sub(1),
        },
        _ => HeadTransition::Advanced,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(number: u64, hash_byte: u8, parent_byte: u8) -> HeadObservation {
        HeadObservation {
            number,
            hash: B256::repeat_byte(hash_byte),
            parent_hash: B256::repeat_byte(parent_byte),
        }
    }

    #[test]
    fn first_observation_is_not_a_reorg() {
        assert_eq!(
            canonical_head_transition(None, obs(100, 1, 0), None),
            HeadTransition::First
        );
    }

    #[test]
    fn repeated_head_is_unchanged() {
        let head = obs(100, 1, 0);
        assert_eq!(
            canonical_head_transition(Some(head), head, None),
            HeadTransition::Unchanged
        );
    }

    #[test]
    fn one_block_advance_extends_the_processed_tip() {
        assert_eq!(
            canonical_head_transition(Some(obs(100, 1, 0)), obs(101, 2, 1), None),
            HeadTransition::Advanced
        );
        // A parent that is not the processed tip means the previous head was
        // replaced while the height moved forward.
        assert_eq!(
            canonical_head_transition(Some(obs(100, 1, 0)), obs(101, 2, 9), None),
            HeadTransition::Reorg { rewind_to: 99 }
        );
    }

    #[test]
    fn same_height_hash_change_rewinds_one_block() {
        assert_eq!(
            canonical_head_transition(Some(obs(100, 1, 0)), obs(100, 2, 0), None),
            HeadTransition::Reorg { rewind_to: 99 }
        );
    }

    #[test]
    fn backwards_tip_rewinds_below_its_own_height() {
        assert_eq!(
            canonical_head_transition(Some(obs(100, 1, 0)), obs(99, 3, 2), None),
            HeadTransition::Reorg { rewind_to: 98 }
        );
    }

    #[test]
    fn skipped_heights_are_trusted_only_after_reverifying_the_previous_tip() {
        let previous = Some(obs(100, 1, 0));
        let current = obs(108, 4, 3);
        assert_eq!(
            canonical_head_transition(previous, current, Some(B256::repeat_byte(1))),
            HeadTransition::Advanced
        );
        // Block 100 was replaced, so the whole 8-block gap must be replayed.
        assert_eq!(
            canonical_head_transition(previous, current, Some(B256::repeat_byte(8))),
            HeadTransition::Reorg { rewind_to: 99 }
        );
        // Without an ancestor hash the gap stays optimistic.
        assert_eq!(
            canonical_head_transition(previous, current, None),
            HeadTransition::Advanced
        );
    }
}
