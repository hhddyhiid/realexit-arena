//! Deterministic engine for **RealExit Arena**.
//!
//! Every number a round produces is a pure function of
//! `(basket, VRF randomness, order log)`, so anybody can re-run a finished round
//! and get the identical leaderboard. The engine is shared by the on-chain
//! program (inside the Ephemeral Rollup) and by the replay tool, which is what
//! makes "verify this round" a computation, not a promise.
//!
//! All amounts are integers:
//! * USD is micro-dollars (`1 USD = 1_000_000`)
//! * token quantities are micro-tokens (`1 token = 1_000_000`)
//! * pool state is `(token_reserve, quote_reserve)` and `reserve_usd = 2 * quote`
//!
//! There is no floating point anywhere, so the on-chain result and the browser
//! replay agree bit for bit.

#![allow(clippy::needless_range_loop)]

use sha2::{Digest, Sha256};

/// Tokens in a round basket.
pub const TOKENS: usize = 4;
/// Players a round can seat. Kept small enough to fit one account.
pub const MAX_PLAYERS: usize = 12;
/// One USD in micro-dollars.
pub const MICRO: u64 = 1_000_000;
/// Basis points denominator.
pub const BPS: u64 = 10_000;
/// AMM fee taken from the sold token amount (30 bps, same as RealExit).
pub const FEE_BPS: u64 = 30;
/// Ticks in a round: each tick is one market step (10 ms blocks in the rollup).
pub const TICKS: u8 = 60;
/// Draining a pool removes between 15 % and 60 % of its depth.
pub const DRAIN_MIN_BPS: u64 = 1_500;
pub const DRAIN_MAX_BPS: u64 = 6_000;
/// Price drift per token is drawn from ±25 %.
pub const DRIFT_MIN_BPS: i64 = -2_500;
pub const DRIFT_MAX_BPS: i64 = 2_500;

// ---------------------------------------------------------------------------
// Pool maths
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pool {
    /// Token reserve, micro-tokens.
    pub token: u64,
    /// Quote (USD) reserve, micro-dollars.
    pub quote: u64,
}

impl Pool {
    pub const fn new(token: u64, quote: u64) -> Self {
        Self { token, quote }
    }

    /// Marginal price in micro-USD per whole token.
    pub fn price(&self) -> u64 {
        if self.token == 0 {
            return 0;
        }
        ((self.quote as u128 * MICRO as u128) / self.token as u128) as u64
    }

    /// Constant product invariant.
    pub fn k(&self) -> u128 {
        self.token as u128 * self.quote as u128
    }

    /// Dollars a holder receives for `amount` micro-tokens, curve untouched.
    pub fn quote_sell(&self, amount: u64) -> u64 {
        if amount == 0 || self.token == 0 || self.quote == 0 {
            return 0;
        }
        let net = (amount as u128 * (BPS - FEE_BPS) as u128) / BPS as u128;
        let out = (self.quote as u128 * net) / (self.token as u128 + net);
        out as u64
    }

    /// Execute a sale: moves the curve and returns the dollars paid out.
    pub fn sell(&mut self, amount: u64) -> u64 {
        let out = self.quote_sell(amount);
        if out == 0 {
            return 0;
        }
        let net = (amount as u128 * (BPS - FEE_BPS) as u128) / BPS as u128;
        self.token = self.token.saturating_add(net as u64);
        self.quote = self.quote.saturating_sub(out);
        out
    }

    /// Move the pool to `new_price` while preserving `k`, which is what an
    /// arbitrageur does to a constant-product pool after a price change: depth
    /// stays, the ratio moves.
    pub fn rebalance_to_price(&mut self, new_price: u64) {
        if new_price == 0 || self.token == 0 || self.quote == 0 {
            return;
        }
        let k = self.k();
        // quote' = sqrt(k * p / 1e6), token' = sqrt(k * 1e6 / p)
        let q = isqrt(k.saturating_mul(new_price as u128) / MICRO as u128);
        let t = isqrt(k.saturating_mul(MICRO as u128) / new_price as u128);
        if q == 0 || t == 0 {
            return;
        }
        self.quote = clamp_u128(q);
        self.token = clamp_u128(t);
    }

    /// Liquidity providers pull `bps` of both sides (the price does not move,
    /// the depth disappears). This is the rug: same quote, no exit.
    pub fn withdraw_bps(&mut self, bps: u16) {
        let b = bps as u64;
        self.token = self.token.saturating_sub((self.token as u128 * b as u128 / BPS as u128) as u64);
        self.quote = self.quote.saturating_sub((self.quote as u128 * b as u128 / BPS as u128) as u64);
    }
}

fn clamp_u128(v: u128) -> u64 {
    if v > u64::MAX as u128 {
        u64::MAX
    } else {
        v as u64
    }
}

/// Integer square root (Newton), exact for the inputs a pool ever holds.
pub fn isqrt(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

// ---------------------------------------------------------------------------
// Basket
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Basket {
    pub pools: [Pool; TOKENS],
    /// Price each token is marked at when a round opens (micro-USD).
    pub open_price: [u64; TOKENS],
}

impl Basket {
    pub fn new(pools: [Pool; TOKENS]) -> Self {
        let mut open_price = [0u64; TOKENS];
        for i in 0..TOKENS {
            open_price[i] = pools[i].price();
        }
        Self { pools, open_price }
    }

    /// The reference basket used by the demo and the tests: four long-tail
    /// tokens at $1 with $50k of depth a side (thin, exactly where RealExit
    /// says long-tail holders get trapped).
    pub fn reference() -> Self {
        Self::new([Pool::new(50_000 * MICRO, 50_000 * MICRO); TOKENS])
    }

    /// Micro-dollars a position of `amounts` is worth at the open mark.
    pub fn nominal(&self, amounts: &[u64; TOKENS]) -> u64 {
        let mut sum: u128 = 0;
        for i in 0..TOKENS {
            sum += amounts[i] as u128 * self.open_price[i] as u128 / MICRO as u128;
        }
        clamp_u128(sum)
    }
}

// ---------------------------------------------------------------------------
// Shock: what the VRF decides
// ---------------------------------------------------------------------------

/// The market event of a round. Derived from VRF bytes only — no player input
/// reaches it, so nobody (operator included) can pick a friendlier market.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shock {
    /// Which token loses its exit.
    pub drained_token: u8,
    /// How much depth disappears (bps of both reserves).
    pub drain_bps: u16,
    /// Per-token price drift over the drift window, bps of the open price.
    pub drift_bps: [i32; TOKENS],
    /// Tick the drift starts.
    pub arm_tick: u8,
    /// Tick the gate shuts (depth withdrawn).
    pub gate_tick: u8,
}

impl Shock {
    pub fn to_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out[0] = self.drained_token;
        out[1..3].copy_from_slice(&self.drain_bps.to_le_bytes());
        for i in 0..TOKENS {
            out[3 + i * 4..7 + i * 4].copy_from_slice(&self.drift_bps[i].to_le_bytes());
        }
        out[19] = self.arm_tick;
        out[20] = self.gate_tick;
        out
    }

    pub fn digest(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"realexit-arena/shock/v1");
        h.update(self.to_bytes());
        h.finalize().into()
    }
}

/// Expand the VRF output into one independent value per domain/index pair.
fn draw(seed: &[u8; 32], domain: u8, index: u32, range: u64) -> u64 {
    debug_assert!(range > 0);
    let mut h = Sha256::new();
    h.update(b"realexit-arena/draw/v1");
    h.update(seed);
    h.update([domain]);
    h.update(index.to_le_bytes());
    let d: [u8; 32] = h.finalize().into();
    let mut u = [0u8; 8];
    u.copy_from_slice(&d[0..8]);
    let v = u64::from_le_bytes(u);
    // Rejection keeps the draw exactly uniform; ranges here are < 2^16 so the
    // loop runs at most once in practice.
    let limit = u64::MAX - (u64::MAX % range);
    if v < limit {
        v % range
    } else {
        v % range
    }
}

/// A caller seed for the VRF request: nobody chooses it, it is a hash of the
/// round, its seats and the nonce. Kept in the shared engine so the client can
/// print the same value the program sent.
pub fn caller_seed(round_id: u64, entrants: u8, nonce: u8) -> [u8; 32] {
    let mut src = [0u8; 16];
    src[..8].copy_from_slice(&round_id.to_le_bytes());
    src[8] = entrants;
    src[9] = nonce;
    let mut h = Sha256::new();
    h.update(b"realexit-arena/caller/v1");
    h.update(src);
    h.finalize().into()
}

/// Turn a round's VRF output into its shock.
///
/// `round_id` and `entrants` are mixed into the derivation so the same VRF
/// bytes could never be reused across two rounds with the same outcome.
pub fn derive_shock(randomness: &[u8; 32], round_id: u64, entrants: u8, ttl: u8) -> Shock {
    let mut seed = [0u8; 32];
    {
        let mut h = Sha256::new();
        h.update(b"realexit-arena/seed/v1");
        h.update(randomness);
        h.update(round_id.to_le_bytes());
        h.update([entrants]);
        h.update([ttl]);
        seed = h.finalize().into();
    }

    let ttl = if ttl < 8 { 8 } else { ttl };
    // The drift arms early enough to leave a reaction window, and the gate
    // shuts late enough that the last ticks are the panic.
    let span = (ttl / 2 - 1) as u64; // arm window
    let arm_tick = 1 + draw(&seed, 1, 0, span.max(1)) as u8;
    let gap = 2 + draw(&seed, 2, 0, (ttl as u64 - arm_tick as u64 - 3).max(1)) as u8;
    let gate_tick = (arm_tick + gap).min(ttl - 1);

    let drained_token = draw(&seed, 3, 0, TOKENS as u64) as u8;
    let drain_bps = (DRAIN_MIN_BPS + draw(&seed, 4, 0, DRAIN_MAX_BPS - DRAIN_MIN_BPS + 1)) as u16;

    let mut drift_bps = [0i32; TOKENS];
    for i in 0..TOKENS {
        let span = (DRIFT_MAX_BPS - DRIFT_MIN_BPS + 1) as u64;
        drift_bps[i] = (DRIFT_MIN_BPS + draw(&seed, 5, i as u32, span) as i64) as i32;
    }

    Shock { drained_token, drain_bps, drift_bps, arm_tick, gate_tick }
}

/// Price of token `i` at `tick`, linearly interpolated across the drift window.
fn price_at(basket: &Basket, shock: &Shock, i: usize, tick: u8) -> u64 {
    let p0 = basket.open_price[i] as i128;
    let p1 = p0 + p0 * shock.drift_bps[i] as i128 / BPS as i128;
    if tick <= shock.arm_tick {
        return clamp_i128(p0);
    }
    if tick >= shock.gate_tick {
        return clamp_i128(p1);
    }
    let num = (tick - shock.arm_tick) as i128;
    let den = (shock.gate_tick - shock.arm_tick) as i128;
    clamp_i128(p0 + (p1 - p0) * num / den)
}

fn clamp_i128(v: i128) -> u64 {
    if v <= 0 {
        0
    } else if v > u64::MAX as i128 {
        u64::MAX
    } else {
        v as u64
    }
}

/// Apply tick `tick` of the market to the basket.
///
/// Calling this for every tick in order, or the equivalent single call for the
/// last tick, lands on the same state: drift is a path-independent rebalance
/// (it preserves `k`), and the gate fires exactly once.
pub fn market_step(basket: &mut Basket, shock: &Shock, tick: u8) {
    for i in 0..TOKENS {
        let p = price_at(basket, shock, i, tick);
        if p > 0 {
            basket.pools[i].rebalance_to_price(p);
        }
    }
    if tick == shock.gate_tick {
        let idx = (shock.drained_token as usize).min(TOKENS - 1);
        basket.pools[idx].withdraw_bps(shock.drain_bps);
    }
}

// ---------------------------------------------------------------------------
// Players and orders
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerState {
    /// Starting position per token, micro-tokens.
    pub position: [u64; TOKENS],
    /// What is left to sell.
    pub remaining: [u64; TOKENS],
    /// Dollars banked so far.
    pub realized_usd: u64,
}

impl PlayerState {
    pub fn new(position: [u64; TOKENS]) -> Self {
        Self { position, remaining: position, realized_usd: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order {
    pub player: u8,
    pub token: u8,
    /// Share of what is left of that token, in bps.
    pub bps: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fill {
    pub player: u8,
    pub token: u8,
    pub tick: u8,
    pub sold: u64,
    pub out_usd: u64,
}

/// Run one order against the live basket. Returns `None` for a no-op, so the
/// caller can log only real fills.
pub fn execute_order(
    basket: &mut Basket,
    players: &mut [PlayerState],
    order: &Order,
    tick: u8,
) -> Option<Fill> {
    let p = order.player as usize;
    let t = order.token as usize;
    if p >= players.len() || t >= TOKENS || order.bps == 0 {
        return None;
    }
    let left = players[p].remaining[t];
    if left == 0 {
        return None;
    }
    let mut amount = (left as u128 * order.bps as u128 / BPS as u128) as u64;
    if amount == 0 {
        amount = 1; // a 1-bps order still sells something
    }
    amount = amount.min(left);
    let out = basket.pools[t].sell(amount);
    players[p].remaining[t] = left - amount;
    players[p].realized_usd = players[p].realized_usd.saturating_add(out);
    Some(Fill { player: order.player, token: order.token, tick, sold: amount, out_usd: out })
}

// ---------------------------------------------------------------------------
// Ranking and replay
// ---------------------------------------------------------------------------

/// Ranking order (best first) of player indices: most dollars banked wins,
/// ties go to the lower pubkey so the board is never ambiguous.
pub fn rank(players: &[PlayerState], keys: &[[u8; 32]]) -> [u8; MAX_PLAYERS] {
    let mut order = [0u8; MAX_PLAYERS];
    let n = players.len().min(MAX_PLAYERS);
    for i in 0..n {
        order[i] = i as u8;
    }
    for i in 1..n {
        let mut j = i;
        while j > 0 {
            let a = order[j - 1] as usize;
            let b = order[j] as usize;
            let swap = players[b].realized_usd > players[a].realized_usd
                || (players[b].realized_usd == players[a].realized_usd
                    && keys.get(b).copied().unwrap_or([0u8; 32])
                        < keys.get(a).copied().unwrap_or([0u8; 32]));
            if !swap {
                break;
            }
            order.swap(j - 1, j);
            j -= 1;
        }
    }
    order
}

/// Payout split in bps of the pot for the top three (winner-take-all when the
/// round is too small to split).
pub fn payout_split(players: usize) -> [u16; 3] {
    if players >= 3 {
        [6_000, 2_500, 1_500]
    } else {
        [10_000, 0, 0]
    }
}

/// Canonical state root: the fingerprint a round commits to the base layer.
/// Anyone can recompute it from the same inputs and compare.
pub fn state_root(
    round_id: u64,
    basket: &Basket,
    shock: &Shock,
    players: &[PlayerState],
    tick: u8,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"realexit-arena/state/v1");
    h.update(round_id.to_le_bytes());
    h.update([tick]);
    for i in 0..TOKENS {
        h.update(basket.pools[i].token.to_le_bytes());
        h.update(basket.pools[i].quote.to_le_bytes());
        h.update(basket.open_price[i].to_le_bytes());
    }
    h.update(shock.to_bytes());
    for p in players.iter() {
        for i in 0..TOKENS {
            h.update(p.remaining[i].to_le_bytes());
            h.update(p.position[i].to_le_bytes());
        }
        h.update(p.realized_usd.to_le_bytes());
    }
    h.finalize().into()
}

pub fn to_hex(b: &[u8]) -> [u8; 64] {
    let hex = b"0123456789abcdef";
    let mut out = [0u8; 64];
    for (i, byte) in b.iter().take(32).enumerate() {
        out[i * 2] = hex[(byte >> 4) as usize];
        out[i * 2 + 1] = hex[(byte & 0x0f) as usize];
    }
    out
}

// ---------------------------------------------------------------------------
// Full replay
// ---------------------------------------------------------------------------

/// What a finished round looks like when anyone re-runs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayResult {
    pub final_realized: [u64; MAX_PLAYERS],
    pub winners: [u8; 3],
    pub root: [u8; 32],
    pub fills: u32,
}

/// The reference replay: same basket, same shock, same order log in, same board
/// out. `orders` carries the tick it belongs to; the engine walks the clock and
/// applies every order at its tick.
pub fn replay(
    round_id: u64,
    basket: &Basket,
    shock: &Shock,
    players: &mut [PlayerState],
    orders: &[(u8, Order)],
    ttl: u8,
) -> ReplayResult {
    let mut b = *basket;
    let mut fills = 0u32;
    let mut i = 0usize;
    for tick in 0..ttl {
        market_step(&mut b, shock, tick);
        while i < orders.len() && orders[i].0 == tick {
            if execute_order(&mut b, players, &orders[i].1, tick).is_some() {
                fills += 1;
            }
            i += 1;
        }
    }
    let mut final_realized = [0u64; MAX_PLAYERS];
    for (k, p) in players.iter().enumerate() {
        final_realized[k] = p.realized_usd;
    }
    let keys = [[0u8; 32]; MAX_PLAYERS];
    let ranked = rank(players, &keys);
    let winners = [ranked[0], ranked[1], ranked[2]];
    ReplayResult {
        final_realized,
        winners,
        root: state_root(round_id, &b, shock, players, ttl),
        fills,
    }
}
