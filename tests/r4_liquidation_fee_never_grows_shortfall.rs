//! R4 (v22 launch rebase onto Toly percolator-lean 08abab6; port-plan U13/N8): the liquidation fee
//! never creates or grows a shortfall.
//!
//! Upstream (06b4f17+, `handleLiquidate` Program.lean ~:1746) charges
//! `min(notional * liqFeeBps, freeCap + lockedMm)`: the fee is capped by what the account holds,
//! so it can never become bad debt that the buffer or ADL pays. Ours computes
//! `clamp(ceil(N * bps / 1e4), min_liquidation_abs, liquidation_fee_cap)`
//! (`liquidation_fee_for_close`) and charges it through `kernel_charge_account_fee`
//! (`min(fee, capital)`, nothing when PnL < 0) AFTER principal settlement. This file pins the
//! consequence end to end: for every fee configuration, a liquidation's shortfall (insurance used +
//! residual booked + explicit loss) equals the shortfall of the same liquidation with fee 0, and the
//! fee taken never exceeds the account's equity before the liquidation.
use percolator::{
    EngineAssetSlotV16Account, LiquidationRequestV16, Market, MarketGroupV16HeaderAccount,
    MarketGroupV16ViewMut, PortfolioAccountV16Account, PortfolioV16ViewMut, ProvenanceHeaderV16,
    ProvenanceHeaderV16Account, TradeRequestV16, V16Config, V16Error, MAX_PROTOCOL_FEE_ABS,
};
use proptest::prelude::*;

const PRICE: u64 = 1_000_000_000;
const RICH: u128 = 1_000_000_000_000;
const L: usize = 0;
const S: usize = 1;

#[derive(Clone, Copy, Debug)]
struct FeeCfg {
    bps: u64,
    min_abs: u128,
    cap: u128,
}

#[derive(Clone)]
struct Book {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accounts: Vec<PortfolioAccountV16Account>,
    slot: u64,
    price: u64,
    deposited: u128,
}

impl Book {
    fn new(fee: FeeCfg, l_dep: u128, ins: u128, q: i128) -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
        cfg.initial_margin_bps = 1_000;
        cfg.maintenance_margin_bps = 500;
        cfg.max_price_move_bps_per_slot = 100;
        cfg.max_accrual_dt_slots = 2;
        cfg.min_funding_lifetime_slots = 2;
        // A nonzero-maintenance floor that admits a minimum liquidation fee (the envelope refuses
        // `min_liquidation_abs` above what a smallest leg's maintenance can pay).
        cfg.min_nonzero_mm_req = 60_000;
        cfg.min_nonzero_im_req = 120_000;
        cfg.liquidation_fee_bps = fee.bps;
        cfg.min_liquidation_abs = fee.min_abs;
        cfg.liquidation_fee_cap = fee.cap;
        let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0)
            .unwrap_or_else(|e| panic!("config {fee:?}: {e:?}"));
        let mut markets = vec![Market::new(0, EngineAssetSlotV16Account::default())];
        header
            .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, PRICE, 1)
            .unwrap();
        let accounts = (0..2)
            .map(|seed| {
                let p = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
                    [1; 32],
                    [seed as u8 + 10; 32],
                    [3; 32],
                ));
                let mut a = PortfolioAccountV16Account::default();
                a.init_empty_in_place(p).unwrap();
                a
            })
            .collect();
        let mut b = Book {
            header,
            markets,
            accounts,
            slot: 1,
            price: PRICE,
            deposited: 0,
        };
        b.dep(L, l_dep);
        b.dep(S, RICH);
        if ins != 0 {
            // A long's bankruptcy draws domain (0, Short) = 1.
            b.m().deposit_domain_insurance_not_atomic(1, ins).unwrap();
            b.deposited += ins;
        }
        let px = b.price;
        let (l, r) = b.accounts.split_at_mut(S);
        MarketGroupV16ViewMut::new(&mut b.header, &mut b.markets)
            .execute_trade_with_fee_loss_stale_scoped_not_atomic(
                &mut PortfolioV16ViewMut::new(&mut l[L]),
                &mut PortfolioV16ViewMut::new(&mut r[0]),
                TradeRequestV16 {
                    asset_index: 0,
                    size_q: q,
                    exec_price: px,
                    fee_bps: 0,
                },
                true,
            )
            .unwrap();
        b
    }
    fn m(&mut self) -> MarketGroupV16ViewMut<'_, u64> {
        MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets)
    }
    fn dep(&mut self, i: usize, amt: u128) {
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut self.accounts[i]), amt)
            .unwrap();
        self.deposited += amt;
    }
    /// `steps` falls of `bps_per_step` (<= 100, the move cap) each, one slot apiece.
    fn fall(&mut self, steps: u32, bps_per_step: u64) {
        for _ in 0..steps {
            self.slot += 1;
            self.price -= self.price * bps_per_step / 10_000;
            let (slot, p) = (self.slot, self.price);
            let mut m = self.m();
            m.set_asset_raw_oracle_target_not_atomic(0, p).unwrap();
            m.accrue_asset_to_not_atomic(0, slot, p, 0, true).unwrap();
        }
    }
    fn tx<R>(
        &mut self,
        i: usize,
        f: impl FnOnce(
            &mut MarketGroupV16ViewMut<'_, u64>,
            &mut PortfolioV16ViewMut<'_>,
        ) -> Result<R, V16Error>,
    ) -> Result<R, V16Error> {
        let saved = (self.header, self.markets.clone(), self.accounts.clone());
        let r = {
            let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
            f(&mut m, &mut PortfolioV16ViewMut::new(&mut self.accounts[i]))
        };
        if r.is_err() {
            (self.header, self.markets, self.accounts) = saved;
        }
        r
    }
    fn equity(&self, i: usize) -> i128 {
        self.accounts[i].capital.get() as i128 + self.accounts[i].pnl.get()
    }
    fn conservation(&mut self, label: &str) {
        assert_eq!(
            self.header.vault.get(),
            self.deposited,
            "{label}: vault == deposits"
        );
        let caps: u128 = self.accounts.iter().map(|a| a.capital.get()).sum();
        assert_eq!(self.header.c_tot.get(), caps, "{label}: c_tot");
        let market = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        market
            .validate_shape()
            .unwrap_or_else(|e| panic!("{label}: shape {e:?}"));
        for (i, a) in self.accounts.iter_mut().enumerate() {
            PortfolioV16ViewMut::new(a)
                .validate_with_market(&market.as_view())
                .unwrap_or_else(|e| panic!("{label}: account {i} {e:?}"));
        }
    }
}

const NO_FEE: FeeCfg = FeeCfg {
    bps: 0,
    min_abs: 0,
    cap: 0,
};

/// Runs one scenario with `fee` and with fee 0. Returns `None` when neither run liquidates
/// (healthy account), else `Some((shortfall, fee_charged))` so callers can count real cases.
fn check(
    fee: FeeCfg,
    l_dep: u128,
    ins: u128,
    q: i128,
    steps: u32,
    bps: u64,
) -> Option<(u128, u128)> {
    let label = format!("fee={fee:?} l_dep={l_dep} ins={ins} q={q} steps={steps}x{bps}");
    let mut with = Book::new(fee, l_dep, ins, q);
    let mut zero = Book::new(NO_FEE, l_dep, ins, q);
    with.fall(steps, bps);
    zero.fall(steps, bps);
    // Bring L current exactly as a keeper would before liquidating (both runs identically).
    let rw = with.tx(L, |m, a| m.full_account_refresh_not_atomic(a).map(|_| ()));
    let rz = zero.tx(L, |m, a| m.full_account_refresh_not_atomic(a).map(|_| ()));
    assert_eq!(
        rw.is_ok(),
        rz.is_ok(),
        "{label}: refresh differs by fee config"
    );
    let eq_before = with.equity(L);
    assert_eq!(
        eq_before,
        zero.equity(L),
        "{label}: fee config moved equity before liquidation"
    );
    let req = LiquidationRequestV16 { asset_index: 0 };
    let ow = with.tx(L, |m, a| m.liquidate_account_s1a_exempt_not_atomic(a, req));
    let oz = zero.tx(L, |m, a| m.liquidate_account_s1a_exempt_not_atomic(a, req));
    let (ow, oz) = match (ow, oz) {
        (Ok(ow), Ok(oz)) => (ow, oz),
        (Err(ew), Err(ez)) => {
            assert_eq!(ew, ez, "{label}: different refusals");
            return None;
        }
        (Err(V16Error::NonProgress), Ok(_)) if fee.min_abs != 0 => {
            // A partial close below `min_liquidation_abs` is refused as non-progress; that is a
            // liveness rule of the fee floor, not a shortfall. Our close is always full here.
            panic!("{label}: full close refused NonProgress");
        }
        (ow, oz) => panic!("{label}: fee {ow:?} vs fee-0 {oz:?}"),
    };
    let short_w = ow.insurance_used + ow.residual_booked + ow.explicit_loss;
    let short_z = oz.insurance_used + oz.residual_booked + oz.explicit_loss;
    assert_eq!(
        short_w, short_z,
        "{label}: the fee changed the shortfall ({ow:?} vs fee-0 {oz:?})"
    );
    assert_eq!(oz.fee_charged, 0, "{label}");
    assert!(
        (ow.fee_charged as i128) <= eq_before.max(0),
        "{label}: fee {} > equity before {}",
        ow.fee_charged,
        eq_before
    );
    if short_z != 0 {
        assert_eq!(ow.fee_charged, 0, "{label}: a bankrupt account paid a fee");
    }
    assert!(
        with.accounts[L].pnl.get() >= 0 || short_w == 0,
        "{label}: fee left a negative pnl behind"
    );
    // The fee went to insurance and nowhere else: L's equity fell by exactly fee + what the
    // fee-0 run took from it.
    assert_eq!(
        zero.equity(L) - with.equity(L),
        ow.fee_charged as i128,
        "{label}: equity difference != fee"
    );
    with.conservation(&label);
    zero.conservation(&label);
    Some((short_w, ow.fee_charged))
}

/// Fee configurations the config envelope accepts at MM 5% / 1%-per-slot moves over 2 slots
/// (a fee that does not fit inside maintenance after the price budget is refused at config time,
/// `validate_exact_solvency_envelope`, which is the first line of the same protection).
const FEES: [FeeCfg; 6] = [
    FeeCfg {
        bps: 10,
        min_abs: 0,
        cap: MAX_PROTOCOL_FEE_ABS,
    },
    FeeCfg {
        bps: 50,
        min_abs: 1_000,
        cap: MAX_PROTOCOL_FEE_ABS,
    },
    FeeCfg {
        bps: 100,
        min_abs: 0,
        cap: 2_000,
    },
    FeeCfg {
        bps: 200,
        min_abs: 0,
        cap: MAX_PROTOCOL_FEE_ABS,
    },
    FeeCfg {
        bps: 150,
        min_abs: 20_000,
        cap: MAX_PROTOCOL_FEE_ABS,
    },
    FeeCfg {
        bps: 290,
        min_abs: 0,
        cap: MAX_PROTOCOL_FEE_ABS,
    },
];

/// Grid: from just under maintenance to deep bankruptcy, with and without insurance.
#[test]
fn r4_liquidation_fee_never_creates_or_grows_a_shortfall_grid() {
    let (mut liquidated, mut bankrupt, mut fee_paid, mut bankrupt_ins0) = (0, 0, 0, 0);
    for fee in FEES {
        for ins in [0u128, 1_000_000] {
            for steps in 1..=24u32 {
                if let Some((short, paid)) = check(fee, 130_000, ins, 1_000, steps, 100) {
                    liquidated += 1;
                    if short != 0 {
                        bankrupt += 1;
                        if ins == 0 {
                            bankrupt_ins0 += 1;
                        }
                    }
                    if paid != 0 {
                        fee_paid += 1;
                    }
                }
            }
        }
    }
    eprintln!(
        "liquidated {liquidated} bankrupt {bankrupt} (ins 0: {bankrupt_ins0}) fee paid {fee_paid}"
    );
    // Non-vacuity: solvent liquidations that pay a fee, bankrupt ones (with and without
    // insurance) that must not.
    assert!(liquidated >= 60, "only {liquidated} liquidations exercised");
    assert!(
        bankrupt >= 12 && bankrupt_ins0 >= 6,
        "only {bankrupt} bankrupt cases"
    );
    assert!(fee_paid >= 12, "only {fee_paid} fee-paying cases");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, .. ProptestConfig::default() })]
    #[test]
    fn r4_liquidation_fee_never_creates_or_grows_a_shortfall_prop(
        fee_i in 0usize..6,
        l_dep in 60_000u128..400_000,
        ins in prop_oneof![Just(0u128), 1u128..2_000_000],
        q in 200i128..3_000,
        steps in 1u32..30,
        bps in 20u64..=100,
    ) {
        // The opening trade must meet initial margin (10% of notional, floor 120_000).
        prop_assume!(l_dep >= (q as u128 * 100).max(120_000) + 1_000);
        let _ = check(FEES[fee_i], l_dep, ins, q, steps, bps);
    }
}
