/**
 * Client for RealExit Arena.
 *
 * No Anchor JS package: the program has a small, explicit instruction set, so
 * each call spells out its discriminator and account order here, and the
 * browser verifier can rebuild any instruction without a code generator.
 * Transactions themselves go through @solana/web3.js, which keeps signing and
 * serialization on a path that has been beaten on for years.
 */

import {
  Connection, Keypair, PublicKey, Transaction, TransactionInstruction,
  SystemProgram, sendAndConfirmTransaction, ComputeBudgetProgram,
} from '@solana/web3.js';
import { createHash } from 'node:crypto';
import fs from 'node:fs';

export const PROGRAM_ID = new PublicKey('FtdpXVgexWPfBBJuBPRM27QAt6Vy9usPJi3UfGUYAhsL');
export const BASE_RPC = process.env.BASE_RPC || 'https://rpc.magicblock.app/devnet';
export const ER_RPC = process.env.ER_RPC || 'https://devnet-as.magicblock.app';
export const ER_VALIDATOR = new PublicKey(
  process.env.ER_VALIDATOR || 'MAS1Dt9qreoRMQ14YQuhg8UTZMMzDdKhmkZMECCzk57'
);
export const VRF_PROGRAM = new PublicKey('Vrf1RNUjXmQGjmQrQLvJHs9SNkvDJEsRVFPkfSQUwGz');
export const SLOT_HASHES = new PublicKey('SysvarS1otHashes111111111111111111111111111');
export const MAGIC_PROGRAM = new PublicKey('Magic11111111111111111111111111111111111111');
export const MAGIC_CONTEXT = new PublicKey('MagicContext1111111111111111111111111111111');
export const EPHEMERAL_QUEUE = new PublicKey('5hBR571xnXppuCPveTrctfTU7tJLSN94nq7kv7FRK5Tc');
export const BASE_QUEUE = new PublicKey('Cuj97ggrhhidhbu39TijNVqE74xvKJ69gDervRUXAxGh');
export const DELEGATION_PROGRAM = new PublicKey('DELeGGvXpWV2fqJUhqcF5ZSYMS4JTLjteaAMARRSaeSh');

const enc = new TextEncoder();

export function discriminator(name) {
  return createHash('sha256').update(enc.encode(`global:${name}`)).digest().subarray(0, 8);
}

export function u64(n) {
  const b = Buffer.alloc(8);
  b.writeBigUInt64LE(BigInt(n));
  return b;
}
export function u16(n) {
  const b = Buffer.alloc(2);
  b.writeUInt16LE(Number(n));
  return b;
}
export function u8(n) {
  return Buffer.from([Number(n) & 0xff]);
}

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------------------------------------------------------------------------
// Keys
// ---------------------------------------------------------------------------

export function keypairFromFile(path) {
  const raw = JSON.parse(fs.readFileSync(path, 'utf8'));
  return Keypair.fromSecretKey(Uint8Array.from(raw));
}

export function loadOrCreateKeypair(path) {
  if (fs.existsSync(path)) return keypairFromFile(path);
  const kp = Keypair.generate();
  fs.mkdirSync(path.slice(0, path.lastIndexOf('/')), { recursive: true });
  fs.writeFileSync(path, JSON.stringify(Array.from(kp.secretKey)));
  return kp;
}

export const key = (s) => (s instanceof PublicKey ? s : new PublicKey(s));

// ---------------------------------------------------------------------------
// Program addresses
// ---------------------------------------------------------------------------

export function roundPda(roundId) {
  return PublicKey.findProgramAddressSync([enc.encode('round'), u64(roundId)], PROGRAM_ID)[0];
}
export function escrowPda(roundId) {
  return PublicKey.findProgramAddressSync([enc.encode('escrow'), u64(roundId)], PROGRAM_ID)[0];
}
export function identityPda() {
  return PublicKey.findProgramAddressSync([enc.encode('identity')], PROGRAM_ID)[0];
}

const meta = (pubkey, isSigner, isWritable) => ({ pubkey: key(pubkey), isSigner, isWritable });

// ---------------------------------------------------------------------------
// Instructions
// ---------------------------------------------------------------------------

export function ixCreateRound({ authority, roundId, ttl = 60, basket }) {
  const data = [discriminator('create_round'), u64(roundId), u8(ttl)];
  for (const t of basket) for (const v of t) data.push(u64(v));
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [
      meta(authority, true, true),
      meta(roundPda(roundId), false, true),
      meta(escrowPda(roundId), false, true),
      meta(SystemProgram.programId, false, false),
    ],
    data: Buffer.concat(data),
  });
}

export function ixJoinRound({ player, roundId, stake }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [
      meta(player, true, true),
      meta(roundPda(roundId), false, true),
      meta(escrowPda(roundId), false, true),
      meta(SystemProgram.programId, false, false),
    ],
    data: Buffer.concat([discriminator('join_round'), u64(stake)]),
  });
}

export function ixSealRound({ authority, roundId }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [meta(authority, true, false), meta(roundPda(roundId), false, true)],
    data: discriminator('seal_round'),
  });
}

const pdaOf = (seeds, programId) => PublicKey.findProgramAddressSync(seeds, programId)[0];

export function delegationAddresses(roundId) {
  const round = roundPda(roundId);
  return {
    round,
    buffer: pdaOf([Buffer.from('buffer'), round.toBuffer()], PROGRAM_ID),
    record: pdaOf([Buffer.from('delegation'), round.toBuffer()], DELEGATION_PROGRAM),
    metadata: pdaOf([Buffer.from('delegation-metadata'), round.toBuffer()], DELEGATION_PROGRAM),
  };
}

export function ixDelegateRound({ payer, roundId, validator = ER_VALIDATOR }) {
  const a = delegationAddresses(roundId);
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [
      meta(payer, true, true),
      meta(a.buffer, false, true),
      meta(a.record, false, true),
      meta(a.metadata, false, true),
      meta(a.round, false, true),
      meta(PROGRAM_ID, false, false),
      meta(DELEGATION_PROGRAM, false, false),
      meta(SystemProgram.programId, false, false),
      meta(validator, false, false),
    ],
    data: Buffer.concat([discriminator('delegate_round'), u64(roundId)]),
  });
}

export function ixRequestShock({ payer, roundId, queue = EPHEMERAL_QUEUE }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [
      meta(payer, true, true),
      meta(roundPda(roundId), false, true),
      meta(queue, false, true),
      meta(identityPda(), false, false),
      meta(VRF_PROGRAM, false, false),
      meta(SLOT_HASHES, false, false),
      meta(SystemProgram.programId, false, false),
    ],
    data: discriminator('request_shock'),
  });
}

export function ixSubmitOrder({ player, roundId, token, bps }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [meta(player, true, false), meta(roundPda(roundId), false, true)],
    data: Buffer.concat([discriminator('submit_order'), u8(token), u16(bps)]),
  });
}

export function ixAdvanceTick({ crank, roundId }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [meta(crank, true, false), meta(roundPda(roundId), false, true)],
    data: discriminator('advance_tick'),
  });
}

export function ixSettle({ roundId }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [meta(roundPda(roundId), false, true)],
    data: discriminator('settle_round'),
  });
}

export function ixCommit({ payer, roundId }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [
      meta(payer, true, true),
      meta(roundPda(roundId), false, true),
      meta(MAGIC_CONTEXT, false, true),
      meta(MAGIC_PROGRAM, false, false),
    ],
    data: discriminator('commit_round'),
  });
}

export function ixUndelegate({ payer, roundId }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [
      meta(payer, true, true),
      meta(roundPda(roundId), false, true),
      meta(MAGIC_CONTEXT, false, true),
      meta(MAGIC_PROGRAM, false, false),
    ],
    data: discriminator('undelegate_round'),
  });
}

export function ixPayout({ payer, roundId, winners }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [
      meta(payer, true, true),
      meta(roundPda(roundId), false, true),
      meta(escrowPda(roundId), false, true),
      ...winners.map((w) => meta(w, false, true)),
    ],
    data: discriminator('payout'),
  });
}

/** Test-only instruction: exists only in a `--features test-inject` build. */
export function ixDevInjectShock({ roundId, randomness }) {
  return new TransactionInstruction({
    programId: PROGRAM_ID,
    keys: [meta(roundPda(roundId), false, true)],
    data: Buffer.concat([discriminator('dev_inject_shock'), Buffer.from(randomness)]),
  });
}

export function ixTransfer({ from, to, lamports }) {
  return SystemProgram.transfer({ fromPubkey: key(from), toPubkey: key(to), lamports: Number(lamports) });
}

// ---------------------------------------------------------------------------
// Sending
// ---------------------------------------------------------------------------

export async function send(connection, ixs, signers, label = '') {
  const tx = new Transaction();
  tx.add(ComputeBudgetProgram.setComputeUnitLimit({ units: 400_000 }));
  for (const ix of ixs) tx.add(ix);
  const sig = await sendAndConfirmTransaction(connection, tx, signers, {
    commitment: 'confirmed',
    maxRetries: 5,
  });
  if (label) process.stderr.write(`  ✓ ${label}  ${sig}\n`);
  return sig;
}

export async function waitFor(label, fn, timeoutMs = 120_000, everyMs = 700) {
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

// ---------------------------------------------------------------------------
// Account decoding
// ---------------------------------------------------------------------------

export const PHASES = ['open', 'sealed', 'live', 'finished', 'settled', 'paid'];

export function decodeRound(data) {
  if (!data || data.length < 200) return null;
  const buf = Buffer.from(data);
  let o = 8;
  const take = (n) => {
    const b = buf.subarray(o, o + n);
    o += n;
    return b;
  };
  const u64at = (b) => b.readBigUInt64LE(0);
  const arr = (n, size) => Array.from({ length: n }, () => take(size));
  const round = {
    authority: take(32),
    roundId: u64at(take(8)),
    phase: PHASES[take(1)[0]],
    tick: take(1)[0],
    ttl: take(1)[0],
    entrants: take(1)[0],
    nonce: take(1)[0],
    lastSlot: u64at(take(8)),
    poolToken: arr(4, 8).map(u64at),
    poolQuote: arr(4, 8).map(u64at),
    openPrice: arr(4, 8).map(u64at),
    randomness: take(32),
    shock: take(32),
    root: take(32),
  };
  round.queue = arr(32, 4).map((b) => ({ player: b[0], token: b[1], bps: b.readUInt16LE(2) }));
  round.queueLen = take(1)[0];
  round.players = arr(12, 112).map((b) => ({
    key: new PublicKey(b.subarray(0, 32)),
    stake: b.readBigUInt64LE(32),
    position: [0, 1, 2, 3].map((i) => b.readBigUInt64LE(40 + i * 8)),
    remaining: [0, 1, 2, 3].map((i) => b.readBigUInt64LE(72 + i * 8)),
    realized: b.readBigUInt64LE(104),
  }));
  round.ranks = Array.from(take(12));
  round.tailBytes = buf.length - o;
  return round;
}

export async function readRound(connection, roundId) {
  const info = await connection.getAccountInfo(roundPda(roundId), 'confirmed');
  if (!info) return null;
  return decodeRound(info.data);
}

export { Connection, Keypair, PublicKey, Transaction, TransactionInstruction, SystemProgram };
