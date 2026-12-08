//! fix429 (council gainfix429 M4; round 4: council gainfix429r3 M-new-4): Kani harnesses for the
//! changed K/F gain-against-loss branch, the round-4 routed-receivable gate, netting split, spend
//! rule and the shared payment router (full-width inputs where the kernel is linear), and the view path that values a gain with upstream adf5cb64's
//! `source_domain_prospective_support_for_face` and books what it pays to the debt's loss domain.
//! Small and bounded on purpose (u8 amounts): each covers the branch the council found unreached.
#![cfg(kani)]

use percolator::v16::{
    kani_kernel_gain_against_loss_after_support, kani_kernel_kf_netting_receivable,
    kani_kernel_kf_receivable_gate, kani_kernel_kf_receivable_route,
    kani_kernel_kf_routed_spend_allowed, EngineAssetSlotV16Account, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account, V16Config, V16PodI128,
    V16PodU32, V16PodU64, KF_RECEIVABLE_SLOTS,
};
use percolator::BOUND_SCALE;

const RATE_ONE: u128 = 1_000_000_000_000;

/// Source-attributed branch (`burn_all == false`): only the support-matched face is burned, the
/// unsupported face is kept (nets 1:1 against the remaining loss, the rest is a pending claim),
/// and the account's PnL moves by exactly `face - burned + support_consumed`. With the face
/// burned for the support at a rate <= 1 (`burn >= support`), the account never gains more than
/// the face (value only moves, never appears).
#[kani::proof]
fn proof_fix429_gain_kernel_keeps_unsupported_face() {
    let face = kani::any::<u8>() as u128;
    let burn = kani::any::<u8>() as u128;
    let old_loss = kani::any::<u8>() as u128;
    let support = kani::any::<u8>() as u128;
    kani::assume(support <= old_loss);
    kani::assume(burn <= face);
    kani::assume(support <= burn);
    let remaining = old_loss - support;
    let (burned, new_pnl) =
        kani_kernel_gain_against_loss_after_support(face, burn, false, old_loss, remaining)
            .unwrap();
    assert_eq!(burned, burn, "only the support-matched face is burned");
    assert_eq!(new_pnl, face as i128 - burn as i128 - remaining as i128);
    let gained = new_pnl + old_loss as i128;
    assert!(gained <= face as i128, "never more than the face");
    assert_eq!(gained, face as i128 - burn as i128 + support as i128);
    kani::cover!(
        support > 0 && remaining > 0 && burn > 0,
        "partial support: support pays part of the debt, the rest nets against the face"
    );
    kani::cover!(
        support == 0 && remaining > 0 && face > remaining,
        "no support, face above the debt: the excess stays a pending claim (was burned)"
    );
    kani::cover!(
        support == old_loss && old_loss > 0 && face > burn,
        "debt fully paid"
    );
}

/// `burn_all` (a Live gain without a source domain) is unchanged: the support-matched face plus
/// the part of the rest above the remaining loss is burned, so the PnL never goes above 0 while a
/// loss remains.
#[kani::proof]
fn proof_fix429_gain_kernel_burn_all_unchanged() {
    let face = kani::any::<u8>() as u128;
    let burn = kani::any::<u8>() as u128;
    let old_loss = kani::any::<u8>() as u128;
    let support = kani::any::<u8>() as u128;
    kani::assume(support <= old_loss && burn <= face);
    let remaining = old_loss - support;
    let (burned, new_pnl) =
        kani_kernel_gain_against_loss_after_support(face, burn, true, old_loss, remaining).unwrap();
    let matched = burn.min(face);
    assert_eq!(burned, matched + (face - matched).saturating_sub(remaining));
    if remaining > 0 {
        assert!(new_pnl <= 0);
    }
    kani::cover!(remaining > 0 && face > remaining + burn, "excess burned");
}

/// A remaining loss above the old loss is refused (callers pass `old_loss - support`).
#[kani::proof]
fn proof_fix429_gain_kernel_rejects_remaining_above_old_loss() {
    let face = kani::any::<u8>() as u128;
    let old_loss = kani::any::<u8>() as u128;
    let remaining = kani::any::<u8>() as u128;
    let burn_all: bool = kani::any();
    kani::assume(remaining > old_loss);
    assert!(
        kani_kernel_gain_against_loss_after_support(face, 0, burn_all, old_loss, remaining)
            .is_err()
    );
    kani::cover!(
        face > 0 && old_loss > 0 && !burn_all,
        "a real gain against a real loss is refused"
    );
}

/// fix429 r4: the routed-receivable gate, EXACTLY, on full-width inputs (any asset indices, any
/// stale count). Routed iff Live, no payout snapshot, a single loss domain of ANOTHER asset, and a
/// loser of the source domain still stale. `kf_receivable_dest` feeds it exactly these stored
/// inputs (mutants on those reads: out/fix429-logs/r4/mutants).
#[kani::proof]
fn proof_fix429_r4_receivable_gate_exact() {
    let live: bool = kani::any();
    let snap: bool = kani::any();
    let source_asset: usize = kani::any();
    let has_dest: bool = kani::any();
    let dest_asset: usize = kani::any();
    let stale: u64 = kani::any();
    let dest = if has_dest { Some(dest_asset) } else { None };
    let routed = kani_kernel_kf_receivable_gate(live, snap, source_asset, dest, stale);
    assert_eq!(
        routed,
        live && !snap && has_dest && dest_asset != source_asset && stale != 0
    );
    kani::cover!(routed, "cross-asset debt, losers in flight: routed");
    kani::cover!(
        !routed && live && !snap && has_dest && dest_asset == source_asset && stale != 0,
        "same-asset reversal: not routed"
    );
    kani::cover!(
        !routed && live && !snap && has_dest && dest_asset != source_asset && stale == 0,
        "no loser left to pay: not routed"
    );
    kani::cover!(
        !routed && !has_dest && live && !snap && stale != 0,
        "unattributable: not routed"
    );
}

/// fix429 r4: the routed spend rule exactly (full width): a routed netting never spends a domain's
/// backing below par while the domain carries claims; an unrouted one is unchanged.
#[kani::proof]
fn proof_fix429_r4_routed_spend_rule_exact() {
    let routed: bool = kani::any();
    let rate: u128 = kani::any();
    let claims: u128 = kani::any();
    let allowed = kani_kernel_kf_routed_spend_allowed(routed, rate, claims);
    assert_eq!(allowed, !routed || claims == 0 || rate >= RATE_ONE);
    kani::cover!(!allowed, "routed below par: nothing spent");
    kani::cover!(allowed && routed && claims != 0, "routed at par: spends");
}

/// fix429 r4: the gain-against-debt netting composed with the receivable it records (the exact
/// arithmetic of `apply_signed_kf_delta_to_pnl`, rate 1). Whatever part of `min(face, debt)` real
/// backing does not pay is EXACTLY the receivable: every atom of the debt the gain cures is either
/// paid now from backing or owed to the loss domain by the source domain's losers (nothing netted
/// is left without an owner), the face is never burned beyond the backing it drew, and the account
/// ends at exactly `face - debt` (value moves, never appears). Unrouted, no receivable.
#[kani::proof]
fn proof_fix429_r4_netting_routes_every_unbacked_atom() {
    let face = kani::any::<u64>() as u128;
    let debt = kani::any::<u64>() as u128;
    let support = kani::any::<u64>() as u128;
    let routed: bool = kani::any();
    kani::assume(support <= face);
    let consumed = support.min(debt);
    let remaining = debt - consumed;
    let (burned, new_pnl) =
        kani_kernel_gain_against_loss_after_support(face, consumed, false, debt, remaining)
            .unwrap();
    let receivable = kani_kernel_kf_netting_receivable(routed, face - burned, remaining);
    assert_eq!(burned, consumed, "only the backed face is burned");
    assert_eq!(
        new_pnl,
        face as i128 - debt as i128,
        "value moves, never appears"
    );
    if routed {
        assert_eq!(
            consumed + receivable,
            face.min(debt),
            "every cured atom is paid or owed"
        );
    } else {
        assert_eq!(receivable, 0);
    }
    kani::cover!(
        routed && receivable != 0 && consumed != 0,
        "partly backed: rest routed"
    );
    kani::cover!(
        routed && receivable == debt && debt != 0,
        "unbacked: whole debt routed"
    );
    kani::cover!(
        routed && receivable == 0 && debt != 0,
        "fully backed: nothing routed"
    );
}

/// fix429 r4: THE shared payment router's split (any payment, any receivables, any open set):
/// conserves the payment exactly, pays no entry above what it is owed and nothing to a closed
/// destination, and leaves something for the source domain only once every open receivable is
/// paid in full (receivables are senior to the domain's own claimants for the routed face).
#[kani::proof]
#[kani::unwind(5)]
fn proof_fix429_r4_router_conserves_and_pays_owed_first() {
    let amount = kani::any::<u64>() as u128;
    let mut owed = [0u128; KF_RECEIVABLE_SLOTS];
    let mut open = [false; KF_RECEIVABLE_SLOTS];
    for i in 0..KF_RECEIVABLE_SLOTS {
        owed[i] = kani::any::<u64>() as u128;
        open[i] = kani::any();
    }
    let (paid, left) = kani_kernel_kf_receivable_route(amount, owed, open);
    let mut total = left;
    for i in 0..KF_RECEIVABLE_SLOTS {
        assert!(paid[i] <= owed[i]);
        if !open[i] {
            assert_eq!(paid[i], 0);
        }
        if left != 0 && open[i] {
            assert_eq!(
                paid[i], owed[i],
                "something left only once every open entry is paid"
            );
        }
        total += paid[i];
    }
    assert_eq!(total, amount, "conserved exactly");
    kani::cover!(
        left == 0 && paid[0] != 0 && paid[1] != 0,
        "payment split over two entries"
    );
    kani::cover!(
        left != 0 && paid[0] != 0,
        "receivable paid, rest to the domain"
    );
    kani::cover!(
        !open[0] && owed[0] != 0 && paid[1] != 0,
        "closed destination skipped"
    );
}

fn one_market() -> (
    MarketGroupV16HeaderAccount,
    [Market<u64>; 1],
    PortfolioAccountV16Account,
) {
    let cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
    let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0).unwrap();
    let mut markets = [Market::new(0u64, EngineAssetSlotV16Account::default())];
    {
        let mut view = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        view.activate_empty_market_not_atomic(0, 100, 1).unwrap();
    }
    let mut account_id = [0u8; 32];
    account_id[0] = 2;
    let account = PortfolioAccountV16Account::try_empty(ProvenanceHeaderV16Account::from_runtime(
        &ProvenanceHeaderV16::new([1; 32], account_id, account_id),
    ))
    .unwrap();
    (header, markets, account)
}

/// The view path of the changed branch (`apply_signed_kf_delta_to_pnl` with a source domain and a
/// debt): adf5cb64's prospective support values the gain against the domain's fresh backing
/// (first claim included), the support pays the debt and, when the #299 provenance names the
/// loss domain, is booked there; the face matched to it is burned and NOTHING else is: the PnL
/// ends at exactly `gain - debt`. Domain 1 = (asset 0, Short) is the gain's source, domain 0 the
/// loss domain.
///
/// STATUS (fix429 r3, honest): NOT VERIFIED and NOT in the CI Kani job. It runs the whole market
/// view (validation scans, source-credit ledger) under CBMC: round 2 ran out of memory after 62 min
/// (amounts <= 8); round 3 cut the amounts to <= 2 and it still had no verdict at the 15-minute cap
/// with CBMC at 22 GB (out/fix429-logs/r3/kani/run.log). The properties it targets are proved in
/// isolation instead (the kernel and resolver harnesses above, all VERIFIED and run in CI), and the
/// view path is pinned by exact-value tests (gw1, gw5, gw6, gw22) and the K1 / C / R1 mutants.
#[kani::proof]
#[kani::unwind(48)]
#[kani::solver(cadical)]
fn proof_fix429_gain_against_debt_view_path() {
    let delta = kani::any::<u8>() as u128;
    let debt = kani::any::<u8>() as u128;
    let backing = kani::any::<u8>() as u128;
    let attributed: bool = kani::any();
    kani::assume((1..=2).contains(&delta) && (1..=2).contains(&debt) && backing <= 2);
    let (mut header, mut markets, mut account) = one_market();
    account.pnl = V16PodI128::new(-(debt as i128));
    header.negative_pnl_account_count = V16PodU64::new(1);
    if attributed {
        account.loss_provenance = V16PodU32::new(1); // Domain(0)
    }
    let mut market = MarketGroupV16ViewMut::new(&mut header, &mut markets);
    if backing != 0 {
        market
            .deposit_fresh_counterparty_backing_not_atomic(1, backing, u64::MAX / 2)
            .unwrap();
    }
    let fresh0_before = market.markets[0]
        .engine
        .source_credit_long
        .fresh_reserved_backing_num
        .get();
    let fresh1_before = market.markets[0]
        .engine
        .source_credit_short
        .fresh_reserved_backing_num
        .get();
    let mut acct = PortfolioV16ViewMut::new(&mut account);
    let (support, burned) = market
        .kani_apply_signed_kf_delta_to_pnl(&mut acct, delta as i128, Some(1))
        .unwrap();
    let expected_support = delta.min(backing).min(debt);
    assert_eq!(
        support, expected_support,
        "adf5cb64: fresh backing at rate 1, first claim"
    );
    assert_eq!(
        burned, expected_support,
        "only the support-matched face is burned"
    );
    assert_eq!(
        acct.header.pnl.get(),
        delta as i128 - debt as i128,
        "gain - debt, nothing wiped"
    );
    let fresh0 = market.markets[0]
        .engine
        .source_credit_long
        .fresh_reserved_backing_num
        .get();
    let fresh1 = market.markets[0]
        .engine
        .source_credit_short
        .fresh_reserved_backing_num
        .get();
    assert_eq!(
        fresh1_before - fresh1,
        expected_support * BOUND_SCALE,
        "consumed from the source"
    );
    if attributed {
        assert_eq!(
            fresh0 - fresh0_before,
            expected_support * BOUND_SCALE,
            "booked to the loss domain"
        );
    } else {
        assert_eq!(
            fresh0, fresh0_before,
            "unattributable: junior residual, as before"
        );
    }
    kani::cover!(
        expected_support > 0 && expected_support < debt && attributed,
        "support > 0 branch with a remaining loss, booked to the loss domain"
    );
    kani::cover!(
        expected_support > 0 && delta > debt,
        "debt cured, a claim remains"
    );
    kani::cover!(
        backing == 0 && delta > debt,
        "no backing: the excess stays a claim"
    );
}
