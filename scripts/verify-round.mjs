#!/usr/bin/env node
/**
 * Verify a finished round.
 *
 * Reads `build/round-<id>.json` (written by `npm run demo`), replays the round
 * from the VRF bytes and the order log with the same engine the rollup ran, and
 * compares:
 *
 *   • every seat's banked USD
 *   • the ranking
 *   • the state root the program committed to Solana
 *
 * Nothing here trusts the person who ran the round: the inputs are the VRF
 * output (public, in the round account before any trade) and the orders (all on
 * the rollup, all signed).
 */

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  deriveShock, decodeShock, shockDigest, makeBasket, replay, newPlayer,
  toHex, MICRO, TOKENS,
} from '../web/engine.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..');

const file = process.argv[2] || pickLatest();
if (!file) {
  console.error('no transcript found; run `npm run demo` first or pass a file');
  process.exit(1);
}

function pickLatest() {
  const dir = path.join(ROOT, 'build');
  if (!fs.existsSync(dir)) return null;
  const rounds = fs
    .readdirSync(dir)
    .filter((f) => /^round-\d+\.json$/.test(f))
    .sort((a, b) => Number(b.match(/\d+/)[0]) - Number(a.match(/\d+/)[0]));
  return rounds[0] ? path.join(dir, rounds[0]) : null;
}

const t = JSON.parse(fs.readFileSync(file, 'utf8'));
const randomness = Uint8Array.from(Buffer.from(t.randomness, 'hex'));
const entropy = Buffer.from(randomness).toString('hex');

console.log(`round      ${t.roundId} (ttl ${t.ttl}) on ${t.cluster}`);
console.log(`randomness ${entropy}`);
console.log(`orders     ${t.orders.length} fills across ${t.ttl} ticks`);

// 1. The shock is a pure function of the VRF bytes.
const shock = deriveShock(randomness, Number(t.roundId), t.seats.length, t.ttl);
const claimed = t.shock;
const shockMatches = JSON.stringify(shock) === JSON.stringify(claimed);
console.log(`shock      token ${shock.drainedToken}, drain ${shock.drainBps} bps, gate tick ${shock.gateTick}  ${shockMatches ? '✓' : '✗ MISMATCH'}`);
console.log(`digest     ${toHex(shockDigest(shock))}`);
if (t.shockDigest && toHex(shockDigest(shock)) !== t.shockDigest) {
  console.log('✗ the recorded shock digest does not match the VRF output');
  process.exit(1);
}

// 2. Replay the round with the same engine.
const basket = makeBasket(t.basket.map(([price, token, quote]) => [BigInt(token), BigInt(quote)]));
basket.openPrice = t.basket.map(([price]) => BigInt(price));
const players = t.onchain.position.map((pos) => newPlayer(pos.map(BigInt)));
const orderLog = t.orders.map(([tick, o]) => [tick, o]);
const run = replay(Number(t.roundId), basket, shock, players, orderLog, t.ttl);

// 3. Compare.
const realizedOk = run.realized.map((x) => x.toString()).join(',') === t.onchain.realized.map(String).join(',');
const rootOk = toHex(run.root) === t.onchain.root;

console.log('\nseat   banked (replay)   banked (on-chain)   ');
t.onchain.realized.forEach((v, i) => {
  const mine = Number(run.realized[i]) / 1e6;
  const theirs = Number(v) / 1e6;
  console.log(`  #${i}   ${mine.toFixed(6).padStart(14)}   ${theirs.toFixed(6).padStart(14)}   ${mine === theirs ? '✓' : '✗'}`);
});

console.log(`\nroot (replay)     ${toHex(run.root)}`);
console.log(`root (on-chain)   ${t.onchain.root}`);
const top = Math.min(3, t.onchain.ranks.length);
const rankingOk = JSON.stringify(run.winners.slice(0, top)) === JSON.stringify(t.onchain.ranks.slice(0, top));
console.log(`ranking match     ${rankingOk ? '✓' : '✗'}`);

if (realizedOk && rootOk && shockMatches && rankingOk) {
  console.log('\n✅ verified: the board is exactly what the committed VRF output and the order log produce.');
  process.exit(0);
}
console.log('\n❌ verification failed');
process.exit(1);
