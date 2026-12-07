//! v22(d5d3ee7) fronting r2 F-D3 (seat frr2): the ramp/bankruptcy cooldown is ENGINE state, stamped per
//! asset at the event (Toly `lastRampSlot`, Program.lean:684 bankruptcy shortfall, :1044-1047 saturated
//! oracle move `diff >= maxAllowed/2`; gate `lastRampSlot == 0 || cur < last || cur - last > 150`).
//! Run: cargo test --features fork-facade --test v22_fronting_fd3
//! Run: cargo test --features fork-facade --test v22_fronting_r2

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

/// A saturated one-slot move stamps the engine cooldown: no front for 150 slots after it (the
/// winner gets the plain conversion), then fronting resumes. No wrapper input is involved: the
/// policy says "cooldown clear" and the engine still refuses.
#[test]
fn fd3_saturated_move_pauses_fronting_for_150_slots() {
    let mut w = world_saturated(5_000_000);
    let stamped = w.header.current_slot.get();
    let _ = convert(&mut w, policy(10_000));
    assert_eq!(
        snap(&view(&mut w)).fronted,
        0,
        "inside the cooldown: no front"
    );
    idle(&mut w, 148);
    let _ = convert(&mut w, policy(10_000));
    assert_eq!(
        snap(&view(&mut w)).fronted,
        0,
        "slot {} <= stamp {stamped} + 150",
        w.header.current_slot.get()
    );
    idle(&mut w, 4);
    assert!(w.header.current_slot.get() > stamped + 150);
    let r = convert(&mut w, policy(10_000));
    assert_eq!(r, Ok(GAIN), "after the cooldown the front runs");
    assert_eq!(snap(&view(&mut w)).fronted, GAIN);
}

/// The stamp is engine state, per asset, set at the event: a saturated move stamps the moved
/// asset's `last_ramp_slot` to the accrual slot; a non-saturated move does not.
#[test]
fn fd3_engine_stamps_last_ramp_slot_at_saturated_move_only() {
    let w = world_saturated(5_000_000);
    let mut w = w;
    assert_eq!(
        view(&mut w).asset_front_last_ramp_slot(0),
        Ok(2),
        "saturated move at slot 2"
    );
    let mut calm = world_winner_ahead_of_loser(5_000_000); // 150 bps over 2 slots: not saturated
    assert_eq!(view(&mut calm).asset_front_last_ramp_slot(0), Ok(0));
}

/// A bankruptcy event stamps the asset's cooldown at the engine slot of the event, and the stamp
/// stays after the debt is cured (Toly stamps `lastRampSlot` on every bankruptcy shortfall); the
/// gate then refuses fronts until 150 slots after it (see the saturated-move test for the timing).
#[test]
fn fd3_bankruptcy_event_stamps_last_ramp_slot() {
    let (mut w, _gain) = world_bankrupt_loser(20_000_000, 1_100_000, 8);
    assert_eq!(
        view(&mut w).asset_front_last_ramp_slot(0),
        Ok(0),
        "fixture: calm moves"
    );
    let slot = w.header.current_slot.get();
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        refresh(&mut m, &mut w.b); // B's loss exceeds its capital: bankruptcy event
    }
    assert_ne!(w.header.bankruptcy_hlock_active, 0, "fixture: bankruptcy");
    assert_eq!(view(&mut w).asset_front_last_ramp_slot(0), Ok(slot));
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut w.b), 20_000_000)
            .unwrap();
        refresh(&mut m, &mut w.b);
    }
    assert!(w.b.pnl.get() >= 0, "fixture: B paid its debt");
    assert_eq!(
        view(&mut w).asset_front_last_ramp_slot(0),
        Ok(slot),
        "stamp persists after the cure"
    );
}

/// Per asset: a saturated move on asset 1 stamps asset 1 only; asset 0 keeps fronting.
#[test]
fn fd3_cooldown_is_per_asset() {
    let mut cfg = V16Config::public_user_fund_with_market_slots(2, 2, 0, 6_480_000);
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 200;
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 500;
    cfg.max_accrual_dt_slots = 2;
    cfg.min_funding_lifetime_slots = 10_000_000;
    let mut header =
        MarketGroupV16HeaderAccount::new_dynamic(market_id_bytes(), cfg, 2, 0).unwrap();
    let mut markets = (0..2)
        .map(|i| Market::new(i as u64, EngineAssetSlotV16Account::default()))
        .collect::<Vec<_>>();
    for i in 0..2usize {
        header
            .activate_empty_asset_slot_not_atomic(
                i as u32,
                &mut markets[i].engine,
                PRICE,
                (i + 1) as u64,
            )
            .unwrap();
    }
    let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
    m.accrue_asset_to_not_atomic(0, 3, PRICE, 0, true).unwrap();
    m.accrue_asset_to_not_atomic(1, 3, PRICE + PRICE * 150 / 10_000, 0, true)
        .unwrap();
    assert_eq!(
        m.asset_front_last_ramp_slot(1),
        Ok(3),
        "asset 1 saturated move stamped"
    );
    assert_eq!(m.asset_front_last_ramp_slot(0), Ok(0), "asset 0 untouched");
}
