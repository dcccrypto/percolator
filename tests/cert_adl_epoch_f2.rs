//! sync(1ec11db) F2: a same-slot ADL index change (A or B/K loss booked onto a side) must
//! leave no pre-change health certificate CURRENT for that side's holders (Toly 1ec11db
//! #17-6 cachedIm analogue). Fixture: the adl_insurance_edge / f03 bankrupt world.
#![allow(dead_code)]
//!
//! Severity on base 514e416d (recorded in sync-1ec11db/seat-f2/RESULT.md): a bankrupt close
//! books its residual onto the opposite side's B index with no epoch move, so a holder's
//! pre-booking certificate stays current; a capital debit gated only on that certificate
//! (`charge_account_backing_fee_not_atomic`) then lands on an account whose real equity is
//! already below its requirement.

use percolator::{
    v16_domain_count_for_market_slots, EngineAssetSlotV16Account, LiquidationRequestV16, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PermissionlessCrankActionV16,
    PermissionlessCrankRequestV16, PortfolioAccountV16Account, PortfolioV16ViewMut,
    ProvenanceHeaderV16, ProvenanceHeaderV16Account, TradeRequestV16, V16Config, V16Error,
    V16PodU64,
};
use percolator::{ADL_ONE, POS_SCALE};

// ---------------------------------------------------------------- fixtures --
// fixture copied from tests/f03_regression.rs (itself from v16_spec_tests.rs @ 2c38570a)

fn ids() -> ([u8; 32], [u8; 32], [u8; 32]) {
    ([1; 32], [2; 32], [3; 32])
}

fn funding_market_fixture(init_price: u64) -> (MarketGroupV16HeaderAccount, Vec<Market<u64>>) {
    let (market_id, _, _) = ids();
    let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 9_000;
    let mut header = MarketGroupV16HeaderAccount::new_dynamic(market_id, cfg, 1, 0).unwrap();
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

// ------------------------------------------------------------------ world ---

const PRICE: u64 = 1_000_000;
const MARK: u64 = PRICE + 1_800_000;
const LOT: u128 = 3 * POS_SCALE;

struct World {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    longs: Vec<PortfolioAccountV16Account>,
    short_big: PortfolioAccountV16Account,
    short_thin: PortfolioAccountV16Account,
    outcome: Option<percolator::LiquidationOutcomeV16>,
    vault_before: u128,
}

impl World {
    fn asset(&self) -> percolator::AssetStateV16 {
        self.markets[0].engine.asset.try_to_runtime().unwrap()
    }
    fn hlock(&self) -> u8 {
        self.header.bankruptcy_hlock_active
    }

    /// wrapper tag 5 `PermissionlessCrank`, action 0 -> `PermissionlessCrankActionV16::Refresh`
    /// (`percolator-prog` `handle_permissionless_crank_zero_copy`; the target
    /// portfolio's owner never signs).
    fn crank_refresh(&mut self, account: &mut PortfolioAccountV16Account, now_slot: u64) {
        let mut market = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        let mut v = PortfolioV16ViewMut::new(account);
        market
            .permissionless_crank_not_atomic(
                &mut v,
                PermissionlessCrankRequestV16 {
                    now_slot,
                    asset_index: 0,
                    effective_price: MARK,
                    funding_rate_e9: 0,
                    action: PermissionlessCrankActionV16::Refresh,
                },
            )
            .expect("permissionless Refresh crank must succeed");
    }

    /// wrapper tag 3 `Trade` -> `execute_trade_with_fee_loss_stale_scoped_not_atomic`.
    /// Closes `longs[i]` to flat against the fat short; the engine routes this
    /// through `PositionRouteV16::Clear` -> `clear_leg_at_slot_inner` ->
    /// `V16Core::kernel_clear_leg`.
    fn close_long_to_flat(&mut self, i: usize) -> Result<(), V16Error> {
        let asset = self.asset();
        let leg = self.longs[i].legs[0].try_to_runtime().unwrap();
        let effective = leg.basis_pos_q * (asset.a_long as i128) / (ADL_ONE as i128);
        let mut market = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        let mut lv = PortfolioV16ViewMut::new(&mut self.longs[i]);
        let mut sv = PortfolioV16ViewMut::new(&mut self.short_big);
        market
            .execute_trade_with_fee_loss_stale_scoped_not_atomic(
                &mut lv,
                &mut sv,
                TradeRequestV16 {
                    asset_index: 0,
                    size_q: -effective,
                    exec_price: MARK,
                    fee_bps: 0,
                },
                true,
            )
            .map(|_| ())
    }
}

/// Builds the chain state every step starts from, using only public entries:
///   * five long accounts each carrying `LOT`,
///   * one fat short taking the other side of `longs[0..4]`,
///   * one thin short taking the other side of `longs[4]`,
///   * a price move that puts the thin short under water past its capital,
///   * a PUBLIC permissionless liquidation of the thin short (wrapper tag 5,
///     action `Liquidate`) whose residual is socialized onto the long side.
fn pre_bankrupt_world(ins_d0: u128, ins_d1: u128) -> World {
    pre_bankrupt_world_margin(ins_d0, ins_d1, None)
}

fn pre_bankrupt_world_margin(ins_d0: u128, ins_d1: u128, margin_bps: Option<u64>) -> World {
    let (mut header, mut markets) = funding_market_fixture(PRICE);
    if let Some(bps) = margin_bps {
        header.config.initial_margin_bps = V16PodU64::new(bps);
        header.config.maintenance_margin_bps = V16PodU64::new(bps);
    }
    let mut longs: Vec<PortfolioAccountV16Account> =
        (0..5).map(|i| account_fixture(1, 100 + i as u8)).collect();
    let mut short_big = account_fixture(1, 200);
    let mut short_thin = account_fixture(1, 201);

    {
        let mut market = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        if ins_d0 > 0 {
            market
                .deposit_domain_insurance_not_atomic(0, ins_d0)
                .unwrap();
        }
        if ins_d1 > 0 {
            market
                .deposit_domain_insurance_not_atomic(1, ins_d1)
                .unwrap();
        }
        {
            let mut v = PortfolioV16ViewMut::new(&mut short_big);
            market.deposit_not_atomic(&mut v, 400_000_000).unwrap();
        }
        {
            let mut v = PortfolioV16ViewMut::new(&mut short_thin);
            market.deposit_not_atomic(&mut v, 3_250_000).unwrap();
        }
        for l in longs.iter_mut() {
            let mut v = PortfolioV16ViewMut::new(l);
            market.deposit_not_atomic(&mut v, 100_000_000).unwrap();
        }
        for l in longs.iter_mut().take(4) {
            let mut lv = PortfolioV16ViewMut::new(l);
            let mut sv = PortfolioV16ViewMut::new(&mut short_big);
            market
                .execute_trade_with_fee_loss_stale_scoped_not_atomic(
                    &mut lv,
                    &mut sv,
                    TradeRequestV16 {
                        asset_index: 0,
                        size_q: signed_q(LOT),
                        exec_price: PRICE,
                        fee_bps: 0,
                    },
                    true,
                )
                .unwrap();
        }
        {
            let mut lv = PortfolioV16ViewMut::new(&mut longs[4]);
            let mut sv = PortfolioV16ViewMut::new(&mut short_thin);
            market
                .execute_trade_with_fee_loss_stale_scoped_not_atomic(
                    &mut lv,
                    &mut sv,
                    TradeRequestV16 {
                        asset_index: 0,
                        size_q: signed_q(LOT),
                        exec_price: PRICE,
                        fee_bps: 0,
                    },
                    true,
                )
                .unwrap();
        }
        market
            .accrue_asset_to_not_atomic(0, 2, PRICE + 900_000, 0, true)
            .unwrap();
        market
            .accrue_asset_to_not_atomic(0, 3, MARK, 0, true)
            .unwrap();
        market.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(MARK);
    }

    let vault_before = header.vault.get();
    let outcome = None;
    World {
        header,
        markets,
        longs,
        short_big,
        short_thin,
        outcome,
        vault_before,
    }
}

// --------------------------------------------------------------- helpers --

fn cert_current(w: &World, a: &PortfolioAccountV16Account) -> bool {
    let c = a.health_cert.try_to_runtime().unwrap();
    c.valid
        && c.cert_oracle_epoch == w.header.oracle_epoch.get()
        && c.cert_funding_epoch == w.header.funding_epoch.get()
        && c.cert_risk_epoch == w.header.risk_epoch.get()
        && c.cert_asset_set_epoch == w.header.asset_set_epoch.get()
        && c.active_bitmap_at_cert == a.active_bitmap.map(V16PodU64::get)
}

fn try_refresh(
    w: &mut World,
    a: &mut PortfolioAccountV16Account,
    slot: u64,
) -> Result<(), V16Error> {
    let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    let mut v = PortfolioV16ViewMut::new(a);
    market
        .permissionless_crank_not_atomic(
            &mut v,
            PermissionlessCrankRequestV16 {
                now_slot: slot,
                asset_index: 0,
                effective_price: MARK,
                funding_rate_e9: 0,
                action: PermissionlessCrankActionV16::Refresh,
            },
        )
        .map(|_| ())
}

/// Refreshes every account at the current slot (the thin short too when `thin`), so the
/// market is not loss-stale and new positions can open at the mark.
fn refresh_everyone(w: &mut World, thin: bool) {
    let slot = w.header.current_slot.get();
    for i in 0..5 {
        let mut a = core::mem::take(&mut w.longs[i]);
        try_refresh(w, &mut a, slot).unwrap();
        w.longs[i] = a;
    }
    let mut a = core::mem::take(&mut w.short_big);
    try_refresh(w, &mut a, slot).unwrap();
    w.short_big = a;
    if thin {
        let mut a = core::mem::take(&mut w.short_thin);
        try_refresh(w, &mut a, slot).unwrap();
        w.short_thin = a;
    }
}

/// A long opened at the mark in the bankruptcy slot (zero PnL, so a B loss reaches capital).
fn open_late_long(w: &mut World, deposit: u128, size_q: u128) -> PortfolioAccountV16Account {
    let mut late = account_fixture(1, 150);
    let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    {
        let mut v = PortfolioV16ViewMut::new(&mut late);
        market.deposit_not_atomic(&mut v, deposit).unwrap();
    }
    let mut lv = PortfolioV16ViewMut::new(&mut late);
    let mut sv = PortfolioV16ViewMut::new(&mut w.short_big);
    market
        .execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut lv,
            &mut sv,
            TradeRequestV16 {
                asset_index: 0,
                size_q: signed_q(size_q),
                exec_price: MARK,
                fee_bps: 0,
            },
            true,
        )
        .expect("late long opens at the mark");
    late
}

fn liquidate_thin(w: &mut World) -> percolator::LiquidationOutcomeV16 {
    let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    let mut sv = PortfolioV16ViewMut::new(&mut w.short_thin);
    market
        .liquidate_account_not_atomic(&mut sv, LiquidationRequestV16 { asset_index: 0 })
        .expect("permissionless liquidation of the thin short")
}

/// The certificate a permissionless refresh would write now (on a copy of the world).
fn fresh_cert(w: &World, a: &PortfolioAccountV16Account) -> percolator::HealthCertV16 {
    let (mut h, mut m) = (w.header, w.markets.clone());
    let mut a = *a;
    let slot = h.current_slot.get();
    let mut market = MarketGroupV16ViewMut::new(&mut h, &mut m);
    let mut v = PortfolioV16ViewMut::new(&mut a);
    for _ in 0..64 {
        market
            .permissionless_crank_not_atomic(
                &mut v,
                PermissionlessCrankRequestV16 {
                    now_slot: slot,
                    asset_index: 0,
                    effective_price: MARK,
                    funding_rate_e9: 0,
                    action: PermissionlessCrankActionV16::Refresh,
                },
            )
            .expect("refresh crank");
        if !v.header.legs[0].try_to_runtime().unwrap().b_stale {
            break;
        }
    }
    v.header.health_cert.try_to_runtime().unwrap()
}

const TEN_PCT: u64 = 1_000;
const DEFICIT: u128 = 2_150_000;

// ----------------------------------------------------------------- tests ---

/// Deficit ADL, B only: a final-leg trade close leaves the thin short's residual pending; a
/// long refreshes; in the SAME slot the permissionless auto-crank books the residual onto the
/// long side's B index (A unchanged). The long's pre-booking certificate must not be current.
#[test]
fn f2_same_slot_b_booking_by_auto_crank_invalidates_holder_cert() {
    use percolator::{AutoCrankOutcomeV16, AutoCrankWorkV16, PermissionlessProgressOutcomeV16};
    let mut w = pre_bankrupt_world(0, 0);
    let slot = w.header.current_slot.get();
    {
        let asset = w.asset();
        let leg = w.short_thin.legs[0].try_to_runtime().unwrap();
        let eff = leg.basis_pos_q.unsigned_abs() * asset.a_short / ADL_ONE;
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut lv = PortfolioV16ViewMut::new(&mut w.longs[4]);
        let mut sv = PortfolioV16ViewMut::new(&mut w.short_thin);
        market
            .execute_trade_with_fee_loss_stale_scoped_not_atomic(
                &mut lv,
                &mut sv,
                TradeRequestV16 {
                    asset_index: 0,
                    size_q: -signed_q(eff),
                    exec_price: MARK,
                    fee_bps: 0,
                },
                false,
            )
            .expect("thin short closes to flat");
    }
    let ledger = w.short_thin.close_progress.try_to_runtime().unwrap();
    assert!(ledger.active && ledger.residual_remaining == DEFICIT);
    let mut l0 = core::mem::take(&mut w.longs[0]);
    try_refresh(&mut w, &mut l0, slot).unwrap();
    w.longs[0] = l0;
    assert!(
        cert_current(&w, &w.longs[0]),
        "precondition: holder cert current"
    );
    let (a_before, b_before) = (w.asset().a_long, w.asset().b_long_num);
    let r = {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut sv = PortfolioV16ViewMut::new(&mut w.short_thin);
        market
            .permissionless_auto_crank_not_atomic(
                &mut sv,
                AutoCrankWorkV16 {
                    now_slot: slot,
                    observations: &[],
                    resolved_close_fee_rate_per_slot: 0,
                },
            )
            .unwrap()
    };
    assert!(matches!(
        r.outcome,
        AutoCrankOutcomeV16::Progressed(PermissionlessProgressOutcomeV16::ResidualBooked(_))
    ));
    assert_eq!(w.header.current_slot.get(), slot, "same slot");
    assert_eq!(w.asset().a_long, a_before, "A unchanged: a pure B move");
    assert!(
        w.asset().b_long_num > b_before,
        "B booked onto the long side"
    );
    assert!(
        !cert_current(&w, &w.longs[0]),
        "a pre-booking certificate must not stay current after a same-slot B loss"
    );
}

/// Deficit ADL through liquidation (A and B both move) at 10% margin: the late long's
/// pre-booking certificate must go stale, so a capital debit gated only on it is refused.
/// On base the debit landed and left the account under maintenance (equity 491_667 vs
/// requirement 700_000, liq deficit 208_333) although its real equity (641_667) was already
/// below the 700_000 requirement before the debit.
#[test]
fn f2_same_slot_deficit_liquidation_refuses_stale_cert_capital_debit() {
    let mut w = pre_bankrupt_world_margin(0, 0, Some(TEN_PCT));
    refresh_everyone(&mut w, true);
    let mut late = open_late_long(&mut w, 1_000_000, LOT);
    assert!(cert_current(&w, &late), "precondition");
    let risk_before = w.header.risk_epoch.get();
    let o = liquidate_thin(&mut w);
    assert_eq!(o.residual_booked, DEFICIT, "deficit booked to B");
    let fresh = fresh_cert(&w, &late);
    assert!(
        (fresh.certified_equity as u128) < fresh.certified_initial_req,
        "the B loss put the late long below its requirement: {fresh:?}"
    );
    assert!(
        w.header.risk_epoch.get() > risk_before,
        "risk epoch advanced"
    );
    assert!(!cert_current(&w, &late), "pre-booking cert must be stale");
    let cap_before = late.capital.get();
    let r = {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut v = PortfolioV16ViewMut::new(&mut late);
        market.charge_account_backing_fee_not_atomic(&mut v, 0, 0, 0, 150_000)
    };
    assert_eq!(r, Err(V16Error::Stale), "debit on a stale cert refused");
    assert_eq!(late.capital.get(), cap_before);
}

/// Quantity ADL only (fully insured bankruptcy: A falls, B untouched): Toly 1ec11db
/// `verifyLegFreshAgainstMkt` requires the cached margin to EQUAL the one at the live A, so
/// an A decrease invalidates as well (a pre-change cert overstates the requirement; it is
/// conservative, but no longer the account's state).
#[test]
fn f2_same_slot_a_decrease_invalidates_other_holders_cert() {
    let mut w = pre_bankrupt_world_margin(100_000_000, 100_000_000, Some(TEN_PCT));
    refresh_everyone(&mut w, true);
    let late = open_late_long(&mut w, 1_000_000, LOT);
    assert!(cert_current(&w, &late));
    let (a_before, b_before) = (w.asset().a_long, w.asset().b_long_num);
    let o = liquidate_thin(&mut w);
    assert_eq!(o.residual_booked, 0, "fully insured");
    assert!(w.asset().a_long < a_before, "A_long fell");
    assert_eq!(w.asset().b_long_num, b_before, "B untouched");
    assert!(
        !cert_current(&w, &late),
        "pre-ADL cert must not stay current"
    );
}

/// No over-invalidation: a same-slot action that moves neither A nor B of the holder's side
/// (another account's deposit) keeps the holder's certificate current.
#[test]
fn f2_unrelated_same_slot_action_keeps_cert_current() {
    let mut w = pre_bankrupt_world_margin(0, 0, Some(TEN_PCT));
    refresh_everyone(&mut w, true);
    let late = open_late_long(&mut w, 1_000_000, LOT);
    let (a, b, re) = (
        w.asset().a_long,
        w.asset().b_long_num,
        w.header.risk_epoch.get(),
    );
    {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut v = PortfolioV16ViewMut::new(&mut w.longs[1]);
        market.deposit_not_atomic(&mut v, 5_000_000).unwrap();
    }
    assert_eq!((w.asset().a_long, w.asset().b_long_num), (a, b));
    assert_eq!(w.header.risk_epoch.get(), re);
    assert!(cert_current(&w, &late));
}

mod f2_prop {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 48, .. ProptestConfig::default() })]
        /// Invariant: any same-slot change of a side's A or B index leaves no certificate
        /// held by a non-acting holder of that side current.
        #[test]
        fn f2_any_a_or_b_change_invalidates_side_certs(
            margin_bps in proptest::sample::select(vec![500u64, 1_000, 2_500, 5_000, 10_000]),
            ins in proptest::sample::select(vec![0u128, 1, DEFICIT / 2, DEFICIT - 1, DEFICIT, 50_000_000]),
            late_lots in 1u128..=3,
        ) {
            let mut w = pre_bankrupt_world_margin(ins, 0, Some(margin_bps));
            refresh_everyone(&mut w, true);
            let size = late_lots * LOT;
            let im = size * u128::from(MARK) / POS_SCALE * u128::from(margin_bps) / 10_000;
            let late = open_late_long(&mut w, im + 1_000_000, size);
            prop_assert!(cert_current(&w, &late));
            let (a, b) = (w.asset().a_long, w.asset().b_long_num);
            let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
            let mut sv = PortfolioV16ViewMut::new(&mut w.short_thin);
            let r = market.liquidate_account_not_atomic(&mut sv, LiquidationRequestV16 { asset_index: 0 });
            drop(market);
            prop_assume!(r.is_ok());
            let moved = w.asset().a_long != a || w.asset().b_long_num != b;
            prop_assert!(moved, "the bankrupt close moves the long side's A or B");
            prop_assert!(!cert_current(&w, &late),
                "cert current after a same-slot A/B change (ins {}, margin {})", ins, margin_bps);
        }
    }
}
