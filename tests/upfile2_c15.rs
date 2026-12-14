//! upfile2 C-15 (upstream aeyakovenko/percolator#288): insurance that covered a bankrupt loser's
//! deficit was not booked into the loss domain backing the winner's claims, so a Live convert paid
//! the winner only from the loser's seized capital, burned the rest of the face, and terminal
//! close handed the insurance payment back to insurance. Fixed (engfix5): the insured amount backs
//! the loss domain like the loser's capital. Every scenario asserts that a Live convert pays the
//! winner exactly what waiting for resolution pays, insurance pays the deficit exactly once, and
//! conservation (deposits + insurance + provider backing in == everything out).
//! Public *_not_atomic engine entry points only (kf_world::World), honest genesis, no state writes.
#![cfg(feature = "fuzz")]

mod kf_world;

use kf_world::World;
use percolator::{TradeRequestV16, V16Error, BOUND_SCALE, POS_SCALE};

const ALICE: usize = 0; // long 10, winner
const CAROL: usize = 1; // short 10, goes bankrupt
const INS: u128 = 5_000_000; // insurance in domain 0 (asset 0 long side pays short bankruptcies)
const ALICE_DEP: u128 = 2_000_000;

fn move_price(w: &mut World, asset: usize, target: u64, crank_each: &[usize]) {
    while w.px[asset] != target {
        let cur = w.px[asset];
        let d = (cur / 30).max(1);
        let next = if target > cur {
            (cur + d).min(target)
        } else {
            cur.saturating_sub(d).max(target)
        };
        w.step(asset, next, 0);
        for &i in crank_each {
            w.crank(i);
        }
    }
}

fn trade(
    w: &mut World,
    buyer: usize,
    seller: usize,
    asset: usize,
    size_q: i128,
) -> Result<(), V16Error> {
    let px = w.px[asset];
    w.op(|m, a| {
        let (l, r) = a.split_at_mut(seller);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut l[buyer],
            &mut r[0],
            TradeRequestV16 {
                asset_index: asset,
                size_q,
                exec_price: px,
                fee_bps: 0,
            },
            false,
        )
        .map(|_| ())
    })
}

fn snap(w: &mut World, tag: &str) {
    let r = w
        .op(|m, a| {
            let s = m.markets[0].engine.source_credit_short.try_to_runtime()?;
            Ok((
                a[ALICE].header.capital.get(),
                a[ALICE].header.pnl.get(),
                a[CAROL].header.capital.get(),
                a[CAROL].header.pnl.get(),
                m.header.vault.get(),
                m.header.c_tot.get(),
                m.header.insurance.get(),
                s.fresh_reserved_backing_num / BOUND_SCALE,
            ))
        })
        .unwrap();
    let b1 = w.bucket(1);
    let (spent0, spent1) = (w.domain(0), w.domain(1));
    let ins_rem0 = w.op(|m, _| m.domain_insurance_budget_remaining(0)).unwrap();
    println!("[{tag}] alice_cap={} alice_pnl={} carol_cap={} carol_pnl={} vault={} c_tot={} insurance={} d1_fresh_reserved={} d1_unliened={} ins_budget_rem_d0={} d0(claims,fresh)={:?} d1(claims,fresh)={:?} alice_pos={:?} carol_pos={:?}",
        r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, b1.fresh_unliened_backing_num / BOUND_SCALE, ins_rem0, spent0, spent1, w.pos[ALICE], w.pos[CAROL]);
}

/// Common history: Alice long 10 vs Carol short 10 at 1.00, insurance 5,000,000 in domain 0.
/// Price 1.00 -> 1.30. `crank_carol`: keeper refreshes Carol on every step (honest cranking)
/// vs. Carol left stale until the end (keeper lag / gap move).
fn build_with(carol_cap: u128, crank_carol: bool, ins: u128, provider: u128) -> World {
    let mut w = World::with_config(1, &[ALICE_DEP, carol_cap], |cfg| {
        cfg.initial_margin_bps = 1_000;
        cfg.maintenance_margin_bps = 500;
        cfg.max_price_move_bps_per_slot = 400;
        cfg.max_abs_funding_e9_per_slot = 0;
        cfg.h_min = 0;
        cfg.h_max = 10;
    });
    w.op(|m, _| m.deposit_domain_insurance_not_atomic(0, ins))
        .unwrap();
    if provider != 0 {
        // Dan: Fresh counterparty backing on (asset 0, short) = domain 1, Carol's loss domain
        w.provider_deposit(1, provider);
    }
    trade(&mut w, ALICE, CAROL, 0, 10 * (POS_SCALE as i128)).unwrap();
    let ck: Vec<usize> = if crank_carol { vec![CAROL] } else { vec![] };
    move_price(&mut w, 0, 1_300_000, &ck);
    w.crank(CAROL); // liquidation of Carol (permissionless auto-crank picks it)
    w.crank(ALICE);
    w
}

/// Wind down; returns (alice payout, insurance at end, provider out). Asserts conservation.
fn wd(w: &mut World, tag: &str, deposits_in: u128) -> (u128, u128, u128) {
    let wd = w.wind_down(&[ALICE, CAROL]);
    println!(
        "[{tag}] WIND_DOWN payouts={:?} provider_out={:?} retired={} insurance={} vault_end={}",
        wd.payouts, wd.provider_out, wd.retired, wd.insurance, wd.vault_end
    );
    // Insurance stays in the vault after terminal close, so the vault ends holding exactly it.
    assert_eq!(
        wd.vault_end, wd.insurance,
        "{tag}: nothing but insurance left in the vault"
    );
    let out = wd.payouts.iter().sum::<u128>()
        + wd.provider_out.iter().sum::<u128>()
        + wd.retired
        + wd.vault_end;
    assert_eq!(out, deposits_in, "{tag}: conservation");
    (wd.payouts[ALICE], wd.insurance, wd.provider_out[1])
}

fn age(w: &mut World, slots: u64) {
    let px = w.px[0];
    for _ in 0..slots {
        w.step(0, px, 0);
    }
}

struct Outcome {
    live: (u128, u128, u128),
    ctl: (u128, u128, u128),
    conv: Result<u128, V16Error>,
}

/// TRIGGER (Alice converts released PnL in Live `wait` slots after the liquidation) and CONTROL
/// (same history, no Live convert), each wound down.
fn run_with(tag: &str, carol_cap: u128, ins: u128, provider: u128, wait: u64) -> Outcome {
    let deposits_in = ALICE_DEP + carol_cap + ins + provider;
    let mut w = build_with(carol_cap, false, ins, provider);
    snap(&mut w, &format!("{tag} after liquidation"));
    age(&mut w, wait);
    w.crank(ALICE);
    let conv = w.convert(ALICE);
    println!("[{tag} LIVE] wait={wait} alice convert -> {conv:?}");
    snap(&mut w, &format!("{tag} LIVE after convert"));
    let live = wd(&mut w, &format!("{tag} LIVE"), deposits_in);

    let mut w = build_with(carol_cap, false, ins, provider);
    age(&mut w, wait);
    w.crank(ALICE);
    let ctl = wd(&mut w, &format!("{tag} CONTROL"), deposits_in);
    println!("[{tag} SUMMARY] live (alice, insurance, provider)={live:?} control={ctl:?}");
    Outcome { live, ctl, conv }
}

/// Same payout and insurance whether or not Alice converts in Live.
fn assert_convert_neutral(o: &Outcome) {
    assert_eq!(
        o.live, o.ctl,
        "Live convert must not change who pays the insured deficit"
    );
}

/// Alice long 10 at 1.00 -> 1.30 = +3,000,000; Carol pays 1,000,000 of capital, insurance pays the
/// 2,000,000 deficit. Alice is owed 5,000,000; insurance ends at 3,000,000 (paid once).
#[test]
fn c15_stale_loser_convert_immediately() {
    let o = run_with("C15 STALE wait0", 1_000_000, INS, 0, 0);
    assert_convert_neutral(&o);
    assert_eq!(o.live.0, 5_000_000, "alice paid capital + full PnL");
    assert_eq!(
        o.live.1,
        INS - 2_000_000,
        "insurance paid the deficit exactly once"
    );
    assert!(
        matches!(o.conv, Ok(c) if c >= 2_999_999),
        "Live convert pays the insured face: {:?}",
        o.conv
    );
}

#[test]
fn c15_stale_loser_convert_after_5() {
    let o = run_with("C15 STALE wait5", 1_000_000, INS, 0, 5);
    assert_convert_neutral(&o);
    assert_eq!(o.live.0, 5_000_000);
    assert_eq!(o.live.1, INS - 2_000_000);
}

/// Control: the loser-funded bucket has lapsed, the convert is refused and Alice is paid at
/// resolution (unchanged by the fix).
#[test]
fn c15_stale_loser_convert_after_lapse() {
    let o = run_with("C15 STALE wait12", 1_000_000, INS, 0, 12);
    assert_convert_neutral(&o);
    assert_eq!(o.conv, Err(V16Error::LockActive));
    assert_eq!(o.live.0, 5_000_000);
    assert_eq!(o.live.1, INS - 2_000_000);
}

/// Partial insurance: 1,000,000 covers half the deficit, the rest is socialized onto Alice.
/// A Live convert must still pay what resolution pays, and insurance is spent in full once.
#[test]
fn c15_partial_insurance_convert_neutral() {
    let o = run_with("C15 PARTIAL", 1_000_000, 1_000_000, 0, 0);
    assert_convert_neutral(&o);
    assert_eq!(
        o.live.1, 0,
        "all 1,000,000 of insurance spent, none recredited"
    );
}

/// Provider Dan has 500,000 of Fresh backing on Carol's loss domain (live funded): the insured
/// deficit is booked in full, Alice is paid the same as at resolution and Dan is made whole.
#[test]
fn c15_with_provider_convert_neutral() {
    let o = run_with("C15 PROVIDER", 1_000_000, INS, 500_000, 0);
    assert_convert_neutral(&o);
    assert_eq!(o.live.0, 5_000_000);
    assert_eq!(o.live.1, INS - 2_000_000);
    assert_eq!(o.live.2, 500_000, "provider made whole");
}

// Not carried over from upfile2: `c15_cranked_loser_convert_immediately` (Carol cranked every
// step, no insured deficit). On this fork the liquidation crank of that solvent-but-under-margin
// account is refused with NonProgress by the S1(a) unmatched-liquidation rule, on 44a427a9 as on
// the fix, so it is not a control for this bug (upfile2 RESULT.md "OURS").
