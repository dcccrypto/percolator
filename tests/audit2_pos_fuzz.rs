//! audit2/positions: stateful fuzzer for how positions move through time at real leverage.
//!
//! Unlike v16_fuzzing (price 1..2, 100% margin) and kf_world (fully collateralized, no fees),
//! this world runs a leveraged market (maintenance 5%, initial 10%), trading and liquidation
//! fees, capped price walks with funding, keepers that skip slots (so accounts go bankrupt and
//! socialize through insurance / B / ADL), live exits (close out + withdraw), resolution and a
//! full wind-down. Every op runs with transaction atomicity (Err rolls back).
//!
//! Invariants after every op:
//!   I1 engine validators (validate_shape + validate_with_market per account; audit-scan adds more)
//!   I2 vault == external in - external out (exact)
//!   I3 c_tot == sum(capital)
//!   I4 junior residual >= 0 (vault >= c_tot + insurance + provider earnings + fresh backing)
//!   I5 per side: OI_eff <= sum(effective |pos|) < OI_eff + legs (spec 5.1a), when epochs current
//! End of run (can-exit + conservation):
//!   E1 after resolve, every account reaches Closed within a bounded number of rounds
//!   E2 sum(payouts) + provider out + insurance + vault_end == vault at resolve (nothing created)
//!   E3 an account with no position and no loss history is paid back at least its capital
//!
//! Run: AUDIT2_SEEDS=0..2000 AUDIT2_LEN=400 cargo test --release --features "fuzz audit-scan"
//!      --test audit2_pos_fuzz -- --ignored --nocapture fuzz_long
#![cfg(feature = "fuzz")]
#![allow(dead_code)]

use percolator::{
    AdlWindDownBoundV16, AdlWindDownRequestV16, AutoCrankObservationV16, AutoCrankPlanV16,
    AutoCrankWorkV16, EngineAssetSlotV16Account, LiquidationRequestV16, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account, ResolvedCloseOutcomeV16,
    TradeRequestV16, V16Config, V16Error, BOUND_SCALE, POS_SCALE,
};
use std::collections::BTreeMap;

pub const PX0: u64 = 1_000_000;
pub static TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub const LIFETIME: u64 = 100_000;

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub assets: usize,
    pub accounts: usize,
    pub mm_bps: u64,
    pub im_bps: u64,
    pub fee_bps: u64,
    pub liq_fee_bps: u64,
    pub move_bps: u64,
    pub max_dt: u64,
    pub funding_max: u64,
}

pub fn cfg_for(p: &Params) -> V16Config {
    let mut cfg = V16Config::public_user_fund_with_market_slots(
        p.assets as u16,
        p.assets as u32,
        0,
        LIFETIME,
    );
    cfg.maintenance_margin_bps = p.mm_bps;
    cfg.initial_margin_bps = p.im_bps;
    cfg.max_trading_fee_bps = p.fee_bps;
    cfg.liquidation_fee_bps = p.liq_fee_bps;
    cfg.liquidation_fee_cap = 1_000_000_000_000;
    cfg.min_liquidation_abs = 0;
    cfg.min_nonzero_mm_req = 100;
    cfg.min_nonzero_im_req = 200;
    cfg.max_price_move_bps_per_slot = p.move_bps;
    cfg.max_accrual_dt_slots = p.max_dt;
    cfg.max_abs_funding_e9_per_slot = p.funding_max;
    cfg.min_funding_lifetime_slots = p.max_dt;
    // Product default (launch create-market-args.ts:61) is 500; engine default is 1.
    cfg.max_bankrupt_close_lifetime_slots = std::env::var("AUDIT2_CLOSE_LIFE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    cfg
}

fn account_fixture(seed: u8) -> PortfolioAccountV16Account {
    let header = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
        [1; 32], [seed; 32], [3; 32],
    ));
    let mut account = PortfolioAccountV16Account::default();
    account.init_empty_in_place(header).unwrap();
    account
}

fn pair<'a, 'b>(
    a: &'a mut [PortfolioV16ViewMut<'b>],
    i: usize,
    j: usize,
) -> (
    &'a mut PortfolioV16ViewMut<'b>,
    &'a mut PortfolioV16ViewMut<'b>,
) {
    assert_ne!(i, j);
    if i < j {
        let (lo, hi) = a.split_at_mut(j);
        (&mut lo[i], &mut hi[0])
    } else {
        let (lo, hi) = a.split_at_mut(i);
        (&mut hi[0], &mut lo[j])
    }
}

fn liq1(
    m: &mut MarketGroupV16ViewMut<'_, u64>,
    a: &mut PortfolioV16ViewMut<'_>,
    asset: usize,
    exempt: bool,
) -> Result<percolator::LiquidationOutcomeV16, V16Error> {
    let req = LiquidationRequestV16 { asset_index: asset };
    if exempt {
        m.liquidate_account_s1a_exempt_not_atomic(a, req)
    } else {
        m.liquidate_account_not_atomic(a, req)
    }
}

#[derive(Clone)]
pub struct W {
    pub p: Params,
    pub header: MarketGroupV16HeaderAccount,
    pub markets: Vec<Market<u64>>,
    pub accts: Vec<PortfolioAccountV16Account>,
    pub px: Vec<u64>,
    pub slot: u64,
    pub ext_in: u128,
    pub ext_out: u128,
    /// Per account: ever held a position (so a loss is possible).
    pub ever_traded: Vec<bool>,
    pub deposited: Vec<u128>,
    pub withdrawn: Vec<u128>,
    pub errs: BTreeMap<String, u64>,
    pub oks: BTreeMap<&'static str, u64>,
    /// A1-04 (engine #431): replay through the feature-gated S1(a)-exempt liquidation / crank
    /// entries, so a witness recorded on a tree without S1(a) reaches the same state here.
    pub s1a_exempt: bool,
}

impl W {
    pub fn new(p: Params, deposits: &[u128]) -> Result<Self, V16Error> {
        let cfg = cfg_for(&p);
        let mut header =
            MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, p.assets as u32, 0)?;
        let mut markets: Vec<Market<u64>> = (0..p.assets)
            .map(|i| Market::new(i as u64, EngineAssetSlotV16Account::default()))
            .collect();
        for i in 0..p.assets {
            header.activate_empty_asset_slot_not_atomic(
                i as u32,
                &mut markets[i].engine,
                PX0,
                (i + 1) as u64,
            )?;
        }
        {
            let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
            for i in 0..p.assets {
                m.accrue_asset_to_not_atomic(i, p.assets as u64, PX0, 0, true)?;
            }
        }
        let mut w = W {
            p,
            header,
            markets,
            accts: (0..deposits.len())
                .map(|i| account_fixture(10 + i as u8))
                .collect(),
            px: vec![PX0; p.assets],
            slot: p.assets as u64,
            ext_in: 0,
            ext_out: 0,
            ever_traded: vec![false; deposits.len()],
            deposited: vec![0; deposits.len()],
            withdrawn: vec![0; deposits.len()],
            errs: BTreeMap::new(),
            oks: BTreeMap::new(),
            s1a_exempt: false,
        };
        for (i, d) in deposits.iter().enumerate() {
            w.op("register", |m, a| {
                m.register_empty_materialized_portfolio_not_atomic(&a[i].as_view())
            })?;
            w.deposit(i, *d)?;
        }
        Ok(w)
    }

    pub fn op<R>(
        &mut self,
        name: &'static str,
        f: impl FnOnce(
            &mut MarketGroupV16ViewMut<'_, u64>,
            &mut [PortfolioV16ViewMut<'_>],
        ) -> Result<R, V16Error>,
    ) -> Result<R, V16Error> {
        let snapshot = (self.header, self.markets.clone(), self.accts.clone());
        let result = {
            let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
            let mut views: Vec<PortfolioV16ViewMut<'_>> = self
                .accts
                .iter_mut()
                .map(PortfolioV16ViewMut::new)
                .collect();
            f(&mut m, &mut views)
        };
        match &result {
            Err(e) => {
                self.header = snapshot.0;
                self.markets = snapshot.1;
                self.accts = snapshot.2;
                *self.errs.entry(format!("{name}:{e:?}")).or_default() += 1;
            }
            Ok(_) => *self.oks.entry(name).or_default() += 1,
        }
        result
    }

    pub fn deposit(&mut self, i: usize, amt: u128) -> Result<(), V16Error> {
        self.op("deposit", |m, a| m.deposit_not_atomic(&mut a[i], amt))?;
        self.ext_in += amt;
        self.deposited[i] += amt;
        Ok(())
    }

    pub fn withdraw(&mut self, i: usize, amt: u128) -> Result<(), V16Error> {
        self.op("withdraw", |m, a| m.withdraw_not_atomic(&mut a[i], amt))?;
        self.ext_out += amt;
        self.withdrawn[i] += amt;
        Ok(())
    }

    /// Effective signed position (units of q) of account i on asset, from the account's leg.
    pub fn eff_pos(&self, i: usize, asset: usize) -> i128 {
        let st = &self.markets[asset].engine.asset;
        for leg in self.accts[i].legs.iter() {
            if leg.active == 0 || leg.asset_index.get() as usize != asset {
                continue;
            }
            let basis = leg.basis_pos_q.get();
            if basis == 0 {
                return 0;
            }
            let long = basis > 0;
            let (a_side, epoch) = if long {
                (st.a_long.get(), st.epoch_long.get())
            } else {
                (st.a_short.get(), st.epoch_short.get())
            };
            if leg.epoch_snap.get() != epoch {
                return 0;
            }
            let ab = leg.a_basis.get();
            let num = basis.unsigned_abs() * a_side; // fits: basis <= 1e14, A <= 1e18 -> 1e32
            let e = num.div_ceil(ab) as i128;
            return if long { e } else { -e };
        }
        0
    }

    pub fn trade(
        &mut self,
        buyer: usize,
        seller: usize,
        asset: usize,
        size_q: u128,
        exec_price: u64,
        fee_bps: u64,
    ) -> Result<(), V16Error> {
        self.op("trade", |m, a| {
            let (b, s) = pair(a, buyer, seller);
            m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
                b,
                s,
                TradeRequestV16 {
                    asset_index: asset,
                    size_q: size_q as i128,
                    exec_price,
                    fee_bps,
                },
                true,
            )
        })?;
        self.ever_traded[buyer] = true;
        self.ever_traded[seller] = true;
        Ok(())
    }

    /// Advances `dt` slots; every asset accrues to the new slot at its (new) price.
    pub fn step(&mut self, new_px: &[u64], funding: &[i128], dt: u64) -> Result<(), V16Error> {
        let slot = self.slot + dt;
        let prices = new_px.to_vec();
        let fund = funding.to_vec();
        self.op("step", |m, _| {
            for (a, p) in prices.iter().enumerate() {
                m.set_asset_raw_oracle_target_not_atomic(a, *p)?;
                m.accrue_asset_to_not_atomic(a, slot, *p, fund[a], true)?;
            }
            Ok(())
        })?;
        self.slot = slot;
        self.px = new_px.to_vec();
        Ok(())
    }

    pub fn refresh(&mut self, i: usize) -> Result<(), V16Error> {
        self.op("refresh", |m, a| {
            m.full_account_refresh_not_atomic(&mut a[i]).map(|_| ())
        })
    }

    pub fn liquidate(&mut self, i: usize, asset: usize) -> Result<(), V16Error> {
        let exempt = self.s1a_exempt;
        let r = self.op("liquidate", |m, a| liq1(m, &mut a[i], asset, exempt))?;
        if r.closed_q > 0 {
            *self.oks.entry("liq_closed").or_default() += 1;
        }
        // Same slot, same price: a partial liquidation should restore health, so a second one
        // must be refused (otherwise a keeper can farm fees off one account in one slot).
        if r.closed_q > 0 && self.accts[i].legs.iter().any(|l| l.active != 0) {
            let mut w2 = self.clone();
            if let Ok(r2) = w2.op("liquidate", |m, a| liq1(m, &mut a[i], asset, exempt)) {
                if r2.closed_q > 0 {
                    let k = if r2.fee_charged > 0 {
                        "LIQ-REPEAT-FEE"
                    } else {
                        "LIQ-REPEAT"
                    };
                    *self.errs.entry(k.into()).or_default() += 1;
                    if std::env::var("AUDIT2_STRICT_LIQ").is_ok()
                        && r2.fee_charged > 0
                        && r.insurance_used == 0
                        && r.residual_booked == 0
                    {
                        // surfaced through violations() on the next check
                        self.errs.insert(
                            format!("LIQ-REPEAT-STRICT first {:?} second {:?}", r, r2),
                            1,
                        );
                    }
                }
            }
        }
        if r.insurance_used > 0 {
            *self.oks.entry("liq_insurance").or_default() += 1;
        }
        if r.residual_booked > 0 {
            *self.oks.entry("liq_residual_booked").or_default() += 1;
        }
        if r.explicit_loss > 0 {
            *self.oks.entry("liq_explicit_loss").or_default() += 1;
        }
        if r.fee_charged > 0 {
            *self.oks.entry("liq_fee").or_default() += 1;
        }
        Ok(())
    }

    pub fn convert(&mut self, i: usize) -> Result<u128, V16Error> {
        self.op("convert", |m, a| {
            m.convert_released_pnl_to_capital_not_atomic(&mut a[i])
        })
    }

    pub fn crank(&mut self, i: usize) -> Result<AutoCrankPlanV16, V16Error> {
        let now_slot = self.slot;
        let obs: Vec<AutoCrankObservationV16> = self
            .px
            .iter()
            .enumerate()
            .map(|(asset_index, px)| AutoCrankObservationV16 {
                asset_index,
                effective_price: *px,
                funding_rate_e9: 0,
            })
            .collect();
        let vault_before = self.header.vault.get();
        let exempt = self.s1a_exempt;
        let r = self.op("crank", |m, a| {
            let work = AutoCrankWorkV16 {
                now_slot,
                observations: &obs,
                resolved_close_fee_rate_per_slot: 0,
            };
            if exempt {
                m.permissionless_auto_crank_s1a_exempt_not_atomic(&mut a[i], work)
            } else {
                m.permissionless_auto_crank_not_atomic(&mut a[i], work)
            }
            .map(|r| r.selected)
        });
        // A crank that closes a resolved account pays it out of the vault.
        let vault_after = self.header.vault.get();
        if vault_after < vault_before {
            if matches!(r, Ok(AutoCrankPlanV16::CloseResolved)) {
                self.ext_out += vault_before - vault_after;
                self.withdrawn[i] += vault_before - vault_after;
            }
        }
        r
    }

    pub fn junior_residual(&self) -> i128 {
        let h = &self.header;
        h.vault.get() as i128
            - h.c_tot.get() as i128
            - h.insurance.get() as i128
            - h.backing_provider_earnings_total.get() as i128
            - (h.source_fresh_backing_total_num.get() / BOUND_SCALE) as i128
    }

    pub fn validate(&self) -> Result<(), V16Error> {
        let mut header = self.header;
        let mut markets = self.markets.clone();
        let mut accts = self.accts.clone();
        let m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        m.validate_shape()?;
        for a in accts.iter_mut() {
            PortfolioV16ViewMut::new(a).validate_with_market(&m.as_view())?;
        }
        Ok(())
    }

    pub fn violations(&self) -> Vec<String> {
        let mut out = vec![];
        if let Err(e) = self.validate() {
            out.push(format!("I1 validate: {e:?}"));
        }
        let h = &self.header;
        if self.ext_in < self.ext_out || h.vault.get() != self.ext_in - self.ext_out {
            out.push(format!(
                "I2 vault {} != in {} - out {}",
                h.vault.get(),
                self.ext_in,
                self.ext_out
            ));
        }
        let cap: u128 = self.accts.iter().map(|a| a.capital.get()).sum();
        if cap != h.c_tot.get() {
            out.push(format!("I3 c_tot {} != sum capital {}", h.c_tot.get(), cap));
        }
        if self.junior_residual() < 0 {
            out.push(format!("I4 junior residual {}", self.junior_residual()));
        }
        for asset in 0..self.p.assets {
            let st = &self.markets[asset].engine.asset;
            if st.lifecycle == 5 {
                continue;
            }
            for long in [true, false] {
                let oi = if long {
                    st.oi_eff_long_q.get()
                } else {
                    st.oi_eff_short_q.get()
                };
                let mut sum: u128 = 0;
                let mut legs: u128 = 0;
                let mut stale = false;
                for i in 0..self.accts.len() {
                    for leg in self.accts[i].legs.iter() {
                        if leg.active == 0 || leg.asset_index.get() as usize != asset {
                            continue;
                        }
                        let b = leg.basis_pos_q.get();
                        if b == 0 || (b > 0) != long {
                            continue;
                        }
                        let epoch = if long {
                            st.epoch_long.get()
                        } else {
                            st.epoch_short.get()
                        };
                        if leg.epoch_snap.get() != epoch {
                            stale = true;
                            continue;
                        }
                        legs += 1;
                        sum += self.eff_pos(i, asset).unsigned_abs();
                    }
                }
                if stale {
                    continue;
                }
                // spec 5.1a states the bound for OI_eff_side > 0; at OI 0 the remaining
                // current-epoch legs are dust that detach on reset (spec lines 932-945).
                if oi > 0 && legs > 0 && !(oi <= sum && sum < oi + legs) {
                    out.push(format!(
                        "I5 asset {asset} long={long}: oi {oi} sum eff {sum} legs {legs}"
                    ));
                }
            }
        }
        out
    }

    pub fn describe(&self) -> String {
        let h = &self.header;
        let mut s = format!(
            "mode {} slot {} px {:?} vault {} c_tot {} ins {} jr {} in {} out {}\n",
            self.header.mode,
            self.slot,
            self.px,
            h.vault.get(),
            h.c_tot.get(),
            h.insurance.get(),
            self.junior_residual(),
            self.ext_in,
            self.ext_out
        );
        for a in 0..self.p.assets {
            let st = &self.markets[a].engine.asset;
            s += &format!(
                "  asset {a}: oi L {} S {} A L {} S {} mode L {} S {} stored L {} S {} stale L {} S {} epoch L {} S {}\n",
                st.oi_eff_long_q.get(),
                st.oi_eff_short_q.get(),
                st.a_long.get(),
                st.a_short.get(),
                st.mode_long,
                st.mode_short,
                st.stored_pos_count_long.get(),
                st.stored_pos_count_short.get(),
                st.stale_account_count_long.get(),
                st.stale_account_count_short.get(),
                st.epoch_long.get(),
                st.epoch_short.get()
            );
        }
        for (i, a) in self.accts.iter().enumerate() {
            let pos: Vec<i128> = (0..self.p.assets).map(|k| self.eff_pos(i, k)).collect();
            s += &format!(
                "  acct {i}: cap {} pnl {} fee_credits {} pos {:?} dep {} wd {} locks liq {} reb {}\n",
                a.capital.get(),
                a.pnl.get(),
                a.fee_credits.get(),
                pos,
                self.deposited[i],
                self.withdrawn[i],
                a.liquidation_lock,
                a.rebalance_lock
            );
        }
        s
    }

    /// Resolve and wind down. Returns Err(description) on a can-exit or conservation failure.
    fn strict(name: &str) -> bool {
        std::env::var(name).is_ok()
    }

    /// I6: in Live mode, after a full refresh, no account may be flat with capital 0 and a
    /// negative PnL that no lock, close ledger or bankruptcy path is carrying (C2 shape).
    pub fn stranded_deficits(&self) -> Vec<usize> {
        let mut out = vec![];
        if self.header.mode != 0 {
            return out;
        }
        for i in 0..self.accts.len() {
            let mut w = self.clone();
            let _ = w.refresh(i);
            let a = &w.accts[i];
            let flat = a.legs.iter().all(|l| l.active == 0);
            if flat
                && a.capital.get() == 0
                && a.pnl.get() < 0
                && a.close_progress.active == 0
                && a.liquidation_lock == 0
            {
                out.push(i);
            }
        }
        out
    }

    /// Keepers for `slots` slots at an unchanged price: refresh, liquidate and crank everyone.
    pub fn keepers(&mut self, slots: u64) {
        let px = self.px.clone();
        let z = vec![0i128; self.p.assets];
        for _ in 0..slots {
            let _ = self.step(&px, &z, 1);
            for i in 0..self.accts.len() {
                let _ = self.refresh(i);
                for a in 0..self.p.assets {
                    let _ = self.liquidate(i, a);
                }
                self.crank_all(i);
            }
        }
    }

    fn crank_all(&mut self, i: usize) {
        for _ in 0..8 {
            match self.crank(i) {
                Ok(AutoCrankPlanV16::NoAction) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }

    /// Live-mode exit: keepers crank, recovery legs close at mark (tag 130), opposite
    /// positions are paired off at the mark, released PnL converts and capital is withdrawn.
    /// L2: every account reaches flat. L3: every flat account withdraws its capital.
    pub fn live_exit(&mut self) -> Result<(), String> {
        let n = self.accts.len();
        let mut long_wait = false;
        for _round in 0..16 {
            if self.header.mode != 0 {
                break;
            }
            for i in 0..n {
                let _ = self.refresh(i);
                self.crank_all(i);
            }
            for a in 0..self.p.assets {
                for i in 0..n {
                    let _ = self.op("recovery_close", |m, ac| {
                        m.close_recovery_leg_at_mark_not_atomic(&mut ac[i], a)
                            .map(|_| ())
                    });
                }
                for _k in 0..(2 * n) {
                    let longs: Vec<(usize, i128)> = (0..n)
                        .map(|i| (i, self.eff_pos(i, a)))
                        .filter(|x| x.1 > 0)
                        .collect();
                    let shorts: Vec<(usize, i128)> = (0..n)
                        .map(|i| (i, self.eff_pos(i, a)))
                        .filter(|x| x.1 < 0)
                        .collect();
                    let (Some(&(li, lq)), Some(&(si, sq))) = (
                        longs.iter().max_by_key(|x| x.1),
                        shorts.iter().min_by_key(|x| x.1),
                    ) else {
                        break;
                    };
                    let q = lq.unsigned_abs().min(sq.unsigned_abs());
                    let px = self.px[a];
                    let _ = self.refresh(li);
                    let _ = self.refresh(si);
                    if self.trade(si, li, a, q, px, 0).is_err() {
                        self.crank_all(li);
                        self.crank_all(si);
                        break;
                    }
                    // A bankrupt close leaves a ledger that must advance in the same slot.
                    self.crank_all(li);
                    self.crank_all(si);
                }
            }
            for i in 0..n {
                let _ = self.refresh(i);
                let _ = self.convert(i);
                let flat = self.accts[i].legs.iter().all(|l| l.active == 0);
                let cap = self.accts[i].capital.get();
                if flat && cap > 0 {
                    let _ = self.withdraw(i, cap);
                }
            }
            let all_flat = (0..n).all(|i| self.accts[i].legs.iter().all(|l| l.active == 0));
            if all_flat && !long_wait {
                // Let warmup / backing horizons pass at an unchanged price.
                long_wait = true;
                let px = self.px.clone();
                let z = vec![0i128; self.p.assets];
                for _ in 0..4 {
                    let _ = self.step(&px, &z, self.p.max_dt);
                }
                let later = self.slot + 2 * LIFETIME;
                let _ = self.op("long_wait", |m, _| {
                    for (a, p) in px.iter().enumerate() {
                        m.accrue_asset_to_not_atomic(a, later, *p, 0, true)?;
                    }
                    Ok(())
                });
                if self.header.current_slot.get() >= later {
                    self.slot = later;
                }
                // Permissionless tag 89 ExpireBackingBucket on every lapsed domain.
                for d in 0..(2 * self.p.assets) {
                    let now = self.slot;
                    let _ = self.op("expire_bucket", |m, _| {
                        m.expire_source_backing_bucket_not_atomic(d, now)
                    });
                }
                for i in 0..n {
                    let _ = self.refresh(i);
                }
            } else {
                let px = self.px.clone();
                let z = vec![0i128; self.p.assets];
                let _ = self.step(&px, &z, 1);
            }
            let v = self.violations();
            if !v.is_empty() {
                return Err(format!("live-exit invariant: {}", v.join("; ")));
            }
        }
        if self.header.mode != 0 {
            *self
                .errs
                .entry(format!("LIVE-EXIT-MODE-{}", self.header.mode))
                .or_default() += 1;
            return Ok(());
        }
        let stranded = self.stranded_deficits();
        if !stranded.is_empty() {
            *self.errs.entry("I6-STRANDED-LIVE-EXIT".into()).or_default() += 1;
            if Self::strict("AUDIT2_STRICT_I6") {
                return Err(format!("I6 stranded deficit accounts {stranded:?}"));
            }
        }
        for i in 0..n {
            let a = &self.accts[i];
            let flat = a.legs.iter().all(|l| l.active == 0);
            if !flat {
                *self.errs.entry("L2-NOT-FLAT".into()).or_default() += 1;
                if Self::strict("AUDIT2_STRICT_LIVE") {
                    return Err(format!("L2 account {i} not flat after live exit"));
                }
            } else if a.capital.get() > 0 {
                *self.errs.entry("L3-CAP-STUCK".into()).or_default() += 1;
                if Self::strict("AUDIT2_STRICT_LIVE") {
                    return Err(format!(
                        "L3 flat account {i} keeps capital {} (pnl {})",
                        a.capital.get(),
                        a.pnl.get()
                    ));
                }
            } else if a.pnl.get() > 0 {
                let big = a.pnl.get() > 1_000;
                *self
                    .errs
                    .entry(if big {
                        "L4-PNL-STUCK-BIG".into()
                    } else {
                        "L4-PNL-DUST".to_string()
                    })
                    .or_default() += 1;
                if big && Self::strict("AUDIT2_STRICT_LIVE") {
                    return Err(format!(
                        "L4 flat account {i} keeps pnl {} it cannot convert",
                        a.pnl.get()
                    ));
                }
                if big && TRACE.load(std::sync::atomic::Ordering::Relaxed)
                    || Self::strict("AUDIT2_TRACE_L4")
                {
                    let h = &self.header;
                    println!("L4 acct {i} pnl {} reserved {} hlock {} neg {} stress {} mode {} slot {} cur {} fresh_backing {} jr {} srcdom0 {:?}",
                        a.pnl.get(), a.reserved_pnl.get(), h.bankruptcy_hlock_active, h.negative_pnl_account_count.get(), h.threshold_stress_active, h.mode, self.slot, h.current_slot.get(), h.source_fresh_backing_total_num.get(), self.junior_residual(), a.source_domains[0]);
                    let mut w = self.clone();
                    println!("   convert again: {:?}", w.convert(i));
                }
            }
        }
        Ok(())
    }

    pub fn wind_down(&mut self) -> Result<Vec<u128>, String> {
        let stranded = self.stranded_deficits();
        if !stranded.is_empty() {
            *self.errs.entry("I6-STRANDED".into()).or_default() += 1;
            if Self::strict("AUDIT2_STRICT_I6") {
                return Err(format!("I6 stranded deficit accounts {stranded:?}"));
            }
        }
        // Bring everyone current first (as keepers would), then resolve.
        for i in 0..self.accts.len() {
            let _ = self.refresh(i);
        }
        let _vault0 = self.header.vault.get();
        self.slot += 1;
        let rs = self.slot;
        if self.header.mode == 2 {
            // Recovery (permissionless, e.g. an expired bankrupt close): crank to Resolved.
            for i in 0..self.accts.len() {
                self.crank_all(i);
                if self.header.mode == 1 {
                    break;
                }
            }
            *self.errs.entry("WIND-FROM-RECOVERY".into()).or_default() += 1;
        }
        if self.header.mode == 1 {
            *self.errs.entry("WIND-ALREADY-RESOLVED".into()).or_default() += 1;
        } else {
            self.op("resolve", |m, _| m.resolve_market_not_atomic(rs))
                .map_err(|e| format!("E0 resolve failed: {e:?}"))?;
        }
        let vault0 = self.header.vault.get();
        let n = self.accts.len();
        let mut payouts: Vec<Option<u128>> = vec![None; n];
        let mut last_err: Vec<Option<V16Error>> = vec![None; n];
        for _round in 0..64 {
            for i in 0..n {
                if payouts[i].is_some() {
                    continue;
                }
                match self.op("close_resolved", |m, a| {
                    m.close_resolved_account_not_atomic(&mut a[i], 0)
                }) {
                    Ok(ResolvedCloseOutcomeV16::ProgressOnly) => {}
                    Ok(ResolvedCloseOutcomeV16::Closed { payout }) => payouts[i] = Some(payout),
                    Err(e) => last_err[i] = Some(e),
                }
            }
            if payouts.iter().all(Option::is_some) {
                break;
            }
        }
        if payouts.iter().any(Option::is_none) && std::env::var("AUDIT2_STRICT_C3").is_err() {
            // Known C3: a face-burn rounding error blocks payouts until backing expiry.
            *self
                .errs
                .entry(format!(
                    "C3-DELAY errs {:?}",
                    last_err.iter().flatten().collect::<Vec<_>>()
                ))
                .or_default() += 1;
            let later = rs + 3 * LIFETIME;
            let _ = self.op("adv_resolved", |m, _| {
                m.advance_resolved_slot_not_atomic(later)
            });
            for _round in 0..64 {
                for i in 0..n {
                    if payouts[i].is_some() {
                        continue;
                    }
                    match self.op("close_resolved", |m, a| {
                        m.close_resolved_account_not_atomic(&mut a[i], 0)
                    }) {
                        Ok(ResolvedCloseOutcomeV16::ProgressOnly) => {}
                        Ok(ResolvedCloseOutcomeV16::Closed { payout }) => payouts[i] = Some(payout),
                        Err(e) => last_err[i] = Some(e),
                    }
                }
            }
        }
        if payouts.iter().any(Option::is_none) {
            return Err(format!(
                "E1 accounts did not close: {:?} errs {:?}",
                payouts
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.is_none())
                    .map(|(i, _)| i)
                    .collect::<Vec<_>>(),
                last_err
            ));
        }
        let mut payouts: Vec<u128> = payouts.into_iter().map(Option::unwrap).collect();
        // Late top-ups.
        let end_slot = rs + 4 * LIFETIME;
        let _ = self.op("adv_resolved", |m, _| {
            m.advance_resolved_slot_not_atomic(end_slot)
        });
        for i in 0..n {
            if self.accts[i].resolved_payout_receipt.present != 0 {
                if let Ok(paid) = self.op("topup", |m, a| {
                    m.claim_resolved_payout_topup_not_atomic(&mut a[i])
                }) {
                    payouts[i] += paid;
                }
            }
        }
        for i in 0..n {
            if !self.ever_traded[i] {
                let want = self.deposited[i] - self.withdrawn[i];
                if payouts[i] != want {
                    return Err(format!(
                        "E3 never-traded account {i} paid {} but put in {want}",
                        payouts[i]
                    ));
                }
            }
        }
        let paid: u128 = payouts.iter().sum();
        if paid > vault0 {
            return Err(format!("E2 paid {paid} > vault at resolve {vault0}"));
        }
        // Conservation: engine vault must have dropped by exactly what was paid.
        let v1 = self.header.vault.get();
        if v1 + paid != vault0 {
            return Err(format!(
                "E2 vault {vault0} -> {v1} but paid {paid} (diff {})",
                vault0 as i128 - v1 as i128 - paid as i128
            ));
        }
        Ok(payouts)
    }
}

// ------------------------------------------------------------------------------ generator

pub struct Rng(pub u64);
impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03 | 1)
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Trade {
        buyer: usize,
        seller: usize,
        asset: usize,
        size_q: u128,
        px_off_bps: i64,
        fee_bps: u64,
        lev_x10: u64,
    },
    /// Close i's position on asset against j at exec price offset.
    CloseOut {
        i: usize,
        j: usize,
        asset: usize,
        px_off_bps: i64,
    },
    Step {
        dt: u64,
        moves_bps: [i64; 2],
        funding: [i128; 2],
    },
    Refresh(usize),
    Crank(usize),
    Liquidate(usize, usize),
    /// Keeper pass: refresh + liquidate everyone.
    Keeper,
    /// Liquidate i on asset against standing counterparty j (vault-LP path).
    LiquidateMatched(usize, usize, usize),
    Convert(usize),
    WithdrawAll(usize),
    Withdraw(usize, u128),
    Deposit(usize, u128),
    /// Admin: put one asset of a Live market into asset Recovery (wrapper UpdateAssetLifecycle).
    AssetRecovery(usize),
    /// Permissionless tag 130: close i's leg on a Recovery asset at the mark.
    RecoveryClose(usize, usize),
    /// Raw oracle target wicks away from the engine mark (no accrual); later steps reset it.
    Wick(usize, i64),
    /// Permissionless tag 104 ADL wind-down of i's leg on asset (caller-attested expiry).
    WindDown(usize, usize),
    /// S10 auto-crank of i with j as the bound standing counterparty on asset (wrapper vault-LP
    /// path, v16_program.rs:32136) and the given S10 grant (0 = tag-77 prelude).
    CrankCp(usize, usize, usize, u8),
}

#[derive(Clone, Debug)]
pub struct Case {
    pub p: Params,
    pub deposits: Vec<u128>,
    pub ops: Vec<Op>,
}

fn recovery_ops() -> bool {
    std::env::var("AUDIT2_RECOVERY").is_ok()
}

pub fn gen_case(seed: u64, len: usize) -> Case {
    let mut r = Rng::new(seed);
    let assets = 1 + r.below(2) as usize;
    let accounts = 3 + r.below(4) as usize;
    let mm = [500u64, 500, 1000, 300][r.below(4) as usize];
    let im = mm * 2;
    let p = Params {
        assets,
        accounts,
        mm_bps: mm,
        im_bps: im,
        fee_bps: [0u64, 5, 10, 30][r.below(4) as usize],
        liq_fee_bps: [0u64, 50, 100][r.below(3) as usize],
        move_bps: [10u64, 25, 50][r.below(3) as usize],
        max_dt: [1u64, 2, 4][r.below(3) as usize],
        funding_max: [0u64, 100, 1000][r.below(3) as usize],
    };
    let deposits: Vec<u128> = (0..accounts)
        .map(|_| match r.below(4) {
            0 => 10_000_000 * (1 + r.below(10) as u128),
            1 => 100_000_000 * (1 + r.below(10) as u128),
            2 => 1_000_000_000 * (1 + r.below(10) as u128),
            _ => 1 + r.below(1_000_000) as u128,
        })
        .collect();
    let mut ops = vec![];
    // Regime: a drift per asset that flips now and then, to push accounts underwater.
    let mut drift = [0i64; 2];
    for _ in 0..len {
        if r.chance(1, 25) {
            for d in drift.iter_mut() {
                *d = [-1i64, 1, -1, 1, 0][r.below(5) as usize];
            }
        }
        if std::env::var("AUDIT2_WICK").is_ok() && r.chance(1, 10) {
            ops.push(Op::Wick(
                r.below(assets as u64) as usize,
                [-3000i64, -1500, -500, 500, 1500, 3000][r.below(6) as usize],
            ));
            continue;
        }
        if std::env::var("AUDIT2_CRANKCP").is_ok() && r.chance(1, 8) {
            let i = r.below(accounts as u64) as usize;
            let j = (i + 1 + r.below(accounts as u64 - 1) as usize) % accounts;
            ops.push(Op::CrankCp(
                i,
                j,
                r.below(assets as u64) as usize,
                if r.chance(1, 3) {
                    0
                } else {
                    percolator::S10_MAX_MOVES_PER_INSTRUCTION
                },
            ));
            continue;
        }
        if std::env::var("AUDIT2_WINDDOWN").is_ok() && r.chance(1, 12) {
            ops.push(Op::WindDown(
                r.below(accounts as u64) as usize,
                r.below(assets as u64) as usize,
            ));
            continue;
        }
        if recovery_ops() {
            if r.chance(1, 300) {
                ops.push(Op::AssetRecovery(r.below(assets as u64) as usize));
                continue;
            }
            if r.chance(1, 15) {
                ops.push(Op::RecoveryClose(
                    r.below(accounts as u64) as usize,
                    r.below(assets as u64) as usize,
                ));
                continue;
            }
        }
        let op = match r.below(100) {
            0..=24 => {
                let buyer = r.below(accounts as u64) as usize;
                let mut seller = r.below(accounts as u64) as usize;
                if seller == buyer {
                    seller = (seller + 1) % accounts;
                }
                let units: u128 = match r.below(5) {
                    0 => 1 + r.below(10) as u128,
                    1 => 1 + r.below(1_000) as u128,
                    2 => 1_000 + r.below(100_000) as u128,
                    3 => POS_SCALE * (1 + r.below(1_000) as u128),
                    _ => POS_SCALE * (1 + r.below(20_000) as u128),
                };
                Op::Trade {
                    buyer,
                    seller,
                    asset: r.below(assets as u64) as usize,
                    size_q: units,
                    px_off_bps: r.below(41) as i64 - 20,
                    fee_bps: r.below(p.fee_bps + 1),
                    // Half the trades are sized from the smaller account's capital, up to
                    // 1.2x the initial-margin leverage (so some are refused at the edge).
                    lev_x10: if r.chance(1, 2) {
                        1 + r.below(120_000 / im + 1)
                    } else {
                        0
                    },
                }
            }
            25..=31 => {
                let i = r.below(accounts as u64) as usize;
                let mut j = r.below(accounts as u64) as usize;
                if j == i {
                    j = (j + 1) % accounts;
                }
                Op::CloseOut {
                    i,
                    j,
                    asset: r.below(assets as u64) as usize,
                    px_off_bps: r.below(11) as i64 - 5,
                }
            }
            32..=56 => {
                let dt = 1 + r.below(p.max_dt);
                let cap = (p.move_bps * dt) as i64;
                let mut moves = [0i64; 2];
                for (k, m) in moves.iter_mut().enumerate() {
                    let base = r.below(2 * cap as u64 + 1) as i64 - cap;
                    let biased = base + drift[k] * cap / 2;
                    *m = biased.clamp(-cap, cap);
                    if r.chance(3, 4) && drift[k] != 0 {
                        *m = cap * drift[k].signum();
                    }
                }
                let mut funding = [0i128; 2];
                for f in funding.iter_mut() {
                    if p.funding_max > 0 && r.chance(1, 2) {
                        *f = r.below(2 * p.funding_max + 1) as i128 - p.funding_max as i128;
                    }
                }
                Op::Step {
                    dt,
                    moves_bps: moves,
                    funding,
                }
            }
            57..=64 => Op::Refresh(r.below(accounts as u64) as usize),
            65..=70 => Op::Crank(r.below(accounts as u64) as usize),
            71..=82 => Op::Liquidate(
                r.below(accounts as u64) as usize,
                r.below(assets as u64) as usize,
            ),
            83 => Op::Keeper,
            84 => {
                let i = r.below(accounts as u64) as usize;
                Op::LiquidateMatched(
                    i,
                    (i + 1 + r.below(accounts as u64 - 1) as usize) % accounts,
                    r.below(assets as u64) as usize,
                )
            }
            85..=88 => Op::Convert(r.below(accounts as u64) as usize),
            89..=92 => Op::WithdrawAll(r.below(accounts as u64) as usize),
            93..=96 => Op::Withdraw(
                r.below(accounts as u64) as usize,
                1 + r.below(100_000_000) as u128,
            ),
            _ => Op::Deposit(
                r.below(accounts as u64) as usize,
                1 + r.below(1_000_000_000) as u128,
            ),
        };
        ops.push(op);
    }
    Case { p, deposits, ops }
}

fn apply_off(px: u64, off_bps: i64) -> u64 {
    let v = px as i128 + px as i128 * off_bps as i128 / 10_000;
    v.max(1) as u64
}

/// Plays the case; Err = first invariant violation (with op index and description).
pub fn play(c: &Case, wind: bool) -> Result<W, String> {
    play_with(c, wind, false)
}

/// `play` through the S1(a)-exempt liquidation / crank entries (see `W::s1a_exempt`).
#[allow(dead_code)]
pub fn play_s1a_exempt(c: &Case, wind: bool) -> Result<W, String> {
    play_with(c, wind, true)
}

fn play_with(c: &Case, wind: bool, s1a_exempt: bool) -> Result<W, String> {
    let mut w = match W::new(c.p, &c.deposits) {
        Ok(w) => w,
        Err(V16Error::InvalidConfig) => return Err("SKIP invalid config".into()),
        Err(e) => return Err(format!("setup: {e:?}")),
    };
    w.s1a_exempt = s1a_exempt;
    let v = w.violations();
    if !v.is_empty() {
        return Err(format!("setup: {}", v.join("; ")));
    }
    for (at, op) in c.ops.iter().enumerate() {
        let had_leg: Vec<bool> = w
            .accts
            .iter()
            .map(|a| a.legs.iter().any(|l| l.active != 0))
            .collect();
        match *op {
            Op::Trade {
                buyer,
                seller,
                asset,
                size_q,
                px_off_bps,
                fee_bps,
                lev_x10,
            } => {
                let px = apply_off(w.px[asset], px_off_bps);
                let size_q = if lev_x10 == 0 {
                    size_q
                } else {
                    let cap = w.accts[buyer]
                        .capital
                        .get()
                        .min(w.accts[seller].capital.get());
                    (cap * lev_x10 as u128 / 10 * POS_SCALE / px as u128).max(1)
                };
                for k in 0..w.accts.len() {
                    let _ = w.refresh(k);
                }
                let _ = w.trade(buyer, seller, asset, size_q, px, fee_bps);
            }
            Op::CloseOut {
                i,
                j,
                asset,
                px_off_bps,
            } => {
                let pos = w.eff_pos(i, asset);
                if pos != 0 {
                    let px = apply_off(w.px[asset], px_off_bps);
                    let (b, s) = if pos > 0 { (j, i) } else { (i, j) };
                    let _ = w.refresh(i);
                    let _ = w.refresh(j);
                    let pos = w.eff_pos(i, asset);
                    if pos != 0 {
                        let _ = w.trade(b, s, asset, pos.unsigned_abs(), px, 0);
                    }
                }
            }
            Op::Step {
                dt,
                moves_bps,
                funding,
            } => {
                let mut px = w.px.clone();
                for a in 0..c.p.assets {
                    let old = px[a] as i128;
                    // Exact cap: |new-old|*1e4 <= move_bps*dt*old.
                    let max_delta = old * (c.p.move_bps * dt) as i128 / 10_000;
                    let d = (old * moves_bps[a] as i128 / 10_000).clamp(-max_delta, max_delta);
                    px[a] = (old + d).clamp(1_000, 1_000_000_000_000) as u64;
                }
                let f: Vec<i128> = funding[..c.p.assets].to_vec();
                let _ = w.step(&px, &f, dt);
            }
            Op::Refresh(i) => {
                let _ = w.refresh(i);
            }
            Op::Crank(i) => {
                for _ in 0..8 {
                    let r = w.crank(i);
                    if TRACE.load(std::sync::atomic::Ordering::Relaxed) {
                        println!("crank {i}: {r:?} mode {}", w.header.mode);
                    }
                    match r {
                        Ok(AutoCrankPlanV16::NoAction) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            }
            Op::Liquidate(i, a) => {
                let _ = w.refresh(i);
                let _ = w.liquidate(i, a);
            }
            Op::LiquidateMatched(i, j, a) => {
                let _ = w.refresh(i);
                let _ = w.refresh(j);
                let exempt = w.s1a_exempt;
                let r = w.op("liquidate_matched", |m, accts| {
                    let (x, y) = pair(accts, i, j);
                    let req = LiquidationRequestV16 { asset_index: a };
                    if exempt {
                        m.liquidate_account_against_counterparty_s1a_exempt_not_atomic(x, y, req)
                    } else {
                        m.liquidate_account_against_counterparty_not_atomic(x, y, req)
                    }
                });
                if r.is_ok() {
                    let cp = &w.accts[j];
                    if cp.legs.iter().all(|l| l.active == 0)
                        && cp.capital.get() == 0
                        && cp.pnl.get() < 0
                        && cp.liquidation_lock == 0
                        && cp.close_progress.active == 0
                    {
                        *w.errs.entry("I6-C2-AFTER-MATCHED".into()).or_default() += 1;
                        if std::env::var("AUDIT2_STRICT_I6").is_ok() {
                            return Err(format!("op {at} {op:?}: I6 matched liquidation stranded counterparty {j} deficit {}\n{}", cp.pnl.get(), w.describe()));
                        }
                    }
                }
            }
            Op::Keeper => {
                for i in 0..w.accts.len() {
                    let _ = w.refresh(i);
                    for a in 0..c.p.assets {
                        let _ = w.liquidate(i, a);
                    }
                }
            }
            Op::Convert(i) => {
                let _ = w.refresh(i);
                let _ = w.convert(i);
            }
            Op::WithdrawAll(i) => {
                let _ = w.refresh(i);
                let _ = w.convert(i);
                let cap = w.accts[i].capital.get();
                let r = w.withdraw(i, cap);
                let flat = (0..c.p.assets).all(|k| w.eff_pos(i, k) == 0)
                    && w.accts[i].legs.iter().all(|l| l.active == 0);
                if let Err(e) = r {
                    if flat
                        && cap > 0
                        && w.accts[i].liquidation_lock == 0
                        && w.accts[i].pnl.get() >= 0
                    {
                        *w.errs
                            .entry(format!("LIVE-EXIT-BLOCKED:{e:?}"))
                            .or_default() += 1;
                        if std::env::var("AUDIT2_STRICT_EXIT").is_ok() {
                            return Err(format!("op {at} {op:?}: L1 flat account {i} cap {cap} cannot withdraw: {e:?}\n{}", w.describe()));
                        }
                    }
                }
            }
            Op::Withdraw(i, amt) => {
                let _ = w.refresh(i);
                let _ = w.withdraw(i, amt);
            }
            Op::Deposit(i, amt) => {
                let _ = w.deposit(i, amt);
            }
            Op::CrankCp(i, j, a, grant) => {
                let now_slot = w.slot;
                let obs: Vec<AutoCrankObservationV16> =
                    w.px.iter()
                        .enumerate()
                        .map(|(asset_index, px)| AutoCrankObservationV16 {
                            asset_index,
                            effective_price: *px,
                            funding_rate_e9: 0,
                        })
                        .collect();
                for _ in 0..4 {
                    let vault_before = w.header.vault.get();
                    let cp_had_leg = w.accts[j].legs.iter().any(|l| l.active != 0);
                    let exempt = w.s1a_exempt;
                    let r = w.op("crank_cp", |m, ac| {
                        let (x, y) = pair(ac, i, j);
                        let work = AutoCrankWorkV16 {
                            now_slot,
                            observations: &obs,
                            resolved_close_fee_rate_per_slot: 0,
                        };
                        if exempt {
                            m.permissionless_auto_crank_s10_with_counterparty_s1a_exempt_not_atomic(
                                x, y, a, work, grant,
                            )
                        } else {
                            m.permissionless_auto_crank_s10_with_counterparty_not_atomic(
                                x, y, a, work, grant,
                            )
                        }
                        .map(|r| r.selected)
                    });
                    let vault_after = w.header.vault.get();
                    if vault_after < vault_before
                        && matches!(r, Ok(AutoCrankPlanV16::CloseResolved))
                    {
                        w.ext_out += vault_before - vault_after;
                        w.withdrawn[i] += vault_before - vault_after;
                    }
                    let cp = &w.accts[j];
                    if r.is_ok()
                        && cp_had_leg
                        && cp.legs.iter().all(|l| l.active == 0)
                        && cp.capital.get() == 0
                        && cp.pnl.get() < 0
                        && cp.liquidation_lock == 0
                        && cp.close_progress.active == 0
                    {
                        *w.errs.entry("I6-C2-AFTER-CRANKCP".into()).or_default() += 1;
                        if std::env::var("AUDIT2_STRICT_I6").is_ok() {
                            return Err(format!("op {at} {op:?}: I6 S10 counterparty crank stranded counterparty {j} deficit {}\n{}", cp.pnl.get(), w.describe()));
                        }
                    }
                    match r {
                        Ok(AutoCrankPlanV16::NoAction) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            }
            Op::WindDown(i, a) => {
                // W1: tag 104 closes at the mark, charges no fee and leaves every account's
                // settled equity (capital + PnL) unchanged (doc at v16.rs:26174-26178).
                let mut w2 = w.clone();
                for k in 0..w2.accts.len() {
                    let _ = w2.refresh(k);
                }
                let before: Vec<i128> = w2
                    .accts
                    .iter()
                    .map(|a| a.capital.get() as i128 + a.pnl.get())
                    .collect();
                let r = w2.op("wind_down", |m, ac| {
                    m.wind_down_adl_position_not_atomic(
                        &mut ac[i],
                        AdlWindDownRequestV16 {
                            asset_index: a,
                            bound: AdlWindDownBoundV16::EpisodeExpired,
                        },
                    )
                });
                if r.is_ok() {
                    for k in 0..w2.accts.len() {
                        let _ = w2.refresh(k);
                    }
                    let after: Vec<i128> = w2
                        .accts
                        .iter()
                        .map(|a| a.capital.get() as i128 + a.pnl.get())
                        .collect();
                    // A liquidation-locked or already-negative account's deficit is written off by
                    // any refresh once its leg resets (same payout outcome as liquidating it first:
                    // tests/audit2_pos_winddown.rs), so W1 covers the others.
                    let worst = before
                        .iter()
                        .zip(after.iter())
                        .enumerate()
                        .filter(|(k, (b, _))| **b >= 0 && w.accts[*k].liquidation_lock == 0)
                        .map(|(_, (b, a))| (a - b).abs())
                        .max()
                        .unwrap_or(0);
                    if worst > 2 {
                        return Err(format!("op {at} {op:?}: W1 wind-down moved equity: before {before:?} after {after:?}\n{}", w.describe()));
                    }
                    *w2.oks.entry("wind_down_ok").or_default() += 1;
                    for k in 0..w2.accts.len() {
                        let had_leg = w.accts[k].legs.iter().any(|l| l.active != 0);
                        let a2 = &w2.accts[k];
                        if had_leg
                            && a2.legs.iter().all(|l| l.active == 0)
                            && a2.capital.get() == 0
                            && a2.pnl.get() < 0
                            && a2.liquidation_lock == 0
                            && a2.close_progress.active == 0
                        {
                            *w2.errs.entry("I6-C4-AFTER-WINDDOWN".into()).or_default() += 1;
                            if std::env::var("AUDIT2_STRICT_I6").is_ok() {
                                return Err(format!("op {at} {op:?}: I6 wind-down stranded account {k} deficit {}\n{}", a2.pnl.get(), w.describe()));
                            }
                        }
                    }
                    w = w2;
                } else {
                    w.errs.extend(
                        w2.errs
                            .into_iter()
                            .filter(|(k, _)| k.starts_with("wind_down")),
                    );
                }
            }
            Op::Wick(a, bps) => {
                let t = apply_off(w.px[a], bps);
                let _ = w.op("wick", |m, _| {
                    m.set_asset_raw_oracle_target_not_atomic(a, t)
                });
            }
            Op::AssetRecovery(a) => {
                let now = w.slot;
                let _ = w.op("asset_recovery", |m, _| {
                    m.force_asset_recovery_not_atomic(a, now)
                });
            }
            Op::RecoveryClose(i, a) => {
                let _ = w.op("recovery_close", |m, ac| {
                    m.close_recovery_leg_at_mark_not_atomic(&mut ac[i], a)
                        .map(|_| ())
                });
            }
        }
        // I6 (general): which op leaves an account that held a leg flat, unlocked, capital 0,
        // pnl < 0 and without a close ledger (a deficit no path can book)?
        if w.header.mode == 0 {
            for k in 0..w.accts.len() {
                let a2 = &w.accts[k];
                if had_leg[k]
                    && a2.legs.iter().all(|l| l.active == 0)
                    && a2.capital.get() == 0
                    && a2.pnl.get() < 0
                    && a2.liquidation_lock == 0
                    && a2.close_progress.active == 0
                {
                    let name = format!("{op:?}");
                    let name: String = name.chars().take_while(|c| c.is_alphanumeric()).collect();
                    // Persistence: do 6 slots of keepers (refresh, liquidate, crank everyone) clear it?
                    let mut wk = w.clone();
                    wk.keepers(6);
                    let b2 = &wk.accts[k];
                    let persists = wk.header.mode == 0
                        && b2.legs.iter().all(|l| l.active == 0)
                        && b2.pnl.get() < 0
                        && b2.liquidation_lock == 0
                        && b2.close_progress.active == 0;
                    *w.errs
                        .entry(format!(
                            "I6-BY-{name}{}",
                            if persists { "-PERSISTS" } else { "-transient" }
                        ))
                        .or_default() += 1;
                    if persists && std::env::var("AUDIT2_STRICT_I6_ALL").is_ok() {
                        return Err(format!(
                            "op {at} {op:?}: I6-ALL account {k} stranded deficit {}\n{}",
                            a2.pnl.get(),
                            w.describe()
                        ));
                    }
                }
            }
        }
        let v = w.violations();
        if !v.is_empty() {
            return Err(format!(
                "op {at} {op:?}: {}\n{}",
                v.join("; "),
                w.describe()
            ));
        }
    }
    if wind && std::env::var("AUDIT2_WIND").as_deref() == Ok("live") {
        let snap = w.describe();
        w.live_exit()
            .map_err(|e| format!("live-exit: {e}\nbefore:\n{snap}\nafter:\n{}", w.describe()))?;
    }
    if wind {
        let snap = w.describe();
        w.wind_down()
            .map_err(|e| format!("wind-down: {e}\nbefore:\n{snap}\nafter:\n{}", w.describe()))?;
    }
    Ok(w)
}

pub fn shrink(c: &Case, fails: impl Fn(&Case) -> bool) -> Case {
    let mut cur = c.clone();
    let mut chunk = (cur.ops.len() / 2).max(1);
    loop {
        let mut i = 0;
        while i < cur.ops.len() {
            let mut cand = cur.clone();
            let end = (i + chunk).min(cand.ops.len());
            cand.ops.drain(i..end);
            if fails(&cand) {
                cur = cand;
            } else {
                i += chunk;
            }
        }
        if chunk == 1 {
            return cur;
        }
        chunk /= 2;
    }
}

fn seeds_from_env() -> (u64, u64, usize) {
    let s = std::env::var("AUDIT2_SEEDS").unwrap_or_else(|_| "0..50".into());
    let (a, b) = s.split_once("..").unwrap();
    let len = std::env::var("AUDIT2_LEN")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    (a.parse().unwrap(), b.parse().unwrap(), len)
}

fn run_seeds(lo: u64, hi: u64, len: usize) {
    let mut failures = vec![];
    let mut total_steps = 0u64;
    let mut errs: BTreeMap<String, u64> = BTreeMap::new();
    let mut oks: BTreeMap<&'static str, u64> = BTreeMap::new();
    for seed in lo..hi {
        let c = gen_case(seed, len);
        total_steps += c.ops.len() as u64;
        match play(&c, true) {
            Err(e) if e.starts_with("SKIP") => {
                *errs.entry("SKIP".into()).or_default() += 1;
            }
            Ok(w) => {
                for (k, v) in w.errs {
                    *errs.entry(k).or_default() += v;
                }
                for (k, v) in w.oks {
                    *oks.entry(k).or_default() += v;
                }
            }
            Err(e) => {
                let first = e.lines().next().unwrap_or("").to_string();
                let key: String = first.chars().take(60).collect();
                let small = shrink(&c, |cand| match play(cand, true) {
                    Err(e2) => {
                        e2.lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(60)
                            .collect::<String>()
                            .split(':')
                            .nth(1)
                            .map(|s| s.to_string())
                            == key.split(':').nth(1).map(|s| s.to_string())
                    }
                    Ok(_) => false,
                });
                let e2 = play(&small, true).err().unwrap_or_default();
                println!("FAIL seed {seed}: {first}\n  shrunk {} ops: params {:?} deposits {:?}\n  ops {:?}\n{}", small.ops.len(), small.p, small.deposits, small.ops, e2);
                failures.push(seed);
            }
        }
    }
    println!(
        "seeds {lo}..{hi} len {len} total ops {total_steps} failures {}",
        failures.len()
    );
    println!("ok counts: {oks:?}");
    let mut ev: Vec<_> = errs.into_iter().collect();
    ev.sort_by(|a, b| b.1.cmp(&a.1));
    for (k, v) in ev.iter().take(40) {
        println!("  err {k}: {v}");
    }
    assert!(failures.is_empty(), "failing seeds: {failures:?}");
}

#[test]
#[ignore]
fn fuzz_debug_one() {
    let seed: u64 = std::env::var("AUDIT2_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let c = gen_case(seed, 300);
    println!("{:?} {:?}", c.p, c.deposits);
    let mut c2 = c.clone();
    for cut in [50usize, 100, 150, 200, 250, 300] {
        c2.ops = c.ops[..cut].to_vec();
        match play(&c2, false) {
            Ok(w) => println!("after {cut}:\n{}", w.describe()),
            Err(e) => println!("ERR {e}"),
        }
    }
}

#[test]
fn fuzz_smoke() {
    run_seeds(0, 20, 150);
}

#[test]
#[ignore]
fn fuzz_long() {
    let (lo, hi, len) = seeds_from_env();
    run_seeds(lo, hi, len);
}

#[test]
fn probe_simple_liquidation() {
    let p = Params {
        assets: 1,
        accounts: 2,
        mm_bps: 500,
        im_bps: 1000,
        fee_bps: 0,
        liq_fee_bps: 100,
        move_bps: 50,
        max_dt: 4,
        funding_max: 0,
    };
    let mut w = W::new(p, &[1_000_000_000, 10_000_000_000]).unwrap();
    // A long 9x: notional 9e9 at px 1e6 -> size_q = 9e9 * POS_SCALE / 1e6 = 9e9
    w.trade(0, 1, 0, 9_000_000_000, PX0, 0).unwrap();
    println!("{}", w.describe());
    let mut px = PX0;
    for _ in 0..40 {
        px = px * 9_980 / 10_000;
        w.step(&[px], &[0], 1).unwrap();
        w.refresh(0).ok();
        w.refresh(1).ok();
        let r = w.liquidate(0, 0);
        println!(
            "px {px} liq {r:?} cap0 {} pnl0 {} pos0 {}",
            w.accts[0].capital.get(),
            w.accts[0].pnl.get(),
            w.eff_pos(0, 0)
        );
        if r.is_ok() {
            break;
        }
    }
    println!("{}\n{:?}", w.describe(), w.errs);
}

#[test]
#[ignore]
fn replay_seed() {
    let seed: u64 = std::env::var("AUDIT2_SEED").unwrap().parse().unwrap();
    let len: usize = std::env::var("AUDIT2_LEN")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let c = gen_case(seed, len);
    let pat = std::env::var("AUDIT2_PAT").unwrap_or_default();
    let small = shrink(
        &c,
        |cand| matches!(play(cand, true), Err(e) if e.contains(pat.as_str())),
    );
    println!("{:?}\n{:?}\n{:?}", small.p, small.deposits, small.ops);
    TRACE.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = play(&small, false);
    TRACE.store(false, std::sync::atomic::Ordering::Relaxed);
    for k in 0..=small.ops.len() {
        let mut c2 = small.clone();
        c2.ops.truncate(k);
        match play(&c2, false) {
            Ok(w) => println!(
                "--- after {k} ops ({:?}):\n{}",
                small.ops.get(k.wrapping_sub(1)),
                w.describe()
            ),
            Err(e) => println!("ERR {e}"),
        }
    }
}

fn case153(extra_crank_after_close: bool) -> Case {
    let p = Params {
        assets: 1,
        accounts: 5,
        mm_bps: 300,
        im_bps: 600,
        fee_bps: 0,
        liq_fee_bps: 0,
        move_bps: 25,
        max_dt: 4,
        funding_max: 0,
    };
    let mut ops = vec![
        Op::Trade {
            buyer: 3,
            seller: 4,
            asset: 0,
            size_q: 974000000,
            px_off_bps: 12,
            fee_bps: 0,
            lev_x10: 110,
        },
        Op::Trade {
            buyer: 2,
            seller: 3,
            asset: 0,
            size_q: 429,
            px_off_bps: -12,
            fee_bps: 0,
            lev_x10: 114,
        },
        Op::Trade {
            buyer: 4,
            seller: 3,
            asset: 0,
            size_q: 379000000,
            px_off_bps: 19,
            fee_bps: 0,
            lev_x10: 0,
        },
        Op::Trade {
            buyer: 3,
            seller: 1,
            asset: 0,
            size_q: 26647,
            px_off_bps: 0,
            fee_bps: 0,
            lev_x10: 199,
        },
        Op::Trade {
            buyer: 0,
            seller: 4,
            asset: 0,
            size_q: 2633000000,
            px_off_bps: 10,
            fee_bps: 0,
            lev_x10: 0,
        },
    ];
    for m in [
        -100i64, -75, -100, -25, -100, -25, -50, -75, -100, -100, -50,
    ] {
        let dt = (m.unsigned_abs() / 25).max(1);
        ops.push(Op::Step {
            dt,
            moves_bps: [m, m],
            funding: [0, 0],
        });
    }
    ops.push(Op::CloseOut {
        i: 3,
        j: 4,
        asset: 0,
        px_off_bps: -1,
    });
    if extra_crank_after_close {
        ops.push(Op::Crank(3));
    }
    ops.push(Op::Step {
        dt: 2,
        moves_bps: [50, 50],
        funding: [0, 0],
    });
    ops.push(Op::Crank(3));
    Case {
        p,
        deposits: vec![3000000000, 400000000, 700000000, 100000000, 10000000000],
        ops,
    }
}

#[test]
fn probe_case153() {
    for extra in [false, true] {
        TRACE.store(true, std::sync::atomic::Ordering::Relaxed);
        let c = case153(extra);
        let w = play(&c, false).unwrap();
        TRACE.store(false, std::sync::atomic::Ordering::Relaxed);
        let l = &w.accts[3].close_progress;
        println!(
            "extra={extra} mode {} ledger active {} max_close_slot {} residual {} slot {}",
            w.header.mode,
            l.active,
            l.max_close_slot.get(),
            l.residual_remaining.get(),
            w.slot
        );
    }
}

#[test]
fn probe_partial_bankrupt_close() {
    for (frac_pct, crank_same_slot) in [(90u128, false), (90, true), (50, true), (99, true)] {
        let mut c = case153(false);
        // Drop the CloseOut and trailing ops; play the setup.
        c.ops.truncate(c.ops.len() - 3);
        let mut w = play(&c, false).unwrap();
        for k in 0..w.accts.len() {
            let _ = w.refresh(k);
        }
        let pos = w.eff_pos(3, 0);
        let px = w.px[0];
        let close = pos.unsigned_abs() * frac_pct / 100;
        let r = w.trade(4, 3, 0, close, px, 0);
        let l = w.accts[3].close_progress;
        println!("frac {frac_pct}: pos {pos} trade {r:?} ledger active {} residual {} pos after {} cap {} pnl {}", l.active, l.residual_remaining.get(), w.eff_pos(3, 0), w.accts[3].capital.get(), w.accts[3].pnl.get());
        if crank_same_slot {
            for _ in 0..6 {
                let r = w.crank(3);
                println!("   same-slot crank {r:?} mode {}", w.header.mode);
                if matches!(r, Ok(AutoCrankPlanV16::NoAction) | Err(_)) {
                    break;
                }
            }
        }
        let px2 = px + px / 1000;
        let s = w.step(&[px2], &[0], 1);
        println!("   step {s:?}");
        for _ in 0..6 {
            let r = w.crank(4);
            println!("   crank(4) {r:?} mode {}", w.header.mode);
            if matches!(r, Ok(AutoCrankPlanV16::NoAction) | Err(_)) {
                break;
            }
        }
        for _ in 0..6 {
            let r = w.crank(3);
            println!("   crank(3) {r:?} mode {}", w.header.mode);
            if matches!(r, Ok(AutoCrankPlanV16::NoAction) | Err(_)) {
                break;
            }
        }
        println!("{}", w.describe());
    }
}

fn case1345() -> Case {
    let p = Params {
        assets: 2,
        accounts: 6,
        mm_bps: 300,
        im_bps: 600,
        fee_bps: 10,
        liq_fee_bps: 50,
        move_bps: 50,
        max_dt: 4,
        funding_max: 100,
    };
    let ops = vec![
        Op::Trade {
            buyer: 3,
            seller: 5,
            asset: 0,
            size_q: 362000000,
            px_off_bps: 6,
            fee_bps: 0,
            lev_x10: 155,
        },
        Op::Trade {
            buyer: 0,
            seller: 4,
            asset: 0,
            size_q: 1,
            px_off_bps: -8,
            fee_bps: 10,
            lev_x10: 0,
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [25, 0],
        },
        Op::Step {
            dt: 3,
            moves_bps: [150, 150],
            funding: [-11, 62],
        },
        Op::Step {
            dt: 2,
            moves_bps: [100, 100],
            funding: [96, 87],
        },
        Op::Crank(5),
        Op::AssetRecovery(0),
    ];
    Case {
        p,
        deposits: vec![772529, 50000000, 738328, 5000000000, 50000000, 500000000],
        ops,
    }
}

/// Seed 1345 (AUDIT2_RECOVERY): after a tag-130 close of the big long, does every other
/// account still exit (tag 130 on asset 0, then withdraw)?
#[test]
fn probe_case1345_recovery_exit() {
    let mut w = play(&case1345(), false).unwrap();
    println!("{}", w.describe());
    for order in [[3usize, 0, 4, 5], [3, 5, 4, 0]] {
        let mut w2 = w.clone();
        for &i in order.iter() {
            let r = w2.op("recovery_close", |m, a| {
                m.close_recovery_leg_at_mark_not_atomic(&mut a[i], 0)
            });
            let st = &w2.markets[0].engine.asset;
            println!(
                "order {order:?} close {i}: {r:?}\n   oiL {} oiS {} aL {} aS {} viol {:?}",
                st.oi_eff_long_q.get(),
                st.oi_eff_short_q.get(),
                st.a_long.get(),
                st.a_short.get(),
                w2.violations()
            );
        }
        for i in 0..6 {
            let _ = w2.refresh(i);
            w2.crank_all(i);
            let _ = w2.convert(i);
            let cap = w2.accts[i].capital.get();
            let r = w2.withdraw(i, cap);
            println!(
                "  acct {i} legs_active {} cap {cap} withdraw {r:?} pnl {}",
                w2.accts[i].legs.iter().filter(|l| l.active != 0).count(),
                w2.accts[i].pnl.get()
            );
        }
        println!("{}", w2.describe());
    }
    w.slot += 0;
}

fn case107() -> Case {
    let p = Params {
        assets: 1,
        accounts: 4,
        mm_bps: 300,
        im_bps: 600,
        fee_bps: 10,
        liq_fee_bps: 100,
        move_bps: 25,
        max_dt: 1,
        funding_max: 0,
    };
    let ops = vec![
        Op::Deposit(2, 334959572),
        Op::Trade {
            buyer: 1,
            seller: 2,
            asset: 0,
            size_q: 2,
            px_off_bps: -15,
            fee_bps: 4,
            lev_x10: 0,
        },
        Op::Step {
            dt: 1,
            moves_bps: [-3, -1],
            funding: [0, 0],
        },
        Op::Step {
            dt: 1,
            moves_bps: [-13, -24],
            funding: [0, 0],
        },
        Op::Step {
            dt: 1,
            moves_bps: [18, 8],
            funding: [0, 0],
        },
        Op::Step {
            dt: 1,
            moves_bps: [15, 20],
            funding: [0, 0],
        },
        Op::Step {
            dt: 1,
            moves_bps: [-24, 2],
            funding: [0, 0],
        },
        Op::Step {
            dt: 1,
            moves_bps: [9, -19],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 2,
            seller: 0,
            asset: 0,
            size_q: 748000000,
            px_off_bps: 13,
            fee_bps: 0,
            lev_x10: 60,
        },
        Op::Step {
            dt: 1,
            moves_bps: [2, 25],
            funding: [0, 0],
        },
        Op::Trade {
            buyer: 3,
            seller: 0,
            asset: 0,
            size_q: 41965,
            px_off_bps: 15,
            fee_bps: 10,
            lev_x10: 73,
        },
        Op::Step {
            dt: 1,
            moves_bps: [11, -8],
            funding: [0, 0],
        },
        Op::Liquidate(0, 0),
        Op::Step {
            dt: 1,
            moves_bps: [-3, 13],
            funding: [0, 0],
        },
    ];
    Case {
        p,
        deposits: vec![8000000000, 695561, 5000000000, 316016],
        ops,
    }
}

#[test]
fn probe_case107_live_exit_stuck_pnl() {
    let mut w = play(&case107(), false).unwrap();
    println!("{}", w.describe());
    w.live_exit().unwrap();
    println!("{}", w.describe());
    let e = &w.markets[0].engine;
    for (nm, b) in [("long", &e.backing_long), ("short", &e.backing_short)] {
        println!("bucket {nm}: status {} expiry {} fresh_unliened {} valid_liened {} consumed {} impaired {}", b.status, b.expiry_slot.get(), b.fresh_unliened_backing_num.get(), b.valid_liened_backing_num.get(), b.consumed_liened_backing_num.get(), b.impaired_liened_backing_num.get());
    }
    for i in 0..4 {
        let a = &w.accts[i];
        for sd in a.source_domains.iter() {
            if sd.source_claim_bound_num.get() != 0 {
                println!(
                    "acct {i} pnl {} domain {} bound {} liened {}",
                    a.pnl.get(),
                    sd.domain.get(),
                    sd.source_claim_bound_num.get(),
                    sd.source_claim_liened_num.get()
                );
            }
        }
    }
    println!(
        "slot {} cur {} fresh_total {}",
        w.slot,
        w.header.current_slot.get(),
        w.header.source_fresh_backing_total_num.get()
    );
    for d in 0..2 {
        let now = w.slot;
        println!(
            "expire {d}: {:?}",
            w.op("expire_bucket", |m, _| m
                .expire_source_backing_bucket_not_atomic(d, now))
        );
    }
    let _ = w.refresh(0);
    println!(
        "convert 0: {:?}; pnl {}",
        w.convert(0),
        w.accts[0].pnl.get()
    );
    let rs = w.slot + 1;
    w.slot = rs;
    println!(
        "resolve: {:?}",
        w.op("resolve", |m, _| m.resolve_market_not_atomic(rs))
    );
    for _ in 0..8 {
        let r = w.op("close_resolved", |m, a| {
            m.close_resolved_account_not_atomic(&mut a[0], 0)
        });
        println!("close_resolved 0: {r:?}");
        if matches!(r, Ok(ResolvedCloseOutcomeV16::Closed { .. })) {
            break;
        }
    }
}
