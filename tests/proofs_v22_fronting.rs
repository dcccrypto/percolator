//! v22(d5d3ee7) bounded insurance fronting — Kani proofs of the money kernels.
//! Toly refs (percolator-lean d5d3ee75): Program.lean:515-592 (realizeFrontedPnl / cap),
//! Program.lean:498-512 (creditMarketFromLoser), Spec.lean:1097-1148 (ChainMktMaxFrontValid,
//! ChainMktPotMutex, MktInsStepLaw). Ours: seat-front/DESIGN.md §3-§4 (combined cap, precedence).
//! Inputs are bounded (u16 atoms, bps <= 10_000) so each harness finishes well under 15 minutes;
//! the laws are linear in the inputs, so a u16 counterexample would scale to any width.
//! Run: `cargo kani --tests --harness proof_v22_front_`.
//!
//! Round 2 (seat frr2, council Prover findings): the tautological reserve harness and the vacuous
//! `room_is_tight_10000` are gone; the precedence decision is now the production kernel
//! `kernel_front_admissible`; front-then-repay composes the two production kernels and asserts the
//! senior repay exactly (kills M3); the senior repay is proved on the production STATEFUL function
//! (`repay_fronted_insurance_from_loss_not_atomic`, the one every loser-payment site calls, both the
//! own-domain and the market-wide twin path); a symbolic-bps draw harness runs on u8 inputs; every
//! harness covers its Ok / non-trivial branch.
#![cfg(kani)]

use percolator::v16::{
    kani_v22_front_admissible, kani_v22_front_room_atoms, kani_v22_fronted_repay_split,
};
use percolator::{
    EngineAssetSlotV16Account, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    V16Config, V16PodU128, BOUND_SCALE,
};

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
    let room = kani_v22_front_room_atoms(i, f, g, b);
    kani::cover!(room.is_ok(), "Ok branch");
    let room = room.unwrap();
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
        assert!(
            (f2 + g) * BPS_DEN as u64 <= (i2 + f2 + g) * b as u64,
            "origination cap"
        );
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

/// Precedence 1 (bad-debt reserve senior) on the PRODUCTION decision kernel used by
/// `front_plan_for_account`: an admitted plan draws each domain's gap only from its winners'
/// insurance domain's lendable amount (`free(W)`, which excludes the bad-debt reserve), so
/// `I_W - gap >= reserve_W` for both domains, and the two gaps together fit the origination room.
/// Refusal is total: if any of the three conditions fails, nothing is admitted.
#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_admission_respects_reserve_and_room() {
    let (i0, i1) = (atoms(), atoms());
    let (r0, r1) = (atoms(), atoms());
    kani::assume(r0 <= i0 && r1 <= i1);
    let (free0, free1) = (i0 - r0, i1 - r1);
    let (gap0, gap1, room) = (atoms(), atoms(), atoms());
    let ok = kani_v22_front_admissible(gap0, gap1, free0, free1, room);
    kani::cover!(ok == Ok(true), "a plan is admitted");
    kani::cover!(ok == Ok(false), "a plan is refused");
    if ok.unwrap() {
        // D0's gap is lent by W = 1, D1's by W = 0.
        assert!(i1 - gap0 >= r1, "domain 1 keeps its bad-debt reserve");
        assert!(i0 - gap1 >= r0, "domain 0 keeps its bad-debt reserve");
        assert!(gap0 + gap1 <= room, "origination room");
    } else {
        assert!(gap0 > free1 || gap1 > free0 || gap0 + gap1 > room);
    }
}

/// The room is maximal: one atom beyond it breaks the cap (unless the cash I binds). Not a safety
/// property (the safety law is the harness above); checked at fixed caps to stay in budget.
fn room_is_tight_at(b: u16) {
    let (i, f, g) = (atoms(), atoms(), atoms());
    let room = kani_v22_front_room_atoms(i, f, g, b).unwrap();
    kani::cover!(room < i, "the cap (not the cash) binds");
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

// (round 2) `room_is_tight_10000` removed: at a 100% cap the room equals the cash `I`, so its
// `assume(room < i)` was unsatisfiable and the harness vacuous (council Prover).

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
    assert_eq!(
        (i + repay) + (f - repay),
        i + f,
        "I + F conserved by a repay"
    );
    assert!(f - repay == 0 || rest == 0, "PotMutex (flow form)");
    kani::cover!(repay > 0 && rest > 0, "a payment both repays and books");
}

/// Whole trace on the PRODUCTION kernels: a front of any in-room draw `x` (room from
/// `kernel_front_room_atoms`, symbolic bps), then a loser payment through
/// `kernel_fronted_repay_split`. The repay is exactly senior (`min(paid, F+x)`), I+F is conserved,
/// insurance never exceeds its NAV, and a payment covering the whole front returns insurance to
/// `I + F` (kills M3: a split that books instead of repaying breaks the exactness assert).
#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_then_repay_never_mints_insurance() {
    let (i, f, g) = (small(), small(), small());
    let b = bps();
    let room = kani_v22_front_room_atoms(i, f, g, b).unwrap();
    let x = small();
    kani::assume(x <= room);
    let paid = small();
    let (repay, rest) = kani_v22_fronted_repay_split(paid, f + x);
    assert_eq!(repay, paid.min(f + x), "senior repay is exact");
    assert_eq!(rest, paid - repay);
    let i_end = i - x + repay;
    assert!(
        i_end <= i + f,
        "insurance never exceeds its NAV through front/repay"
    );
    assert_eq!(
        i_end + (f + x - repay),
        i + f,
        "I + F conserved over the two steps"
    );
    if paid >= f + x {
        assert_eq!(i_end, i + f, "a full loser payment makes insurance whole");
    }
    kani::cover!(
        x > 0 && repay > 0 && rest > 0,
        "front, repay and booking all non-trivial"
    );
}

fn small() -> u128 {
    kani::any::<u8>() as u128
}

/// Symbolic cap (council Prover: tractable on u8 inputs): for EVERY bps in 0..=10_000 and every
/// in-room draw, the cash bound, NAV and origination cap hold.
#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_draw_within_room_symbolic_bps() {
    let (i, f, g) = (small(), small(), small());
    let b = bps();
    let room = kani_v22_front_room_atoms(i, f, g, b);
    kani::cover!(room.is_ok(), "Ok branch");
    let room = room.unwrap();
    let x = small();
    kani::assume(x <= room);
    assert!(x <= i, "never more than the cash");
    let (i2, f2) = (i - x, f + x);
    assert_eq!(i2 + f2 + g, i + f + g, "NAV unchanged by a front");
    if x > 0 {
        assert!(
            (f2 + g) * BPS_DEN <= (i2 + f2 + g) * b as u128,
            "origination cap"
        );
    }
    kani::cover!(x > 0 && b < 10_000, "a non-trivial front below a 100% cap");
}

fn one_asset_fixture() -> (MarketGroupV16HeaderAccount, [Market<u64>; 1]) {
    let cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
    let mut header = MarketGroupV16HeaderAccount::new_dynamic([7u8; 32], cfg, 1, 0).unwrap();
    let mut markets = [Market::new(0u64, EngineAssetSlotV16Account::default())];
    {
        let mut view = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        view.activate_empty_market_not_atomic(0, 100, 1).unwrap();
    }
    (header, markets)
}

/// Senior repay on the PRODUCTION stateful function every loser-payment site calls
/// (`repay_fronted_insurance_from_loss_not_atomic`). State: insurance `I`, a front `F` on the
/// short-losers' domain D1 that was lent by W = 0 (budget I+F, spent F), and `paid` atoms of loser
/// money already in the vault's junior pool. `pay_into` selects the loss domain the money is bound
/// for: D1 (own front) or D0 (the other side's losers: market-wide repay, round 2).
fn repay_stateful(pay_into: usize) {
    let (i, f, paid) = (small(), small(), small());
    // Bounded like proof_v16_view_domain_budget_caps_bankruptcy_insurance_spend (<= 32 atoms):
    // the repay is linear, and the unbounded-u8 run took 821 s of the 900 s budget.
    kani::assume(i <= 32 && f <= 32 && paid <= 32);
    let (mut header, mut markets) = one_asset_fixture();
    header.vault = V16PodU128::new(i + paid);
    header.insurance = V16PodU128::new(i);
    markets[0].engine.insurance_domain_budget_long = V16PodU128::new(i + f);
    markets[0].engine.insurance_domain_spent_long = V16PodU128::new(f);
    markets[0]
        .engine
        .insurance_reservation_short
        .consumed_insurance_num = V16PodU128::new(f * BOUND_SCALE);
    let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
    m.refresh_header_aggregate_totals_for_test().unwrap();
    let rest = m.kani_v22_repay_fronted_insurance_from_loss(pay_into, paid);
    kani::cover!(rest.is_ok(), "Ok branch");
    let rest = rest.unwrap();
    let r = paid.min(f);
    assert_eq!(rest, paid - r, "only the rest is left to book as backing");
    assert_eq!(
        m.fronted_insurance_atoms(1).unwrap(),
        f - r,
        "front falls by the repay"
    );
    assert_eq!(
        m.header.insurance.get(),
        i + r,
        "insurance rises by the repay"
    );
    assert_eq!(
        m.header.insurance.get() + m.fronted_insurance_atoms(1).unwrap(),
        i + f,
        "I + F"
    );
    assert_eq!(m.header.vault.get(), i + paid, "no token moves");
    let budget = m.markets[0].engine.insurance_domain_budget_long.get();
    let spent = m.markets[0].engine.insurance_domain_spent_long.get();
    assert_eq!(
        budget - spent,
        i + r,
        "the lending domain regains exactly the repay"
    );
    kani::cover!(r > 0 && rest > 0, "repays and books");
    kani::cover!(f > 0 && r == f, "front fully repaid");
}

#[kani::proof]
#[kani::unwind(48)]
#[kani::solver(cadical)]
fn proof_v22_front_repay_production_own_domain() {
    repay_stateful(1);
}

#[kani::proof]
#[kani::unwind(48)]
#[kani::solver(cadical)]
fn proof_v22_front_repay_production_market_wide() {
    repay_stateful(0);
}
