//! audit2/positions C5 (A1-18 reopened, third trigger): found by the random stateful fuzzer
//! (AUDIT2_WICK + RECOVERY, I6 general detector, seed 4276, shrunk to 73 ops; base op mix only).
//! A bankrupt short (account 3) is mostly closed out by a trade (op 71, a partial close: no close
//! ledger, begin_terminal_trade_residual_if_needed needs next_q == 0), leaving a dust leg equal to the
//! only remaining long (account 0, 196,827 q). Liquidating account 3 (op 72) books its whole 51.68M
//! deficit into the long side's B index, carried by account 0's weight alone, and the sides reset.
//! The auto-crank on account 0 (op 73) settles that B chunk (capital 550,264 -> 0) and detaches the
//! prior-epoch leg: account 0 ends flat, UNLOCKED, capital 0, pnl -51,098,671, no ledger.
//! The fork's flat-deficit write-off (flat_locked_deficit_is_writable_off, src/v16.rs:449) needs the
//! liquidation lock, so nothing absorbs it: negative_pnl_account_count stays 1 and the group
//! bankruptcy hlock can never clear in Live. Spec 6 step 7: a touched account that is authoritatively
//! flat and still negative calls absorb_protocol_loss and sets PnL to zero.
//! Correct behaviour: after keepers touch every account, no flat account keeps pnl < 0.
#![cfg(feature = "fuzz")]
#![allow(dead_code)]

#[path = "audit2_pos_fuzz.rs"]
mod pf;

use pf::{play, Case, Op, Params, TRACE};

pub fn case4276() -> Case {
    let p = Params {
        assets: 1,
        accounts: 4,
        mm_bps: 1000,
        im_bps: 2000,
        fee_bps: 30,
        liq_fee_bps: 50,
        move_bps: 50,
        max_dt: 4,
        funding_max: 100,
    };
    let ops = vec![
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 0,
            size_q: 17080,
            px_off_bps: -16,
            fee_bps: 5,
            lev_x10: 46,
        },
        Op::Step {
            dt: 1,
            moves_bps: [-21, -7],
            funding: [12, 1],
        },
        Op::Trade {
            buyer: 2,
            seller: 3,
            asset: 0,
            size_q: 287000000,
            px_off_bps: -19,
            fee_bps: 12,
            lev_x10: 0,
        },
        Op::Step {
            dt: 1,
            moves_bps: [-33, 31],
            funding: [0, 8],
        },
        Op::Convert(3),
        Op::Step {
            dt: 2,
            moves_bps: [76, 27],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 0,
            seller: 1,
            asset: 0,
            size_q: 87406,
            px_off_bps: -5,
            fee_bps: 2,
            lev_x10: 0,
        },
        Op::CloseOut {
            i: 1,
            j: 0,
            asset: 0,
            px_off_bps: 0,
        },
        Op::Step {
            dt: 4,
            moves_bps: [99, -95],
            funding: [0, 68],
        },
        Op::Liquidate(0, 0),
        Op::Step {
            dt: 2,
            moves_bps: [-100, 4],
            funding: [0, -15],
        },
        Op::Deposit(3, 274172114),
        Op::Step {
            dt: 3,
            moves_bps: [-91, 150],
            funding: [0, 0],
        },
        Op::Step {
            dt: 4,
            moves_bps: [-62, 200],
            funding: [0, 38],
        },
        Op::Convert(1),
        Op::Step {
            dt: 1,
            moves_bps: [-50, 15],
            funding: [-14, 0],
        },
        Op::Trade {
            buyer: 2,
            seller: 3,
            asset: 0,
            size_q: 9654000000,
            px_off_bps: -9,
            fee_bps: 28,
            lev_x10: 0,
        },
        Op::Trade {
            buyer: 3,
            seller: 2,
            asset: 0,
            size_q: 1478000000,
            px_off_bps: 13,
            fee_bps: 11,
            lev_x10: 0,
        },
        Op::Step {
            dt: 2,
            moves_bps: [-100, 42],
            funding: [-20, 0],
        },
        Op::Step {
            dt: 2,
            moves_bps: [-19, -100],
            funding: [0, -16],
        },
        Op::Trade {
            buyer: 2,
            seller: 3,
            asset: 0,
            size_q: 1458000000,
            px_off_bps: 9,
            fee_bps: 23,
            lev_x10: 0,
        },
        Op::Step {
            dt: 2,
            moves_bps: [-100, 17],
            funding: [-10, 0],
        },
        Op::Wick(0, -1500),
        Op::Trade {
            buyer: 2,
            seller: 3,
            asset: 0,
            size_q: 451,
            px_off_bps: 6,
            fee_bps: 30,
            lev_x10: 5,
        },
        Op::Step {
            dt: 1,
            moves_bps: [50, -50],
            funding: [0, 0],
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, -100],
            funding: [-65, 0],
        },
        Op::Trade {
            buyer: 3,
            seller: 1,
            asset: 0,
            size_q: 446,
            px_off_bps: 13,
            fee_bps: 8,
            lev_x10: 0,
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, -200],
            funding: [43, 0],
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, -100],
            funding: [0, 0],
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, -100],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 0,
            size_q: 584000000,
            px_off_bps: -11,
            fee_bps: 13,
            lev_x10: 0,
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, -100],
            funding: [6, -84],
        },
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 0,
            size_q: 7326000000,
            px_off_bps: -16,
            fee_bps: 5,
            lev_x10: 15,
        },
        Op::Trade {
            buyer: 2,
            seller: 1,
            asset: 0,
            size_q: 4,
            px_off_bps: -17,
            fee_bps: 22,
            lev_x10: 32,
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, -100],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 0,
            size_q: 586,
            px_off_bps: 8,
            fee_bps: 5,
            lev_x10: 0,
        },
        Op::Step {
            dt: 1,
            moves_bps: [47, -50],
            funding: [8, 0],
        },
        Op::Step {
            dt: 4,
            moves_bps: [-93, -200],
            funding: [0, 6],
        },
        Op::Step {
            dt: 1,
            moves_bps: [50, -50],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 3,
            seller: 0,
            asset: 0,
            size_q: 4,
            px_off_bps: 12,
            fee_bps: 7,
            lev_x10: 8,
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, 24],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 0,
            seller: 1,
            asset: 0,
            size_q: 13764000000,
            px_off_bps: -20,
            fee_bps: 21,
            lev_x10: 0,
        },
        Op::Trade {
            buyer: 0,
            seller: 1,
            asset: 0,
            size_q: 7149000000,
            px_off_bps: 1,
            fee_bps: 10,
            lev_x10: 1,
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, 81],
            funding: [74, 0],
        },
        Op::Refresh(1),
        Op::Step {
            dt: 3,
            moves_bps: [150, -22],
            funding: [0, 55],
        },
        Op::Step {
            dt: 1,
            moves_bps: [50, 2],
            funding: [0, 66],
        },
        Op::Step {
            dt: 3,
            moves_bps: [150, 79],
            funding: [0, 53],
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, -46],
            funding: [0, -82],
        },
        Op::Step {
            dt: 2,
            moves_bps: [-40, 32],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 0,
            size_q: 5651000000,
            px_off_bps: 11,
            fee_bps: 6,
            lev_x10: 56,
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 58],
            funding: [0, -23],
        },
        Op::Step {
            dt: 3,
            moves_bps: [124, -77],
            funding: [-73, 0],
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, -126],
            funding: [0, -18],
        },
        Op::CloseOut {
            i: 0,
            j: 1,
            asset: 0,
            px_off_bps: -1,
        },
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 0,
            size_q: 199,
            px_off_bps: 5,
            fee_bps: 20,
            lev_x10: 33,
        },
        Op::CloseOut {
            i: 1,
            j: 0,
            asset: 0,
            px_off_bps: 0,
        },
        Op::Step {
            dt: 2,
            moves_bps: [63, 88],
            funding: [32, 35],
        },
        Op::Step {
            dt: 4,
            moves_bps: [15, 31],
            funding: [-29, -19],
        },
        Op::Step {
            dt: 1,
            moves_bps: [50, 16],
            funding: [0, 0],
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, 26],
            funding: [-54, 89],
        },
        Op::Trade {
            buyer: 3,
            seller: 2,
            asset: 0,
            size_q: 852,
            px_off_bps: -17,
            fee_bps: 5,
            lev_x10: 0,
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, 139],
            funding: [0, 87],
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, 184],
            funding: [0, -3],
        },
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 0,
            size_q: 891,
            px_off_bps: 3,
            fee_bps: 14,
            lev_x10: 0,
        },
        Op::Step {
            dt: 3,
            moves_bps: [-43, 120],
            funding: [0, 0],
        },
        Op::Step {
            dt: 3,
            moves_bps: [150, 65],
            funding: [27, 0],
        },
        Op::Step {
            dt: 3,
            moves_bps: [150, -56],
            funding: [-19, 0],
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 55],
            funding: [0, 0],
        },
        Op::Wick(0, -3000),
        Op::CloseOut {
            i: 2,
            j: 3,
            asset: 0,
            px_off_bps: 0,
        },
        Op::Liquidate(3, 0),
        Op::Crank(0),
    ];
    Case {
        p,
        deposits: vec![562613, 64042, 4000000000, 3000000000],
        ops,
    }
}

#[test]
fn c5_trace() {
    let mut c = case4276();
    c.ops.pop();
    let w = play(&c, false).unwrap();
    println!("{}", w.describe());
    let a = &w.accts[0];
    println!(
        "acct0 legs {:?} lock {} ledger {:?} cert {:?}",
        a.legs
            .iter()
            .filter(|l| l.active != 0)
            .map(|l| (l.basis_pos_q.get(), l.epoch_snap.get()))
            .collect::<Vec<_>>(),
        a.liquidation_lock,
        a.close_progress.active,
        a.health_cert
    );
    let mut w2 = w.clone();
    TRACE.store(true, std::sync::atomic::Ordering::Relaxed);
    for _ in 0..8 {
        let r = w2.crank(0);
        let a = &w2.accts[0];
        println!(
            "crank0 -> {r:?}: legs {} cap {} pnl {} lock {} ledger {} neg {} ins {}",
            a.legs.iter().filter(|l| l.active != 0).count(),
            a.capital.get(),
            a.pnl.get(),
            a.liquidation_lock,
            a.close_progress.active,
            w2.header.negative_pnl_account_count.get(),
            w2.header.insurance.get()
        );
        if !matches!(r, Ok(ref p) if *p != percolator::AutoCrankPlanV16::NoAction) {
            break;
        }
    }
    // counterfactual: explicit liquidation instead of the crank
    let mut w3 = w.clone();
    let _ = w3.refresh(0);
    let r = w3.op("liquidate", |m, ac| {
        m.liquidate_account_not_atomic(
            &mut ac[0],
            percolator::LiquidationRequestV16 { asset_index: 0 },
        )
    });
    let a = &w3.accts[0];
    println!(
        "explicit liquidate -> {r:?}: legs {} cap {} pnl {} lock {} ledger {} neg {}",
        a.legs.iter().filter(|l| l.active != 0).count(),
        a.capital.get(),
        a.pnl.get(),
        a.liquidation_lock,
        a.close_progress.active,
        w3.header.negative_pnl_account_count.get()
    );
}

#[test]
fn c5_history() {
    let c = case4276();
    let mut last = String::new();
    for k in 0..=c.ops.len() {
        let mut ck = c.clone();
        ck.ops.truncate(k);
        let w = play(&ck, false).unwrap();
        let st = &w.markets[0].engine.asset;
        let legs: Vec<String> = (0..4)
            .map(|i| {
                let a = &w.accts[i];
                let l = a.legs.iter().find(|l| l.active != 0);
                match l {
                    Some(l) => format!(
                        "{}:{}q w{} bs{} ep{} cap{} pnl{}",
                        i,
                        l.basis_pos_q.get(),
                        l.loss_weight.get(),
                        l.b_snap.get(),
                        l.epoch_snap.get(),
                        a.capital.get(),
                        a.pnl.get()
                    ),
                    None => format!("{}:- cap{} pnl{}", i, a.capital.get(), a.pnl.get()),
                }
            })
            .collect();
        let line = format!("bL {} bS {} bEpL {} bEpS {} wL {} wS {} epL {} epS {} modeL {} modeS {} oiL {} oiS {} ins {} neg {} | {}",
            st.b_long_num.get(), st.b_short_num.get(), st.b_epoch_start_long_num.get(), st.b_epoch_start_short_num.get(), st.loss_weight_sum_long.get(), st.loss_weight_sum_short.get(),
            st.epoch_long.get(), st.epoch_short.get(), st.mode_long, st.mode_short, st.oi_eff_long_q.get(), st.oi_eff_short_q.get(), w.header.insurance.get(), w.header.negative_pnl_account_count.get(), legs.join(" "));
        if line != last {
            println!("after {k} {:?}\n   {line}", ck.ops.last());
            last = line;
        }
    }
}

fn keepers(w: &mut pf::W, slots: u64) {
    let px = w.px.clone();
    let z = vec![0i128; w.p.assets];
    for _ in 0..slots {
        let _ = w.step(&px, &z, 1);
        for i in 0..w.accts.len() {
            let _ = w.refresh(i);
            for a in 0..w.p.assets {
                let _ = w.liquidate(i, a);
            }
            for _ in 0..8 {
                match w.crank(i) {
                    Ok(percolator::AutoCrankPlanV16::NoAction) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
    }
}

#[test]
fn c5_crank_must_not_leave_flat_unlocked_deficit() {
    let mut w = play(&case4276(), false).unwrap();
    keepers(&mut w, 6);
    let a = &w.accts[0];
    let flat = a.legs.iter().all(|l| l.active == 0);
    println!(
        "acct0 flat {flat} cap {} pnl {} lock {} ledger {} neg_count {} hlock {}",
        a.capital.get(),
        a.pnl.get(),
        a.liquidation_lock,
        a.close_progress.active,
        w.header.negative_pnl_account_count.get(),
        w.header.bankruptcy_hlock_active
    );
    assert!(!(flat && a.pnl.get() < 0), "flat account 0 keeps an unabsorbed deficit pnl={} (spec 6 step 7); negative_pnl_account_count={}", a.pnl.get(), w.header.negative_pnl_account_count.get());
}
