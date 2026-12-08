//! v22(d5d3ee7) fronting ROUND 2 (seat frr2, council 2026-12-07 FAIL 5.25): regressions for the two vetoes.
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

// ---------------------------------------------------------------------------------------------
// Round-2 helpers
// ---------------------------------------------------------------------------------------------

/// Closes one resolved account until `Closed` (or an error). Returns the last result.
fn close_until_done(w: &mut World, which: u8) -> Result<(), V16Error> {
    for _ in 0..40 {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let acct = match which {
            0 => &mut w.a,
            1 => &mut w.b,
            _ => &mut w.c,
        };
        match m.close_resolved_account_not_atomic(&mut PortfolioV16ViewMut::new(acct), 0) {
            Ok(percolator::ResolvedCloseOutcomeV16::Closed { .. }) => return Ok(()),
            Ok(_) => continue,
            Err(e) => return Err(e),
        }
    }
    Err(V16Error::LockActive)
}

fn resolve(w: &mut World) {
    let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    let slot = m.header.current_slot.get() + 1;
    m.resolve_market_not_atomic(slot).expect("resolve");
}

/// Closes every account in `order` (several passes, the resolved close can need the counterparty
/// to progress first).
fn close_all(w: &mut World, order: [u8; 3]) {
    for _ in 0..4 {
        for which in order {
            let _ = close_until_done(w, which);
        }
    }
}

fn is_terminal(w: &World) -> bool {
    w.header.mode == 1
        && w.header.c_tot.get() == 0
        && w.header.materialized_portfolio_count.get() == 0
}

/// The engine half of the wrapper's CloseSlab gate (`close_slab_scan_and_check`, v16_program.rs):
/// Resolved, `c_tot == 0`, no materialized portfolio and NO outstanding front. (The later
/// terminal-retirement step needs the domain insurance withdrawn by its authority first, which is
/// independent of fronting and refuses identically without any front.)
fn close_slab_engine_gate_ok(w: &mut World) -> bool {
    is_terminal(w) && snap(&view(w)).fronted == 0
}

// ---------------------------------------------------------------------------------------------
// VETO 1 (Attacker): an unpaid front must not survive a resolved market (terminal F == 0).
// ---------------------------------------------------------------------------------------------

/// Council PoC `zz_attacker_reversal_front_never_repaid_and_never_written_off`, with the
/// assertions inverted to the required behaviour: price reverses before the short loser is
/// settled, the market resolves and every account closes with no positive PnL left. The front
/// must be zero at the terminal state (Toly sweepResolvedDust, Program.lean:145-146) and the
/// wrapper CloseSlab engine gate must be open.
#[test]
fn r2_veto1_reversal_resolve_close_all_front_is_zero_and_slab_closes() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    let s0 = snap(&view(&mut w));
    assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let slot = m.header.current_slot.get() + 2;
        m.accrue_asset_to_not_atomic(0, slot, PRICE, 0, true)
            .expect("accrue back");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(PRICE);
        refresh(&mut m, &mut w.b);
        refresh(&mut m, &mut w.c);
    }
    resolve(&mut w);
    close_all(&mut w, [0, 1, 2]);
    let s2 = snap(&view(&mut w));
    assert!(is_terminal(&w), "every account closed");
    assert_eq!(
        s2.fronted, 0,
        "terminal state must carry no outstanding front"
    );
    assert_conserved(&view(&mut w));
    assert!(close_slab_engine_gate_ok(&mut w), "CloseSlab engine gate");
    let _ = s0;
}

/// Isolates the terminal write-off from any repay: the price reverses and NO account is touched
/// before resolve; the losers' resolved closes then pay. Whatever the order, the terminal state
/// carries F == 0.
#[test]
fn r2_veto1_terminal_front_zero_any_close_order() {
    for order in [[0u8, 1, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let mut w = world_winner_ahead_of_loser(5_000_000);
        assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
        {
            let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
            let slot = m.header.current_slot.get() + 2;
            m.accrue_asset_to_not_atomic(0, slot, PRICE, 0, true)
                .expect("accrue back");
            m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(PRICE);
        }
        resolve(&mut w);
        close_all(&mut w, order);
        assert!(is_terminal(&w), "order {order:?}: every account closed");
        assert_eq!(
            snap(&view(&mut w)).fronted,
            0,
            "order {order:?}: terminal F != 0"
        );
        assert_conserved(&view(&mut w));
        assert!(
            close_slab_engine_gate_ok(&mut w),
            "order {order:?}: CloseSlab engine gate"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// VETO 2 (Risk + Attacker): every loser payment repays the front, market-wide.
// ---------------------------------------------------------------------------------------------

/// Council `risk_r4`: the loser's loss exceeds its capital after the front; it later pays the rest
/// by a fresh deposit (principal settlement on refresh). Insurance must be made whole.
#[test]
fn r2_veto2_principal_settlement_repays_front() {
    let b_dep = 1_100_000u128;
    let (mut w, gain) = world_bankrupt_loser(20_000_000, b_dep, 8);
    let s0 = snap(&view(&mut w));
    assert_eq!(convert(&mut w, policy(10_000)), Ok(gain));
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        refresh(&mut m, &mut w.b);
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut w.b), 20_000_000)
            .unwrap();
        refresh(&mut m, &mut w.b);
    }
    let s3 = snap(&view(&mut w));
    assert_conserved(&view(&mut w));
    assert!(w.b.pnl.get() >= 0, "loser paid everything it owed");
    assert_eq!(
        s3.fronted, 0,
        "front still outstanding after the loser paid in full"
    );
    assert_eq!(
        s3.insurance, s0.insurance,
        "insurance not made whole although loser paid in full"
    );
}

/// Council `risk_r4b`: same, then resolve and close everyone: terminal F == 0, insurance whole.
#[test]
fn r2_veto2_principal_settlement_terminal_state() {
    let b_dep = 1_100_000u128;
    let (mut w, gain) = world_bankrupt_loser(20_000_000, b_dep, 8);
    let s0 = snap(&view(&mut w));
    assert_eq!(convert(&mut w, policy(10_000)), Ok(gain));
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        refresh(&mut m, &mut w.b);
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut w.b), 20_000_000)
            .unwrap();
        refresh(&mut m, &mut w.b);
    }
    resolve(&mut w);
    close_all(&mut w, [1, 2, 0]);
    let s2 = snap(&view(&mut w));
    assert!(is_terminal(&w));
    assert_eq!(s2.fronted, 0, "stale front counter survives terminal state");
    assert_eq!(s2.insurance, s0.insurance);
    assert_conserved(&view(&mut w));
    assert!(close_slab_engine_gate_ok(&mut w), "CloseSlab engine gate");
}

/// Attacker finding: the loser on the OTHER side of the same asset (C, long, loses on the
/// reversal) pays into the other source domain. Toly `creditMarketFromLoser` (Program.lean:
/// 498-512) repays `insFronted` from every loser of the market: insurance must be repaid in Live.
#[test]
fn r2_veto2_opposite_side_loser_repays_front_live() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    let s0 = snap(&view(&mut w));
    assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
    assert_eq!(snap(&view(&mut w)).fronted, GAIN);
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let slot = m.header.current_slot.get() + 2;
        m.accrue_asset_to_not_atomic(0, slot, PRICE, 0, true)
            .expect("accrue back");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(PRICE);
        refresh(&mut m, &mut w.c); // C (long) loses GAIN on the reversal and pays it
    }
    let s1 = snap(&view(&mut w));
    assert_eq!(
        w.c.capital.get(),
        DEP - GAIN,
        "fixture: C paid its reversal loss"
    );
    assert_eq!(
        s1.fronted, 0,
        "opposite-side loser money must repay the asset's front first"
    );
    assert_eq!(
        s1.insurance, s0.insurance,
        "insurance made whole by the opposite-side loser"
    );
    assert_eq!(
        s1.insurance + s1.fronted,
        s0.insurance + s0.fronted,
        "I + F conserved"
    );
    assert_eq!(s1.vault, s0.vault);
    assert_conserved(&view(&mut w));
}

// ---------------------------------------------------------------------------------------------
// Property: terminal F == 0 over a deterministic sweep of fronted histories.
// ---------------------------------------------------------------------------------------------

/// For every combination of insurance size, history (loser pays / price reverses / bankrupt
/// loser tops up / nobody touched) and close order: after resolve and closing every account the
/// market is terminal with F == 0, conservation holds, and the CloseSlab engine gate is open.
#[test]
fn r2_property_terminal_state_has_no_front() {
    let mut cases = 0u32;
    for ins in [1_000_000u128, 5_000_000, 20_000_000] {
        for history in 0u8..4 {
            for order in [[0u8, 1, 2], [1, 0, 2], [2, 1, 0]] {
                let (mut w, gain) = if history == 2 {
                    world_bankrupt_loser(ins.max(20_000_000), 1_100_000, 8)
                } else {
                    (world_winner_ahead_of_loser(ins), GAIN)
                };
                let r = convert(&mut w, policy(10_000));
                assert_eq!(r, Ok(gain), "ins {ins} history {history}");
                {
                    let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
                    match history {
                        0 => refresh(&mut m, &mut w.b),
                        1 => {
                            let slot = m.header.current_slot.get() + 2;
                            m.accrue_asset_to_not_atomic(0, slot, PRICE, 0, true)
                                .unwrap();
                            m.markets[0].engine.asset.raw_oracle_target_price =
                                V16PodU64::new(PRICE);
                        }
                        2 => {
                            refresh(&mut m, &mut w.b);
                            m.deposit_not_atomic(
                                &mut PortfolioV16ViewMut::new(&mut w.b),
                                20_000_000,
                            )
                            .unwrap();
                            refresh(&mut m, &mut w.b);
                        }
                        _ => {}
                    }
                }
                assert_conserved(&view(&mut w));
                resolve(&mut w);
                close_all(&mut w, order);
                assert!(
                    is_terminal(&w),
                    "ins {ins} history {history} order {order:?}: not terminal"
                );
                assert_eq!(
                    snap(&view(&mut w)).fronted,
                    0,
                    "ins {ins} history {history} order {order:?}: terminal F != 0"
                );
                assert_conserved(&view(&mut w));
                assert!(close_slab_engine_gate_ok(&mut w));
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 36);
}

/// Terminal write-off with nothing left to repay: the loser B is bankrupt (its loss exceeds its
/// capital) and is never liquidated in Live; the market resolves and every account closes. B's
/// capital repays part of the front; the remainder has no payer. Every terminal state must still
/// carry F == 0 (Toly sweepResolvedDust) so CloseSlab is not locked forever.
#[test]
fn r2_veto1_bankrupt_loser_unliquidated_terminal_front_written_off() {
    for order in [[1u8, 2, 0], [0, 2, 1], [2, 0, 1]] {
        let b_dep = 1_100_000u128;
        let (mut w, gain) = world_bankrupt_loser(20_000_000, b_dep, 8);
        assert_eq!(convert(&mut w, policy(10_000)), Ok(gain));
        resolve(&mut w);
        close_all(&mut w, order);
        let s = snap(&view(&mut w));
        eprintln!(
            "order {order:?}: s={s:?} b.pnl={} captured={}",
            w.b.pnl.get(),
            w.header.payout_snapshot_captured
        );
        assert!(is_terminal(&w), "order {order:?}: every account closed");
        assert_eq!(s.fronted, 0, "order {order:?}: terminal F != 0");
        assert_conserved(&view(&mut w));
        assert!(close_slab_engine_gate_ok(&mut w));
    }
}

/// Safety net of the terminal write-off itself (kills the "no sweep" mutant). In a single asset
/// every loser payment repays and every bankrupt loser's bad debt is absorbed (F-D9) before the
/// terminal state, so the sweep only bites when a front is orphaned, e.g. a cross-margin bankrupt
/// whose bad debt is charged to ANOTHER asset's insurance. That orphan is injected here on an
/// otherwise real history (the only hand-set field is the front counter): the last resolved close
/// must write it off, and so must the engine's own terminal entry points.
#[test]
fn r2_veto1_orphan_front_written_off_at_terminal_by_last_close() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        refresh(&mut m, &mut w.b); // B pays: the real front is repaid
    }
    assert_eq!(snap(&view(&mut w)).fronted, 0);
    resolve(&mut w);
    let _ = close_until_done(&mut w, 0);
    let _ = close_until_done(&mut w, 1);
    // Orphan front on the short-losers' domain.
    w.markets[0]
        .engine
        .insurance_reservation_short
        .consumed_insurance_num = percolator::V16PodU128::new(12_345 * BOUND_SCALE);
    assert_eq!(snap(&view(&mut w)).fronted, 12_345);
    assert!(!is_terminal(&w), "C still holds capital");
    close_until_done(&mut w, 2).expect("close C");
    assert!(is_terminal(&w));
    assert_eq!(
        snap(&view(&mut w)).fronted,
        0,
        "last close must write the orphan front off"
    );
    assert_conserved(&view(&mut w));
    // The public terminal entry points sweep too (idempotent; no-op when nothing is left).
    w.markets[0]
        .engine
        .insurance_reservation_long
        .consumed_insurance_num = percolator::V16PodU128::new(7 * BOUND_SCALE);
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        assert_eq!(m.sweep_terminal_fronted_insurance_not_atomic(), Ok(7));
        assert_eq!(m.sweep_terminal_fronted_insurance_not_atomic(), Ok(0));
    }
    assert_eq!(snap(&view(&mut w)).fronted, 0);
}

/// The sweep never fires outside the terminal claim-free state: a Live market (or a Resolved one
/// with an account still open) keeps its front so the loser can still repay it. (Round 2 rule,
/// restored in round 4 / A1-06: round 3 wrote the front off at ResolveMarket.)
#[test]
fn r2_sweep_is_noop_before_terminal() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        assert_eq!(m.sweep_terminal_fronted_insurance_not_atomic(), Ok(0));
    }
    assert_eq!(snap(&view(&mut w)).fronted, GAIN, "Live: front kept");
    resolve(&mut w);
    {
        let mut m = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        assert_eq!(m.sweep_terminal_fronted_insurance_not_atomic(), Ok(0));
    }
    assert_eq!(
        snap(&view(&mut w)).fronted,
        GAIN,
        "Resolved with open accounts: front kept"
    );
    let s0 = snap(&view(&mut w));
    let _ = close_until_done(&mut w, 1); // the loser pays on its resolved close: repaid, not written off
    let s1 = snap(&view(&mut w));
    assert_eq!(s1.fronted, 0);
    assert_eq!(
        s1.insurance,
        s0.insurance + GAIN,
        "repaid to insurance, not written off"
    );
}

// ---------------------------------------------------------------------------------------------
// Round 4 (A1-06, findings-vs-v22.md §5; council fronting-es-r2 finding 3): a front repayment
// ranks ahead of the resolved pot for every collectible loser payment, including payments made
// after `resolve_market_not_atomic`. Toly writes `insFronted` off at resolve only because his
// resolve needs `activeLegs == 0` (every loser already repaid); v2.2 resolves with legs open.
// ---------------------------------------------------------------------------------------------

/// FAIL-FIRST (RED at 5a79c529: resolve zeroed F, B's 150_000 went to the resolved pot).
/// Front = GAIN, the SOLVENT loser B is still open at resolve. Resolve, close the loser, close the
/// winner, close C. Insurance must be made whole by B's post-resolve payment, the front is zero
/// at the end, and the resolved pot (vault minus the senior stack) does not grow by the repay.
#[test]
fn pr419_resolve_with_solvent_loser_open_does_not_lose_front() {
    let mut w = world_winner_ahead_of_loser(5_000_000);
    let i0 = snap(&view(&mut w)).insurance;
    assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
    let s_front = snap(&view(&mut w));
    assert_eq!(s_front.fronted, GAIN, "fixture: a front is outstanding");
    assert_eq!(s_front.insurance, i0 - GAIN);
    assert!(w.b.capital.get() > GAIN, "fixture: the loser is solvent");
    resolve(&mut w);
    assert_eq!(
        snap(&view(&mut w)).fronted,
        GAIN,
        "resolve must not write off a front a solvent loser can still repay"
    );
    let pot_before = {
        let s = snap(&view(&mut w));
        s.vault - s.c_tot - s.insurance
    };
    close_until_done(&mut w, 1).expect("close the loser B");
    let s_b = snap(&view(&mut w));
    assert_eq!(s_b.fronted, 0, "B's payment repaid the front");
    assert_eq!(
        s_b.insurance, i0,
        "insurance made whole by the post-resolve loser payment"
    );
    let pot_after = s_b.vault - s_b.c_tot - s_b.insurance;
    // pot = vault - c_tot - insurance. B's close debits its capital (c_tot) by the loss plus its
    // payout and the vault by the payout; the loss lands in insurance, so the pot is unchanged.
    // Had it gone to the pot (5a79c529), the pot would have grown by GAIN.
    assert!(
        pot_after <= pot_before,
        "the resolved pot must not grow by the repay: pot {pot_before} -> {pot_after}"
    );
    close_all(&mut w, [0, 2, 1]);
    let s_end = snap(&view(&mut w));
    assert!(is_terminal(&w), "every account closed");
    assert_eq!(s_end.fronted, 0);
    assert!(
        s_end.insurance >= i0,
        "insurance {} below I0 {i0} at the terminal state",
        s_end.insurance
    );
    assert_conserved(&view(&mut w));
    assert!(close_slab_engine_gate_ok(&mut w));
}

/// Companion: with the payout snapshot captured, no front is left (the write-off point is the
/// snapshot: every loser has paid or been charged by then), for every close order.
#[test]
fn pr419_payout_snapshot_implies_no_front_any_order() {
    for order in [[1u8, 0, 2], [0, 1, 2], [2, 0, 1], [0, 2, 1]] {
        let mut w = world_winner_ahead_of_loser(5_000_000);
        let i0 = snap(&view(&mut w)).insurance;
        assert_eq!(convert(&mut w, policy(10_000)), Ok(GAIN));
        resolve(&mut w);
        for which in order {
            let _ = close_until_done(&mut w, which);
            if w.header.payout_snapshot_captured != 0 {
                assert_eq!(
                    snap(&view(&mut w)).fronted,
                    0,
                    "order {order:?}: snapshot => F == 0"
                );
            }
        }
        close_all(&mut w, order);
        let s = snap(&view(&mut w));
        assert!(is_terminal(&w), "order {order:?}");
        assert_eq!(s.fronted, 0, "order {order:?}");
        assert!(
            s.insurance >= i0,
            "order {order:?}: solvent loser repaid: {} < {i0}",
            s.insurance
        );
        assert_conserved(&view(&mut w));
    }
}
