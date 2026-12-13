/**
 * The RealExit Arena engine, in JavaScript.
 *
 * This is a line-for-line mirror of `crates/arena-core` (Rust). The on-chain
 * program computes a round with the Rust engine inside the rollup; this file
 * recomputes the same round in the browser from `(basket, VRF output, orders)`.
 * If the two ever disagree, `npm test` fails on the golden vectors in
 * `tests/vectors.json`.
 *
 * All money is micro-dollars and all token amounts are micro-tokens, both
 * BigInt, because the on-chain math is u64/u128 and JavaScript numbers would
 * silently round.
 */

import { sha256, toHex, concat, u64le, u32le, utf8 } from './sha256.mjs';

export const TOKENS = 4;
export const MAX_PLAYERS = 12;
export const MICRO = 1_000_000n;
export const BPS = 10_000n;
export const FEE_BPS = 30n;
export const TICKS = 60;
export const DRAIN_MIN_BPS = 1_500n;
export const DRAIN_MAX_BPS = 6_000n;
export const DRIFT_MIN_BPS = -2_500n;
export const DRIFT_MAX_BPS = 2_500n;

const U64_MAX = (1n << 64n) - 1n;

const clampU64 = (v) => (v < 0n ? 0n : v > U64_MAX ? U64_MAX : v);

export function isqrt(n) {
  if (n < 2n) return n;
  let x = n;
  let y = (x + 1n) / 2n;
  while (y < x) {
    x = y;
    y = (x + n / x) / 2n;
  }
  return x;
}

export class Pool {
  constructor(token, quote) {
    this.token = BigInt(token);
    this.quote = BigInt(quote);
  }
  clone() {
    return new Pool(this.token, this.quote);
  }
  price() {
    if (this.token === 0n) return 0n;
    return (this.quote * MICRO) / this.token;
  }
  k() {
    return this.token * this.quote;
  }
  quoteSell(amount) {
    const a = BigInt(amount);
    if (a === 0n || this.token === 0n || this.quote === 0n) return 0n;
    const net = (a * (BPS - FEE_BPS)) / BPS;
    return (this.quote * net) / (this.token + net);
  }
  sell(amount) {
    const a = BigInt(amount);
    const out = this.quoteSell(a);
    if (out === 0n) return 0n;
    const net = (a * (BPS - FEE_BPS)) / BPS;
    this.token += net;
    this.quote -= out;
    return out;
  }
  rebalanceToPrice(newPrice) {
    const p = BigInt(newPrice);
    if (p === 0n || this.token === 0n || this.quote === 0n) return;
    const k = this.k();
    const q = isqrt((k * p) / MICRO);
    const t = isqrt((k * MICRO) / p);
    if (q === 0n || t === 0n) return;
    this.quote = clampU64(q);
    this.token = clampU64(t);
  }
  withdrawBps(bps) {
    const b = BigInt(bps);
    this.token -= (this.token * b) / BPS;
    this.quote -= (this.quote * b) / BPS;
  }
}

export function makeBasket(pools) {
  return {
    pools: pools.map((p) => (p instanceof Pool ? p : new Pool(p[0], p[1]))),
    openPrice: pools.map((p) => (p instanceof Pool ? p.price() : new Pool(p[0], p[1]).price())),
  };
}

export function referenceBasket() {
  const p = [50_000n * MICRO, 50_000n * MICRO];
  return makeBasket([p, p, p, p]);
}

export function cloneBasket(b) {
  return { pools: b.pools.map((p) => p.clone()), openPrice: b.openPrice.slice() };
}

export function nominal(basket, amounts) {
  let sum = 0n;
  for (let i = 0; i < TOKENS; i++) {
    sum += (BigInt(amounts[i]) * basket.openPrice[i]) / MICRO;
  }
  return clampU64(sum);
}

function draw(seed, domain, index, range) {
  const h = sha256(concat([utf8('realexit-arena/draw/v1'), seed, Uint8Array.of(domain), u32le(index)]));
  const v = new DataView(h.buffer).getBigUint64(0, true);
  return v % BigInt(range);
}

export function deriveShock(randomness, roundId, entrants, ttl) {
  const seed = sha256(
    concat([
      utf8('realexit-arena/seed/v1'),
      randomness,
      u64le(roundId),
      Uint8Array.of(entrants),
      Uint8Array.of(ttl),
    ])
  );
  const t = ttl < 8 ? 8 : ttl;
  const span = Math.max(Math.floor(t / 2) - 1, 1);
  const armTick = 1 + Number(draw(seed, 1, 0, span));
  const gap = 2 + Number(draw(seed, 2, 0, Math.max(t - armTick - 3, 1)));
  const gateTick = Math.min(armTick + gap, t - 1);
  const drainedToken = Number(draw(seed, 3, 0, TOKENS));
  const drainBps = Number(DRAIN_MIN_BPS + draw(seed, 4, 0, DRAIN_MAX_BPS - DRAIN_MIN_BPS + 1n));
  const driftBps = [];
  for (let i = 0; i < TOKENS; i++) {
    driftBps.push(Number(DRIFT_MIN_BPS + draw(seed, 5, i, DRIFT_MAX_BPS - DRIFT_MIN_BPS + 1n)));
  }
  return { drainedToken, drainBps, driftBps, armTick, gateTick };
}

export function shockBytes(shock) {
  const out = new Uint8Array(32);
  out[0] = shock.drainedToken;
  out[1] = shock.drainBps & 0xff;
  out[2] = shock.drainBps >> 8;
  for (let i = 0; i < TOKENS; i++) {
    let d = shock.driftBps[i] | 0;
    const u = d < 0 ? d + 0x100000000 : d;
    out[3 + i * 4] = u & 0xff;
    out[4 + i * 4] = (u >>> 8) & 0xff;
    out[5 + i * 4] = (u >>> 16) & 0xff;
    out[6 + i * 4] = (u >>> 24) & 0xff;
  }
  out[19] = shock.armTick;
  out[20] = shock.gateTick;
  return out;
}

export function shockDigest(shock) {
  return sha256(concat([utf8('realexit-arena/shock/v1'), shockBytes(shock)]));
}

export function decodeShock(bytes) {
  return {
    drainedToken: bytes[0],
    drainBps: bytes[1] + (bytes[2] << 8),
    driftBps: [0, 1, 2, 3].map((i) => {
      const d = new DataView(bytes.buffer, bytes.byteOffset + 3 + i * 4, 4).getInt32(0, true);
      return d;
    }),
    armTick: bytes[19],
    gateTick: bytes[20],
  };
}

function priceAt(basket, shock, i, tick) {
  const p0 = basket.openPrice[i];
  let p1 = p0 + (p0 * BigInt(shock.driftBps[i])) / BPS;
  if (p1 < 0n) p1 = 0n;
  if (tick <= shock.armTick) return p0;
  if (tick >= shock.gateTick) return p1;
  const num = BigInt(tick - shock.armTick);
  const den = BigInt(shock.gateTick - shock.armTick);
  return clampU64(p0 + ((p1 - p0) * num) / den);
}

export function marketStep(basket, shock, tick) {
  for (let i = 0; i < TOKENS; i++) {
    const p = priceAt(basket, shock, i, tick);
    if (p > 0n) basket.pools[i].rebalanceToPrice(p);
  }
  if (tick === shock.gateTick) {
    const idx = Math.min(shock.drainedToken, TOKENS - 1);
    basket.pools[idx].withdrawBps(shock.drainBps);
  }
}

export function newPlayer(position) {
  return { position: position.slice(), remaining: position.slice(), realized: 0n };
}

export function executeOrder(basket, players, order, tick) {
  const p = order.player;
  const t = order.token;
  if (p >= players.length || t >= TOKENS || order.bps <= 0) return null;
  const left = players[p].remaining[t];
  if (left === 0n) return null;
  let amount = (left * BigInt(order.bps)) / BPS;
  if (amount === 0n) amount = 1n;
  if (amount > left) amount = left;
  const out = basket.pools[t].sell(amount);
  players[p].remaining[t] = left - amount;
  players[p].realized += out;
  return { player: p, token: t, tick, sold: amount, outUsd: out };
}

export function rank(players, keys) {
  const idx = players.map((_, i) => i);
  idx.sort((a, b) => {
    if (players[b].realized !== players[a].realized) return players[b].realized > players[a].realized ? 1 : -1;
    return hexKey(keys[b]) < hexKey(keys[a]) ? -1 : 1;
  });
  return idx;
}

const hexKey = (k) => (typeof k === 'string' ? k : toHex(k || new Uint8Array(32)));

export function payoutSplit(entrants) {
  return entrants >= 3 ? [6000n, 2500n, 1500n] : [10000n, 0n, 0n];
}

export function stateRoot(roundId, basket, shock, players, tick) {
  const parts = [utf8('realexit-arena/state/v1'), u64le(roundId), Uint8Array.of(tick)];
  for (let i = 0; i < TOKENS; i++) {
    parts.push(u64le(basket.pools[i].token), u64le(basket.pools[i].quote), u64le(basket.openPrice[i]));
  }
  parts.push(shockBytes(shock));
  for (const p of players) {
    for (let i = 0; i < TOKENS; i++) parts.push(u64le(p.remaining[i]), u64le(p.position[i]));
    parts.push(u64le(p.realized));
  }
  return sha256(concat(parts));
}

/**
 * Re-run a finished round.
 * `orders` is `[tick, {player, token, bps}]` already ordered by tick, exactly
 * as the rollup saw them.
 */
export function replay(roundId, basket, shock, players, orders, ttl) {
  const b = cloneBasket(basket);
  let fills = 0;
  let i = 0;
  for (let tick = 0; tick < ttl; tick++) {
    marketStep(b, shock, tick);
    while (i < orders.length && orders[i][0] === tick) {
      if (executeOrder(b, players, orders[i][1], tick)) fills++;
      i++;
    }
  }
  const ranked = rank(players, players.map(() => new Uint8Array(32)));
  return {
    realized: players.map((p) => p.realized),
    winners: ranked.slice(0, 3),
    root: stateRoot(roundId, b, shock, players, ttl),
    fills,
  };
}

export { toHex, sha256 };
