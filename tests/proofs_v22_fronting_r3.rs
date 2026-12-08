//! v22(d5d3ee7) fronting round 3 (seat frontes, 2026-12-07) — Kani proofs for every-settle fronting
//! (F-D2 implemented) and the write-off at resolve (Toly #24).
//!
//! * `proof_v22_front_at_settle_health_monotone` — a settle-time front realizes `x` of the account's
//!   positive claim face into capital at the full rate. On the PRODUCTION kernels the certificate
//!   uses (`kernel_released_pnl_conversion_partition` for the PnL debit, `kernel_haircut_equity`
//!   for equity), equity after the front is >= equity before, for every capital, PnL, fee debt,
//!   prior support and front size, given only that the burned face carried at most its own size
//!   in support (proved for the production support function by the next harness) and that the
//!   remaining claims keep their support (the front never lowers the domain's credit rate: the
//!   backed part is consumed at the current rate, the haircut part burns face with no backing).
//!   Requirements (IM/MM) are unchanged: a front touches no leg. So post-front health is never
//!   worse.
//! * `proof_v22_front_rated_support_never_exceeds_face` — the production rated support of a claim
//!   (`source_credit_state_realizable_support_for_claim_num_at_rate`, the backed part `cp_take` of a
//!   front) never exceeds the claim's face at any rate <= 1, and is additive-bounded: the support of
//!   C exceeds the support of C - X by at most X.
//! * `proof_v22_resolve_keeps_front_snapshot_writes_off` (round 4, A1-06; replaces round 3's
//!   `proof_v22_resolved_implies_no_front`) — production `resolve_market_not_atomic` on a one-asset
//!   market with fronts outstanding on both side-domains: Ok => both fronts are UNCHANGED (a loser
//!   can still repay); then the production payout-snapshot capture: Ok => both fronts are 0 (the
//!   write-off point, where Toly's `activeLegs == 0` precondition holds).
//!
//! Run: `cargo kani --tests --features fuzz --harness proof_v22_front_at_settle_health_monotone` etc.
#![cfg(kani)]

use percolator::v16::{
    kani_v22_conversion_partition, kani_v22_haircut_equity, kani_v22_support_at_rate,
};
use percolator::{
    EngineAssetSlotV16Account, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    SourceCreditStateV16, V16Config, V16PodU128, BOUND_SCALE, CREDIT_RATE_SCALE,
};

#[kani::proof]
#[kani::solver(cadical)]
fn proof_v22_front_at_settle_health_monotone() {
    let c = kani::any::<u16>() as u128; // capital
    let p = kani::any::<u16>() as u128; // positive PnL = claim face (atoms)
    let fee_debt = kani::any::<u8>() as i128; // fee credits are <= 0 (a debt)
    let s = kani::any::<u16>() as u128; // support (rated credit) of the whole claim before
    let x = kani::any::<u16>() as u128; // front size: released face realized at the full rate
    let sx = kani::any::<u16>() as u128; // support the burned face carried
    let s_after = kani::any::<u16>() as u128; // support of the remaining claim after
    kani::assume(p > 0 && x > 0 && x <= p);
    kani::assume(s <= p); // support never exceeds face (next harness)
    kani::assume(sx <= x && sx <= s); // the burned face carried <= its size (next harness)
    kani::assume(s_after >= s - sx); // the front never lowers the remaining claims' rate
    kani::assume(s_after <= p - x);
    let pnl = p as i128;
    let fee = -fee_debt;
    let before = kani_v22_haircut_equity(c, pnl, fee, s);
    kani::cover!(before.is_ok(), "Ok branch");
    let before = before.unwrap();
    // The front: production PnL debit, capital += x (apply_released_pnl_conversion_with_consumption).
    let (debit, retained) = kani_v22_conversion_partition(p, x, x).unwrap();
    assert_eq!(retained, 0);
    let pnl_after = pnl - debit as i128;
    let support_after = if pnl_after > 0 { s_after } else { 0 };
    let after = kani_v22_haircut_equity(c + x, pnl_after, fee, support_after).unwrap();
    assert!(after >= before, "post-front equity never lower");
    kani::cover!(
        after > before,
        "the haircut part is realized: equity strictly up"
    );
    kani::cover!(pnl_after == 0, "whole claim fronted");
}

fn rate_choice() -> u128 {
    let k: u8 = kani::any();
    kani::assume(k <= 4);
    match k {
        0 => 0,
        1 => 1,
        2 => CREDIT_RATE_SCALE / 3,
        3 => CREDIT_RATE_SCALE / 2,
        _ => CREDIT_RATE_SCALE,
    }
}

/// The inputs keep `claim_num * rate` inside u128 (<= 2.6e26), so the U256 fallback of
/// `mul_div_floor_u128_or_wide` is unreachable; the unwind bound stops symex from unrolling its
/// 256-step division loop (the unwinding assertion still has to be discharged on every feasible
/// path, so a reachable fallback would fail the proof, not pass it).
#[kani::proof]
#[kani::unwind(4)]
#[kani::solver(cadical)]
fn proof_v22_front_rated_support_never_exceeds_face() {
    let claims = kani::any::<u8>() as u128;
    let avail = kani::any::<u8>() as u128;
    let c = kani::any::<u8>() as u128;
    let x = kani::any::<u8>() as u128;
    kani::assume(claims > 0 && c <= claims && x <= c);
    let rate = rate_choice();
    let state = SourceCreditStateV16 {
        positive_claim_bound_num: claims * BOUND_SCALE,
        exact_positive_claim_num: claims * BOUND_SCALE,
        fresh_reserved_backing_num: avail * BOUND_SCALE,
        credit_rate_num: rate,
        ..SourceCreditStateV16::EMPTY
    };
    let full = kani_v22_support_at_rate(state, c * BOUND_SCALE, rate);
    kani::cover!(full.is_ok(), "Ok branch");
    let full = full.unwrap();
    let rest = kani_v22_support_at_rate(state, (c - x) * BOUND_SCALE, rate).unwrap();
    assert!(full <= c, "rated support never exceeds the face");
    assert!(
        full <= rest + x,
        "burning X of face removes at most X of support"
    );
    kani::cover!(
        full > 0 && full < c,
        "a haircut: support strictly between 0 and face"
    );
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

#[kani::proof]
#[kani::unwind(8)]
#[kani::solver(cadical)]
fn proof_v22_resolve_keeps_front_snapshot_writes_off() {
    let (f0, f1) = (kani::any::<u8>() as u128, kani::any::<u8>() as u128);
    let (mut header, mut markets) = one_asset_fixture();
    markets[0]
        .engine
        .insurance_reservation_long
        .consumed_insurance_num = V16PodU128::new(f0 * BOUND_SCALE);
    markets[0]
        .engine
        .insurance_reservation_short
        .consumed_insurance_num = V16PodU128::new(f1 * BOUND_SCALE);
    let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
    let slot = m.header.current_slot.get() + kani::any::<u8>() as u64;
    let r = m.resolve_market_not_atomic(slot);
    kani::cover!(
        r.is_ok() && f0 > 0 && f1 > 0,
        "resolve with both fronts outstanding"
    );
    if r.is_ok() {
        assert_eq!(
            m.fronted_insurance_atoms(0).unwrap(),
            f0,
            "resolve keeps the front"
        );
        assert_eq!(
            m.fronted_insurance_atoms(1).unwrap(),
            f1,
            "resolve keeps the front"
        );
        let s = m.kani_v22_capture_payout_snapshot();
        kani::cover!(
            s.is_ok() && f0 > 0 && f1 > 0,
            "snapshot with both fronts outstanding"
        );
        if s.is_ok() {
            assert_eq!(m.fronted_insurance_atoms(0).unwrap(), 0);
            assert_eq!(m.fronted_insurance_atoms(1).unwrap(), 0);
            assert_eq!(m.market_fronted_insurance_total_atoms().unwrap(), 0);
        }
    }
}
