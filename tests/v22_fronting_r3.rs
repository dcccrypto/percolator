//! v22(d5d3ee7) fronting round 3 (seat frontes, 2026-12-07), part 1: Toly tip 06b4f17 semantics.
//! - The 150-slot ramp/bankruptcy cooldown (F-D3, Toly `RAMP_FRONT_COOLDOWN`) is GONE: Toly deleted it
//!   at 06b4f17 (`realizeWinnerPnl` gates on `status == ACTIVE` only). We keep ADL == ONE, Normal sides
//!   and not-mid-ramp (`effective == raw target`).
//! - Round 4 (A1-06): resolve no longer writes the front off (it did in round 3, Toly #24); the
//!   write-off is at the payout snapshot / terminal, after every loser has paid. See
//!   `r4_resolve_keeps_front_while_loser_open`.
//! Run: cargo test --features fork-facade --test v22_fronting_r3
use percolator::{
    EngineAssetSlotV16Account, FrontPolicyV16, Market, MarketGroupV16HeaderAccount,
    MarketGroupV16ViewMut, PortfolioAccountV16Account, PortfolioV16ViewMut, ProvenanceHeaderV16,
    ProvenanceHeaderV16Account, TradeRequestV16, V16Config, V16Error, V16PodU64,
};
use percolator::{BOUND_SCALE, POS_SCALE};

const PRICE: u64 = 1_000_000;
const MOVE_BPS: u64 = 150; // +1.5%: 10 units long win 150_000, the short loses 150_000.
const DEP: u128 = 10_000_000;
const SIZE: i128 = (10 * POS_SCALE) as i128;
const GAIN: u128 = 150_000;
/// Source domain the SHORT losers pay into (= 2*asset + Short). The long winner's claim is on it.
const D_LOSERS: usize = 1;
/// Insurance domain charged for bad debt of bankrupt shorts (= D ^ 1): the winners' side.
const W_WINNERS: usize = 0;

fn market_id_bytes() -> [u8; 32] {
    [1; 32]
}

struct World {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    a: PortfolioAccountV16Account, // long winner
    b: PortfolioAccountV16Account, // short loser (left unsettled)
    c: PortfolioAccountV16Account, // takes the other side of A's close
    new_price: u64,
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

fn refresh(m: &mut MarketGroupV16ViewMut<'_, u64>, acct: &mut PortfolioAccountV16Account) {
    let mut budget = percolator::S10_MAX_MOVES_PER_INSTRUCTION;
    m.full_account_refresh_with_s10_budget_not_atomic(
        &mut PortfolioV16ViewMut::new(acct),
        &mut budget,
    )
    .expect("refresh");
}

/// A long / B short 10 units at PRICE; insurance deposited into each domain (`ins_w` into the
/// winners' domain W, `ins_other` into the other); price +1.5%; refresh ONLY A (the winner) so its
/// gain is a registered claim on D_LOSERS with no loser money behind it (B has not paid); A closes
/// against C. A's exposure is closed and its 150_000 claim is unbacked.
fn world_with(ins_w: u128, ins_other: u128) -> World {
    let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 6_480_000);
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 200;
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 500;
    cfg.max_accrual_dt_slots = 2;
    cfg.min_funding_lifetime_slots = 10_000_000;
    let mut header =
        MarketGroupV16HeaderAccount::new_dynamic(market_id_bytes(), cfg, 1, 0).unwrap();
    let mut markets = vec![Market::new(0u64, EngineAssetSlotV16Account::default())];
    header
        .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, PRICE, 1)
        .unwrap();
    let (mut a, mut b, mut c) = (account_fixture(1), account_fixture(2), account_fixture(3));
    let new_price = PRICE + PRICE * MOVE_BPS / 10_000;
    {
        let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        for x in [&mut a, &mut b, &mut c] {
            m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(x), DEP)
                .unwrap();
        }
        if ins_w > 0 {
            m.deposit_domain_insurance_not_atomic(W_WINNERS, ins_w)
                .unwrap();
        }
        if ins_other > 0 {
            m.deposit_domain_insurance_not_atomic(W_WINNERS ^ 1, ins_other)
                .unwrap();
        }
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut a),
            &mut PortfolioV16ViewMut::new(&mut b),
            TradeRequestV16 {
                asset_index: 0,
                size_q: SIZE,
                exec_price: PRICE,
                fee_bps: 0,
            },
            true,
        )
        .expect("A long / B short");
        m.accrue_asset_to_not_atomic(0, 3, new_price, 0, true)
            .expect("accrue");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(new_price);
        refresh(&mut m, &mut a);
        refresh(&mut m, &mut c);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut c),
            &mut PortfolioV16ViewMut::new(&mut a),
            TradeRequestV16 {
                asset_index: 0,
                size_q: SIZE,
                exec_price: new_price,
                fee_bps: 0,
            },
            true,
        )
        .expect("A closes against C");
        refresh(&mut m, &mut a);
    }
    assert_eq!(
        a.pnl.get(),
        GAIN as i128,
        "fixture: A holds the whole gain as an unbacked claim"
    );
    World {
        header,
        markets,
        a,
        b,
        c,
        new_price,
    }
}

fn world_winner_ahead_of_loser(ins_w: u128) -> World {
    world_with(ins_w, 0)
}

/// Bankrupt-loser variant: B holds only `b_dep`; the price climbs `steps` x 150 bps with B left
/// unsettled, so B's loss exceeds its capital. A refreshes, closes against C.
fn world_bankrupt_loser(ins_w: u128, b_dep: u128, steps: u32) -> (World, u128) {
    let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 6_480_000);
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 200;
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 500;
    cfg.max_accrual_dt_slots = 2;
    cfg.min_funding_lifetime_slots = 10_000_000;
    let mut header =
        MarketGroupV16HeaderAccount::new_dynamic(market_id_bytes(), cfg, 1, 0).unwrap();
    let mut markets = vec![Market::new(0u64, EngineAssetSlotV16Account::default())];
    header
        .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, PRICE, 1)
        .unwrap();
    let (mut a, mut b, mut c) = (account_fixture(1), account_fixture(2), account_fixture(3));
    let mut price = PRICE;
    {
        let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut a), DEP)
            .unwrap();
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut b), b_dep)
            .unwrap();
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut c), DEP * 10)
            .unwrap();
        m.deposit_domain_insurance_not_atomic(W_WINNERS, ins_w)
            .unwrap();
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut a),
            &mut PortfolioV16ViewMut::new(&mut b),
            TradeRequestV16 {
                asset_index: 0,
                size_q: SIZE,
                exec_price: PRICE,
                fee_bps: 0,
            },
            true,
        )
        .expect("A long / B short");
        let mut slot = 1u64;
        for _ in 0..steps {
            slot += 2;
            price += price * 150 / 10_000;
            m.accrue_asset_to_not_atomic(0, slot, price, 0, true)
                .expect("accrue");
            m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(price);
        }
        refresh(&mut m, &mut a);
        refresh(&mut m, &mut c);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut c),
            &mut PortfolioV16ViewMut::new(&mut a),
            TradeRequestV16 {
                asset_index: 0,
                size_q: SIZE,
                exec_price: price,
                fee_bps: 0,
            },
            true,
        )
        .expect("A closes against C");
        refresh(&mut m, &mut a);
    }
    let gain = a.pnl.get() as u128;
    (
        World {
            header,
            markets,
            a,
            b,
            c,
            new_price: price,
        },
        gain,
    )
}

fn policy(bps: u16) -> FrontPolicyV16 {
    FrontPolicyV16 {
        max_front_bps: bps,
        external_receivable_atoms: 0,
    }
}

#[derive(Clone, Copy, Debug)]
struct Snap {
    vault: u128,
    c_tot: u128,
    insurance: u128,
    fresh_backing_atoms: u128,
    fronted: u128,
}

fn snap(m: &MarketGroupV16ViewMut<'_, u64>) -> Snap {
    Snap {
        vault: m.header.vault.get(),
        c_tot: m.header.c_tot.get(),
        insurance: m.header.insurance.get(),
        fresh_backing_atoms: m.header.source_fresh_backing_total_num.get() / BOUND_SCALE,
        fronted: m.market_fronted_insurance_total_atoms().unwrap(),
    }
}

/// Senior stack never exceeds the vault and the junior source backing fits on top of it
/// (validate_header_aggregate_totals), and the engine's own shape check passes.
fn assert_conserved(m: &MarketGroupV16ViewMut<'_, u64>) {
    let s = snap(m);
    let senior = s.c_tot + s.insurance + m.header.backing_provider_earnings_total.get();
    assert!(senior <= s.vault, "senior {senior} > vault {}", s.vault);
    assert!(
        senior + s.fresh_backing_atoms <= s.vault,
        "senior+backing > vault"
    );
    m.validate_shape().unwrap();
}

fn convert(w: &mut World, p: FrontPolicyV16) -> Result<u128, V16Error> {
    let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    m.convert_released_pnl_to_capital_with_front_not_atomic(
        &mut PortfolioV16ViewMut::new(&mut w.a),
        p,
    )
}

fn view(w: &mut World) -> MarketGroupV16ViewMut<'_, u64> {
    MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets)
}

/// Same as `world_with` but the price jumps in ONE slot by 150 bps against a 200 bps/slot cap:
/// a saturated move (150 >= 200 / 2).
fn world_saturated(ins_w: u128) -> World {
    let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 6_480_000);
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 200;
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 500;
    cfg.max_accrual_dt_slots = 2;
    cfg.min_funding_lifetime_slots = 10_000_000;
    let mut header =
        MarketGroupV16HeaderAccount::new_dynamic(market_id_bytes(), cfg, 1, 0).unwrap();
    let mut markets = vec![Market::new(0u64, EngineAssetSlotV16Account::default())];
    header
        .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, PRICE, 1)
        .unwrap();
    let (mut a, mut b, mut c) = (account_fixture(1), account_fixture(2), account_fixture(3));
    let new_price = PRICE + PRICE * MOVE_BPS / 10_000;
    {
        let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        for x in [&mut a, &mut b, &mut c] {
            m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(x), DEP)
                .unwrap();
        }
        m.deposit_domain_insurance_not_atomic(W_WINNERS, ins_w)
            .unwrap();
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut a),
            &mut PortfolioV16ViewMut::new(&mut b),
            TradeRequestV16 {
                asset_index: 0,
                size_q: SIZE,
                exec_price: PRICE,
                fee_bps: 0,
            },
            true,
        )
        .unwrap();
        m.accrue_asset_to_not_atomic(0, 2, new_price, 0, true)
            .expect("accrue (dt = 1)");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(new_price);
        refresh(&mut m, &mut a);
        refresh(&mut m, &mut c);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut c),
            &mut PortfolioV16ViewMut::new(&mut a),
            TradeRequestV16 {
                asset_index: 0,
                size_q: SIZE,
                exec_price: new_price,
                fee_bps: 0,
            },
            true,
        )
        .unwrap();
        refresh(&mut m, &mut a);
    }
    World {
        header,
        markets,
        a,
        b,
        c,
        new_price,
    }
}

/// Advances the market `slots` slots at an unchanged price (2-slot accruals).
fn idle(w: &mut World, slots: u64) {
    let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    let target = m.header.current_slot.get() + slots;
    let price = w.new_price;
    while m.header.current_slot.get() < target {
        let next = (m.header.current_slot.get() + 2).min(target);
        m.accrue_asset_to_not_atomic(0, next, price, 0, true)
            .expect("idle accrue");
    }
    refresh(&mut m, &mut w.a);
}

/// A saturated one-slot move (150 bps against a 200 bps/slot cap) no longer pauses fronting: the
/// winner is fronted at once (round 2 refused for 150 slots).
#[test]
fn r3_saturated_move_does_not_pause_fronting() {
    let mut w = world_saturated(5_000_000);
    let r = convert(&mut w, policy(10_000));
    assert_eq!(
        r,
        Ok(GAIN),
        "no cooldown after a saturated move (Toly 06b4f17)"
    );
    assert_eq!(snap(&view(&mut w)).fronted, GAIN);
    assert_conserved(&view(&mut w));
}

/// Still kept: a price mid-ramp (effective != raw target) refuses the front.
#[test]
fn r3_mid_ramp_still_refuses() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    let target = w.new_price * 2;
    w.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(target);
    assert_eq!(convert(&mut w, policy(10_000)), Err(V16Error::LockActive));
    assert_eq!(snap(&view(&mut w)).fronted, 0);
}

/// Round 4 (A1-06): resolve does NOT write the front off while a loser can still repay it (v2.2
/// resolves with legs open; Toly's at-resolve write-off relies on `activeLegs == 0`). The loser B
/// never paid, A was fronted 150_000; after ResolveMarket the front is still outstanding and no
/// cash moved. (Round 3 pinned the opposite: `r3_resolve_writes_off_unrepaid_front`.)
#[test]
fn r4_resolve_keeps_front_while_loser_open() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
    assert_eq!(
        snap(&view(&mut w)).fronted,
        GAIN,
        "fixture: a front is outstanding"
    );
    let ins_before = w.header.insurance.get();
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let slot = m.header.current_slot.get() + 1;
        m.resolve_market_not_atomic(slot).expect("resolve");
    }
    let s = snap(&view(&mut w));
    assert_eq!(
        s.fronted, GAIN,
        "front kept at resolve: B can still repay it"
    );
    assert_eq!(s.insurance, ins_before, "resolve moves no cash");
    assert_conserved(&view(&mut w));
}

/// Property (replaces round 3's `r3_resolved_implies_no_front_property`): for every bps and every
/// loser-payment timing, a loser settling AFTER resolve repays insurance first (insurance ends
/// at least where it was before the front), and once the payout snapshot is captured F == 0.
#[test]
fn r4_post_resolve_loser_repays_and_snapshot_implies_no_front_property() {
    for bps in [1u16, 2_500, 5_000, 10_000] {
        for pay_loser_first in [false, true] {
            let mut w = world_winner_ahead_of_loser(5_000_000);
            let i0 = w.header.insurance.get();
            let _ = convert(&mut w, policy(bps));
            if pay_loser_first {
                let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
                refresh(&mut m, &mut w.b);
            }
            let ins_mid = w.header.insurance.get();
            let f_mid = snap(&view(&mut w)).fronted;
            {
                let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
                let slot = m.header.current_slot.get() + 1;
                m.resolve_market_not_atomic(slot).expect("resolve");
            }
            assert_eq!(
                snap(&view(&mut w)).fronted,
                f_mid,
                "bps {bps} pay_first {pay_loser_first}: resolve keeps F"
            );
            // Settle the loser after resolve: it repays the outstanding front first.
            for _ in 0..40 {
                let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
                match m
                    .close_resolved_account_not_atomic(&mut PortfolioV16ViewMut::new(&mut w.b), 0)
                {
                    Ok(percolator::ResolvedCloseOutcomeV16::Closed { .. }) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            assert_eq!(
                w.header.insurance.get(),
                ins_mid + f_mid,
                "bps {bps}: repaid after resolve"
            );
            assert_eq!(
                w.header.insurance.get(),
                i0,
                "bps {bps}: insurance whole (solvent loser)"
            );
            assert_eq!(snap(&view(&mut w)).fronted, 0);
            if w.header.payout_snapshot_captured != 0 {
                assert_eq!(snap(&view(&mut w)).fronted, 0, "snapshot => F == 0");
            }
            assert_conserved(&view(&mut w));
        }
    }
}
