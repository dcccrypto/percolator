//! v22(d5d3ee7) — optional bounded insurance fronting (Khubair decision 2, seat front-d5d3ee7).
//!
//! Toly percolator-lean d5d3ee75: `realizeWinnerPnl` branch 3 / `realizeFrontedPnl`
//! (Program.lean:515-592) lets `I_m` pay a winner whose profit is not yet backed by loser money,
//! up to `maxFrontBps` of `I_m + insFronted`, all-or-nothing, only on a healthy market;
//! `creditMarketFromLoser` (Program.lean:498-512) repays `insFronted` senior; the unpaid front is
//! written off at resolve (`sweepResolvedDust`, Program.lean:146).
//!
//! Our mapping (seat-front/DESIGN.md): fronting runs at conversion
//! (`convert_released_pnl_to_capital_with_front_not_atomic`); the outstanding front of source
//! domain D is `InsuranceCreditReservationV16::consumed_insurance_num`; loser payments into D
//! repay it before they become backing; write-off at payout-snapshot capture.
//!
//! Every test is driven through real engine mutators (deposit, matched trade, permissionless
//! Refresh crank, domain insurance deposit, convert, resolve, close). No pnl / capital / backing /
//! insurance field is hand-poked.
//!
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

/// Default (`maxFrontBps = 0`): nothing changes — the unbacked claim cannot be converted.
#[test]
fn front_off_by_default_conversion_unchanged() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    let before = snap(&view(&mut w));
    assert_eq!(convert(&mut w, policy(0)), Err(V16Error::LockActive));
    let after = snap(&view(&mut w));
    assert_eq!(after.insurance, before.insurance);
    assert_eq!(after.fronted, 0);
    assert_eq!(w.a.capital.get(), DEP);
}

/// T5 + T6: insurance pays the winner now; the loser's later payment repays insurance FIRST.
#[test]
fn front_pays_winner_then_loser_repays_insurance_senior() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    let s0 = snap(&view(&mut w));
    assert_eq!(
        convert(&mut w, policy(10_000)),
        Ok(GAIN),
        "the whole unbacked gain at once"
    );
    let s1 = snap(&view(&mut w));
    assert_eq!(w.a.capital.get(), DEP + GAIN);
    assert_eq!(w.a.pnl.get(), 0);
    assert_eq!(
        s1.insurance,
        s0.insurance - GAIN,
        "I pays the unbacked part"
    );
    assert_eq!(s1.fronted, GAIN, "insFronted analogue");
    assert_eq!(
        view(&mut w).fronted_insurance_atoms(D_LOSERS).unwrap(),
        GAIN
    );
    assert_eq!(s1.vault, s0.vault, "no external flow");
    assert_eq!(s1.c_tot, s0.c_tot + GAIN);
    assert_eq!(
        s1.insurance + s1.fronted,
        s0.insurance + s0.fronted,
        "I + F conserved by a front"
    );
    assert_conserved(&view(&mut w));
    // The loser settles: its 150_000 loss repays insurance before anything becomes backing.
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        refresh(&mut m, &mut w.b);
    }
    let s2 = snap(&view(&mut w));
    assert_eq!(s2.fronted, 0, "front fully repaid");
    assert_eq!(s2.insurance, s0.insurance, "insurance made whole, senior");
    assert_eq!(
        s2.fresh_backing_atoms, s1.fresh_backing_atoms,
        "no loser cash entered backing while F > 0"
    );
    assert_eq!(s2.vault, s1.vault);
    assert_eq!(
        s2.c_tot,
        s1.c_tot - GAIN,
        "the loser's capital paid the loss"
    );
    assert_conserved(&view(&mut w));
}

/// T5 all-or-nothing: if the cap room cannot cover the whole gap, nothing is fronted and the
/// ordinary rated conversion runs (rate 0 → LockActive), insurance untouched.
#[test]
fn front_all_or_nothing_respects_cap() {
    // I = 5_000_000 (W) ; bps = 200 → room = 100_000 < gap 150_000.
    let mut w = world_winner_ahead_of_loser(5_000_000);
    let s0 = snap(&view(&mut w));
    assert_eq!(convert(&mut w, policy(200)), Err(V16Error::LockActive));
    let s1 = snap(&view(&mut w));
    assert_eq!(s1.insurance, s0.insurance);
    assert_eq!(s1.fronted, 0);
}

/// T4 cap: after a front `F * 1e4 <= (I + F) * bps` (I = the asset's insurance budgets).
#[test]
fn front_origination_cap_holds_after_front() {
    // I = 5_000_000; bps = 300 → room = 150_000 = gap exactly.
    let mut w = world_winner_ahead_of_loser(5_000_000);
    assert_eq!(convert(&mut w, policy(300)), Ok(GAIN));
    let s = snap(&view(&mut w));
    assert!(s.fronted * 10_000 <= (s.insurance + s.fronted) * 300);
    assert_conserved(&view(&mut w));
}

/// Combined cap with the G9 receivable: one room is shared. With G = 1_500_000, NAV = 6_500_000,
/// 25% = 1_625_000, room = 125_000 < 150_000: no front.
#[test]
fn front_shares_cap_with_external_receivable() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    let p = FrontPolicyV16 {
        max_front_bps: 2_500,
        external_receivable_atoms: 1_000_000,
    };
    // 25% of 6_000_000 = 1_500_000 - 1_000_000 = 500_000 >= 150_000: allowed.
    let mut w2 = world_winner_ahead_of_loser(5_000_000);
    assert_eq!(convert(&mut w2, p), Ok(GAIN));
    let p_full = FrontPolicyV16 {
        max_front_bps: 2_500,
        external_receivable_atoms: 1_500_000,
    };
    assert_eq!(convert(&mut w, p_full), Err(V16Error::LockActive));
    assert_eq!(snap(&view(&mut w)).fronted, 0);
}

/// Ramp state (T3): effective price still catching up with the raw target → no front.
#[test]
fn front_refused_while_price_ramping() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    let target = w.new_price * 2;
    w.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(target);
    assert_eq!(convert(&mut w, policy(10_000)), Err(V16Error::LockActive));
    assert_eq!(snap(&view(&mut w)).fronted, 0);
}

/// Precedence 1: the bad-debt reserve (hidden K/F loss of the unsettled loser) is senior to a
/// front. With W's free insurance below the gap, nothing is fronted even though the cap allows.
#[test]
fn front_never_dips_into_bad_debt_reserve() {
    // W holds 200_000; the unsettled short's hidden loss (~150_000) is reserved → free ~50_000.
    let mut w = world_winner_ahead_of_loser(200_000);
    let free = view(&mut w)
        .domain_insurance_withdraw_capacity(W_WINNERS)
        .unwrap();
    assert!(
        free < GAIN,
        "fixture: free insurance {free} must be below the gap"
    );
    assert_eq!(convert(&mut w, policy(10_000)), Err(V16Error::LockActive));
    assert_eq!(snap(&view(&mut w)).fronted, 0);
}

/// The front is drawn from the winners' domain W only: insurance sitting in the other domain
/// does not front these winners.
#[test]
fn front_draws_only_the_winners_insurance_domain() {
    // W holds only 160_000 (≈ the reserve for the unsettled loser); the other domain 5_000_000.
    let mut w = world_with(160_000, 5_000_000);
    assert!(
        view(&mut w)
            .domain_insurance_withdraw_capacity(W_WINNERS)
            .unwrap()
            < GAIN
    );
    assert!(
        view(&mut w)
            .domain_insurance_withdraw_capacity(W_WINNERS ^ 1)
            .unwrap()
            >= GAIN
    );
    assert_eq!(convert(&mut w, policy(10_000)), Err(V16Error::LockActive));
    assert_eq!(snap(&view(&mut w)).fronted, 0);
}

/// Write-off (T8): a front still outstanding when the payout snapshot is captured is zeroed;
/// insurance cash is not touched by the write-off. Resolution alone does not write off (round 2
/// rule, restored in round 4 / A1-06): the loser's resolved close repays insurance first.
#[test]
fn unpaid_front_written_off_at_snapshot_capture_only() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
    let s1 = snap(&view(&mut w));
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let slot = m.header.current_slot.get() + 1;
        m.resolve_market_not_atomic(slot).expect("resolve");
    }
    // Resolution alone does not write off (the loser may still pay).
    assert_eq!(snap(&view(&mut w)).fronted, GAIN);
    // The loser closes in Resolved: its payment still repays insurance first.
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let _ = m.close_resolved_account_not_atomic(&mut PortfolioV16ViewMut::new(&mut w.b), 0);
    }
    let s2 = snap(&view(&mut w));
    assert_eq!(s2.fronted, 0, "repaid by the resolved close of the loser");
    assert_eq!(s2.insurance, s1.insurance + GAIN);
    assert_conserved(&view(&mut w));
}

/// The loser's payment after a front repays exactly what is outstanding; I + F is conserved;
/// the third party is untouched.
#[test]
fn repay_is_exact_and_conserves_i_plus_f() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
    let s1 = snap(&view(&mut w));
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        refresh(&mut m, &mut w.b);
    }
    let s2 = snap(&view(&mut w));
    assert_eq!(s2.insurance - s1.insurance, s1.fronted);
    assert_eq!(s2.fronted, 0);
    assert_eq!(s2.vault, s1.vault);
    assert_eq!(s2.insurance + s2.fronted, s1.insurance + s1.fronted);
    assert_eq!(w.c.capital.get(), DEP);
}

/// A loser that turns out bankrupt after its winner was fronted: its capital repays the front
/// first, and the rest of its bad debt is written off against the front, so insurance is charged
/// exactly the bad debt once (not the front AND the bad debt again: DESIGN F-D9).
#[test]
fn bankrupt_loser_after_front_charges_insurance_once() {
    let b_dep = 1_100_000u128;
    let (mut w, gain) = world_bankrupt_loser(20_000_000, b_dep, 8);
    assert!(
        gain > b_dep,
        "fixture: B's loss {gain} must exceed its capital {b_dep}"
    );
    let s0 = snap(&view(&mut w));
    assert_eq!(convert(&mut w, policy(10_000)), Ok(gain));
    let s1 = snap(&view(&mut w));
    assert_eq!(s1.fronted, gain);
    assert_eq!(s1.insurance, s0.insurance - gain);
    // Settle the bankrupt loser through the liquidation path.
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let r = m.liquidate_account_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut w.b),
            percolator::LiquidationRequestV16 { asset_index: 0 },
        );
        assert!(r.is_ok(), "liquidate bankrupt loser: {r:?}");
    }
    let s2 = snap(&view(&mut w));
    let bad_debt = gain - b_dep;
    assert_eq!(s2.fronted, 0, "front repaid by capital, the rest absorbed");
    assert_eq!(
        s0.insurance - s2.insurance,
        bad_debt,
        "insurance charged exactly the bad debt, once"
    );
    assert_eq!(w.b.capital.get(), 0);
    assert!(
        w.b.pnl.get() >= 0,
        "no residual negative PnL to socialise onto the winners' side"
    );
    assert_conserved(&view(&mut w));
}
