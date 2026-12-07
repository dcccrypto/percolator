//! v22(d5d3ee7) fronting r2 (seat frr2): one test per production senior-repay call site, so removing
//! the repay at any single site turns a test red (council Prover: mutants M6/M7 survived round 1).
//! Run: cargo test --features fork-facade --test v22_fronting_r2_sites
//! Run: cargo test --features fork-facade --test v22_insurance_fronting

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
        m.accrue_asset_to_not_atomic(0, 2, new_price, 0, true)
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
            slot += 1;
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
        cooldown_clear: true,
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

#[track_caller]
fn trade(
    m: &mut MarketGroupV16ViewMut<'_, u64>,
    long: &mut PortfolioAccountV16Account,
    short: &mut PortfolioAccountV16Account,
    asset_index: usize,
    units: i128,
    price: u64,
) {
    m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
        &mut PortfolioV16ViewMut::new(long),
        &mut PortfolioV16ViewMut::new(short),
        TradeRequestV16 {
            asset_index,
            size_q: units * POS_SCALE as i128,
            exec_price: price,
            fee_bps: 0,
        },
        true,
    )
    .expect("trade");
}

fn move_price(m: &mut MarketGroupV16ViewMut<'_, u64>, asset: usize, slot: u64, price: u64) {
    m.accrue_asset_to_not_atomic(asset, slot, price, 0, true)
        .expect("accrue");
    m.markets[asset].engine.asset.raw_oracle_target_price = V16PodU64::new(price);
}

fn front_convert(
    m: &mut MarketGroupV16ViewMut<'_, u64>,
    acct: &mut PortfolioAccountV16Account,
) -> Result<u128, V16Error> {
    m.convert_released_pnl_to_capital_with_front_not_atomic(
        &mut PortfolioV16ViewMut::new(acct),
        policy(10_000),
    )
}

/// SITE v16.rs `settle_kf_loss_before_support_not_atomic` (Live twin netting transfer, mutant M7).
/// Two long winners A, A2 against two shorts; only B1 pays, so the losers' domain D1 holds 150_000
/// of LOSER-paid backing against 300_000 of claims (rate 1/2). A converts with a front: 75_000 from
/// backing, 75_000 from insurance (F = 75_000). The price reverses; A2 (still long, still holding
/// its 150_000 claim face on D1 = the twin of its new loss domain D0) is refreshed: its loss is
/// netted at par against that face and the 75_000 of loser backing behind it moves to D0. That
/// moved loser money must repay the front first.
#[test]
fn site_twin_netting_transfer_repays_front() {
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
    let mut a = account_fixture(1);
    let mut a2 = account_fixture(2);
    let mut b1 = account_fixture(3);
    let mut b2 = account_fixture(4);
    let mut c = account_fixture(5);
    let new_price = PRICE + PRICE * MOVE_BPS / 10_000;
    let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
    for x in [&mut a, &mut a2, &mut b1, &mut b2, &mut c] {
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(x), DEP)
            .unwrap();
    }
    m.deposit_domain_insurance_not_atomic(W_WINNERS, 5_000_000)
        .unwrap();
    trade(&mut m, &mut a, &mut b1, 0, 10, PRICE);
    trade(&mut m, &mut a2, &mut b2, 0, 10, PRICE);
    move_price(&mut m, 0, 2, new_price);
    refresh(&mut m, &mut a);
    refresh(&mut m, &mut a2);
    refresh(&mut m, &mut b1); // B1 pays 150_000 into D1 (no front yet: plain backing)
    refresh(&mut m, &mut c);
    trade(&mut m, &mut c, &mut a, 0, 10, new_price); // A closes against C
    refresh(&mut m, &mut a);
    assert_eq!(a.pnl.get(), GAIN as i128);
    assert_eq!(front_convert(&mut m, &mut a), Ok(GAIN));
    let f1 = m.market_fronted_insurance_total_atoms().unwrap();
    let i1 = m.header.insurance.get();
    eprintln!("after front: F={f1} I={i1} a2.pnl={}", a2.pnl.get());
    assert!(
        f1 > 0 && f1 < GAIN,
        "fixture: a partial front (rated part from loser backing), F={f1}"
    );
    let d0_backing_before = m.markets[0]
        .engine
        .source_credit_long
        .fresh_reserved_backing_num
        .get();
    // Reverse; only A2 is touched.
    move_price(&mut m, 0, 4, PRICE);
    refresh(&mut m, &mut a2);
    let f2 = m.market_fronted_insurance_total_atoms().unwrap();
    let i2 = m.header.insurance.get();
    let d0_backing_after = m.markets[0]
        .engine
        .source_credit_long
        .fresh_reserved_backing_num
        .get();
    eprintln!(
        "after A2 netting: F={f2} I={i2} a2.pnl={} a2.cap={} d0 backing {} -> {}",
        a2.pnl.get(),
        a2.capital.get(),
        d0_backing_before,
        d0_backing_after
    );
    assert_eq!(
        a2.capital.get(),
        DEP,
        "fixture: the loss was netted against face, not paid from capital"
    );
    assert!(
        f2 < f1,
        "the netted loser backing must repay the front (F {f1} -> {f2})"
    );
    assert_eq!(
        i2 - i1,
        f1 - f2,
        "insurance regains exactly what the front fell by"
    );
    m.validate_shape().unwrap();
}

/// SITE v16.rs `pay_kf_loss_from_free_capital_not_atomic`, Live branch (mutant M6).
/// X is first a long winner with a PARTIALLY backed claim on D1 (shorts Y1 paid, Y2 did not;
/// with A's claim too the rate is 1/4). A is fronted (F on D1). X then flips short and the price
/// rises again: X's loss lands in D1 while X still holds partially backed face on D1 (not the
/// twin of its loss domain), so the whole loss is paid from X's free capital into D1. That loser
/// money must repay the front first.
#[test]
fn site_free_capital_loss_payment_repays_front() {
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
    let mut a = account_fixture(1);
    let mut b = account_fixture(2);
    let mut c = account_fixture(3);
    let mut x = account_fixture(4);
    let mut y1 = account_fixture(5);
    let mut y2 = account_fixture(6);
    let p1 = PRICE + PRICE * MOVE_BPS / 10_000;
    let p2 = p1 + p1 * MOVE_BPS / 10_000;
    let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
    for acct in [&mut a, &mut b, &mut c, &mut x, &mut y1, &mut y2] {
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(acct), DEP)
            .unwrap();
    }
    m.deposit_domain_insurance_not_atomic(W_WINNERS, 5_000_000)
        .unwrap();
    m.deposit_domain_insurance_not_atomic(W_WINNERS ^ 1, 5_000_000)
        .unwrap();
    trade(&mut m, &mut a, &mut b, 0, 10, PRICE);
    trade(&mut m, &mut x, &mut y1, 0, 5, PRICE);
    trade(&mut m, &mut x, &mut y2, 0, 5, PRICE);
    move_price(&mut m, 0, 2, p1);
    refresh(&mut m, &mut a);
    refresh(&mut m, &mut x);
    refresh(&mut m, &mut y1); // 75_000 of loser money behind 300_000 of claims on D1
    refresh(&mut m, &mut c);
    trade(&mut m, &mut c, &mut a, 0, 10, p1); // A closes against C
    refresh(&mut m, &mut a);
    assert_eq!(front_convert(&mut m, &mut a), Ok(GAIN));
    let f1 = m.market_fronted_insurance_total_atoms().unwrap();
    assert!(f1 > 0, "fixture: A fronted");
    // X flips short (sells 20 to C), keeping its partially backed claim face on D1.
    trade(&mut m, &mut c, &mut x, 0, 20, p1);
    assert!(x.pnl.get() > 0, "fixture: X still holds claim face");
    move_price(&mut m, 0, 4, p2);
    let i1 = m.header.insurance.get();
    let x_cap0 = x.capital.get();
    let x_pnl0 = x.pnl.get();
    refresh(&mut m, &mut x); // X (now short) loses into D1
    let f2 = m.market_fronted_insurance_total_atoms().unwrap();
    let i2 = m.header.insurance.get();
    eprintln!(
        "X cap {x_cap0} -> {} pnl {x_pnl0} -> {} ; F {f1} -> {f2} ; I {i1} -> {i2}",
        x.capital.get(),
        x.pnl.get()
    );
    assert!(
        x.capital.get() < x_cap0,
        "fixture: X paid its loss from free capital"
    );
    let paid = x_cap0 - x.capital.get();
    assert_eq!(
        f1 - f2,
        paid.min(f1),
        "X's loser payment repays the front first"
    );
    assert_eq!(i2 - i1, f1 - f2, "insurance regains exactly the repay");
    m.validate_shape().unwrap();
}
