#!/usr/bin/env node
/**
 * A full round, end to end, on Solana devnet + a MagicBlock Ephemeral Rollup.
 *
 *   create → join ×4 → seal → delegate → VRF request → oracle callback
 *   → 24 ticks of live trading in the rollup → settle → commit + undelegate
 *   → payout on the base layer
 *
 * Every step prints its signature, and the whole round is written to
 * `build/round-<id>.json` so `npm run verify` can recompute the board from the
 * VRF bytes and compare the root the program committed.
 */

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  BASE_RPC, ER_RPC, PROGRAM_ID, DELEGATION_PROGRAM, Connection,
  keypairFromFile, loadOrCreateKeypair,
  ixCreateRound, ixJoinRound, ixSealRound, ixDelegateRound, ixRequestShock,
  ixSubmitOrder, ixAdvanceTick, ixSettle, ixCommit, ixUndelegate, ixPayout, ixTransfer,
  roundPda, escrowPda, readRound, decodeRound, send, sleep,
} from '../client/arena.mjs';
import { deriveShock, decodeShock, shockDigest, toHex, MICRO, TOKENS } from '../web/engine.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..');
const ROUND_ID = BigInt(process.env.ROUND_ID || Math.floor(Date.now() / 1000) % 1000000);
const TTL = Number(process.env.TTL || 24);
const STAKE = BigInt(process.env.STAKE || 10_000_000); // 0.01 SOL
const TOKEN_USD = 1n;
const DEPTH = 50_000n * MICRO;
const SEATS = Number(process.env.SEATS || 4);

const log = (...a) => console.log(...a);
const step = (s) => console.log(`\n── ${s}`);

const base = new Connection(BASE_RPC, 'confirmed');
const er = new Connection(ER_RPC, 'confirmed');

async function waitFor(label, fn, timeoutMs = 120_000, everyMs = 700) {
  const t0 = Date.now();
  let last;
  while (Date.now() - t0 < timeoutMs) {
    try {
      const v = await fn();
      if (v) return v;
    } catch (e) {
      last = e;
    }
    await sleep(everyMs);
  }
  throw new Error(`timeout waiting for ${label}${last ? ` (${last.message})` : ''}`);
}

async function main() {
  const authority = keypairFromFile(path.join(process.env.HOME, '.config/solana/id.json'));
  log(`authority    ${authority.publicKey.toBase58()}`);
  log(`base rpc     ${BASE_RPC}`);
  log(`rollup rpc   ${ER_RPC}`);
  log(`round        ${ROUND_ID}  ttl=${TTL}  stake=${STAKE}  seats=${SEATS}`);

  const basket = [0, 1, 2, 3].map(() => [TOKEN_USD * MICRO, DEPTH, DEPTH]);

  // --- players -------------------------------------------------------------
  step('players');
  const keysDir = path.join(ROOT, '.keys');
  fs.mkdirSync(keysDir, { recursive: true });
  const players = [];
  for (let i = 0; i < SEATS; i++) {
    const kp = loadOrCreateKeypair(path.join(keysDir, `player${i}.json`));
    players.push(kp);
  }
  for (const [i, kp] of players.entries()) {
    const bal = await base.getBalance(kp.publicKey);
    if (bal < Number(STAKE) + 5_000_000) {
      await send(base, [ixTransfer({ from: authority.publicKey, to: kp.publicKey, lamports: Number(STAKE) + 20_000_000 })], [authority], `fund seat ${i}`);
    }
    log(`  seat ${i}  ${kp.publicKey.toBase58()}  ${(await base.getBalance(kp.publicKey)) / 1e9} SOL`);
  }

  // --- open the round ------------------------------------------------------
  step('create round');
  await send(base, [ixCreateRound({ authority: authority.publicKey, roundId: ROUND_ID, ttl: TTL, basket })], [authority], 'create_round');

  step('join');
  for (const [i, kp] of players.entries()) {
    await send(base, [ixJoinRound({ player: kp.publicKey, roundId: ROUND_ID, stake: STAKE })], [kp], `seat ${i} joins`);
  }

  step('seal');
  await send(base, [ixSealRound({ authority: authority.publicKey, roundId: ROUND_ID })], [authority], 'seal_round');

  // --- hand the round to the rollup ---------------------------------------
  step('delegate to rollup');
  {
    const { delegationAddresses } = await import('../client/arena.mjs');
    const a = delegationAddresses(ROUND_ID);
    log(`  round   ${a.round.toBase58()}`);
    log(`  buffer  ${a.buffer.toBase58()}`);
    log(`  record  ${a.record.toBase58()}`);
    log(`  meta    ${a.metadata.toBase58()}`);
  }
  await send(base, [ixDelegateRound({ payer: authority.publicKey, roundId: ROUND_ID })], [authority], 'delegate_round');
  await waitFor('delegation record', async () => {
    const info = await base.getAccountInfo(roundPda(ROUND_ID));
    return info?.owner.equals(DELEGATION_PROGRAM);
  });
  log('  round account is now owned by the delegation program');

  // --- the market god ------------------------------------------------------
  step('request VRF');
  const reqSig = await send(er, [ixRequestShock({ payer: authority.publicKey, roundId: ROUND_ID })], [authority], 'request_shock');

  const live = await waitFor('oracle callback', async () => {
    const r = await readRound(er, ROUND_ID);
    return r && r.phase === 'live' ? r : null;
  }, 150_000, 600);
  const shock = decodeShock(live.shock);
  log(`  shock: token ${shock.drainedToken} loses ${shock.drainBps} bps of depth at tick ${shock.gateTick}`);
  log(`  drift bps ${JSON.stringify(shock.driftBps)}  arm tick ${shock.armTick}`);
  log(`  digest ${toHex(shockDigest(shock))}`);

  // --- live ticks ----------------------------------------------------------
  step('live trading in the rollup');
  const orderLog = [];
  const tickMs = [];
  const t0 = Date.now();
  const g = shock.gateTick;
  const drained = shock.drainedToken;
  const others = [0, 1, 2, 3].filter((t) => t !== drained);

  const plan = (tick) => {
    // Four strategies. Nobody can see the shock before the oracle answers;
    // everything at or after the gate tick is a reaction to it.
    const out = [];
    if (tick === 0) out.push({ seat: 0, token: drained, bps: 10_000 }); // blind: dumps the token that will be rug-pulled
    if (tick === g + 1) {
      out.push({ seat: 1, token: drained, bps: 10_000 }); // too slow: sells into the emptied pool
      out.push({ seat: 2, token: others[0], bps: 10_000 }); // rotates out of the healthy pools first
    }
    if (tick === g + 2) out.push({ seat: 2, token: others[1], bps: 10_000 });
    if (tick === g + 3) out.push({ seat: 2, token: others[2], bps: 10_000 });
    if (tick === g + 1) out.push({ seat: 3, token: others[0], bps: 5_000 });
    if (tick === g + 4) {
      out.push({ seat: 3, token: others[0], bps: 10_000 });
      out.push({ seat: 3, token: others[1], bps: 10_000 });
      out.push({ seat: 3, token: others[2], bps: 10_000 });
      out.push({ seat: 3, token: drained, bps: 10_000 });
    }
    if (tick === TTL - 1) {
      out.push({ seat: 0, token: others[0], bps: 10_000 });
      out.push({ seat: 1, token: others[1], bps: 10_000 });
    }
    return out.filter((o) => o.seat < SEATS);
  };

  for (let tick = 0; tick < TTL; tick++) {
    for (const o of plan(tick)) {
      const kp = players[o.seat];
      await send(er, [ixSubmitOrder({ player: kp.publicKey, roundId: ROUND_ID, token: o.token, bps: o.bps })], [kp]);
      orderLog.push([tick, { player: o.seat, token: o.token, bps: o.bps }]);
    }
    const ts = Date.now();
    await send(er, [ixAdvanceTick({ crank: authority.publicKey, roundId: ROUND_ID })], [authority]);
    tickMs.push(Date.now() - ts);
    if (tick % 6 === 0) process.stderr.write(`  tick ${tick}/${TTL}\n`);
  }
  const elapsed = Date.now() - t0;
  const avg = tickMs.reduce((a, b) => a + b, 0) / tickMs.length;
  log(`  ${TTL} ticks in ${elapsed} ms (avg ${avg.toFixed(1)} ms per tick round trip)`);

  // --- settle --------------------------------------------------------------
  step('settle in the rollup');
  await send(er, [ixSettle({ roundId: ROUND_ID })], [authority], 'settle_round');
  const settled = await readRound(er, ROUND_ID);
  log(`  root ${toHex(settled.root)}`);
  settled.ranks.slice(0, settled.entrants).forEach((seat, place) => {
    const p = settled.players[seat];
    log(`  #${place + 1} seat ${seat} ${p.key.toBase58().slice(0, 12)}… banked ${Number(p.realized) / 1e6} USD of 40000`);
  });

  // --- back to Solana ------------------------------------------------------
  step('commit + undelegate');
  const commitSig = await send(er, [ixCommit({ payer: authority.publicKey, roundId: ROUND_ID })], [authority], 'commit_round');
  await sleep(1500);
  const undelegateSig = await send(er, [ixUndelegate({ payer: authority.publicKey, roundId: ROUND_ID })], [authority], 'undelegate_round');
  const final = await waitFor('undelegation', async () => {
    const info = await base.getAccountInfo(roundPda(ROUND_ID));
    if (!info?.owner.equals(PROGRAM_ID)) return null;
    const r = decodeRound(info.data);
    return r?.phase === 'settled' ? r : null;
  }, 180_000, 1200);
  log(`  base layer holds phase=${final.phase} root=${toHex(final.root)}`);

  // --- pay ----------------------------------------------------------------
  step('payout');
  const winners = final.ranks.slice(0, 3).map((seat) => final.players[seat].key);
  const potBefore = await base.getBalance(escrowPda(ROUND_ID));
  await send(base, [ixPayout({ payer: authority.publicKey, roundId: ROUND_ID, winners })], [authority], 'payout');
  const paid = await readRound(base, ROUND_ID);
  log(`  pot ${potBefore / 1e9} SOL paid, phase now ${paid.phase}`);
  for (const w of winners) log(`    ${w.toBase58()}  ${(await base.getBalance(w)) / 1e9} SOL`);

  // --- transcript ----------------------------------------------------------
  const transcript = {
    programId: PROGRAM_ID.toBase58(),
    cluster: 'devnet',
    rollup: ER_RPC,
    roundId: ROUND_ID.toString(),
    ttl: TTL,
    potLamports: potBefore.toString(),
    basket: basket.map((t) => t.map(String)),
    randomness: toHex(live.randomness),
    shock: {
      drainedToken: shock.drainedToken,
      drainBps: shock.drainBps,
      driftBps: shock.driftBps,
      armTick: shock.armTick,
      gateTick: shock.gateTick,
    },
    shockDigest: toHex(shockDigest(shock)),
    orders: orderLog,
    seats: players.map((k) => k.publicKey.toBase58()),
    onchain: {
      root: toHex(final.root),
      ranks: final.ranks.slice(0, final.entrants),
      realized: final.players.slice(0, final.entrants).map((p) => p.realized.toString()),
      position: final.players.slice(0, final.entrants).map((p) => p.position.map(String)),
      remaining: final.players.slice(0, final.entrants).map((p) => p.remaining.map(String)),
      openPrice: final.openPrice.map(String),
      poolToken: final.poolToken.map(String),
      poolQuote: final.poolQuote.map(String),
    },
    signatures: { requestShock: reqSig, commit: commitSig, undelegate: undelegateSig },
    timing: { ticks: tickMs, avgMs: avg, elapsedMs: elapsed },
  };
  const out = path.join(ROOT, 'build', `round-${ROUND_ID}.json`);
  fs.mkdirSync(path.dirname(out), { recursive: true });
  fs.writeFileSync(out, JSON.stringify(transcript, null, 2));
  log(`\ntranscript ${out}`);
  log(`explorer   https://explorer.solana.com/address/${PROGRAM_ID.toBase58()}?cluster=devnet`);
}

main().catch((e) => {
  console.error('\nFAILED:', e.message || e);
  process.exitCode = 1;
});
