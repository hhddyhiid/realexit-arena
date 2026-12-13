/**
 * The round viewer.
 *
 * Loads a transcript produced by `npm run demo`, replays it frame by frame with
 * the shared engine, and lets the reader re-run the whole round to check the
 * root the program committed.
 */

import {
  deriveShock, makeBasket, cloneBasket, marketStep, executeOrder, newPlayer,
  replay, toHex, shockDigest, MICRO,
} from './engine.mjs';
import { fromHex } from './sha256.mjs';

const params = new URLSearchParams(location.search);
const roundFile = params.get('round') || '999009';

const $ = (id) => document.getElementById(id);

const t = await (await fetch(`rounds/${roundFile}.json`)).json();
const randomness = fromHex(t.randomness);
const shock = deriveShock(randomness, Number(t.roundId), t.seats.length, t.ttl);
const basket = makeBasket(t.basket.map(([, tok, quote]) => [BigInt(tok), BigInt(quote)]));
basket.openPrice = t.basket.map(([price]) => BigInt(price));

// --- frames -----------------------------------------------------------------
const initial = basket.pools.map((p) => p.clone());
const depth0 = initial.map((p) => p.quote);
const players = t.onchain.position.map((pos) => newPlayer(pos.map(BigInt)));
const frames = [];
let b = cloneBasket(basket);
const ordersByTick = new Map();
for (const [tick, o] of t.orders) {
  if (!ordersByTick.has(tick)) ordersByTick.set(tick, []);
  ordersByTick.get(tick).push(o);
}
const tape = [];
for (let tick = 0; tick < t.ttl; tick++) {
  marketStep(b, shock, tick);
  const fills = [];
  for (const o of ordersByTick.get(tick) || []) {
    const f = executeOrder(b, players, o, tick);
    if (f) {
      fills.push(f);
      tape.push({ ...f, key: t.seats[f.player] });
    }
  }
  frames.push({
    tick,
    pools: b.pools.map((p) => ({ quote: p.quote, token: p.token, price: p.price() })),
    realized: players.map((p) => p.realized),
    fills,
  });
}
const last = frames[frames.length - 1];
const nominal = 40_000n * MICRO;

// --- header -----------------------------------------------------------------
$('headline').innerHTML = `
  <div><div class="k">Prize rule</div><div class="v">60 · 25 · 15</div></div>
  <div><div class="k">Shock</div><div class="v">token ${shock.drainedToken}</div></div>
  <div><div class="k">Gate</div><div class="v">tick ${shock.gateTick}</div></div>
  <div><div class="k">Seed</div><div class="v">VRF</div></div>
`;
$('roundId').textContent = `#${t.roundId}`;
$('pot').textContent = `${(Number(t.potLamports || 0) / 1e9).toFixed(4)} SOL`;
$('ticks').textContent = `${t.ttl}`;
$('root').textContent = t.onchain.root;
$('programLine').textContent = `${t.programId} · ${t.cluster}`;
$('scrub').max = String(frames.length - 1);

// --- render -----------------------------------------------------------------
function fmtUsd(v) {
  return (Number(v) / 1e6).toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 });
}

function render(idx, { revealShock = true } = {}) {
  const f = frames[Math.max(0, Math.min(idx, frames.length - 1))];
  $('tickLabel').textContent = `tick ${f.tick}`;

  $('pools').innerHTML = f.pools
    .map((p, i) => {
      const pct = Math.max(2, Math.min(100, (Number(p.quote) / Number(depth0[i])) * 100));
      const drained = i === shock.drainedToken && f.tick >= shock.gateTick;
      const price = Number(p.price) / 1e6;
      return `<div class="pool ${drained ? 'drained' : ''}">
        <span class="name">TKN-${i}</span>
        <span class="bar"><span class="fill" style="width:${pct}%"></span></span>
        <span class="px">$${price.toFixed(3)}</span>
      </div>`;
    })
    .join('');

  const showShock = revealShock && f.tick >= shock.gateTick;
  $('shock').innerHTML = showShock
    ? `Gate shut on <b>TKN-${shock.drainedToken}</b>: ${(shock.drainBps / 100).toFixed(1)}% of the depth is gone. Same quote, no exit.`
    : f.tick >= shock.armTick
    ? `Drift armed at tick ${shock.armTick}. The gate is still open — nobody knows which book it is.
       <span class="mono">(digest ${toHex(shockDigest(shock)).slice(0, 16)}…)</span>`
    : 'Pre-market. The shock exists already, sealed behind the VRF output.';

  const ranked = f.realized
    .map((v, seat) => ({ seat, v }))
    .sort((a, z) => (z.v === a.v ? a.seat - z.seat : z.v > a.v ? 1 : -1));
  $('board').innerHTML = ranked
    .map((r, place) => {
      const pct = Math.max(0.6, Math.min(100, (Number(r.v) / Number(nominal)) * 100));
      return `<div class="seat ${place === 0 ? 'winner' : ''}">
        <span class="pos">#${place + 1}</span>
        <span class="bar"><span class="fill" style="width:${pct}%"></span></span>
        <span class="usd">$${fmtUsd(r.v)}</span>
      </div>`;
    })
    .join('');
}

function renderTape(upTo = Infinity) {
  const rows = tape.filter((x) => x.tick <= upTo).slice(-40);
  $('tape').innerHTML = rows
    .map(
      (x) =>
        `<li>t${String(x.tick).padStart(2, '0')} · seat ${x.player} sells ${(Number(x.sold) / 1e6).toFixed(0)} TKN-${x.token} → <span class="amt">$${fmtUsd(x.outUsd)}</span></li>`
    )
    .join('');
}

let playing = false;
let cursor = 0;
function step() {
  if (!playing) return;
  cursor += 1;
  if (cursor >= frames.length) {
    cursor = frames.length - 1;
    playing = false;
    $('play').textContent = '⟲ Replay';
  }
  $('scrub').value = String(cursor);
  render(cursor);
  renderTape(frames[cursor].tick);
  if (playing) setTimeout(step, 260);
}

$('play').addEventListener('click', () => {
  if (cursor >= frames.length - 1) cursor = 0;
  playing = true;
  $('play').textContent = '❚❚ Pause';
  step();
});
$('scrub').addEventListener('input', (e) => {
  playing = false;
  $('play').textContent = '► Play';
  cursor = Number(e.target.value);
  render(cursor);
  renderTape(frames[cursor].tick);
});

render(frames.length - 1);
renderTape();
setTimeout(() => {
  cursor = 0;
  playing = true;
  $('play').textContent = '❚❚ Pause';
  step();
}, 400);

// --- verification -----------------------------------------------------------
$('verifyBtn').addEventListener('click', () => {
  const out = [];
  out.push(`randomness   ${t.randomness}`);
  const recomputedShock = deriveShock(randomness, Number(t.roundId), t.seats.length, t.ttl);
  const shockOk = JSON.stringify(recomputedShock) === JSON.stringify(t.shock);
  out.push(`shock        token ${recomputedShock.drainedToken}, drain ${recomputedShock.drainBps} bps, gate ${recomputedShock.gateTick}   ${shockOk ? '✓' : '✗'}`);

  const clonePlayers = t.onchain.position.map((pos) => newPlayer(pos.map(BigInt)));
  const run = replay(Number(t.roundId), basket, recomputedShock, clonePlayers, t.orders, t.ttl);
  out.push('');
  out.push('seat   replay         on-chain       ');
  let ok = shockOk;
  t.onchain.realized.forEach((v, i) => {
    const same = run.realized[i].toString() === String(v);
    ok &&= same;
    out.push(`  #${i}   $${fmtUsd(run.realized[i]).padStart(11)}   $${fmtUsd(v).padStart(11)}   ${same ? '✓' : '✗'}`);
  });
  const rootOk = toHex(run.root) === t.onchain.root;
  ok &&= rootOk;
  out.push('');
  out.push(`root (replay)   ${toHex(run.root)}`);
  out.push(`root (on-chain) ${t.onchain.root}   ${rootOk ? '✓' : '✗'}`);
  out.push('');
  out.push(ok ? '✅ verified — the board is exactly what the VRF output and the order log produce.' : '❌ mismatch');
  $('verifyOut').textContent = out.join('\n');
  $('verifyOut').style.color = ok ? 'var(--accent)' : 'var(--danger)';
});
