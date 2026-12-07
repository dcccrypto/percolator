#![cfg(kani)]

//! residual-d5d3ee7 Kani proofs: a single-leg account closed flat by any number of trades ends
//! with an active close-progress ledger or zero pnl, and the trade path never charges a deficit
//! it did not attribute to the closed leg (spec req 5).
//!
//! Wired: the attribution decision is the PRODUCTION `terminal_trade_residual_asset_before_refresh`
//! (through a `cfg(kani)` pass-through) run on a real `PortfolioAccountV16Account`, and every pnl
//! write updates the record through the PRODUCTION `loss_provenance_after_pnl`. The ledger-open
//! gate is `begin_terminal_trade_residual_if_needed`'s condition on the final fill
//! (`attributable == Some(asset) && pnl < 0`, single leg, `current_q != 0`, `next_q == 0`).
//! Bounded: pnl / per-trade pnl moves / capital are i32/u32, asset index < 4, two trades
//! (partial reduce + final close), which is the shape of every k-trade close: only the trade
//! before the final one decides the record the final close reads.
//! Run: `cargo kani --tests --harness proof_residual_`.

use percolator::v16::{
    decode_loss_provenance, encode_loss_provenance, kani_loss_provenance_after_pnl,
    terminal_trade_residual_attributable, LossProvenanceV16, MarketGroupV16ViewMut,
    PortfolioAccountV16Account, PortfolioLegV16, PortfolioLegV16Account, PortfolioV16View, SideV16,
    V16PodI128, V16PodU32, V16PodU64,
};
use percolator::{ADL_ONE, SOCIAL_LOSS_DEN};

fn leg_domain(asset: usize, side: SideV16) -> usize {
    asset * 2 + if side == SideV16::Long { 0 } else { 1 }
}

/// A single-leg account on `asset`/`side` holding `pnl` and loss record `record`.
fn single_leg_account(
    asset: usize,
    side: SideV16,
    pnl: i128,
    record: LossProvenanceV16,
) -> PortfolioAccountV16Account {
    let mut a = PortfolioAccountV16Account::default();
    let leg = PortfolioLegV16 {
        active: true,
        asset_index: asset as u32,
        side,
        // the attribution reads only `active` / `asset_index` / `side`; a zero basis keeps the
        // decoder's loss-weight check out of the wide-math path (a valid active encoding).
        basis_pos_q: 0,
        a_basis: ADL_ONE,
        loss_weight: SOCIAL_LOSS_DEN,
        ..Default::default()
    };
    a.legs[0] = PortfolioLegV16Account::from_runtime(&leg);
    a.active_bitmap[0] = V16PodU64::new(1);
    a.pnl = V16PodI128::new(pnl);
    a.loss_provenance = V16PodU32::new(encode_loss_provenance(record).unwrap());
    a
}

fn attribution(a: &PortfolioAccountV16Account) -> Option<usize> {
    MarketGroupV16ViewMut::<u64>::kani_terminal_trade_residual_asset_before_refresh(
        &PortfolioV16View::new(a),
    )
    .unwrap()
}

/// One trade's refresh: K/F realizes `delta` on the leg (a loss names the leg's domain), then a
/// negative pnl is settled from `capital` (a gain write that names no leg).
fn refresh(
    pnl: i128,
    rec: LossProvenanceV16,
    delta: i128,
    capital: &mut u128,
    dom: usize,
) -> (i128, LossProvenanceV16) {
    let p1 = pnl + delta;
    let r1 = kani_loss_provenance_after_pnl(
        rec,
        pnl,
        p1,
        if delta < 0 { Some(dom) } else { None },
        false,
    );
    if p1 < 0 && *capital > 0 {
        let paid = core::cmp::min(*capital, p1.unsigned_abs());
        *capital -= paid;
        let p2 = p1 + paid as i128;
        return (p2, kani_loss_provenance_after_pnl(r1, p1, p2, None, false));
    }
    (p1, r1)
}

/// The property of the finding: a single-leg account whose recorded losses all came from its one
/// leg (record None at pnl >= 0, or the leg's own domain), reduced by one trade and closed flat by
/// a second, either ends with pnl >= 0 or the final close opens the residual ledger. The base code
/// (attribution refused whenever pnl < 0 before the close's refresh) fails this exactly when the
/// partial reduce realized the deficit.
#[kani::proof]
#[kani::unwind(18)]
#[kani::solver(cadical)]
fn proof_residual_flat_negative_pnl_has_ledger_or_zero() {
    let asset = (kani::any::<u8>() % 4) as usize;
    let side = if kani::any() {
        SideV16::Long
    } else {
        SideV16::Short
    };
    let dom = leg_domain(asset, side);
    let p0 = kani::any::<i32>() as i128;
    let r0 = if p0 < 0 {
        LossProvenanceV16::Domain(dom)
    } else {
        LossProvenanceV16::None
    };
    let mut capital = kani::any::<u32>() as u128;
    let (d1, d2) = (kani::any::<i32>() as i128, kani::any::<i32>() as i128);

    // trade 1: partial reduce (the leg stays open)
    let (p1, r1) = refresh(p0, r0, d1, &mut capital, dom);
    // trade 2: final close; attribution is read BEFORE its refresh
    let attributable = attribution(&single_leg_account(asset, side, p1, r1));
    let (p2, _) = refresh(p1, r1, d2, &mut capital, dom);
    let ledger_opens = attributable == Some(asset) && p2 < 0;

    assert!(
        p2 >= 0 || ledger_opens,
        "flat with negative pnl and no ledger"
    );
    kani::cover!(
        p1 < 0 && ledger_opens,
        "deficit realized by the partial reduce is booked"
    );
    kani::cover!(p1 >= 0 && ledger_opens, "one-trade control shape");
}

/// No misattribution: a deficit on record as realized by ANOTHER domain, or unattributable, is
/// never attributed to the leg the trade closes; a nonnegative account always is (the base rule).
#[kani::proof]
#[kani::unwind(18)]
#[kani::solver(cadical)]
fn proof_residual_trade_never_charges_a_foreign_deficit() {
    let asset = (kani::any::<u8>() % 4) as usize;
    let side = if kani::any() {
        SideV16::Long
    } else {
        SideV16::Short
    };
    let dom = leg_domain(asset, side);
    let pnl = kani::any::<i32>() as i128;
    let raw: u32 = kani::any();
    kani::assume(raw == 0 || raw == u32::MAX || raw <= 9);
    let rec = decode_loss_provenance(raw).unwrap();
    let locked: bool = kani::any();
    let mut acct = single_leg_account(asset, side, pnl, rec);
    acct.liquidation_lock = locked as u8;
    let got = attribution(&acct);
    if pnl >= 0 {
        assert_eq!(got, Some(asset));
    } else if !locked && rec == LossProvenanceV16::Domain(dom) {
        assert_eq!(got, Some(asset));
    } else {
        assert_eq!(
            got, None,
            "foreign or unattributable deficit charged to the closed leg"
        );
    }
    assert_eq!(
        got.is_some(),
        terminal_trade_residual_attributable(locked, pnl, rec, dom)
    );
    kani::cover!(pnl < 0 && got.is_some(), "own-domain deficit attributed");
    kani::cover!(
        pnl < 0 && locked && rec == LossProvenanceV16::Domain(dom),
        "locked own-domain deficit left to b-prime-2"
    );
    kani::cover!(
        pnl < 0 && got.is_none() && matches!(rec, LossProvenanceV16::Domain(_)),
        "foreign domain refused"
    );
}
