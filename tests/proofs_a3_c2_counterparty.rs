//! audit3 C2 (Kani): the liquidation's matched close never uses an underwater counterparty.
//!
//! `liquidate_account_inner_not_atomic` keeps the caller-bound counterparty only when
//! `matched_close_counterparty_usable(certified, capital, pnl, fee_credits)` holds; otherwise it
//! falls back to the unilateral close. The matched close reduces the counterparty's leg at the
//! mark with no bankruptcy handling, so a counterparty with equity < 0 must never pass.
//!
//! The oracle below computes `capital + pnl - |fee_credits|` exactly over 129-bit (carry, value)
//! pairs, independently of `account_equity_from_parts`, so a wrong sign, a dropped fee term or a
//! saturating add in the helper is caught. The end-to-end shape is the native regression in
//! tests/audit2_liq_matched_bankrupt_cp.rs.
#![cfg(kani)]

use percolator::kani_matched_close_counterparty_usable as usable;

/// (carry, value) of a + b over u128.
fn add129(a: u128, b: u128) -> (bool, u128) {
    let (v, c) = a.overflowing_add(b);
    (c, v)
}

/// Exact `capital + pnl - |fee_credits| >= 0`, no overflow possible.
fn true_equity_nonnegative(capital: u128, pnl: i128, fee_credits: i128) -> bool {
    let plus = add129(capital, if pnl > 0 { pnl as u128 } else { 0 });
    let minus = add129(
        if pnl < 0 { pnl.unsigned_abs() } else { 0 },
        fee_credits.unsigned_abs(),
    );
    plus >= minus // lexicographic on (carry, value) == numeric order on 129 bits
}

#[kani::proof]
fn proof_a3_c2_matched_close_counterparty_never_underwater() {
    let certified: bool = kani::any();
    let capital: u128 = kani::any();
    let pnl: i128 = kani::any();
    let fee_credits: i128 = kani::any();

    let ok = usable(certified, capital, pnl, fee_credits);

    // Soundness: a usable counterparty is certified and its true equity is >= 0.
    if ok {
        assert!(certified);
        assert!(true_equity_nonnegative(capital, pnl, fee_credits));
    }
    // An uncertified counterparty is never used; an underwater one is never used.
    if !certified || !true_equity_nonnegative(capital, pnl, fee_credits) {
        assert!(!ok);
    }
    // A plainly solvent, certified counterparty with no fee debt is used (no over-refusal of
    // the ordinary matched close the bigtest finding-2 path relies on).
    if certified
        && fee_credits == 0
        && pnl >= 0
        && capital <= i128::MAX as u128
        && (capital as i128).checked_add(pnl).is_some()
    {
        assert!(ok);
    }

    kani::cover!(ok, "a certified solvent counterparty is used");
    kani::cover!(
        certified && !ok && pnl < 0 && capital > 0,
        "a certified but underwater counterparty is skipped"
    );
    kani::cover!(
        certified && !ok && capital > i128::MAX as u128,
        "an uncomputable equity is skipped, not an error"
    );
}
