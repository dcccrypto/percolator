//! A1-04 (findings-vs-v22 §3, percolator-lean issue #19): port of percolator-lean 74d0e1b
//! "v2: S1(a) bankruptcy-only ADL".
//!
//! Upstream Lean `handleLiquidate` (74d0e1b, still at 08abab6 :1737) adds
//! `require (mode == 1 || shortfall > 0)`: the proportional OI cut that derives `adl < ADL_ONE`
//! (mode 0) runs only on a bankruptcy; a solvent liquidation must be the mode-1 takeover, which
//! leaves `oi`, raw basis and `adl` bit-for-bit unchanged. Lean has no unilateral solvent close
//! at all (owner closes are bilateral trades). `Promises.adl_only_on_own_market_bankruptcy_and_
//! value_bounded` proves `adlTriggered -> shortfall > 0` on every step.
//!
//! The bug here: our engine closes the owner's tag-44 RebalanceReduce, and a liquidation the
//! counterparty cannot take, UNILATERALLY (`reduce_position`), which lowers the opposite side's
//! `A`. `require_asset_risk_change_allowed` then refuses every open on the asset until a side is
//! flat. One unit of tag 44 is enough.
//!
//! The port: a solvent unilateral close may not take an asset out of unit `A`
//! (`kernel_s1a_unilateral_close_admitted`). It is refused (`NonProgress`) and must be matched
//! instead (the bilateral trade / the bound counterparty, Lean mode 1). A bankruptcy close still
//! socialises through `A` (Lean mode 0). Inside an episode a bankruptcy started, and for a close
//! that drains the opposite side, the unilateral close still runs (spec.md §11.2 S1a-2, S1a-3).
//!
//! Every `RED on fe3927ec` test fails on the sync base and passes with the port. The RED log is
//! `v22launch-1208/devnet/out/port74d-logs/red-base.log`.

use percolator::{
    v16_domain_count_for_market_slots, EngineAssetSlotV16Account, LiquidationOutcomeV16,
    LiquidationRequestV16, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    PermissionlessCrankActionV16, PermissionlessCrankRequestV16, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account, RebalanceRequestV16,
    TradeRequestV16, V16Config, V16Error, V16PodU64, ADL_ONE, POS_SCALE,
};
use proptest::prelude::*;

/// The whole engine state as bytes (group header, market, every account): RC1 compares a refused
/// call's post-state with the state captured BEFORE the call, with no restore in between.
fn world_bytes(h: &Header, m: &Markets, accts: &[Acct]) -> Vec<u8> {
    let mut out = bytemuck::bytes_of(h).to_vec();
    for mk in m {
        out.extend_from_slice(bytemuck::bytes_of(&mk.engine));
        out.extend_from_slice(&mk.wrapper.to_le_bytes());
    }
    for a in accts {
        out.extend_from_slice(bytemuck::bytes_of(a));
    }
    out
}

const PRICE: u64 = 1_000_000;
const LOT: u128 = 3 * POS_SCALE;
const BOUND_SCALE: u128 = 1_000_000_000_000;

type Header = MarketGroupV16HeaderAccount;
type Markets = Vec<Market<u64>>;
type Acct = PortfolioAccountV16Account;

/// The bigtest finding-2 fixture (`tests/bigtest_f2_liquidation_adl_latch.rs`): IMR 10% / MMR 5%,
/// a 2% per-slot move cap under a 2-slot accrual window, no trading fee. RC1 (council port74d r1
/// MED 5): a NONZERO liquidation fee (50 bps, no floor), so a refusal that charged the fee before
/// refusing would show in every check below.
fn market_fixture(init_price: u64) -> (Header, Markets) {
    let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 100_000);
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 200;
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 500;
    cfg.max_accrual_dt_slots = 2;
    cfg.min_funding_lifetime_slots = 2;
    cfg.liquidation_fee_bps = 50;
    // The solvency envelope check bounds the fee tail by the MM floor (as in the RC1 fixture).
    cfg.min_nonzero_mm_req = 10_000;
    cfg.min_nonzero_im_req = 20_000;
    cfg.liquidation_fee_cap = 1_000_000_000;
    cfg.min_liquidation_abs = 0;
    let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0).unwrap();
    let mut markets = vec![Market::new(0, EngineAssetSlotV16Account::default())];
    header
        .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, init_price, 1)
        .unwrap();
    {
        let view = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        view.validate_shape().unwrap();
    }
    (header, markets)
}

fn account(seed: u8) -> Acct {
    let header = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
        [1; 32], [seed; 32], [3; 32],
    ));
    let _ = v16_domain_count_for_market_slots(1).unwrap();
    let mut a = PortfolioAccountV16Account::default();
    a.init_empty_in_place(header).unwrap();
    a
}

fn sq(q: u128) -> i128 {
    i128::try_from(q).unwrap()
}

fn deposit(h: &mut Header, m: &mut Markets, a: &mut Acct, amt: u128) {
    let mut market = MarketGroupV16ViewMut::new(h, m);
    let mut v = PortfolioV16ViewMut::new(a);
    market.deposit_not_atomic(&mut v, amt).unwrap();
}

fn withdraw(h: &mut Header, m: &mut Markets, a: &mut Acct, amt: u128) -> Result<(), V16Error> {
    let mut market = MarketGroupV16ViewMut::new(h, m);
    let mut v = PortfolioV16ViewMut::new(a);
    market.withdraw_not_atomic(&mut v, amt)
}

/// `long` buys `size_q` from `short` (a bilateral trade: both legs move, no `A` moves).
fn trade(
    h: &mut Header,
    m: &mut Markets,
    long: &mut Acct,
    short: &mut Acct,
    size_q: i128,
) -> Result<(), V16Error> {
    let price = m[0].engine.asset.try_to_runtime().unwrap().effective_price;
    let mut market = MarketGroupV16ViewMut::new(h, m);
    let mut lv = PortfolioV16ViewMut::new(long);
    let mut sv = PortfolioV16ViewMut::new(short);
    market
        .execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut lv,
            &mut sv,
            TradeRequestV16 {
                asset_index: 0,
                size_q,
                exec_price: price,
                fee_bps: 0,
            },
            true,
        )
        .map(|_| ())
}

/// Engine entry of wrapper tag 44 (RebalanceReduce).
fn tag44(h: &mut Header, m: &mut Markets, a: &mut Acct, reduce_q: u128) -> Result<u128, V16Error> {
    let mut market = MarketGroupV16ViewMut::new(h, m);
    let mut v = PortfolioV16ViewMut::new(a);
    market
        .rebalance_reduce_position_not_atomic(
            &mut v,
            RebalanceRequestV16 {
                asset_index: 0,
                reduce_q,
            },
        )
        .map(|o| o.reduced_q)
}

fn liquidate(
    h: &mut Header,
    m: &mut Markets,
    a: &mut Acct,
    cp: Option<&mut Acct>,
) -> Result<LiquidationOutcomeV16, V16Error> {
    let mut market = MarketGroupV16ViewMut::new(h, m);
    let mut v = PortfolioV16ViewMut::new(a);
    let req = LiquidationRequestV16 { asset_index: 0 };
    match cp {
        Some(c) => {
            let mut cv = PortfolioV16ViewMut::new(c);
            market.liquidate_account_against_counterparty_not_atomic(&mut v, &mut cv, req)
        }
        None => market.liquidate_account_not_atomic(&mut v, req),
    }
}

fn accrue(h: &mut Header, m: &mut Markets, slot: u64, price: u64) {
    let mut market = MarketGroupV16ViewMut::new(h, m);
    market
        .accrue_asset_to_not_atomic(0, slot, price, 0, true)
        .unwrap();
    market.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(price);
}

/// The keeper's Refresh crank, repeated until the account is no longer (b-)stale.
fn refresh(h: &mut Header, m: &mut Markets, a: &mut Acct) -> Result<(), V16Error> {
    let now_slot = h.current_slot.get();
    let price = m[0].engine.asset.try_to_runtime().unwrap().effective_price;
    for _ in 0..64 {
        let mut market = MarketGroupV16ViewMut::new(h, m);
        let mut v = PortfolioV16ViewMut::new(a);
        market.permissionless_crank_not_atomic(
            &mut v,
            PermissionlessCrankRequestV16 {
                now_slot,
                asset_index: 0,
                effective_price: price,
                funding_rate_e9: 0,
                action: PermissionlessCrankActionV16::Refresh,
            },
        )?;
        if a.b_stale_state == 0 && a.stale_state == 0 {
            break;
        }
    }
    Ok(())
}

fn a_sides(m: &Markets) -> (u128, u128) {
    let a = m[0].engine.asset.try_to_runtime().unwrap();
    (a.a_long, a.a_short)
}

fn unit_a(m: &Markets) -> bool {
    a_sides(m) == (ADL_ONE, ADL_ONE)
}

fn eff_q(m: &Markets, a: &Acct) -> u128 {
    let asset = m[0].engine.asset.try_to_runtime().unwrap();
    let leg = a.legs[0].try_to_runtime().unwrap();
    if !leg.active {
        return 0;
    }
    let a_now = match leg.side {
        percolator::SideV16::Long => asset.a_long,
        percolator::SideV16::Short => asset.a_short,
    };
    (leg.basis_pos_q.unsigned_abs() * a_now).div_ceil(leg.a_basis)
}

/// The ledger identity of `out/dev-prog-conservation-identity.md` (I-LED / I-SEN):
/// `V == C + I + E + floor(Fnum / 1e12) + R`, `R >= 0`. Returns `(V, C, I, E, Fa, R)`.
fn ledger(h: &Header) -> (u128, u128, u128, u128, u128, u128) {
    let v = h.vault.get();
    let c = h.c_tot.get();
    let i = h.insurance.get();
    let e = h.backing_provider_earnings_total.get();
    let fa = h.source_fresh_backing_total_num.get() / BOUND_SCALE;
    let senior = c + i + e + fa;
    assert!(senior <= v, "I-SEN: C+I+E+Fa = {senior} > V = {v}");
    (v, c, i, e, fa, v - senior)
}

/// Per-account equity as the engine books it (capital + pnl).
fn equity(a: &Acct) -> i128 {
    a.capital.get() as i128 + a.pnl.get()
}

/// A fresh pair opens one unit at the current mark. `Err(AdlReduceOnly)` is the A1-04 freeze.
fn open_probe(h: &mut Header, m: &mut Markets, seed: u8) -> Result<(), V16Error> {
    let mut l = account(seed);
    let mut s = account(seed + 1);
    deposit(h, m, &mut l, 100_000_000);
    deposit(h, m, &mut s, 100_000_000);
    trade(h, m, &mut l, &mut s, sq(POS_SCALE))
}

#[derive(Clone)]
struct World {
    h: Header,
    m: Markets,
    /// the ~2.5x long (liquidated / tag-44 reducer)
    trader: Acct,
    /// the standing counterparty (the vault LP's role), short against `trader`
    lp: Acct,
    /// an unrelated pair, so each side has a second holder
    l2: Acct,
    s2: Acct,
}

impl World {
    fn new() -> Self {
        let (mut h, mut m) = market_fixture(PRICE);
        let mut trader = account(10);
        let mut lp = account(11);
        let mut l2 = account(12);
        let mut s2 = account(13);
        deposit(&mut h, &mut m, &mut trader, 1_200_000);
        for a in [&mut lp, &mut l2, &mut s2] {
            deposit(&mut h, &mut m, a, 400_000_000);
        }
        trade(&mut h, &mut m, &mut trader, &mut lp, sq(LOT)).unwrap();
        trade(&mut h, &mut m, &mut l2, &mut s2, sq(LOT)).unwrap();
        World {
            h,
            m,
            trader,
            lp,
            l2,
            s2,
        }
    }

    fn equities(&self) -> [i128; 4] {
        [
            equity(&self.trader),
            equity(&self.lp),
            equity(&self.l2),
            equity(&self.s2),
        ]
    }

    fn refresh_others(&mut self) {
        refresh(&mut self.h, &mut self.m, &mut self.lp).unwrap();
        refresh(&mut self.h, &mut self.m, &mut self.l2).unwrap();
        refresh(&mut self.h, &mut self.m, &mut self.s2).unwrap();
    }

    /// Walk the mark down 1% per slot until `stop` says so on a probe copy of the world.
    /// Returns the world positioned at that price (the probe's own call is not applied).
    fn walk_until(mut self, stop: impl Fn(&mut World) -> bool) -> World {
        for step in 1..95u64 {
            let p = PRICE * (100 - step) / 100;
            accrue(&mut self.h, &mut self.m, step + 1, p);
            self.refresh_others();
            let mut probe = self.clone();
            if stop(&mut probe) {
                return self;
            }
        }
        panic!("walk ended without reaching the target state");
    }
}

/// Is the trader liquidatable but solvent (a clean partial close the bound LP can take)?
fn solvent_liquidatable(w: &mut World) -> bool {
    match liquidate(&mut w.h, &mut w.m, &mut w.trader, Some(&mut w.lp)) {
        Err(V16Error::NonProgress) => false,
        Ok(o) => {
            assert_eq!(
                (o.insurance_used, o.residual_booked, o.explicit_loss),
                (0, 0, 0)
            );
            assert!(
                o.closed_q > 0 && o.closed_q < LOT,
                "a partial clean close: {o:?}"
            );
            true
        }
        Err(e) => panic!("unexpected liquidation result: {e:?}"),
    }
}

/// Is the trader bankrupt (a liquidation that books a residual / uses insurance)?
fn bankrupt_liquidatable(w: &mut World) -> bool {
    match liquidate(&mut w.h, &mut w.m, &mut w.trader, None) {
        Ok(o) => o.insurance_used + o.residual_booked + o.explicit_loss > 0,
        Err(V16Error::NonProgress) => false,
        Err(e) => panic!("unexpected liquidation result: {e:?}"),
    }
}

// ---------------------------------------------------------------------------------------------
// 1. tag 44, the one-unit reduce (the A1-04 reproducer)
// ---------------------------------------------------------------------------------------------

/// RED on fe3927ec: a 1-unit tag-44 reduce at unit `A` haircuts the shorts and every open on the
/// asset is then refused (`AdlReduceOnly`). With the port the unilateral reduce is refused, no
/// `A`, OI, balance or ledger term moves, and opens stay open.
#[test]
fn a104_one_unit_tag44_reduce_at_unit_a_does_not_freeze_opens() {
    let mut w = World::new();
    assert!(unit_a(&w.m));
    let ledger0 = ledger(&w.h);
    let eq0 = w.equities();
    let asset0 = w.m[0].engine.asset.try_to_runtime().unwrap();

    // one position unit (POS_SCALE), the findings-vs-v22 §3 shape
    let r = tag44(&mut w.h, &mut w.m, &mut w.trader, POS_SCALE);
    let (a_long, a_short) = a_sides(&w.m);
    println!("tag44(1 unit) -> {r:?}; A long {a_long} short {a_short}");
    assert!(
        unit_a(&w.m),
        "S1(a): a solvent reduce must not move A (A short {a_short})"
    );
    assert_eq!(
        r,
        Err(V16Error::NonProgress),
        "the unilateral solvent reduce is refused"
    );
    let asset1 = w.m[0].engine.asset.try_to_runtime().unwrap();
    assert_eq!(
        (
            asset1.oi_eff_long_q,
            asset1.oi_eff_short_q,
            asset1.raw_basis_sum_long_q,
            asset1.raw_basis_sum_short_q
        ),
        (
            asset0.oi_eff_long_q,
            asset0.oi_eff_short_q,
            asset0.raw_basis_sum_long_q,
            asset0.raw_basis_sum_short_q
        )
    );
    assert_eq!(
        ledger(&w.h),
        ledger0,
        "V == C+I+E+Fa+R unchanged, term by term"
    );
    assert_eq!(w.equities(), eq0, "no account's equity moved");
    open_probe(&mut w.h, &mut w.m, 40).expect("opens are not frozen");
}

/// RED on fe3927ec. The same one-unit exit through the bilateral path (the matcher's trade; Lean
/// has only this one) works, then the full exit and the withdrawal work, `A` never moves, opens
/// stay open throughout, and the ledger identity holds with every term unchanged except the
/// withdrawn capital leaving V and C together.
#[test]
fn a104_exits_still_work_through_the_bilateral_path_and_opens_stay_open() {
    let mut w = World::new();
    let ledger0 = ledger(&w.h);
    let eq0 = w.equities();
    // the tag-44 attempt first (refused), so the exit below runs from the state the user is in
    let _ = tag44(&mut w.h, &mut w.m, &mut w.trader, POS_SCALE);
    // one unit out, bilaterally: the LP buys back one unit of its short from the trader
    trade(&mut w.h, &mut w.m, &mut w.lp, &mut w.trader, sq(POS_SCALE))
        .expect("1-unit bilateral exit");
    assert!(unit_a(&w.m));
    assert_eq!(eff_q(&w.m, &w.trader), LOT - POS_SCALE);
    open_probe(&mut w.h, &mut w.m, 50).expect("opens not frozen after the 1-unit exit");
    // the rest of the leg
    trade(
        &mut w.h,
        &mut w.m,
        &mut w.lp,
        &mut w.trader,
        sq(LOT - POS_SCALE),
    )
    .expect("full exit");
    assert_eq!(eff_q(&w.m, &w.trader), 0);
    assert!(unit_a(&w.m));
    assert_eq!(
        w.equities(),
        eq0,
        "closing at the mark with no fee moves no equity"
    );
    let (v, c, i, e, fa, r) = ledger(&w.h);
    let cap = w.trader.capital.get();
    withdraw(&mut w.h, &mut w.m, &mut w.trader, cap).expect("withdraw all capital");
    assert_eq!(w.trader.capital.get(), 0);
    let l1 = ledger(&w.h);
    assert_eq!(
        l1,
        (v - cap, c - cap, i, e, fa, r),
        "only V and C move, by the withdrawal"
    );
    assert_eq!(
        (l1.2, l1.3, l1.4, l1.5),
        (ledger0.2, ledger0.3, ledger0.4, ledger0.5)
    );
    open_probe(&mut w.h, &mut w.m, 52).expect("opens not frozen after the exit");
}

/// GREEN on both. The S1(a) refusal is only for a close that would LEAVE a haircut: a tag-44
/// close that drains the opposite side to zero is the full-drain reset (spec §11.2 S1a-3), and is
/// admitted as before.
#[test]
fn a104_tag44_full_drain_of_the_opposite_side_is_still_admitted() {
    let (mut h, mut m) = market_fixture(PRICE);
    let mut l = account(20);
    let mut s = account(21);
    deposit(&mut h, &mut m, &mut l, 100_000_000);
    deposit(&mut h, &mut m, &mut s, 100_000_000);
    trade(&mut h, &mut m, &mut l, &mut s, sq(LOT)).unwrap();
    let reduced = tag44(&mut h, &mut m, &mut l, LOT).expect("whole-side unilateral close admitted");
    assert_eq!(reduced, LOT);
    let a = m[0].engine.asset.try_to_runtime().unwrap();
    assert_eq!((a.oi_eff_long_q, a.oi_eff_short_q), (0, 0));
}

// ---------------------------------------------------------------------------------------------
// 2. liquidation
// ---------------------------------------------------------------------------------------------

/// RED on fe3927ec: a clean (solvent, partial) liquidation with no counterparty that can take it
/// closes unilaterally, leaves `a_short < ADL_ONE`, and freezes opens. With the port it is
/// refused (Lean `require (mode == 1 || shortfall > 0)`); on SVM the instruction reverts, so the
/// world continues from the pre-call state (`w`), where opens stay open.
#[test]
fn a104_solvent_liquidation_without_a_counterparty_does_not_freeze_opens() {
    let w = World::new().walk_until(solvent_liquidatable);
    let mut tx = w.clone();
    let r = liquidate(&mut tx.h, &mut tx.m, &mut tx.trader, None);
    println!(
        "solvent unmatched liquidation -> {r:?}; A {:?}",
        a_sides(&tx.m)
    );
    assert!(
        unit_a(&tx.m),
        "S1(a): a solvent liquidation must not move A"
    );
    assert_eq!(r, Err(V16Error::NonProgress));
    // On SVM the refused instruction reverts: continue from `w`. The keeper's Refresh crank still
    // certifies the (liquidatable) trader, so the asset is not left loss-stale either.
    let mut w = w;
    refresh(&mut w.h, &mut w.m, &mut w.trader).expect("refresh of the liquidatable account");
    open_probe(&mut w.h, &mut w.m, 60).expect("opens are not frozen");
}

/// RED on fe3927ec (the counterparty-without-an-opposite-leg fallback used to run the unilateral
/// close). A counterparty on the SAME side cannot take the close; the solvent close is refused.
#[test]
fn a104_solvent_liquidation_with_an_unusable_counterparty_is_refused_not_adled() {
    let w = World::new().walk_until(solvent_liquidatable);
    let mut tx = w.clone();
    let r = liquidate(&mut tx.h, &mut tx.m, &mut tx.trader, Some(&mut tx.l2));
    assert!(unit_a(&tx.m));
    assert_eq!(r, Err(V16Error::NonProgress));
}

/// GREEN on both (the Lean mode-1 analogue already existed): the same solvent liquidation matched
/// against the bound counterparty closes the same quantity, no `A` moves, opens stay open, and
/// per-account equity and the ledger identity are exactly those of a matched close at the mark.
#[test]
fn a104_solvent_liquidation_matched_against_the_counterparty_keeps_the_asset_open() {
    let w = World::new().walk_until(solvent_liquidatable);
    let mut m = w.clone();
    let lp_eff0 = eff_q(&m.m, &m.lp);
    let s2_eff0 = eff_q(&m.m, &m.s2);
    let o = liquidate(&mut m.h, &mut m.m, &mut m.trader, Some(&mut m.lp)).expect("matched");
    assert!(unit_a(&m.m));
    assert_eq!(
        eff_q(&m.m, &m.lp),
        lp_eff0 - o.closed_q,
        "the LP took exactly the close"
    );
    assert_eq!(eff_q(&m.m, &m.s2), s2_eff0, "no other short was touched");
    let (v0, ..) = ledger(&w.h);
    let (v1, ..) = ledger(&m.h);
    assert_eq!(v1, v0, "no value entered or left the vault");
    open_probe(&mut m.h, &mut m.m, 70).expect("opens not frozen");
}

/// GREEN on both: a BANKRUPT liquidation still socialises through `A` (Lean mode 0 with
/// `shortfall > 0`), and the asset is then ADL reduce-only exactly as before. Inside that episode
/// the owner's tag-44 exit is still admitted (spec §11.2 S1a-2), so holders can leave.
#[test]
fn a104_bankrupt_liquidation_still_adls_and_tag44_exits_inside_the_episode() {
    let w = World::new().walk_until(bankrupt_liquidatable);
    let mut w = w;
    let o = liquidate(&mut w.h, &mut w.m, &mut w.trader, None).expect("bankrupt liquidation");
    assert!(
        o.insurance_used + o.residual_booked + o.explicit_loss > 0,
        "{o:?}"
    );
    let (a_long, a_short) = a_sides(&w.m);
    assert_eq!(a_long, ADL_ONE);
    assert!(a_short < ADL_ONE, "bankruptcy ADL: shorts haircut");
    assert_eq!(
        open_probe(&mut w.h, &mut w.m, 80),
        Err(V16Error::AdlReduceOnly)
    );
    // the other long (l2) exits one unit unilaterally inside the episode
    refresh(&mut w.h, &mut w.m, &mut w.l2).unwrap();
    let r = tag44(&mut w.h, &mut w.m, &mut w.l2, POS_SCALE).expect("tag 44 inside an ADL episode");
    assert_eq!(r, POS_SCALE);
    ledger(&w.h);
}

/// After a refused solvent liquidation the account is not stuck: the next slot's Refresh crank
/// still certifies it (or the liquidation keeps being the next action), the other accounts
/// refresh, and opens on the asset are not blocked by a stale or locked account.
#[test]
fn a104_refused_solvent_liquidation_leaves_the_market_live() {
    let mut w = World::new().walk_until(solvent_liquidatable);
    {
        let mut tx = w.clone();
        assert_eq!(
            liquidate(&mut tx.h, &mut tx.m, &mut tx.trader, None),
            Err(V16Error::NonProgress)
        );
    }
    let slot = w.h.current_slot.get() + 1;
    let p = w.m[0]
        .engine
        .asset
        .try_to_runtime()
        .unwrap()
        .effective_price;
    accrue(&mut w.h, &mut w.m, slot, p);
    w.refresh_others();
    let r = refresh(&mut w.h, &mut w.m, &mut w.trader);
    println!("refresh of the still-liquidatable trader -> {r:?}");
    // RC1 (MED 5): asserted, not printed. The keeper's Refresh crank certifies the still
    // liquidatable account (it is not left stale or locked by the refused liquidation).
    assert_eq!(r, Ok(()), "refresh of the refused account");
    assert_eq!(
        (
            w.trader.stale_state,
            w.trader.b_stale_state,
            w.trader.liquidation_lock
        ),
        (0, 0, 0),
        "the refused account is current and unlocked"
    );
    assert!(
        unit_a(&w.m),
        "A still at unit after the refusal and the refresh"
    );
    open_probe(&mut w.h, &mut w.m, 90).expect("opens are not blocked");
    // the keeper's matched liquidation still works on the next slot
    liquidate(&mut w.h, &mut w.m, &mut w.trader, Some(&mut w.lp)).expect("matched liquidation");
    assert!(unit_a(&w.m));
}

// ---------------------------------------------------------------------------------------------
// 3. property: S1(a) as a trace invariant
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Op {
    /// a fresh-ish bilateral open between account `a` (long) and `b` (short)
    Open { a: usize, b: usize, q: u8 },
    /// bilateral reduce: holder `a` trades `q` back with an opposite holder
    Reduce { a: usize, q: u8 },
    /// tag 44 by account `a`
    Tag44 { a: usize, q: u16 },
    /// liquidation of `a`, optionally against counterparty `c`
    Liquidate { a: usize, cp: Option<usize> },
    /// move the mark by `bps` per slot (signed, within the per-slot cap) for `n` slots, refreshing
    /// everyone each slot
    Move { bps: i16, n: u8 },
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0usize..4, 0usize..4, 1u8..13).prop_map(|(a, b, q)| Op::Open { a, b, q }),
        1 => (0usize..4, 1u8..4).prop_map(|(a, q)| Op::Reduce { a, q }),
        2 => (0usize..4, 1u16..400).prop_map(|(a, q)| Op::Tag44 { a, q }),
        3 => (0usize..4, proptest::option::of(0usize..4)).prop_map(|(a, cp)| Op::Liquidate { a, cp }),
        2 => (-195i16..195, 1u8..16).prop_map(|(bps, n)| Op::Move { bps, n }),
    ]
}

fn pair_mut(accts: &mut [Acct], i: usize, j: usize) -> (&mut Acct, &mut Acct) {
    assert_ne!(i, j);
    if i < j {
        let (x, y) = accts.split_at_mut(j);
        (&mut x[i], &mut y[0])
    } else {
        let (x, y) = accts.split_at_mut(i);
        (&mut y[0], &mut x[j])
    }
}

fn side_of(a: &Acct) -> Option<percolator::SideV16> {
    let leg = a.legs[0].try_to_runtime().ok()?;
    if leg.active {
        Some(leg.side)
    } else {
        None
    }
}

#[derive(Default, Debug)]
struct Stats {
    opens_ok: usize,
    opens_frozen: usize,
    tag44_ok: usize,
    liq_ok: usize,
    liq_solvent: usize,
    bankrupt: usize,
    /// NonProgress closes (S1(a) refusals and not-liquidatable / no-progress refusals)
    refused: usize,
    /// RC1 (MED 5): S1(a) refusals specifically: the production call returned `NonProgress`
    /// while the S1(a)-exempt entry on a copy of the same pre-state closed the position.
    s1a_refused_liq: usize,
    s1a_refused_tag44: usize,
    /// liquidations that charged a nonzero fee (the fixture is not zero-fee)
    liq_fee_charged: usize,
}

/// Was this `NonProgress` an S1(a) refusal? The exempt (test-only, no S1(a)) entry run on a copy of
/// the pre-call state closes the position.
/// `world_bytes` after the engine's full account refresh of `accts[t]` on a COPY of the state
/// (the state itself is not touched); the plain pre-state when that refresh refuses.
fn refreshed_world_bytes(h: &Header, m: &Markets, accts: &[Acct], t: usize) -> Vec<u8> {
    let (mut h2, mut m2, mut a2) = (*h, m.clone(), accts.to_vec());
    let ok = {
        let mut market = MarketGroupV16ViewMut::new(&mut h2, &mut m2);
        let mut v = PortfolioV16ViewMut::new(&mut a2[t]);
        market.full_account_refresh_not_atomic(&mut v).is_ok()
    };
    if ok {
        world_bytes(&h2, &m2, &a2)
    } else {
        world_bytes(h, m, accts)
    }
}

/// `world_bytes` after the full refresh of `accts[t]` and then of `accts[c]`, on a copy.
fn refreshed_world_bytes2(snap: &(Header, Markets, Vec<Acct>), t: usize, c: usize) -> Vec<u8> {
    let (mut h2, mut m2, mut a2) = (snap.0, snap.1.clone(), snap.2.clone());
    for k in [t, c] {
        let mut market = MarketGroupV16ViewMut::new(&mut h2, &mut m2);
        let mut v = PortfolioV16ViewMut::new(&mut a2[k]);
        let _ = market.full_account_refresh_not_atomic(&mut v);
    }
    world_bytes(&h2, &m2, &a2)
}

fn s1a_refused_liquidation(h: &Header, m: &Markets, a: &Acct) -> bool {
    let (mut h, mut m, mut a) = (*h, m.clone(), *a);
    let mut market = MarketGroupV16ViewMut::new(&mut h, &mut m);
    let mut v = PortfolioV16ViewMut::new(&mut a);
    market
        .liquidate_account_s1a_exempt_not_atomic(&mut v, LiquidationRequestV16 { asset_index: 0 })
        .is_ok_and(|o| o.closed_q > 0)
}

fn s1a_refused_tag44(h: &Header, m: &Markets, a: &Acct, reduce_q: u128) -> bool {
    let (mut h, mut m, mut a) = (*h, m.clone(), *a);
    let mut market = MarketGroupV16ViewMut::new(&mut h, &mut m);
    let mut v = PortfolioV16ViewMut::new(&mut a);
    market
        .rebalance_reduce_position_s1a_exempt_not_atomic(
            &mut v,
            RebalanceRequestV16 {
                asset_index: 0,
                reduce_q,
            },
        )
        .is_ok_and(|o| o.reduced_q > 0)
}

/// Over random open / bilateral reduce / tag 44 / liquidate (with or without a counterparty)
/// / mark-move sequences:
/// - S1(a) (Lean `adl_only_on_own_market_bankruptcy`): the asset leaves unit `A` only in a
///   step that is a liquidation booking a bankruptcy (insurance, residual or explicit loss);
/// - an open is refused `AdlReduceOnly` only after such a bankruptcy;
/// - an S1(a)-refused close moves nothing: the whole state (group header, market, every account,
///   byte for byte) equals the state captured BEFORE the call, with NO restore (RC1, MED 5);
/// - the ledger identity `V == C+I+E+Fa+R`, `R >= 0`, holds after every step and V is
///   constant (no deposits or withdrawals in the sequence, no fees in this fixture).
fn check_sequence(ops: Vec<Op>, st: &mut Stats) -> Result<(), TestCaseError> {
    let (mut h, mut m) = market_fixture(PRICE);
    let mut accts: Vec<Acct> = (0..4).map(|i| account(100 + i as u8)).collect();
    // small and large accounts so that both solvent and bankrupt liquidations occur
    let caps = [600_000u128, 2_000_000, 50_000_000, 400_000_000];
    for (a, c) in accts.iter_mut().zip(caps) {
        deposit(&mut h, &mut m, a, c);
    }
    let v0 = ledger(&h).0;
    let mut slot = 1u64;
    let mut bankrupt_seen = false;
    for op in ops {
        let was_unit = unit_a(&m);
        let snap = (h, m.clone(), accts.clone());
        let mut bankrupt_step = false;
        let mut refused_close = false;
        match op {
            Op::Open { a, b, q } => {
                // the keeper first: refresh every account, finalize any side reset (a full
                // drain's reset is the bounded heal, S1a-3), so a refusal below is the freeze
                for i in 0..4 {
                    let s = (h, m.clone(), accts[i]);
                    if refresh(&mut h, &mut m, &mut accts[i]).is_err() {
                        (h, m, accts[i]) = (s.0, s.1, s.2);
                    }
                }
                for side in [percolator::SideV16::Long, percolator::SideV16::Short] {
                    let s = (h, m.clone());
                    let r = {
                        let mut market = MarketGroupV16ViewMut::new(&mut h, &mut m);
                        market.finalize_side_reset_not_atomic(0, side)
                    };
                    if r.is_err() {
                        (h, m) = (s.0, s.1);
                    }
                }
                let snap = (h, m.clone(), accts.clone());
                if a != b {
                    let (x, y) = pair_mut(&mut accts, a, b);
                    let r = trade(&mut h, &mut m, x, y, sq(u128::from(q) * POS_SCALE / 4));
                    if r.is_ok() {
                        st.opens_ok += 1;
                    }
                    if r == Err(V16Error::AdlReduceOnly) {
                        st.opens_frozen += 1;
                        prop_assert!(bankrupt_seen, "opens frozen without any bankruptcy");
                    }
                    if r.is_err() {
                        (h, m, accts) = snap.clone();
                    }
                }
            }
            Op::Reduce { a, q } => {
                if let Some(side) = side_of(&accts[a]) {
                    if let Some(b) =
                        (0..4).find(|&b| b != a && side_of(&accts[b]).is_some_and(|s| s != side))
                    {
                        let q = sq(u128::from(q) * POS_SCALE / 8)
                            .min(sq(eff_q(&m, &accts[a])))
                            .min(sq(eff_q(&m, &accts[b])));
                        if q > 0 {
                            let r = match side {
                                percolator::SideV16::Long => {
                                    let (y, x) = pair_mut(&mut accts, b, a);
                                    trade(&mut h, &mut m, y, x, q)
                                }
                                percolator::SideV16::Short => {
                                    let (x, y) = pair_mut(&mut accts, a, b);
                                    trade(&mut h, &mut m, x, y, q)
                                }
                            };
                            if r.is_err() {
                                (h, m, accts) = snap.clone();
                            }
                        }
                    }
                }
            }
            Op::Tag44 { a, q } => {
                let reduce_q = u128::from(q) * POS_SCALE / 100;
                let pre = world_bytes(&h, &m, &accts);
                let s1a = s1a_refused_tag44(&h, &m, &accts[a], reduce_q);
                let r = tag44(&mut h, &mut m, &mut accts[a], reduce_q);
                if r == Err(V16Error::NonProgress) {
                    refused_close = true;
                    if s1a {
                        // no restore: the refusal itself must have moved nothing
                        st.s1a_refused_tag44 += 1;
                        prop_assert!(
                            world_bytes(&h, &m, &accts) == pre,
                            "S1(a)-refused tag 44 changed state"
                        );
                    }
                }
                if r.is_ok() {
                    st.tag44_ok += 1;
                }
                if r.is_err() {
                    (h, m, accts) = snap.clone();
                }
            }
            Op::Liquidate { a, cp } => {
                // the keeper scans: the first liquidatable account from `a` on, with the given
                // counterparty when it is a different account. Each refused attempt reverts.
                let mut any_nonprogress = false;
                let mut any_ok = false;
                for k in 0..4 {
                    let t = (a + k) % 4;
                    // Lean settles the leg before its `require`; a refused liquidation may leave
                    // exactly the refresh any keeper may run on the account (the tag-5 crank plans
                    // Liquidate only on a refreshed account, where that refresh is the identity),
                    // and nothing else: no fee, principal, insurance, B, position, A or OI.
                    let pre = refreshed_world_bytes(&h, &m, &accts, t);
                    let snap_pre = (h, m.clone(), accts.clone());
                    let s1a = s1a_refused_liquidation(&h, &m, &accts[t]);
                    let r = match cp {
                        Some(c) if c != t => {
                            let (x, y) = pair_mut(&mut accts, t, c);
                            liquidate(&mut h, &mut m, x, Some(y))
                        }
                        _ => liquidate(&mut h, &mut m, &mut accts[t], None),
                    };
                    match r {
                        Ok(o) => {
                            st.liq_ok += 1;
                            if o.fee_charged > 0 {
                                st.liq_fee_charged += 1;
                            }
                            if o.insurance_used + o.residual_booked + o.explicit_loss > 0 {
                                bankrupt_step = true;
                            } else {
                                st.liq_solvent += 1;
                            }
                            any_ok = true;
                            break;
                        }
                        Err(e) => {
                            if e == V16Error::NonProgress {
                                any_nonprogress = true;
                                if s1a {
                                    // no restore before this check: the refusal moved nothing
                                    st.s1a_refused_liq += 1;
                                    // the offered counterparty may be refreshed too (its
                                    // certificate), as any keeper may; nothing else moves
                                    let post = world_bytes(&h, &m, &accts);
                                    let with_cp = match cp {
                                        Some(c) if c != t => {
                                            refreshed_world_bytes2(&snap_pre, t, c) == post
                                        }
                                        _ => false,
                                    };
                                    prop_assert!(
                                        post == pre || with_cp,
                                        "S1(a)-refused liquidation changed state"
                                    );
                                }
                            }
                            (h, m, accts) = snap.clone();
                        }
                    }
                }
                refused_close = any_nonprogress && !any_ok;
            }
            Op::Move { bps, n } => {
                for _ in 0..n {
                    let p = m[0].engine.asset.try_to_runtime().unwrap().effective_price;
                    let np = ((p as i128) * (10_000 + i128::from(bps)) / 10_000).max(1) as u64;
                    slot += 1;
                    accrue(&mut h, &mut m, slot, np);
                    for i in 0..4 {
                        // a liquidatable account may refuse a Refresh; the liquidation op refreshes it
                        let s = (h, m.clone(), accts[i]);
                        if refresh(&mut h, &mut m, &mut accts[i]).is_err() {
                            (h, m, accts[i]) = (s.0, s.1, s.2);
                        }
                    }
                }
            }
        }
        if bankrupt_step {
            bankrupt_seen = true;
            st.bankrupt += 1;
        }
        if refused_close {
            st.refused += 1;
        }
        if was_unit && !unit_a(&m) {
            // leaving unit A: only a bankruptcy step, or a full drain that starts the reset
            let a = m[0].engine.asset.try_to_runtime().unwrap();
            let drained = a.oi_eff_long_q == 0 && a.oi_eff_short_q == 0;
            prop_assert!(
                bankrupt_step || drained,
                "S1(a) violated: A left unit without a bankruptcy (A {:?})",
                a_sides(&m)
            );
        }
        let (v, ..) = ledger(&h);
        prop_assert_eq!(v, v0, "V constant");
    }
    Ok(())
}

fn prop_config() -> ProptestConfig {
    ProptestConfig {
        cases: 256,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(prop_config())]
    #[test]
    fn a104_prop_adl_only_after_a_bankruptcy(ops in proptest::collection::vec(op_strategy(), 1..40)) {
        check_sequence(ops, &mut Stats::default())?;
    }
}

/// The property above is not vacuous: over the same strategy and case count, the sequences
/// open, run tag 44, liquidate (matched and unilateral), hit bankruptcies and S1(a) refusals.
#[test]
fn a104_prop_coverage_is_not_vacuous() {
    use proptest::test_runner::{RngAlgorithm, TestRng, TestRunner};
    // Deterministic seed and a larger case count: the coverage floor must not depend on the CI
    // run's random seed (run 48673905450 reached no fee-charging liquidation with a fresh seed).
    let mut runner = TestRunner::new_with_rng(
        ProptestConfig {
            cases: 1024,
            ..prop_config()
        },
        TestRng::deterministic_rng(RngAlgorithm::ChaCha),
    );
    let st = std::cell::RefCell::new(Stats::default());
    runner
        .run(&proptest::collection::vec(op_strategy(), 1..40), |ops| {
            check_sequence(ops, &mut st.borrow_mut())
        })
        .unwrap();
    let st = st.into_inner();
    println!("coverage: {st:?}");
    assert!(
        st.opens_ok > 0 && st.tag44_ok > 0 && st.liq_ok > 0,
        "{st:?}"
    );
    assert!(st.bankrupt > 0, "no bankruptcy reached: {st:?}");
    assert!(st.refused > 0, "no refusal reached: {st:?}");
    // RC1 (MED 5): S1(a) refusals counted specifically, for both entries, and fees are charged.
    assert!(
        st.s1a_refused_liq > 0,
        "no S1(a)-refused liquidation reached: {st:?}"
    );
    assert!(
        st.s1a_refused_tag44 > 0,
        "no S1(a)-refused tag 44 reached: {st:?}"
    );
    assert!(
        st.liq_fee_charged > 0,
        "no liquidation charged a fee: {st:?}"
    );
}

/// CI regression (run 48664130203): an S1(a)-refused liquidation offered a counterparty.
#[test]
fn a104_regression_refused_liquidation_with_a_counterparty() {
    let ops = vec![
        Op::Open { a: 1, b: 2, q: 2 },
        Op::Open { a: 1, b: 1, q: 1 },
        Op::Open { a: 1, b: 0, q: 2 },
        Op::Liquidate { a: 0, cp: None },
        Op::Open { a: 1, b: 0, q: 9 },
        Op::Open { a: 1, b: 3, q: 1 },
        Op::Open { a: 2, b: 0, q: 9 },
        Op::Move { bps: 67, n: 12 },
        Op::Liquidate { a: 0, cp: Some(2) },
    ];
    check_sequence(ops, &mut Stats::default()).unwrap();
}
