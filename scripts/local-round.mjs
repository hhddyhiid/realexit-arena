#!/usr/bin/env node
/**
 * A full round on a local validator — no devnet, no oracle, no network.
 *
 * This is the CI-shaped test: it builds the program with the `test-inject`
 * feature (which adds `dev_inject_shock`, compiled out of the deployed build),
 * runs the same round loop as `demo-round.mjs`, and checks the result against
 * the engine. Delegation and the VRF oracle are the two things a bare validator
 * cannot provide, so they are the only steps replaced:
 *
 *   - the shock is injected with fixed bytes instead of asked from the oracle;
 *   - the round is never delegated, so it settles on the base layer.
 *
 * Everything else — joins, the pot, ticks, fills, ranking, the state root and
 * the payout — is the real program.
 *
 *   solana-test-validator --reset --bpf-program <id> <so> &
 *   node scripts/local-round.mjs
 */

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  Connection, Keypair, PublicKey, PROGRAM_ID, keypairFromFile,
  ixCreateRound, ixJoinRound, ixSealRound, ixDevInjectShock,
  ixSubmitOrder, ixAdvanceTick, ixSettle, ixPayout, ixTransfer,
  roundPda, escrowPda, readRound, decodeRound, send, sleep,
} from '../client/arena.mjs';
import { deriveShock, decodeShock, replay, makeBasket, newPlayer, toHex, MICRO } from '../web/engine.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..');
const SO = path.join(ROOT, 'target/deploy/arena.so');
const PROGRAM_KEYPAIR = path.join(ROOT, 'target/deploy/arena-keypair.json');
const RPC = 'http://127.0.0.1:8899';
const LEDGER = process.env.LEDGER || path.join(os.tmpdir(), `val-ledger-${Date.now()}`);
const TTL = 16;
const STAKE = 10_000_000n;
const SEATS = 3;

const log = (...a) => console.log(...a);

async function main() {
  if (!fs.existsSync(SO)) throw new Error(`build the program first: ${SO} missing`);

  fs.mkdirSync(LEDGER, { recursive: true });

  log('starting solana-test-validator …');
  const validator = spawn(
    'solana-test-validator',
    [
      '--reset', '--quiet',
      '--ledger', LEDGER,
      '--bpf-program', PROGRAM_ID.toBase58(), SO,
      '--mint', Keypair.generate().publicKey.toBase58(),
    ],
    { stdio: ['ignore', 'ignore', 'pipe'] }
  );
  const valLog = fs.createWriteStream(path.join(ROOT, 'build/validator.log'));
  validator.stderr.on('data', (d) => valLog.write(d));

  const base = new Connection(RPC, 'confirmed');
  const t0 = Date.now();
  while (Date.now() - t0 < 180_000) {
    try {
      await base.getSlot();
      break;
    } catch {
      await sleep(500);
    }
  }

  const authorityPath = path.join(ROOT, 'build/local-authority.json');
  const authority = fs.existsSync(authorityPath) ? keypairFromFile(authorityPath) : (() => {
    const kp = Keypair.generate();
    fs.writeFileSync(authorityPath, JSON.stringify(Array.from(kp.secretKey)));
    return kp;
  })();

  log(`validator ready after ${((Date.now() - t0) / 1000).toFixed(1)}s`);
  const airdrop = await base.requestAirdrop(authority.publicKey, 20_000_000_000);
  await base.confirmTransaction(airdrop, 'confirmed');

  const roundId = BigInt(process.env.ROUND_ID || 1);
  const basket = [0, 1, 2, 3].map(() => [MICRO, 50_000n * MICRO, 50_000n * MICRO]);
  const players = Array.from({ length: SEATS }, () => Keypair.generate());

  log(`round ${roundId} · ttl ${TTL} · ${SEATS} seats · program ${PROGRAM_ID.toBase58()}`);

  await send(base, [ixCreateRound({ authority: authority.publicKey, roundId, ttl: TTL, basket })], [authority], 'create_round');
  for (const [i, kp] of players.entries()) {
    await send(base, [
      ixTransfer({ from: authority.publicKey, to: kp.publicKey, lamports: Number(STAKE) + 10_000_000 }),
    ], [authority]);
    await send(base, [ixJoinRound({ player: kp.publicKey, roundId, stake: STAKE })], [kp], `seat ${i} joins`);
  }
  await send(base, [ixSealRound({ authority: authority.publicKey, roundId })], [authority], 'seal_round');

  const randomness = new Uint8Array(32).fill(0x5a);
  await send(base, [ixDevInjectShock({ roundId, randomness })], [authority], 'dev_inject_shock');
  const live = await readRound(base, roundId);
  const shock = decodeShock(live.shock);
  log(`shock: token ${shock.drainedToken} · drain ${shock.drainBps} bps · gate ${shock.gateTick}`);

  const orders = [];
  for (let tick = 0; tick < TTL; tick++) {
    const due = [];
    if (tick === 0) due.push({ seat: 0, token: shock.drainedToken, bps: 10_000 });
    if (tick === shock.gateTick + 1) {
      due.push({ seat: 1, token: (shock.drainedToken + 1) % 4, bps: 10_000 });
      due.push({ seat: 2, token: shock.drainedToken, bps: 10_000 });
    }
    if (tick === shock.gateTick + 2) due.push({ seat: 1, token: (shock.drainedToken + 2) % 4, bps: 10_000 });
    if (tick === TTL - 1) due.push({ seat: 2, token: (shock.drainedToken + 3) % 4, bps: 10_000 });

    for (const o of due) {
      await send(base, [ixSubmitOrder({ player: players[o.seat].publicKey, roundId, token: o.token, bps: o.bps })], [players[o.seat]]);
      orders.push([tick, o]);
    }
    // one tick per slot: wait for the next slot before cranking
    const now = await base.getSlot();
    while ((await base.getSlot()) <= now) await sleep(120);
    await send(base, [ixAdvanceTick({ crank: authority.publicKey, roundId })], [authority]);
  }

  await send(base, [ixSettle({ roundId })], [authority], 'settle_round');
  const settled = decodeRound((await base.getAccountInfo(roundPda(roundId))).data);
  log(`root ${toHex(settled.root)}`);
  settled.ranks.slice(0, settled.entrants).forEach((seat, place) => {
    log(`  #${place + 1} seat ${seat}: $${(Number(settled.players[seat].realized) / 1e6).toFixed(2)}`);
  });

  // Replay with the engine and compare — the same check the viewer runs.
  const basketEngine = makeBasket(basket.map(([, token, quote]) => [BigInt(token), BigInt(quote)]));
  basketEngine.openPrice = basket.map(([price]) => BigInt(price));
  const replayPlayers = settled.players.slice(0, settled.entrants).map((p) => ({
    position: p.position.map(BigInt),
    remaining: p.position.map(BigInt),
    realized: 0n,
  }));
  const run = replay(Number(roundId), basketEngine, shock, replayPlayers, orders, TTL);
  const rootOk = toHex(run.root) === toHex(settled.root);
  const moneyOk = run.realized.every((v, i) => v === settled.players[i].realized);
  log(`replay root ${toHex(run.root)}  ${rootOk ? '✓' : '✗'}`);
  log(`replay money ${moneyOk ? '✓' : '✗'}`);

  const winners = settled.ranks.slice(0, 3).map((seat) => settled.players[seat].key);
  const pot = await base.getBalance(escrowPda(roundId));
  await send(base, [ixPayout({ payer: authority.publicKey, roundId, winners })], [authority], 'payout');
  const paid = await readRound(base, roundId);
  log(`pot ${pot / 1e9} SOL paid · phase ${paid.phase}`);

  validator.kill('SIGTERM');
  await sleep(1000);

  if (!rootOk || !moneyOk || paid.phase !== 'paid') {
    console.error('\n❌ local round failed');
    process.exit(1);
  }
  console.log('\n✅ local round: settled, replayed and paid — the program and the engine agree.');
}

main().catch((e) => {
  console.error('FAILED:', e.message || e);
  process.exit(1);
});
