//! Same-block bid / inclusion model for the paper bot.
//!
//! A real searcher does not win every profitable opportunity it detects: it
//! bids a share of the profit to the builder and can still lose the auction to
//! a faster or richer competitor. The legacy ledger booked every gated
//! candidate as an unconditional win, which makes paper P&L optimistic.
//!
//! This module models the bid decision in isolation so both the ledger and the
//! reporting layer can share one vocabulary. The default
//! ([`CompetitionModel::Off`]) is byte-identical to the old behaviour: every
//! gated candidate wins with a zero bid, so existing sessions and backtests do
//! not change.
//!
//! The probabilistic model is deterministic: the per-order competitor draw is
//! derived from a session seed and the stable [`order_id`](super::order_id), so
//! replays and tests are reproducible without a RNG dependency.

use serde::{Deserialize, Serialize};

/// Result of the bid/inclusion step for one candidate that passed the ledger
/// gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InclusionOutcome {
    /// Our bid won the same-block auction.
    ///
    /// `bid_wei` is the extra builder tip paid on top of network gas. The
    /// ledger books `net = gross - gas - bid_wei`.
    Won { bid_wei: u128 },
    /// A competitor outbid us. Nothing is paid and no profit is booked.
    Outbid {
        our_bid_wei: u128,
        winning_bid_wei: u128,
    },
    /// We chose not to submit: the bid would leave no positive profit after
    /// keeping [`BidPolicy::min_profit_wei`].
    NotIncluded,
}

/// How competitors are modelled in the same-block inclusion auction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CompetitionModel {
    /// No auction: every gated candidate wins with a zero bid (legacy).
    #[default]
    Off,
    /// Deterministic per-order draw: win iff the competitor's implied profit
    /// share is below our effective bid share. Reproducible from `seed`.
    Probabilistic,
    /// We always win at the configured bid (optimistic upper bound).
    AlwaysWin,
}

impl CompetitionModel {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "probabilistic" | "prob" | "auction" => Some(Self::Probabilistic),
            "always_win" | "always-win" | "win" => Some(Self::AlwaysWin),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Probabilistic => "probabilistic",
            Self::AlwaysWin => "always_win",
        }
    }
}

impl std::fmt::Display for CompetitionModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Bid/competition knobs for a paper session (from `[paper]` config).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BidPolicy {
    pub model: CompetitionModel,
    /// Fraction of gross profit offered to the builder (`0.0..=1.0`).
    pub bid_share: f64,
    /// Keep at least this much net profit after paying the bid (wei).
    pub min_profit_wei: u128,
    /// Deterministic draw seed for [`CompetitionModel::Probabilistic`].
    pub seed: u64,
}

impl Default for BidPolicy {
    fn default() -> Self {
        Self {
            model: CompetitionModel::Off,
            bid_share: 0.0,
            min_profit_wei: 0,
            seed: 0,
        }
    }
}

impl BidPolicy {
    /// Legacy policy: every gated candidate wins with a zero bid.
    pub fn off() -> Self {
        Self::default()
    }

    pub fn is_off(&self) -> bool {
        self.model == CompetitionModel::Off
    }

    /// Configured bid as integer basis points of gross profit, clamped to the
    /// valid `0..=10_000` range. A non-finite value is treated as zero.
    fn bid_bps(&self) -> u128 {
        let share = if self.bid_share.is_finite() {
            self.bid_share.clamp(0.0, 1.0)
        } else {
            0.0
        };
        (share * 10_000.0).round() as u128
    }

    /// Decide inclusion for one candidate.
    ///
    /// `gross` and `net` are the pre-bid ledger values (`net = gross - gas`).
    /// The returned bid is already capped so `net - bid >= min_profit_wei`.
    pub fn decide(&self, order: &str, gross: u128, net: i128) -> InclusionOutcome {
        if self.is_off() {
            return InclusionOutcome::Won { bid_wei: 0 };
        }
        let net_u = match u128::try_from(net) {
            Ok(v) => v,
            Err(_) => return InclusionOutcome::NotIncluded,
        };
        // No room to bid and still keep the required profit.
        if net_u <= self.min_profit_wei {
            return InclusionOutcome::NotIncluded;
        }
        let cap = net_u - self.min_profit_wei;
        let planned = gross.saturating_mul(self.bid_bps()) / 10_000;
        let our_bid = planned.min(cap);
        if our_bid == 0 || our_bid >= net_u {
            return InclusionOutcome::NotIncluded;
        }

        // Win probability tracks the *effective* share we actually pay, so a
        // bid capped by `min_profit_wei` honestly loses more often.
        let effective_bps = our_bid.saturating_mul(10_000) / gross.max(1);

        match self.model {
            CompetitionModel::Off => InclusionOutcome::Won { bid_wei: 0 },
            CompetitionModel::AlwaysWin => InclusionOutcome::Won { bid_wei: our_bid },
            CompetitionModel::Probabilistic => {
                let draw_bps = draw_bps(self.seed, order);
                if draw_bps < effective_bps {
                    InclusionOutcome::Won { bid_wei: our_bid }
                } else {
                    let winning = gross.saturating_mul(draw_bps) / 10_000;
                    InclusionOutcome::Outbid {
                        our_bid_wei: our_bid,
                        winning_bid_wei: winning.max(our_bid),
                    }
                }
            }
        }
    }
}

/// Deterministic competitor draw in `0..10_000` (basis points of gross profit).
///
/// FNV-1a over the stable order id, mixed with the session seed, then finalised
/// with a splitmix64 step. No external RNG so a session replays identically.
fn draw_bps(seed: u64, order: &str) -> u128 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for byte in order.as_bytes() {
        h ^= u64::from(*byte);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    (h % 10_000) as u128
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_always_wins_with_zero_bid() {
        let p = BidPolicy::off();
        for i in 0..64 {
            let order = format!("order-{i}");
            assert_eq!(
                p.decide(&order, 10_000, 9_000),
                InclusionOutcome::Won { bid_wei: 0 }
            );
        }
    }

    #[test]
    fn always_win_pays_the_configured_share() {
        let p = BidPolicy {
            model: CompetitionModel::AlwaysWin,
            bid_share: 0.4,
            min_profit_wei: 0,
            seed: 0,
        };
        // 40% of 10_000 gross = 4_000 bid.
        assert_eq!(
            p.decide("x", 10_000, 9_000),
            InclusionOutcome::Won { bid_wei: 4_000 }
        );
    }

    #[test]
    fn bid_is_capped_to_keep_min_profit() {
        let p = BidPolicy {
            model: CompetitionModel::AlwaysWin,
            bid_share: 0.9,
            min_profit_wei: 5_000,
            seed: 0,
        };
        // 90% of 10_000 = 9_000 planned, but net 9_000 - min 5_000 caps it at 4_000.
        assert_eq!(
            p.decide("x", 10_000, 9_000),
            InclusionOutcome::Won { bid_wei: 4_000 }
        );
    }

    #[test]
    fn not_included_when_net_cannot_cover_min_profit() {
        let p = BidPolicy {
            model: CompetitionModel::AlwaysWin,
            bid_share: 0.5,
            min_profit_wei: 5_000,
            seed: 0,
        };
        // net 4_000 <= min_profit 5_000: nothing left to bid with.
        assert_eq!(p.decide("x", 6_000, 4_000), InclusionOutcome::NotIncluded);
    }

    #[test]
    fn not_included_on_non_positive_net() {
        let p = BidPolicy {
            model: CompetitionModel::Probabilistic,
            bid_share: 0.5,
            min_profit_wei: 0,
            seed: 0,
        };
        assert_eq!(p.decide("x", 1_000, 0), InclusionOutcome::NotIncluded);
        assert_eq!(p.decide("x", 1_000, -5), InclusionOutcome::NotIncluded);
    }

    #[test]
    fn probabilistic_is_deterministic_for_a_seed() {
        let p = BidPolicy {
            model: CompetitionModel::Probabilistic,
            bid_share: 0.5,
            min_profit_wei: 0,
            seed: 42,
        };
        let a = p.decide("order-a", 10_000, 9_000);
        let b = p.decide("order-a", 10_000, 9_000);
        assert_eq!(a, b);
        // And a different seed changes at least some outcomes.
        let q = BidPolicy { seed: 7, ..p };
        let differs = (0..128).any(|i| {
            let order = format!("order-{i}");
            p.decide(&order, 10_000, 9_000) != q.decide(&order, 10_000, 9_000)
        });
        assert!(differs, "seed had no effect on the draw");
    }

    #[test]
    fn probabilistic_win_rate_tracks_bid_share() {
        let p = BidPolicy {
            model: CompetitionModel::Probabilistic,
            bid_share: 0.5,
            min_profit_wei: 0,
            seed: 1234,
        };
        let trials = 4_000u32;
        let mut wins = 0u32;
        let mut outbid = 0u32;
        for i in 0..trials {
            match p.decide(&format!("order-{i}"), 10_000, 9_000) {
                InclusionOutcome::Won { bid_wei } => {
                    assert_eq!(bid_wei, 5_000);
                    wins += 1;
                }
                InclusionOutcome::Outbid {
                    our_bid_wei,
                    winning_bid_wei,
                } => {
                    assert!(winning_bid_wei >= our_bid_wei);
                    outbid += 1;
                }
                InclusionOutcome::NotIncluded => unreachable!("positive net must submit"),
            }
        }
        assert_eq!(wins + outbid, trials);
        let rate = f64::from(wins) / f64::from(trials);
        assert!(
            (0.45..0.55).contains(&rate),
            "win rate {rate} drifted from bid share 0.5"
        );
    }

    #[test]
    fn higher_bid_share_wins_more_often() {
        let base = BidPolicy {
            model: CompetitionModel::Probabilistic,
            bid_share: 0.0,
            min_profit_wei: 0,
            seed: 9,
        };
        let low = BidPolicy {
            bid_share: 0.6,
            ..base
        };
        let high = BidPolicy {
            bid_share: 0.9,
            ..base
        };
        let wins = |p: &BidPolicy| {
            (0..1_000)
                .filter(|i| {
                    matches!(
                        p.decide(&format!("o{i}"), 10_000, 9_500),
                        InclusionOutcome::Won { .. }
                    )
                })
                .count()
        };
        let low_wins = wins(&low);
        let high_wins = wins(&high);
        assert!(
            high_wins > low_wins,
            "higher share should win more: {high_wins} vs {low_wins}"
        );
    }
}
