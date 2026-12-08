//! v22(d5d3ee7) fronting round 4 — A1-07 bound tests (findings-vs-v22.md §6; hunt-1206 R4W-03 =
//! R4O-18, R4I-F1/F2/F3: seniority inversion, ghost front after an empty reset, drain by
//! oscillation, cross-asset loop, absorb -> re-front cycles).
//!
//! Invariants pinned here:
//! (a) loser money repays F before any backing is booked (`fronting_seniority_second_loser_repays_first`);
//! (b) a Resolved market has F == 0 once the payout snapshot is captured, and every terminal state
//!     has F == 0, for random histories (`fronting_empty_asset_zeroes_front_fuzz`);
//! (c) over a zero-net-price sequence, I never drops below I_before - one cap and ends at I_before
//!     once every loser has paid (`fronting_zero_net_oscillation_bounded_by_cap`);
//! (d) fronting never moves value between assets' insurance (`fronting_no_cross_asset_loop`);
//! (e) over repeated front -> bankrupt -> absorb -> re-front cycles, insurance with fronting ends
//!     no lower than the same history at bps 0 minus one cap (`front_absorb_then_refront_is_bounded`,
//!     N = 16 cycles, one actor on both sides), and at every step `F·1e4 <= (I + F)·bps`.
//!
//! Every value move is a real engine mutator (deposit, matched trade, accrue, refresh, liquidation,
//! domain insurance deposit, resolve, resolved close). The only direct pokes are the oracle
//! `raw_oracle_target_price` (the wrapper's oracle write), as in every fronting test file.
//! Engine `_not_atomic` calls that may fail are run on a copy and committed only on Ok (the SVM
//! rolls a failed instruction back).
//!
//! Run: cargo test --release --features fork-facade --test v22_fronting_bounds
use percolator::{
    EngineAssetSlotV16Account, LiquidationRequestV16, Market, MarketGroupV16HeaderAccount,
    MarketGroupV16ViewMut, PortfolioAccountV16Account, PortfolioV16ViewMut, ProvenanceHeaderV16,
    ProvenanceHeaderV16Account, TradeRequestV16, V16Config, V16Error, V16PodU64,
};
use percolator::{BOUND_SCALE, POS_SCALE};
use proptest::prelude::*;

const PRICE: u64 = 1_000_000;
const DEP_RICH: u128 = 50_000_000;
const SIZE: i128 = (10 * POS_SCALE) as i128;
const STEP_BPS: u64 = 150;

fn market_id_bytes() -> [u8; 32] {
    [1; 32]
}

fn account_fixture(seed: u8) -> PortfolioAccountV16Account {
    let header = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
        market_id_bytes(),
        [seed; 32],
        [9u8; 32],
    ));
    let mut account = PortfolioAccountV16Account::default();
    account.init_empty_in_place(header).unwrap();
    account
}

fn cfg(slots: u64) -> V16Config {
    let mut cfg = V16Config::public_user_fund_with_market_slots(1, slots as _, 0, 6_480_000);
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 200;
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 500;
    cfg.max_accrual_dt_slots = 2;
    cfg.min_funding_lifetime_slots = 10_000_000;
    cfg
}

#[derive(Clone)]
struct World {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accts: Vec<PortfolioAccountV16Account>,
    price: u64,
    bps: u16,
}

impl World {
    fn m(&mut self) -> MarketGroupV16ViewMut<'_, u64> {
        MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets)
    }
    fn fronted(&mut self) -> u128 {
        self.m().market_fronted_insurance_total_atoms().unwrap()
    }
    fn ins(&self) -> u128 {
        self.header.insurance.get()
    }
    fn fresh_backing(&self) -> u128 {
        self.header.source_fresh_backing_total_num.get() / BOUND_SCALE
    }
    /// Runs `f` on a copy and commits only on Ok (SVM rollback of a failed instruction).
    fn try_op<R>(
        &mut self,
        f: impl FnOnce(
            &mut MarketGroupV16ViewMut<'_, u64>,
            &mut Vec<PortfolioAccountV16Account>,
        ) -> Result<R, V16Error>,
    ) -> Result<R, V16Error> {
        let mut header = self.header;
        let mut markets = self.markets.clone();
        let mut accts = self.accts.clone();
        let r = {
            let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
            f(&mut m, &mut accts)
        };
        if r.is_ok() {
            self.header = header;
            self.markets = markets;
            self.accts = accts;
        }
        r
    }
    fn refresh(&mut self, i: usize) -> Result<(), V16Error> {
        self.try_op(|m, a| {
            let mut budget = percolator::S10_MAX_MOVES_PER_INSTRUCTION;
            m.full_account_refresh_with_s10_budget_not_atomic(
                &mut PortfolioV16ViewMut::new(&mut a[i]),
                &mut budget,
            )
            .map(|_| ())
        })
    }
    fn liquidate(&mut self, i: usize) -> Result<(), V16Error> {
        self.try_op(|m, a| {
            m.liquidate_account_not_atomic(
                &mut PortfolioV16ViewMut::new(&mut a[i]),
                LiquidationRequestV16 { asset_index: 0 },
            )
            .map(|_| ())
        })
    }
    fn deposit(&mut self, i: usize, amount: u128) -> Result<(), V16Error> {
        self.try_op(|m, a| m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut a[i]), amount))
    }
    fn trade(&mut self, long: usize, short: usize, size: i128) -> Result<(), V16Error> {
        let price = self.price;
        self.try_op(|m, a| {
            let (lo, hi) = if long < short {
                (long, short)
            } else {
                (short, long)
            };
            let (x, y) = a.split_at_mut(hi);
            let (pl, ps) = if long < short {
                (&mut x[lo], &mut y[0])
            } else {
                (&mut y[0], &mut x[lo])
            };
            m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
                &mut PortfolioV16ViewMut::new(pl),
                &mut PortfolioV16ViewMut::new(ps),
                TradeRequestV16 {
                    asset_index: 0,
                    size_q: size,
                    exec_price: price,
                    fee_bps: 0,
                },
                true,
            )
            .map(|_| ())
        })
    }
    /// One accrual step of `bps` up (`up`) or down, oracle target moved with it.
    fn step(&mut self, up: bool, bps: u64) {
        let next = if up {
            self.price + self.price * bps / 10_000
        } else {
            self.price - self.price * bps / 10_000
        };
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        let slot = m.header.current_slot.get() + 2;
        m.accrue_asset_to_not_atomic(0, slot, next, 0, true)
            .expect("accrue");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(next);
        self.price = next;
    }
    /// Toly's cap invariant (`F·1e4 <= (I + F)·bps`, G = 0), with `I` the global insurance (>=
    /// the asset gross the engine caps against, so this is implied by the engine's own cap).
    fn assert_cap(&mut self, tag: &str) {
        let f = self.fronted();
        let i = self.ins();
        assert!(
            f * 10_000 <= (i + f) * u128::from(self.bps),
            "{tag}: cap broken: F={f} I={i} bps={}",
            self.bps
        );
    }
    fn assert_conserved(&mut self, tag: &str) {
        let m = self.m();
        let senior = m.header.c_tot.get()
            + m.header.insurance.get()
            + m.header.backing_provider_earnings_total.get();
        let fresh = m.header.source_fresh_backing_total_num.get() / BOUND_SCALE;
        assert!(
            senior + fresh <= m.header.vault.get(),
            "{tag}: senior+backing > vault"
        );
        m.validate_shape()
            .unwrap_or_else(|e| panic!("{tag}: shape {e:?}"));
    }
}

/// One asset (or `slots` assets, only asset 0 traded), `bps`, insurance `ins_each` in each of
/// asset 0's two domains, accounts with the given deposits.
fn world(bps: u16, ins_each: u128, deposits: &[u128], slots: u64) -> World {
    let mut header =
        MarketGroupV16HeaderAccount::new_dynamic(market_id_bytes(), cfg(slots), slots as _, 0)
            .unwrap();
    let mut markets: Vec<Market<u64>> = (0..slots)
        .map(|_| Market::new(0u64, EngineAssetSlotV16Account::default()))
        .collect();
    for (k, mk) in markets.iter_mut().enumerate() {
        header
            .activate_empty_asset_slot_not_atomic(k as u32, &mut mk.engine, PRICE, 1 + 2 * k as u64)
            .unwrap();
    }
    let mut accts: Vec<PortfolioAccountV16Account> = (0..deposits.len())
        .map(|i| account_fixture(i as u8 + 1))
        .collect();
    {
        let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        if bps != 0 {
            m.set_front_max_bps_not_atomic(bps).expect("InitMarket bps");
        }
        for (a, d) in accts.iter_mut().zip(deposits) {
            m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(a), *d)
                .unwrap();
        }
        if ins_each > 0 {
            m.deposit_domain_insurance_not_atomic(0, ins_each).unwrap();
            m.deposit_domain_insurance_not_atomic(1, ins_each).unwrap();
        }
    }
    World {
        header,
        markets,
        accts,
        price: PRICE,
        bps,
    }
}

// ---------------------------------------------------------------------------------------------
// (a) Seniority: loser money repays F before ANY backing is booked, loser after loser.
// ---------------------------------------------------------------------------------------------

/// A long 10 against two shorts B, C (5 each). +1.5%: A wins 150_000, fronted in full (no loser
/// has paid). B pays 75_000: all of it repays F, no backing. C pays 75_000: same; F == 0 and
/// insurance is back to I0. A second move then makes B and C pay MORE than the (zero) front:
/// only then does backing appear.
#[test]
fn fronting_seniority_second_loser_repays_first() {
    let mut w = world(10_000, 2_500_000, &[DEP_RICH, DEP_RICH, DEP_RICH], 1);
    w.trade(0, 1, SIZE / 2).expect("A long 5 / B short 5");
    w.trade(0, 2, SIZE / 2).expect("A long 5 / C short 5");
    let i0 = w.ins();
    w.step(true, STEP_BPS);
    w.refresh(0).expect("refresh A");
    let f1 = w.fronted();
    assert_eq!(f1, 150_000, "A's whole gain fronted (no loser paid yet)");
    assert_eq!(w.ins(), i0 - f1);
    let backing0 = w.fresh_backing();
    for (k, who) in [(1usize, 1usize), (2, 2)] {
        let (f_before, i_before, b_before) = (w.fronted(), w.ins(), w.fresh_backing());
        w.refresh(who).expect("loser pays");
        let repaid = f_before - w.fronted();
        assert_eq!(
            w.ins(),
            i_before + repaid,
            "loser {k}: repay goes to insurance"
        );
        assert_eq!(
            repaid, 75_000,
            "loser {k}: its whole payment repaid the front"
        );
        assert_eq!(
            w.fresh_backing(),
            b_before,
            "loser {k}: no backing booked while F > 0"
        );
        w.assert_conserved("seniority");
    }
    assert_eq!(w.fronted(), 0);
    assert_eq!(w.ins(), i0, "insurance whole");
    assert_eq!(w.fresh_backing(), backing0);
    // Second move: the losers' next payments exceed F (= 0): backing only from here.
    w.step(true, STEP_BPS);
    w.refresh(1).expect("B pays again");
    assert_eq!(w.ins(), i0, "nothing to repay: insurance untouched");
    w.assert_conserved("seniority-2");
}

// ---------------------------------------------------------------------------------------------
// (c) Zero-net oscillation: never below I0 - cap, and I0 again once every loser has paid.
// ---------------------------------------------------------------------------------------------

#[test]
fn fronting_zero_net_oscillation_bounded_by_cap() {
    for bps in [2_500u16, 5_000, 10_000] {
        for winner_only in [true, false] {
            let mut w = world(bps, 2_500_000, &[DEP_RICH, DEP_RICH], 1);
            w.trade(0, 1, SIZE).expect("A long / B short");
            let i0 = w.ins();
            let cap = i0 * u128::from(bps) / 10_000;
            let start_price = w.price;
            for cycle in 0..16 {
                // Up: A wins. Refresh A at the top (the fronting side), B only if !winner_only.
                w.step(true, STEP_BPS);
                w.refresh(0).expect("refresh A at the top");
                if !winner_only {
                    w.refresh(1).expect("refresh B at the top");
                }
                assert!(
                    w.ins() + cap >= i0,
                    "bps {bps} cycle {cycle} top: I {} < I0 {i0} - cap {cap}",
                    w.ins()
                );
                w.assert_cap("osc-top");
                // Back down exactly to the start price (integer steps: undo the up move).
                let mut m = w.m();
                let slot = m.header.current_slot.get() + 2;
                m.accrue_asset_to_not_atomic(0, slot, start_price, 0, true)
                    .expect("accrue back");
                m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(start_price);
                w.price = start_price;
                w.refresh(1).expect("refresh B at the bottom");
                if !winner_only {
                    w.refresh(0).expect("refresh A at the bottom");
                }
                assert!(
                    w.ins() + cap >= i0,
                    "bps {bps} cycle {cycle} bottom: I {} < I0 {i0} - cap {cap}",
                    w.ins()
                );
                w.assert_cap("osc-bottom");
                w.assert_conserved("osc");
            }
            w.refresh(0).expect("final A");
            w.refresh(1).expect("final B");
            w.refresh(0).expect("final A again");
            assert_eq!(
                w.fronted(),
                0,
                "bps {bps} winner_only {winner_only}: zero net => no front left"
            );
            assert_eq!(
                w.ins(),
                i0,
                "bps {bps} winner_only {winner_only}: zero net => insurance whole"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// (d) No cross-asset loop: fronting on asset 0 never touches asset 1's insurance domains.
// ---------------------------------------------------------------------------------------------

#[test]
fn fronting_no_cross_asset_loop() {
    let mut w = world(10_000, 2_500_000, &[DEP_RICH, DEP_RICH], 2);
    w.m()
        .deposit_domain_insurance_not_atomic(2, 3_000_000)
        .unwrap();
    w.m()
        .deposit_domain_insurance_not_atomic(3, 1_000_000)
        .unwrap();
    let a1 = |w: &World| {
        let e = &w.markets[1].engine;
        (
            e.insurance_domain_budget_long.get(),
            e.insurance_domain_spent_long.get(),
            e.insurance_domain_budget_short.get(),
            e.insurance_domain_spent_short.get(),
            e.insurance_reservation_long.consumed_insurance_num.get(),
            e.insurance_reservation_short.consumed_insurance_num.get(),
        )
    };
    let before = a1(&w);
    w.trade(0, 1, SIZE).expect("asset 0: A long / B short");
    for cycle in 0..8 {
        w.step(cycle % 2 == 0, STEP_BPS);
        w.refresh(0).expect("A");
        assert_eq!(
            a1(&w),
            before,
            "cycle {cycle}: asset 1's insurance moved after A's settle"
        );
        w.refresh(1).expect("B");
        assert_eq!(
            a1(&w),
            before,
            "cycle {cycle}: asset 1's insurance moved after B's settle"
        );
        w.assert_conserved("xasset");
    }
    assert!(
        w.markets[0].engine.insurance_domain_spent_long.get()
            + w.markets[0].engine.insurance_domain_spent_short.get()
            > 0
            || w.fronted() == 0,
        "sanity"
    );
}

// ---------------------------------------------------------------------------------------------
// (e) Absorb -> re-front cycles: one actor controls both sides. Each cycle it opens a thin short
// against its own rich long, runs the price up until the short is bankrupt, lets the long be
// fronted, liquidates the short (bad debt absorbed into the front), closes the long and starts
// again. Insurance with fronting must end no lower than the SAME history at bps 0 minus one cap.
// ---------------------------------------------------------------------------------------------

/// Plays the cycles on `w`; returns (cycles that fronted, cycles completed).
fn absorb_cycles(w: &mut World, n: usize) -> (usize, usize) {
    let (mut fronted_cycles, mut done) = (0usize, 0usize);
    for cycle in 0..n {
        // Fresh thin short each cycle (account 2 + cycle) with ~12% margin at today's price.
        let thin = 2 + cycle;
        let notional = (w.price as u128) * 10;
        w.deposit(thin, notional * 12 / 100).expect("thin deposit");
        if w.trade(0, thin, SIZE).is_err() {
            // An earlier cycle's ADL may still hold opens: settle everyone and retry once.
            for i in 0..w.accts.len() {
                let _ = w.refresh(i);
            }
            if let Err(e) = w.trade(0, thin, SIZE) {
                let x = &w.markets[0].engine.asset;
                eprintln!(
                    "cycle {cycle}: open refused {e:?}; a_long={} a_short={} mode_l={} mode_s={} oi_l={} oi_s={} A_leg_active={}",
                    x.a_long.get(), x.a_short.get(), x.mode_long, x.mode_short, x.oi_eff_long_q.get(), x.oi_eff_short_q.get(),
                    w.accts[0].active_bitmap.iter().any(|b| b.get() != 0)
                );
                break;
            }
        }
        let i_before = w.ins();
        let f_before = w.fronted();
        for _ in 0..8 {
            w.step(true, STEP_BPS);
        }
        let _ = w.refresh(0);
        if w.fronted() > f_before || w.ins() < i_before {
            fronted_cycles += 1;
        }
        w.assert_cap("absorb-fronted");
        // The thin short is bankrupt: liquidate it (bad debt is absorbed into the front first).
        for _ in 0..4 {
            if w.liquidate(thin).is_err() {
                break;
            }
        }
        let _ = w.refresh(thin);
        w.assert_cap("absorb-liquidated");
        // The long exits unilaterally (a reduce is allowed under ADL reduce-only).
        let _ = w.refresh(0);
        let _ = w.try_op(|m, a| {
            m.rebalance_reduce_position_not_atomic(
                &mut PortfolioV16ViewMut::new(&mut a[0]),
                percolator::RebalanceRequestV16 {
                    asset_index: 0,
                    reduce_q: SIZE as u128,
                },
            )
            .map(|_| ())
        });
        for i in 0..w.accts.len() {
            let _ = w.refresh(i);
        }
        // The crank's side-reset finalisation (a flat side leaves ResetPending, opens reopen).
        for side in [percolator::SideV16::Long, percolator::SideV16::Short] {
            let _ = w.try_op(|m, _| m.finalize_side_reset_not_atomic(0, side));
        }
        w.assert_cap("absorb-closed");
        w.assert_conserved("absorb");
        done += 1;
    }
    (fronted_cycles, done)
}

#[test]
fn front_absorb_then_refront_is_bounded() {
    const N: usize = 16;
    let mut deposits = vec![DEP_RICH * 4, DEP_RICH * 4];
    deposits.extend(std::iter::repeat(1u128).take(N));
    let mut on = world(10_000, 10_000_000, &deposits, 1);
    let mut off = world(0, 10_000_000, &deposits, 1);
    let i_start = on.ins();
    let cap = i_start; // bps 10_000: one cap = the whole episode-start insurance
    let (fronted_on, done_on) = absorb_cycles(&mut on, N);
    let (_, done_off) = absorb_cycles(&mut off, N);
    eprintln!(
        "absorb cycles: on fronted={fronted_on} done={done_on} I={} F={} | off done={done_off} I={}",
        on.ins(),
        on.fronted(),
        off.ins()
    );
    assert!(
        done_on >= 2 && fronted_on >= 2,
        "VACUOUS: fewer than 2 front -> absorb cycles ran ({fronted_on}/{done_on})"
    );
    assert_eq!(done_on, done_off, "both histories ran the same cycles");
    // (e) Net insurance loss with fronting <= loss at bps 0 (the D8 bad-debt draws) + one cap.
    let loss_on = i_start.saturating_sub(on.ins() + on.fronted());
    let loss_off = i_start.saturating_sub(off.ins());
    assert!(
        loss_on <= loss_off + cap,
        "fronting amplified insurance loss: on {loss_on} > off {loss_off} + cap {cap}"
    );
    // Stronger, the property the attacker seat reported (att2-att4): cash insurance with fronting,
    // net of the receivable still outstanding, is no worse than without.
    assert!(
        on.ins() + on.fronted() + 1 >= off.ins(),
        "fronting left insurance NAV {} below the bps-0 history {}",
        on.ins() + on.fronted(),
        off.ins()
    );
}

// ---------------------------------------------------------------------------------------------
// (b) Random histories: the cap holds at every step; resolve keeps F; the payout snapshot and
// every terminal state carry F == 0; conservation throughout.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Op {
    Up,
    Down,
    Refresh(u8),
    Liquidate(u8),
    Deposit(u8),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => Just(Op::Up),
        3 => Just(Op::Down),
        4 => (0u8..4).prop_map(Op::Refresh),
        1 => (0u8..4).prop_map(Op::Liquidate),
        1 => (0u8..4).prop_map(Op::Deposit),
    ]
}

fn close_resolved_until_done(w: &mut World, i: usize) {
    for _ in 0..40 {
        let r = w.try_op(|m, a| {
            m.close_resolved_account_not_atomic(&mut PortfolioV16ViewMut::new(&mut a[i]), 0)
        });
        match r {
            Ok(percolator::ResolvedCloseOutcomeV16::Closed { .. }) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, .. ProptestConfig::default() })]
    #[test]
    fn fronting_empty_asset_zeroes_front_fuzz(
        bps in prop_oneof![Just(1u16), Just(2_500u16), Just(5_000u16), Just(10_000u16)],
        ops in proptest::collection::vec(op_strategy(), 1..32),
        order in Just([0usize, 1, 2, 3]).prop_shuffle(),
    ) {
        // A long rich / B short thin; C long thin / D short rich.
        let mut w = world(bps, 2_500_000, &[DEP_RICH, 1_500_000, 1_500_000, DEP_RICH], 1);
        w.trade(0, 1, SIZE).expect("A/B");
        w.trade(2, 3, SIZE).expect("C/D");
        let mut moves: i32 = 0;
        for op in &ops {
            match *op {
                Op::Up if moves < 6 => { w.step(true, STEP_BPS); moves += 1; }
                Op::Down if moves > -6 => { w.step(false, STEP_BPS); moves -= 1; }
                Op::Up | Op::Down => {}
                Op::Refresh(i) => { let _ = w.refresh(i as usize); }
                Op::Liquidate(i) => { let _ = w.liquidate(i as usize); }
                Op::Deposit(i) => { let _ = w.deposit(i as usize, 2_000_000); }
            }
            w.assert_cap("fuzz-step");
            w.assert_conserved("fuzz-step");
        }
        let f_live = w.fronted();
        {
            let mut m = w.m();
            let slot = m.header.current_slot.get() + 1;
            m.resolve_market_not_atomic(slot).expect("resolve");
        }
        prop_assert_eq!(w.fronted(), f_live, "resolve keeps the front (A1-06)");
        for _ in 0..4 {
            for &i in order.iter() {
                close_resolved_until_done(&mut w, i);
                if w.header.payout_snapshot_captured != 0 {
                    prop_assert_eq!(w.fronted(), 0, "payout snapshot => F == 0");
                }
                w.assert_conserved("fuzz-close");
            }
        }
        if w.header.c_tot.get() == 0 && w.header.materialized_portfolio_count.get() == 0 {
            prop_assert_eq!(w.fronted(), 0, "terminal => F == 0");
        }
    }
}
