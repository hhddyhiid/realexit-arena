//! RealExit Arena — a provably-fair exit tournament.
//!
//! Base layer: rounds are opened, players buy in, the round account is
//! delegated to a MagicBlock Ephemeral Rollup.
//!
//! Rollup: the round asks Solana VRF for its market event, the oracle answers in
//! the rollup, players trade tick by tick (every tick is one ~10 ms rollup slot
//! and costs no fee), and the finished board is committed back to Solana.
//!
//! Every number in the round comes from [`arena_core`], the same engine the
//! replay tool runs in a browser, so the leaderboard can be recomputed by
//! anyone from `(basket, VRF output, order log)`.

use anchor_lang::prelude::*;
use ephemeral_rollups_sdk::anchor::{delegate, ephemeral, vrf, vrf_callback};
use ephemeral_rollups_sdk::consts::{MAGIC_CONTEXT_ID, MAGIC_PROGRAM_ID};
use ephemeral_rollups_sdk::cpi::DelegateConfig;
use ephemeral_rollups_sdk::ephem::MagicIntentBundleBuilder;
use ephemeral_rollups_sdk::vrf::consts::program_identity_pubkey;
use ephemeral_rollups_sdk::vrf::instructions::{
    create_request_randomness_ix_const, RequestRandomnessParams,
};
use ephemeral_rollups_sdk::vrf::types::SerializableAccountMeta;

use arena_core as eng;

declare_id!("FtdpXVgexWPfBBJuBPRM27QAt6Vy9usPJi3UfGUYAhsL");

pub const ROUND_SEED: &[u8] = b"round";
pub const ESCROW_SEED: &[u8] = b"escrow";
pub const TOKENS: usize = eng::TOKENS;
pub const MAX_PLAYERS: usize = eng::MAX_PLAYERS;
pub const MAX_QUEUE: usize = 32;
/// Nominal size of the starting position in each token, in whole dollars.
pub const POSITION_USD: u64 = 10_000;

pub const PHASE_OPEN: u8 = 0;
pub const PHASE_SEALED: u8 = 1;
pub const PHASE_LIVE: u8 = 2;
pub const PHASE_FINISHED: u8 = 3;
pub const PHASE_SETTLED: u8 = 4;
pub const PHASE_PAID: u8 = 5;

/// The identity this program signs its randomness requests with.
const PROGRAM_IDENTITY: Pubkey = program_identity_pubkey(&crate::ID);

#[ephemeral]
#[program]
pub mod arena {
    use super::*;

    /// Open a round. `tokens` is `[price_usd_micro, token_reserve, quote_reserve]`
    /// per token, which is exactly the data RealExit reads off a pool.
    pub fn create_round(
        ctx: Context<CreateRound>,
        round_id: u64,
        ttl: u8,
        tokens: [[u64; 3]; TOKENS],
    ) -> Result<()> {
        require!((8..=120).contains(&ttl), ArenaError::BadTtl);
        let round = &mut ctx.accounts.round;
        round.authority = ctx.accounts.authority.key();
        round.round_id = round_id;
        round.ttl = ttl;
        round.phase = PHASE_OPEN;
        round.tick = 0;
        round.entrants = 0;
        round.nonce = 0;
        for i in 0..TOKENS {
            let [price, token, quote] = tokens[i];
            require!(price > 0 && token > 0 && quote > 0, ArenaError::BadBasket);
            round.pool_token[i] = token;
            round.pool_quote[i] = quote;
            round.open_price[i] = price;
        }
        msg!("round {} open, {} ticks, basket {:?}", round_id, ttl, round.open_price);
        Ok(())
    }

    /// Buy in. The stake goes to the round escrow and the player receives the
    /// standard position: `POSITION_USD` of every token in the basket.
    pub fn join_round(ctx: Context<JoinRound>, stake: u64) -> Result<()> {
        let round = &mut ctx.accounts.round;
        require!(round.phase == PHASE_OPEN, ArenaError::NotOpen);
        require!((round.entrants as usize) < MAX_PLAYERS, ArenaError::RoundFull);
        require!(stake > 0, ArenaError::BadStake);

        let player = ctx.accounts.player.to_account_info();
        let escrow = ctx.accounts.escrow.to_account_info();
        anchor_lang::system_program::transfer(
            CpiContext::new(
                ctx.accounts.system_program.key(),
                anchor_lang::system_program::Transfer { from: player, to: escrow },
            ),
            stake,
        )?;

        let idx = round.entrants as usize;
        let mut position = [0u64; TOKENS];
        for i in 0..TOKENS {
            // dollars -> micro-tokens at the opening mark
            position[i] = (POSITION_USD as u128 * eng::MICRO as u128 * eng::MICRO as u128
                / round.open_price[i] as u128) as u64;
        }
        round.players[idx] = PlayerSlot {
            key: ctx.accounts.player.key(),
            stake,
            position,
            remaining: position,
            realized: 0,
        };
        round.entrants += 1;
        emit!(Joined {
            round: round.round_id,
            player: ctx.accounts.player.key(),
            seat: idx as u8,
            stake,
        });
        Ok(())
    }

    /// Close the guest list; only then can the round be delegated and drawn.
    pub fn seal_round(ctx: Context<SealRound>) -> Result<()> {
        let round = &mut ctx.accounts.round;
        require_keys_eq!(ctx.accounts.authority.key(), round.authority, ArenaError::NotAuthority);
        require!(round.phase == PHASE_OPEN, ArenaError::NotOpen);
        require!(round.entrants > 0, ArenaError::NoPlayers);
        round.phase = PHASE_SEALED;
        Ok(())
    }

    /// Hand the round account to the delegation program. From here the round
    /// only advances inside the rollup.
    pub fn delegate_round(ctx: Context<DelegateRound>, round_id: u64) -> Result<()> {
        {
            // Read the round straight out of the account: Anchor's `del`
            // account must stay an AccountInfo because it is re-serialized
            // after the handler, by which time the delegation program owns it.
            require_keys_eq!(*ctx.accounts.round.owner, crate::ID, ArenaError::NotAuthority);
            let data = ctx.accounts.round.try_borrow_data()?;
            let mut slice: &[u8] = &data;
            let round = Round::try_deserialize(&mut slice)?;
            require_eq!(round_id, round.round_id, ArenaError::WrongRound);
            require_keys_eq!(ctx.accounts.payer.key(), round.authority, ArenaError::NotAuthority);
            require!(round.phase == PHASE_SEALED, ArenaError::NotSealed);
        }
        ctx.accounts.delegate_round(
            &ctx.accounts.payer,
            &[ROUND_SEED, &round_id.to_le_bytes()],
            DelegateConfig {
                validator: ctx.remaining_accounts.first().map(|a| a.key()),
                ..Default::default()
            },
        )?;
        msg!("round {} delegated to {:?}", round_id, ctx.remaining_accounts.first());
        Ok(())
    }

    /// Ask Solana VRF for this round's market event. The caller cannot choose
    /// the seed: it is a hash of the round, its seats and a monotonic nonce.
    pub fn request_shock(ctx: Context<RequestShock>) -> Result<()> {
        let round_key = ctx.accounts.round.key();
        let (round_id, caller_seed, nonce) = {
            let round = &mut ctx.accounts.round;
            require_keys_eq!(ctx.accounts.payer.key(), round.authority, ArenaError::NotAuthority);
            require!(round.phase == PHASE_SEALED, ArenaError::NotSealed);
            round.nonce = round.nonce.wrapping_add(1);
            (
                round.round_id,
                eng::caller_seed(round.round_id, round.entrants, round.nonce),
                round.nonce,
            )
        };

        let ix = create_request_randomness_ix_const(
            RequestRandomnessParams {
                payer: ctx.accounts.payer.key(),
                oracle_queue: ctx.accounts.oracle_queue.key(),
                callback_program_id: ID,
                callback_discriminator: instruction::CallbackShock::DISCRIMINATOR.to_vec(),
                caller_seed,
                accounts_metas: Some(vec![SerializableAccountMeta {
                    pubkey: round_key,
                    is_signer: false,
                    is_writable: true,
                }]),
                callback_args: Some(vec![nonce]),
            },
            PROGRAM_IDENTITY,
        );
        ctx.accounts
            .invoke_signed_vrf(&ctx.accounts.payer.to_account_info(), &ix)?;
        emit!(ShockRequested { round: round_id, nonce });
        Ok(())
    }

    /// Oracle callback inside the rollup. The `#[vrf_callback]` macro proves
    /// the caller is this program's VRF identity, so no third party can invent
    /// a market.
    pub fn callback_shock(
        ctx: Context<CallbackShock>,
        randomness: [u8; 32],
        nonce: u8,
    ) -> Result<()> {
        let round = &mut ctx.accounts.round;
        require!(round.phase == PHASE_SEALED, ArenaError::NotSealed);
        require_eq!(nonce, round.nonce, ArenaError::StaleRandomness);

        let shock = eng::derive_shock(&randomness, round.round_id, round.entrants, round.ttl);
        round.randomness = randomness;
        round.shock_bytes = shock.to_bytes();
        round.tick = 0;
        round.last_slot = Clock::get()?.slot;
        round.phase = PHASE_LIVE;
        emit!(ShockDrawn {
            round: round.round_id,
            drained_token: shock.drained_token,
            drain_bps: shock.drain_bps,
            arm_tick: shock.arm_tick,
            gate_tick: shock.gate_tick,
            digest: shock.digest(),
        });
        Ok(())
    }

    /// Queue one exit for the current tick. Free (no fee) inside the rollup,
    /// which is the point: a player can react to the shock in the same block it
    /// lands.
    pub fn submit_order(ctx: Context<SubmitOrder>, token: u8, bps: u16) -> Result<()> {
        let round = &mut ctx.accounts.round;
        require!(round.phase == PHASE_LIVE, ArenaError::NotLive);
        require!((token as usize) < TOKENS, ArenaError::BadToken);
        require!(bps > 0 && bps as u64 <= eng::BPS, ArenaError::BadBps);
        require!((round.queue_len as usize) < MAX_QUEUE, ArenaError::QueueFull);

        let seat = round
            .players
            .iter()
            .position(|p| p.key == ctx.accounts.player.key() && p.key != Pubkey::default())
            .ok_or(ArenaError::NotSeated)?;
        let slot = round.queue_len as usize;
        round.queue[slot] = QueuedOrder { player: seat as u8, token, bps };
        round.queue_len += 1;
        Ok(())
    }

    /// Advance the market by exactly one tick and fill every queued order.
    /// Permissionless, but a tick can never be skipped and never runs ahead of
    /// the rollup clock — one tick per slot, ~10 ms.
    pub fn advance_tick(ctx: Context<AdvanceTick>) -> Result<()> {
        let round = &mut ctx.accounts.round;
        require!(round.phase == PHASE_LIVE, ArenaError::NotLive);
        let clock = Clock::get()?;
        require!(clock.slot > round.last_slot, ArenaError::TickTooFast);
        round.last_slot = clock.slot;

        let shock = round.shock()?;
        let mut basket = round.basket();
        let tick = round.tick;
        eng::market_step(&mut basket, &shock, tick);

        let mut states = [eng::PlayerState::default(); MAX_PLAYERS];
        for i in 0..round.entrants as usize {
            states[i] = eng::PlayerState {
                position: round.players[i].position,
                remaining: round.players[i].remaining,
                realized_usd: round.players[i].realized,
            };
        }
        let mut fills = 0u8;
        for q in 0..round.queue_len as usize {
            let order = eng::Order {
                player: round.queue[q].player,
                token: round.queue[q].token,
                bps: round.queue[q].bps,
            };
            if let Some(fill) = eng::execute_order(&mut basket, &mut states[..round.entrants as usize], &order, tick) {
                emit!(FillEvent {
                    round: round.round_id,
                    tick,
                    seat: fill.player,
                    token: fill.token,
                    sold: fill.sold,
                    out_usd: fill.out_usd,
                });
                fills += 1;
            }
        }
        for i in 0..round.entrants as usize {
            round.players[i].remaining = states[i].remaining;
            round.players[i].realized = states[i].realized_usd;
        }
        round.write_basket(&basket);
        round.queue_len = 0;
        round.tick = tick + 1;
        if round.tick >= round.ttl {
            round.phase = PHASE_FINISHED;
            emit!(Finished { round: round.round_id, fills: fills as u32 });
        }
        Ok(())
    }

    /// Freeze the board: rank the seats and commit to a state root. Run inside
    /// the rollup; the root is what the base layer keeps.
    pub fn settle_round(ctx: Context<SettleRound>) -> Result<()> {
        let round = &mut ctx.accounts.round;
        require!(round.phase == PHASE_FINISHED, ArenaError::NotFinished);

        let mut states = [eng::PlayerState::default(); MAX_PLAYERS];
        let mut keys = [[0u8; 32]; MAX_PLAYERS];
        for i in 0..round.entrants as usize {
            states[i] = eng::PlayerState {
                position: round.players[i].position,
                remaining: round.players[i].remaining,
                realized_usd: round.players[i].realized,
            };
            keys[i] = round.players[i].key.to_bytes();
        }
        let ranks = eng::rank(&states[..round.entrants as usize], &keys);
        round.ranks = ranks;
        round.root = eng::state_root(
            round.round_id,
            &round.basket(),
            &round.shock()?,
            &states[..round.entrants as usize],
            round.ttl,
        );
        round.phase = PHASE_SETTLED;
        emit!(Settled {
            round: round.round_id,
            root: round.root,
            winner: round.players[ranks[0] as usize].key,
            winner_usd: round.players[ranks[0] as usize].realized,
        });
        Ok(())
    }

    /// Push the settled board to the base layer without releasing the account.
    pub fn commit_round(ctx: Context<CommitRound>) -> Result<()> {
        require!(ctx.accounts.round.phase >= PHASE_SETTLED, ArenaError::NotSettled);
        let ix = MagicIntentBundleBuilder::new(
            ctx.accounts.payer.to_account_info(),
            ctx.accounts.magic_context.to_account_info(),
            ctx.accounts.magic_program.to_account_info(),
        )
        .commit(&[ctx.accounts.round.to_account_info()])
        .build_and_invoke()?;
        let _ = ix;
        Ok(())
    }

    /// Commit and give the account back to the program so the pot can move.
    pub fn undelegate_round(ctx: Context<CommitRound>) -> Result<()> {
        require!(ctx.accounts.round.phase >= PHASE_SETTLED, ArenaError::NotSettled);
        MagicIntentBundleBuilder::new(
            ctx.accounts.payer.to_account_info(),
            ctx.accounts.magic_context.to_account_info(),
            ctx.accounts.magic_program.to_account_info(),
        )
        .commit_and_undelegate(&[ctx.accounts.round.to_account_info()])
        .build_and_invoke()?;
        Ok(())
    }

    /// Pay the pot on the base layer: 60 / 25 / 15 for the top three, winner
    /// takes all in a heads-up. Pass the winners in rank order.
    pub fn payout(ctx: Context<Payout>) -> Result<()> {
        let round = &mut ctx.accounts.round;
        require!(round.phase == PHASE_SETTLED, ArenaError::NotSettled);

        let split = eng::payout_split(round.entrants as usize);
        let pot = ctx.accounts.escrow.lamports();
        require!(pot > 0, ArenaError::EmptyPot);

        let mut paid = 0u64;
        let mut places = 0usize;
        for (place, share_bps) in split.iter().enumerate() {
            if *share_bps == 0 {
                break;
            }
            let acct = ctx
                .remaining_accounts
                .get(place)
                .ok_or(ArenaError::WinnerMissing)?;
            let seat = round.ranks[place] as usize;
            require_keys_eq!(acct.key(), round.players[seat].key, ArenaError::WinnerMismatch);
            let share = (pot as u128 * *share_bps as u128 / eng::BPS as u128) as u64;
            if share > 0 {
                **ctx.accounts.escrow.try_borrow_mut_lamports()? -= share;
                **acct.try_borrow_mut_lamports()? += share;
                paid += share;
            }
            places += 1;
        }
        // Dust and unclaimed places go to the authority, so the escrow closes.
        let rest = ctx.accounts.escrow.lamports();
        if rest > 0 {
            **ctx.accounts.escrow.try_borrow_mut_lamports()? -= rest;
            **ctx.accounts.payer.try_borrow_mut_lamports()? += rest;
        }
        round.phase = PHASE_PAID;
        emit!(Paid { round: round.round_id, pot, paid, places: places as u8, root: round.root });
        Ok(())
    }

    /// Test-only: inject randomness without an oracle so the whole round can be
    /// exercised locally. Compiled only with `--features test-inject`; the
    /// deployed build has no such instruction.
    #[cfg(feature = "test-inject")]
    pub fn dev_inject_shock(ctx: Context<CallbackShock>, randomness: [u8; 32]) -> Result<()> {
        let round = &mut ctx.accounts.round;
        require!(round.phase == PHASE_SEALED, ArenaError::NotSealed);
        let shock = eng::derive_shock(&randomness, round.round_id, round.entrants, round.ttl);
        round.randomness = randomness;
        round.shock_bytes = shock.to_bytes();
        round.tick = 0;
        round.last_slot = 0;
        round.phase = PHASE_LIVE;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PlayerSlot {
    pub key: Pubkey,
    pub stake: u64,
    pub position: [u64; TOKENS],
    pub remaining: [u64; TOKENS],
    pub realized: u64,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct QueuedOrder {
    pub player: u8,
    pub token: u8,
    pub bps: u16,
}

#[account]
pub struct Round {
    pub authority: Pubkey,
    pub round_id: u64,
    pub phase: u8,
    pub tick: u8,
    pub ttl: u8,
    pub entrants: u8,
    pub nonce: u8,
    pub last_slot: u64,
    pub pool_token: [u64; TOKENS],
    pub pool_quote: [u64; TOKENS],
    pub open_price: [u64; TOKENS],
    pub randomness: [u8; 32],
    pub shock_bytes: [u8; 32],
    pub root: [u8; 32],
    pub queue: [QueuedOrder; MAX_QUEUE],
    pub queue_len: u8,
    pub players: [PlayerSlot; MAX_PLAYERS],
    pub ranks: [u8; MAX_PLAYERS],
}

impl Round {
    pub const LEN: usize = 8 + 32 + 8 + 1 + 1 + 1 + 1 + 1 + 8 + 32 + 32 + 32 + 32 + 32 + 32
        + MAX_QUEUE * 4 + 1 + MAX_PLAYERS * 112 + MAX_PLAYERS;

    pub fn basket(&self) -> eng::Basket {
        let mut pools = [eng::Pool::default(); TOKENS];
        for i in 0..TOKENS {
            pools[i] = eng::Pool::new(self.pool_token[i], self.pool_quote[i]);
        }
        eng::Basket { pools, open_price: self.open_price }
    }

    pub fn write_basket(&mut self, b: &eng::Basket) {
        for i in 0..TOKENS {
            self.pool_token[i] = b.pools[i].token;
            self.pool_quote[i] = b.pools[i].quote;
        }
    }

    pub fn shock(&self) -> Result<eng::Shock> {
        let b = self.shock_bytes;
        let mut drift = [0i32; TOKENS];
        for i in 0..TOKENS {
            drift[i] = i32::from_le_bytes([b[3 + i * 4], b[4 + i * 4], b[5 + i * 4], b[6 + i * 4]]);
        }
        Ok(eng::Shock {
            drained_token: b[0],
            drain_bps: u16::from_le_bytes([b[1], b[2]]),
            drift_bps: drift,
            arm_tick: b[19],
            gate_tick: b[20],
        })
    }
}

#[derive(Accounts)]
#[instruction(round_id: u64)]
pub struct CreateRound<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(
        init,
        payer = authority,
        space = Round::LEN,
        seeds = [ROUND_SEED, round_id.to_le_bytes().as_ref()],
        bump
    )]
    pub round: Account<'info, Round>,
    #[account(
        init,
        payer = authority,
        space = 8,
        seeds = [ESCROW_SEED, round_id.to_le_bytes().as_ref()],
        bump
    )]
    pub escrow: Account<'info, Escrow>,
    pub system_program: Program<'info, System>,
}

/// Holds the pot. Zero-sized payload; lamports only.
#[account]
pub struct Escrow {}

#[derive(Accounts)]
pub struct JoinRound<'info> {
    #[account(mut)]
    pub player: Signer<'info>,
    #[account(mut, seeds = [ROUND_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub round: Account<'info, Round>,
    /// CHECK: program-owned pot account, lamports only
    #[account(mut, seeds = [ESCROW_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub escrow: AccountInfo<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct SealRound<'info> {
    pub authority: Signer<'info>,
    #[account(mut, seeds = [ROUND_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub round: Account<'info, Round>,
}

#[delegate]
#[derive(Accounts)]
#[instruction(round_id: u64)]
pub struct DelegateRound<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    /// CHECK: the round PDA, delegated by the `del` constraint
    #[account(mut, del, seeds = [ROUND_SEED, round_id.to_le_bytes().as_ref()], bump)]
    pub round: AccountInfo<'info>,
}

#[vrf]
#[derive(Accounts)]
pub struct RequestShock<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(mut, seeds = [ROUND_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub round: Account<'info, Round>,
    /// CHECK: the oracle queue, restricted to the two published queues
    #[account(
        mut,
        constraint = oracle_queue.key() == ephemeral_rollups_sdk::vrf::consts::DEFAULT_EPHEMERAL_QUEUE
            || oracle_queue.key() == ephemeral_rollups_sdk::vrf::consts::DEFAULT_QUEUE
    )]
    pub oracle_queue: UncheckedAccount<'info>,
}

#[vrf_callback]
#[derive(Accounts)]
pub struct CallbackShock<'info> {
    #[account(mut, seeds = [ROUND_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub round: Account<'info, Round>,
}

#[derive(Accounts)]
pub struct SubmitOrder<'info> {
    pub player: Signer<'info>,
    #[account(mut, seeds = [ROUND_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub round: Account<'info, Round>,
}

#[derive(Accounts)]
pub struct AdvanceTick<'info> {
    /// CHECK: any keeper may crank the clock
    pub crank: Signer<'info>,
    #[account(mut, seeds = [ROUND_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub round: Account<'info, Round>,
}

#[derive(Accounts)]
pub struct SettleRound<'info> {
    #[account(mut, seeds = [ROUND_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub round: Account<'info, Round>,
}

#[derive(Accounts)]
pub struct CommitRound<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(mut, seeds = [ROUND_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub round: Account<'info, Round>,
    /// CHECK: the rollup's magic context
    #[account(mut, address = MAGIC_CONTEXT_ID)]
    pub magic_context: AccountInfo<'info>,
    /// CHECK: the rollup's magic program
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: AccountInfo<'info>,
}

#[derive(Accounts)]
pub struct Payout<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(mut, seeds = [ROUND_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub round: Account<'info, Round>,
    /// CHECK: program-owned pot account, lamports only
    #[account(mut, seeds = [ESCROW_SEED, round.round_id.to_le_bytes().as_ref()], bump)]
    pub escrow: AccountInfo<'info>,
}

// ---------------------------------------------------------------------------
// Events and errors
// ---------------------------------------------------------------------------

#[event]
pub struct Joined {
    pub round: u64,
    pub player: Pubkey,
    pub seat: u8,
    pub stake: u64,
}

#[event]
pub struct ShockRequested {
    pub round: u64,
    pub nonce: u8,
}

#[event]
pub struct ShockDrawn {
    pub round: u64,
    pub drained_token: u8,
    pub drain_bps: u16,
    pub arm_tick: u8,
    pub gate_tick: u8,
    pub digest: [u8; 32],
}

#[event]
pub struct FillEvent {
    pub round: u64,
    pub tick: u8,
    pub seat: u8,
    pub token: u8,
    pub sold: u64,
    pub out_usd: u64,
}

#[event]
pub struct Finished {
    pub round: u64,
    pub fills: u32,
}

#[event]
pub struct Settled {
    pub round: u64,
    pub root: [u8; 32],
    pub winner: Pubkey,
    pub winner_usd: u64,
}

#[event]
pub struct Paid {
    pub round: u64,
    pub pot: u64,
    pub paid: u64,
    pub places: u8,
    pub root: [u8; 32],
}

#[error_code]
pub enum ArenaError {
    #[msg("round length must be between 8 and 120 ticks")]
    BadTtl,
    #[msg("every basket token needs a price and a two-sided pool")]
    BadBasket,
    #[msg("round is not open")]
    NotOpen,
    #[msg("round is full")]
    RoundFull,
    #[msg("round has no players")]
    NoPlayers,
    #[msg("only the round authority can do that")]
    NotAuthority,
    #[msg("round must be sealed first")]
    NotSealed,
    #[msg("round is not live")]
    NotLive,
    #[msg("market is not finished")]
    NotFinished,
    #[msg("round is not settled")]
    NotSettled,
    #[msg("that randomness belongs to an older request")]
    StaleRandomness,
    #[msg("token index out of range")]
    BadToken,
    #[msg("bps must be 1..=10000")]
    BadBps,
    #[msg("order queue for this tick is full")]
    QueueFull,
    #[msg("signer is not seated in this round")]
    NotSeated,
    #[msg("one tick per rollup slot")]
    TickTooFast,
    #[msg("winner account missing")]
    WinnerMissing,
    #[msg("winner account does not match the settled board")]
    WinnerMismatch,
    #[msg("escrow is empty")]
    EmptyPot,
    #[msg("no players to pay")]
    NoSeats,
    #[msg("stake must be greater than zero")]
    BadStake,
    #[msg("the round id does not match the account")]
    WrongRound,
}
