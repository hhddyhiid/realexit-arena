# Design

RealExit Arena is a small game with a strict rule: **the round is a pure
function of public inputs**. This document is the rules, the state machine, the
money flow and the threat model, in the order a reviewer would ask about them.

## 1. The premise

RealExit answers "what would I actually get if I sold this position today?" for
long-tail Solana tokens. Its engine is a constant-product exit model: sell into
the pools that pay out in a stablecoin or SOL, at the pool's real depth, with a
30 bps fee, and report the haircut.

The arena turns that model into a game. A round is a basket of four thin tokens
and a time limit. Everyone gets the same standard book. A market shock is drawn
at random. Whoever converts the most of their book into dollars before the clock
runs out wins the pot.

What makes it a game and not a lottery:

- the shock is unknown when you plan, so the first decision is a bet;
- the shock is known once drawn, so the second decision is a reflex;
- the exit curve punishes size, so the third decision is *how much, how fast*.

## 2. Numbers

| Quantity | Value |
|---|---|
| Tokens per basket | 4 |
| Seats per round | 12 max (demo: 4) |
| Ticks | 8–120 (demo: 24) |
| Starting position | $10,000 of each token |
| Pool depth at open | $50,000 a side |
| AMM fee | 30 bps |
| Depth drain | 1,500–6,000 bps of both reserves |
| Price drift | ±2,500 bps per token |
| Payout split | 60 / 25 / 15 (winner-takes-all under 3 seats) |

All amounts are integers: micro-dollars (`1 USD = 1_000_000`) and micro-tokens.
There is no floating point anywhere in the engine, which is why the on-chain
result and the browser replay agree to the last unit.

## 3. The shock

```rust
derive_shock(randomness: [u8; 32], round_id: u64, entrants: u8, ttl: u8) -> Shock
```

1. `seed = SHA256("realexit-arena/seed/v1" ‖ randomness ‖ round_id_le ‖ entrants ‖ ttl)`
2. Each field is drawn from `SHA256("realexit-arena/draw/v1" ‖ seed ‖ domain ‖ index_le)`,
   the first 8 bytes read little-endian and reduced modulo the field's range.
3. Fields: `drained_token ∈ [0,4)`, `drain_bps ∈ [1500, 6000]`,
   `drift_bps[i] ∈ [-2500, 2500]`, `arm_tick ∈ [1, ttl/2)`,
   `gate_tick ∈ (arm_tick+2, ttl)`.

The round id and the seat count are mixed in, so the same VRF bytes can never be
replayed into the same market in a different round. The request's `caller_seed`
is `SHA256("realexit-arena/caller/v1" ‖ round_id ‖ entrants ‖ nonce)`; the nonce
increments per request inside the program and is echoed back as a callback
argument, so a late fulfilment for an older request is rejected
(`StaleRandomness`) rather than applied to a round that has moved on.

## 4. Market mechanics

**Sell.** Selling `a` tokens into a pool of `(T, Q)` pays
`Q · a·(1−f) / (T + a·(1−f))` with `f = 30 bps`, then updates `T += a·(1−f)`,
`Q −= out`. This is the constant-product curve with the fee taken in tokens.

**Drift.** Moving a pool to a new price while preserving `k = T·Q` is what an
arbitrageur does after a price change:
`Q' = isqrt(k·p/1e6)`, `T' = isqrt(k·1e6/p)`. Because the invariant is preserved,
applying the drift tick by tick and applying it in one jump land on the same
state — a property the engine tests (`market_state_is_path_independent`).

**The gate.** At `gate_tick` the drained token's pool loses `drain_bps` of *both*
reserves. The price is unchanged; the depth is gone. This is the rug scenario
RealExit exists to measure: the quote still looks fine, the exit no longer is.

**Scoring.** `realized_usd = Σ out_usd` over a player's fills. All seats start
with the same nominal, so ranking by dollars is ranking by recovery ratio. Ties
break on the lower public key, so a board is never ambiguous.

## 5. State machine

```
Open ──seal──▶ Sealed ──delegate──▶ (rollup) ──request_shock──▶ Sealed
   │                                                        │callback_shock
   │ join ×N                                                ▼
   └──────────────────────────────────────────────────── Live
                                              submit_order / advance_tick
                                                            │ tick == ttl
                                                            ▼
                                                        Finished ──settle──▶ Settled
                                                                             │
                                              commit / commit_and_undelegate│
                                                                             ▼
                                                        (base layer) ──payout──▶ Paid
```

- `Open` — anyone can join, the pot grows.
- `Sealed` — the guest list is closed; no more seats, so `entrants` is fixed
  before the shock is requested (the shock depends on it).
- `Live` — only inside the rollup. `submit_order` queues an exit for the current
  tick; `advance_tick` applies the market step and fills the queue in submission
  order, then increments the clock.
- `Finished` — the clock reached `ttl`.
- `Settled` — the ranking and the state root are frozen into the account.
- `Paid` — the pot has left the escrow.

## 6. Money

Stakes go into an escrow PDA (`["escrow", round_id]`) owned by the program at
join time. Payout happens **on the base layer after undelegation** and pays
`60/25/15` of the escrow balance to the winners in rank order; the caller must
pass the winner accounts in exactly the settled order, and the program checks
each one against `players[ranks[i]].key`. Dust and unclaimed places go to the
payer so the escrow can close.

Splitting the payout from settlement is deliberate: settlement is a rollup
computation (cheap, fast, reversible by re-running), payment is a base-layer
lamport move (final). Neither can be used to fake the other.

## 7. Threat model

| Attack | Why it fails |
|---|---|
| Operator picks a friendly shock | The shock is derived from the VRF output; the request's seed is a hash the operator cannot vary (nonce is monotonic, round and seats fixed). |
| Player grinds the seed | `caller_seed` contains no player input at all. |
| Forged oracle callback | `#[vrf_callback]` requires the signer to be this program's scoped VRF identity PDA, derived at compile time. |
| Late or replayed callback | Callback carries the request nonce; the round stores it; mismatches revert. |
| Keeper fast-forwards the clock | `advance_tick` requires `clock.slot > last_slot` and moves the clock by exactly one. |
| Trading after the market is gone | `submit_order` requires `phase == Live`; `settle` requires `Finished`. |
| Double payout | `payout` requires `phase == Settled` and sets `Paid`. Winner accounts are checked against the settled board. |
| Paying a friend instead of the winner | Winner accounts are matched positionally against `ranks`; a mismatch reverts. |
| Faking a good result after the fact | The state root is committed to Solana; anyone can recompute it from the VRF bytes and the order log (see `docs/VERIFICATION.md`). |
| Selling more than you hold | `execute_order` clamps to `remaining`, and `remaining` is only ever reduced. |

## 8. What is deliberately out of scope

- **Real value on devnet.** The demo pot is SOL and the program is a devnet
  build; a production round should escrow an SPL stablecoin and be deployed with
  a reviewed key. The settlement and payout logic do not change.
- **More than one pool per token.** RealExit prices up to three; the arena uses
  one so the on-chain split is exact integer maths and hand-checkable.
- **A front-end wallet adapter.** The viewer is read-only and the client signs
  with local keypairs; a hosted UI would add a wallet connection in front of the
  same instructions.
