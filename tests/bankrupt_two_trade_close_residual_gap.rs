//! engblind3 (2026-12-06) fail-first, fixed by residual-d5d3ee7 (`terminal_trade_residual_attributable`):
//! a bankrupt account closed flat by TWO trades
//! (a partial reduce, then the final close) leaves its bankrupt residual unbooked. The partial
//! reduce's refresh realizes the loss (capital -> 0, pnl < 0) while a leg is still open, so the
//! final close sees pnl < 0 BEFORE refresh and `terminal_trade_residual_asset_before_refresh`
//! returns None: no close-progress ledger opens. After that the account is flat, the crank
//! returns NoAction / NonProgress, liquidation returns InvalidLeg, and nothing books the loss onto
//! B or insurance. `negative_pnl_account_count` stays 1 and the bankruptcy h-lock stays latched
//! while the market is Live. The one-trade close (control) books it at once. Red on base 4fb7a52b
//! (7 of 9), green with the fix.
//! Fixtures copied from tests/cert_adl_epoch_f2_followups.rs (percolator#416).
#![allow(dead_code, unused_imports)]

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

fn crank_until_quiet(book: &mut Book, i: usize) {
    for _ in 0..8 {
        match book.auto_crank(i) {
            Ok(AutoCrankOutcomeV16::Progressed(_)) => continue,
            _ => return,
        }
    }
}

/// Control: one trade closes the bankrupt long from pnl == 0; the residual is booked on B_short.
#[test]
fn control_one_trade_close_books_residual() {
    let mut book = bankrupt_long_book(&[1_501, 1_000], 1_000);
    book.trade(BANKRUPT_LONG, FIRST_SHORT, -1501, false)
        .unwrap();
    let cp = book.accounts[BANKRUPT_LONG]
        .close_progress
        .try_to_runtime()
        .unwrap();
    assert!(cp.active && cp.residual_remaining == 63_981);
    crank_until_quiet(&mut book, BANKRUPT_LONG);
    assert_eq!(book.accounts[BANKRUPT_LONG].pnl.get(), 0);
    assert!(book.asset().b_short_num > 0, "booked on the opposite side");
    assert_eq!(book.header.negative_pnl_account_count.get(), 0);
}

/// FAILS today: the same loss, closed in two trades, is never booked while Live.
#[test]
fn two_trade_close_of_bankrupt_long_books_residual() {
    let mut book = bankrupt_long_book(&[1_500, 1_001], 1_000);
    book.trade(BANKRUPT_LONG, FIRST_SHORT + 1, -1001, false)
        .unwrap(); // partial reduce
    book.trade(BANKRUPT_LONG, FIRST_SHORT, -500, false).unwrap(); // final close, now flat
    let acct = book.accounts[BANKRUPT_LONG];
    assert_eq!(acct.capital.get(), 0);
    assert!(acct.pnl.get() < 0, "bankrupt residual {}", acct.pnl.get());
    crank_until_quiet(&mut book, BANKRUPT_LONG);
    let acct = book.accounts[BANKRUPT_LONG];
    let cp = acct.close_progress.try_to_runtime().unwrap();
    assert!(
        acct.pnl.get() == 0
            || (cp.active && cp.residual_remaining == acct.pnl.get().unsigned_abs()),
        "unbooked bad debt: pnl={} ledger.active={} residual={} B_short={} negcnt={} hlock={}",
        acct.pnl.get(),
        cp.active,
        cp.residual_remaining,
        book.asset().b_short_num,
        book.header.negative_pnl_account_count.get(),
        book.header.bankruptcy_hlock_active
    );
}

// ------------------------------------- residual-d5d3ee7: fix coverage (2026-12-06) ---
//
// The fix (`terminal_trade_residual_attributable`): a trade that leaves a single-leg account flat
// opens the close-progress ledger when the account entered it nonnegative OR its negative pnl is
// on record (`loss_provenance`) as realized by exactly that leg's loss domain. These tests check
// every split of the same bankrupt close books the same residual, once, through the same crank
// path as the one-trade control, and that conservation and the h-lock hold.

const BOOK_SHORTS: [u128; 2] = [1_501, 1_000];
const BANKRUPT_RAW: u128 = 1_501;

fn bankrupt_book() -> Book {
    bankrupt_long_book(&BOOK_SHORTS, 1_000)
}

/// Close the bankrupt long's 1501 in `pieces` (summing to 1501), each a separate trade against
/// `FIRST_SHORT` (which holds the whole 1501 opposite it).
fn close_in_pieces(book: &mut Book, pieces: &[u128]) {
    assert_eq!(pieces.iter().sum::<u128>(), BANKRUPT_RAW);
    for (k, &p) in pieces.iter().enumerate() {
        book.trade(BANKRUPT_LONG, FIRST_SHORT, -(p as i128), false)
            .unwrap_or_else(|e| panic!("piece {k} ({p} of {pieces:?}): {e:?}"));
    }
    assert!(
        book.accounts[BANKRUPT_LONG]
            .active_bitmap
            .map(V16PodU64::get)
            .iter()
            .all(|w| *w == 0),
        "the bankrupt long is flat after the last piece"
    );
}

fn conserved(book: &mut Book) {
    let (vault, c_tot, ins) = (
        book.header.vault.get(),
        book.header.c_tot.get(),
        book.header.insurance.get(),
    );
    assert!(
        vault >= c_tot + ins,
        "vault {vault} < c_tot {c_tot} + insurance {ins}"
    );
    book.market().validate_shape().unwrap();
}

/// After the close: the ledger holds the WHOLE residual (exactly the one-trade control's), the
/// crank books it once (B and/or insurance, nothing left, no double booking), the account's pnl
/// is zero, `negative_pnl_account_count` and the bankruptcy h-lock clear, conservation holds.
/// Returns (insurance spent, b booked) from the finished ledger.
fn assert_booked_once(book: &mut Book, expected_residual: u128) -> (u128, u128) {
    let acct = book.accounts[BANKRUPT_LONG];
    assert_eq!(acct.capital.get(), 0);
    assert_eq!(
        acct.pnl.get(),
        -(expected_residual as i128),
        "same realized deficit as control"
    );
    let cp = acct.close_progress.try_to_runtime().unwrap();
    assert!(cp.active, "close opened a ledger");
    assert_eq!(cp.residual_remaining, expected_residual);
    assert_eq!(cp.gross_loss_at_close_start, expected_residual);
    assert_eq!(cp.asset_index, 0);
    assert_eq!(
        cp.domain_side,
        percolator::SideV16::Short,
        "charged to the bankrupt long's opposite side"
    );
    conserved(book);
    let ins_before = book.header.insurance.get();
    crank_until_quiet(book, BANKRUPT_LONG);
    let acct = book.accounts[BANKRUPT_LONG];
    let cp = acct.close_progress.try_to_runtime().unwrap();
    assert_eq!(acct.pnl.get(), 0, "residual booked");
    assert_eq!(cp.residual_remaining, 0);
    let booked = cp.support_consumed
        + cp.junior_face_burned
        + cp.insurance_spent
        + cp.b_loss_booked
        + cp.explicit_loss_assigned
        + cp.drift_consumed;
    assert_eq!(booked, expected_residual, "booked exactly once: {cp:?}");
    assert_eq!(ins_before - book.header.insurance.get(), cp.insurance_spent);
    assert_eq!(book.header.negative_pnl_account_count.get(), 0);
    // the bankrupt account no longer blocks the h-lock: no negative-pnl account and no pending
    // domain-loss barrier remain (the remaining conjunct, winners' sourced claims, is the same as
    // in the control and clears as they settle).
    let slot = &book.markets[0].engine;
    assert_eq!(slot.pending_domain_loss_barrier_long.get(), 0);
    assert_eq!(slot.pending_domain_loss_barrier_short.get(), 0);
    // a further crank must not book anything more
    let b = book.asset().b_short_num;
    let ins = book.header.insurance.get();
    crank_until_quiet(book, BANKRUPT_LONG);
    assert_eq!(book.asset().b_short_num, b, "no second booking");
    assert_eq!(book.header.insurance.get(), ins, "no second insurance draw");
    conserved(book);
    (cp.insurance_spent, cp.b_loss_booked)
}

/// Group end state after the booking, for split-vs-control comparison. The raw B index is not
/// compared (its scale depends on the side's loss-weight history). NOTE (documented departure,
/// see PR): how the booked residual is SHARED among the opposite-side winners follows the side's
/// composition when the ledger opens (the final close), so a split close can shift share between
/// the closing counterparty and other holders; the TOTAL booked, insurance drawn and every
/// conservation aggregate match the control. Returns (exact aggregates, winners' total pnl after
/// settling the booking).
fn end_state(book: &mut Book) -> ([i128; 6], i128) {
    for i in [SURVIVOR_LONG, FIRST_SHORT, FIRST_SHORT + 1] {
        book.refresh(i).unwrap();
    }
    let a = book.asset();
    let winners = book.accounts[FIRST_SHORT].pnl.get() + book.accounts[FIRST_SHORT + 1].pnl.get();
    (
        [
            book.header.bankruptcy_hlock_active as i128,
            book.header.negative_pnl_account_count.get() as i128,
            book.header.vault.get() as i128,
            book.header.c_tot.get() as i128,
            book.header.insurance.get() as i128,
            (a.b_short_num == 0) as i128,
        ],
        winners,
    )
}

/// Run `pieces` (with optional insurance) to the booked end state.
fn run_split(pieces: &[u128], insurance: u128) -> (Book, (u128, u128)) {
    let mut book = bankrupt_book();
    if insurance != 0 {
        for d in 0..2 {
            book.market()
                .deposit_domain_insurance_not_atomic(d, insurance)
                .unwrap();
        }
    }
    close_in_pieces(&mut book, pieces);
    let r = 63_981;
    let spent = assert_booked_once(&mut book, r);
    (book, spent)
}

fn assert_like_control(pieces: &[u128], insurance: u128) {
    let (mut control, c_spent) = run_split(&[BANKRUPT_RAW], insurance);
    let (mut split, s_spent) = run_split(pieces, insurance);
    assert_eq!(
        s_spent, c_spent,
        "same insurance/B split as control for {pieces:?}"
    );
    let (sx, sw) = end_state(&mut split);
    let (cx, cw) = end_state(&mut control);
    assert_eq!(sx, cx, "same aggregates as control for {pieces:?}");
    // B rounding is floor per booking: the winners never end ABOVE the control, and at most one
    // atom per piece below it.
    assert!(
        sw <= cw && cw - sw <= pieces.len() as i128,
        "winners {sw} vs control {cw} for {pieces:?}"
    );
}

fn control_residual() -> u128 {
    let mut book = bankrupt_book();
    close_in_pieces(&mut book, &[BANKRUPT_RAW]);
    book.accounts[BANKRUPT_LONG].pnl.get().unsigned_abs()
}

#[test]
fn residual_one_trade_control_books_once() {
    let r = control_residual();
    assert_eq!(r, 63_981);
    run_split(&[BANKRUPT_RAW], 0);
}

#[test]
fn residual_two_trade_close_books_like_control() {
    assert_like_control(&[1_001, 500], 0);
}

#[test]
fn residual_three_and_four_trade_closes_book_like_control() {
    for pieces in [
        &[500u128, 500, 501][..],
        &[1, 1, 1, 1_498][..],
        &[1_000, 1, 499, 1][..],
    ] {
        assert_like_control(pieces, 0);
    }
}

/// A permissionless refresh realizes the deficit while the leg is still open; one trade then closes.
#[test]
fn residual_refresh_then_one_trade_close_books_like_control() {
    let (mut control, _) = run_split(&[BANKRUPT_RAW], 0);
    let mut book = bankrupt_book();
    book.refresh(BANKRUPT_LONG).unwrap();
    assert!(
        book.accounts[BANKRUPT_LONG].pnl.get() < 0,
        "refresh realized the deficit"
    );
    close_in_pieces(&mut book, &[BANKRUPT_RAW]);
    assert_booked_once(&mut book, control_residual());
    let ((bx, bw), (cx, cw)) = (end_state(&mut book), end_state(&mut control));
    assert_eq!(bx, cx);
    assert_eq!(
        bw, cw,
        "same trade path after the refresh: identical winners"
    );
}

/// Insurance on the charged domain pays first, B the remainder, both exactly once; every split
/// spends the same insurance and ends in the same state as the one-trade control.
#[test]
fn residual_split_close_runs_the_same_insurance_waterfall_as_control() {
    let (_, (spent, _)) = run_split(&[BANKRUPT_RAW], 20_000);
    assert!(spent > 0, "control draws insurance");
    for pieces in [&[1_001u128, 500][..], &[300, 300, 901][..]] {
        assert_like_control(pieces, 20_000);
    }
}

/// Partial liquidation first (the account is under maintenance but not yet bankrupt), then the
/// price falls further and the owner closes the rest in two trades.
#[test]
fn residual_partial_liquidation_then_trades_books_residual() {
    let mut book = Book::new(FIRST_SHORT + 2, 500);
    book.deposit(SURVIVOR_LONG, RICH);
    book.deposit(BANKRUPT_LONG, BANKRUPT_RAW * 100);
    book.deposit(FIRST_SHORT, RICH);
    book.deposit(FIRST_SHORT + 1, RICH);
    book.trade(BANKRUPT_LONG, FIRST_SHORT, BANKRUPT_RAW as i128, true)
        .unwrap();
    book.trade(SURVIVOR_LONG, FIRST_SHORT + 1, 1_000, true)
        .unwrap();
    book.mark_down_5pct();
    let mut liq = book.accounts[BANKRUPT_LONG];
    let out = book.market().liquidate_account_s1a_exempt_not_atomic(
        &mut PortfolioV16ViewMut::new(&mut liq),
        LiquidationRequestV16 { asset_index: 0 },
    );
    let out = out.expect("under-maintenance long is liquidatable");
    book.accounts[BANKRUPT_LONG] = liq;
    let left = book.accounts[BANKRUPT_LONG].legs[0]
        .try_to_runtime()
        .unwrap();
    assert!(
        left.active && out.closed_q > 0,
        "liquidation was partial: {out:?}"
    );
    let cp = book.accounts[BANKRUPT_LONG]
        .close_progress
        .try_to_runtime()
        .unwrap();
    assert!(
        !(cp.active && cp.residual_remaining != 0),
        "solvent partial liquidation opens no ledger"
    );
    for _ in 0..12 {
        book.mark_down_5pct();
        book.refresh(BANKRUPT_LONG).unwrap();
        if book.accounts[BANKRUPT_LONG].pnl.get() < 0 {
            break;
        }
    }
    let acct = book.accounts[BANKRUPT_LONG];
    let pnl = acct.pnl.get();
    assert!(
        pnl < 0 && acct.capital.get() == 0,
        "bankrupt now: pnl {pnl} cap {}",
        acct.capital.get()
    );
    let q = left.basis_pos_q.unsigned_abs() as i128;
    let first = q / 2;
    book.trade(BANKRUPT_LONG, FIRST_SHORT, -first, false)
        .unwrap();
    book.trade(BANKRUPT_LONG, FIRST_SHORT, -(q - first), false)
        .unwrap();
    assert_booked_once(&mut book, pnl.unsigned_abs());
}

mod prop {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 48, .. ProptestConfig::default() })]
        /// Any split of the bankrupt close into 2..=5 trades books the control's residual once.
        #[test]
        fn residual_any_split_books_like_control(cuts in proptest::collection::vec(1u128..BANKRUPT_RAW, 1..5)) {
            let mut cuts = cuts;
            cuts.sort();
            cuts.dedup();
            let mut pieces = Vec::new();
            let mut prev = 0u128;
            for c in cuts.iter().copied().chain(core::iter::once(BANKRUPT_RAW)) {
                pieces.push(c - prev);
                prev = c;
            }
            assert_like_control(&pieces, 0);
        }
    }
}
