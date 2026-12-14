//! Upstream aeyakovenko/percolator#287: a Resolved close must not fail with
//! ArithmeticOverflow when the bankrupt domain's insurance exceeds the open close
//! ledger's `residual_remaining`. Public `*_not_atomic` entry points only.
#![cfg(feature = "fuzz")]

mod kf_world;

use kf_world::World;
use percolator::{PUBLIC_B_CHUNK_ATOMS, ResolvedCloseOutcomeV16, V16Error};

fn move_price(w: &mut World, asset: usize, target: u64) {
    while w.px[asset] != target {
        let cur = w.px[asset];
        let max_delta = (cur / 30).max(1);
        let next = if target > cur {
            (cur + max_delta).min(target)
        } else {
            cur.saturating_sub(max_delta).max(target)
        };
        w.step(asset, next, 0);
    }
}

fn close_all_resolved(w: &mut World, order: &[usize]) -> Vec<Option<u128>> {
    let n = w.accts.len();
    let mut paid = vec![None; n];
    for _ in 0..32 {
        let mut any = false;
        for &i in order {
            if paid[i].is_some() {
                continue;
            }
            if let Ok(outcome) = w.op(|m, a| m.close_resolved_account_not_atomic(&mut a[i], 0)) {
                any = true;
                if let ResolvedCloseOutcomeV16::Closed { payout } = outcome {
                    paid[i] = Some(payout);
                }
            }
        }
        if !any {
            break;
        }
    }
    paid
}

// ============================================================================
// CHAIN 1: finalized-inert close_progress (cover-C-10) x open leg on Asset 1
//          x RestartAssetOracle -> permanent unliquidatable Live position AND
//          permanent market-wide Resolved freeze of 100% of ALL winners'
//          capital + pnl (even past h_max).
// ============================================================================
fn run_c5(ins_topup_atoms: u128) -> (Result<(), V16Error>, u64, u64, Vec<Option<u128>>) {
    const ALICE: usize = 0; // Long 2 Asset 0 + Long 4 Asset 1 (cap 700k)
    const BOB: usize = 1; // Short 2 Asset 0 + Long 8 Asset 1 (cap 1.1M)
    const CAROL: usize = 2; // Short 12 Asset 1 (cap 20M)
    const DAVE: usize = 3; // Innocent Short 5 Asset 1 (cap 10M -> +2M profit)
    const EVE: usize = 4; // Innocent Long 5 Asset 1 (cap 10M)

    let mut w = World::with_config(
        2,
        &[700_000, 1_100_000, 20_000_000, 10_000_000, 10_000_000],
        |cfg| {
            cfg.initial_margin_bps = 1_000;
            cfg.maintenance_margin_bps = 500;
            cfg.max_price_move_bps_per_slot = 400;
            cfg.max_abs_funding_e9_per_slot = 0;
        },
    );

    // 1. Open positions at 1_000_000.
    w.trade(ALICE, BOB, 0, 2);
    w.trade(ALICE, CAROL, 1, 4);
    w.trade(BOB, CAROL, 1, 8);
    w.trade(EVE, DAVE, 1, 5);

    // 2. FIRST drop Asset 0 1_000_000 -> 500_000 BEFORE Bob is liquidated!
    //    Now Asset 0's k_long records Alice's -1_000_000 loss (vs 700k cap = -300k),
    //    and Bob gains +1_000_000 on Asset 0.
    move_price(&mut w, 0, 500_000);

    // 3. SECOND drop Asset 1 1_000_000 -> 600_000:
    //    - Bob (Long 8 Asset 1 = -3_200_000 vs 1.1M cap + 1.0M Asset 0 gain) is bankrupt (-1_100_000)!
    //    - Keeper liquidates Bob flat on BOTH legs -> Asset 0 Short loss_weight_sum == 0!
    //    - Alice is NOT refreshed yet (holds unsettled -1_000_000 on Asset 0 AND -1_600_000 on Asset 1!).
    //    - Innocent Dave (Short 5 Asset 1) has +2_000_000 profit.
    move_price(&mut w, 1, 600_000);
    for _ in 0..8 {
        if w.accts[BOB].active_bitmap[0].get() == 0 {
            break;
        }
        w.crank(BOB);
    }
    assert_eq!(w.accts[BOB].active_bitmap[0].get(), 0, "Bob liquidated flat");
    assert_eq!(w.markets[0].engine.asset.loss_weight_sum_short.get(), 0);

    // 4. Asset 0 enters Recovery. Alice calls forfeit_recovery_leg(Asset 0) (#282):
    //    - Settles ONLY Asset 0 (cap 700k - 1_000_000 => pnl = -300_000), leaving Asset 1's -1_600_000 UNSETTLED!
    //    - Because loss_weight_sum_short(0) == 0, opens active unfinalized close_progress (residual_remaining = 300_000)
    //      and commits MarketModeV16::Recovery!
    let s = w.slot + 1;
    w.slot = s;
    w.op(|m, _| m.force_asset_recovery_not_atomic(0, s)).unwrap();
    let f_out = w
        .op(|m, a| m.forfeit_recovery_leg_not_atomic(&mut a[ALICE], 0, PUBLIC_B_CHUNK_ATOMS))
        .unwrap();
    let cp = w.accts[ALICE].close_progress.try_to_runtime().unwrap();
    assert!(cp.active && !cp.finalized, "cp={cp:?}, f_out={f_out:?}, alice_pnl={}", w.accts[ALICE].pnl.get());
    assert_eq!(cp.residual_remaining, 300_000);
    assert_eq!(w.accts[ALICE].pnl.get(), -300_000);
    assert_eq!(w.header.mode, percolator::MarketModeV16::Recovery as u8, "MarketModeV16::Recovery");
    println!(
        "[CHAIN C-5 setup topup={ins_topup_atoms}] forfeit={f_out:?}, cp.residual_remaining={}, alice_pnl={}",
        cp.residual_remaining,
        w.accts[ALICE].pnl.get()
    );

    // 5. Transition Recovery -> Resolved (permissionless auto-crank FinalizeRecovery) + advance past h_max.
    w.crank(DAVE);
    assert_eq!(w.header.mode, percolator::MarketModeV16::Resolved as u8, "MarketModeV16::Resolved");
    let past_hmax = w.slot + w.header.config.h_max.get() + 10_000;
    w.slot = past_hmax;
    w.op(|m, _| m.advance_resolved_slot_not_atomic(past_hmax))
        .unwrap();

    // Domain insurance top-up on the asset 0 short-winner domain (stands in for the
    // wrapper's maintenance-fee budget credit).
    if ins_topup_atoms > 0 {
        let dom = World::loss_domain(0, false);
        w.op(|m, _| m.deposit_domain_insurance_not_atomic(dom, ins_topup_atoms))
            .unwrap();
    }

    let paid = close_all_resolved(&mut w, &[ALICE, BOB, CAROL, DAVE, EVE]);
    let alice_retry = w.op(|m, a| m.close_resolved_account_not_atomic(&mut a[ALICE], 0));
    (
        alice_retry.map(|_| ()),
        w.header.resolved_payout_blocker_count.get(),
        w.header.negative_pnl_account_count.get(),
        paid,
    )
}

#[test]
fn insurance_above_residual_does_not_overflow_and_matches_exact_control() {
    let control = run_c5(300_000);
    let above = run_c5(300_001);
    assert_ne!(control.0, Err(V16Error::ArithmeticOverflow));
    assert_ne!(above.0, Err(V16Error::ArithmeticOverflow), "{above:?}");
    assert_eq!(above, control, "insurance above the residual must not change the close outcome");
}

#[test]
fn insurance_far_above_residual_does_not_overflow() {
    let r = run_c5(5_000_000);
    assert_ne!(r.0, Err(V16Error::ArithmeticOverflow), "{r:?}");
}
