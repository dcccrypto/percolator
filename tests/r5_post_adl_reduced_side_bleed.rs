//! R5 (v22 launch rebase onto Toly percolator-lean 08abab6; port-plan U7): after a non-exact ADL
//! haircut, the reduced side does not bleed value through rounding.
//!
//! Upstream needed `K_SCALE = 10_000` (d6d9c11, Change 3) because with `adlShort < ADL_ONE` every
//! settlement floored and the short side lost ~$20 over 2,000 +-1-unit oracle cycles
//! (`boring_52_change3_k_scale_eliminates_reduced_side_bleed`; issue percolator-lean #29 is about
//! the dust that is left). Our K/F is exact (`price_delta * A`, `ADL_ONE = 1e15`) and every
//! settlement carries its remainder (`k_rem_num` / `f_rem_num`), so we did not port K_SCALE. This
//! file pins that decision on the same shape: a bankrupt long is liquidated with no counterparty,
//! the short side is haircut by the non-terminating ratio 9_597 / 9_997, then the price moves
//! +step / -step for 2,000 cycles (step 1 as boring_52, plus 7 and 1_000_003 units).
//! * Rounding never creates value: the survivors' total equity never rises.
//! * The bleed over the whole run is at most 1 atom per account settlement, whether the survivors
//!   are refreshed every cycle (worst case for per-settle rounding) or only at the end.
use percolator::{
    AutoCrankWorkV16, EngineAssetSlotV16Account, LiquidationRequestV16, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account, TradeRequestV16,
    V16Config, V16Error, ADL_ONE,
};

const PRICE: u64 = 1_000_000_000;
const SMALL: usize = 0; // bankrupt long, liquidated with no counterparty
const BIG: usize = 1; // surviving long
const SHORT: usize = 2; // the short side that is haircut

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
    fn new() -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
        // As tests/k3_recovery_single_leg_close.rs: the config envelope needs MM to cover a
        // full 5%-per-slot move, so IM = MM = 10%.
        cfg.initial_margin_bps = 1_000;
        cfg.maintenance_margin_bps = 1_000;
        cfg.max_price_move_bps_per_slot = 500;
        let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0).unwrap();
        let mut markets = vec![Market::new(0, EngineAssetSlotV16Account::default())];
        header
            .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, PRICE, 1)
            .unwrap();
        let accounts = (0..3)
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
        Book {
            header,
            markets,
            accounts,
            slot: 1,
            price: PRICE,
            deposited: 0,
        }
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
    fn trade(&mut self, long: usize, short: usize, q: i128) {
        let px = self.price;
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        let (l, r) = self.accounts.split_at_mut(short);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut l[long]),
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
    }
    fn move_to(&mut self, price: u64) {
        self.slot += 1;
        self.price = price;
        let slot = self.slot;
        let mut m = self.m();
        m.set_asset_raw_oracle_target_not_atomic(0, price).unwrap();
        m.accrue_asset_to_not_atomic(0, slot, price, 0, true)
            .unwrap();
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
    /// Brings account `i` current: a refresh, or (after a B booking) the permissionless crank.
    fn settle(&mut self, i: usize) {
        for _ in 0..64 {
            match self.tx(i, |m, a| m.full_account_refresh_not_atomic(a).map(|_| ())) {
                Ok(()) => return,
                Err(V16Error::BStale) | Err(V16Error::Stale) => {
                    self.tx(i, |m, a| {
                        let now_slot = m.header.current_slot.get();
                        m.permissionless_auto_crank_not_atomic(
                            a,
                            AutoCrankWorkV16 {
                                now_slot,
                                observations: &[],
                                resolved_close_fee_rate_per_slot: 0,
                            },
                        )
                        .map(|_| ())
                    })
                    .unwrap_or_else(|e| panic!("crank {i}: {e:?}"));
                }
                Err(e) => panic!("refresh {i}: {e:?}"),
            }
        }
        panic!("account {i} not current after 64 cranks");
    }
    fn equity(&self, i: usize) -> i128 {
        self.accounts[i].capital.get() as i128 + self.accounts[i].pnl.get()
    }
    fn survivors(&self) -> i128 {
        self.equity(BIG) + self.equity(SHORT)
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

/// boring_52 Part A on our engine: returns the book after the haircut, survivors settled.
fn haircut_book(insurance: u128) -> Book {
    let mut b = Book::new();
    // Same sizes as boring_52: small long 400, big long 9_597, one short 9_997.
    b.dep(SMALL, 45_000);
    b.dep(BIG, 100_000_000);
    b.dep(SHORT, 100_000_000);
    if insurance != 0 {
        // A long's bankruptcy draws domain (0, Short) = 1.
        b.m()
            .deposit_domain_insurance_not_atomic(1, insurance)
            .unwrap();
        b.deposited += insurance;
    }
    b.trade(SMALL, SHORT, 400);
    b.trade(BIG, SHORT, 9_597);
    // Three 5% falls (as tests/k3_recovery_single_leg_close.rs): SMALL's loss (~57_000) exceeds
    // its 45_000 capital, so its liquidation is bankrupt and has no counterparty.
    for _ in 0..3 {
        let p = b.price - b.price / 20;
        b.move_to(p);
    }
    let out = b
        .tx(SMALL, |m, a| {
            m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: 0 })
        })
        .unwrap_or_else(|e| panic!("liquidate SMALL: {e:?}"));
    assert_eq!(out.closed_q, 400, "{out:?}");
    let asset = b.markets[0].engine.asset.try_to_runtime().unwrap();
    assert_eq!(
        asset.oi_eff_short_q, 9_597,
        "short side haircut to the long OI"
    );
    assert!(
        asset.a_short < ADL_ONE && asset.a_short > ADL_ONE / 100 * 95,
        "non-exact ~4% haircut: a_short {}",
        asset.a_short
    );
    b.settle(BIG);
    b.settle(SHORT);
    b.conservation("after haircut");
    b
}

fn run_cycles(insurance: u128, cycles: u64, settle_every_cycle: bool, step: u64) {
    let label = format!("ins={insurance} cycles={cycles} every={settle_every_cycle} step={step}");
    let mut b = haircut_book(insurance);
    let base = b.price;
    let eq_pre = b.survivors();
    let mut settles = 0u64;
    let mut prev = eq_pre;
    let mut moved = false;
    for _ in 0..cycles {
        b.move_to(base + step);
        if settle_every_cycle {
            let big_before = b.equity(BIG);
            b.settle(BIG);
            b.settle(SHORT);
            settles += 2;
            moved |= b.equity(BIG) != big_before;
        }
        b.move_to(base);
        if settle_every_cycle {
            b.settle(BIG);
            b.settle(SHORT);
            settles += 2;
            // Back at the base price: total equity never rises.
            let now = b.survivors();
            assert!(
                now <= prev,
                "{label}: rounding created value ({prev} -> {now})"
            );
            prev = now;
        }
    }
    b.settle(BIG);
    b.settle(SHORT);
    settles += 2;
    let eq_post = b.survivors();
    assert!(
        eq_post <= eq_pre,
        "{label}: rounding created value ({eq_pre} -> {eq_post})"
    );
    let bleed = (eq_pre - eq_post) as u64;
    eprintln!("{label}: bleed {bleed} atoms over {settles} settlements");
    assert!(
        bleed <= settles,
        "{label}: bleed {bleed} atoms > 1 atom per settlement ({settles})"
    );
    if settle_every_cycle && step >= 1_000 {
        assert!(
            moved,
            "{label}: the step never moved a settled balance (vacuous)"
        );
    }
    b.conservation(&label);
}

/// +-1 unit is boring_52's step; 7 and 1_000_003 units make every settlement round a real
/// fractional amount through the non-exact `a_short`.
const STEPS: [u64; 3] = [1, 7, 1_000_003];

#[test]
fn r5_post_adl_reduced_side_bleed_bounded_settle_every_cycle() {
    for insurance in [0u128, 1_000_000] {
        for step in STEPS {
            run_cycles(insurance, 2_000, true, step);
        }
    }
}

#[test]
fn r5_post_adl_reduced_side_bleed_bounded_settle_at_end() {
    for insurance in [0u128, 1_000_000] {
        for step in STEPS {
            run_cycles(insurance, 2_000, false, step);
        }
    }
}
