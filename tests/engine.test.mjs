/**
 * Parity: the browser engine must reproduce the Rust engine bit for bit.
 *
 * `tests/vectors.json` is produced by `cargo run -p arena-core --example vectors`;
 * every case is a full round: VRF bytes in, shock, fills, board and state root
 * out. If the Rust side changes without the JS mirror, or the mirror drifts,
 * this test fails on the first mismatching number.
 */

import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  deriveShock, decodeShock, shockBytes, shockDigest, replay, referenceBasket,
  newPlayer, toHex, MICRO, TOKENS,
} from '../web/engine.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const vectors = JSON.parse(fs.readFileSync(path.join(HERE, 'vectors.json'), 'utf8'));

test('vectors file is present and non-trivial', () => {
  assert.ok(vectors.cases.length >= 5, 'expected golden vectors');
});

for (const [i, c] of vectors.cases.entries()) {
  test(`case ${i}: round ${c.roundId} ttl ${c.ttl}`, () => {
    const randomness = Uint8Array.from(Buffer.from(c.randomness, 'hex'));

    const shock = deriveShock(randomness, c.roundId, c.entrants, c.ttl);
    assert.deepEqual(shock, c.shock, 'shock derivation');
    assert.equal(toHex(shockBytes(shock)), toHex(shockBytes(c.shock)), 'shock encoding');
    assert.equal(toHex(shockDigest(shock)), c.shockDigest, 'shock digest');
    assert.deepEqual(decodeShock(shockBytes(shock)), c.shock, 'shock round-trip');

    const players = [
      newPlayer(Array(TOKENS).fill(10_000n * MICRO)),
      newPlayer(Array(TOKENS).fill(10_000n * MICRO)),
      newPlayer(Array(TOKENS).fill(10_000n * MICRO)),
    ];
    const orders = c.orders.map(([tick, o]) => [tick, o]);
    const run = replay(c.roundId, referenceBasket(), shock, players, orders, c.ttl);

    assert.deepEqual(run.realized.map((x) => x.toString()), c.realized.map(String), 'realized USD');
    assert.deepEqual(run.winners, c.winners, 'ranking');
    assert.equal(toHex(run.root), c.root, 'state root');
  });
}
