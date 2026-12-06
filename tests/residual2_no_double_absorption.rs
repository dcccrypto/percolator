//! residual2-d5d3ee7: a bankrupt account's residual is absorbed exactly once, whichever way the
//! account left its position, and the only value a resolved market can leave behind is backing
//! a provider let lapse.
//!
//! The setup is the asset-1 half of `s2_late_debt_beyond_gap_still_reaches_underpaid_receipt_holders`
//! (tests/v16_resolved_loss_provider_domain.rs), with its asset-0 half kept for the provider.
//! - Asset 0: winners 0 (face 100) and 2 (face 150) against debtors 1 and 3. Provider domain 1
//!   holds 150 of backing that expires at slot 21.
//! - Asset 1: winner 4 (face 200) against loser 5, who deposited only 50 and so owes a residual
//!   of 150. Domain 3 holds 1 of backing that expires at slot 13, the resolution slot.
//!
//! Loser 5 leaves its position in one of three ways:
//! - `RefreshThenClose`: refreshes realize the loss, then a trade closes the leg flat. This is the
//!   k-trade path of #418; on base it opened no ledger (the gap).
//! - `OneTradeClose`: the closing trade realizes the loss and opens the close ledger in Live.
//! - `HeldToResolution`: no Live close; the loss is booked at resolution.
//!
//! Findings pinned here:
//! 1. In every path the residual is booked by B on winner 4, in full, once. The ledger shows
//!    `b_loss_booked == 150`, and support, insurance and explicit loss are all zero. The three
//!    paths pay out identically.
//! 2. The value a drained market keeps is exactly the provider backing that lapsed unwithdrawn
//!    (150 + 1). It stays the same with no bankruptcy at all, so it is not a second absorption
//!    of the residual.
//! 3. A provider that withdraws its resolved surplus before expiry recovers all 150. Only the 1
//!    on domain 3 is left, forfeited when its bucket expired at resolution.
//!
//! Conservation holds throughout: payouts + provider withdrawals + what remains in the vault ==
//! deposits + backing.
use percolator::{
    EngineAssetSlotV16Account, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    PortfolioAccountV16Account, PortfolioV16ViewMut, ProvenanceHeaderV16,
    ProvenanceHeaderV16Account, ResolvedCloseOutcomeV16, TradeRequestV16, V16Config, BOUND_SCALE,
    POS_SCALE,
};

const PROVIDER_DOMAIN: usize = 1;
const FACE: [u128; 6] = [100, 0, 150, 0, 200, 0];
const BACKING: u128 = 150;
const DOMAIN3_BACKING: u128 = 1;
const EXPIRY: u64 = 21;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoserPath {
    RefreshThenClose,
    OneTradeClose,
    HeldToResolution,
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    paid: [u128; 6],
    provider_withdrawn: u128,
    left_in_vault: u128,
    /// a5's close ledger after it closed: (support, insurance, B booked, explicit loss).
    ledger5: (u128, u128, u128, u128),
}

fn account_fixture(seed: u8) -> PortfolioAccountV16Account {
    let header = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
        [1; 32], [seed; 32], [3; 32],
    ));
    let mut account = PortfolioAccountV16Account::default();
    account.init_empty_in_place(header).unwrap();
    account
}

fn senior_ok(m: &MarketGroupV16ViewMut<'_, u64>) {
    m.validate_shape().unwrap();
    let h = &m.header;
    let senior = h.c_tot.get()
        + h.insurance.get()
        + h.backing_provider_earnings_total.get()
        + h.source_fresh_backing_total_num.get() / BOUND_SCALE;
    assert!(
        h.vault.get() >= senior,
        "vault {} < senior {senior}",
        h.vault.get()
    );
}

fn run(path: LoserPath, deposit5: u128, provider_exits: bool) -> Outcome {
    let deposits: [u128; 6] = [1_000, 200, 1_000, 300, 1_000, deposit5];
    let mut cfg = V16Config::public_user_fund_with_market_slots(2, 2, 0, 10);
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 1_000;
    cfg.max_price_move_bps_per_slot = 500;
    let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 2, 0).unwrap();
    let mut markets = vec![
        Market::new(0, EngineAssetSlotV16Account::default()),
        Market::new(0, EngineAssetSlotV16Account::default()),
    ];
    header
        .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, 100, 1)
        .unwrap();
    header
        .activate_empty_asset_slot_not_atomic(1, &mut markets[1].engine, 100, 2)
        .unwrap();
    let mut hs: Vec<_> = (0..6).map(|i| account_fixture(100 + i as u8)).collect();
    let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
    let mut a: Vec<_> = hs.iter_mut().map(PortfolioV16ViewMut::new).collect();
    m.accrue_asset_to_not_atomic(0, 2, 100, 0, true).unwrap();
    for i in 0..6 {
        m.deposit_not_atomic(&mut a[i], deposits[i]).unwrap();
    }
    m.deposit_fresh_counterparty_backing_not_atomic(PROVIDER_DOMAIN, BACKING, EXPIRY)
        .unwrap();
    m.deposit_fresh_counterparty_backing_not_atomic(3, DOMAIN3_BACKING, 13)
        .unwrap();
    let total_in: u128 = deposits.iter().sum::<u128>() + BACKING + DOMAIN3_BACKING;
    for w in [0usize, 2, 4] {
        let (l, r) = a.split_at_mut(w + 1);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut l[w],
            &mut r[0],
            TradeRequestV16 {
                asset_index: usize::from(w == 4),
                size_q: (FACE[w] / 50 * POS_SCALE) as i128,
                exec_price: 100,
                fee_bps: 0,
            },
            true,
        )
        .unwrap();
    }
    for (step, mark) in (105..=150u64).step_by(5).enumerate() {
        let slot = 3 + step as u64;
        for asset in 0..2 {
            m.set_asset_raw_oracle_target_not_atomic(asset, mark)
                .unwrap();
            m.accrue_asset_to_not_atomic(asset, slot, mark, 0, true)
                .unwrap();
        }
        let refresh5 = path == LoserPath::RefreshThenClose;
        for actor in [5usize, 4, 0, 2] {
            if actor == 5 && !refresh5 {
                continue;
            }
            m.full_account_refresh_not_atomic(&mut a[actor]).unwrap();
        }
    }
    if path != LoserPath::HeldToResolution {
        let (l, r) = a.split_at_mut(5);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut l[4],
            &mut r[0],
            TradeRequestV16 {
                asset_index: 1,
                size_q: -((FACE[4] / 50 * POS_SCALE) as i128),
                exec_price: 150,
                fee_bps: 0,
            },
            true,
        )
        .unwrap();
    }
    senior_ok(&m);
    m.resolve_market_not_atomic(13).unwrap();
    m.advance_resolved_slot_not_atomic(15).unwrap();

    let mut paid = [0u128; 6];
    let mut closed = [false; 6];
    let mut ledger5 = None;
    let mut round = |m: &mut MarketGroupV16ViewMut<'_, u64>,
                     a: &mut [PortfolioV16ViewMut<'_>],
                     paid: &mut [u128; 6],
                     closed: &mut [bool; 6]| {
        for i in 0..6 {
            if let Ok(ResolvedCloseOutcomeV16::Closed { payout }) =
                m.close_resolved_account_not_atomic(&mut a[i], 0)
            {
                paid[i] += payout;
                closed[i] = true;
            }
            if i == 5 && closed[5] && ledger5.is_none() {
                let cp = &a[5].header.close_progress;
                ledger5 = Some((
                    cp.support_consumed.get(),
                    cp.insurance_spent.get(),
                    cp.b_loss_booked.get(),
                    cp.explicit_loss_assigned.get(),
                ));
            }
            if let Ok(p) = m.claim_resolved_payout_topup_not_atomic(&mut a[i]) {
                paid[i] += p;
            }
            senior_ok(m);
        }
    };
    // Before the provider's expiry: every account settles as far as it can.
    for _ in 0..8 {
        round(&mut m, &mut a, &mut paid, &mut closed);
    }
    let mut provider_withdrawn = 0;
    if provider_exits {
        provider_withdrawn = m
            .resolved_counterparty_backing_surplus(PROVIDER_DOMAIN)
            .unwrap();
        m.withdraw_resolved_counterparty_backing_surplus_not_atomic(
            PROVIDER_DOMAIN,
            provider_withdrawn,
        )
        .unwrap();
        senior_ok(&m);
    }
    m.advance_resolved_slot_not_atomic(EXPIRY).unwrap();
    for _ in 0..8 {
        round(&mut m, &mut a, &mut paid, &mut closed);
    }
    // An idle provider's bucket lapses at expiry; expiry is applied lazily, so apply it here
    // (permissionless) in case no close reached it.
    let _ = m.expire_source_backing_bucket_not_atomic(PROVIDER_DOMAIN, EXPIRY);
    for _ in 0..2 {
        round(&mut m, &mut a, &mut paid, &mut closed);
    }
    assert!(
        closed.iter().all(|c| *c),
        "{path:?}: not every account closed: {closed:?}"
    );
    assert_eq!(m.header.c_tot.get(), 0);
    assert_eq!(m.header.source_fresh_backing_total_num.get(), 0);
    let left_in_vault = m.header.vault.get();
    // Conservation: nothing is created or destroyed.
    assert_eq!(
        paid.iter().sum::<u128>() + provider_withdrawn + left_in_vault,
        total_in,
        "{path:?}: value not conserved"
    );
    Outcome {
        paid,
        provider_withdrawn,
        left_in_vault,
        ledger5: ledger5.unwrap_or_default(),
    }
}

const PATHS: [LoserPath; 3] = [
    LoserPath::RefreshThenClose,
    LoserPath::OneTradeClose,
    LoserPath::HeldToResolution,
];

/// Finding 1. The residual of 150 is booked once, by B on winner 4's market, and every way of
/// leaving the position pays out the same. RED on base: `RefreshThenClose` opens no ledger (the
/// gap), so the residual is written off unattributed and winner 4 is refilled from asset 0's
/// lapsed provider backing instead.
#[test]
fn residual2_bankrupt_residual_absorbed_once_by_b_on_every_close_path() {
    for provider_exits in [false, true] {
        let reference = run(LoserPath::HeldToResolution, 50, provider_exits);
        for path in PATHS {
            let o = run(path, 50, provider_exits);
            assert_eq!(
                o.ledger5,
                (0, 0, 150, 0),
                "{path:?}: residual must be booked by B alone, in full"
            );
            assert_eq!(
                o.paid,
                [1_100, 100, 1_150, 150, 1_050, 0],
                "{path:?} provider_exits={provider_exits}"
            );
            assert_eq!(o, reference, "{path:?}: close path changed the outcome");
        }
    }
}

/// Findings 2 and 3. What a drained market keeps is the backing its providers let lapse
/// (150 + 1), the same with and without a bankruptcy. A provider that exits before expiry
/// recovers all 150, and only the 1 forfeited on domain 3 at resolution is left.
#[test]
fn residual2_only_lapsed_provider_backing_is_left_and_it_is_withdrawable() {
    for path in PATHS {
        for deposit5 in [50u128, 1_000] {
            let idle = run(path, deposit5, false);
            assert_eq!(idle.provider_withdrawn, 0);
            assert_eq!(
                idle.left_in_vault,
                BACKING + DOMAIN3_BACKING,
                "{path:?} deposit5={deposit5}: only the lapsed provider backing may remain"
            );
            let exits = run(path, deposit5, true);
            assert_eq!(
                exits.provider_withdrawn, BACKING,
                "{path:?} deposit5={deposit5}"
            );
            assert_eq!(
                exits.left_in_vault, DOMAIN3_BACKING,
                "{path:?} deposit5={deposit5}"
            );
            // The provider's choice never changes what an account receives.
            assert_eq!(idle.paid, exits.paid, "{path:?} deposit5={deposit5}");
        }
    }
    // Without a bankruptcy winner 4 is paid its full face and loser 5 keeps its excess.
    assert_eq!(
        run(LoserPath::OneTradeClose, 1_000, true).paid,
        [1_100, 100, 1_150, 150, 1_200, 800]
    );
}
