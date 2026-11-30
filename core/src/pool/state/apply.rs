use crate::data::ExecutedLog;
use crate::pool::decoders;
use crate::pool::math::consts::Q128_SHIFT;
use crate::pool::state::manager::PoolManager;
use crate::pool::state::pool_types::{PoolState, RateCacheEntry};
use crate::utils::u128_from_be_bytes;
use alloy::primitives::{Address, U256};

/// Event signature for Uniswap V2 Swap event
pub use crate::chain::events::V2_SWAP_TOPIC as SWAP_TOPIC;
/// Event signature for Uniswap V2 Sync event
pub(crate) use crate::chain::events::V2_SYNC_TOPIC as SYNC_TOPIC;

impl PoolManager {
    /// Update a V2 pool's reserves using amounts from a Swap event.
    pub fn apply_v2_swap(
        &mut self,
        address: &Address,
        amount0_in: u128,
        amount1_in: u128,
        amount0_out: u128,
        amount1_out: u128,
    ) {
        if let Some(PoolState::UniswapV2(state)) = self.pool_mut(address) {
            state.reserve0 = state
                .reserve0
                .wrapping_add(amount0_in)
                .wrapping_sub(amount0_out);
            state.reserve1 = state
                .reserve1
                .wrapping_add(amount1_in)
                .wrapping_sub(amount1_out);
        }
        // Solidly/Camelot stable pools are stored as CurvePoolState but emit V2-style events
        self.try_apply_v2_to_curve(address, |b| {
            b[0] = b[0].wrapping_add(amount0_in).wrapping_sub(amount0_out);
            b[1] = b[1].wrapping_add(amount1_in).wrapping_sub(amount1_out);
        });
    }

    /// Update a V2 pool's reserves from a Sync event (authoritative override).
    pub fn apply_v2_sync(&mut self, address: &Address, reserve0: u128, reserve1: u128) {
        if let Some(PoolState::UniswapV2(state)) = self.pool_mut(address) {
            state.reserve0 = reserve0;
            state.reserve1 = reserve1;
        }
        // Solidly/Camelot stable pools are stored as CurvePoolState but emit V2-style events
        self.try_apply_v2_to_curve(address, |b| {
            b[0] = reserve0;
            b[1] = reserve1;
        });
    }

    /// Update a V3/V4 pool's state from a Swap event.
    pub fn apply_v3_swap(
        &mut self,
        address: &Address,
        sqrt_price_x96: U256,
        tick: i32,
        liquidity: u128,
        amount0: i128,
        amount1: i128,
    ) {
        // V3 and V4 pools share the same swap logic
        match self.pool_mut(address) {
            Some(PoolState::UniswapV3(state))
            | Some(PoolState::UniswapV4(state))
            | Some(PoolState::PancakeInfinity(state)) => {
                state.sqrt_price_x96 = sqrt_price_x96;
                state.tick = tick;
                state.liquidity = liquidity;

                let fee_tier = state.info.fee_tier();
                if amount0 < 0 {
                    let input = amount0.unsigned_abs();
                    let fee = fee_tier.fee_on_amount(input);
                    if fee > 0 && liquidity > 0 {
                        let inc = (U256::from(fee) << Q128_SHIFT) / U256::from(liquidity);
                        state.fee_growth_global_0_x128 =
                            state.fee_growth_global_0_x128.saturating_add(inc);
                    }
                }
                if amount1 < 0 {
                    let input = amount1.unsigned_abs();
                    let fee = fee_tier.fee_on_amount(input);
                    if fee > 0 && liquidity > 0 {
                        let inc = (U256::from(fee) << Q128_SHIFT) / U256::from(liquidity);
                        state.fee_growth_global_1_x128 =
                            state.fee_growth_global_1_x128.saturating_add(inc);
                    }
                }
            }
            _ => {}
        }
    }

    /// Update a V3/V4 pool's tick liquidity from a Mint or Burn event.
    pub fn apply_v3_mint_burn(
        &mut self,
        address: &Address,
        tick_lower: i32,
        tick_upper: i32,
        amount: i128,
    ) {
        match self.pool_mut(address) {
            Some(PoolState::UniswapV3(state))
            | Some(PoolState::UniswapV4(state))
            | Some(PoolState::PancakeInfinity(state)) => {
                *state.ticks.entry(tick_lower).or_insert(0) += amount;
                *state.ticks.entry(tick_upper).or_insert(0) -= amount;
                if amount > 0 {
                    state.liquidity = state.liquidity.saturating_add(amount as u128);
                } else {
                    state.liquidity = state.liquidity.saturating_sub((-amount) as u128);
                }
            }
            _ => {}
        }
    }

    // Solidly/Camelot stable pools are stored as CurvePoolState but emit V2-style events.
    // Duplicated match arms are consolidated into this shared helper.
    fn try_apply_v2_to_curve(&mut self, address: &Address, update: impl FnOnce(&mut [u128])) {
        if let Some(PoolState::Curve(state)) = self.pool_mut(address) {
            if state.balances.len() >= 2 {
                update(&mut state.balances);
            }
        }
    }

    /// Process a list of executed logs from a single transaction, updating pool state
    /// for any Swap or Sync events emitted by tracked pools.
    ///
    /// Every tracked pool referenced by a log is marked dirty so incremental
    /// detection ([`ScanScope::Dirty`]) can restrict subsequent scans to the
    /// affected arbitrage pairs.
    pub fn update_from_logs(&mut self, logs: &[ExecutedLog]) {
        for log in logs {
            if log.topics.is_empty() {
                continue;
            }
            let target = if self.pools.contains_key(&log.address) {
                Some(log.address)
            } else {
                self.singleton_pool_for_log(log)
            };
            let Some(target) = target else {
                continue;
            };
            let mut routed_log;
            let log = if target == log.address {
                log
            } else {
                routed_log = log.clone();
                routed_log.address = target;
                &routed_log
            };
            // Any event on a tracked pool (swap, sync, mint, burn, …) may change
            // its pricing state — mark dirty before decoding.
            self.dirty_pools.insert(target);
            let topic0 = log.topics[0];

            // V2 Swap (also Solidly-family pools: identical four-amount data
            // layout, different topic0 — see `SOLIDLY_SWAP_TOPIC`).
            if topic0 == SWAP_TOPIC || topic0 == *decoders::SOLIDLY_SWAP_TOPIC {
                self.process_v2_swap_log(log);
                continue;
            }
            // V2 Sync
            if topic0 == SYNC_TOPIC {
                self.process_v2_sync_log(log);
                continue;
            }
            // V3/V4/Infinity Swap
            if topic0 == decoders::V3_SWAP_TOPIC
                || topic0 == *decoders::V4_SWAP_TOPIC
                || topic0 == *decoders::INF_CL_SWAP_TOPIC
            {
                self.process_v3_swap_log(log);
                continue;
            }
            // V3 Mint/Burn
            if topic0 == *decoders::V3_MINT_TOPIC || topic0 == decoders::V3_BURN_TOPIC {
                self.process_v3_mint_burn_log(log);
                continue;
            }
            // Curve TokenExchange
            if topic0 == *decoders::CURVE_TOKEN_EXCHANGE_TOPIC
                || topic0 == *decoders::CURVE_V2_TOKEN_EXCHANGE_TOPIC
            {
                self.process_curve_swap_log(log);
                continue;
            }
            // Balancer Swap
            if topic0 == *decoders::BALANCER_SWAP_TOPIC {
                self.process_balancer_swap_log(log);
                continue;
            }
            // Balancer cached-rate refresh (evidence for staleness tagging).
            if topic0 == *crate::chain::events::BALANCER_TOKEN_RATE_CACHE_UPDATED_TOPIC {
                self.process_balancer_rate_cache_log(log);
                continue;
            }
            // Trader Joe LB Swap
            if topic0 == *decoders::LB_SWAP_TOPIC {
                self.process_lb_swap_log(log);
                continue;
            }
            // Pendle Market Swap
            if topic0 == *decoders::PENDLE_SWAP_TOPIC {
                self.process_pendle_swap_log(log);
                continue;
            }
            // Fluid DEX pool Swap
            if topic0 == *decoders::FLUID_SWAP_TOPIC {
                self.process_fluid_swap_log(log);
                continue;
            }
            // Metric V2 Swap
            if topic0 == *decoders::METRIC_SWAP_TOPIC {
                self.process_metric_swap_log(log);
                continue;
            }
        }
    }

    fn singleton_pool_for_log(&self, log: &ExecutedLog) -> Option<Address> {
        self.pools.iter().find_map(|(address, state)| {
            let (emitter, pool_id) = match state {
                PoolState::UniswapV4(v4) => (v4.info.factory, v4.info.pool_id),
                PoolState::PancakeInfinity(infinity) => {
                    (infinity.info.factory, infinity.info.pool_id)
                }
                PoolState::Balancer(balancer) => (
                    balancer.info.factory,
                    balancer.pool_id.or(balancer.info.pool_id),
                ),
                _ => return None,
            };
            let pool_id = pool_id?;
            (emitter == Some(log.address)
                && log.topics.iter().any(|topic| topic.as_slice() == pool_id))
            .then_some(*address)
        })
    }

    fn process_v2_swap_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if log.data.len() < 128 {
            return;
        }
        let amt0_in = u128_from_be_bytes(&log.data[..32]);
        let amt1_in = u128_from_be_bytes(&log.data[32..64]);
        let amt0_out = u128_from_be_bytes(&log.data[64..96]);
        let amt1_out = u128_from_be_bytes(&log.data[96..128]);
        self.apply_v2_swap(&log.address, amt0_in, amt1_in, amt0_out, amt1_out);
    }

    fn process_v2_sync_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if log.data.len() < 64 {
            return;
        }
        let r0 = u128_from_be_bytes(&log.data[..32]);
        let r1 = u128_from_be_bytes(&log.data[32..64]);
        self.apply_v2_sync(&log.address, r0, r1);
    }

    fn process_v3_swap_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if let Some(decoded) = if log.topics[0] == decoders::V3_SWAP_TOPIC {
            decoders::decode_v3_swap(log)
        } else {
            decoders::decode_singleton_swap(log)
        } {
            self.apply_v3_swap(
                &log.address,
                decoded.sqrt_price_x96,
                decoded.tick,
                decoded.liquidity,
                decoded.amount0,
                decoded.amount1,
            );
        }
    }

    fn process_v3_mint_burn_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if let Some(decoded) = decoders::decode_v3_mint_burn(log) {
            self.apply_v3_mint_burn(
                &log.address,
                decoded.tick_lower,
                decoded.tick_upper,
                decoded.amount,
            );
        }
    }

    fn process_curve_swap_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if let Some(decoded) = decoders::decode_curve_swap(log) {
            if let Some(PoolState::Curve(state)) = self.pool_mut(&log.address) {
                let coin_sold = decoded.coin_sold as usize;
                let coin_bought = decoded.coin_bought as usize;
                if coin_sold < state.balances.len() && coin_bought < state.balances.len() {
                    state.balances[coin_sold] =
                        state.balances[coin_sold].saturating_add(decoded.amount_sold);
                    state.balances[coin_bought] =
                        state.balances[coin_bought].saturating_sub(decoded.amount_bought);
                }
            }
        }
    }

    fn process_balancer_swap_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if let Some(decoded) = decoders::decode_balancer_swap(log) {
            if let Some(PoolState::Balancer(state)) = self.pool_mut(&log.address) {
                let idx_in = state.token_index.get(&decoded.token_in);
                let idx_out = state.token_index.get(&decoded.token_out);
                if let (Some(&i_in), Some(&i_out)) = (idx_in, idx_out) {
                    if i_in < state.balances.len() && i_out < state.balances.len() {
                        state.balances[i_in] =
                            state.balances[i_in].saturating_add(decoded.amount_in);
                        state.balances[i_out] =
                            state.balances[i_out].saturating_sub(decoded.amount_out);
                    }
                }
            }
        }
    }

    /// Record a Balancer `TokenRateCacheUpdated(uint256 indexed tokenIndex, uint256 rate)`.
    fn process_balancer_rate_cache_log(&mut self, log: &ExecutedLog) {
        if log.topics.len() < 2 || log.data.len() < 32 {
            return;
        }
        let idx = U256::from_be_slice(log.topics[1].as_slice()).saturating_to::<usize>();
        let rate = u128_from_be_bytes(&log.data[..32]);
        if let Some(PoolState::Balancer(state)) = self.pool_mut(&log.address) {
            if idx < state.rate_cache.len() {
                state.rate_cache[idx] = Some(RateCacheEntry {
                    rate_wad: rate,
                    block: 0,
                });
            }
        }
    }

    /// Update a Trader Joe LB pool's state from a Swap event.
    pub fn apply_lb_swap(
        &mut self,
        address: &Address,
        token_in: Address,
        _token_out: Address,
        amount_in: u128,
        amount_out: u128,
    ) {
        if let Some(PoolState::TraderJoeLB(state)) = self.pool_mut(address) {
            if token_in == state.info.token0 {
                // Swapping token0 (X) for token1 (Y): X increases, Y decreases
                state.reserve_x = state.reserve_x.saturating_add(amount_in);
                state.reserve_y = state.reserve_y.saturating_sub(amount_out);
            } else if token_in == state.info.token1 {
                // Swapping token1 (Y) for token0 (X): Y increases, X decreases
                state.reserve_y = state.reserve_y.saturating_add(amount_in);
                state.reserve_x = state.reserve_x.saturating_sub(amount_out);
            }
        }
    }

    /// Update a Pendle AMM pool's state from a Swap event.
    pub fn apply_pendle_swap(
        &mut self,
        address: &Address,
        is_net_pt_out: bool,
        amount_in: u128,
        amount_out: u128,
    ) {
        if let Some(PoolState::Pendle(state)) = self.pool_mut(address) {
            if is_net_pt_out {
                // User receives PT: SY goes in, PT comes out
                // total_sy += amount_in, total_pt -= amount_out
                state.total_sy = state.total_sy.saturating_add(amount_in);
                state.total_pt = state.total_pt.saturating_sub(amount_out);
            } else {
                // User receives SY: PT goes in, SY comes out
                // total_pt += amount_in, total_sy -= amount_out
                state.total_pt = state.total_pt.saturating_add(amount_in);
                state.total_sy = state.total_sy.saturating_sub(amount_out);
            }
        }
    }

    fn process_lb_swap_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if let Some(decoded) = decoders::decode_lb_swap(log) {
            if let Some(PoolState::TraderJoeLB(state)) = self.pools.get(&log.address) {
                let (token_in, token_out) = if decoded.swap_for_y {
                    (state.info.token0, state.info.token1)
                } else {
                    (state.info.token1, state.info.token0)
                };
                self.apply_lb_swap(
                    &log.address,
                    token_in,
                    token_out,
                    decoded.amount_in,
                    decoded.amount_out,
                );
            }
        }
    }

    fn process_pendle_swap_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if let Some(decoded) = decoders::decode_pendle_swap(log) {
            self.apply_pendle_swap(
                &log.address,
                decoded.is_net_pt_out,
                decoded.amount_in,
                decoded.amount_out,
            );
        }
    }

    fn process_fluid_swap_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if let Some(decoded) = decoders::decode_fluid_swap(log) {
            self.apply_fluid_swap(
                &log.address,
                decoded.swap0to1,
                decoded.amount_in,
                decoded.amount_out,
            );
        }
    }

    fn process_metric_swap_log(&mut self, log: &ExecutedLog) {
        if !self.pools.contains_key(&log.address) {
            return;
        }
        if let Some(decoded) = decoders::decode_metric_swap(log) {
            self.apply_metric_swap(&log.address, decoded.new_tick, decoded.new_position_in_bin);
        }
    }

    /// Update a Fluid DEX pool's last-observed swap flow.
    pub fn apply_fluid_swap(
        &mut self,
        address: &Address,
        swap0to1: bool,
        amount_in: u128,
        amount_out: u128,
    ) {
        if let Some(PoolState::Fluid(state)) = self.pool_mut(address) {
            state.last_swap0to1 = swap0to1;
            state.last_amount_in = amount_in;
            state.last_amount_out = amount_out;
        }
    }

    /// Update a Metric V2 pool's last-observed tick / bin position.
    pub fn apply_metric_swap(&mut self, address: &Address, new_tick: i16, position_in_bin: u128) {
        if let Some(PoolState::Metric(state)) = self.pool_mut(address) {
            state.tick = new_tick;
            state.position_in_bin = position_in_bin;
        }
    }
}
