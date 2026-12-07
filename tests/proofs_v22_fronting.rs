//! v22(d5d3ee7) bounded insurance fronting — Kani proofs of the money kernels.
//! Toly refs (percolator-lean d5d3ee75): Program.lean:515-592 (realizeFrontedPnl / cap),
//! Program.lean:498-512 (creditMarketFromLoser), Spec.lean:1097-1148 (ChainMktMaxFrontValid,
//! ChainMktPotMutex, MktInsStepLaw). Ours: seat-front/DESIGN.md §3-§4 (combined cap, precedence).
//! Inputs are bounded (u16 atoms, bps <= 10_000) so each harness finishes well under 15 minutes;
//! the laws are linear in the inputs, so a u16 counterexample would scale to any width.
//! Run: `cargo kani --tests --harness proof_v22_front_`.
#![cfg(kani)]

use percolator::v16::{kani_v22_front_room_atoms, kani_v22_fronted_repay_split};

const BPS_DEN: u128 = 10_000;

fn atoms() -> u128 {
    kani::any::<u16>() as u128
}

fn bps() -> u16 {
    let b: u16 = kani::any();
    kani::assume(b <= 10_000);
    b
}

/// INV-F1 (ChainMktMaxFrontValid): with maxFrontBps = 0 no insurance can ever be fronted.
#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_bps_zero_never_fronts() {
    let (i, f, g) = (atoms(), atoms(), atoms());
    assert_eq!(kani_v22_front_room_atoms(i, f, g, 0), Ok(0));
}

/// bps above 10_000 is refused (never silently clamped).
#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_bps_above_den_refused() {
    let b: u16 = kani::any();
    kani::assume(b > 10_000);
    assert!(kani_v22_front_room_atoms(atoms(), atoms(), atoms(), b).is_err());
}

/// INV-F2 + combined cap (MktInsStepLaw fronting disjunct, with the shared G9 receivable): any
/// draw x within the room leaves I+F+G unchanged, never takes more than the cash I, and a draw
/// that fronts (x > 0) satisfies (F'+G)*1e4 <= (I'+F'+G)*bps. Checked at fixed caps spanning the
/// range (a symbolic cap makes every product a symbolic multiply and exceeds the 15-min budget);
/// I, F, G and x are symbolic.
fn draw_within_room_at(b: u16) {
    let (i, f, g) = (atoms(), atoms(), atoms());
    let room = kani_v22_front_room_atoms(i, f, g, b).unwrap();
    let x: u128 = atoms();
    kani::assume(x <= room);
    assert!(x <= i, "never more than the cash");
    let (i2, f2) = (i - x, f + x);
    assert_eq!(i2 + f2 + g, i + f + g, "NAV unchanged by a front");
    // Origination cap (Toly MktInsStepLaw: "fronting ran -> F'*1e4 <= (I'+F')*bps"): it binds the
    // steps that front. With x = 0 nothing is fronted and the pool may already sit above the cap
    // (e.g. a G9 loan alone exceeds it); then room = 0 and no front can happen.
    let (f2, g, i2) = (f2 as u64, g as u64, i2 as u64);
    if x > 0 {
        assert!((f2 + g) * BPS_DEN as u64 <= (i2 + f2 + g) * b as u64, "origination cap");
    }
    kani::cover!(x > 0, "a non-trivial front is reachable");
}

macro_rules! draw_harness {
    ($name:ident, $b:expr) => {
        #[kani::proof]
        #[kani::solver(cadical)]
        fn $name() {
            draw_within_room_at($b);
        }
    };
}
draw_harness!(proof_v22_front_draw_within_room_1, 1);
draw_harness!(proof_v22_front_draw_within_room_300, 300);
draw_harness!(proof_v22_front_draw_within_room_2500, 2_500);
draw_harness!(proof_v22_front_draw_within_room_5000, 5_000);
draw_harness!(proof_v22_front_draw_within_room_9999, 9_999);
draw_harness!(proof_v22_front_draw_within_room_10000, 10_000);

/// Precedence 1 (bad-debt reserve senior): the engine draws x <= min(room, free) with
/// free = I - reserve; then I' >= reserve, i.e. first-loss cash is never over-committed.
#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_never_dips_into_reserve() {
    let (i, f, g) = (atoms(), atoms(), atoms());
    let reserve = atoms();
    kani::assume(reserve <= i);
    let b = bps();
    let room = kani_v22_front_room_atoms(i, f, g, b).unwrap();
    let free = i - reserve;
    let x = atoms();
    kani::assume(x <= room && x <= free);
    assert!(i - x >= reserve);
}

/// The room is maximal: one atom beyond it breaks the cap (unless the cash I binds). Not a safety
/// property (the safety law is the harness above); checked at fixed caps to stay in budget.
fn room_is_tight_at(b: u16) {
    let (i, f, g) = (atoms(), atoms(), atoms());
    let room = kani_v22_front_room_atoms(i, f, g, b).unwrap();
    kani::assume(room < i);
    let x = (room + 1) as u64;
    let (i, f, g) = (i as u64, f as u64, g as u64);
    assert!((f + x + g) * BPS_DEN as u64 > (i - x + f + x + g) * b as u64);
}

#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_room_is_tight_2500() {
    room_is_tight_at(2_500);
}

#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_room_is_tight_10000() {
    room_is_tight_at(10_000);
}

/// INV-F3 (creditMarketFromLoser + PotMutex in flow form): a loser payment repays the front
/// first, exactly; only the rest becomes backing; I+F is conserved; after it either the front is
/// fully repaid or nothing entered the pool.
#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_repay_senior_exact_and_mutex() {
    let (paid, f, i) = (atoms(), atoms(), atoms());
    let (repay, rest) = kani_v22_fronted_repay_split(paid, f);
    assert_eq!(repay + rest, paid);
    assert!(repay <= f);
    assert_eq!((i + repay) + (f - repay), i + f, "I + F conserved by a repay");
    assert!(f - repay == 0 || rest == 0, "PotMutex (flow form)");
    kani::cover!(repay > 0 && rest > 0, "a payment both repays and books");
}

/// Whole-trace bound on two steps: front then repay returns insurance to at most where it was.
/// Compositional: a front draws x <= I (asserted for every in-room draw by
/// `proof_v22_front_draw_within_room_keeps_cap_and_nav`), so the kernel is not re-run here.
#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_then_repay_never_mints_insurance() {
    let (i, f) = (atoms(), atoms());
    let x = atoms();
    kani::assume(x <= i);
    let paid = atoms();
    let (repay, _) = kani_v22_fronted_repay_split(paid, f + x);
    let i_end = i - x + repay;
    assert!(i_end <= i + f, "insurance never exceeds its NAV through front/repay");
    assert_eq!(i_end + (f + x - repay), i + f, "I + F conserved over the two steps");
}
