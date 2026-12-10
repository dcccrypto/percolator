//! audit3 R1, round 2 (E1 council Prover veto): concrete replay of the restated Kani harnesses
//! `proof_v16_negative_pnl_settlement_consumes_principal_before_residual` and
//! `proof_v16_inductive_settle_negative_pnl_preserves_senior_solvency` on the same fixture
//! (Live, flat, no close ledger, no recorded loss domain). Runs in CI on every push; the Kani
//! harnesses are too slow for the CI smoke job.
//!
//! capital == 0: spec.md section 6 step 7 write-off (pnl 0, count 0, no value moves, no new
//! h-lock event). 0 < capital < loss: principal pays, the rest stays on the account (count 1,
//! h-lock armed) until the next touch writes it off. capital >= loss: paid in full.
#![cfg(feature = "fuzz")]
use percolator::*;

struct Fx {
    header: MarketGroupV16HeaderAccount,
    markets: [Market<u64>; 1],
    acct: PortfolioAccountV16Account,
}

fn fixture(capital: u128, loss: u128, insurance: u128) -> Fx {
    let market_id = [1u8; 32];
    let cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
    let mut header = MarketGroupV16HeaderAccount::new_dynamic(market_id, cfg, 1, 0).unwrap();
    let mut markets = [Market::new(0u64, EngineAssetSlotV16Account::default())];
    {
        let mut view = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        view.activate_empty_market_not_atomic(0, 100, 1).unwrap();
    }
    let mut id = [0u8; 32];
    id[0] = 2;
    let mut acct = PortfolioAccountV16Account::default();
    acct.init_empty_in_place(ProvenanceHeaderV16Account::from_runtime(
        &ProvenanceHeaderV16::new(market_id, id, id),
    ))
    .unwrap();
    header.vault = V16PodU128::new(capital + insurance);
    header.c_tot = V16PodU128::new(capital);
    header.insurance = V16PodU128::new(insurance);
    header.negative_pnl_account_count = V16PodU64::new(1);
    acct.capital = V16PodU128::new(capital);
    acct.pnl = V16PodI128::new(-(loss as i128));
    Fx {
        header,
        markets,
        acct,
    }
}

/// (paid, pnl, capital, c_tot, vault, insurance, neg_count, hlock)
fn settle(fx: &mut Fx) -> (u128, i128, u128, u128, u128, u128, u64, u8) {
    let mut market = MarketGroupV16ViewMut::new(&mut fx.header, &mut fx.markets);
    let mut acct = PortfolioV16ViewMut::new(&mut fx.acct);
    let paid = market
        .kani_settle_negative_pnl_from_principal_core_not_atomic(&mut acct)
        .unwrap();
    (
        paid,
        acct.header.pnl.get(),
        acct.header.capital.get(),
        market.header.c_tot.get(),
        market.header.vault.get(),
        market.header.insurance.get(),
        market.header.negative_pnl_account_count.get(),
        market.header.bankruptcy_hlock_active,
    )
}

#[test]
fn r1_capital_zero_flat_deficit_is_written_off_with_no_value_moved() {
    let mut fx = fixture(0, 5, 7);
    assert_eq!(settle(&mut fx), (0, 0, 0, 0, 7, 7, 0, 0));
}

#[test]
fn r1_partial_principal_leaves_rest_then_next_touch_writes_it_off() {
    let mut fx = fixture(3, 10, 7);
    // first touch: principal pays 3, deficit 7 stays, count 1, h-lock armed
    assert_eq!(settle(&mut fx), (3, -7, 0, 0, 10, 7, 1, 1));
    // next touch: capital 0, flat, no ledger -> section 6 step 7 write-off, no value moved
    // the h-lock armed by the first touch is released by the write-off's try_clear
    assert_eq!(settle(&mut fx), (0, 0, 0, 0, 10, 7, 0, 0));
}

#[test]
fn r1_write_off_releases_an_armed_hlock() {
    let mut fx = fixture(0, 5, 7);
    fx.header.bankruptcy_hlock_active = 1;
    assert_eq!(settle(&mut fx), (0, 0, 0, 0, 7, 7, 0, 0));
}

#[test]
fn r1_full_principal_unchanged() {
    let mut fx = fixture(10, 4, 0);
    assert_eq!(settle(&mut fx), (4, 0, 6, 6, 10, 0, 0, 0));
}
