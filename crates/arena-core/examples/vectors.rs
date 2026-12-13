//! Emit golden vectors that the JavaScript mirror must reproduce.
//!
//!     cargo run -p arena-core --example vectors > tests/vectors.json
//!
//! `tests/engine.test.mjs` compares `web/engine.mjs` against this file, so a
//! change to the Rust engine that the browser copy does not share fails CI.

use arena_core::*;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn main() {
    let mut out = String::from("{\n  \"cases\": [\n");
    let mut first = true;

    for seed_byte in [0u8, 1, 7, 42, 200] {
        for (round_id, ttl) in [(1u64, 24u8), (99, 60), (123456, 60)] {
            let randomness = [seed_byte; 32];
            let shock = derive_shock(&randomness, round_id, 4, ttl);
            let basket = Basket::reference();
            let mut players = [
                PlayerState::new([10_000 * MICRO; TOKENS]),
                PlayerState::new([10_000 * MICRO; TOKENS]),
                PlayerState::new([10_000 * MICRO; TOKENS]),
            ];
            let orders = [
                (0u8, Order { player: 0, token: shock.drained_token, bps: 10_000 }),
                (shock.gate_tick + 1, Order { player: 1, token: (shock.drained_token + 1) % 4, bps: 10_000 }),
                (shock.gate_tick + 2, Order { player: 1, token: (shock.drained_token + 2) % 4, bps: 7_500 }),
                (shock.gate_tick + 2, Order { player: 2, token: shock.drained_token, bps: 5_000 }),
                (ttl.saturating_sub(1), Order { player: 2, token: (shock.drained_token + 3) % 4, bps: 10_000 }),
            ];
            let run = replay(round_id, &basket, &shock, &mut players, &orders, ttl);

            if !first {
                out.push_str(",\n");
            }
            first = false;
            out.push_str(&format!(
                "    {{\n      \"randomness\": \"{}\",\n      \"roundId\": {},\n      \"entrants\": 4,\n      \"ttl\": {},\n      \"shock\": {{\"drainedToken\": {}, \"drainBps\": {}, \"driftBps\": {:?}, \"armTick\": {}, \"gateTick\": {}}},\n      \"shockDigest\": \"{}\",\n      \"orders\": [{}],\n      \"realized\": [{}, {}, {}],\n      \"winners\": [{}, {}, {}],\n      \"root\": \"{}\"\n    }}",
                hex(&randomness),
                round_id,
                ttl,
                shock.drained_token,
                shock.drain_bps,
                shock.drift_bps,
                shock.arm_tick,
                shock.gate_tick,
                hex(&shock.digest()),
                orders
                    .iter()
                    .map(|(tick, o)| format!(
                        "[{}, {{\"player\": {}, \"token\": {}, \"bps\": {}}}]",
                        tick, o.player, o.token, o.bps
                    ))
                    .collect::<Vec<_>>()
                    .join(", "),
                run.final_realized[0],
                run.final_realized[1],
                run.final_realized[2],
                run.winners[0],
                run.winners[1],
                run.winners[2],
                hex(&run.root),
            ));
        }
    }
    out.push_str("\n  ]\n}\n");
    println!("{out}");
}
