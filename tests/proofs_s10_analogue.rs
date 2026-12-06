#![cfg(kani)]
//! S10 analogue (PLAN-delta-a29033c §3 T2), bounded Kani harness: with the side index derived
//! from the side totals, no current-epoch leg is at effective 0 while its side has effective
//! OI, no leg exceeds the side's OI, and the side's last leg equals the side's OI.
//! Domain bounded to u8-sized totals (128-bit divides over the full range do not finish in
//! CBMC); the full range is property-tested in `tests/s10_analogue_no_zero_effective_leg.rs`.

use percolator::v16::{kani_adl_effective_quantity_ceil, kani_side_adl_index};
use percolator::ADL_ONE;

#[kani::proof]
#[kani::unwind(4)]
#[kani::solver(cadical)]
fn proof_s10_analogue_no_zero_effective_leg_while_side_oi_positive() {
    let raw_side = u128::from(kani::any::<u8>());
    let oi = u128::from(kani::any::<u8>());
    let raw_leg = u128::from(kani::any::<u8>());
    kani::assume(raw_side >= 1);
    kani::assume((1..=raw_side).contains(&oi));
    kani::assume((1..=raw_side).contains(&raw_leg));
    let a = kani_side_adl_index(oi, raw_side, ADL_ONE).unwrap();
    let eff = kani_adl_effective_quantity_ceil(raw_leg, ADL_ONE, a).unwrap();
    kani::cover!(oi < raw_side && raw_leg < raw_side, "haircut side, non-last leg");
    kani::cover!(eff == 1 && oi > 1, "smallest leg survives at 1");
    assert!(eff >= 1);
    assert!(eff <= oi);
    if raw_leg == raw_side {
        assert!(eff == oi);
    }
}
