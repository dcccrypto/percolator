//! A1-04 / RC1 (council port74d r1 MED 5): Kani harnesses for the S1(a) kernels.
//! Run: `cargo kani --tests --features fuzz --jobs 1 --harness proof_a104_s1a_`.
#![cfg(kani)]

use percolator::v16::{
    kani_auto_crank_liquidation_slot, kani_auto_crank_liquidation_slot_s1a,
    kani_s1a_closed_leg_own_shortfall, kani_s1a_unilateral_close_admitted,
};
use percolator::{LossProvenanceV16, ADL_ONE, V16_MAX_PORTFOLIO_ASSETS_N as N};

/// Lean 74d0e1b `require (mode == 1 || shortfall > 0)` plus this engine's departures S1a-2 (inside
/// an ADL episode) and S1a-3 (full drain), spec 11.2: a unilateral close is admitted exactly when
/// it is bankrupt, empty, inside an ADL episode (either `A` below unit), or drains the opposite
/// side. Lean alone would admit only the bankrupt case (RC14 8: the old name said "exactly the lean
/// rule"). In particular a solvent partial close at unit `A` is refused,
/// so no admitted solvent close can leave `0 < opp OI` with the opposite side's `A` cut.
#[kani::proof]
fn proof_a104_s1a_admission_is_the_lean_rule_plus_departures_s1a_2_and_3() {
    let bankrupt: bool = kani::any();
    let a_long: u128 = kani::any();
    let a_short: u128 = kani::any();
    let opp: u128 = kani::any();
    let q: u128 = kani::any();
    let admitted = kani_s1a_unilateral_close_admitted(bankrupt, a_long, a_short, opp, q);
    let at_unit = a_long == ADL_ONE && a_short == ADL_ONE;
    assert_eq!(admitted, bankrupt || q == 0 || !at_unit || q >= opp);
    if !bankrupt && at_unit && q > 0 && q < opp {
        assert!(!admitted, "solvent partial close at unit A must be refused");
    }
    kani::cover!(
        admitted && !bankrupt && at_unit && q >= opp && q > 0,
        "full drain admitted"
    );
    kani::cover!(!admitted, "a refusal is reachable");
    kani::cover!(
        admitted && bankrupt && at_unit && q > 0 && q < opp,
        "bankruptcy ADL admitted"
    );
}

/// RC1 HIGH 2: the S1(a) `bankrupt` input is per leg. It is true only when the account is short
/// after principal AND the loss on record is the closed leg's own domain (for an unlocked,
/// single-leg-history account an untagged record also counts as its own); a record naming another
/// domain, a locked unattributable record, or no shortfall never makes the closed leg bankrupt.
#[kani::proof]
fn proof_a104_s1a_own_shortfall_is_per_leg() {
    let locked: bool = kani::any();
    let pnl: i128 = kani::any();
    let capital: u128 = kani::any();
    let closed: usize = kani::any();
    let other: usize = kani::any();
    let tag: u8 = kani::any();
    let prov = match tag % 3 {
        0 => LossProvenanceV16::None,
        1 => LossProvenanceV16::Unattributable,
        _ => LossProvenanceV16::Domain(other),
    };
    let short = kani_s1a_closed_leg_own_shortfall(locked, pnl, capital, prov, closed);
    let underwater = pnl < 0 && pnl.unsigned_abs() > capital;
    let own = prov == LossProvenanceV16::Domain(closed)
        || (!locked && !matches!(prov, LossProvenanceV16::Domain(_)));
    assert_eq!(short, underwater && own);
    if let LossProvenanceV16::Domain(d) = prov {
        if d != closed {
            assert!(
                !short,
                "another domain's loss is never this leg's shortfall"
            );
        }
    }
    if locked && prov != LossProvenanceV16::Domain(closed) {
        assert!(!short, "locked: only the closed leg's own recorded domain");
    }
    kani::cover!(short && locked, "locked own shortfall reachable");
    kani::cover!(
        short && !locked && prov == LossProvenanceV16::Unattributable,
        "unlocked untagged"
    );
    kani::cover!(
        !short && underwater && other != closed && prov == LossProvenanceV16::Domain(other),
        "short account, other domain: not bankrupt for this leg"
    );
}

/// RC1 HIGH 2: the crank's leg selector. Total as before (`Some` iff some leg is liquidatable,
/// always a liquidatable leg). When some unblocked liquidatable leg is S1(a)-admissible, it picks
/// one of those; otherwise it is exactly the previous selector.
#[kani::proof]
#[kani::unwind(18)]
#[kani::solver(cadical)]
fn proof_a104_s1a_liquidation_slot_prefers_admissible_and_is_total() {
    let adm: [bool; N] = kani::any();
    let unblocked: [bool; N] = kani::any();
    let liquidatable: [bool; N] = kani::any();
    let r = kani_auto_crank_liquidation_slot_s1a(adm, unblocked, liquidatable, [None; N]);
    let mut any_liq = false;
    let mut any_pref = false;
    let mut i = 0usize;
    while i < N {
        any_liq |= liquidatable[i];
        any_pref |= adm[i] && unblocked[i] && liquidatable[i];
        i += 1;
    }
    assert_eq!(r.is_some(), any_liq);
    if let Some(s) = r {
        assert!(s < N && liquidatable[s]);
        if any_pref {
            assert!(adm[s] && unblocked[s]);
        }
    }
    if !any_pref {
        assert_eq!(
            r,
            kani_auto_crank_liquidation_slot(unblocked, liquidatable, [None; N])
        );
    }
    kani::cover!(any_pref && r.is_some(), "admissible leg chosen");
    kani::cover!(
        !any_pref && r.is_some(),
        "fallback to the previous selector"
    );
}
