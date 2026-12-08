//! fix429 (council gainfix429 M4): Kani harnesses for the changed K/F gain-against-loss branch,
//! the refresh pending rule, and the view path that values a gain with upstream adf5cb64's
//! `source_domain_prospective_support_for_face` and books what it pays to the debt's loss domain.
//! Small and bounded on purpose (u8 amounts): each covers the branch the council found unreached.
#![cfg(kani)]

use percolator::v16::{
    kani_kernel_gain_against_loss_after_support, kani_kernel_kf_gain_waits_for_backing,
    EngineAssetSlotV16Account, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    PortfolioAccountV16Account, PortfolioV16ViewMut, ProvenanceHeaderV16,
    ProvenanceHeaderV16Account, V16Config, V16PodI128, V16PodU32, V16PodU64,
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
}

/// The pending rule, exactly: a gain waits iff the debt is cross-asset, losers are still in
/// flight, and it would pay the debt with less than min(face, debt) of real backing or below par
/// on a domain that carries claims. Liveness side: no debt, a same-asset/unattributable debt, or
/// nothing in flight never waits; a gain that does settle pays min(face, debt) at par.
#[kani::proof]
fn proof_fix429_wait_rule_exact() {
    let cross: bool = kani::any();
    let in_flight: bool = kani::any();
    let face = kani::any::<u8>() as u128;
    let debt = kani::any::<u8>() as u128;
    let support = kani::any::<u8>() as u128;
    let below_par: bool = kani::any();
    let rate = if below_par { RATE_ONE - 1 } else { RATE_ONE };
    let claims = kani::any::<u8>() as u128;
    let waits =
        kani_kernel_kf_gain_waits_for_backing(cross, in_flight, face, debt, support, rate, claims);
    let expected = cross
        && in_flight
        && face != 0
        && debt != 0
        && (support < face.min(debt) || (claims != 0 && below_par));
    assert_eq!(waits, expected);
    if debt == 0 || !cross || !in_flight {
        assert!(
            !waits,
            "nothing new can freeze an account without a cross-asset debt"
        );
    }
    if cross && in_flight && face != 0 && debt != 0 && !waits {
        assert!(support >= face.min(debt));
        assert!(claims == 0 || !below_par);
    }
    kani::cover!(waits && support > 0, "partly backed: waits");
    kani::cover!(
        waits && claims != 0 && below_par && support >= face.min(debt),
        "below par: waits"
    );
    kani::cover!(
        !waits && cross && in_flight && debt != 0 && face != 0,
        "backed at par: settles"
    );
}

/// fix429 r3: the shared resolver composed with the settlement kernel it guards. For a gain of
/// `face` (credited at par: its prospective support is at most the face) arriving at a
/// cross-asset debt while the source domain's losers are in flight, the resolver keeps the gain
/// PENDING exactly when settling it now would net some UNBACKED face against the debt (the
/// refresh-order gain wipe); a gain it lets settle pays the debt only with real backing (the
/// unsupported face that nets is 0) and the account gains exactly what the backing paid plus the
/// face it keeps (value moves, never appears). So the gain is resolved only when its matching
/// loss is actually paid, and a pending gain is never burned or netted (the caller returns
/// before the kernel; `apply_account_kf_settlement_entry`).
#[kani::proof]
fn proof_fix429_r3_resolver_settles_only_backed_gains() {
    let face = kani::any::<u8>() as u128;
    let debt = kani::any::<u8>() as u128;
    let support = kani::any::<u8>() as u128;
    let claims = kani::any::<u8>() as u128;
    kani::assume(face != 0 && debt != 0 && support <= face);
    let pending =
        kani_kernel_kf_gain_waits_for_backing(true, true, face, debt, support, RATE_ONE, claims);
    // what the settlement would do now (rate 1: the face burned for the support is the support)
    let consumed = support.min(debt);
    let remaining = debt - consumed;
    let (burned, new_pnl) =
        kani_kernel_gain_against_loss_after_support(face, consumed, false, debt, remaining)
            .unwrap();
    let unbacked_netted = (face - burned).min(remaining);
    assert_eq!(
        pending,
        unbacked_netted != 0,
        "pending exactly when settling would net unbacked face"
    );
    if !pending {
        assert_eq!(unbacked_netted, 0);
        assert_eq!(
            new_pnl + debt as i128,
            face as i128,
            "value moves, never appears"
        );
        assert!(
            remaining == 0 || burned == face,
            "a remaining debt only once the whole face is spent"
        );
    }
    kani::cover!(pending && support > 0, "partly backed: pending");
    kani::cover!(pending && support == 0, "unbacked: pending");
    kani::cover!(!pending && face > debt, "debt paid, claim remains");
    kani::cover!(!pending && face < debt, "whole face backed, debt remains");
}

/// fix429 r3: liveness side of the resolver. Without a cross-asset debt, or with no loser of the
/// source domain still in flight, nothing is held pending (an account cannot be frozen by a
/// payment that can no longer arrive; two insolvent accounts never deadlock).
#[kani::proof]
fn proof_fix429_r3_resolver_never_freezes_without_inflight_cross_debt() {
    let cross: bool = kani::any();
    let in_flight: bool = kani::any();
    let face = kani::any::<u8>() as u128;
    let debt = kani::any::<u8>() as u128;
    let support = kani::any::<u8>() as u128;
    let claims = kani::any::<u8>() as u128;
    let below_par: bool = kani::any();
    let rate = if below_par { RATE_ONE - 1 } else { RATE_ONE };
    kani::assume(!cross || !in_flight || debt == 0 || face == 0);
    assert!(!kani_kernel_kf_gain_waits_for_backing(
        cross, in_flight, face, debt, support, rate, claims
    ));
    kani::cover!(
        cross && !in_flight && debt != 0 && face != 0 && support == 0,
        "losers gone: settles unbacked"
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
