//! RC1 (council 2026-12-08-port74d r1 FAIL): the two seat PoCs as repo tests.
//!
//! HIGH 1 (Skeptic, `seats/skeptic/skeptic_fee_on_refusal.rs`): a solvent liquidation that S1(a)
//! refuses charged the liquidation fee before the refusal (capital 90000 -> 89499, insurance
//! 0 -> 501), and the wrapper's tag-5 crank commits an engine `NonProgress` when the crank already
//! accrued the market. Lean: a refused `require` moves nothing. Fixed by deciding S1(a) admission
//! in a read-only preflight before the first value mutation. These tests use a NONZERO
//! liquidation fee and compare the whole state (group header, every market, every account,
//! byte for byte) against a copy taken BEFORE the call; nothing is restored.
//!
//! HIGH 2 (Upstream, `seats/upstream/zz_upstream_seat_cross_market.rs`): a locked multi-asset
//! account liquidated on a market with no own-market loss took that market's `A` off unit
//! (A_short 1e15 -> 5e14, fresh opens `AdlReduceOnly`). Lean's `shortfall` is per leg. Fixed:
//! S1(a)'s `bankrupt` is "the closed leg's own loss domain is short"
//! (`kernel_s1a_closed_leg_own_shortfall`), the bound counterparty may take such a close
//! (Lean mode 1), and the crank prefers the leg S1(a) admits.
//!
//! RED on 3c6a5a2c and on the merge with 56ba9256 before the fix; log paths in the PR body.

use percolator::{
    AssetStateV16Account, AutoCrankObservationV16, AutoCrankPlanV16, AutoCrankWorkV16,
    EngineAssetSlotV16Account, LiquidationOutcomeV16, LiquidationRequestV16, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PermissionlessCrankActionV16,
    PermissionlessCrankRequestV16, PortfolioAccountV16Account, PortfolioV16ViewMut,
    ProvenanceHeaderV16, ProvenanceHeaderV16Account, TradeRequestV16, V16Config, V16Error,
    V16PodU64, ADL_ONE, POS_SCALE, S10_MAX_MOVES_PER_INSTRUCTION,
};

type Header = MarketGroupV16HeaderAccount;
type Markets = Vec<Market<u64>>;
type Acct = PortfolioAccountV16Account;

/// The full engine state, as bytes: group header, every market slot, every account.
fn state_bytes(h: &Header, m: &Markets, accts: &[&Acct]) -> Vec<u8> {
    let mut out = bytemuck::bytes_of(h).to_vec();
    for mk in m {
        out.extend_from_slice(bytemuck::bytes_of(&mk.engine));
        out.extend_from_slice(&mk.wrapper.to_le_bytes());
    }
    for a in accts {
        out.extend_from_slice(bytemuck::bytes_of(*a));
    }
    out
}

// =============================================================================================
// HIGH 1: a refused solvent liquidation moves nothing (single asset, nonzero fee)
// =============================================================================================

const PRICE: u64 = 1_000_000;
const LOT: u128 = 3 * POS_SCALE;

/// The a104 fixture with a NONZERO liquidation fee (50 bps, no floor, high cap).
fn fee_market() -> (Header, Markets) {
    let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 100_000);
    cfg.max_abs_funding_e9_per_slot = 111;
    cfg.max_price_move_bps_per_slot = 200;
    cfg.initial_margin_bps = 1_000;
    cfg.maintenance_margin_bps = 500;
    cfg.max_accrual_dt_slots = 2;
    cfg.min_funding_lifetime_slots = 2;
    cfg.liquidation_fee_bps = 50;
    cfg.min_nonzero_mm_req = 10_000;
    cfg.min_nonzero_im_req = 20_000;
    cfg.liquidation_fee_cap = 1_000_000_000;
    cfg.min_liquidation_abs = 0;
    let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0).unwrap();
    let mut markets = vec![Market::new(0, EngineAssetSlotV16Account::default())];
    header
        .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, PRICE, 1)
        .unwrap();
    (header, markets)
}

fn account(seed: u8) -> Acct {
    let header = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
        [1; 32], [seed; 32], [3; 32],
    ));
    let mut a = PortfolioAccountV16Account::default();
    a.init_empty_in_place(header).unwrap();
    a
}

fn deposit(h: &mut Header, m: &mut Markets, a: &mut Acct, amt: u128) {
    let mut market = MarketGroupV16ViewMut::new(h, m);
    let mut v = PortfolioV16ViewMut::new(a);
    market.deposit_not_atomic(&mut v, amt).unwrap();
}

fn trade1(
    h: &mut Header,
    m: &mut Markets,
    long: &mut Acct,
    short: &mut Acct,
    q: u128,
) -> Result<(), V16Error> {
    let price = m[0].engine.asset.try_to_runtime().unwrap().effective_price;
    let mut market = MarketGroupV16ViewMut::new(h, m);
    let mut lv = PortfolioV16ViewMut::new(long);
    let mut sv = PortfolioV16ViewMut::new(short);
    market
        .execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut lv,
            &mut sv,
            TradeRequestV16 {
                asset_index: 0,
                size_q: q as i128,
                exec_price: price,
                fee_bps: 0,
            },
            true,
        )
        .map(|_| ())
}

fn liquidate1(
    h: &mut Header,
    m: &mut Markets,
    a: &mut Acct,
    cp: Option<&mut Acct>,
) -> Result<LiquidationOutcomeV16, V16Error> {
    let mut market = MarketGroupV16ViewMut::new(h, m);
    let mut v = PortfolioV16ViewMut::new(a);
    let req = LiquidationRequestV16 { asset_index: 0 };
    match cp {
        Some(c) => {
            let mut cv = PortfolioV16ViewMut::new(c);
            market.liquidate_account_against_counterparty_not_atomic(&mut v, &mut cv, req)
        }
        None => market.liquidate_account_not_atomic(&mut v, req),
    }
}

fn accrue1(h: &mut Header, m: &mut Markets, slot: u64, price: u64) {
    let mut market = MarketGroupV16ViewMut::new(h, m);
    market
        .accrue_asset_to_not_atomic(0, slot, price, 0, true)
        .unwrap();
    market.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(price);
}

fn refresh1(h: &mut Header, m: &mut Markets, a: &mut Acct) -> Result<(), V16Error> {
    let now_slot = h.current_slot.get();
    let price = m[0].engine.asset.try_to_runtime().unwrap().effective_price;
    for _ in 0..64 {
        let mut market = MarketGroupV16ViewMut::new(h, m);
        let mut v = PortfolioV16ViewMut::new(a);
        market.permissionless_crank_not_atomic(
            &mut v,
            PermissionlessCrankRequestV16 {
                now_slot,
                asset_index: 0,
                effective_price: price,
                funding_rate_e9: 0,
                action: PermissionlessCrankActionV16::Refresh,
            },
        )?;
        if a.b_stale_state == 0 && a.stale_state == 0 {
            break;
        }
    }
    Ok(())
}

/// The wrapper's tag-5 engine call without a bound vault LP (`permissionless_auto_crank_s10`).
fn auto_crank1(
    h: &mut Header,
    m: &mut Markets,
    a: &mut Acct,
) -> Result<percolator::AutoCrankResultV16, V16Error> {
    let now_slot = h.current_slot.get();
    let price = m[0].engine.asset.try_to_runtime().unwrap().effective_price;
    let obs = [AutoCrankObservationV16 {
        asset_index: 0,
        effective_price: price,
        funding_rate_e9: 0,
    }];
    let mut g = MarketGroupV16ViewMut::new(h, m);
    let mut v = PortfolioV16ViewMut::new(a);
    g.permissionless_auto_crank_s10_not_atomic(
        &mut v,
        AutoCrankWorkV16 {
            now_slot,
            observations: &obs,
            resolved_close_fee_rate_per_slot: 0,
        },
        S10_MAX_MOVES_PER_INSTRUCTION,
    )
}

fn unit_a1(m: &Markets) -> bool {
    let a = m[0].engine.asset.try_to_runtime().unwrap();
    (a.a_long, a.a_short) == (ADL_ONE, ADL_ONE)
}

#[derive(Clone)]
struct World {
    h: Header,
    m: Markets,
    trader: Acct,
    lp: Acct,
    l2: Acct,
    s2: Acct,
}

impl World {
    fn new() -> Self {
        let (mut h, mut m) = fee_market();
        let (mut trader, mut lp, mut l2, mut s2) =
            (account(10), account(11), account(12), account(13));
        deposit(&mut h, &mut m, &mut trader, 1_200_000);
        for a in [&mut lp, &mut l2, &mut s2] {
            deposit(&mut h, &mut m, a, 400_000_000);
        }
        trade1(&mut h, &mut m, &mut trader, &mut lp, LOT).unwrap();
        trade1(&mut h, &mut m, &mut l2, &mut s2, LOT).unwrap();
        World {
            h,
            m,
            trader,
            lp,
            l2,
            s2,
        }
    }

    fn bytes(&self) -> Vec<u8> {
        state_bytes(
            &self.h,
            &self.m,
            &[&self.trader, &self.lp, &self.l2, &self.s2],
        )
    }

    /// Walk the mark down 1% per slot (everyone but the trader refreshed) until the trader is
    /// liquidatable and the matched close against the LP would be a clean partial close with a
    /// nonzero fee: the solvent case S1(a) refuses without a counterparty.
    fn to_solvent_liquidatable(mut self) -> World {
        for step in 1..95u64 {
            let p = PRICE * (100 - step) / 100;
            accrue1(&mut self.h, &mut self.m, step + 1, p);
            for a in [&mut self.lp, &mut self.l2, &mut self.s2] {
                refresh1(&mut self.h, &mut self.m, a).unwrap();
            }
            let mut probe = self.clone();
            match liquidate1(
                &mut probe.h,
                &mut probe.m,
                &mut probe.trader,
                Some(&mut probe.lp),
            ) {
                Err(V16Error::NonProgress) => continue,
                Ok(o) => {
                    assert_eq!(
                        (o.insurance_used, o.residual_booked, o.explicit_loss),
                        (0, 0, 0)
                    );
                    assert!(
                        o.closed_q > 0 && o.closed_q < LOT,
                        "clean partial close: {o:?}"
                    );
                    assert!(
                        o.fee_charged > 0,
                        "the fixture charges a liquidation fee: {o:?}"
                    );
                    return self;
                }
                Err(e) => panic!("unexpected: {e:?}"),
            }
        }
        panic!("never solvent-liquidatable");
    }
}

/// RED on 3c6a5a2c (fee charged, insurance credited, then `NonProgress`). Direct production
/// liquidation of a solvent account with no counterparty: refused, and NOTHING moved, measured
/// against the state captured before the call (no restore). The keeper's Refresh crank brought
/// the account current first, as the crank's Liquidate plan requires a current certificate.
#[test]
fn rc1_refused_solvent_liquidation_with_a_fee_moves_nothing_direct() {
    let mut w = World::new().to_solvent_liquidatable();
    let _ = refresh1(&mut w.h, &mut w.m, &mut w.trader);
    let before = w.bytes();
    let cap0 = w.trader.capital.get();
    let ins0 = w.h.insurance.get();
    let r = liquidate1(&mut w.h, &mut w.m, &mut w.trader, None);
    println!(
        "direct: {r:?}; capital {cap0}->{} insurance {ins0}->{}",
        w.trader.capital.get(),
        w.h.insurance.get()
    );
    assert_eq!(r.map(|_| ()), Err(V16Error::NonProgress));
    assert_eq!(
        w.trader.capital.get(),
        cap0,
        "no fee on a refused liquidation"
    );
    assert_eq!(
        w.h.insurance.get(),
        ins0,
        "no insurance credit on a refused liquidation"
    );
    assert!(unit_a1(&w.m));
    assert!(
        w.bytes() == before,
        "a refused liquidation changed engine state"
    );
}

/// RED on 3c6a5a2c. The wrapper's tag-5 form (`permissionless_auto_crank_s10`, no bound vault
/// LP): the first crank certifies the stale account (Refresh, real progress), the next selects
/// Liquidate and is refused by S1(a). The wrapper commits a `NonProgress` when the crank accrued
/// the market (`v16_program.rs` tag-5 `Err(NonProgress) if market_accrual_performed => None`),
/// so the engine itself must leave everything as it was before that call.
#[test]
fn rc1_refused_solvent_liquidation_with_a_fee_moves_nothing_auto_crank() {
    let mut w = World::new().to_solvent_liquidatable();
    let mut selected_liquidate = false;
    for _ in 0..8 {
        let before = w.bytes();
        let cap0 = w.trader.capital.get();
        let ins0 = w.h.insurance.get();
        match auto_crank1(&mut w.h, &mut w.m, &mut w.trader) {
            Ok(r) => {
                assert!(
                    !matches!(r.selected, AutoCrankPlanV16::Liquidate { .. }),
                    "a solvent unilateral liquidation ran: {r:?}"
                );
                continue;
            }
            Err(e) => {
                println!(
                    "crank: {e:?}; capital {cap0}->{} insurance {ins0}->{}",
                    w.trader.capital.get(),
                    w.h.insurance.get()
                );
                assert_eq!(e, V16Error::NonProgress);
                assert_eq!(w.trader.capital.get(), cap0, "no fee on a refused crank");
                assert_eq!(w.h.insurance.get(), ins0);
                assert!(unit_a1(&w.m));
                assert!(
                    w.bytes() == before,
                    "a refused crank liquidation changed engine state"
                );
                selected_liquidate = true;
                break;
            }
        }
    }
    assert!(
        selected_liquidate,
        "the crank never reached the refused Liquidate plan"
    );
}

/// GREEN on both: the same account matched against the bound counterparty (Lean mode 1) is
/// liquidated, the fee is charged to insurance, and `A` stays at unit.
#[test]
fn rc1_matched_solvent_liquidation_charges_the_fee_and_keeps_unit_a() {
    let mut w = World::new().to_solvent_liquidatable();
    let ins0 = w.h.insurance.get();
    let o = liquidate1(&mut w.h, &mut w.m, &mut w.trader, Some(&mut w.lp)).expect("matched");
    assert!(o.fee_charged > 0);
    assert_eq!(w.h.insurance.get(), ins0 + o.fee_charged);
    assert!(unit_a1(&w.m));
}

// =============================================================================================
// HIGH 2: per-leg shortfall on a locked multi-asset account
// =============================================================================================

const P0: u64 = 1_000_000;
const MARKET_ID: [u8; 32] = [7; 32];
const OWNER: [u8; 32] = [9; 32];

fn band_cfg(slots: u16) -> V16Config {
    let mut c = V16Config::public_user_fund_with_market_slots(slots, slots as u32, 0, 10);
    c.maintenance_margin_bps = 500;
    c.initial_margin_bps = 1_000;
    c.min_nonzero_mm_req = 10_000;
    c.min_nonzero_im_req = 20_000;
    c.liquidation_fee_bps = 50;
    c.liquidation_fee_cap = 1_000_000_000_000;
    c.min_liquidation_abs = 0;
    c.max_abs_funding_e9_per_slot = 111;
    c.max_price_move_bps_per_slot = 100;
    c.max_accrual_dt_slots = 3;
    c.min_funding_lifetime_slots = 3;
    c.max_trading_fee_bps = 100;
    c.rent_max_e9_per_slot = 23;
    c.max_bankrupt_close_lifetime_slots = 1_000_000;
    c
}

#[derive(Clone)]
struct W2 {
    header: Header,
    markets: Markets,
    accounts: Vec<Acct>,
    now: u64,
}

impl W2 {
    fn new(cfg: V16Config, deposits: &[u128], n: usize) -> Self {
        cfg.validate_public_user_fund().expect("cfg validates");
        let mut header =
            MarketGroupV16HeaderAccount::new_dynamic(MARKET_ID, cfg, n as u32, 0).unwrap();
        let mut markets: Markets = (0..n)
            .map(|i| Market::new(i as u64, EngineAssetSlotV16Account::default()))
            .collect();
        for i in 0..n {
            header
                .activate_empty_asset_slot_not_atomic(
                    i as u32,
                    &mut markets[i].engine,
                    P0,
                    (i + 1) as u64,
                )
                .unwrap();
        }
        let mut accounts = Vec::new();
        for i in 0..deposits.len() {
            let mut k = [1u8; 32];
            k[0] = i as u8;
            k[1] = 1;
            let prov = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
                MARKET_ID, k, OWNER,
            ));
            let mut a = PortfolioAccountV16Account::default();
            a.init_empty_in_place(prov).unwrap();
            accounts.push(a);
        }
        let mut w = Self {
            header,
            markets,
            accounts,
            now: 1,
        };
        for (i, d) in deposits.iter().enumerate() {
            w.with(i, |m, a| m.deposit_not_atomic(a, *d)).unwrap();
        }
        w
    }

    fn with<R>(
        &mut self,
        i: usize,
        f: impl FnOnce(&mut MarketGroupV16ViewMut<'_, u64>, &mut PortfolioV16ViewMut<'_>) -> R,
    ) -> R {
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        let mut a = PortfolioV16ViewMut::new(&mut self.accounts[i]);
        f(&mut m, &mut a)
    }

    fn with2<R>(
        &mut self,
        i: usize,
        j: usize,
        f: impl FnOnce(
            &mut MarketGroupV16ViewMut<'_, u64>,
            &mut PortfolioV16ViewMut<'_>,
            &mut PortfolioV16ViewMut<'_>,
        ) -> R,
    ) -> R {
        assert_ne!(i, j);
        let (lo, hi) = if i < j { (i, j) } else { (j, i) };
        let (left, right) = self.accounts.split_at_mut(hi);
        let (a_lo, a_hi) = (&mut left[lo], &mut right[0]);
        let (x, y) = if i < j { (a_lo, a_hi) } else { (a_hi, a_lo) };
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        let mut xv = PortfolioV16ViewMut::new(x);
        let mut yv = PortfolioV16ViewMut::new(y);
        f(&mut m, &mut xv, &mut yv)
    }

    fn asset(&self, i: usize) -> percolator::AssetStateV16 {
        self.markets[i].engine.asset.try_to_runtime().unwrap()
    }

    fn bytes(&self) -> Vec<u8> {
        let refs: Vec<&Acct> = self.accounts.iter().collect();
        state_bytes(&self.header, &self.markets, &refs)
    }

    fn trade(&mut self, ai: usize, long: usize, short: usize, q: u128) -> Result<(), V16Error> {
        let price = self.asset(ai).effective_price;
        self.with2(long, short, |m, l, s| {
            m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
                l,
                s,
                TradeRequestV16 {
                    asset_index: ai,
                    size_q: q as i128,
                    exec_price: price,
                    fee_bps: 0,
                },
                true,
            )
            .map(|_| ())
        })
    }

    fn step_price(&mut self, ai: usize, target: u64) {
        {
            let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
            m.set_asset_raw_oracle_target_not_atomic(ai, target)
                .unwrap();
        }
        let a = self.asset(ai);
        let cfg = self.header.config.try_to_runtime_shape().unwrap();
        let dt = (self.now - a.slot_last)
            .min(cfg.max_accrual_dt_slots)
            .max(1);
        let p = a.effective_price;
        let exposed = a.oi_eff_long_q != 0 || a.oi_eff_short_q != 0;
        let capped = if !exposed {
            target
        } else {
            let md =
                (p as u128 * cfg.max_price_move_bps_per_slot as u128 * dt as u128 / 10_000) as u64;
            if target > p {
                p + md.min(target - p)
            } else {
                p - md.min(p - target)
            }
        };
        let now = self.now;
        {
            let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
            let _ = m.accrue_asset_to_not_atomic(ai, now, capped, 0, true);
        }
        let mut a = self.asset(ai);
        a.raw_oracle_target_price = capped;
        self.markets[ai].engine.asset = AssetStateV16Account::from_runtime(&a);
    }

    fn refresh(&mut self, i: usize) -> Result<percolator::HealthCertV16, V16Error> {
        let mut last = Err(V16Error::Stale);
        for _ in 0..16 {
            last = self.with(i, |m, a| m.full_account_refresh_not_atomic(a));
            if last != Err(V16Error::Stale) && last != Err(V16Error::BStale) {
                break;
            }
        }
        last
    }

    fn auto_crank(&mut self, i: usize) -> Result<percolator::AutoCrankResultV16, V16Error> {
        let now_slot = self.header.current_slot.get();
        let obs: Vec<AutoCrankObservationV16> = (0..self.markets.len())
            .map(|ai| AutoCrankObservationV16 {
                asset_index: ai,
                effective_price: self.asset(ai).effective_price,
                funding_rate_e9: 0,
            })
            .collect();
        self.with(i, |m, a| {
            m.permissionless_auto_crank_s10_not_atomic(
                a,
                AutoCrankWorkV16 {
                    now_slot,
                    observations: &obs,
                    resolved_close_fee_rate_per_slot: 0,
                },
                S10_MAX_MOVES_PER_INSTRUCTION,
            )
        })
    }
}

/// The Upstream seat's fixture: account 0 long asset 0 (vs 1) and long asset 1 (vs 2); account 3
/// also long asset 1 (vs 2), so closing account 0's asset-1 leg is not a full drain. Asset 0's
/// mark falls (the loss is asset 0's); asset 1 never moves. Returns the world once account 0 is
/// locked (multi-leg deficit) with the loss on record.
fn latched(deposit: u128) -> Option<W2> {
    let q = POS_SCALE;
    let mut w = W2::new(
        band_cfg(2),
        &[
            deposit,
            50_000_000,
            100_000_000,
            50_000_000,
            50_000_000,
            50_000_000,
        ],
        2,
    );
    w.trade(0, 0, 1, q).ok()?;
    w.trade(1, 0, 2, q).ok()?;
    w.trade(1, 3, 2, q).ok()?;
    w.refresh(0).ok()?;
    for _ in 0..60 {
        w.now += 1;
        w.step_price(0, 1);
        w.step_price(1, P0);
        let _ = w.refresh(0);
        if w.accounts[0].pnl.get() < 0 && w.accounts[0].liquidation_lock != 0 {
            return Some(w);
        }
    }
    None
}

fn latched_world() -> W2 {
    for dep in [260_000u128, 200_000, 300_000, 150_000, 400_000, 500_000] {
        if let Some(w) = latched(dep) {
            return w;
        }
    }
    panic!("fixture never latched");
}

/// RED on 3c6a5a2c (Upstream PoC: booked 0, A_short 1e15 -> 5e14, fresh opens AdlReduceOnly).
/// Liquidating the locked account's asset-1 leg (asset 1 had no loss of its own) through the
/// production entry with no counterparty: refused, nothing moved (vs the pre-call bytes), asset 1
/// stays at unit `A`, and a fresh pair can open on asset 1.
#[test]
fn rc1_locked_close_of_a_leg_without_own_loss_is_refused_not_adled() {
    let mut w = latched_world();
    let a1 = w.asset(1);
    assert_eq!((a1.a_long, a1.a_short), (ADL_ONE, ADL_ONE));
    let before = w.bytes();
    let out = w.with(0, |m, a| {
        m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: 1 })
    });
    let a1 = w.asset(1);
    println!(
        "liq asset 1 -> {:?}; A_short {} oiL {} oiS {}",
        out.as_ref()
            .map(|o| (o.closed_q, o.insurance_used, o.residual_booked)),
        a1.a_short,
        a1.oi_eff_long_q,
        a1.oi_eff_short_q
    );
    assert_eq!(out.map(|_| ()), Err(V16Error::NonProgress));
    assert_eq!(
        (a1.a_long, a1.a_short),
        (ADL_ONE, ADL_ONE),
        "asset 1 must stay at unit A"
    );
    assert!(
        w.bytes() == before,
        "the refused close changed engine state"
    );
    w.trade(1, 4, 5, POS_SCALE / 10)
        .expect("a fresh pair can open on asset 1");
}

/// GREEN after the fix (new): the same asset-1 leg taken by a counterparty holding the opposite
/// leg (Lean mode 1, the takeover) closes with no `A` move on asset 1.
#[test]
fn rc1_locked_close_of_a_leg_without_own_loss_may_be_matched() {
    let mut w = latched_world();
    let cp_q0 = w.accounts[2]
        .legs
        .iter()
        .map(|l| l.try_to_runtime().unwrap())
        .find(|l| l.active && l.asset_index == 1)
        .unwrap()
        .basis_pos_q;
    let out = w.with2(0, 2, |m, a, cp| {
        m.liquidate_account_against_counterparty_not_atomic(
            a,
            cp,
            LiquidationRequestV16 { asset_index: 1 },
        )
    });
    let a1 = w.asset(1);
    println!("matched liq asset 1 -> {out:?}; A_short {}", a1.a_short);
    let o = out.expect("matched close of the non-short leg");
    assert!(o.closed_q > 0);
    assert_eq!(
        (o.insurance_used, o.residual_booked, o.explicit_loss),
        (0, 0, 0)
    );
    assert_eq!((a1.a_long, a1.a_short), (ADL_ONE, ADL_ONE));
    let cp_q1 = w.accounts[2]
        .legs
        .iter()
        .map(|l| l.try_to_runtime().unwrap())
        .find(|l| l.active && l.asset_index == 1)
        .map_or(0, |l| l.basis_pos_q);
    assert!(
        cp_q1.unsigned_abs() < cp_q0.unsigned_abs(),
        "the counterparty took the close"
    );
    w.trade(1, 4, 5, POS_SCALE / 10)
        .expect("opens on asset 1 stay open");
}

/// RED on 3c6a5a2c (the crank picks the riskier asset-1 leg and ADLs asset 1). The public crank on
/// the locked account liquidates the leg whose own domain is short (asset 0, where the loss was
/// realized) and never moves asset 1's `A`.
#[test]
fn rc1_crank_liquidates_the_short_leg_first_and_never_adls_the_other_market() {
    let mut w = latched_world();
    let mut liquidated_assets = Vec::new();
    for _ in 0..12 {
        let before = w.bytes();
        match w.auto_crank(0) {
            Ok(r) => {
                if let AutoCrankPlanV16::Liquidate { asset_index } = r.selected {
                    liquidated_assets.push(asset_index);
                }
            }
            Err(e) => {
                // a refusal moves nothing
                assert!(w.bytes() == before, "refused crank changed state ({e:?})");
                break;
            }
        }
        let a1 = w.asset(1);
        assert_eq!(
            (a1.a_long, a1.a_short),
            (ADL_ONE, ADL_ONE),
            "asset 1 left unit A"
        );
        if w.accounts[0].legs.iter().all(|l| {
            !l.try_to_runtime().unwrap().active || l.try_to_runtime().unwrap().asset_index != 0
        }) {
            break;
        }
    }
    println!("liquidated assets in order: {liquidated_assets:?}");
    assert_eq!(
        liquidated_assets.first(),
        Some(&0),
        "the short leg (asset 0) goes first"
    );
    w.trade(1, 4, 5, POS_SCALE / 10)
        .expect("opens on asset 1 stay open");
}

// =============================================================================================
// RC9 4 (council rc-port74d-r2 finding 6): the crank's leg choice prefers a leg the bound
// counterparty can take
// =============================================================================================

impl W2 {
    /// The wrapper's tag-5 engine call with the bound vault LP appended
    /// (`permissionless_auto_crank_s10_with_counterparty`), bound to `cp_asset`.
    fn auto_crank_cp(
        &mut self,
        i: usize,
        cp: usize,
        cp_asset: usize,
    ) -> Result<percolator::AutoCrankResultV16, V16Error> {
        let now_slot = self.header.current_slot.get();
        let obs: Vec<AutoCrankObservationV16> = (0..self.markets.len())
            .map(|ai| AutoCrankObservationV16 {
                asset_index: ai,
                effective_price: self.asset(ai).effective_price,
                funding_rate_e9: 0,
            })
            .collect();
        self.with2(i, cp, |m, a, c| {
            m.permissionless_auto_crank_s10_with_counterparty_not_atomic(
                a,
                c,
                cp_asset,
                AutoCrankWorkV16 {
                    now_slot,
                    observations: &obs,
                    resolved_close_fee_rate_per_slot: 0,
                },
                S10_MAX_MOVES_PER_INSTRUCTION,
            )
        })
    }

    fn leg_q(&self, i: usize, ai: usize) -> i128 {
        self.accounts[i]
            .legs
            .iter()
            .map(|l| l.try_to_runtime().unwrap())
            .find(|l| l.active && l.asset_index as usize == ai)
            .map_or(0, |l| l.basis_pos_q)
    }
}

/// RED on f65c93df: the crank picks the riskier leg (asset 1, no bound counterparty there) whose
/// solvent unilateral close S1(a) refuses, on every call, although the bound vault LP (account 1,
/// short asset 0) could take the asset-0 leg. Account 0 is long 1 unit of asset 0 (vs the LP) and
/// long 2 units of asset 1 (vs account 2); asset 0's mark falls until account 0 is below
/// maintenance but solvent. With the fix the crank liquidates the asset-0 leg against the LP
/// (matched, no `A` moves anywhere) and never returns a refusal while a matched close exists.
#[test]
fn rc9_crank_prefers_the_leg_the_bound_counterparty_can_take() {
    let q = POS_SCALE;
    let mut found = None;
    'dep: for dep in [400_000u128, 350_000, 300_000, 450_000, 500_000, 600_000] {
        let mut w = W2::new(band_cfg(2), &[dep, 100_000_000, 100_000_000, 50_000_000], 2);
        if w.trade(0, 0, 1, q).is_err() || w.trade(1, 0, 2, 2 * q).is_err() {
            continue;
        }
        let _ = w.refresh(0);
        for _ in 0..80 {
            w.now += 1;
            w.step_price(0, 1);
            w.step_price(1, P0);
            for i in 1..3 {
                let _ = w.refresh(i);
            }
            // probe: is account 0 liquidatable now, and still solvent (capital covers the loss)?
            let mut probe = w.clone();
            let _ = probe.refresh(0);
            let summary = {
                let now = probe.header.current_slot.get();
                let g = MarketGroupV16ViewMut::new(&mut probe.header, &mut probe.markets);
                let v = PortfolioV16ViewMut::new(&mut probe.accounts[0]);
                g.build_actionable_summary_at_slot(&v.as_view(), now)
            };
            let Ok(s) = summary else { continue };
            if s.liquidatable {
                let a = &probe.accounts[0];
                let solvent = a.pnl.get() >= 0 || a.pnl.get().unsigned_abs() <= a.capital.get();
                if solvent {
                    found = Some(w);
                    break 'dep;
                }
                continue 'dep;
            }
        }
    }
    let mut w = found.expect("fixture: account 0 solvent-liquidatable");
    let (q0_before, q1_before) = (w.leg_q(0, 0), w.leg_q(0, 1));
    assert!(q0_before > 0 && q1_before > 0, "vacuity: two long legs");
    {
        let mut p = w.clone();
        let r0 = p.with2(0, 1, |m, a, c| {
            m.liquidate_account_against_counterparty_not_atomic(
                a,
                c,
                LiquidationRequestV16 { asset_index: 0 },
            )
        });
        let mut p = w.clone();
        let r1 = p.with(0, |m, a| {
            m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: 1 })
        });
        let a = &w.accounts[0];
        println!(
            "direct a0 matched {r0:?}; a1 unilateral {r1:?}; cap {} pnl {} lock {}",
            a.capital.get(),
            a.pnl.get(),
            a.liquidation_lock
        );
        assert!(
            r0.is_ok_and(|o| o.closed_q > 0),
            "vacuity: the LP can take the asset-0 leg"
        );
        assert_eq!(
            r1.map(|_| ()),
            Err(V16Error::NonProgress),
            "vacuity: S1(a) refuses the asset-1 leg"
        );
    }
    let mut refused = 0;
    let mut liquidated = None;
    for _ in 0..8 {
        let before = w.bytes();
        match w.auto_crank_cp(0, 1, 0) {
            Ok(r) => {
                if let AutoCrankPlanV16::Liquidate { asset_index } = r.selected {
                    liquidated = Some(asset_index);
                    break;
                }
            }
            Err(e) => {
                println!("crank refused: {e:?}");
                assert!(w.bytes() == before, "a refused crank moved state");
                refused += 1;
                if refused >= 2 {
                    break;
                }
            }
        }
    }
    println!(
        "liquidated {liquidated:?}, refused {refused}; legs a0 {q0_before}->{} a1 {q1_before}->{}",
        w.leg_q(0, 0),
        w.leg_q(0, 1)
    );
    assert_eq!(
        refused, 0,
        "the crank refused although the bound LP could take a leg"
    );
    assert_eq!(
        liquidated,
        Some(0),
        "the leg on the LP's asset is liquidated"
    );
    assert!(w.leg_q(0, 0) < q0_before, "the asset-0 leg was reduced");
    assert_eq!(w.leg_q(0, 1), q1_before, "the asset-1 leg is untouched");
    for ai in 0..2 {
        let a = w.asset(ai);
        assert_eq!(
            (a.a_long, a.a_short),
            (ADL_ONE, ADL_ONE),
            "asset {ai} stays at unit A"
        );
    }
}

// =============================================================================================
// RC14 6 (council rc-port74d-r3 note 6): the crank's "matched" preference also requires the
// bound counterparty to be usable (`matched_close_counterparty_usable`: equity >= 0 at the mark)
// =============================================================================================

fn equity(a: &Acct) -> i128 {
    a.capital.get() as i128 + a.pnl.get() - a.fee_credits.get().unsigned_abs() as i128
}

/// Account 0 long asset 0 (vs 1) and long asset 1 (vs 2); account 3 long asset 1 (vs 2). Asset 0
/// falls (account 0's loss is asset 0's), asset 1 rises until account 2 (single short leg on asset
/// 1, the bound counterparty) is underwater. Returns once account 0 is locked and short on asset
/// 0's domain and account 2 has negative equity, both refreshed.
fn underwater_cp_world(dep0: u128, dep2: u128) -> Option<W2> {
    let q = POS_SCALE;
    let mut w = W2::new(
        band_cfg(2),
        &[dep0, 50_000_000, dep2, 50_000_000, 50_000_000, 50_000_000],
        2,
    );
    w.trade(0, 0, 1, q).ok()?;
    w.trade(1, 0, 2, q).ok()?;
    w.trade(1, 3, 2, q).ok()?;
    w.refresh(0).ok()?;
    for _ in 0..80 {
        w.now += 1;
        w.step_price(0, 1);
        w.step_price(1, P0 * 2);
        let _ = w.refresh(0);
        let _ = w.refresh(2);
        let a = &w.accounts[0];
        let cp = &w.accounts[2];
        if a.liquidation_lock != 0
            && a.pnl.get() < 0
            && a.pnl.get().unsigned_abs() > a.capital.get()
            && cp.liquidation_lock == 0
            && equity(cp) < 0
        {
            return Some(w);
        }
    }
    None
}

/// RED on 8122d571: the bound counterparty (account 2, bound to asset 1) is underwater, so the
/// liquidation drops it and falls back to the unilateral close of account 0's asset-1 leg, which
/// S1(a) refuses (asset 1 has no own loss). The selector still marked that leg "matched" and chose
/// it on every crank, starving account 0's admissible bankrupt asset-0 leg. With the fix the crank
/// liquidates the asset-0 leg and never refuses.
#[test]
fn rc14_crank_skips_an_underwater_bound_counterparty() {
    let mut found = None;
    'dep: for dep0 in [260_000u128, 200_000, 300_000, 400_000, 500_000] {
        for dep2 in [250_000u128, 300_000, 400_000, 500_000] {
            if let Some(w) = underwater_cp_world(dep0, dep2) {
                found = Some(w);
                break 'dep;
            }
        }
    }
    let mut w = found.expect("fixture: account 0 locked and short, bound counterparty underwater");
    println!(
        "acct0 cap {} pnl {} lock {}; cp equity {}",
        w.accounts[0].capital.get(),
        w.accounts[0].pnl.get(),
        w.accounts[0].liquidation_lock,
        equity(&w.accounts[2])
    );
    let (q0_before, q1_before) = (w.leg_q(0, 0), w.leg_q(0, 1));
    assert!(q0_before > 0 && q1_before > 0, "vacuity: two long legs");
    assert!(
        w.leg_q(2, 1) < 0,
        "vacuity: the counterparty holds the opposite asset-1 leg"
    );
    {
        // vacuity: the matched close of the asset-1 leg is refused (cp unusable -> unilateral ->
        // S1(a) refuses), while the unilateral close of the asset-0 leg is admitted.
        let mut p = w.clone();
        let r1 = p.with2(0, 2, |m, a, c| {
            m.liquidate_account_against_counterparty_not_atomic(
                a,
                c,
                LiquidationRequestV16 { asset_index: 1 },
            )
        });
        let mut p = w.clone();
        let r0 = p.with(0, |m, a| {
            m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: 0 })
        });
        println!("direct a1 vs underwater cp {r1:?}; a0 unilateral {r0:?}");
        assert_eq!(
            r1.map(|_| ()),
            Err(V16Error::NonProgress),
            "vacuity: the asset-1 leg cannot be taken by the underwater counterparty"
        );
        assert!(
            r0.is_ok_and(|o| o.closed_q > 0),
            "vacuity: the asset-0 leg is admissible"
        );
    }
    let mut refused = 0;
    let mut liquidated = None;
    for _ in 0..4 {
        let before = w.bytes();
        match w.auto_crank_cp(0, 2, 1) {
            Ok(r) => {
                if let AutoCrankPlanV16::Liquidate { asset_index } = r.selected {
                    liquidated = Some(asset_index);
                    break;
                }
            }
            Err(e) => {
                println!("crank refused: {e:?}");
                assert!(w.bytes() == before, "a refused crank moved state");
                refused += 1;
                if refused >= 2 {
                    break;
                }
            }
        }
    }
    println!(
        "liquidated {liquidated:?}, refused {refused}; legs a0 {q0_before}->{} a1 {q1_before}->{}",
        w.leg_q(0, 0),
        w.leg_q(0, 1)
    );
    assert_eq!(
        refused, 0,
        "the crank chose the leg the underwater counterparty cannot take"
    );
    assert_eq!(
        liquidated,
        Some(0),
        "the bankrupt asset-0 leg is liquidated"
    );
    assert!(w.leg_q(0, 0) < q0_before, "the asset-0 leg was reduced");
    assert_eq!(w.leg_q(0, 1), q1_before, "the asset-1 leg is untouched");
    let a1 = w.asset(1);
    assert_eq!(
        (a1.a_long, a1.a_short),
        (ADL_ONE, ADL_ONE),
        "asset 1 stays at unit A"
    );
}

// =============================================================================================
// RC14 7 (council rc-port74d-r3 note 7): every S1(a) defence layer driven alone, end to end.
// Prover's mutant M1 (late check back to `NonProgress`, both agreement checks off) left all 30
// S1(a) tests green because the preflight refuses first. Here the preflight (or the matched
// close) is switched off with the test-only `s1a_fault_injection`, so the layer under test is the
// only thing between a fee-moving close and a committed "refusal".
// =============================================================================================

use percolator::s1a_fault_injection as fault;

/// Sets the switches for this thread and clears them on drop (also on panic).
struct Faults;

impl Faults {
    fn set(flags: u8) -> Self {
        fault::set(flags);
        Faults
    }
}

impl Drop for Faults {
    fn drop(&mut self) {
        fault::clear();
    }
}

/// Late check alone (clean unlocked path): the close charged the fee, then the late check refuses
/// it with `InvalidLeg`, never `NonProgress`. RED under M1.
#[test]
fn rc14_late_check_alone_fails_invalid_leg_after_the_fee() {
    let mut w = World::new().to_solvent_liquidatable();
    let _ = refresh1(&mut w.h, &mut w.m, &mut w.trader);
    let cap0 = w.trader.capital.get();
    let ins0 = w.h.insurance.get();
    let r = {
        let _f = Faults::set(fault::SKIP_PREFLIGHT | fault::NO_REFUSAL_FINGERPRINT);
        liquidate1(&mut w.h, &mut w.m, &mut w.trader, None)
    };
    println!(
        "late check alone: {r:?}; capital {cap0}->{} insurance {ins0}->{}",
        w.trader.capital.get(),
        w.h.insurance.get()
    );
    assert_eq!(r.map(|_| ()), Err(V16Error::InvalidLeg));
    assert!(
        w.trader.capital.get() < cap0 && w.h.insurance.get() > ins0,
        "vacuity: the fee moved before the late check"
    );
}

/// Late check alone (locked path, a leg without own loss): `InvalidLeg`. RED under M1.
#[test]
fn rc14_late_check_alone_fails_invalid_leg_on_the_locked_path() {
    let mut w = latched_world();
    let r = {
        let _f = Faults::set(fault::SKIP_PREFLIGHT | fault::NO_REFUSAL_FINGERPRINT);
        w.with(0, |m, a| {
            m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: 1 })
        })
    };
    println!(
        "locked late check alone: {:?}",
        r.as_ref().map(|o| o.closed_q)
    );
    assert_eq!(r.map(|_| ()), Err(V16Error::InvalidLeg));
}

/// The refused-plan fingerprint alone: preflight skipped and the late check falsified to
/// `NonProgress` after the fee (the r1 bug shape). The fingerprint turns it into `InvalidLeg`.
/// Control: without the fingerprint the same call is a `NonProgress` that moved the fee, which a
/// caller would commit as a refusal.
#[test]
fn rc14_refusal_fingerprint_alone_turns_a_value_moving_refusal_into_invalid_leg() {
    let base = World::new().to_solvent_liquidatable();
    let mut w = base.clone();
    let _ = refresh1(&mut w.h, &mut w.m, &mut w.trader);
    let mut ctl = w.clone();
    let r = {
        let _f = Faults::set(fault::SKIP_PREFLIGHT | fault::LATE_CHECK_AS_NONPROGRESS);
        liquidate1(&mut w.h, &mut w.m, &mut w.trader, None)
    };
    let cap0 = ctl.trader.capital.get();
    let rc = {
        let _f = Faults::set(
            fault::SKIP_PREFLIGHT
                | fault::LATE_CHECK_AS_NONPROGRESS
                | fault::NO_REFUSAL_FINGERPRINT,
        );
        liquidate1(&mut ctl.h, &mut ctl.m, &mut ctl.trader, None)
    };
    println!(
        "fingerprint on: {r:?}; off (control): {rc:?}, capital {cap0}->{}",
        ctl.trader.capital.get()
    );
    assert_eq!(
        rc.map(|_| ()),
        Err(V16Error::NonProgress),
        "control: the falsified late check refuses"
    );
    assert!(
        ctl.trader.capital.get() < cap0,
        "control: that refusal moved the fee"
    );
    assert_eq!(r.map(|_| ()), Err(V16Error::InvalidLeg));
}

/// Agreement check alone (clean path): the preflight said the bound counterparty takes the close,
/// the matched close declined after the fee: `InvalidLeg`. RED under M1.
#[test]
fn rc14_agreement_check_alone_fails_invalid_leg_on_the_clean_path() {
    let mut w = World::new().to_solvent_liquidatable();
    let r = {
        let _f = Faults::set(fault::MATCHED_CLOSE_DECLINES | fault::NO_REFUSAL_FINGERPRINT);
        liquidate1(&mut w.h, &mut w.m, &mut w.trader, Some(&mut w.lp))
    };
    println!(
        "clean agreement alone: {:?}",
        r.as_ref().map(|o| o.closed_q)
    );
    assert_eq!(r.map(|_| ()), Err(V16Error::InvalidLeg));
}

/// Agreement check alone (locked path, a leg without own loss, counterparty holds the opposite
/// leg): the matched close declined: `InvalidLeg`. RED under M1.
#[test]
fn rc14_agreement_check_alone_fails_invalid_leg_on_the_locked_path() {
    let mut w = latched_world();
    let r = {
        let _f = Faults::set(fault::MATCHED_CLOSE_DECLINES | fault::NO_REFUSAL_FINGERPRINT);
        w.with2(0, 2, |m, a, cp| {
            m.liquidate_account_against_counterparty_not_atomic(
                a,
                cp,
                LiquidationRequestV16 { asset_index: 1 },
            )
        })
    };
    println!(
        "locked agreement alone: {:?}",
        r.as_ref().map(|o| o.closed_q)
    );
    assert_eq!(r.map(|_| ()), Err(V16Error::InvalidLeg));
}

// ============ RC24 (council rc-port74d-f findings 1 and 2) ============

/// Council rc-port74d-f Risk PoC fixture (`seats/risk/risk_poc_selector_full_size.rs`). Account 0
/// is long 2 units of asset 0 (1 vs the bound LP, account 1; 1 vs account 3) and long 2 units of
/// asset 1 (vs account 2). Asset 0 falls until account 0 is liquidatable and still solvent. The
/// LP's opposite leg (1 unit) is smaller than account 0's whole asset-0 leg (2 units) but covers
/// the engine-sized partial close.
fn rc24_selector_world() -> W2 {
    let q = POS_SCALE;
    for dep in [
        500_000u128,
        600_000,
        700_000,
        800_000,
        900_000,
        1_000_000,
        1_200_000,
        1_500_000,
        2_000_000,
    ] {
        let mut w = W2::new(
            band_cfg(2),
            &[dep, 100_000_000, 100_000_000, 100_000_000],
            2,
        );
        let t0 = w.trade(0, 0, 1, 2 * q);
        w.now += 1;
        w.step_price(0, P0);
        w.step_price(1, P0);
        for i in 0..4 {
            let _ = w.refresh(i);
        }
        let t1 = w.trade(0, 1, 3, q);
        for i in 0..4 {
            let _ = w.refresh(i);
        }
        let t2 = w.trade(1, 0, 2, 2 * q);
        if t0.is_err() || t1.is_err() || t2.is_err() {
            continue;
        }
        let _ = w.refresh(0);
        for _ in 0..80 {
            w.now += 1;
            w.step_price(0, 1);
            w.step_price(1, P0);
            for i in 1..4 {
                let _ = w.refresh(i);
            }
            let mut probe = w.clone();
            let _ = probe.refresh(0);
            let summary = {
                let now = probe.header.current_slot.get();
                let g = MarketGroupV16ViewMut::new(&mut probe.header, &mut probe.markets);
                let v = PortfolioV16ViewMut::new(&mut probe.accounts[0]);
                g.build_actionable_summary_at_slot(&v.as_view(), now)
            };
            let Ok(s) = summary else { continue };
            if s.liquidatable {
                let a = &probe.accounts[0];
                if a.pnl.get() >= 0 || a.pnl.get().unsigned_abs() <= a.capital.get() {
                    return w;
                }
                break;
            }
        }
    }
    panic!("fixture: account 0 solvent and liquidatable");
}

/// RC24 1 (council rc-port74d-f finding 1, Risk PoC). RED on 9460c40b: the crank's matched
/// preference tested the LP against account 0's WHOLE asset-0 leg (2 units > the LP's 1), so it
/// preferred the asset-1 leg by its whole-leg S1(a) reading, and S1(a) refused that leg's
/// engine-sized partial close on every crank (3 refusals, capital eroding later). Green: the flag
/// is read at the close size, the LP takes the partial asset-0 close on the first crank.
#[test]
fn rc24_crank_sizes_the_matched_preference_at_the_close_size() {
    let w = rc24_selector_world();
    // Preconditions of the shape: the LP leg is smaller than the whole leg, and the LP takes the
    // engine-sized close when asked directly.
    assert!(w.leg_q(1, 0).unsigned_abs() < w.leg_q(0, 0).unsigned_abs());
    let mut p = w.clone();
    let direct = p.with2(0, 1, |m, a, c| {
        m.liquidate_account_against_counterparty_not_atomic(
            a,
            c,
            LiquidationRequestV16 { asset_index: 0 },
        )
    });
    let direct_q = direct
        .as_ref()
        .map(|o| o.closed_q)
        .expect("direct matched close");
    assert!(direct_q > 0 && direct_q < w.leg_q(0, 0).unsigned_abs());
    let a_before = (w.asset(1).a_long, w.asset(1).a_short);
    let mut w = w;
    let mut refused = 0;
    let mut liquidated = None;
    for _ in 0..4 {
        match w.auto_crank_cp(0, 1, 0) {
            Ok(r) => {
                if let AutoCrankPlanV16::Liquidate { asset_index } = r.selected {
                    liquidated = Some(asset_index);
                    break;
                }
            }
            Err(e) => {
                println!("rc24-1 crank refused: {e:?}");
                refused += 1;
            }
        }
    }
    println!(
        "rc24-1: liquidated {liquidated:?} refused {refused}; a0 {} a1 {}; LP a0 {}",
        w.leg_q(0, 0),
        w.leg_q(0, 1),
        w.leg_q(1, 0)
    );
    assert_eq!(refused, 0, "the crank chose a plan S1(a) refuses");
    assert_eq!(
        liquidated,
        Some(0),
        "the LP's matched partial close on asset 0"
    );
    assert_eq!(
        (w.asset(1).a_long, w.asset(1).a_short),
        a_before,
        "asset 1 stays at unit A"
    );
    assert_eq!(w.asset(0).a_long, ADL_ONE);
    assert_eq!(w.asset(0).a_short, ADL_ONE);
}

/// Is some liquidation of account 0 admitted right now: the matched close against the LP
/// (account 1) on asset 0, or a unilateral close of either leg? Probed on copies.
fn rc24_some_close_admitted(w: &W2) -> bool {
    let mut p = w.clone();
    let matched = p.with2(0, 1, |m, a, c| {
        m.liquidate_account_against_counterparty_not_atomic(
            a,
            c,
            LiquidationRequestV16 { asset_index: 0 },
        )
    });
    if matches!(matched, Ok(ref o) if o.closed_q > 0) {
        return true;
    }
    (0..2).any(|ai| {
        let mut p = w.clone();
        let r = p.with(0, |m, a| {
            m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: ai })
        });
        matches!(r, Ok(ref o) if o.closed_q > 0)
    })
}

/// RC24 1 invariant: on the Risk shape, with the price moving and the keeper refreshing then
/// cranking, a crank never returns a refusal while some leg's close is admitted (matched or
/// unilateral, probed directly at that state), and never the same refusal twice in a row on
/// unchanged state then either. When NO close is admitted anywhere (the LP's leg is used up and
/// the account is solvent at unit A), S1(a) refuses by design (Lean `require`); those cranks are
/// counted, not failed. RED on 9460c40b (the first state has the matched close admitted and the
/// crank refuses).
#[test]
fn rc24_crank_never_refuses_while_a_close_is_admitted() {
    let mut w = rc24_selector_world();
    let (mut progressed, mut refused_none_admitted) = (0, 0);
    for step in 0..60 {
        if w.leg_q(0, 0) == 0 && w.leg_q(0, 1) == 0 {
            break;
        }
        if step > 0 {
            w.now += 1;
            w.step_price(0, 1);
            w.step_price(1, P0);
            for i in 1..4 {
                let _ = w.refresh(i);
            }
        }
        let _ = w.refresh(0);
        let admitted = rc24_some_close_admitted(&w);
        let r = w.auto_crank_cp(0, 1, 0);
        if matches!(r, Ok(ref x) if matches!(x.selected, AutoCrankPlanV16::NoAction)) {
            break;
        }
        println!(
            "rc24-1 invariant step {step}: admitted {admitted} -> {:?}; a0 {} a1 {} LP a0 {}",
            r.as_ref().map(|x| x.selected),
            w.leg_q(0, 0),
            w.leg_q(0, 1),
            w.leg_q(1, 0)
        );
        match r {
            Ok(x) => {
                if matches!(x.selected, AutoCrankPlanV16::Liquidate { .. }) {
                    progressed += 1;
                }
            }
            Err(V16Error::NonProgress) => {
                assert!(!admitted, "step {step}: refused while a close was admitted");
                refused_none_admitted += 1;
            }
            Err(e) => panic!("step {step}: {e:?}"),
        }
    }
    println!(
        "rc24-1 invariant: {progressed} liquidations, {refused_none_admitted} refusals with no close admitted"
    );
    assert!(progressed > 0);
}

/// Council rc-port74d-f Attacker PoC fixture (`seats/attacker/poc-stale-lp-refresh.patch`). As
/// `underwater_cp_world`, but the bound counterparty (account 2, single short leg on asset 1) is
/// NOT refreshed while asset 1 rises: on committed state its equity is >= 0, its own refresh
/// realizes the loss and leaves it underwater.
fn rc24_stale_underwater_cp_world() -> W2 {
    let q = POS_SCALE;
    for dep0 in [260_000u128, 200_000, 300_000, 400_000, 500_000] {
        for dep2 in [250_000u128, 300_000, 400_000, 500_000, 600_000, 800_000] {
            let mut w = W2::new(
                band_cfg(2),
                &[dep0, 50_000_000, dep2, 50_000_000, 50_000_000, 50_000_000],
                2,
            );
            if w.trade(0, 0, 1, q).is_err()
                || w.trade(1, 0, 2, q).is_err()
                || w.trade(1, 3, 2, q).is_err()
                || w.refresh(0).is_err()
            {
                continue;
            }
            let mut phase2 = false;
            for _ in 0..400 {
                w.now += 1;
                if !phase2 {
                    w.step_price(0, 1);
                    w.step_price(1, P0);
                } else {
                    w.step_price(0, w.asset(0).effective_price);
                    w.step_price(1, P0 * 3);
                }
                let _ = w.refresh(0);
                if !phase2 {
                    let _ = w.refresh(2);
                }
                let a = &w.accounts[0];
                let locked = a.liquidation_lock != 0 && a.pnl.get() < 0;
                if !phase2 && locked && w.asset(0).effective_price < P0 / 2 {
                    phase2 = true;
                } else if phase2 && locked && equity(&w.accounts[2]) >= 0 {
                    let mut p = w.clone();
                    let _ = p.refresh(2);
                    if equity(&p.accounts[2]) < 0 && p.accounts[2].liquidation_lock == 0 {
                        return w;
                    }
                }
            }
        }
    }
    panic!("fixture: stale bound counterparty that its refresh puts underwater");
}

/// RC24 2 (council rc-port74d-f finding 2, Attacker PoC). RED on 9460c40b: the selector read the
/// stale LP as usable and chose the asset-1 leg; the liquidation's own LP refresh realized the
/// loss, dropped the LP, and S1(a) refused the unilateral close (`NonProgress`) on every crank,
/// with the LP's capital moved, so the wrapper's guard reverted tag 5 each time. Green: the crank
/// refreshes the bound LP first, the selector sees it underwater and liquidates the admissible
/// asset-0 leg (account 0's own loss domain).
#[test]
fn rc24_crank_refreshes_the_bound_counterparty_before_it_classifies() {
    let mut w = rc24_stale_underwater_cp_world();
    assert!(
        equity(&w.accounts[2]) >= 0,
        "committed LP equity reads usable"
    );
    // The LP's refresh can leave the target to refresh first (one crank), then the liquidation.
    let mut seen = Vec::new();
    for _ in 0..3 {
        let r = w.auto_crank_cp(0, 2, 1);
        println!(
            "rc24-2: {:?}; LP equity now {}; legs a0 {} a1 {}",
            r.as_ref().map(|x| x.selected),
            equity(&w.accounts[2]),
            w.leg_q(0, 0),
            w.leg_q(0, 1)
        );
        assert!(r.is_ok(), "a refused crank: {r:?}");
        let sel = r.unwrap().selected;
        seen.push(sel);
        if matches!(sel, AutoCrankPlanV16::Liquidate { .. }) {
            break;
        }
    }
    assert_eq!(
        seen.last(),
        Some(&AutoCrankPlanV16::Liquidate { asset_index: 0 }),
        "expected the admissible asset-0 liquidation: {seen:?}"
    );
    assert!(
        equity(&w.accounts[2]) < 0,
        "the LP's refresh is part of this crank"
    );
}

/// RC24 2, wrapper order: `refresh_bound_counterparty_not_atomic` first (the wrapper then
/// snapshots the LP), then the crank. The crank's own refresh of the LP moves nothing more (LP
/// bytes identical), so a refused plan leaves the LP exactly as the wrapper snapshotted it.
#[test]
fn rc24_bound_counterparty_refresh_then_crank_moves_the_counterparty_no_further() {
    let mut w = rc24_stale_underwater_cp_world();
    let ran = w.with2(0, 2, |m, a, c| {
        m.refresh_bound_counterparty_not_atomic(&a.as_view(), c, 1)
    });
    assert_eq!(ran, Ok(true));
    assert!(equity(&w.accounts[2]) < 0);
    let lp_after_refresh = bytemuck::bytes_of(&w.accounts[2]).to_vec();
    let again = w.with2(0, 2, |m, a, c| {
        m.refresh_bound_counterparty_not_atomic(&a.as_view(), c, 1)
    });
    assert_eq!(again, Ok(true));
    assert_eq!(
        bytemuck::bytes_of(&w.accounts[2]).to_vec(),
        lp_after_refresh,
        "idempotent"
    );
    let r = w.auto_crank_cp(0, 2, 1);
    println!("rc24-2 wrapper order: {:?}", r.as_ref().map(|x| x.selected));
    assert!(r.is_ok(), "{r:?}");
    // The LP took no part in the asset-0 close: its bytes are as the wrapper snapshotted them.
    assert_eq!(
        bytemuck::bytes_of(&w.accounts[2]).to_vec(),
        lp_after_refresh
    );
    // Not a possible counterparty of the account: the LP holds no asset-0 leg, and account 1
    // holds no asset-1 leg. Nothing is refreshed.
    let lp_now = bytemuck::bytes_of(&w.accounts[2]).to_vec();
    assert_eq!(
        w.with2(0, 2, |m, a, c| m.refresh_bound_counterparty_not_atomic(
            &a.as_view(),
            c,
            0
        )),
        Ok(false)
    );
    assert_eq!(
        w.with2(1, 2, |m, a, c| m.refresh_bound_counterparty_not_atomic(
            &a.as_view(),
            c,
            1
        )),
        Ok(false)
    );
    assert_eq!(bytemuck::bytes_of(&w.accounts[2]).to_vec(), lp_now);
}
