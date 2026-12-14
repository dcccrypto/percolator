//! upfile2 C-4 (upstream aeyakovenko/percolator#289): forfeit_recovery_leg capped the loser's
//! credited loss at support_gap + provider_receivable, which a live Fresh provider bucket makes 0,
//! so the provider lost the principal the winner drew and terminal close retired the loser's
//! paid loss. Fixed (engfix5): a domain with live funded backing takes the whole forfeit loss.
//! Every scenario asserts the fixed outcome: Alice 2,500,000, Carol 1,500,000, provider Dan
//! 500,000 back, nothing retired, and conservation (deposits in == everything out).
//! Public *_not_atomic engine entry points only (kf_world::World), honest genesis, no state writes.
#![cfg(feature = "fuzz")]

mod kf_world;

use kf_world::World;
use percolator::{TradeRequestV16, V16Error, BOUND_SCALE, POS_SCALE, PUBLIC_B_CHUNK_ATOMS};

const ALICE: usize = 0; // long 10, winner +500,000
const CAROL: usize = 1; // short 10, loser -500,000, stays solvent (cap 2,000,000)

fn move_price(w: &mut World, asset: usize, target: u64) {
    while w.px[asset] != target {
        let cur = w.px[asset];
        let d = (cur / 30).max(1);
        let next = if target > cur {
            (cur + d).min(target)
        } else {
            cur.saturating_sub(d).max(target)
        };
        w.step(asset, next, 0);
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

fn build(provider: u128) -> World {
    let mut w = World::with_config(1, &[2_000_000, 2_000_000], |cfg| {
        cfg.initial_margin_bps = 1_000;
        cfg.maintenance_margin_bps = 500;
        cfg.max_price_move_bps_per_slot = 400;
        cfg.max_abs_funding_e9_per_slot = 0;
        cfg.h_min = 0;
        cfg.h_max = 100;
    });
    if provider != 0 {
        // Dan: Fresh counterparty backing on (asset 0, short) = domain 1
        w.provider_deposit(1, provider);
    }
    trade(&mut w, ALICE, CAROL, 0, 10 * (POS_SCALE as i128)).unwrap();
    move_price(&mut w, 0, 1_050_000);
    let slot = w.slot;
    w.op(|m, _| m.force_asset_recovery_not_atomic(0, slot))
        .unwrap();
    w
}

fn state(w: &mut World, tag: &str) {
    let (a_cap, c_cap, a_pnl, c_pnl, vault, c_tot, ins, fresh, recv) = w
        .op(|m, a| {
            let s = m.markets[0].engine.source_credit_short.try_to_runtime()?;
            Ok((
                a[ALICE].header.capital.get(),
                a[CAROL].header.capital.get(),
                a[ALICE].header.pnl.get(),
                a[CAROL].header.pnl.get(),
                m.header.vault.get(),
                m.header.c_tot.get(),
                m.header.insurance.get(),
                s.fresh_reserved_backing_num / BOUND_SCALE,
                s.provider_receivable_num / BOUND_SCALE,
            ))
        })
        .unwrap();
    println!("[{tag}] alice_cap={a_cap} alice_pnl={a_pnl} carol_cap={c_cap} carol_pnl={c_pnl} vault={vault} c_tot={c_tot} ins={ins} d1_fresh_reserved={fresh} d1_provider_receivable={recv}");
}

const DEPOSITS: u128 = 2_000_000 + 2_000_000;

/// Wind down and assert the fixed outcome. `provider_live` is what Dan already withdrew in Live,
/// `provider` the backing he deposited.
fn end(w: &mut World, tag: &str, provider: u128, provider_live: u128) -> (u128, u128) {
    let wd = w.wind_down(&[ALICE, CAROL]);
    println!(
        "[{tag}] WIND_DOWN provider_out={:?} payouts={:?} retired={} insurance={} vault_end={}",
        wd.provider_out, wd.payouts, wd.retired, wd.insurance, wd.vault_end
    );
    assert_eq!(
        wd.payouts,
        vec![2_500_000, 1_500_000],
        "{tag}: trader payouts"
    );
    assert_eq!(
        wd.provider_out[1] + provider_live,
        provider,
        "{tag}: provider made whole"
    );
    assert_eq!(wd.retired, 0, "{tag}: nothing retired");
    assert_eq!(wd.vault_end, 0, "{tag}: vault drained");
    let out: u128 = wd.payouts.iter().sum::<u128>()
        + wd.provider_out.iter().sum::<u128>()
        + provider_live
        + wd.insurance
        + wd.retired;
    assert_eq!(out, DEPOSITS + provider, "{tag}: conservation");
    (wd.provider_out[1], wd.retired)
}

/// CONTROL: same history, the pair is closed with force_close_recovery_pair (no forfeit).
#[test]
fn c4_control_pair_close() {
    let mut w = build(500_000);
    w.op(|m, a| {
        let (l, r) = a.split_at_mut(1);
        m.force_close_recovery_pair_not_atomic(&mut l[0], &mut r[0], 0, 10 * POS_SCALE)
    })
    .unwrap();
    let conv = w
        .op(|m, a| m.convert_released_pnl_to_capital_not_atomic(&mut a[ALICE]))
        .unwrap();
    println!("[C4 CONTROL] alice converted {conv}");
    state(&mut w, "C4 CONTROL after convert");
    let wd1 = w.op(|m, _| m.withdraw_fresh_counterparty_backing_not_atomic(1, 500_000));
    println!("[C4 CONTROL] provider withdraw 500000 live -> {wd1:?}");
    assert!(wd1.is_ok());
    end(&mut w, "C4 CONTROL", 500_000, 500_000);
}

/// TRIGGER: winner refreshed, loser exits with forfeit_recovery_leg, winner converts.
#[test]
fn c4_trigger_forfeit_loser_first() {
    let mut w = build(500_000);
    w.crank(ALICE);
    w.op(|m, a| m.forfeit_recovery_leg_not_atomic(&mut a[CAROL], 0, PUBLIC_B_CHUNK_ATOMS))
        .unwrap();
    state(&mut w, "C4 TRIGGER after carol forfeit");
    w.op(|m, a| m.forfeit_recovery_leg_not_atomic(&mut a[ALICE], 0, PUBLIC_B_CHUNK_ATOMS))
        .unwrap();
    w.refresh(ALICE);
    let conv = w
        .op(|m, a| m.convert_released_pnl_to_capital_not_atomic(&mut a[ALICE]))
        .unwrap();
    println!("[C4 TRIGGER] alice converted {conv}");
    state(&mut w, "C4 TRIGGER after convert");
    let wd1 = w.op(|m, _| m.withdraw_fresh_counterparty_backing_not_atomic(1, 1));
    println!("[C4 TRIGGER] provider withdraw 1 live -> {wd1:?}");
    assert_eq!(conv, 500_000);
    assert_eq!(
        wd1,
        Ok(()),
        "carol's paid loss backs domain 1, so Dan can withdraw in Live"
    );
    end(&mut w, "C4 TRIGGER", 500_000, 1);
}

/// Order variant: winner converts first (draws provider principal), then loser forfeits.
#[test]
fn c4_trigger_winner_converts_first() {
    let mut w = build(500_000);
    w.crank(ALICE);
    w.refresh(ALICE);
    let conv = w.op(|m, a| m.convert_released_pnl_to_capital_not_atomic(&mut a[ALICE]));
    println!("[C4 WINNER-FIRST] alice convert before carol exits -> {conv:?}");
    state(&mut w, "C4 WINNER-FIRST after convert");
    w.op(|m, a| m.forfeit_recovery_leg_not_atomic(&mut a[CAROL], 0, PUBLIC_B_CHUNK_ATOMS))
        .unwrap();
    state(&mut w, "C4 WINNER-FIRST after carol forfeit");
    w.op(|m, a| m.forfeit_recovery_leg_not_atomic(&mut a[ALICE], 0, PUBLIC_B_CHUNK_ATOMS))
        .unwrap();
    end(&mut w, "C4 WINNER-FIRST", 500_000, 0);
}

/// Honest-crank variant: a keeper cranks both legs before the loser forfeits.
#[test]
fn c4_trigger_both_cranked_first() {
    let mut w = build(500_000);
    w.crank(ALICE);
    w.crank(CAROL);
    state(&mut w, "C4 BOTH-CRANKED before forfeit");
    w.op(|m, a| m.forfeit_recovery_leg_not_atomic(&mut a[CAROL], 0, PUBLIC_B_CHUNK_ATOMS))
        .unwrap();
    w.op(|m, a| m.forfeit_recovery_leg_not_atomic(&mut a[ALICE], 0, PUBLIC_B_CHUNK_ATOMS))
        .unwrap();
    w.refresh(ALICE);
    let conv = w.op(|m, a| m.convert_released_pnl_to_capital_not_atomic(&mut a[ALICE]));
    println!("[C4 BOTH-CRANKED] alice convert -> {conv:?}");
    assert_eq!(conv, Ok(500_000));
    end(&mut w, "C4 BOTH-CRANKED", 500_000, 0);
}

/// No-provider variant (reviewer: delay only). Loser forfeits before winner refreshes.
#[test]
fn c4_no_provider_forfeit_before_refresh() {
    let mut w = build(0);
    w.op(|m, a| m.forfeit_recovery_leg_not_atomic(&mut a[CAROL], 0, PUBLIC_B_CHUNK_ATOMS))
        .unwrap();
    w.crank(ALICE);
    w.op(|m, a| m.forfeit_recovery_leg_not_atomic(&mut a[ALICE], 0, PUBLIC_B_CHUNK_ATOMS))
        .unwrap();
    w.refresh(ALICE);
    let conv = w.op(|m, a| m.convert_released_pnl_to_capital_not_atomic(&mut a[ALICE]));
    println!("[C4 NO-PROVIDER] live convert -> {conv:?}");
    end(&mut w, "C4 NO-PROVIDER", 0, 0);
}
