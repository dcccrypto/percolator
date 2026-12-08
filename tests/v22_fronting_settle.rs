//! v22(d5d3ee7) fronting round 3 (seat frontes, 2026-12-07): F-D2 IMPLEMENTED — insurance fronts a
//! winner's profit on EVERY certifying settle, open positions included (Toly percolator-lean
//! `settleAndRefreshLeg` -> `realizeWinnerPnl` branch 2 (`R >= P+`: realize from R) / branch 3
//! (`realizeFrontedPnl`: R first, then I up to the cap, all-or-nothing), Program.lean:549-607 @06b4f17).
//! Owner decision 2026-12-07 21:36 London: "stick as close to Toly as possible".
//!
//! The policy is engine state (asset 0's `front_policy_word`s, set by the wrapper at InitMarket), so
//! every settle entry reads it. Every test drives real engine mutators (deposit, matched trade,
//! accrue, refresh, permissionless crank, liquidation, domain insurance deposit, resolve). The only
//! direct pokes are the oracle `raw_oracle_target_price` (the wrapper's oracle write) as in the
//! round-1/2 fronting tests.
//!
//! Run: cargo test --features fork-facade --test v22_fronting_settle

use percolator::{
    EngineAssetSlotV16Account, LiquidationRequestV16, Market, MarketGroupV16HeaderAccount,
    MarketGroupV16ViewMut, PermissionlessCrankActionV16, PermissionlessCrankRequestV16,
    PortfolioAccountV16Account, PortfolioV16ViewMut, ProvenanceHeaderV16,
    ProvenanceHeaderV16Account, RebalanceRequestV16, TradeRequestV16, V16Config, V16PodU64,
};
use percolator::{ADL_ONE, BOUND_SCALE, POS_SCALE};

const PRICE: u64 = 1_000_000;
const MOVE_BPS: u64 = 150; // +1.5%: 10 units long win 150_000, the short loses 150_000.
const DEP: u128 = 10_000_000;
const SIZE: i128 = (10 * POS_SCALE) as i128;
const GAIN: u128 = 150_000;
/// Source domain the SHORT losers pay into (= 2*asset + Short). The long winner's claim is on it.
const D_LOSERS: usize = 1;
/// Winners' insurance domain (= D ^ 1).
const W_WINNERS: usize = 0;
const NEW_PRICE: u64 = PRICE + PRICE * MOVE_BPS / 10_000;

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

struct World {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    /// Long winner (open position kept throughout unless a test closes it).
    a: PortfolioAccountV16Account,
    /// Short loser, never refreshed unless a test does it.
    b: PortfolioAccountV16Account,
    /// Spare counterparty.
    c: PortfolioAccountV16Account,
}

impl World {
    fn m(&mut self) -> MarketGroupV16ViewMut<'_, u64> {
        MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets)
    }
    fn fronted(&mut self) -> u128 {
        self.m().market_fronted_insurance_total_atoms().unwrap()
    }
    fn refresh_a(&mut self) {
        let (h, mk, a) = (&mut self.header, &mut self.markets, &mut self.a);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        let mut budget = percolator::S10_MAX_MOVES_PER_INSTRUCTION;
        m.full_account_refresh_with_s10_budget_not_atomic(
            &mut PortfolioV16ViewMut::new(a),
            &mut budget,
        )
        .expect("refresh A");
    }
    fn refresh_b(&mut self) {
        let (h, mk, b) = (&mut self.header, &mut self.markets, &mut self.b);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        let mut budget = percolator::S10_MAX_MOVES_PER_INSTRUCTION;
        m.full_account_refresh_with_s10_budget_not_atomic(
            &mut PortfolioV16ViewMut::new(b),
            &mut budget,
        )
        .expect("refresh B");
    }
    fn a_leg_active(&self) -> bool {
        self.a.active_bitmap.iter().any(|w| w.get() != 0)
    }
    fn rate_d(&self) -> u128 {
        self.markets[0]
            .engine
            .source_credit_short
            .credit_rate_num
            .get()
    }
}

fn cfg() -> V16Config {
    let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 6_480_000);
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 200;
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 500;
    cfg.max_accrual_dt_slots = 2;
    cfg.min_funding_lifetime_slots = 10_000_000;
    cfg
}

/// A long / B short 10 units at PRICE (A deposits `dep_a`), `ins_w` in the winners' insurance
/// domain, the market created with `bps` (0 = fronting off), price +1.5% and the oracle target at
/// the new price. NOTHING is refreshed after the move: A's gain is unsettled, B has not paid.
fn world(bps: u16, ins_w: u128, dep_a: u128) -> World {
    let mut header =
        MarketGroupV16HeaderAccount::new_dynamic(market_id_bytes(), cfg(), 1, 0).unwrap();
    let mut markets = vec![Market::new(0u64, EngineAssetSlotV16Account::default())];
    header
        .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, PRICE, 1)
        .unwrap();
    let (mut a, mut b, mut c) = (account_fixture(1), account_fixture(2), account_fixture(3));
    {
        let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        if bps != 0 {
            m.set_front_max_bps_not_atomic(bps).expect("InitMarket bps");
        }
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut a), dep_a)
            .unwrap();
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut b), DEP)
            .unwrap();
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut c), DEP)
            .unwrap();
        if ins_w > 0 {
            m.deposit_domain_insurance_not_atomic(W_WINNERS, ins_w)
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
        m.accrue_asset_to_not_atomic(0, 3, NEW_PRICE, 0, true)
            .expect("accrue");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(NEW_PRICE);
    }
    World {
        header,
        markets,
        a,
        b,
        c,
    }
}

/// vault >= senior stack + junior backing, and the engine's own shape check.
fn assert_conserved(w: &mut World) {
    let m = w.m();
    let senior = m.header.c_tot.get()
        + m.header.insurance.get()
        + m.header.backing_provider_earnings_total.get();
    let fresh = m.header.source_fresh_backing_total_num.get() / BOUND_SCALE;
    assert!(
        senior + fresh <= m.header.vault.get(),
        "senior+backing > vault"
    );
    m.validate_shape().unwrap();
}

/// FNV-1a over every byte of the engine state and the three accounts (golden-hash evidence for the
/// bps = 0 identity: the same scenario must hash the same before and after the hook commit).
fn state_hash(w: &World) -> u64 {
    fn eat(h: &mut u64, bytes: &[u8]) {
        for b in bytes {
            *h ^= u64::from(*b);
            *h = h.wrapping_mul(0x100_0000_01b3);
        }
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    eat(&mut h, bytemuck::bytes_of(&w.header));
    for m in &w.markets {
        eat(&mut h, bytemuck::bytes_of(&m.engine));
    }
    for acct in [&w.a, &w.b, &w.c] {
        eat(&mut h, bytemuck::bytes_of(acct));
    }
    h
}

// ---------------------------------------------------------------------------------------------
// Every settle path fronts an OPEN winner
// ---------------------------------------------------------------------------------------------

/// Refresh (tag 5-class settle): A's unbacked 150_000 is fronted into capital while the position
/// stays open; the certificate written by the same settle counts it.
#[test]
fn settle_refresh_fronts_open_winner() {
    let mut w = world(10_000, 5_000_000, DEP);
    let ins0 = w.header.insurance.get();
    w.refresh_a();
    assert!(w.a_leg_active(), "position still open");
    assert_eq!(
        w.a.capital.get(),
        DEP + GAIN,
        "profit realized into capital"
    );
    assert_eq!(w.a.pnl.get(), 0, "no pending claim left");
    assert_eq!(
        w.fronted(),
        GAIN,
        "insurance fronted the whole unbacked gain"
    );
    assert_eq!(w.header.insurance.get(), ins0 - GAIN);
    assert_eq!(w.a.health_cert.valid, 1, "certified in the same settle");
    assert_eq!(w.a.health_cert.certified_equity.get(), (DEP + GAIN) as i128);
    assert_conserved(&mut w);
}

/// Permissionless crank (Refresh action): same front.
#[test]
fn settle_crank_fronts_open_winner() {
    let mut w = world(10_000, 5_000_000, DEP);
    let slot = w.header.current_slot.get();
    {
        let (h, mk, a) = (&mut w.header, &mut w.markets, &mut w.a);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        m.permissionless_crank_not_atomic(
            &mut PortfolioV16ViewMut::new(a),
            PermissionlessCrankRequestV16 {
                now_slot: slot,
                asset_index: 0,
                effective_price: NEW_PRICE,
                funding_rate_e9: 0,
                action: PermissionlessCrankActionV16::Refresh,
            },
        )
        .expect("crank");
    }
    assert!(w.a_leg_active());
    assert_eq!(w.a.capital.get(), DEP + GAIN);
    assert_eq!(w.fronted(), GAIN);
    assert_conserved(&mut w);
}

/// Trade (the position-action settle): A adds 1 unit against C; A's pending gain is fronted by the
/// settle the trade runs first.
#[test]
fn settle_inside_trade_fronts_open_winner() {
    let mut w = world(10_000, 5_000_000, DEP);
    {
        let (h, mk, a, c) = (&mut w.header, &mut w.markets, &mut w.a, &mut w.c);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(a),
            &mut PortfolioV16ViewMut::new(c),
            TradeRequestV16 {
                asset_index: 0,
                size_q: POS_SCALE as i128,
                exec_price: NEW_PRICE,
                fee_bps: 0,
            },
            true,
        )
        .expect("A adds 1 unit");
    }
    assert_eq!(w.fronted(), GAIN, "fronted by the trade's settle");
    assert_eq!(w.a.capital.get(), DEP + GAIN);
    assert_conserved(&mut w);
}

/// Toly branch 2: once the loser has paid (R covers P+), the settle realizes the profit from loser
/// backing alone — no insurance, no front — even with zero insurance.
#[test]
fn settle_realizes_backed_profit_without_insurance() {
    let mut w = world(10_000, 0, DEP);
    w.refresh_b(); // B pays 150_000 into D's backing
    w.refresh_a();
    assert!(w.a_leg_active());
    assert_eq!(w.a.capital.get(), DEP + GAIN, "realized from loser backing");
    assert_eq!(w.a.pnl.get(), 0);
    assert_eq!(w.fronted(), 0, "nothing fronted");
    assert_conserved(&mut w);
}

/// Liquidation path: the liquidation's own settle fronts the pending gain of the leg being kept
/// (account with a winning open leg is refreshed by the liquidation entry). Here A is healthy, so
/// the liquidation refuses after the settle; the front made by that settle is rolled back by the
/// SVM on error — the engine contract is `_not_atomic`, so the test only checks that the settle
/// half of the path is the same hook: a liquidatable account is fronted and then liquidated in
/// `settle_liquidation_after_front_reverses_and_repays`.
#[test]
fn settle_liquidation_after_front_reverses_and_repays() {
    // A deposits 1.1M: 10 units at 1e6 need 1M IM.
    let mut w = world(10_000, 5_000_000, 1_100_000);
    w.refresh_a();
    assert_eq!(w.fronted(), GAIN, "fronted at +1.5%");
    assert_eq!(w.a.capital.get(), 1_100_000 + GAIN);
    // The price falls ~9% in 2%-per-slot steps; A's loss is paid from its (fronted) capital first,
    // which repays the front senior, market-wide (A's loss lands in domain 0, the front is on 1).
    let mut price = NEW_PRICE;
    let mut slot = w.header.current_slot.get();
    for _ in 0..5 {
        slot += 1;
        price -= price * 190 / 10_000;
        let mut m = w.m();
        m.accrue_asset_to_not_atomic(0, slot, price, 0, true)
            .expect("accrue down");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(price);
    }
    w.refresh_a();
    assert_eq!(w.fronted(), 0, "the reversal repaid the front first");
    let liq = {
        let (h, mk, a) = (&mut w.header, &mut w.markets, &mut w.a);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        m.liquidate_account_not_atomic(
            &mut PortfolioV16ViewMut::new(a),
            LiquidationRequestV16 { asset_index: 0 },
        )
    };
    assert!(liq.is_ok(), "liquidation after a front works: {liq:?}");
    assert!(
        liq.unwrap().closed_q > 0,
        "A was liquidatable and was closed"
    );
    assert_eq!(w.fronted(), 0);
    assert_conserved(&mut w);
}

// ---------------------------------------------------------------------------------------------
// Reversal, rate preservation, health
// ---------------------------------------------------------------------------------------------

/// Reversal next tick: the price returns; A's settle pays the 150_000 loss from capital, which
/// repays the front senior (Toly creditMarketFromLoser): F back to 0, insurance back to I0.
#[test]
fn settle_reversal_next_tick_repays_front() {
    let mut w = world(10_000, 5_000_000, DEP);
    let ins0 = w.header.insurance.get();
    w.refresh_a();
    assert_eq!(w.fronted(), GAIN);
    {
        let mut m = w.m();
        m.accrue_asset_to_not_atomic(0, 5, PRICE, 0, true)
            .expect("accrue back");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(PRICE);
    }
    w.refresh_a();
    assert_eq!(w.fronted(), 0, "repaid by A's own reversal loss");
    assert_eq!(w.header.insurance.get(), ins0, "insurance whole again");
    assert_eq!(w.a.capital.get(), DEP);
    w.refresh_b(); // B: net zero over the round trip
    assert_eq!(w.fronted(), 0);
    assert_conserved(&mut w);
}

/// The loser pays after the front: its payment repays insurance first (not D's backing).
#[test]
fn settle_loser_payment_repays_front_first() {
    let mut w = world(10_000, 5_000_000, DEP);
    let ins0 = w.header.insurance.get();
    w.refresh_a();
    assert_eq!(w.fronted(), GAIN);
    w.refresh_b();
    assert_eq!(w.fronted(), 0, "B's loss repaid the front");
    assert_eq!(w.header.insurance.get(), ins0);
    assert_conserved(&mut w);
}

/// Third parties: A2's claim on D stays pending (created while the price was mid-ramp, so the gate
/// was closed for A2's settle). Fronting A afterwards never lowers D's credit rate nor A2's credit.
#[test]
fn settle_front_never_lowers_third_party_rate() {
    // A2: a second long, 10 units against C, opened at PRICE before the move.
    let mut a2 = account_fixture(4);
    let mut header2 =
        MarketGroupV16HeaderAccount::new_dynamic(market_id_bytes(), cfg(), 1, 0).unwrap();
    let mut markets2 = vec![Market::new(0u64, EngineAssetSlotV16Account::default())];
    header2
        .activate_empty_asset_slot_not_atomic(0, &mut markets2[0].engine, PRICE, 1)
        .unwrap();
    let (mut a, mut b, mut c) = (account_fixture(1), account_fixture(2), account_fixture(3));
    let mut m = MarketGroupV16ViewMut::new(&mut header2, &mut markets2);
    m.set_front_max_bps_not_atomic(10_000).unwrap();
    for x in [&mut a, &mut b, &mut c, &mut a2] {
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(x), DEP)
            .unwrap();
    }
    m.deposit_domain_insurance_not_atomic(W_WINNERS, 5_000_000)
        .unwrap();
    for (long, short) in [(&mut a, &mut b), (&mut a2, &mut c)] {
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(long),
            &mut PortfolioV16ViewMut::new(short),
            TradeRequestV16 {
                asset_index: 0,
                size_q: SIZE,
                exec_price: PRICE,
                fee_bps: 0,
            },
            true,
        )
        .unwrap();
    }
    m.accrue_asset_to_not_atomic(0, 3, NEW_PRICE, 0, true)
        .unwrap();
    // Mid-ramp: the oracle target is above the effective price, so the gate is closed.
    m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(NEW_PRICE + 20_000);
    let mut budget = percolator::S10_MAX_MOVES_PER_INSTRUCTION;
    m.full_account_refresh_with_s10_budget_not_atomic(
        &mut PortfolioV16ViewMut::new(&mut b),
        &mut budget,
    )
    .unwrap(); // B pays 150_000: D backed for half the claims to come
    let mut budget = percolator::S10_MAX_MOVES_PER_INSTRUCTION;
    m.full_account_refresh_with_s10_budget_not_atomic(
        &mut PortfolioV16ViewMut::new(&mut a2),
        &mut budget,
    )
    .unwrap();
    assert!(
        a2.pnl.get() > 0,
        "fixture: A2's claim is pending (gate closed mid-ramp)"
    );
    let mut budget = percolator::S10_MAX_MOVES_PER_INSTRUCTION;
    m.full_account_refresh_with_s10_budget_not_atomic(
        &mut PortfolioV16ViewMut::new(&mut a),
        &mut budget,
    )
    .unwrap();
    assert!(a.pnl.get() > 0, "fixture: A's claim is pending too");
    assert_eq!(m.market_fronted_insurance_total_atoms().unwrap(), 0);
    let rate_before = m.markets[0]
        .engine
        .source_credit_short
        .credit_rate_num
        .get();
    let face_a2 = a2.source_domains[0].source_claim_bound_num.get();
    let avail_before = m.markets[0]
        .engine
        .backing_short
        .fresh_unliened_backing_num
        .get();
    assert!(
        rate_before < percolator::CREDIT_RATE_SCALE,
        "fixture: D under-backed"
    );
    // The ramp completes: A's next settle is fronted (rated part from backing, rest from I).
    m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(NEW_PRICE);
    let mut budget = percolator::S10_MAX_MOVES_PER_INSTRUCTION;
    m.full_account_refresh_with_s10_budget_not_atomic(
        &mut PortfolioV16ViewMut::new(&mut a),
        &mut budget,
    )
    .unwrap();
    assert_eq!(a.pnl.get(), 0, "A fronted");
    assert!(m.market_fronted_insurance_total_atoms().unwrap() > 0);
    let rate_after = m.markets[0]
        .engine
        .source_credit_short
        .credit_rate_num
        .get();
    let avail_after = m.markets[0]
        .engine
        .backing_short
        .fresh_unliened_backing_num
        .get();
    assert!(
        rate_after >= rate_before,
        "third-party rate lowered: {rate_before} -> {rate_after}"
    );
    assert_eq!(
        a2.source_domains[0].source_claim_bound_num.get(),
        face_a2,
        "A2 untouched"
    );
    // A2's credit (face * rate, capped by available backing) is not lower.
    let credit =
        |rate: u128, avail: u128| (face_a2 * rate / percolator::CREDIT_RATE_SCALE).min(avail);
    assert!(
        credit(rate_after, avail_after) >= credit(rate_before, avail_before),
        "A2's credit fell"
    );
    m.validate_shape().unwrap();
}

/// Post-front health is never worse: same scenario with bps 0 vs 10_000; equity with the front is
/// >= equity without (capital replaces rated claim credit 1:1 at the full rate), requirements equal.
#[test]
fn settle_front_health_no_worse_than_without() {
    let mut off = world(0, 5_000_000, DEP);
    let mut on = world(10_000, 5_000_000, DEP);
    off.refresh_a();
    on.refresh_a();
    let (co, cn) = (off.a.health_cert, on.a.health_cert);
    assert_eq!(
        co.certified_initial_req.get(),
        cn.certified_initial_req.get()
    );
    assert_eq!(
        co.certified_maintenance_req.get(),
        cn.certified_maintenance_req.get()
    );
    assert!(cn.certified_equity.get() >= co.certified_equity.get());
    assert!(cn.certified_liq_deficit.get() <= co.certified_liq_deficit.get());
    assert!(
        cn.certified_equity.get() > co.certified_equity.get(),
        "unbacked claim counted 0 without the front, full with it"
    );
}

// ---------------------------------------------------------------------------------------------
// Gates, all-or-nothing, cap, liens, resolved, bps 0
// ---------------------------------------------------------------------------------------------

/// All-or-nothing (Toly `R + availIns >= P+`): insurance 100_000 < gap 150_000 -> nothing fronted,
/// the claim stays pending (Toly branch 4).
#[test]
fn settle_all_or_nothing_leaves_claim_pending() {
    let mut w = world(10_000, 100_000, DEP);
    w.refresh_a();
    assert_eq!(w.fronted(), 0);
    assert_eq!(w.a.pnl.get(), GAIN as i128, "pending");
    assert_eq!(w.a.capital.get(), DEP);
    assert_conserved(&mut w);
}

/// Cap (T4): bps 1_000 of NAV. NAV 1M -> room 100_000 < 150_000: no front; NAV 2M -> room 200_000.
#[test]
fn settle_cap_bounds_the_front() {
    let mut w = world(1_000, 1_000_000, DEP);
    w.refresh_a();
    assert_eq!(w.fronted(), 0, "room 100_000 < gap");
    let mut w = world(1_000, 2_000_000, DEP);
    w.refresh_a();
    assert_eq!(w.fronted(), GAIN, "room 200_000 >= gap");
    let nav = w.header.insurance.get() + w.fronted();
    assert!(
        w.fronted() * 10_000 <= nav * 1_000,
        "(F) * 1e4 <= NAV * bps"
    );
}

/// Gate: mid-ramp (effective != raw target) -> pending; once the ramp completes, the next settle
/// fronts it (Toly: pending posPnl is realized at the next settle that passes the gate).
#[test]
fn settle_gate_closed_then_open_fronts_at_next_settle() {
    let mut w = world(10_000, 5_000_000, DEP);
    w.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(NEW_PRICE + 20_000);
    w.refresh_a();
    assert_eq!(w.fronted(), 0, "mid-ramp: no front");
    assert_eq!(w.a.pnl.get(), GAIN as i128);
    w.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(NEW_PRICE);
    w.refresh_a();
    assert_eq!(w.fronted(), GAIN, "fronted at the next settle");
    assert_eq!(w.a.pnl.get(), 0);
}

/// Resolved: no NEW front at settle. Round 4 (A1-06): the outstanding front is kept at resolve and
/// the loser's resolved close repays it to insurance first (round 3 wrote it off at resolve and the
/// loser paid the pot).
#[test]
fn settle_after_resolve_never_fronts() {
    let mut w = world(10_000, 5_000_000, DEP);
    w.refresh_a();
    assert_eq!(w.fronted(), GAIN);
    {
        let mut m = w.m();
        let slot = m.header.current_slot.get() + 1;
        m.resolve_market_not_atomic(slot).unwrap();
    }
    assert_eq!(w.fronted(), GAIN, "resolve keeps the front (A1-06)");
    let ins = w.header.insurance.get();
    {
        let (h, mk, b) = (&mut w.header, &mut w.markets, &mut w.b);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        let _ = m.close_resolved_account_not_atomic(&mut PortfolioV16ViewMut::new(b), 0);
    }
    assert_eq!(w.fronted(), 0, "the loser's resolved close repaid it");
    assert_eq!(
        w.header.insurance.get(),
        ins + GAIN,
        "repaid to insurance, not the resolved pot"
    );
    assert_conserved(&mut w);
}

/// Liened face is untouched: a winner's pending, fully backed claim margins a risk-increasing trade,
/// which liens it. (To get a lien on a claim that a fronting market would already have realized,
/// the lien is built while the policy word is still 0 and the policy is set afterwards — an
/// isolation device: in production `max_front_bps` is set once at InitMarket.) The next settle
/// does NOT front (the lien keeps today's path) and the liened face is unchanged.
#[test]
fn settle_liened_face_untouched() {
    let mut w = world(0, 0, 1_010_000);
    w.refresh_b(); // B pays: D fully backed
    w.refresh_a(); // bps 0: claim pending at rate 1
    assert_eq!(w.a.pnl.get(), GAIN as i128, "fixture: pending");
    // A adds 0.5 unit: IM 10.5 * 1.015e6 * 10% = 1_065_750 > capital 1_010_000 -> the claim
    // credit margins the trade -> lien.
    let r = {
        let (h, mk, a, c) = (&mut w.header, &mut w.markets, &mut w.a, &mut w.c);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(a),
            &mut PortfolioV16ViewMut::new(c),
            TradeRequestV16 {
                asset_index: 0,
                size_q: (POS_SCALE / 2) as i128,
                exec_price: NEW_PRICE,
                fee_bps: 0,
            },
            true,
        )
    };
    let liened: u128 =
        w.a.source_domains
            .iter()
            .map(|s| s.source_claim_liened_num.get())
            .sum();
    assert!(
        r.is_ok() && liened != 0,
        "fixture: expected a lien on A's claim ({r:?}, {liened})"
    );
    let faces: Vec<u128> =
        w.a.source_domains
            .iter()
            .map(|s| s.source_claim_bound_num.get())
            .collect();
    w.m().set_front_max_bps_not_atomic(10_000).unwrap();
    w.m()
        .deposit_domain_insurance_not_atomic(W_WINNERS, 5_000_000)
        .unwrap();
    w.refresh_a();
    assert_eq!(w.fronted(), 0, "liened account: no front");
    let liened_after: u128 =
        w.a.source_domains
            .iter()
            .map(|s| s.source_claim_liened_num.get())
            .sum();
    assert_eq!(liened_after, liened, "liened face untouched");
    let faces_after: Vec<u128> =
        w.a.source_domains
            .iter()
            .map(|s| s.source_claim_bound_num.get())
            .collect();
    assert_eq!(faces_after, faces, "claim face untouched");
    assert_conserved(&mut w);
}

/// bps 0 on EVERY settle path (refresh, crank, trade, liquidation attempt): no front, the claim
/// stays pending exactly as before fronting existed, and the state hash is printed for the
/// golden comparison against the pre-hook head (evidence: bps0-golden-*.log).
#[test]
fn settle_bps0_never_fronts_on_any_path() {
    let mut hashes = Vec::new();
    // refresh
    let mut w = world(0, 5_000_000, DEP);
    w.refresh_a();
    assert_eq!(w.fronted(), 0);
    assert_eq!(w.a.pnl.get(), GAIN as i128, "claim pending");
    assert_eq!(w.a.capital.get(), DEP);
    assert_eq!(
        w.markets[0]
            .engine
            .insurance_reservation_long
            .front_policy_word
            .get(),
        0
    );
    assert_eq!(
        w.markets[0]
            .engine
            .insurance_reservation_short
            .front_policy_word
            .get(),
        0
    );
    hashes.push(("refresh", state_hash(&w)));
    // crank
    let mut w = world(0, 5_000_000, DEP);
    let slot = w.header.current_slot.get();
    {
        let (h, mk, a) = (&mut w.header, &mut w.markets, &mut w.a);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        m.permissionless_crank_not_atomic(
            &mut PortfolioV16ViewMut::new(a),
            PermissionlessCrankRequestV16 {
                now_slot: slot,
                asset_index: 0,
                effective_price: NEW_PRICE,
                funding_rate_e9: 0,
                action: PermissionlessCrankActionV16::Refresh,
            },
        )
        .unwrap();
    }
    assert_eq!(w.fronted(), 0);
    assert_eq!(w.a.pnl.get(), GAIN as i128);
    hashes.push(("crank", state_hash(&w)));
    // trade
    let mut w = world(0, 5_000_000, DEP);
    {
        let (h, mk, a, c) = (&mut w.header, &mut w.markets, &mut w.a, &mut w.c);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(a),
            &mut PortfolioV16ViewMut::new(c),
            TradeRequestV16 {
                asset_index: 0,
                size_q: POS_SCALE as i128,
                exec_price: NEW_PRICE,
                fee_bps: 0,
            },
            true,
        )
        .unwrap();
    }
    assert_eq!(w.fronted(), 0);
    assert_eq!(w.a.capital.get(), DEP);
    hashes.push(("trade", state_hash(&w)));
    // liquidation entry on a healthy account (its settle runs, then it refuses or no-ops)
    let mut w = world(0, 5_000_000, DEP);
    let liq = {
        let (h, mk, a) = (&mut w.header, &mut w.markets, &mut w.a);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        m.liquidate_account_not_atomic(
            &mut PortfolioV16ViewMut::new(a),
            LiquidationRequestV16 { asset_index: 0 },
        )
    };
    assert_eq!(w.fronted(), 0);
    hashes.push(("liquidate", state_hash(&w) ^ u64::from(liq.is_ok())));
    for (k, h) in hashes {
        println!("BPS0_GOLDEN {k} {h:016x}");
    }
}

/// The policy is birth-frozen: a second, different bps is refused; > 10_000 is refused.
#[test]
fn settle_policy_is_birth_frozen() {
    let mut w = world(2_500, 0, DEP);
    let mut m = w.m();
    assert_eq!(m.stored_front_policy().max_front_bps, 2_500);
    assert!(
        m.set_front_max_bps_not_atomic(2_500).is_ok(),
        "same value: no-op"
    );
    assert!(m.set_front_max_bps_not_atomic(5_000).is_err());
    let mut w0 = world(0, 0, DEP);
    let mut m0 = w0.m();
    assert!(m0.set_front_max_bps_not_atomic(10_001).is_err());
    assert_eq!(m0.stored_front_policy().max_front_bps, 0);
    // bps 0 markets store no G9 mirror (byte-identical).
    m0.set_front_external_receivable_not_atomic(123).unwrap();
    assert_eq!(m0.stored_front_policy().external_receivable_atoms, 0);
    let _ = D_LOSERS;
}

/// The G9 receivable mirror shares asset 0's cap: I = 2M, G = 1.9M, bps 5_000 -> cap
/// floor(3.9M / 2) = 1.95M, room 1.95M - 1.9M = 50_000 < gap 150_000: no front.
#[test]
fn settle_g9_receivable_shares_the_cap() {
    let mut w = world(5_000, 2_000_000, DEP);
    w.m()
        .set_front_external_receivable_not_atomic(1_900_000)
        .unwrap();
    w.refresh_a();
    assert_eq!(w.fronted(), 0, "(F + G) * 1e4 <= NAV * bps leaves no room");
    let mut w = world(5_000, 2_000_000, DEP);
    w.refresh_a();
    assert_eq!(w.fronted(), GAIN, "without G the same front fits");
}

/// Two consecutive settles never front twice (the claim is gone after the first).
#[test]
fn settle_front_is_idempotent_across_settles() {
    let mut w = world(10_000, 5_000_000, DEP);
    w.refresh_a();
    let s1 = (w.fronted(), w.a.capital.get(), w.header.insurance.get());
    w.refresh_a();
    w.refresh_a();
    assert_eq!(
        (w.fronted(), w.a.capital.get(), w.header.insurance.get()),
        s1
    );
    let _ = w.rate_d();
}

// ---------------------------------------------------------------------------------------------
// Round 4 (council fronting-es-r2 finding 1, clerk HIGH): every-settle fronting must keep working
// after ordinary solvent events that leave `A < ADL_ONE` with both sides Normal (a partial
// liquidation, a 1-unit RebalanceReduce). FAIL-FIRST: RED at 5a79c529 (the `A == ADL_ONE` gate
// term closed fronting AND branch-2 realization for the whole asset). Toly 06b4f17 / 08abab6
// gates on `status == ACTIVE` only.
// ---------------------------------------------------------------------------------------------

fn rebalance(
    w: &mut World,
    which: u8,
    reduce_q: u128,
) -> Result<percolator::RebalanceOutcomeV16, percolator::V16Error> {
    let (h, mk) = (&mut w.header, &mut w.markets);
    let acct = match which {
        0 => &mut w.a,
        1 => &mut w.b,
        _ => &mut w.c,
    };
    let mut m = MarketGroupV16ViewMut::new(h, mk);
    m.rebalance_reduce_position_not_atomic(
        &mut PortfolioV16ViewMut::new(acct),
        RebalanceRequestV16 {
            asset_index: 0,
            reduce_q,
        },
    )
}

/// A 1-unit RebalanceReduce by the short B (solvent; it pays its 150_000 loss on the way) leaves
/// `a_long = 0.9` with both sides Normal and no loss in flight. A second +1.5% move then gives the
/// long A a fresh, unbacked claim; A's next settle must front it.
#[test]
fn r4_front_continues_after_one_unit_reduce() {
    let mut w = world(10_000, 5_000_000, DEP);
    rebalance(&mut w, 1, POS_SCALE).expect("B reduces 1 unit");
    {
        let e = &w.markets[0].engine.asset;
        assert!(
            e.a_long.get() < ADL_ONE,
            "fixture: the reduce left A_long < ADL_ONE"
        );
        assert_eq!(format!("{:?}", e.mode_long), format!("{:?}", e.mode_short));
    }
    w.refresh_a(); // realizes the first, now backed, 150_000
    assert_eq!(w.a.pnl.get(), 0, "first gain realized from B's payment");
    let f0 = w.fronted();
    let price2 = NEW_PRICE + NEW_PRICE * MOVE_BPS / 10_000;
    {
        let mut m = w.m();
        let slot = m.header.current_slot.get() + 2;
        m.accrue_asset_to_not_atomic(0, slot, price2, 0, true)
            .expect("accrue up");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(price2);
    }
    let cap0 = w.a.capital.get();
    w.refresh_a();
    assert!(
        w.markets[0].engine.asset.a_long.get() < ADL_ONE,
        "still A < ADL_ONE when A settles"
    );
    assert!(
        w.fronted() > f0,
        "A's second, unbacked gain must be fronted (A < ADL_ONE, both Normal)"
    );
    assert_eq!(w.a.pnl.get(), 0, "A's claim realized, not left pending");
    assert_eq!(w.a.capital.get(), cap0 + (w.fronted() - f0));
    assert_conserved(&mut w);
}

/// Clerk PoC `zz_clerk_liquidation_leaves_a_index`, assertions inverted: A (thin) is fronted, the
/// price falls ~9%, A repays and is PARTIALLY liquidated (A_short ~0.698, both sides Normal). The
/// short B is now the winner; its settle must realize its claim (branch 2 from A's payments and,
/// for any haircut, branch 3 from insurance) instead of leaving it pending.
#[test]
fn r4_front_continues_after_partial_liquidation() {
    let mut w = world(10_000, 5_000_000, 1_100_000);
    w.refresh_a();
    let mut price = NEW_PRICE;
    let mut slot = w.header.current_slot.get();
    for _ in 0..5 {
        slot += 1;
        price -= price * 190 / 10_000;
        let mut m = w.m();
        m.accrue_asset_to_not_atomic(0, slot, price, 0, true)
            .expect("accrue down");
        m.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(price);
    }
    w.refresh_a();
    let liq = {
        let (h, mk, a) = (&mut w.header, &mut w.markets, &mut w.a);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        m.liquidate_account_not_atomic(
            &mut PortfolioV16ViewMut::new(a),
            LiquidationRequestV16 { asset_index: 0 },
        )
    };
    assert!(liq.is_ok(), "partial liquidation: {liq:?}");
    {
        let e = &w.markets[0].engine.asset;
        assert!(
            e.a_short.get() < ADL_ONE,
            "fixture: partial liquidation left A_short < ADL_ONE"
        );
        assert!(w.a_leg_active(), "fixture: the liquidation was partial");
    }
    let ins_before = w.header.insurance.get();
    let cap_b0 = w.b.capital.get();
    w.refresh_b();
    let b_pnl = w.b.pnl.get();
    assert_eq!(
        b_pnl, 0,
        "B's winning claim must be realized, not left pending (was 778_280 at 5a79c529)"
    );
    assert!(
        w.b.capital.get() > cap_b0,
        "B's capital rose by its realized claim"
    );
    assert!(w.header.insurance.get() <= ins_before);
    assert_conserved(&mut w);
}

/// Still closed while an ADL EPISODE runs: a side in DrainOnly keeps fronting off (written hazard:
/// that side is being wound down and its losers' payments are not settled yet).
#[test]
fn r4_gate_still_closed_while_side_drain_only() {
    let mut w = world(10_000, 5_000_000, DEP);
    // Isolation device: the side mode byte is set directly (1 = DrainOnly, `encode_side_mode`).
    w.markets[0].engine.asset.mode_short = 1;
    w.refresh_a();
    assert_eq!(w.fronted(), 0, "DrainOnly side: no front");
    assert!(w.a.pnl.get() > 0, "claim left pending (Toly branch 4)");
    w.markets[0].engine.asset.mode_short = 0;
    w.refresh_a();
    assert_eq!(w.fronted(), GAIN, "control: Normal again => fronted");
}

/// Council finding 6 (clerk PoC `zz_clerk_rebalance_reduce_settles_and_certifies_without_front`,
/// assertion inverted): RebalanceReduce settles and certifies, so it fronts like every other
/// certifying settle. FAIL-FIRST: RED at 5a79c529 (fronted 0, claim left pending).
#[test]
fn r4_rebalance_reduce_settle_fronts_open_winner() {
    let mut w = world(10_000, 5_000_000, DEP);
    let ins0 = w.header.insurance.get();
    let out = rebalance(&mut w, 0, POS_SCALE).expect("A reduces 1 unit");
    assert_eq!(out.reduced_q, POS_SCALE);
    assert!(w.a_leg_active(), "position still open (reduced by 1 of 10)");
    assert_eq!(w.a.health_cert.valid, 1, "the reduce wrote a certificate");
    assert_eq!(
        w.fronted(),
        GAIN,
        "RebalanceReduce settle fronted the open winner"
    );
    assert_eq!(w.a.pnl.get(), 0);
    assert_eq!(w.a.capital.get(), DEP + GAIN);
    assert_eq!(w.header.insurance.get(), ins0 - GAIN);
    assert_conserved(&mut w);
}

/// bps 0: RebalanceReduce is byte-identical with and without the hook (it is the one new hook site).
#[test]
fn r4_rebalance_reduce_bps0_never_fronts() {
    let mut w = world(0, 5_000_000, DEP);
    let ins0 = w.header.insurance.get();
    rebalance(&mut w, 0, POS_SCALE).expect("A reduces 1 unit");
    assert_eq!(w.fronted(), 0);
    assert_eq!(w.header.insurance.get(), ins0);
    assert!(w.a.pnl.get() > 0, "claim stays pending without fronting");
}
