//! sync(1ec11db) F2 Council follow-ups (council 2026-12-06-f2-cert-adl-epoch, findings 1 and 4;
//! PLAN-delta-a29033c §5 extra F2 case). Tests only.
//!
//! Every test drives a public engine entry that moves a side's A or B index through the
//! production wiring (`sync_side_adl_index` / `book_bankruptcy_residual_chunk_internal`), then
//! tries a certificate-gated capital debit (`charge_account_backing_fee_not_atomic`, the
//! wrapper's backing-fee path) on a holder of the changed side whose certificate was taken
//! earlier in the same slot. The debit must be refused `Stale`; after a permissionless
//! Refresh the holder's health is re-checked against the live index.
//!
//! Paths: tag 44 RebalanceReduce (A falls on the opposite side), tag 104 ADL wind-down
//! (A falls on the opposite side), tag 64 Recovery pair close (A of the pair's side falls
//! for a non-pair holder; PLAN-delta §5), the auto-crank B-only booking on the long side, and
//! a B-only booking on the SHORT side (bankrupt long, council skeptic mutant S2).
//! Fixture `World` copied from tests/cert_adl_epoch_f2.rs; fixture `Book` trimmed from
//! tests/s10_analogue_recovery_pair_close.rs (PR #413).
#![allow(dead_code)]

use percolator::{
    v16_domain_count_for_market_slots, AdlWindDownBoundV16, AdlWindDownRequestV16,
    AssetLifecycleV16, AutoCrankOutcomeV16, AutoCrankWorkV16, EngineAssetSlotV16Account,
    LiquidationRequestV16, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    PermissionlessCrankActionV16, PermissionlessCrankRequestV16, PermissionlessProgressOutcomeV16,
    PortfolioAccountV16Account, PortfolioV16ViewMut, ProvenanceHeaderV16,
    ProvenanceHeaderV16Account, RebalanceRequestV16, TradeRequestV16, V16Config, V16Error,
    V16PodU64,
};
use percolator::{ADL_ONE, POS_SCALE};

// ------------------------------------------------- World (copied fixture) ---

fn ids() -> ([u8; 32], [u8; 32], [u8; 32]) {
    ([1; 32], [2; 32], [3; 32])
}

fn funding_market_fixture(init_price: u64) -> (MarketGroupV16HeaderAccount, Vec<Market<u64>>) {
    let (market_id, _, _) = ids();
    let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
    cfg.max_abs_funding_e9_per_slot = 10_000;
    cfg.max_price_move_bps_per_slot = 9_000;
    let mut header = MarketGroupV16HeaderAccount::new_dynamic(market_id, cfg, 1, 0).unwrap();
    let mut markets = vec![Market::new(0, EngineAssetSlotV16Account::default())];
    header
        .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, init_price, 1)
        .unwrap();
    {
        let view = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        view.validate_shape().unwrap();
    }
    (header, markets)
}

fn account_fixture(market_slots: u32, account_seed: u8) -> PortfolioAccountV16Account {
    let (market_id, _, owner) = ids();
    let header = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
        market_id,
        [account_seed; 32],
        owner,
    ));
    let _ = v16_domain_count_for_market_slots(market_slots).unwrap();
    let mut account = PortfolioAccountV16Account::default();
    account.init_empty_in_place(header).unwrap();
    account
}

fn signed_q(q: u128) -> i128 {
    i128::try_from(q).unwrap()
}

const PRICE: u64 = 1_000_000;
const MARK: u64 = PRICE + 1_800_000;
const LOT: u128 = 3 * POS_SCALE;
const TEN_PCT: u64 = 1_000;
const DEFICIT: u128 = 2_150_000;

struct World {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    longs: Vec<PortfolioAccountV16Account>,
    short_big: PortfolioAccountV16Account,
    short_thin: PortfolioAccountV16Account,
}

impl World {
    fn asset(&self) -> percolator::AssetStateV16 {
        self.markets[0].engine.asset.try_to_runtime().unwrap()
    }
}

/// Five longs (`LOT` each), a fat short against `longs[0..4]`, a thin short against
/// `longs[4]`, then a price move that puts the thin short under water (see
/// tests/cert_adl_epoch_f2.rs).
fn pre_bankrupt_world_margin(ins_d0: u128, ins_d1: u128, margin_bps: Option<u64>) -> World {
    let (mut header, mut markets) = funding_market_fixture(PRICE);
    if let Some(bps) = margin_bps {
        header.config.initial_margin_bps = V16PodU64::new(bps);
        header.config.maintenance_margin_bps = V16PodU64::new(bps);
    }
    let mut longs: Vec<PortfolioAccountV16Account> =
        (0..5).map(|i| account_fixture(1, 100 + i as u8)).collect();
    let mut short_big = account_fixture(1, 200);
    let mut short_thin = account_fixture(1, 201);
    {
        let mut market = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        if ins_d0 > 0 {
            market
                .deposit_domain_insurance_not_atomic(0, ins_d0)
                .unwrap();
        }
        if ins_d1 > 0 {
            market
                .deposit_domain_insurance_not_atomic(1, ins_d1)
                .unwrap();
        }
        {
            let mut v = PortfolioV16ViewMut::new(&mut short_big);
            market.deposit_not_atomic(&mut v, 400_000_000).unwrap();
        }
        {
            let mut v = PortfolioV16ViewMut::new(&mut short_thin);
            market.deposit_not_atomic(&mut v, 3_250_000).unwrap();
        }
        for l in longs.iter_mut() {
            let mut v = PortfolioV16ViewMut::new(l);
            market.deposit_not_atomic(&mut v, 100_000_000).unwrap();
        }
        for (i, l) in longs.iter_mut().enumerate() {
            let mut lv = PortfolioV16ViewMut::new(l);
            let mut sv = PortfolioV16ViewMut::new(if i < 4 {
                &mut short_big
            } else {
                &mut short_thin
            });
            market
                .execute_trade_with_fee_loss_stale_scoped_not_atomic(
                    &mut lv,
                    &mut sv,
                    TradeRequestV16 {
                        asset_index: 0,
                        size_q: signed_q(LOT),
                        exec_price: PRICE,
                        fee_bps: 0,
                    },
                    true,
                )
                .unwrap();
        }
        market
            .accrue_asset_to_not_atomic(0, 2, PRICE + 900_000, 0, true)
            .unwrap();
        market
            .accrue_asset_to_not_atomic(0, 3, MARK, 0, true)
            .unwrap();
        market.markets[0].engine.asset.raw_oracle_target_price = V16PodU64::new(MARK);
    }
    World {
        header,
        markets,
        longs,
        short_big,
        short_thin,
    }
}

fn cert_current_in(header: &MarketGroupV16HeaderAccount, a: &PortfolioAccountV16Account) -> bool {
    let c = a.health_cert.try_to_runtime().unwrap();
    c.valid
        && c.cert_oracle_epoch == header.oracle_epoch.get()
        && c.cert_funding_epoch == header.funding_epoch.get()
        && c.cert_risk_epoch == header.risk_epoch.get()
        && c.cert_asset_set_epoch == header.asset_set_epoch.get()
        && c.active_bitmap_at_cert == a.active_bitmap.map(V16PodU64::get)
}

/// wrapper tag 5 Refresh, looped until the account's leg has settled every B chunk.
fn refresh_in(
    header: &mut MarketGroupV16HeaderAccount,
    markets: &mut [Market<u64>],
    a: &mut PortfolioAccountV16Account,
    effective_price: u64,
) -> Result<(), V16Error> {
    let slot = header.current_slot.get();
    let mut market = MarketGroupV16ViewMut::new(header, markets);
    let mut v = PortfolioV16ViewMut::new(a);
    for _ in 0..64 {
        market.permissionless_crank_not_atomic(
            &mut v,
            PermissionlessCrankRequestV16 {
                now_slot: slot,
                asset_index: 0,
                effective_price,
                funding_rate_e9: 0,
                action: PermissionlessCrankActionV16::Refresh,
            },
        )?;
        if !v.header.legs[0].try_to_runtime()?.b_stale {
            break;
        }
    }
    Ok(())
}

/// The wrapper's backing-fee debit (`charge_account_backing_fee_not_atomic`), gated on the
/// account's current certificate. On a refusal, capital is checked unchanged.
fn backing_debit_in(
    header: &mut MarketGroupV16HeaderAccount,
    markets: &mut [Market<u64>],
    a: &mut PortfolioAccountV16Account,
    fee: u128,
) -> Result<u128, V16Error> {
    let cap_before = a.capital.get();
    let mut market = MarketGroupV16ViewMut::new(header, markets);
    let mut v = PortfolioV16ViewMut::new(a);
    let r = market.charge_account_backing_fee_not_atomic(&mut v, 0, 0, 0, fee);
    drop(v);
    if r.is_err() {
        assert_eq!(
            a.capital.get(),
            cap_before,
            "a refused debit moves no capital"
        );
    }
    r
}

fn w_refresh(w: &mut World, a: &mut PortfolioAccountV16Account) -> Result<(), V16Error> {
    refresh_in(&mut w.header, &mut w.markets, a, MARK)
}

fn refresh_everyone(w: &mut World) {
    for i in 0..5 {
        let mut a = core::mem::take(&mut w.longs[i]);
        w_refresh(w, &mut a).unwrap();
        w.longs[i] = a;
    }
    let mut a = core::mem::take(&mut w.short_big);
    w_refresh(w, &mut a).unwrap();
    w.short_big = a;
    let mut a = core::mem::take(&mut w.short_thin);
    w_refresh(w, &mut a).unwrap();
    w.short_thin = a;
}

/// A long opened at the mark in the current slot against the fat short.
fn open_late_long(w: &mut World, deposit: u128, size_q: u128) -> PortfolioAccountV16Account {
    let mut late = account_fixture(1, 150);
    let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    {
        let mut v = PortfolioV16ViewMut::new(&mut late);
        market.deposit_not_atomic(&mut v, deposit).unwrap();
    }
    let mut lv = PortfolioV16ViewMut::new(&mut late);
    let mut sv = PortfolioV16ViewMut::new(&mut w.short_big);
    market
        .execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut lv,
            &mut sv,
            TradeRequestV16 {
                asset_index: 0,
                size_q: signed_q(size_q),
                exec_price: MARK,
                fee_bps: 0,
            },
            true,
        )
        .expect("late long opens at the mark");
    late
}

/// wrapper tag 44 RebalanceReduce.
fn rebalance(w: &mut World, a: &mut PortfolioAccountV16Account, q: u128) -> Result<(), V16Error> {
    let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
    let mut v = PortfolioV16ViewMut::new(a);
    market
        .rebalance_reduce_position_s1a_exempt_not_atomic(
            &mut v,
            RebalanceRequestV16 {
                asset_index: 0,
                reduce_q: q,
            },
        )
        .map(|_| ())
}

// ------------------------------------------------------- World-based tests ---

/// Tag 44 (council risk/attacker scratch, adopted): the fat short's unilateral reduce haircuts
/// the LONG side (A_long falls, B untouched) in the same slot a long holder certified. The
/// holder's backing debit on its pre-haircut certificate is refused `Stale`; after a Refresh
/// the debit is decided on the live A.
#[test]
fn f2fu_tag44_a_fall_on_opposite_side_refuses_stale_backing_debit() {
    let mut w = pre_bankrupt_world_margin(100_000_000, 100_000_000, Some(TEN_PCT));
    refresh_everyone(&mut w);
    let mut late = open_late_long(&mut w, 50_000_000, LOT);
    let slot = w.header.current_slot.get();
    assert!(cert_current_in(&w.header, &late), "precondition");
    let (a_long, b_long, re) = (
        w.asset().a_long,
        w.asset().b_long_num,
        w.header.risk_epoch.get(),
    );
    let mut sb = core::mem::take(&mut w.short_big);
    rebalance(&mut w, &mut sb, LOT).expect("tag 44 rebalance reduce");
    w.short_big = sb;
    assert_eq!(w.header.current_slot.get(), slot, "same slot");
    assert!(w.asset().a_long < a_long, "A_long fell (haircut)");
    assert_eq!(w.asset().b_long_num, b_long, "no B: a pure A move");
    assert_eq!(
        w.header.risk_epoch.get(),
        re + 1,
        "the A fall advanced the risk epoch"
    );
    assert!(!cert_current_in(&w.header, &late));
    assert_eq!(
        backing_debit_in(&mut w.header, &mut w.markets, &mut late, 10_000),
        Err(V16Error::Stale),
        "debit on the pre-haircut certificate"
    );
    w_refresh(&mut w, &mut late).unwrap();
    assert!(cert_current_in(&w.header, &late));
    assert_eq!(
        backing_debit_in(&mut w.header, &mut w.markets, &mut late, 10_000),
        Ok(10_000),
        "a healthy holder pays once re-certified at the live A"
    );
}

/// Tag 104 ADL wind-down (PLAN-delta §5, wind-down variant): after a tag-44 haircut opens the
/// ADL episode, a LONG leg is wound down; that unilateral close haircuts the SHORT side. The
/// fat short certified earlier in the slot; its backing debit must re-check health.
#[test]
fn f2fu_tag104_wind_down_a_fall_refuses_stale_backing_debit() {
    let mut w = pre_bankrupt_world_margin(100_000_000, 100_000_000, Some(TEN_PCT));
    refresh_everyone(&mut w);
    let mut sb = core::mem::take(&mut w.short_big);
    rebalance(&mut w, &mut sb, LOT).expect("tag 44 opens the ADL episode");
    w_refresh(&mut w, &mut sb).unwrap();
    w.short_big = sb;
    let slot = w.header.current_slot.get();
    assert!(cert_current_in(&w.header, &w.short_big), "precondition");
    let (a_short, b_short, re) = (
        w.asset().a_short,
        w.asset().b_short_num,
        w.header.risk_epoch.get(),
    );
    let mut l1 = core::mem::take(&mut w.longs[1]);
    {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut v = PortfolioV16ViewMut::new(&mut l1);
        market
            .wind_down_adl_position_not_atomic(
                &mut v,
                AdlWindDownRequestV16 {
                    asset_index: 0,
                    bound: AdlWindDownBoundV16::EpisodeExpired,
                },
            )
            .expect("tag 104 wind-down of a long");
    }
    w.longs[1] = l1;
    assert_eq!(w.header.current_slot.get(), slot, "same slot");
    assert!(w.asset().a_short < a_short, "A_short fell");
    assert_eq!(w.asset().b_short_num, b_short, "no B: a pure A move");
    assert!(w.header.risk_epoch.get() > re, "risk epoch advanced");
    let mut sb = core::mem::take(&mut w.short_big);
    assert_eq!(
        backing_debit_in(&mut w.header, &mut w.markets, &mut sb, 10_000),
        Err(V16Error::Stale),
        "debit on the pre-wind-down certificate"
    );
    w_refresh(&mut w, &mut sb).unwrap();
    assert!(cert_current_in(&w.header, &sb));
    assert_eq!(
        backing_debit_in(&mut w.header, &mut w.markets, &mut sb, 10_000),
        Ok(10_000)
    );
    w.short_big = sb;
}

/// Auto-crank B-only booking on the LONG side (A unchanged), now with the debit: the thin short
/// closes to flat leaving its residual pending; `longs[0]` certifies; the same-slot auto-crank
/// books the residual onto B_long. The holder's backing debit must be refused `Stale`.
#[test]
fn f2fu_long_side_b_only_booking_refuses_stale_backing_debit() {
    let mut w = pre_bankrupt_world_margin(0, 0, None);
    let slot = w.header.current_slot.get();
    {
        let asset = w.asset();
        let leg = w.short_thin.legs[0].try_to_runtime().unwrap();
        let eff = leg.basis_pos_q.unsigned_abs() * asset.a_short / ADL_ONE;
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut lv = PortfolioV16ViewMut::new(&mut w.longs[4]);
        let mut sv = PortfolioV16ViewMut::new(&mut w.short_thin);
        market
            .execute_trade_with_fee_loss_stale_scoped_not_atomic(
                &mut lv,
                &mut sv,
                TradeRequestV16 {
                    asset_index: 0,
                    size_q: -signed_q(eff),
                    exec_price: MARK,
                    fee_bps: 0,
                },
                false,
            )
            .expect("thin short closes to flat");
    }
    let ledger = w.short_thin.close_progress.try_to_runtime().unwrap();
    assert!(ledger.active && ledger.residual_remaining == DEFICIT);
    let mut l0 = core::mem::take(&mut w.longs[0]);
    w_refresh(&mut w, &mut l0).unwrap();
    assert!(cert_current_in(&w.header, &l0), "precondition");
    let (a_long, b_long, re) = (
        w.asset().a_long,
        w.asset().b_long_num,
        w.header.risk_epoch.get(),
    );
    let r = {
        let mut market = MarketGroupV16ViewMut::new(&mut w.header, &mut w.markets);
        let mut sv = PortfolioV16ViewMut::new(&mut w.short_thin);
        market
            .permissionless_auto_crank_not_atomic(
                &mut sv,
                AutoCrankWorkV16 {
                    now_slot: slot,
                    observations: &[],
                    resolved_close_fee_rate_per_slot: 0,
                },
            )
            .unwrap()
    };
    assert!(matches!(
        r.outcome,
        AutoCrankOutcomeV16::Progressed(PermissionlessProgressOutcomeV16::ResidualBooked(_))
    ));
    assert_eq!(w.header.current_slot.get(), slot, "same slot");
    assert_eq!(w.asset().a_long, a_long, "A unchanged");
    assert!(w.asset().b_long_num > b_long, "B booked onto the long side");
    assert_eq!(
        w.header.risk_epoch.get(),
        re + 1,
        "the B booking advanced the risk epoch"
    );
    assert_eq!(
        backing_debit_in(&mut w.header, &mut w.markets, &mut l0, 10_000),
        Err(V16Error::Stale)
    );
    w.longs[0] = l0;
}

// ------------------------------------------- Book (Recovery, trimmed #413) ---

const BPRICE: u64 = 1_000_000_000;
const RICH: u128 = 1_000_000_000_000;
const SURVIVOR_LONG: usize = 0;
const BANKRUPT_LONG: usize = 1;
const FIRST_SHORT: usize = 2;

struct Book {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accounts: Vec<PortfolioAccountV16Account>,
    slot: u64,
    price: u64,
}

impl Book {
    fn new(accounts: usize, max_move_bps: u64) -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
        cfg.initial_margin_bps = TEN_PCT;
        cfg.maintenance_margin_bps = TEN_PCT;
        cfg.max_price_move_bps_per_slot = max_move_bps;
        let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0).unwrap();
        let mut markets = vec![Market::new(0, EngineAssetSlotV16Account::default())];
        header
            .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, BPRICE, 1)
            .unwrap();
        let accounts = (0..accounts)
            .map(|seed| {
                let provenance = ProvenanceHeaderV16Account::from_runtime(
                    &ProvenanceHeaderV16::new([1; 32], [seed as u8 + 10; 32], [3; 32]),
                );
                let mut account = PortfolioAccountV16Account::default();
                account.init_empty_in_place(provenance).unwrap();
                account
            })
            .collect();
        Book {
            header,
            markets,
            accounts,
            slot: 1,
            price: BPRICE,
        }
    }

    fn market(&mut self) -> MarketGroupV16ViewMut<'_, u64> {
        MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets)
    }

    fn deposit(&mut self, i: usize, amount: u128) {
        let mut a = self.accounts[i];
        self.market()
            .deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut a), amount)
            .unwrap();
        self.accounts[i] = a;
    }

    /// `long` buys `q` (signed: negative sells) from `short` at the current mark.
    fn trade(
        &mut self,
        long: usize,
        short: usize,
        q: i128,
        taker_long: bool,
    ) -> Result<(), V16Error> {
        let (mut l, mut s) = (self.accounts[long], self.accounts[short]);
        let price = self.price;
        let r = self
            .market()
            .execute_trade_with_fee_loss_stale_scoped_not_atomic(
                &mut PortfolioV16ViewMut::new(&mut l),
                &mut PortfolioV16ViewMut::new(&mut s),
                TradeRequestV16 {
                    asset_index: 0,
                    size_q: q,
                    exec_price: price,
                    fee_bps: 0,
                },
                taker_long,
            )
            .map(|_| ());
        if r.is_ok() {
            self.accounts[long] = l;
            self.accounts[short] = s;
        }
        r
    }

    fn mark_down_5pct(&mut self) {
        let price = self.price - self.price * 500 / 10_000;
        let slot = self.slot + 1;
        let mut m = self.market();
        m.set_asset_raw_oracle_target_not_atomic(0, price).unwrap();
        m.accrue_asset_to_not_atomic(0, slot, price, 0, true)
            .unwrap();
        self.slot = slot;
        self.price = price;
    }

    fn asset(&self) -> percolator::AssetStateV16 {
        self.markets[0].engine.asset.try_to_runtime().unwrap()
    }

    fn refresh(&mut self, i: usize) -> Result<(), V16Error> {
        let mut a = self.accounts[i];
        let price = self.price;
        let r = refresh_in(&mut self.header, &mut self.markets, &mut a, price);
        if r.is_ok() {
            self.accounts[i] = a;
        }
        r
    }

    fn auto_crank(&mut self, i: usize) -> Result<AutoCrankOutcomeV16, V16Error> {
        let mut a = self.accounts[i];
        let now_slot = self.header.current_slot.get();
        let r = self
            .market()
            .permissionless_auto_crank_not_atomic(
                &mut PortfolioV16ViewMut::new(&mut a),
                AutoCrankWorkV16 {
                    now_slot,
                    observations: &[],
                    resolved_close_fee_rate_per_slot: 0,
                },
            )
            .map(|r| r.outcome);
        if r.is_ok() {
            self.accounts[i] = a;
        }
        r
    }

    /// In Recovery the tag-5 Refresh is refused (`LockActive`); the auto-crank re-certifies a
    /// Recovery leg from committed state (`refresh_recovery_account_from_committed_state_not_atomic`).
    fn recertify_in_recovery(&mut self, i: usize) {
        for _ in 0..64 {
            match self.auto_crank(i) {
                Ok(AutoCrankOutcomeV16::Progressed(
                    PermissionlessProgressOutcomeV16::AccountCurrent,
                )) => return,
                Ok(_) => continue,
                Err(e) => panic!("recovery recertify {i}: {e:?}"),
            }
        }
        panic!("recovery recertify {i}: no progress");
    }

    fn debit(&mut self, i: usize, fee: u128) -> Result<u128, V16Error> {
        let mut a = self.accounts[i];
        let r = backing_debit_in(&mut self.header, &mut self.markets, &mut a, fee);
        if r.is_ok() {
            self.accounts[i] = a;
        }
        r
    }

    fn cert_current(&self, i: usize) -> bool {
        cert_current_in(&self.header, &self.accounts[i])
    }

    /// Wrapper tag 64: the permissionless Recovery pair close, with a quantity budget.
    fn recovery_pair_close(&mut self, a: usize, b: usize, budget: u128) -> Result<u128, V16Error> {
        let (mut x, mut y) = (self.accounts[a], self.accounts[b]);
        let r = self.market().force_close_recovery_pair_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut x),
            &mut PortfolioV16ViewMut::new(&mut y),
            0,
            budget,
        );
        if r.is_ok() {
            self.accounts[a] = x;
            self.accounts[b] = y;
        }
        r
    }
}

/// Shorts hold `short_raws` against a survivor long (`oi_after`) and a bankrupt long; a 15%
/// fall makes the bankrupt long's loss exceed its 10% margin. Returns the book before it is
/// liquidated.
fn bankrupt_long_book(short_raws: &[u128], oi_after: u128) -> Book {
    let raw_short: u128 = short_raws.iter().sum();
    let bankrupt_raw = raw_short - oi_after;
    let mut book = Book::new(FIRST_SHORT + short_raws.len(), 500);
    book.deposit(SURVIVOR_LONG, RICH);
    book.deposit(BANKRUPT_LONG, bankrupt_raw * 100);
    for i in 0..short_raws.len() {
        book.deposit(FIRST_SHORT + i, RICH);
    }
    let mut longs = vec![(BANKRUPT_LONG, bankrupt_raw), (SURVIVOR_LONG, oi_after)];
    for (i, &raw) in short_raws.iter().enumerate() {
        let mut left = raw;
        while left != 0 {
            let (long, ref mut avail) = longs[0];
            let q = left.min(*avail);
            book.trade(long, FIRST_SHORT + i, q as i128, true).unwrap();
            *avail -= q;
            left -= q;
            if *avail == 0 {
                longs.remove(0);
            }
        }
    }
    for _ in 0..3 {
        book.mark_down_5pct();
    }
    book
}

/// Recovery book after an uneven short-side haircut: shorts `raws` against a survivor long
/// (`oi`), the bankrupt long liquidated (shorts ADL'd to `oi`), the asset forced to Recovery
/// and the pair plus the holder short (`FIRST_SHORT + 1`) certified in the same slot.
fn tag64_holder_cert_after_pair_close(raws: &[u128], oi: u128, budget: u128) -> (Book, u128, u64) {
    const HOLDER: usize = FIRST_SHORT + 1;
    let mut book = bankrupt_long_book(raws, oi);
    let mut liq = book.accounts[BANKRUPT_LONG];
    book.market()
        .liquidate_account_s1a_exempt_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut liq),
            LiquidationRequestV16 { asset_index: 0 },
        )
        .expect("bankrupt long liquidated");
    book.accounts[BANKRUPT_LONG] = liq;
    let slot = book.slot;
    book.market()
        .force_asset_recovery_not_atomic(0, slot)
        .unwrap();
    assert_eq!(book.asset().lifecycle, AssetLifecycleV16::Recovery);
    for i in [SURVIVOR_LONG, FIRST_SHORT, HOLDER] {
        book.recertify_in_recovery(i);
    }
    assert!(
        book.cert_current(HOLDER),
        "precondition: holder certified in Recovery"
    );
    let (a_short, b_short, re) = (
        book.asset().a_short,
        book.asset().b_short_num,
        book.header.risk_epoch.get(),
    );
    let landed = book
        .recovery_pair_close(SURVIVOR_LONG, FIRST_SHORT, budget)
        .expect("tag 64 pair close");
    assert_eq!(landed, budget);
    assert_eq!(book.header.current_slot.get(), slot, "same slot");
    assert_eq!(book.asset().b_short_num, b_short, "no B: a pure A move");
    assert_eq!(book.asset().a_long, ADL_ONE, "long side untouched by ADL");
    assert_eq!(
        book.header.risk_epoch.get(),
        re + 1,
        "the A_short change advanced the risk epoch"
    );
    (book, a_short, re)
}

/// PLAN-delta-a29033c §5 extra F2 case, tag 64: in Recovery after an uneven short-side
/// haircut, a permissionless pair close (survivor long vs one short) re-derives A_short from
/// the side totals and A_short FALLS for the other short. That short certified earlier in the
/// same slot; its backing debit must be refused `Stale` and pass only after it is
/// re-certified at the live A.
#[test]
fn f2fu_tag64_recovery_pair_close_a_fall_refuses_stale_backing_debit() {
    const HOLDER: usize = FIRST_SHORT + 1;
    let (mut book, a_short, _) = tag64_holder_cert_after_pair_close(&[1_500, 1_001], 1_000, 600);
    assert_eq!(a_short, 399_840_063_974_410);
    assert_eq!(book.asset().a_short, 399_600_399_600_399, "A_short fell");
    assert!(!book.cert_current(HOLDER));
    assert_eq!(book.debit(HOLDER, 10_000), Err(V16Error::Stale));
    book.recertify_in_recovery(HOLDER);
    assert!(book.cert_current(HOLDER));
    assert_eq!(book.debit(HOLDER, 10_000), Ok(10_000));
}

/// Council finding 4 (no A-rise case): the same tag-64 path where the re-derived A_short
/// RISES for the other short (`[2000, 1001]` at OI 1000, one unit closed). Its pre-close
/// certificate may now understate its quantity; the backing debit must be refused `Stale`.
#[test]
fn f2fu_tag64_recovery_pair_close_a_rise_refuses_stale_backing_debit() {
    const HOLDER: usize = FIRST_SHORT + 1;
    let (mut book, a_short, _) = tag64_holder_cert_after_pair_close(&[2_000, 1_001], 1_000, 1);
    assert_eq!(a_short, 333_222_259_246_917);
    assert_eq!(book.asset().a_short, 333_333_333_333_333, "A_short rose");
    assert!(!book.cert_current(HOLDER));
    assert_eq!(book.debit(HOLDER, 10_000), Err(V16Error::Stale));
    book.recertify_in_recovery(HOLDER);
    assert_eq!(book.debit(HOLDER, 10_000), Ok(10_000));
}
