#![allow(unused_imports, dead_code)]
//! audit2 liq: the matched liquidation close (liquidate_account_against_counterparty_not_atomic)
//! fully clears a BANKRUPT counterparty leg without the terminal-residual handling every other
//! leg-clearing path applies (trade: begin_terminal_trade_residual_if_needed; liquidation: the
//! insurance/B waterfall). The counterparty is left flat, unlocked, capital 0, pnl < 0, no close
//! ledger: a deficit nothing can charge or write off (flat_locked_deficit_is_writable_off needs
//! the lock), so negative_pnl_account_count never returns to 0.
use percolator::{
    v16_domain_count_for_market_slots, EngineAssetSlotV16Account, LiquidationOutcomeV16,
    LiquidationRequestV16, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    PermissionlessCrankActionV16, PermissionlessCrankRequestV16, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account, TradeRequestV16,
    V16Config, V16Error, V16PodU64,
};
use percolator::{
    AutoCrankObservationV16, AutoCrankPlanV16, AutoCrankResultV16, AutoCrankWorkV16, ADL_ONE,
    POS_SCALE, S10_MAX_MOVES_PER_INSTRUCTION,
};

fn ids() -> ([u8; 32], [u8; 32], [u8; 32]) {
    ([1; 32], [2; 32], [3; 32])
}

fn market_fixture_slots(
    market_slots: u32,
    init_price: u64,
) -> (MarketGroupV16HeaderAccount, Vec<Market<u64>>) {
    market_fixture_activated(market_slots, market_slots, init_price)
}

/// `market_slots` configured, only the first `activated` of them activated (the deployed
/// slabs are 14 configured slots with only asset 0 ever activated).
fn market_fixture_activated(
    market_slots: u32,
    activated: u32,
    init_price: u64,
) -> (MarketGroupV16HeaderAccount, Vec<Market<u64>>) {
    let (market_id, _, _) = ids();
    let max_portfolio_assets =
        market_slots.min(percolator::V16_MAX_PORTFOLIO_ASSETS_N as u32) as u16;
    // The config of tests/v22_r1_multi_claimant.rs (IMR 10% / MMR 5%, a 2% per-slot move cap
    // under a 2-slot accrual window, so the solvency envelope validates). The shared p2b
    // fixture is IMR = MMR = 100%, under which a long can never become liquidatable before
    // the price reaches zero.
    let mut cfg = V16Config::public_user_fund_with_market_slots(
        max_portfolio_assets,
        market_slots,
        0,
        100_000,
    );
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 200;
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 500;
    cfg.max_accrual_dt_slots = 2;
    cfg.min_funding_lifetime_slots = 2;
    // No liquidation fee: this envelope validates no non-zero fee cap. The fee is charged before
    // the matched/unilateral branch and is identical on both paths by construction.
    let mut header =
        MarketGroupV16HeaderAccount::new_dynamic(market_id, cfg, market_slots, 0).unwrap();
    let mut markets = (0..market_slots)
        .map(|i| Market::new(i as u64, EngineAssetSlotV16Account::default()))
        .collect::<Vec<_>>();
    for (i, market) in markets.iter_mut().enumerate().take(activated as usize) {
        header
            .activate_empty_asset_slot_not_atomic(
                i as u32,
                &mut market.engine,
                init_price,
                (i + 1) as u64,
            )
            .unwrap();
    }
    {
        let view = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        view.validate_shape().unwrap();
    }
    (header, markets)
}

fn account_fixture(market_slots: u32, account_seed: u8) -> PortfolioAccountV16Account {
    let (market_id, _, owner) = ids();
    let header = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
        market_id,
        [account_seed; 32],
        owner,
    ));
    let _ = v16_domain_count_for_market_slots(market_slots).unwrap();
    let mut account = PortfolioAccountV16Account::default();
    account.init_empty_in_place(header).unwrap();
    account
}

fn signed_q(q: u128) -> i128 {
    i128::try_from(q).unwrap()
}

const PRICE: u64 = 1_000_000;
const LOT: u128 = 3 * POS_SCALE;

type Header = MarketGroupV16HeaderAccount;
type Markets = Vec<Market<u64>>;

fn trade(
    header: &mut Header,
    markets: &mut Markets,
    long: &mut PortfolioAccountV16Account,
    short: &mut PortfolioAccountV16Account,
    size_q: i128,
    price: u64,
) -> Result<(), V16Error> {
    let mut market = MarketGroupV16ViewMut::new(header, markets);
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

fn deposit(
    header: &mut Header,
    markets: &mut Markets,
    a: &mut PortfolioAccountV16Account,
    amt: u128,
) {
    let mut market = MarketGroupV16ViewMut::new(header, markets);
    let mut v = PortfolioV16ViewMut::new(a);
    market.deposit_not_atomic(&mut v, amt).unwrap();
}

fn accrue(header: &mut Header, markets: &mut Markets, slot: u64, price: u64) {
    let mut market = MarketGroupV16ViewMut::new(header, markets);
    market
        .accrue_asset_to_not_atomic(0, slot, price, 0, true)
        .unwrap();
    market.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(price);
}

/// wrapper tag 5 PermissionlessCrank / Refresh, repeated until the account is no longer
/// b-stale (the keeper does exactly this).
fn refresh(header: &mut Header, markets: &mut Markets, a: &mut PortfolioAccountV16Account) {
    let now_slot = header.current_slot.get();
    let price = markets[0]
        .engine
        .asset
        .try_to_runtime()
        .unwrap()
        .effective_price;
    for _ in 0..64 {
        let mut market = MarketGroupV16ViewMut::new(header, markets);
        let mut v = PortfolioV16ViewMut::new(a);
        market
            .permissionless_crank_not_atomic(
                &mut v,
                PermissionlessCrankRequestV16 {
                    now_slot,
                    asset_index: 0,
                    effective_price: price,
                    funding_rate_e9: 0,
                    action: PermissionlessCrankActionV16::Refresh,
                },
            )
            .expect("permissionless Refresh crank");
        if a.b_stale_state == 0 && a.stale_state == 0 {
            break;
        }
    }
}

fn total_value(header: &Header, accounts: &[&PortfolioAccountV16Account]) -> i128 {
    let mut v = header.insurance.get() as i128;
    for a in accounts {
        v += a.capital.get() as i128 + a.pnl.get();
    }
    v
}

fn eff_q(markets: &Markets, a: &PortfolioAccountV16Account) -> u128 {
    let asset = markets[0].engine.asset.try_to_runtime().unwrap();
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

struct W {
    header: Header,
    markets: Markets,
    s: PortfolioAccountV16Account, // the standing counterparty (short), goes bankrupt
    x: PortfolioAccountV16Account, // long against s
    l: PortfolioAccountV16Account, // late long, gets liquidated
    y: PortfolioAccountV16Account, // short against l
}

fn liquidate(w: &mut W, with_cp: bool) -> Result<LiquidationOutcomeV16, V16Error> {
    let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    let mut lv = PortfolioV16ViewMut::new(&mut w.l);
    let req = LiquidationRequestV16 { asset_index: 0 };
    // Engine #431 (A1-04 S1(a)): l's close here is solvent and s (bankrupt) is not used, so the
    // production entry refuses the unilateral fallback at unit A (pinned by
    // `audit2_liq_s1a_refuses_the_unmatched_fallback_and_moves_nothing`). The C2 subject (a
    // bankrupt counterparty never takes a matched close) is exercised through the S1(a)-exempt
    // entries: the same close code minus the admission check.
    if with_cp {
        let mut cv = PortfolioV16ViewMut::new(&mut w.s);
        market.liquidate_account_against_counterparty_s1a_exempt_not_atomic(&mut lv, &mut cv, req)
    } else {
        market.liquidate_account_s1a_exempt_not_atomic(&mut lv, req)
    }
}

fn liquidate_production(w: &mut W, with_cp: bool) -> Result<LiquidationOutcomeV16, V16Error> {
    let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    let mut lv = PortfolioV16ViewMut::new(&mut w.l);
    let req = LiquidationRequestV16 { asset_index: 0 };
    if with_cp {
        let mut cv = PortfolioV16ViewMut::new(&mut w.s);
        market.liquidate_account_against_counterparty_not_atomic(&mut lv, &mut cv, req)
    } else {
        market.liquidate_account_not_atomic(&mut lv, req)
    }
}

fn w_bytes(w: &W) -> Vec<u8> {
    let mut out = bytemuck::bytes_of(&w.header).to_vec();
    for mk in &w.markets {
        out.extend_from_slice(bytemuck::bytes_of(&mk.engine));
    }
    for a in [&w.s, &w.x, &w.l, &w.y] {
        out.extend_from_slice(bytemuck::bytes_of(a));
    }
    out
}

/// Engine #431: on the C2 state (l solvent and liquidatable, the only bound counterparty s
/// bankrupt so unusable) the production liquidation refuses the unmatched close at unit A
/// (S1(a), NonProgress) and moves nothing, with or without s offered.
#[test]
fn audit2_liq_s1a_refuses_the_unmatched_fallback_and_moves_nothing() {
    let (w, _) = build(LOT);
    for with_cp in [true, false] {
        let mut p = clone_w(&w);
        // the refresh any keeper may run first (the liquidation's own first step); the refusal
        // may move nothing beyond it
        {
            let mut market = MarketGroupV16ViewMut::new(&mut p.header, &mut p.markets);
            // s, l, s: l's refresh moves the risk epoch, which s's certificate records
            let _ = market.full_account_refresh_not_atomic(&mut PortfolioV16ViewMut::new(&mut p.s));
            let _ = market.full_account_refresh_not_atomic(&mut PortfolioV16ViewMut::new(&mut p.l));
            let _ = market.full_account_refresh_not_atomic(&mut PortfolioV16ViewMut::new(&mut p.s));
        }
        let pre = w_bytes(&p);
        assert_eq!(
            liquidate_production(&mut p, with_cp).err(),
            Some(V16Error::NonProgress)
        );
        assert!(
            w_bytes(&p) == pre,
            "a refused liquidation moved state (with_cp {with_cp})"
        );
    }
}

fn clone_w(w: &W) -> W {
    W {
        header: w.header,
        markets: w.markets.clone(),
        s: w.s,
        x: w.x,
        l: w.l,
        y: w.y,
    }
}

/// l: long LOT at ~9x. s: short q_s at ~9x (the standing counterparty). y: deep-pocket short for
/// the rest. The price rises 20% (s goes bankrupt at the mark; nobody has liquidated it yet), then
/// the raw oracle target wicks down while the effective price is still rate-limited at the top:
/// l (a winner at the mark) becomes liquidatable through the target-lag maintenance penalty, a
/// clean (non-bankrupt) liquidation. Returns the world and the engine-chosen close.
fn build(q_s: u128) -> (W, LiquidationOutcomeV16) {
    let (mut header, mut markets) = market_fixture_slots(1, PRICE);
    let mut s = account_fixture(1, 20);
    let x = account_fixture(1, 21);
    let mut l = account_fixture(1, 22);
    let mut y = account_fixture(1, 23);
    let s_dep = q_s * u128::from(PRICE) / POS_SCALE * 11 / 100 + 10;
    let l_dep = LOT * u128::from(PRICE) / POS_SCALE * 11 / 100 + 10;
    deposit(&mut header, &mut markets, &mut s, s_dep);
    deposit(&mut header, &mut markets, &mut l, l_dep);
    deposit(&mut header, &mut markets, &mut y, 400_000_000);
    trade(
        &mut header,
        &mut markets,
        &mut l,
        &mut s,
        signed_q(q_s),
        PRICE,
    )
    .unwrap();
    if LOT > q_s {
        trade(
            &mut header,
            &mut markets,
            &mut l,
            &mut y,
            signed_q(LOT - q_s),
            PRICE,
        )
        .unwrap();
    }
    let mut w = W {
        header,
        markets,
        s,
        x,
        l,
        y,
    };
    let mut p = PRICE;
    for step in 0..20u64 {
        p = p * 101 / 100;
        accrue(&mut w.header, &mut w.markets, step + 2, p);
        if LOT > q_s {
            refresh(&mut w.header, &mut w.markets, &mut w.y);
        }
    }
    for k in 1..100u64 {
        let target = p * (100 - k) / 100;
        w.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(target);
        let mut probe = clone_w(&w);
        match liquidate(&mut probe, true) {
            Err(V16Error::NonProgress) => continue,
            Ok(o) => {
                assert_eq!(
                    (o.insurance_used, o.residual_booked, o.explicit_loss),
                    (0, 0, 0)
                );
                println!(
                    "l liquidatable at mark {p} target {target}: {o:?} l.pnl={} l.cap={}",
                    probe.l.pnl.get(),
                    probe.l.capital.get()
                );
                return (w, o);
            }
            Err(e) => panic!("unexpected at target {target}: {e:?}"),
        }
    }
    panic!("never liquidatable");
}

#[test]
fn audit2_liq_matched_close_strands_bankrupt_counterparty_deficit() {
    // pass 1: learn the engine-chosen close size; pass 2: give s exactly that leg
    // the close size depends (through l's in-flight support) on s's deficit, i.e. on q_s:
    // iterate to the fixed point q_s == engine-chosen close
    let mut q = LOT;
    let mut found = None;
    for _ in 0..40 {
        let (w, o) = build(q);
        if o.closed_q == q {
            found = Some(w);
            break;
        }
        q = o.closed_q;
    }
    let mut w = found.expect("fixed point");

    // sanity: s is bankrupt at this mark (refresh a clone; Refresh is refused for a
    // liquidatable account, so read it via a unilateral probe of s instead)
    let neg0 = w.header.negative_pnl_account_count.get();
    // baseline: the plain path leaves s's leg (and so its later liquidation) intact
    let mut base = clone_w(&w);
    let ob = liquidate(&mut base, false).unwrap();
    println!(
        "unilateral: {ob:?}; s.active={}",
        base.s.legs[0].try_to_runtime().unwrap().active
    );
    let out = liquidate(&mut w, true);
    println!("matched liquidation: {out:?}");
    let s_leg = w.s.legs[0].try_to_runtime().unwrap();
    println!(
        "s after: active={} capital={} pnl={} lock={} neg_count {}->{}",
        s_leg.active,
        w.s.capital.get(),
        w.s.pnl.get(),
        w.s.liquidation_lock,
        neg0,
        w.header.negative_pnl_account_count.get()
    );
    let out = out.expect("liquidation of l must succeed");
    assert!(out.closed_q > 0);
    // Correct behaviour: a bankrupt counterparty is not flattened with its deficit unhandled
    // (either the close falls back to the unilateral path, or the deficit is charged / a close
    // ledger is opened, as the trade path does).
    let stranded = !s_leg.active
        && w.s.capital.get() == 0
        && w.s.pnl.get() < 0
        && w.s.liquidation_lock == 0
        && {
            let c = w.s.close_progress.try_to_runtime().unwrap();
            !(c.active && !c.finalized && !c.canceled && c.residual_remaining != 0)
        };
    assert!(
        !stranded,
        "bankrupt counterparty left flat with an unhandled deficit: pnl={}",
        w.s.pnl.get()
    );
    // what can still touch s? (printed; the assert above is the finding)
}

#[test]
fn audit2_liq_stranded_cp_cannot_be_resolved() {
    let mut q = LOT;
    let mut found = None;
    for _ in 0..40 {
        let (w, o) = build(q);
        if o.closed_q == q {
            found = Some(w);
            break;
        }
        q = o.closed_q;
    }
    let mut w = found.unwrap();
    liquidate(&mut w, true).unwrap();
    let now_slot = w.header.current_slot.get();
    let price = w.markets[0]
        .engine
        .asset
        .try_to_runtime()
        .unwrap()
        .effective_price;
    for action in [
        PermissionlessCrankActionV16::Refresh,
        PermissionlessCrankActionV16::Liquidate(LiquidationRequestV16 { asset_index: 0 }),
    ] {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut sv = PortfolioV16ViewMut::new(&mut w.s);
        let r = market.permissionless_crank_not_atomic(
            &mut sv,
            PermissionlessCrankRequestV16 {
                now_slot,
                asset_index: 0,
                effective_price: price,
                funding_rate_e9: 0,
                action,
            },
        );
        println!(
            "crank {action:?} on s -> {r:?}; s.pnl={} neg_count={} hlock={}",
            w.s.pnl.get(),
            w.header.negative_pnl_account_count.get(),
            w.header.bankruptcy_hlock_active
        );
    }
    // the deficit must not survive the cranks a keeper can run
    assert!(
        w.s.pnl.get() >= 0 || w.header.negative_pnl_account_count.get() == 0,
        "s deficit {} stranded; negative_pnl_account_count={}",
        w.s.pnl.get(),
        w.header.negative_pnl_account_count.get()
    );
}

/// Every permissionless or owner path that could clear the stranded deficit, tried in turn.
#[test]
fn audit2_liq_probe_clear_paths() {
    let mut q = LOT;
    let mut found = None;
    for _ in 0..40 {
        let (w, o) = build(q);
        if o.closed_q == q {
            found = Some(w);
            break;
        }
        q = o.closed_q;
    }
    let mut w = found.unwrap();
    liquidate(&mut w, true).unwrap();
    let show = |w: &W, tag: &str| {
        println!(
            "{tag}: s.cap={} s.pnl={} neg={} hlock={} pnl_pos_tot={}",
            w.s.capital.get(),
            w.s.pnl.get(),
            w.header.negative_pnl_account_count.get(),
            w.header.bankruptcy_hlock_active,
            w.header.pnl_pos_tot.get()
        )
    };
    show(&w, "after matched");
    {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut sv = PortfolioV16ViewMut::new(&mut w.s);
        println!(
            "full refresh s: {:?}",
            market.full_account_refresh_not_atomic(&mut sv).map(|_| ())
        );
    }
    show(&w, "after full refresh");
    let now = w.header.current_slot.get();
    let price = w.markets[0]
        .engine
        .asset
        .try_to_runtime()
        .unwrap()
        .effective_price;
    let obs = [AutoCrankObservationV16 {
        asset_index: 0,
        effective_price: price,
        funding_rate_e9: 0,
    }];
    for k in 0..6 {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut sv = PortfolioV16ViewMut::new(&mut w.s);
        let r = market.permissionless_auto_crank_not_atomic(
            &mut sv,
            AutoCrankWorkV16 {
                now_slot: now,
                observations: &obs,
                resolved_close_fee_rate_per_slot: 0,
            },
        );
        println!("auto crank {k} on s: {:?}", r.map(|r| r.selected));
    }
    show(&w, "after auto cranks");
    // later slot accrual + refresh everyone
    accrue(&mut w.header, &mut w.markets, now + 1, price);
    for who in 0..4 {
        let a: &mut PortfolioAccountV16Account = match who {
            0 => &mut w.s,
            1 => &mut w.x,
            2 => &mut w.l,
            _ => &mut w.y,
        };
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut v = PortfolioV16ViewMut::new(a);
        println!(
            "refresh {who} at +1: {:?}",
            market.full_account_refresh_not_atomic(&mut v).map(|_| ())
        );
    }
    show(&w, "after accrual + refresh all");
    {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        println!(
            "try_clear_hlock: {:?}",
            market.try_clear_bankruptcy_hlock_not_atomic()
        );
        let mut sv = PortfolioV16ViewMut::new(&mut w.s);
        println!(
            "deposit 100000 into s: {:?}",
            market.deposit_not_atomic(&mut sv, 100_000)
        );
    }
    show(&w, "after deposit");
    {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut sv = PortfolioV16ViewMut::new(&mut w.s);
        println!(
            "full refresh s: {:?}",
            market.full_account_refresh_not_atomic(&mut sv).map(|_| ())
        );
        println!(
            "try_clear_hlock: {:?}",
            market.try_clear_bankruptcy_hlock_not_atomic()
        );
    }
    show(&w, "end");
}

/// After the stranding: resolve and close every account. Do the winners get paid?
#[test]
fn audit2_liq_probe_resolved_exit() {
    use percolator::ResolvedCloseOutcomeV16;
    let mut q = LOT;
    let mut found = None;
    for _ in 0..40 {
        let (w, o) = build(q);
        if o.closed_q == q {
            found = Some(w);
            break;
        }
        q = o.closed_q;
    }
    for matched in [false, true] {
        let mut w = clone_w(found.as_ref().unwrap());
        liquidate(&mut w, matched).unwrap();
        let rs = w.header.current_slot.get() + 1;
        {
            let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
            market.resolve_market_not_atomic(rs).unwrap();
        }
        let vault0 = w.header.vault.get();
        let mut paid = [None::<u128>; 4];
        for round in 0..20 {
            for who in 0..4 {
                if paid[who].is_some() {
                    continue;
                }
                let a: &mut PortfolioAccountV16Account = match who {
                    0 => &mut w.s,
                    1 => &mut w.x,
                    2 => &mut w.l,
                    _ => &mut w.y,
                };
                let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
                let mut v = PortfolioV16ViewMut::new(a);
                match market.close_resolved_account_not_atomic(&mut v, 0) {
                    Ok(ResolvedCloseOutcomeV16::Closed { payout }) => paid[who] = Some(payout),
                    Ok(_) => {}
                    Err(e) => {
                        if round == 19 {
                            println!("  {who} err {e:?}")
                        }
                    }
                }
            }
        }
        println!("matched={matched}: payouts s,x,l,y = {paid:?} vault0 {vault0} vault_end {} neg {} s.pnl {}", w.header.vault.get(), w.header.negative_pnl_account_count.get(), w.s.pnl.get());
    }
}

/// Counterfactual for the hlock claim: same state, matched vs unilateral liquidation of l, then
/// keepers refresh / crank / liquidate every account at later slots. Does the group
/// bankruptcy hlock clear in each case?
#[test]
fn audit2_liq_probe_hlock_counterfactual() {
    let mut q = LOT;
    let mut found = None;
    for _ in 0..40 {
        let (w, o) = build(q);
        if o.closed_q == q {
            found = Some(w);
            break;
        }
        q = o.closed_q;
    }
    for matched in [false, true] {
        let mut w = clone_w(found.as_ref().unwrap());
        liquidate(&mut w, matched).unwrap();
        let price = w.markets[0]
            .engine
            .asset
            .try_to_runtime()
            .unwrap()
            .effective_price;
        let start = w.header.current_slot.get();
        for k in 1..6u64 {
            accrue(&mut w.header, &mut w.markets, start + k, price);
            for who in 0..4 {
                let a: &mut PortfolioAccountV16Account = match who {
                    0 => &mut w.s,
                    1 => &mut w.x,
                    2 => &mut w.l,
                    _ => &mut w.y,
                };
                let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
                let mut v = PortfolioV16ViewMut::new(a);
                let _ = market.full_account_refresh_not_atomic(&mut v);
                let _ = market
                    .liquidate_account_not_atomic(&mut v, LiquidationRequestV16 { asset_index: 0 });
                let obs = [AutoCrankObservationV16 {
                    asset_index: 0,
                    effective_price: price,
                    funding_rate_e9: 0,
                }];
                for _ in 0..6 {
                    match market.permissionless_auto_crank_not_atomic(
                        &mut v,
                        AutoCrankWorkV16 {
                            now_slot: start + k,
                            observations: &obs,
                            resolved_close_fee_rate_per_slot: 0,
                        },
                    ) {
                        Ok(r) if r.selected != AutoCrankPlanV16::NoAction => {}
                        _ => break,
                    }
                }
            }
        }
        let cleared = {
            let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
            market.try_clear_bankruptcy_hlock_not_atomic()
        };
        println!("matched={matched}: neg={} hlock={} try_clear={cleared:?} s.cap={} s.pnl={} s.lock={} ins={}",
            w.header.negative_pnl_account_count.get(), w.header.bankruptcy_hlock_active, w.s.capital.get(), w.s.pnl.get(), w.s.liquidation_lock, w.header.insurance.get());
    }
}
