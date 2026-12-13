# RealExit Arena

**Play the market. Not the operator.**

A four-player exit tournament on Solana. A round opens with a thin market of four
long-tail tokens and one question: *when the exit closes, who gets their dollars
out?* The market shock — which token loses its depth, how hard, and at which tick
the gate shuts — is drawn by **Solana VRF**, so nobody, operator included, can
choose a friendlier market. The round itself runs inside a **MagicBlock Ephemeral
Rollup**, where every tick is ~10 ms and every order is free, and only the settled
board, its state root and the pot come back to the base layer.

```
create ─▶ join ×N ─▶ seal ─▶ delegate ─▶ VRF request ─▶ oracle callback
      ─▶ ticks of live trading (rollup) ─▶ settle ─▶ commit + undelegate
      ─▶ payout (base layer)
```

Every number a round produces is a pure function of

```
(basket, VRF output, order log)
```

which is what makes the result checkable by anyone, in the browser, in one click.

---

## Status

| | |
|---|---|
| Live viewer | <https://hhddyhiid.github.io/arena/> (press **Recompute the round**) |
| Code | <https://github.com/hhddyhiid/realexit-arena> (MIT) |
| Program (devnet) | [`FtdpXVgexWPfBBJuBPRM27QAt6Vy9usPJi3UfGUYAhsL`](https://explorer.solana.com/address/FtdpXVgexWPfBBJuBPRM27QAt6Vy9usPJi3UfGUYAhsL?cluster=devnet) |
| Rollup | `devnet-as.magicblock.app` (validator `MAS1Dt9…k57`) |
| Integration | MagicBlock **Ephemeral Rollup + Solana VRF** (`ephemeral-rollups-sdk 0.18.2`, anchor 1.2.2) |
| Verified round | `#999009` — 4 seats, 24 ticks, pot 0.0403502 SOL, root `17a17e3f…8b1e4d` |
| Demo clip | [`docs/demo.mp4`](docs/demo.mp4) — the viewer playing round #999009, then verifying it |
| Round account | [`93EJtrNNqjTf22SEuafKAuSNXfY4B3X6tTUxVqzLoncy`](https://explorer.solana.com/address/93EJtrNNqjTf22SEuafKAuSNXfY4B3X6tTUxVqzLoncy?cluster=devnet) |
| Tests | Rust engine 12/12 · engine-parity (Rust ↔ JS) 16/16 · one full devnet round end to end |

The round in `web/rounds/999009.json` was played on devnet, settled in the
rollup, committed to Solana and paid out. `npm run verify` recomputes it and
compares the root.

## Why this is a MagicBlock project, not a Solana project with a VRF stapled on

Two properties of the game *require* the stack:

**The shock has to be unmanipulable.** The whole game is one random event. If the
operator picks it, the tournament is theatre; if a whale can bias it, the pot is
his. So it is `derive_shock(VRF bytes, round_id, entrants, ttl)` — 32 bytes from
the oracle, expanded with SHA-256 into `drained_token`, `drain_bps`, four price
drifts, an arming tick and a gate tick. The request's `caller_seed` is itself a
hash of the round, its seats and a monotonic nonce, so a caller cannot grind it.
The callback is authenticated by `#[vrf_callback]`, which checks the scoped VRF
identity PDA of *this* program — a callback from anyone else is rejected.

**The game is a reflex, not a transaction.** 24 ticks × up to four orders each,
with a reaction window measured in hundreds of milliseconds. On the base layer
that is 400 ms per tick plus a fee per order — the gate closes before a human can
answer. In the rollup the same loop is gasless and one tick per ~10 ms slot.
`advance_tick` is permissionless but cannot be gamed: it advances exactly one
tick per rollup slot (`clock.slot > last_slot`), so a keeper cannot fast-forward
the round past the players.

## How a round is verified

```
randomness 495d2022…#c66d8a5c37d          ← public, in the round account before any trade
     │
     ├─ derive_shock() ─▶ token 0, drain 5949 bps, gate tick 17
     │
     ├─ replay(basket, shock, orders) ─▶ state root 17a17e3f…8b1e4d
     │                                    on-chain root 17a17e3f…8b1e4d  ✓
     └─ per-seat banked USD              ─▶ identical to the committed board ✓
```

The engine exists twice on purpose: `crates/arena-core` (Rust, runs on-chain
inside the rollup) and `web/engine.mjs` (JavaScript, runs in the browser). They
are kept honest by `tests/vectors.json`, generated from the Rust engine and
replayed by `tests/engine.test.mjs` — 16 golden rounds that must match bit for
bit, root included. If the two ever disagree, CI fails.

## Repository

```
crates/arena-core/        the engine: pool maths, VRF→shock, ranking, state root
  src/lib.rs              ~500 lines, integer only, no floating point
  tests/engine.rs         12 tests (invariants, fairness, path independence, replay)
  examples/vectors.rs     emits the golden vectors the JS mirror is checked against
programs/arena/           the Anchor program
  src/lib.rs              12 instructions: create/join/seal/delegate/request_shock/
                          callback_shock/submit_order/advance_tick/settle/commit/
                          undelegate/payout (+ test-only shock injection)
client/arena.mjs          instruction builders + account decoding (no Anchor JS)
scripts/demo-round.mjs    plays a whole round on devnet + rollup, writes a transcript
scripts/verify-round.mjs  re-runs a transcript and compares it with the chain
web/                      the round viewer and the in-browser verifier
docs/DESIGN.md            game rules, state machine, threat model
docs/VERIFICATION.md      how to check a round, and what each check proves
```

## Running it

### The engine and its tests

```bash
cargo test -p arena-core                       # 12 tests
cargo run -q -p arena-core --example vectors > tests/vectors.json
npm test                                       # Rust↔JS parity, 16 cases
```

### The viewer

```bash
npm run serve     # http://localhost:8787  (loads web/rounds/999009.json)
npm run verify    # prints the same check the page's button runs
```

### A fresh round on devnet

Needs a funded devnet keypair at `~/.config/solana/id.json` and the program
deployed:

```bash
cargo build-sbf --manifest-path programs/arena/Cargo.toml
solana program deploy target/deploy/arena.so \
  --program-id target/deploy/arena-keypair.json \
  --url https://rpc.magicblock.app/devnet

ROUND_ID=$(date +%s) BASE_RPC=https://api.devnet.solana.com npm run demo
```

Four seats are funded with 0.03 SOL each, buy in for 0.01 SOL, and play four
different strategies. The script prints every signature, writes
`build/round-<id>.json`, and can be verified immediately with `npm run verify`.

### A round with no network at all

`scripts/local-round.mjs` plays the same loop against a local
`solana-test-validator`, with the shock injected instead of drawn (the program
ships a `test-inject` feature that compiles `dev_inject_shock` out of the
deployed build). It needs a validator that starts on a fast disk — on a network
filesystem the genesis takes minutes to come up — so it is a laptop tool, not a
CI job:

```bash
cargo build-sbf --manifest-path programs/arena/Cargo.toml --features test-inject
node scripts/local-round.mjs
```

## The game in one paragraph

Everybody starts with $10,000 of each of four tokens, held in four pools with
$50k of depth a side. Selling pushes the constant-product curve; the fee is 30
bps, the same as RealExit's exit model. Over 24 ticks the basket drifts toward
the shock's prices, and at the gate tick the drained token's pool loses up to 60 %
of its depth — the price does not move, the exit simply stops existing. Players
may sell any share of what they still hold, once per tick per order. Whoever
banked the most dollars takes 60 % of the pot, then 25 %, then 15 %. A player who
sells blind and a player who reacts to the shock can differ by 2× on the same
market — the gap between them is the game.

## Honest notes

- **Latency.** `npm run demo` reports ~600 ms per tick, but that is a full
  HTTPS round trip from a client on the other side of the planet (submit, send,
  confirm). It is not the rollup's block time; the rollup runs ~10 ms slots and
  the program enforces one tick per slot. We report the number we measured and
  say what it measures.
- **Payouts are lamports on devnet.** The pot is SOL for the demo. A production
  round should hold an SPL stablecoin; the settlement logic does not change.
- **Delegation is optimistic.** State reaches the base layer when the program
  commits, and undelegation finalises a few seconds later; the client waits for
  the base-layer owner to come back before paying out.
- **The engine assumes one pool per token.** RealExit prices up to three; the
  arena uses one so the on-chain split is integer-exact and hand-checkable.

## CI

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs on every push: the
engine tests, a check that `tests/vectors.json` matches the engine, the Rust↔JS
parity run, and a host type-check of the program. All three jobs are green on
`main` (engine 32 s, parity 17 s, program 53 s).

## License

MIT.
