//! audit3 R1: unlocked ChargeDomain branch of resolve_flat_unattributed_deficit_locally.
#![cfg(feature = "fuzz")]
#![allow(dead_code)]
#[path = "audit2_pos_fuzz.rs"]
mod pf;
use pf::{play, Case, Op, Params};

// Op script copied verbatim from tests/audit2_pos_c5_crank_strand.rs (case 4276).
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

// audit3 R1: the unlocked ChargeDomain branch of resolve_flat_unattributed_deficit_locally.
//
// State reached ONLY through public engine steps: the case-4276 script (copied above from
// audit2_pos_c5_crank_strand.rs) leaves account 0 flat, unlocked, capital 0, pnl -51,098,671,
// no close ledger, loss_provenance = Domain(0) (raw 1: asset 0, Long), negative_pnl_account_count 1.
// The only addition is `deposit_domain_insurance_not_atomic` (public) to give the charged
// domain a budget. The domain whose insurance budget is consumed is the winners' side
// (insurance_domain_index(asset, opposite(bankrupt_side))): for Domain(0) = asset 0 Long that
// is domain 1 (asset 0 Short).
const DEFICIT: i128 = -51_098_671;

struct Snap {
    ins: u128,
    vault: u128,
    c_tot: u128,
    neg: u64,
    bud: [u128; 2],
    spent: [u128; 2],
    b: [u128; 2],
    others_pnl: Vec<i128>,
}

fn snap(w: &pf::W) -> Snap {
    let e = &w.markets[0].engine;
    Snap {
        ins: w.header.insurance.get(),
        vault: w.header.vault.get(),
        c_tot: w.header.c_tot.get(),
        neg: w.header.negative_pnl_account_count.get() as u64,
        bud: [
            e.insurance_domain_budget_long.get(),
            e.insurance_domain_budget_short.get(),
        ],
        spent: [
            e.insurance_domain_spent_long.get(),
            e.insurance_domain_spent_short.get(),
        ],
        b: [e.asset.b_long_num.get(), e.asset.b_short_num.get()],
        others_pnl: w.accts.iter().skip(1).map(|a| a.pnl.get()).collect(),
    }
}

fn setup(d0_budget: u128, d1_budget: u128) -> pf::W {
    let mut w = play(&case4276(), false).unwrap();
    w.op("ins0", |m, _| {
        m.deposit_domain_insurance_not_atomic(0, d0_budget)
    })
    .unwrap();
    w.op("ins1", |m, _| {
        m.deposit_domain_insurance_not_atomic(1, d1_budget)
    })
    .unwrap();
    w.ext_in += d0_budget + d1_budget; // harness conservation bookkeeping for the external deposits
    let a = &w.accts[0];
    assert!(a.legs.iter().all(|l| l.active == 0), "flat");
    assert_eq!(a.capital.get(), 0);
    assert_eq!(a.pnl.get(), DEFICIT);
    assert_eq!(a.liquidation_lock, 0, "unlocked");
    assert_eq!(a.close_progress.active, 0, "no open close ledger");
    assert_eq!(a.loss_provenance.get(), 1, "Domain(0)");
    assert_eq!(w.header.negative_pnl_account_count.get(), 1);
    assert!(w.violations().is_empty(), "{:?}", w.violations());
    w
}

fn check_common(w: &pf::W, pre: &Snap, post: &Snap) {
    let a = &w.accts[0];
    assert_eq!(a.pnl.get(), 0, "pnl ends at exactly 0");
    assert_eq!(a.capital.get(), 0);
    assert_eq!(a.loss_provenance.get(), 0, "record cleared");
    assert_eq!(post.neg, 0, "negative_pnl_account_count released");
    assert_eq!(pre.neg, 1);
    assert_eq!(post.vault, pre.vault, "vault unchanged");
    assert_eq!(post.c_tot, pre.c_tot, "c_tot unchanged");
    assert_eq!(
        post.others_pnl, pre.others_pnl,
        "no other account's pnl moves"
    );
    assert_eq!(post.bud, pre.bud, "budgets never change on a charge");
    // The write-off itself opens no h-lock event, but here the winners still hold positive
    // claims (pnl_pos_tot > 0), so the claim conjunct keeps the group h-lock armed; it clears
    // through try_clear once they realize. Pinned so a change either way is seen.
    assert_eq!(
        w.header.bankruptcy_hlock_active, 1,
        "h-lock held by the claim term"
    );
    assert!(w.violations().is_empty(), "{:?}", w.violations());
    w.validate().unwrap();
}

fn touches() -> Vec<(&'static str, fn(&mut pf::W))> {
    vec![
        ("refresh", |w| {
            w.refresh(0).unwrap();
        }),
        // NOTE: permissionless_auto_crank on account 0 selects NoAction in this state (does not
        // reach the settlement core), so it is not a touch path here.
    ]
}

/// (a) the charged domain's insurance covers the whole deficit: B untouched.
#[test]
fn r1_unlocked_charge_domain_insurance_covers_deficit() {
    for (name, touch) in touches() {
        let mut w = setup(7_000_000, 100_000_000);
        let pre = snap(&w);
        touch(&mut w);
        let post = snap(&w);
        check_common(&w, &pre, &post);
        let used = DEFICIT.unsigned_abs();
        assert_eq!(
            pre.ins - post.ins,
            used,
            "{name}: insurance down by |deficit|"
        );
        assert_eq!(
            post.spent[1] - pre.spent[1],
            used,
            "{name}: charged domain spent up by same"
        );
        assert_eq!(
            post.spent[0], pre.spent[0],
            "{name}: sibling domain spent unchanged"
        );
        assert_eq!(post.b, pre.b, "{name}: B untouched");
    }
}

/// (b) the charged domain's insurance (7,000,000) is smaller than the deficit: it is used in
/// full, the remainder is booked via B on the winners where one step can (nothing here: no
/// opposing OI remains, B indices stay 0) and the rest is written off; pnl 0, vault unchanged.
#[test]
fn r1_unlocked_charge_domain_insurance_short() {
    for (name, touch) in touches() {
        let mut w = setup(100_000_000, 7_000_000);
        let pre = snap(&w);
        touch(&mut w);
        let post = snap(&w);
        check_common(&w, &pre, &post);
        assert_eq!(
            pre.ins - post.ins,
            7_000_000,
            "{name}: insurance used = domain available"
        );
        assert_eq!(post.spent[1] - pre.spent[1], 7_000_000, "{name}");
        assert_eq!(
            post.spent[0], pre.spent[0],
            "{name}: sibling domain spent unchanged"
        );
        assert_eq!(
            post.b, pre.b,
            "{name}: observed: no B booked (no opposing OI)"
        );
    }
}
