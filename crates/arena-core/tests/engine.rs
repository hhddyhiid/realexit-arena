use arena_core::*;

fn approx(a: u64, b: u64, tol_bps: u64) -> bool {
    if a == b {
        return true;
    }
    let hi = a.max(b) as u128;
    let lo = a.min(b) as u128;
    if hi == 0 {
        return true;
    }
    ((hi - lo) * BPS as u128 / hi) <= tol_bps as u128
}

#[test]
fn pool_sell_matches_the_bankers_arithmetic() {
    // $10k of a $1 token sold into a $50k/$50k pool, 30 bps fee.
    let mut pool = Pool::new(50_000 * MICRO, 50_000 * MICRO);
    assert_eq!(pool.price(), MICRO);
    let out = pool.quote_sell(10_000 * MICRO);
    // 50_000 * (10_000 * 0.997) / (50_000 + 9_970) = 8_312.49
    assert!(approx(out, 8_312 * MICRO + 489_000, 1), "got {out}");
    assert!(out < 10_000 * MICRO, "a thin pool always haircuts the exit");

    let before = pool.k();
    let paid = pool.sell(10_000 * MICRO);
    assert_eq!(paid, out);
    assert!(pool.k() >= before, "fees only ever add to k");
    assert!(pool.price() < MICRO, "selling pushes the price down");
}

#[test]
fn zero_and_dust_sells_do_not_panic() {
    let mut pool = Pool::new(50_000 * MICRO, 50_000 * MICRO);
    assert_eq!(pool.sell(0), 0);
    assert_eq!(Pool::new(0, 0).sell(MICRO), 0);
    let _ = pool.sell(1);
}

#[test]
fn rebalance_preserves_depth_and_moves_price() {
    let mut pool = Pool::new(50_000 * MICRO, 50_000 * MICRO);
    let k = pool.k();
    pool.rebalance_to_price(MICRO * 125 / 100); // +25 %
    assert!(approx(pool.price(), MICRO * 125 / 100, 2), "price {}", pool.price());
    assert!(approx(pool.k() as u64, k as u64, 2), "k drifted");
}

#[test]
fn draining_depth_keeps_the_quote_and_kills_the_exit() {
    let mut pool = Pool::new(50_000 * MICRO, 50_000 * MICRO);
    let price = pool.price();
    let before = pool.quote_sell(10_000 * MICRO);
    pool.withdraw_bps(5_000);
    assert_eq!(pool.price(), price, "LP withdrawal does not move the price");
    let after = pool.quote_sell(10_000 * MICRO);
    // Half the depth costs this $10k exit 14 % of its proceeds, and the damage
    // grows with size: a seller twice as large loses far more than twice as much.
    assert!(approx(after, 7_127 * MICRO, 1), "got {after}");
    let half_depth_big = pool.quote_sell(20_000 * MICRO);
    let mut deep = Pool::new(50_000 * MICRO, 50_000 * MICRO);
    let deep_big = deep.quote_sell(20_000 * MICRO);
    assert!(
        (1.0 - half_depth_big as f64 / deep_big as f64) > (1.0 - after as f64 / before as f64),
        "the haircut grows with the size of the exit"
    );
}

#[test]
fn shock_is_deterministic_and_inside_its_bounds() {
    let r = [7u8; 32];
    let a = derive_shock(&r, 42, 4, TICKS);
    let b = derive_shock(&r, 42, 4, TICKS);
    assert_eq!(a, b);
    assert_eq!(a.digest(), b.digest());

    for i in 0..500u64 {
        let mut seed = [0u8; 32];
        seed[..8].copy_from_slice(&i.to_le_bytes());
        let s = derive_shock(&seed, i, 4, TICKS);
        assert!(s.drained_token < TOKENS as u8);
        assert!(s.drain_bps as u64 >= DRAIN_MIN_BPS && s.drain_bps as u64 <= DRAIN_MAX_BPS);
        assert!(s.arm_tick >= 1 && s.arm_tick < s.gate_tick);
        assert!(s.gate_tick < TICKS);
        for d in s.drift_bps {
            assert!(d as i64 >= DRIFT_MIN_BPS && d as i64 <= DRIFT_MAX_BPS);
        }
    }
}

#[test]
fn shock_changes_with_randomness_and_round() {
    let r = [7u8; 32];
    let a = derive_shock(&r, 1, 4, TICKS);
    let b = derive_shock(&r, 2, 4, TICKS);
    assert_ne!(a, b, "round id is mixed into the seed");
    let mut r2 = r;
    r2[0] ^= 1;
    assert_ne!(a, derive_shock(&r2, 1, 4, TICKS));
}

#[test]
fn drained_token_is_close_to_uniform() {
    let mut counts = [0u32; TOKENS];
    for i in 0..4_000u64 {
        let mut seed = [0u8; 32];
        seed[..8].copy_from_slice(&i.to_le_bytes());
        counts[derive_shock(&seed, i, 4, TICKS).drained_token as usize] += 1;
    }
    for c in counts {
        assert!((850..1150).contains(&c), "counts {counts:?}");
    }
}

#[test]
fn market_state_is_path_independent() {
    let basket = Basket::reference();
    let shock = derive_shock(&[9u8; 32], 7, 4, TICKS);

    let mut stepped = basket;
    for tick in 0..=shock.gate_tick {
        market_step(&mut stepped, &shock, tick);
    }

    let mut jumped = basket;
    market_step(&mut jumped, &shock, shock.gate_tick);

    for i in 0..TOKENS {
        assert!(approx(stepped.pools[i].token, jumped.pools[i].token, 1), "token {i}");
        assert!(approx(stepped.pools[i].quote, jumped.pools[i].quote, 1), "quote {i}");
    }
}

#[test]
fn orders_never_sell_more_than_held() {
    let mut basket = Basket::reference();
    let mut players = [PlayerState::new([10_000 * MICRO; TOKENS])];
    let mut total = 0u64;
    for _ in 0..5 {
        let f = execute_order(&mut basket, &mut players, &Order { player: 0, token: 0, bps: 5_000 }, 1);
        total += f.expect("fill").sold;
    }
    // Five halves: 96.875 % of the position, never more.
    assert_eq!(total, 9_687_500_000);
    assert!(execute_order(&mut basket, &mut players, &Order { player: 0, token: 0, bps: 0 }, 2).is_none());
    assert!(execute_order(&mut basket, &mut players, &Order { player: 9, token: 0, bps: 100 }, 2).is_none());
    // Selling the last of it works exactly once.
    let f = execute_order(&mut basket, &mut players, &Order { player: 0, token: 0, bps: 10_000 }, 2).expect("final fill");
    assert_eq!(f.sold, 10_000 * MICRO - 9_687_500_000);
    assert!(execute_order(&mut basket, &mut players, &Order { player: 0, token: 0, bps: 10_000 }, 3).is_none());
}

#[test]
fn ranking_breaks_ties_by_key() {
    let players = [
        PlayerState { position: [0; TOKENS], remaining: [0; TOKENS], realized_usd: 100 },
        PlayerState { position: [0; TOKENS], remaining: [0; TOKENS], realized_usd: 200 },
        PlayerState { position: [0; TOKENS], remaining: [0; TOKENS], realized_usd: 200 },
    ];
    let mut keys = [[0u8; 32]; MAX_PLAYERS];
    keys[1][0] = 9;
    keys[2][0] = 3;
    let ranked = rank(&players, &keys);
    assert_eq!(ranked[0], 2, "equal dollars, lower key first");
    assert_eq!(ranked[1], 1);
    assert_eq!(ranked[2], 0);
}

#[test]
fn replay_is_reproducible_and_binds_every_input() {
    let basket = Basket::reference();
    let shock = derive_shock(&[3u8; 32], 11, 4, TICKS);
    let orders = [
        (0u8, Order { player: 0, token: 0, bps: 10_000 }),
        (shock.gate_tick + 1, Order { player: 0, token: 1, bps: 10_000 }),
        (shock.gate_tick + 1, Order { player: 1, token: 2, bps: 5_000 }),
    ];

    let run = |basket: &Basket, shock: &Shock| {
        let mut players = [
            PlayerState::new([10_000 * MICRO; TOKENS]),
            PlayerState::new([10_000 * MICRO; TOKENS]),
        ];
        replay(11, basket, shock, &mut players, &orders, TICKS)
    };

    let a = run(&basket, &shock);
    let b = run(&basket, &shock);
    assert_eq!(a.root, b.root);
    assert_eq!(a.final_realized, b.final_realized);
    assert_eq!(a.fills, 3);

    let mut other = basket;
    other.pools[0].quote += 1_000 * MICRO;
    assert_ne!(a.root, run(&other, &shock).root);

    let mut shock2 = shock;
    shock2.drain_bps += 1;
    assert_ne!(a.root, run(&basket, &shock2).root);
}

#[test]
fn waiting_for_the_shock_beats_selling_blind() {
    // The game has skill in it: a player who holds until the gate shuts loses
    // far more than one who can see the shock and rotate out of the drained
    // token first. Run both strategies on the same round.
    let basket = Basket::reference();
    let mut blind_side = [PlayerState::new([10_000 * MICRO; TOKENS])];
    let mut awake_side = [PlayerState::new([10_000 * MICRO; TOKENS])];

    for i in 0..200u64 {
        let mut seed = [0u8; 32];
        seed[..8].copy_from_slice(&i.to_le_bytes());
        let shock = derive_shock(&seed, i, 1, TICKS);
        if shock.drain_bps < 3_000 {
            continue;
        }
        let drained = shock.drained_token as usize;

        // Blind: dump everything at tick 0, before anyone knows anything.
        let mut b = basket;
        let mut p = [PlayerState::new([10_000 * MICRO; TOKENS])];
        let blind = replay(i, &b, &shock, &mut p,
            &(0..TOKENS).map(|t| (0u8, Order { player: 0, token: t as u8, bps: 10_000 })).collect::<Vec<_>>(),
            TICKS);

        // Awake: same dump, but one tick after the gate, out of the drained token first.
        let mut orders: Vec<(u8, Order)> = (0..TOKENS)
            .map(|t| (0u8, Order { player: 0, token: t as u8, bps: 10_000 }))
            .collect();
        orders.rotate_left(drained);
        let orders: Vec<(u8, Order)> = orders
            .into_iter()
            .map(|o| (shock.gate_tick + 1, o.1))
            .collect();
        let awake = replay(i, &b, &shock, &mut p, &orders, TICKS);
        let _ = &mut b;

        if blind.final_realized[0] > awake.final_realized[0] {
            blind_side[0].realized_usd += 1;
        } else {
            awake_side[0].realized_usd += 1;
        }
    }
    assert!(
        awake_side[0].realized_usd > blind_side[0].realized_usd * 3,
        "a reacting player should dominate: awake {} vs blind {}",
        awake_side[0].realized_usd,
        blind_side[0].realized_usd
    );
}
