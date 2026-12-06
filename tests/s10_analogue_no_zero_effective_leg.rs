//! S10 analogue, kernel half (PLAN-delta-a29033c §3 T2): no current-epoch leg has effective
//! quantity 0 while its side still has effective OI, and a side's last leg carries exactly
//! the side's OI.
//!
//! Upstream percolator-lean 1ec11db sized a leg as `floor(raw * A / ADL_ONE)` from a stored
//! floored A, so after a 3:1 haircut a 3-unit leg showed 0 while its side had 1 open
//! (the S10 wind-down deadlock, fixed upstream in a29033cb). This engine rounds a leg's
//! quantity up (`kernel_adl_effective_quantity_ceil`) and derives A from the side totals
//! (`kernel_side_adl_index`, #449). For every `1 <= raw_leg <= raw_side <= MAX_POSITION_ABS_Q`
//! and `1 <= oi <= raw_side`, with `A = kernel_side_adl_index(oi, raw_side, ADL_ONE)`:
//!
//! - `1 <= ceil(raw_leg * A / ADL_ONE) <= oi`, and
//! - `ceil(raw_side * A / ADL_ONE) == oi` (the side's only / last leg).
//!
//! The system-level version (built with real trades, a bankrupt liquidation and the tag-64
//! loop) is asserted at every step of `tests/s10_analogue_recovery_pair_close.rs`, which runs
//! in the default `cargo test`; this file needs the `fuzz` feature for the kernel hooks,
//! like `tests/adl_side_index_449.rs`. A bounded Kani harness is in
//! `tests/proofs_s10_analogue.rs`.
#![cfg(feature = "fuzz")]

use percolator::{kani_adl_effective_quantity_ceil, kani_side_adl_index};
use percolator::{ADL_ONE, MAX_POSITION_ABS_Q};
use proptest::prelude::*;

fn effective_at_side_index(raw_leg: u128, oi: u128, raw_side: u128) -> (u128, u128) {
    let a = kani_side_adl_index(oi, raw_side, ADL_ONE).unwrap();
    (
        a,
        kani_adl_effective_quantity_ceil(raw_leg, ADL_ONE, a).unwrap(),
    )
}

#[track_caller]
fn check(raw_leg: u128, oi: u128, raw_side: u128) {
    let (a, eff) = effective_at_side_index(raw_leg, oi, raw_side);
    assert!(
        (1..=oi).contains(&eff),
        "dead or oversized leg: raw_leg={raw_leg} oi={oi} raw_side={raw_side} A={a} eff={eff}"
    );
    if raw_leg == raw_side {
        assert_eq!(eff, oi, "last leg != side OI: oi={oi} raw_side={raw_side} A={a}");
    }
}

/// The upstream S10 numbers: shorts 2_997 + 3 at OI 1_000.
#[test]
fn s10_analogue_no_zero_effective_leg_upstream_state() {
    let (a, big) = effective_at_side_index(2_997, 1_000, 3_000);
    assert_eq!(a, 333_333_333_333_333);
    assert_eq!(big, 999);
    let (_, small) = effective_at_side_index(3, 1_000, 3_000);
    assert_eq!(small, 1, "upstream 1ec11db floor gave 0 (dead leg)");
    check(3_000, 1_000, 3_000);
}

/// Every triple on a small domain, exhaustively.
#[test]
fn s10_analogue_no_zero_effective_leg_exhaustive_small() {
    for raw_side in 1u128..=120 {
        for oi in 1..=raw_side {
            for raw_leg in 1..=raw_side {
                check(raw_leg, oi, raw_side);
            }
        }
    }
}

/// Sizes spread over every order of magnitude up to `hi`.
fn magnitude(hi: u128) -> impl Strategy<Value = u128> {
    (1u32..=(128 - hi.leading_zeros()), any::<u128>()).prop_map(move |(bits, x)| {
        let cap = ((1u128 << bits) - 1).min(hi).max(1);
        1 + x % cap
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 20_000, ..ProptestConfig::default() })]

    #[test]
    fn s10_analogue_no_zero_effective_leg_while_side_oi_positive(
        raw_side in magnitude(MAX_POSITION_ABS_Q),
        leg_x in any::<u128>(),
        oi_x in any::<u128>(),
        edge in 0u8..6,
    ) {
        let raw_leg = match edge {
            0 => 1,
            1 => raw_side,
            _ => 1 + leg_x % raw_side,
        };
        let oi = match edge {
            2 => 1,
            3 => raw_side,
            4 => (raw_side / 3).max(1),
            _ => 1 + oi_x % raw_side,
        };
        check(raw_leg, oi, raw_side);
        check(raw_side, oi, raw_side);
    }
}
