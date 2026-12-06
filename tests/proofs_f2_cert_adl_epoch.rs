#![cfg(kani)]

//! sync(1ec11db) F2 Kani proofs: a change of a side's ADL indices (A, or the B loss index a
//! deficit is booked on) leaves no health certificate issued before it current (Toly 1ec11db
//! #17-6 cachedIm analogue: `verifyLegFreshAgainstMkt` requires `entryK == kSide` and the
//! cached margin at the live A). Kept out of `proofs_v16.rs` so the adopted harness file
//! stays untouched.

use percolator::v16::{
    kani_adl_index_change_invalidates_certs, kani_cert_is_current, EngineAssetSlotV16Account,
    HealthCertV16, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, SideV16, V16Config,
    V16_ACTIVE_BITMAP_WORDS,
};
use percolator::{AssetStateV16Account, ADL_ONE, POS_SCALE, SOCIAL_LOSS_DEN};

fn one_market() -> (MarketGroupV16HeaderAccount, [Market<u64>; 1]) {
    let cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
    let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0).unwrap();
    let mut markets = [Market::new(0u64, EngineAssetSlotV16Account::default())];
    {
        let mut view = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        view.activate_empty_market_not_atomic(0, 100, 1).unwrap();
    }
    (header, markets)
}

fn any_cert() -> HealthCertV16 {
    HealthCertV16 {
        certified_equity: kani::any(),
        certified_initial_req: kani::any(),
        certified_maintenance_req: kani::any(),
        certified_liq_deficit: kani::any(),
        certified_worst_case_loss: kani::any(),
        cert_oracle_epoch: kani::any(),
        cert_funding_epoch: kani::any(),
        cert_risk_epoch: kani::any(),
        cert_asset_set_epoch: kani::any(),
        active_bitmap_at_cert: kani::any(),
        valid: kani::any(),
    }
}

/// Any A change on a side that holds raw basis beyond the acting leg advances the risk epoch,
/// and then no certificate that was current before is current; an unchanged A never does
/// (no over-invalidation). Both directions of the change are covered.
#[kani::proof]
#[kani::solver(cadical)]
fn proof_f2_any_a_change_invalidates_prior_certificates() {
    let a_before: u128 = kani::any();
    let a_after: u128 = kani::any();
    let raw_basis_sum_q: u128 = kani::any();
    let acting_raw_after_q: u128 = kani::any();
    kani::assume(acting_raw_after_q <= raw_basis_sum_q);
    let bump = kani_adl_index_change_invalidates_certs(
        a_before,
        a_after,
        raw_basis_sum_q,
        acting_raw_after_q,
    );
    if a_before != a_after && raw_basis_sum_q > acting_raw_after_q {
        assert!(bump);
    }
    if a_before == a_after {
        assert!(!bump);
    }

    let cert = any_cert();
    let (oe, fe, re, ae): (u64, u64, u64, u64) =
        (kani::any(), kani::any(), kani::any(), kani::any());
    kani::assume(re < u64::MAX);
    let bitmap: [u64; V16_ACTIVE_BITMAP_WORDS] = kani::any();
    let risk_after = if bump { re + 1 } else { re };
    kani::assume(kani_cert_is_current(cert, oe, fe, re, ae, bitmap));
    if bump {
        assert!(!kani_cert_is_current(cert, oe, fe, risk_after, ae, bitmap));
    }
    kani::cover!(bump && a_after < a_before, "an A decrease invalidates");
    kani::cover!(bump && a_after > a_before, "an A increase invalidates");
}

/// A live deficit booking onto the loss side's B index advances the risk epoch exactly when
/// it moves B, so a certificate current before the booking is not current after it.
#[kani::proof]
#[kani::unwind(48)]
#[kani::solver(cadical)]
fn proof_f2_b_booking_invalidates_prior_certificates() {
    let residual_raw: u8 = kani::any();
    kani::assume(residual_raw > 0);
    let residual = residual_raw as u128;
    let (mut header, mut markets) = one_market();
    let mut asset = markets[0].engine.asset.try_to_runtime().unwrap();
    asset.oi_eff_long_q = POS_SCALE;
    asset.oi_eff_short_q = POS_SCALE;
    asset.stored_pos_count_long = 1;
    asset.stored_pos_count_short = 1;
    asset.loss_weight_sum_long = SOCIAL_LOSS_DEN;
    asset.raw_basis_sum_long_q = POS_SCALE;
    asset.loss_weight_sum_short = SOCIAL_LOSS_DEN;
    asset.raw_basis_sum_short_q = POS_SCALE;
    markets[0].engine.asset = AssetStateV16Account::from_runtime(&asset);
    let b_before = asset.b_short_num;
    let risk_before = header.risk_epoch.get();

    let cert = any_cert();
    let (oe, fe, ae) = (
        header.oracle_epoch.get(),
        header.funding_epoch.get(),
        header.asset_set_epoch.get(),
    );
    let bitmap: [u64; V16_ACTIVE_BITMAP_WORDS] = kani::any();
    kani::assume(kani_cert_is_current(cert, oe, fe, risk_before, ae, bitmap));

    let mut market = MarketGroupV16ViewMut::new(&mut header, &mut markets);
    let outcome = market
        .kani_book_bankruptcy_residual_chunk_internal(0, SideV16::Long, residual)
        .unwrap();
    let b_after = market.markets[0]
        .engine
        .asset
        .try_to_runtime()
        .unwrap()
        .b_short_num;
    let risk_after = market.header.risk_epoch.get();

    kani::cover!(outcome.delta_b > 0, "a booking that moves B is reachable");
    assert_eq!(b_after != b_before, outcome.delta_b > 0);
    if b_after != b_before {
        assert_eq!(risk_after, risk_before + 1);
        assert!(!kani_cert_is_current(cert, oe, fe, risk_after, ae, bitmap));
    }
}

/// Council 2026-12-06 F1 (MED): the A harness above checks only the kernel predicate, so a
/// mutant that rewires `sync_side_adl_index` back to the base rise-only rule still verified.
/// This harness drives the PRODUCTION `sync_side_adl_index` (through a `cfg(kani)` shim) on a
/// nondeterministic side, A index, effective OI and raw basis, and checks the header's risk
/// epoch it writes: it advances by exactly one iff the side's A index changed (either
/// direction) and the side holds raw basis beyond the acting leg, and otherwise stays put.
/// After a bump no certificate current before it is current. The rise-only wiring mutant
/// fails the "A decrease" branch.
#[kani::proof]
#[kani::solver(cadical)]
fn proof_f2_wired_sync_side_adl_index_epoch_tracks_any_a_change() {
    let side = if kani::any::<bool>() {
        SideV16::Long
    } else {
        SideV16::Short
    };
    let oi_eff_q = kani::any::<u8>() as u128;
    let raw_basis_sum_q = kani::any::<u8>() as u128;
    let acting_raw_after_q = kani::any::<u8>() as u128;
    let a_before: u128 = kani::any();
    kani::assume(oi_eff_q <= raw_basis_sum_q);
    kani::assume(acting_raw_after_q <= raw_basis_sum_q);
    kani::assume(a_before >= 1 && a_before <= ADL_ONE);

    let (mut header, mut markets) = one_market();
    let mut asset = markets[0].engine.asset.try_to_runtime().unwrap();
    match side {
        SideV16::Long => {
            asset.a_long = a_before;
            asset.oi_eff_long_q = oi_eff_q;
            asset.raw_basis_sum_long_q = raw_basis_sum_q;
        }
        SideV16::Short => {
            asset.a_short = a_before;
            asset.oi_eff_short_q = oi_eff_q;
            asset.raw_basis_sum_short_q = raw_basis_sum_q;
        }
    }
    let risk_before = header.risk_epoch.get();
    let (oe, fe, ae) = (
        header.oracle_epoch.get(),
        header.funding_epoch.get(),
        header.asset_set_epoch.get(),
    );
    let cert = any_cert();
    let bitmap: [u64; V16_ACTIVE_BITMAP_WORDS] = kani::any();
    kani::assume(kani_cert_is_current(cert, oe, fe, risk_before, ae, bitmap));

    let mut market = MarketGroupV16ViewMut::new(&mut header, &mut markets);
    let after = market
        .kani_sync_side_adl_index_wired(asset, side, acting_raw_after_q)
        .unwrap();
    let a_after = match side {
        SideV16::Long => after.a_long,
        SideV16::Short => after.a_short,
    };
    let risk_after = market.header.risk_epoch.get();

    let a_changed = a_after != a_before;
    let others_hold_basis = raw_basis_sum_q > acting_raw_after_q;
    if a_changed && others_hold_basis {
        assert_eq!(risk_after, risk_before + 1);
        assert!(!kani_cert_is_current(cert, oe, fe, risk_after, ae, bitmap));
    } else {
        assert_eq!(risk_after, risk_before);
    }

    kani::cover!(
        a_after < a_before && others_hold_basis,
        "wired: an A decrease with other holders"
    );
    kani::cover!(
        a_after > a_before && others_hold_basis,
        "wired: an A increase with other holders"
    );
    kani::cover!(!a_changed && others_hold_basis, "wired: unchanged A");
    kani::cover!(
        a_changed && !others_hold_basis,
        "wired: A change on a side held only by the acting leg"
    );
}
