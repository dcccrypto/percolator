//! audit2/positions C4: tag-104 ADL wind-down strands an unliquidated bankrupt bystander's deficit.
//! Found by the random stateful fuzzer (audit2_pos_fuzz, AUDIT2_CRANKCP + WICK + RECOVERY + WINDDOWN,
//! seed 3145, shrunk to 101 ops; bisected to op 94 = WindDown(0, 1)).
//! `wind_down_adl_position_not_atomic` (src/v16.rs:26184) refuses only when the WOUND-DOWN account has a
//! deficit (:26227). Closing the last leg of a side starts both side resets (:26264), and the opposite
//! side's legs detach. An opposite-side account that is bankrupt but not yet liquidated (unlocked,
//! capital 0, pnl < 0) is then left flat with its deficit: no liquidation lock, no close ledger, no
//! insurance/B booking, and negative_pnl_account_count stays 1, so the group bankruptcy hlock can never
//! clear in Live. Without the wind-down, keepers liquidate the same account and the count returns to 0.
//! Correct behaviour: after the wind-down and keeper passes, no account is left flat, unlocked, with
//! pnl < 0, and the negative-PnL count returns to 0 (as on the keepers-only path).
#![cfg(feature = "fuzz")]
#![allow(dead_code)]

#[path = "audit2_pos_fuzz.rs"]
mod pf;

use pf::{play, Case, Op, Params};

fn case3145() -> Case {
    let p = Params {
        assets: 2,
        accounts: 3,
        mm_bps: 300,
        im_bps: 600,
        fee_bps: 0,
        liq_fee_bps: 0,
        move_bps: 50,
        max_dt: 4,
        funding_max: 100,
    };
    let ops = vec![
        Op::Wick(1, -1500),
        Op::Trade {
            buyer: 0,
            seller: 2,
            asset: 0,
            size_q: 950000000,
            px_off_bps: 12,
            fee_bps: 0,
            lev_x10: 88,
        },
        Op::Crank(0),
        Op::WindDown(0, 0),
        Op::Deposit(1, 773999593),
        Op::CrankCp(0, 2, 1, 0),
        Op::Wick(1, 3000),
        Op::Wick(1, 1500),
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 0,
            size_q: 213000000,
            px_off_bps: 17,
            fee_bps: 0,
            lev_x10: 25,
        },
        Op::WindDown(2, 0),
        Op::Trade {
            buyer: 0,
            seller: 2,
            asset: 1,
            size_q: 263000000,
            px_off_bps: 14,
            fee_bps: 0,
            lev_x10: 56,
        },
        Op::Step {
            dt: 3,
            moves_bps: [-150, 33],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 1,
            seller: 0,
            asset: 0,
            size_q: 18975000000,
            px_off_bps: -11,
            fee_bps: 0,
            lev_x10: 65,
        },
        Op::Trade {
            buyer: 2,
            seller: 1,
            asset: 0,
            size_q: 269,
            px_off_bps: -18,
            fee_bps: 0,
            lev_x10: 66,
        },
        Op::Step {
            dt: 2,
            moves_bps: [-100, 100],
            funding: [0, -35],
        },
        Op::Step {
            dt: 1,
            moves_bps: [-50, -50],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 0,
            seller: 2,
            asset: 0,
            size_q: 12804,
            px_off_bps: 20,
            fee_bps: 0,
            lev_x10: 91,
        },
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 0,
            size_q: 9,
            px_off_bps: -8,
            fee_bps: 0,
            lev_x10: 15,
        },
        Op::Step {
            dt: 4,
            moves_bps: [-200, -200],
            funding: [0, 0],
        },
        Op::Step {
            dt: 3,
            moves_bps: [-150, -150],
            funding: [40, 48],
        },
        Op::Trade {
            buyer: 0,
            seller: 1,
            asset: 1,
            size_q: 10851000000,
            px_off_bps: -13,
            fee_bps: 0,
            lev_x10: 80,
        },
        Op::Trade {
            buyer: 0,
            seller: 2,
            asset: 1,
            size_q: 2110000000,
            px_off_bps: 18,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::CloseOut {
            i: 2,
            j: 1,
            asset: 0,
            px_off_bps: 5,
        },
        Op::CrankCp(0, 1, 1, 0),
        Op::Trade {
            buyer: 2,
            seller: 1,
            asset: 0,
            size_q: 5,
            px_off_bps: -15,
            fee_bps: 0,
            lev_x10: 75,
        },
        Op::CloseOut {
            i: 0,
            j: 2,
            asset: 0,
            px_off_bps: 3,
        },
        Op::Step {
            dt: 3,
            moves_bps: [104, 23],
            funding: [-35, 0],
        },
        Op::RecoveryClose(0, 1),
        Op::Step {
            dt: 4,
            moves_bps: [200, 200],
            funding: [0, 0],
        },
        Op::Wick(0, -3000),
        Op::Convert(1),
        Op::RecoveryClose(0, 0),
        Op::CloseOut {
            i: 1,
            j: 2,
            asset: 0,
            px_off_bps: 4,
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, 200],
            funding: [62, 0],
        },
        Op::Wick(0, 500),
        Op::Step {
            dt: 4,
            moves_bps: [200, 200],
            funding: [-19, 0],
        },
        Op::Trade {
            buyer: 2,
            seller: 1,
            asset: 1,
            size_q: 3,
            px_off_bps: 15,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::Trade {
            buyer: 0,
            seller: 1,
            asset: 1,
            size_q: 37123,
            px_off_bps: 15,
            fee_bps: 0,
            lev_x10: 84,
        },
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 1,
            size_q: 5606000000,
            px_off_bps: 12,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::WindDown(0, 1),
        Op::Wick(1, -3000),
        Op::Step {
            dt: 4,
            moves_bps: [200, 200],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 1,
            size_q: 9,
            px_off_bps: -6,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::Crank(2),
        Op::Deposit(1, 409146081),
        Op::Step {
            dt: 3,
            moves_bps: [150, 150],
            funding: [65, 0],
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [0, 91],
        },
        Op::RecoveryClose(1, 0),
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 1,
            size_q: 599000000,
            px_off_bps: -17,
            fee_bps: 0,
            lev_x10: 161,
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [-59, -58],
        },
        Op::Refresh(1),
        Op::WindDown(1, 1),
        Op::WithdrawAll(0),
        Op::CloseOut {
            i: 2,
            j: 0,
            asset: 0,
            px_off_bps: 2,
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, 200],
            funding: [0, -31],
        },
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 1,
            size_q: 138,
            px_off_bps: -16,
            fee_bps: 0,
            lev_x10: 23,
        },
        Op::Step {
            dt: 3,
            moves_bps: [150, 150],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 1,
            size_q: 8,
            px_off_bps: 1,
            fee_bps: 0,
            lev_x10: 127,
        },
        Op::WindDown(1, 1),
        Op::Wick(1, -1500),
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 1,
            size_q: 15803000000,
            px_off_bps: -4,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::Crank(0),
        Op::Step {
            dt: 3,
            moves_bps: [150, 150],
            funding: [0, -21],
        },
        Op::Deposit(1, 807266785),
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [0, 8],
        },
        Op::Liquidate(0, 1),
        Op::Step {
            dt: 2,
            moves_bps: [65, 62],
            funding: [35, -4],
        },
        Op::Wick(0, -3000),
        Op::Deposit(1, 94983195),
        Op::WindDown(1, 1),
        Op::Step {
            dt: 1,
            moves_bps: [8, 15],
            funding: [75, 39],
        },
        Op::Wick(0, -1500),
        Op::Liquidate(2, 0),
        Op::Convert(0),
        Op::Step {
            dt: 4,
            moves_bps: [200, 200],
            funding: [-87, 27],
        },
        Op::Liquidate(0, 0),
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 0,
            size_q: 28,
            px_off_bps: -14,
            fee_bps: 0,
            lev_x10: 29,
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [0, 0],
        },
        Op::WindDown(0, 1),
        Op::Wick(0, -1500),
        Op::Trade {
            buyer: 0,
            seller: 2,
            asset: 0,
            size_q: 71005,
            px_off_bps: 1,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::Deposit(1, 712839352),
        Op::WindDown(1, 0),
        Op::Liquidate(2, 1),
        Op::Step {
            dt: 3,
            moves_bps: [150, 150],
            funding: [0, -18],
        },
        Op::Liquidate(2, 0),
        Op::Trade {
            buyer: 0,
            seller: 1,
            asset: 1,
            size_q: 850000000,
            px_off_bps: 19,
            fee_bps: 0,
            lev_x10: 92,
        },
        Op::Liquidate(2, 0),
        Op::Liquidate(1, 1),
        Op::Withdraw(0, 34918124),
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [8, 27],
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [-46, 0],
        },
        Op::Refresh(2),
        Op::WindDown(0, 1),
        Op::Liquidate(0, 1),
        Op::Deposit(1, 190345268),
        Op::Trade {
            buyer: 1,
            seller: 0,
            asset: 0,
            size_q: 15476000000,
            px_off_bps: -15,
            fee_bps: 0,
            lev_x10: 159,
        },
        Op::Step {
            dt: 4,
            moves_bps: [-43, 200],
            funding: [17, 6],
        },
        Op::Step {
            dt: 2,
            moves_bps: [-100, 100],
            funding: [-100, 73],
        },
        Op::RecoveryClose(2, 0),
        Op::CrankCp(0, 2, 0, 2),
    ];
    Case {
        p,
        deposits: vec![4000000000, 562569, 30000000],
        ops,
    }
}

#[test]
fn c4_bisect_first_stranding_op() {
    let c = case3145();
    let stranded = |w: &pf::W, j: usize| {
        let cp = &w.accts[j];
        cp.legs.iter().all(|l| l.active == 0)
            && cp.capital.get() == 0
            && cp.pnl.get() < 0
            && cp.liquidation_lock == 0
            && cp.close_progress.active == 0
    };
    let mut prev = [false; 3];
    for k in 0..=c.ops.len() {
        let mut ck = c.clone();
        ck.ops.truncate(k);
        let w = play(&ck, false).unwrap();
        for j in 0..3 {
            let s = stranded(&w, j);
            if s != prev[j] {
                println!("after {k} ops (last {:?}): account {j} stranded={s} cap {} pnl {} neg_count {}", ck.ops.last(), w.accts[j].capital.get(), w.accts[j].pnl.get(), w.header.negative_pnl_account_count.get());
                prev[j] = s;
            }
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

fn show(w: &pf::W, tag: &str) {
    let eq: Vec<i128> = w
        .accts
        .iter()
        .map(|a| a.capital.get() as i128 + a.pnl.get())
        .collect();
    let a2 = &w.accts[2];
    println!("[{tag}] acct2 legs {} cap {} pnl {} lock {} ledger {} | neg {} hlock {} ins {} eq {eq:?} a1 L/S {}/{} lifecycle1 {}",
        a2.legs.iter().filter(|l| l.active != 0).count(), a2.capital.get(), a2.pnl.get(), a2.liquidation_lock, a2.close_progress.active,
        w.header.negative_pnl_account_count.get(), w.header.bankruptcy_hlock_active, w.header.insurance.get(),
        w.markets[1].engine.asset.a_long.get(), w.markets[1].engine.asset.a_short.get(), w.markets[1].engine.asset.lifecycle);
}

/// Tag 104 (wind_down_adl_position_not_atomic) vs no wind-down, from the state before op 94.
#[test]
fn c4_probe_winddown_vs_keepers_only() {
    let mut c = case3145();
    c.ops.truncate(93);
    let base = play(&c, false).unwrap();
    show(&base, "before op 94");
    let mut probe = base.clone();
    let _ = probe.refresh(2);
    show(&probe, "before op 94, acct2 refreshed");
    // A: permissionless tag 104 on account 0's leg of asset 1, then keepers.
    let mut a = base.clone();
    let r = a.op("wind_down", |m, ac| {
        m.wind_down_adl_position_not_atomic(
            &mut ac[0],
            percolator::AdlWindDownRequestV16 {
                asset_index: 1,
                bound: percolator::AdlWindDownBoundV16::EpisodeExpired,
            },
        )
    });
    println!("A wind_down(0, asset 1): {r:?}");
    show(&a, "A right after");
    keepers(&mut a, 6);
    show(&a, "A after 6 keeper slots");
    let cl = a.op("try_clear", |m, _| {
        m.try_clear_bankruptcy_hlock_not_atomic()
    });
    println!("A try_clear_hlock {cl:?}");
    // B: no wind-down, keepers only.
    let mut b = base.clone();
    keepers(&mut b, 6);
    show(&b, "B keepers only, 6 slots");
    let cl = b.op("try_clear", |m, _| {
        m.try_clear_bankruptcy_hlock_not_atomic()
    });
    println!("B try_clear_hlock {cl:?}");
}

#[test]
fn c4_winddown_must_not_strand_unliquidated_bankrupt_bystander() {
    let mut c = case3145();
    c.ops.truncate(93);
    // Engine #431 (A1-04 S1(a)): the witness was recorded on a tree where a solvent unmatched
    // liquidation at unit A was admitted; replay its liquidations / cranks through the S1(a)-exempt
    // entries so the bystander state is reached (fixture only: the subject is tag 104).
    let mut a = pf::play_s1a_exempt(&c, false).unwrap();
    // precondition: account 2 is bankrupt, unlocked, still holding its leg on asset 1
    assert!(
        a.accts[2].legs.iter().any(|l| l.active != 0)
            && a.accts[2].pnl.get() < 0
            && a.accts[2].liquidation_lock == 0
    );
    let r = a.op("wind_down", |m, ac| {
        m.wind_down_adl_position_not_atomic(
            &mut ac[0],
            percolator::AdlWindDownRequestV16 {
                asset_index: 1,
                bound: percolator::AdlWindDownBoundV16::EpisodeExpired,
            },
        )
    });
    assert!(
        r.is_ok(),
        "wind-down precondition must hold on this tree: {r:?}"
    );
    keepers(&mut a, 6);
    let a2 = &a.accts[2];
    let stranded = a2.legs.iter().all(|l| l.active == 0)
        && a2.capital.get() == 0
        && a2.pnl.get() < 0
        && a2.liquidation_lock == 0
        && a2.close_progress.active == 0;
    assert!(!stranded, "tag 104 left bystander 2 flat and unlocked with deficit pnl={} (negative_pnl_account_count {})", a2.pnl.get(), a.header.negative_pnl_account_count.get());
    assert_eq!(
        a.header.negative_pnl_account_count.get(),
        0,
        "negative_pnl_account_count stuck after wind-down"
    );
}

/// Same seed shrunk on PR #431 (A1-04 bankruptcy-only ADL, head 3c6a5a2c): the last op is the
/// tag-104 wind-down that strands account 2. Fails on base fe3927ec and on #431.
fn case3145_pr431() -> Case {
    let p = Params {
        assets: 2,
        accounts: 3,
        mm_bps: 300,
        im_bps: 600,
        fee_bps: 0,
        liq_fee_bps: 0,
        move_bps: 50,
        max_dt: 4,
        funding_max: 100,
    };
    let ops = vec![
        Op::Crank(2),
        Op::Deposit(1, 923743653),
        Op::Step {
            dt: 3,
            moves_bps: [146, 27],
            funding: [60, 3],
        },
        Op::Step {
            dt: 1,
            moves_bps: [-25, 50],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 2,
            seller: 1,
            asset: 1,
            size_q: 492,
            px_off_bps: 16,
            fee_bps: 0,
            lev_x10: 16,
        },
        Op::Wick(1, 3000),
        Op::Wick(1, 1500),
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 0,
            size_q: 213000000,
            px_off_bps: 17,
            fee_bps: 0,
            lev_x10: 25,
        },
        Op::Withdraw(1, 9459383),
        Op::Trade {
            buyer: 2,
            seller: 1,
            asset: 0,
            size_q: 576000000,
            px_off_bps: -9,
            fee_bps: 0,
            lev_x10: 55,
        },
        Op::Liquidate(1, 1),
        Op::Trade {
            buyer: 1,
            seller: 0,
            asset: 0,
            size_q: 18975000000,
            px_off_bps: -11,
            fee_bps: 0,
            lev_x10: 65,
        },
        Op::Trade {
            buyer: 2,
            seller: 1,
            asset: 0,
            size_q: 269,
            px_off_bps: -18,
            fee_bps: 0,
            lev_x10: 66,
        },
        Op::Step {
            dt: 2,
            moves_bps: [-100, 100],
            funding: [0, -35],
        },
        Op::Step {
            dt: 4,
            moves_bps: [-200, 200],
            funding: [0, 28],
        },
        Op::CrankCp(2, 1, 0, 2),
        Op::Convert(0),
        Op::Wick(0, 500),
        Op::Step {
            dt: 4,
            moves_bps: [200, 200],
            funding: [-19, 0],
        },
        Op::Trade {
            buyer: 2,
            seller: 1,
            asset: 1,
            size_q: 3,
            px_off_bps: 15,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::Trade {
            buyer: 0,
            seller: 1,
            asset: 1,
            size_q: 37123,
            px_off_bps: 15,
            fee_bps: 0,
            lev_x10: 84,
        },
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 1,
            size_q: 5606000000,
            px_off_bps: 12,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::WindDown(0, 1),
        Op::Crank(2),
        Op::Deposit(1, 409146081),
        Op::Step {
            dt: 3,
            moves_bps: [150, 150],
            funding: [65, 0],
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [0, 91],
        },
        Op::RecoveryClose(1, 0),
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 1,
            size_q: 599000000,
            px_off_bps: -17,
            fee_bps: 0,
            lev_x10: 161,
        },
        Op::WithdrawAll(0),
        Op::CloseOut {
            i: 2,
            j: 0,
            asset: 0,
            px_off_bps: 2,
        },
        Op::Step {
            dt: 4,
            moves_bps: [200, 200],
            funding: [0, -31],
        },
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 1,
            size_q: 138,
            px_off_bps: -16,
            fee_bps: 0,
            lev_x10: 23,
        },
        Op::Step {
            dt: 3,
            moves_bps: [150, 150],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 1,
            size_q: 8,
            px_off_bps: 1,
            fee_bps: 0,
            lev_x10: 127,
        },
        Op::Step {
            dt: 1,
            moves_bps: [8, 15],
            funding: [75, 39],
        },
        Op::Wick(0, -1500),
        Op::Liquidate(2, 0),
        Op::Convert(0),
        Op::Step {
            dt: 4,
            moves_bps: [200, 200],
            funding: [-87, 27],
        },
        Op::CrankCp(2, 1, 0, 0),
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 0,
            size_q: 28,
            px_off_bps: -14,
            fee_bps: 0,
            lev_x10: 29,
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [0, 0],
        },
        Op::WindDown(0, 1),
        Op::Wick(0, -1500),
        Op::Trade {
            buyer: 0,
            seller: 2,
            asset: 0,
            size_q: 71005,
            px_off_bps: 1,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::Deposit(1, 712839352),
        Op::WindDown(1, 0),
        Op::Liquidate(2, 1),
        Op::Step {
            dt: 3,
            moves_bps: [150, 150],
            funding: [0, -18],
        },
        Op::Liquidate(2, 0),
        Op::Trade {
            buyer: 0,
            seller: 1,
            asset: 1,
            size_q: 850000000,
            px_off_bps: 19,
            fee_bps: 0,
            lev_x10: 92,
        },
        Op::Liquidate(2, 0),
        Op::Liquidate(1, 1),
        Op::Withdraw(0, 34918124),
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [8, 27],
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [-46, 0],
        },
        Op::Refresh(2),
        Op::Deposit(1, 985411491),
        Op::Refresh(2),
        Op::RecoveryClose(1, 0),
        Op::RecoveryClose(0, 0),
        Op::Trade {
            buyer: 0,
            seller: 2,
            asset: 0,
            size_q: 19709000000,
            px_off_bps: 16,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::Step {
            dt: 4,
            moves_bps: [-200, 200],
            funding: [-26, 85],
        },
        Op::Liquidate(2, 0),
        Op::Trade {
            buyer: 0,
            seller: 2,
            asset: 0,
            size_q: 1,
            px_off_bps: 10,
            fee_bps: 0,
            lev_x10: 172,
        },
        Op::Trade {
            buyer: 2,
            seller: 1,
            asset: 1,
            size_q: 5,
            px_off_bps: 16,
            fee_bps: 0,
            lev_x10: 45,
        },
        Op::Step {
            dt: 2,
            moves_bps: [-19, 100],
            funding: [0, 0],
        },
        Op::Liquidate(0, 1),
        Op::Step {
            dt: 2,
            moves_bps: [-100, 100],
            funding: [32, 44],
        },
        Op::WindDown(0, 1),
        Op::Liquidate(0, 1),
        Op::Deposit(1, 190345268),
        Op::Trade {
            buyer: 1,
            seller: 0,
            asset: 0,
            size_q: 15476000000,
            px_off_bps: -15,
            fee_bps: 0,
            lev_x10: 159,
        },
        Op::Step {
            dt: 4,
            moves_bps: [-43, 200],
            funding: [17, 6],
        },
        Op::Step {
            dt: 2,
            moves_bps: [-100, 100],
            funding: [-100, 73],
        },
        Op::Trade {
            buyer: 0,
            seller: 2,
            asset: 0,
            size_q: 224000000,
            px_off_bps: -15,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::Step {
            dt: 3,
            moves_bps: [-150, 0],
            funding: [-53, 0],
        },
        Op::Liquidate(1, 1),
        Op::Step {
            dt: 1,
            moves_bps: [-50, 50],
            funding: [-84, 0],
        },
        Op::CrankCp(0, 2, 0, 2),
        Op::Refresh(1),
        Op::WithdrawAll(1),
        Op::Step {
            dt: 4,
            moves_bps: [-200, 200],
            funding: [0, 0],
        },
        Op::Withdraw(2, 22298730),
        Op::CrankCp(1, 2, 0, 2),
        Op::Step {
            dt: 3,
            moves_bps: [-134, -150],
            funding: [0, 91],
        },
        Op::WithdrawAll(2),
        Op::Liquidate(0, 1),
        Op::Crank(0),
        Op::Refresh(0),
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 1,
            size_q: 407000000,
            px_off_bps: -6,
            fee_bps: 0,
            lev_x10: 130,
        },
        Op::Step {
            dt: 2,
            moves_bps: [43, -100],
            funding: [89, -70],
        },
        Op::Deposit(1, 777683909),
        Op::Step {
            dt: 2,
            moves_bps: [-76, -100],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 1,
            size_q: 8,
            px_off_bps: -4,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::RecoveryClose(2, 0),
        Op::WindDown(2, 0),
        Op::Step {
            dt: 4,
            moves_bps: [-200, -200],
            funding: [-81, 0],
        },
        Op::Step {
            dt: 4,
            moves_bps: [-200, -200],
            funding: [-33, -12],
        },
        Op::WindDown(0, 1),
    ];
    Case {
        p,
        deposits: vec![4000000000, 562569, 30000000],
        ops,
    }
}

#[test]
fn c4_pr431_witness_winddown_must_not_strand_bystander() {
    let c = case3145_pr431();
    let mut before = c.clone();
    let last = before.ops.pop();
    assert!(matches!(last, Some(Op::WindDown(..))));
    let w0 = play(&before, false).unwrap();
    let mut w = w0.clone();
    if let Some(Op::WindDown(i, a)) = last {
        let r = w.op("wind_down", |m, ac| {
            m.wind_down_adl_position_not_atomic(
                &mut ac[i],
                percolator::AdlWindDownRequestV16 {
                    asset_index: a,
                    bound: percolator::AdlWindDownBoundV16::EpisodeExpired,
                },
            )
        });
        if let Err(e) = &r {
            // This tree refuses the PR #431 witness's final wind-down with NonProgress, so the
            // C4 shape cannot arise through this path here (the main witness above covers this
            // tree). Pinned exactly: any other error fails, and if the wind-down is ever
            // accepted the strand checks below run.
            assert_eq!(
                format!("{e:?}"),
                "NonProgress",
                "unexpected wind-down refusal"
            );
            return;
        }
    }
    keepers(&mut w, 6);
    for k in 0..w.accts.len() {
        let had_leg = w0.accts[k].legs.iter().any(|l| l.active != 0);
        let a2 = &w.accts[k];
        let stranded = had_leg
            && a2.legs.iter().all(|l| l.active == 0)
            && a2.capital.get() == 0
            && a2.pnl.get() < 0
            && a2.liquidation_lock == 0
            && a2.close_progress.active == 0;
        assert!(!stranded, "tag 104 left account {k} flat and unlocked with deficit pnl={} (negative_pnl_account_count {})", a2.pnl.get(), w.header.negative_pnl_account_count.get());
    }
}
