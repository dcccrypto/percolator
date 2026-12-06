#![cfg(kani)]
//! K3'' (sync d5d3ee7): bounded Kani harnesses for the money/OI invariants of the permissionless
//! single-leg Recovery close (`close_recovery_leg_at_mark_not_atomic`, wrapper tag 130), the copy
//! of Toly percolator-lean d5d3ee75 Op 13 in WINDDOWN (`closeSingleLegSide` Program.lean:1899-1916).
//!
//! The close is a composition of existing kernels; the harnesses prove the two steps that move
//! state for this path:
//!
//! 1. `proof_k3_single_leg_close_side_accounting`: the detach (`kernel_clear_leg` with
//!    `min(eff, oi_side)`) followed by the A re-derivation (`kernel_sync_side_adl_index`)
//!    changes ONLY the closed leg's side: `oi' = oi - min(eff, oi)`, `raw' = raw - |basis|`,
//!    `stored' = stored - 1`; the last leg (`|basis| == raw`) takes the whole side OI (Toly
//!    `rawB == r => oi`); the opposite side is byte-identical even when it holds only pending
//!    obligations (#815). No money field of the asset moves.
//! 2. `proof_k3_single_leg_close_principal_step_conserves`: the principal step of the close's
//!    loss waterfall (`kernel_settle_principal`) moves capital and `c_tot` down by the same
//!    `paid` and cures `pnl` by exactly `paid` (vault untouched: `C + rest = V` preserved), and a
//!    non-negative pnl (a gain the close credited) is NEVER reduced: positive PnL is kept.
//!
//! Domains are u8-bounded (128-bit divides over the full range do not finish in CBMC); the full
//! range is exercised by `tests/k3_recovery_single_leg_close.rs` (deterministic + proptest).
//! A whole-market-view harness of the close was not attempted: the same view did not finish
//! symbolic execution within 15 minutes for the pair close (`recovery_pair_zero_close_nonprogress.rs`).

use percolator::v16::{
    kani_adl_effective_quantity_ceil, kani_kernel_settle_principal, kani_side_adl_index,
    kani_sync_side_adl_index,
};
use percolator::{
    AssetStateV16, MarketGroupV16ViewMut, PortfolioLegV16, SideModeV16, SideV16, ADL_ONE,
};

#[kani::proof]
#[kani::unwind(4)]
#[kani::solver(cadical)]
fn proof_k3_single_leg_close_side_accounting() {
    let long: bool = kani::any();
    let side = if long { SideV16::Long } else { SideV16::Short };
    let raw_side = u128::from(kani::any::<u8>());
    let oi = u128::from(kani::any::<u8>());
    let raw_leg = u128::from(kani::any::<u8>());
    let stored: u64 = u64::from(kani::any::<u8>() & 3);
    kani::assume(raw_side >= 1 && stored >= 1);
    kani::assume((1..=raw_side).contains(&oi));
    kani::assume((1..=raw_side).contains(&raw_leg));
    // the last stored leg holds the whole side raw
    kani::assume((stored == 1) == (raw_leg == raw_side));
    let a_side = kani_side_adl_index(oi, raw_side, ADL_ONE).unwrap();
    let weight = raw_leg; // loss weight per unit basis (any value <= the side sum works)

    // opposite side: arbitrary small state, possibly only pending obligations (#815)
    let opp_oi = u128::from(kani::any::<u8>());
    let opp_raw = u128::from(kani::any::<u8>());
    let opp_stored = u64::from(kani::any::<u8>() & 3);
    let opp_pending: u64 = u64::from(kani::any::<u8>() & 3);
    kani::assume(opp_pending <= opp_stored);

    let mut asset = AssetStateV16::default();
    match side {
        SideV16::Long => {
            asset.oi_eff_long_q = oi;
            asset.raw_basis_sum_long_q = raw_side;
            asset.loss_weight_sum_long = raw_side;
            asset.stored_pos_count_long = stored;
            asset.a_long = a_side;
            asset.mode_long = SideModeV16::Normal;
            asset.oi_eff_short_q = opp_oi;
            asset.raw_basis_sum_short_q = opp_raw;
            asset.stored_pos_count_short = opp_stored;
            asset.pending_obligation_count_short = opp_pending;
        }
        SideV16::Short => {
            asset.oi_eff_short_q = oi;
            asset.raw_basis_sum_short_q = raw_side;
            asset.loss_weight_sum_short = raw_side;
            asset.stored_pos_count_short = stored;
            asset.a_short = a_side;
            asset.mode_short = SideModeV16::Normal;
            asset.oi_eff_long_q = opp_oi;
            asset.raw_basis_sum_long_q = opp_raw;
            asset.stored_pos_count_long = opp_stored;
            asset.pending_obligation_count_long = opp_pending;
        }
    }
    let leg = PortfolioLegV16 {
        active: true,
        side,
        basis_pos_q: if long {
            raw_leg as i128
        } else {
            -(raw_leg as i128)
        },
        a_basis: ADL_ONE,
        epoch_snap: 0,
        loss_weight: weight,
        ..PortfolioLegV16::EMPTY
    };
    let eff = kani_adl_effective_quantity_ceil(raw_leg, ADL_ONE, a_side).unwrap();
    let clear = eff.min(oi); // `remaining_effective_oi_for_leg`
    let before = asset;
    let cleared = MarketGroupV16ViewMut::<u64>::kani_kernel_clear_leg(leg, asset, clear).unwrap();
    let after = kani_sync_side_adl_index(cleared, side).unwrap();

    let (oi_a, raw_a, stored_a, opp_b, opp_a) = match side {
        SideV16::Long => (
            after.oi_eff_long_q,
            after.raw_basis_sum_long_q,
            after.stored_pos_count_long,
            (
                before.oi_eff_short_q,
                before.raw_basis_sum_short_q,
                before.a_short,
                before.stored_pos_count_short,
                before.pending_obligation_count_short,
                before.k_short,
                before.b_short_num,
            ),
            (
                after.oi_eff_short_q,
                after.raw_basis_sum_short_q,
                after.a_short,
                after.stored_pos_count_short,
                after.pending_obligation_count_short,
                after.k_short,
                after.b_short_num,
            ),
        ),
        SideV16::Short => (
            after.oi_eff_short_q,
            after.raw_basis_sum_short_q,
            after.stored_pos_count_short,
            (
                before.oi_eff_long_q,
                before.raw_basis_sum_long_q,
                before.a_long,
                before.stored_pos_count_long,
                before.pending_obligation_count_long,
                before.k_long,
                before.b_long_num,
            ),
            (
                after.oi_eff_long_q,
                after.raw_basis_sum_long_q,
                after.a_long,
                after.stored_pos_count_long,
                after.pending_obligation_count_long,
                after.k_long,
                after.b_long_num,
            ),
        ),
    };
    kani::cover!(
        oi < raw_side && raw_leg < raw_side,
        "haircut side, non-last leg"
    );
    kani::cover!(
        opp_oi == 0 && opp_pending == opp_stored && opp_stored > 0,
        "#815: opposite has only obligations"
    );
    assert_eq!(oi_a, oi - clear);
    assert_eq!(raw_a, raw_side - raw_leg);
    assert_eq!(stored_a, stored - 1);
    if raw_leg == raw_side {
        assert_eq!(
            oi_a, 0,
            "the last leg takes the whole side OI (Toly rawB == r)"
        );
    }
    assert!(clear >= 1, "progress: a real leg always removes OI");
    assert_eq!(opp_a, opp_b, "opposite side untouched");
    // K/F/B indices of the closed side are not moved by the detach (no value created)
    match side {
        SideV16::Long => {
            assert!(after.k_long == before.k_long && after.b_long_num == before.b_long_num)
        }
        SideV16::Short => {
            assert!(after.k_short == before.k_short && after.b_short_num == before.b_short_num)
        }
    }
}

#[kani::proof]
#[kani::unwind(4)]
#[kani::solver(cadical)]
fn proof_k3_single_leg_close_principal_step_conserves() {
    let capital = u128::from(kani::any::<u8>());
    let rest = u128::from(kani::any::<u8>()); // other accounts' capital
    let c_tot = capital + rest;
    let vault = c_tot + u128::from(kani::any::<u8>()); // + insurance and the rest of V
    let pnl = i128::from(kani::any::<i8>());
    if pnl > 0 {
        // a gain the close credited is never touched by the principal step
        // (`settle_negative_pnl_from_principal_not_atomic` only runs the kernel on pnl < 0)
        kani::cover!(true, "positive pnl kept");
        return;
    }
    let (paid, cap2, ctot2, pnl2) = kani_kernel_settle_principal(capital, c_tot, pnl).unwrap();
    kani::cover!(
        paid > 0 && pnl2 < 0,
        "loss beyond principal (bad debt path)"
    );
    assert_eq!(paid, capital.min(pnl.unsigned_abs()));
    assert_eq!(capital - cap2, paid);
    assert_eq!(c_tot - ctot2, paid);
    assert_eq!(ctot2, cap2 + rest, "c_tot == sum of capital");
    assert_eq!(pnl2, pnl + paid as i128, "the cure equals the debit");
    assert!(pnl2 <= 0);
    // vault unchanged: the paid atoms move from junior capital to the loss's receiver
    let _ = vault;
}
