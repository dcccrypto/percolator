#![cfg(kani)]

//! residual2-d5d3ee7 Kani proofs: no double absorption. Each atom of a bankrupt residual is
//! absorbed by exactly one party in the engine's waterfall: the account's own support, domain
//! insurance, B on the opposite side, or an explicit write-off. Provider backing is not one of
//! these parties. It backs winners' claims and is forfeited only when it lapses, so the booking
//! code never touches it.
//!
//! Wired to production code (no model):
//! - `proof_residual2_ledger_absorbs_each_atom_once` drives the PRODUCTION
//!   `kernel_advance_close_ledger` (through its existing `cfg(kani)` pass-through) twice in a row,
//!   as when insurance is recorded and then B is booked. It checks the partition
//!   `support + insurance + B + explicit + residual_remaining == gross` after every accepted
//!   advance. Each advance must lower the residual by exactly what it books. An advance that would
//!   absorb more than remains is refused.
//! - `proof_residual2_b_chunk_books_exactly_once_on_loss_side_only` drives the PRODUCTION
//!   `apply_bankruptcy_residual_chunk_to_loss_side`. A booked chunk is socialised exactly
//!   (`delta_b * weight + new_rem == chunk * DEN + old_rem`) on the opposite side only, with no
//!   explicit loss, and `remaining_after == residual - chunk`. Every other field of the asset,
//!   the other side's B and remainder included, is unchanged. A refusal changes nothing.
//!
//! Bounds:
//! - ledger amounts are u16, which leaves the arithmetic exact
//! - B is u8, weight is in 1..=16, the remainder is below the weight, and the chunk and residual
//!   are u8. The code divides by the weight (a symbolic divisor), so these bounds keep the run
//!   inside the 15 min budget.
//!
//! Run: `cargo kani --tests --harness proof_residual2_`.

use percolator::v16::{
    kani_kernel_advance_close_ledger, CloseProgressLedgerV16, EngineAssetSlotV16Account,
    MarketGroupV16ViewMut, SideV16,
};
use percolator::SOCIAL_LOSS_DEN;

fn absorbed(l: &CloseProgressLedgerV16) -> u128 {
    l.support_consumed + l.insurance_spent + l.b_loss_booked + l.explicit_loss_assigned
}

#[kani::proof]
fn proof_residual2_ledger_absorbs_each_atom_once() {
    let gross = kani::any::<u16>() as u128;
    kani::assume(gross > 0);
    let mut ledger = CloseProgressLedgerV16::EMPTY;
    ledger.active = true;
    ledger.gross_loss_at_close_start = gross;
    ledger.residual_remaining = gross;

    let mut prev = ledger;
    for step in 0..2 {
        let s = kani::any::<u16>() as u128;
        let j = kani::any::<u16>() as u128;
        let ins = kani::any::<u16>() as u128;
        let b = kani::any::<u16>() as u128;
        let e = kani::any::<u16>() as u128;
        match kani_kernel_advance_close_ledger(prev, s, j, ins, b, e) {
            Ok(next) => {
                // Partition: every atom of the gross loss is either absorbed by exactly one
                // category or still remaining; none is counted twice.
                assert_eq!(absorbed(&next) + next.residual_remaining, gross);
                // Each step lowers the residual by exactly what it books.
                assert_eq!(
                    prev.residual_remaining - next.residual_remaining,
                    s + ins + b + e
                );
                assert_eq!(
                    next.finalized,
                    next.residual_remaining == 0 || prev.finalized
                );
                kani::cover!(
                    step == 1 && ins > 0 && b > 0,
                    "insurance then B on one close"
                );
                prev = next;
            }
            Err(_) => {
                // Refused only if it would absorb more than remains.
                assert!(s + ins + b + e > prev.residual_remaining);
            }
        }
    }
    kani::cover!(prev.residual_remaining == 0, "a close finalizes");
}

#[kani::proof]
#[kani::solver(cadical)]
fn proof_residual2_b_chunk_books_exactly_once_on_loss_side_only() {
    let mut asset = EngineAssetSlotV16Account::default()
        .asset
        .try_to_runtime()
        .unwrap();
    asset.b_long_num = kani::any::<u8>() as u128;
    asset.b_short_num = kani::any::<u8>() as u128;
    let wl = (kani::any::<u8>() % 16) as u128 + 1;
    let ws = (kani::any::<u8>() % 16) as u128 + 1;
    asset.loss_weight_sum_long = wl;
    asset.loss_weight_sum_short = ws;
    asset.social_loss_remainder_long_num = kani::any::<u8>() as u128 % wl;
    asset.social_loss_remainder_short_num = kani::any::<u8>() as u128 % ws;
    let opp = if kani::any::<bool>() {
        SideV16::Long
    } else {
        SideV16::Short
    };
    let chunk = kani::any::<u8>() as u128;
    let residual = kani::any::<u8>() as u128;
    let before = asset;

    let r = MarketGroupV16ViewMut::<u64>::kani_apply_bankruptcy_residual_chunk_to_loss_side(
        &mut asset, opp, chunk, residual,
    )
    .unwrap();
    match r {
        Some(o) => {
            assert_eq!(o.booked_loss, chunk);
            assert_eq!(o.explicit_loss, 0);
            assert_eq!(o.remaining_after, residual - chunk);
            let (b0, w, rem0, b1, rem1) = match opp {
                SideV16::Long => (
                    before.b_long_num,
                    wl,
                    before.social_loss_remainder_long_num,
                    asset.b_long_num,
                    asset.social_loss_remainder_long_num,
                ),
                SideV16::Short => (
                    before.b_short_num,
                    ws,
                    before.social_loss_remainder_short_num,
                    asset.b_short_num,
                    asset.social_loss_remainder_short_num,
                ),
            };
            assert_eq!(b1, b0 + o.delta_b);
            // The chunk is socialised exactly once: no more, no less.
            assert_eq!(o.delta_b * w + rem1, chunk * SOCIAL_LOSS_DEN + rem0);
            // Nothing else moves: restore the loss side and compare the whole asset.
            let mut expect = asset;
            match opp {
                SideV16::Long => {
                    expect.b_long_num = before.b_long_num;
                    expect.social_loss_remainder_long_num = before.social_loss_remainder_long_num;
                }
                SideV16::Short => {
                    expect.b_short_num = before.b_short_num;
                    expect.social_loss_remainder_short_num = before.social_loss_remainder_short_num;
                }
            }
            assert_eq!(expect, before);
            kani::cover!(
                o.delta_b > 0 && o.remaining_after > 0,
                "partial chunk booked"
            );
        }
        None => assert_eq!(asset, before),
    }
}
