//! S10 analogue (aeyakovenko/percolator-lean a29033cb, "S10 ForceClosePair by side caps"):
//! a Recovery asset after an uneven ADL haircut must still empty through the
//! permissionless pair close (wrapper tag 64 -> `force_close_recovery_pair_not_atomic`).
//!
//! Upstream bug at 1ec11db: a leg's size was `floor(raw * A / ADL_ONE)` from a stored,
//! already floored A. With shorts holding raw 2_997 + 3 against an effective OI of 1_000
//! (a 3:1 haircut) the 3-unit leg showed size 0 while the side still had 1 unit open:
//! ForceClosePair refused it (size 0) and ClearDeadLeg refused it too (OI left) -> deadlock.
//!
//! Our engine differs on both halves (PLAN-delta-a29033c §3): a leg's effective quantity
//! rounds UP (`kernel_adl_effective_quantity_ceil`) and the side index is re-derived from
//! the side totals after every change (#449, `kernel_side_adl_index`), so every open leg is
//! at least 1 and a side's last leg equals the side's OI. These are regression tests that
//! pin that: the haircut state is built with real public calls (trades, a price move, a
//! bankrupt long liquidated so the shorts are ADL'd), the asset is put in Recovery, and
//! tag 64 is looped. The asset must empty in at most `legs + 1` pair closes, with no leg
//! ever at effective 0 while its side still has OI, and both sides must then reset and
//! finalize.
//!
//! Every call goes through the public `*_not_atomic` API; a failed call is rolled back,
//! as the wrapper's transaction would roll it back. A tag-64 call that reverts `BStale`
//! (an account has not settled the side's social-loss index yet) is retried once after a
//! permissionless crank of both accounts, which is how the wrapper documents that path.
use percolator::{
    AssetLifecycleV16, AssetStateV16, AutoCrankWorkV16, EngineAssetSlotV16Account,
    LiquidationRequestV16, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    PortfolioAccountV16Account, PortfolioLegV16, PortfolioV16ViewMut, ProvenanceHeaderV16,
    ProvenanceHeaderV16Account, SideModeV16, SideV16, TradeRequestV16, V16Config, V16Error,
    ADL_ONE,
};
use proptest::prelude::*;

/// 1_000 quote atoms per position atom, so a single-atom leg carries a non-trivial margin
/// and a 15% move can make it bankrupt.
const PRICE: u64 = 1_000_000_000;
const MARGIN_BPS: u64 = 1_000;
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
    deposited: u128,
}

impl Book {
    fn new(accounts: usize) -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
        cfg.initial_margin_bps = MARGIN_BPS;
        cfg.maintenance_margin_bps = MARGIN_BPS;
        cfg.max_price_move_bps_per_slot = 500;
        let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0).unwrap();
        let mut markets = vec![Market::new(0, EngineAssetSlotV16Account::default())];
        header
            .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, PRICE, 1)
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
            price: PRICE,
            deposited: 0,
        }
    }

    /// Runs `f` as one transaction: an `Err` restores the pre-call state.
    fn tx<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R, V16Error>) -> Result<R, V16Error> {
        let before = (self.header, self.markets.clone(), self.accounts.clone());
        let result = f(self);
        if result.is_err() {
            (self.header, self.markets, self.accounts) = before;
        }
        result
    }

    fn with<R>(
        &mut self,
        account: usize,
        f: impl FnOnce(
            &mut MarketGroupV16ViewMut<'_, u64>,
            &mut PortfolioV16ViewMut<'_>,
        ) -> Result<R, V16Error>,
    ) -> Result<R, V16Error> {
        self.tx(|book| {
            let mut market = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
            let mut account = PortfolioV16ViewMut::new(&mut book.accounts[account]);
            f(&mut market, &mut account)
        })
    }

    fn with_pair<R>(
        &mut self,
        first: usize,
        second: usize,
        f: impl FnOnce(
            &mut MarketGroupV16ViewMut<'_, u64>,
            &mut PortfolioV16ViewMut<'_>,
            &mut PortfolioV16ViewMut<'_>,
        ) -> Result<R, V16Error>,
    ) -> Result<R, V16Error> {
        assert_ne!(first, second);
        self.tx(|book| {
            let mut market = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
            let (low, high) = (first.min(second), first.max(second));
            let (left, right) = book.accounts.split_at_mut(high);
            let (low_account, high_account) = (&mut left[low], &mut right[0]);
            let (a, b) = if first < second {
                (low_account, high_account)
            } else {
                (high_account, low_account)
            };
            f(
                &mut market,
                &mut PortfolioV16ViewMut::new(a),
                &mut PortfolioV16ViewMut::new(b),
            )
        })
    }

    fn market<R>(
        &mut self,
        f: impl FnOnce(&mut MarketGroupV16ViewMut<'_, u64>) -> Result<R, V16Error>,
    ) -> Result<R, V16Error> {
        self.tx(|book| {
            f(&mut MarketGroupV16ViewMut::new(
                &mut book.header,
                &mut book.markets,
            ))
        })
    }

    fn deposit(&mut self, account: usize, amount: u128) {
        self.with(account, |m, a| m.deposit_not_atomic(a, amount))
            .unwrap();
        self.deposited += amount;
    }

    /// `long` buys `q` from `short` at the current mark.
    fn trade(&mut self, long: usize, short: usize, q: u128) -> Result<(), V16Error> {
        let exec_price = self.price;
        self.with_pair(long, short, |m, a, b| {
            m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
                a,
                b,
                TradeRequestV16 {
                    asset_index: 0,
                    size_q: q as i128,
                    exec_price,
                    fee_bps: 0,
                },
                true,
            )
            .map(|_| ())
        })
    }

    /// Moves the oracle target and the mark down by 5% in one slot.
    fn mark_down_5pct(&mut self) {
        let price = self.price - self.price * 500 / 10_000;
        let slot = self.slot + 1;
        self.market(|m| {
            m.set_asset_raw_oracle_target_not_atomic(0, price)?;
            m.accrue_asset_to_not_atomic(0, slot, price, 0, true)
                .map(|_| ())
        })
        .unwrap();
        self.slot = slot;
        self.price = price;
    }

    fn force_recovery(&mut self) {
        let slot = self.slot;
        self.market(|m| m.force_asset_recovery_not_atomic(0, slot))
            .unwrap();
        assert_eq!(self.asset().lifecycle, AssetLifecycleV16::Recovery);
    }

    /// Wrapper tag 64 (`ForceCloseAbandonedAsset`): the permissionless Recovery pair close.
    fn recovery_pair_close(&mut self, a: usize, b: usize) -> Result<u128, V16Error> {
        self.with_pair(a, b, |m, a, b| {
            m.force_close_recovery_pair_not_atomic(a, b, 0, u128::MAX)
        })
    }

    fn crank(&mut self, account: usize) -> Result<(), V16Error> {
        self.with(account, |m, a| {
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
    }

    fn finalize(&mut self, side: SideV16) -> Result<(), V16Error> {
        self.market(|m| m.finalize_side_reset_not_atomic(0, side))
    }

    fn asset(&self) -> AssetStateV16 {
        self.markets[0].engine.asset.try_to_runtime().unwrap()
    }

    fn leg(&self, account: usize) -> PortfolioLegV16 {
        self.accounts[account].legs[0].try_to_runtime().unwrap()
    }

    fn has_leg(&self, account: usize) -> bool {
        self.leg(account).active
    }

    fn raw(&self, account: usize) -> u128 {
        let leg = self.leg(account);
        if leg.active {
            leg.basis_pos_q.unsigned_abs()
        } else {
            0
        }
    }

    /// The leg's effective quantity as the engine sees it: `ceil(raw * A_side / a_basis)`
    /// for a current-epoch leg, 0 for a prior-reset obligation.
    fn effective(&self, account: usize) -> u128 {
        let leg = self.leg(account);
        if !leg.active {
            return 0;
        }
        let asset = self.asset();
        let (a_side, epoch) = match leg.side {
            SideV16::Long => (asset.a_long, asset.epoch_long),
            SideV16::Short => (asset.a_short, asset.epoch_short),
        };
        if leg.epoch_snap != epoch {
            return 0;
        }
        (leg.basis_pos_q.unsigned_abs() * a_side).div_ceil(leg.a_basis)
    }

    fn side_mode(&self, side: SideV16) -> SideModeV16 {
        let asset = self.asset();
        match side {
            SideV16::Long => asset.mode_long,
            SideV16::Short => asset.mode_short,
        }
    }

    /// Vault and capital aggregates stay coherent: nothing was withdrawn, so the vault
    /// still holds every deposit, `c_tot` is the sum of account capital, and the market and
    /// every account pass their validators.
    #[track_caller]
    fn assert_conservation(&mut self, label: &str) {
        assert_eq!(
            self.header.vault.get(),
            self.deposited,
            "{label}: vault == deposits"
        );
        let caps: u128 = self.accounts.iter().map(|a| a.capital.get()).sum();
        assert_eq!(
            self.header.c_tot.get(),
            caps,
            "{label}: c_tot == sum of account capital"
        );
        let market = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        market
            .validate_shape()
            .unwrap_or_else(|e| panic!("{label}: validate_shape {e:?}"));
        for (i, account) in self.accounts.iter_mut().enumerate() {
            PortfolioV16ViewMut::new(account)
                .validate_with_market(&market.as_view())
                .unwrap_or_else(|e| panic!("{label}: account {i} validate {e:?}"));
        }
    }

    /// T2 at system level: while a side still holds effective OI, every current-epoch leg on
    /// it has effective quantity in `1..=oi_side` (no dead leg, no leg above its side).
    #[track_caller]
    fn assert_no_zero_effective_leg(&self, label: &str) {
        let asset = self.asset();
        for i in 0..self.accounts.len() {
            let leg = self.leg(i);
            if !leg.active {
                continue;
            }
            let (oi, epoch) = match leg.side {
                SideV16::Long => (asset.oi_eff_long_q, asset.epoch_long),
                SideV16::Short => (asset.oi_eff_short_q, asset.epoch_short),
            };
            if oi == 0 || leg.epoch_snap != epoch {
                continue;
            }
            let eff = self.effective(i);
            assert!(
                (1..=oi).contains(&eff),
                "{label}: account {i} {:?} raw {} eff {eff} with side oi {oi}",
                leg.side,
                leg.basis_pos_q.unsigned_abs()
            );
        }
    }
}

/// Builds the S10 state with real calls: shorts hold `short_raws`, the long side is a
/// survivor long with `oi_after` and a bankrupt long with `sum - oi_after`. A 15% fall
/// makes the bankrupt long's loss exceed its 10% margin; its liquidation closes it with no
/// counterparty, so the short side is ADL'd from `sum` to `oi_after` effective OI while
/// every short keeps its raw basis. The asset is then forced to Recovery.
fn haircut_recovery_book(short_raws: &[u128], oi_after: u128) -> Book {
    let raw_short: u128 = short_raws.iter().sum();
    assert!(oi_after >= 1 && oi_after < raw_short);
    let bankrupt_raw = raw_short - oi_after;
    let mut book = Book::new(FIRST_SHORT + short_raws.len());
    book.deposit(SURVIVOR_LONG, RICH);
    // exactly the 10% initial margin of its notional (1_000 quote atoms per atom)
    book.deposit(BANKRUPT_LONG, bankrupt_raw * 100);
    for i in 0..short_raws.len() {
        book.deposit(FIRST_SHORT + i, RICH);
    }
    // Fill the shorts from the bankrupt long first, then the survivor.
    let mut longs = vec![(BANKRUPT_LONG, bankrupt_raw), (SURVIVOR_LONG, oi_after)];
    for (i, &raw) in short_raws.iter().enumerate() {
        let mut left = raw;
        while left != 0 {
            let (long, ref mut avail) = longs[0];
            let q = left.min(*avail);
            book.trade(long, FIRST_SHORT + i, q)
                .unwrap_or_else(|e| panic!("open {q} long {long} vs short {i}: {e:?}"));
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
    let liquidation = book
        .with(BANKRUPT_LONG, |m, a| {
            m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: 0 })
        })
        .expect("the bankrupt long is liquidatable");
    assert_eq!(liquidation.closed_q, bankrupt_raw, "full close: {liquidation:?}");
    assert!(!book.has_leg(BANKRUPT_LONG));
    let asset = book.asset();
    assert_eq!(asset.oi_eff_long_q, oi_after);
    assert_eq!(asset.oi_eff_short_q, oi_after, "shorts ADL'd to the long side");
    assert_eq!(asset.raw_basis_sum_short_q, raw_short, "short raw basis untouched");
    for (i, &raw) in short_raws.iter().enumerate() {
        assert_eq!(book.raw(FIRST_SHORT + i), raw);
    }
    assert_eq!(asset.a_short, (ADL_ONE * oi_after / raw_short).max(1));
    book.force_recovery();
    book.assert_no_zero_effective_leg("after haircut");
    book.assert_conservation("after haircut");
    book
}

/// Loops tag 64 (survivor long vs the next short that still holds a leg) until the asset is
/// flat, then cranks whatever is left and finalizes both sides. Returns the landed closes.
/// Fails (with the trace so far) on any refusal, on more than `legs + 1` calls, or on a
/// state the loop cannot advance.
fn drain_by_pair_close(book: &mut Book, shorts: usize) -> Vec<(usize, u128)> {
    let legs = shorts + 1;
    let mut trace: Vec<(usize, u128)> = Vec::new();
    loop {
        book.assert_no_zero_effective_leg(&format!("before call {}", trace.len()));
        let short = (FIRST_SHORT..FIRST_SHORT + shorts).find(|&s| book.has_leg(s));
        if !book.has_leg(SURVIVOR_LONG) || short.is_none() {
            break;
        }
        let short = short.unwrap();
        assert!(
            trace.len() < legs + 1,
            "S10 analogue: more than legs+1 = {} tag-64 calls; trace {trace:?}; asset {:?}",
            legs + 1,
            book.asset()
        );
        let eff_before = (book.effective(SURVIVOR_LONG), book.effective(short));
        // The wrapper's tag 64 reverts `BStale` while an account has not yet settled the
        // side's social-loss (B) index and is retried after a plain permissionless crank
        // (tag 5) makes it current (percolator-prog v16_program.rs, tag 64 handler).
        let mut result = book.recovery_pair_close(SURVIVOR_LONG, short);
        if result == Err(V16Error::BStale) {
            for account in [SURVIVOR_LONG, short] {
                book.crank(account).unwrap_or_else(|e| {
                    panic!("crank {account} before tag 64: {e:?}; trace {trace:?}")
                });
            }
            result = book.recovery_pair_close(SURVIVOR_LONG, short);
        }
        match result {
            Ok(q) => {
                assert!(q >= 1);
                assert_eq!(q, eff_before.0.min(eff_before.1), "clamp to the pair");
                trace.push((short, q));
            }
            Err(e) => panic!(
                "S10 analogue FINDING: tag 64 refused long vs short {short} \
                 (eff {eff_before:?}) with {e:?}; trace {trace:?}; asset {:?}",
                book.asset()
            ),
        }
        book.assert_conservation(&format!("after call {}", trace.len()));
    }
    let asset = book.asset();
    assert_eq!(
        (asset.oi_eff_long_q, asset.oi_eff_short_q),
        (0, 0),
        "no OI left behind; trace {trace:?}; asset {asset:?}"
    );
    // Residue legs (rounded-up sizes summing above the side OI) own nothing once their side
    // is exhausted: the crank clears them, then the side reset finalizes.
    for i in 0..book.accounts.len() {
        for _ in 0..4 {
            if !book.has_leg(i) {
                break;
            }
            book.crank(i)
                .unwrap_or_else(|e| panic!("crank residue leg of {i}: {e:?}; trace {trace:?}"));
        }
        assert!(!book.has_leg(i), "account {i} still holds a leg; trace {trace:?}");
    }
    trace
}

#[track_caller]
fn assert_terminal(book: &mut Book, label: &str) {
    let asset = book.asset();
    assert_eq!(
        (
            asset.oi_eff_long_q,
            asset.oi_eff_short_q,
            asset.raw_basis_sum_long_q,
            asset.raw_basis_sum_short_q,
            asset.stored_pos_count_long,
            asset.stored_pos_count_short,
            asset.pending_obligation_count_long,
            asset.pending_obligation_count_short,
        ),
        (0, 0, 0, 0, 0, 0, 0, 0),
        "{label}: (oi L, oi S, raw L, raw S, stored L, stored S, pending L, pending S)"
    );
    for side in [SideV16::Long, SideV16::Short] {
        if book.side_mode(side) == SideModeV16::ResetPending {
            // The crank finalizes reset sides on its own; run it once from a flat account.
            let _ = book.crank(SURVIVOR_LONG);
        }
        book.finalize(side)
            .unwrap_or_else(|e| panic!("{label}: finalize {side:?}: {e:?}"));
        assert_eq!(book.side_mode(side), SideModeV16::Normal, "{label}: {side:?}");
    }
    book.assert_conservation(label);
}

/// The upstream S10 state: shorts raw 2_997 + 3 at OI 1_000 (A = 1e15/3).
/// Ours: eff(2_997) = 999, eff(3) = 1 (upstream 1ec11db: 998 and 0, a dead leg).
/// Two tag-64 calls (999 then 1) empty the asset; the haircut short side resets and both
/// sides finalize to Normal.
#[test]
fn s10_analogue_recovery_pair_close_3_to_1_haircut_terminates() {
    let mut book = haircut_recovery_book(&[2_997, 3], 1_000);
    assert_eq!(book.asset().a_short, 333_333_333_333_333);
    assert_eq!(book.effective(FIRST_SHORT), 999);
    assert_eq!(book.effective(FIRST_SHORT + 1), 1, "upstream 1ec11db had 0 here");
    assert_eq!(book.effective(SURVIVOR_LONG), 1_000);

    let trace = drain_by_pair_close(&mut book, 2);
    assert_eq!(trace, vec![(FIRST_SHORT, 999), (FIRST_SHORT + 1, 1)]);
    assert_eq!(
        (book.side_mode(SideV16::Long), book.side_mode(SideV16::Short)),
        (SideModeV16::Normal, SideModeV16::ResetPending),
        "the haircut short side (A < ADL_ONE) begins its reset at OI 0; the long side was \
         never haircut (unit A) and simply empties in Normal"
    );
    assert_terminal(&mut book, "3:1");
}

/// Same haircut, splits [2_000, 1_000] and [2_998, 2] (plus a 1+1 at OI 1 residue case):
/// at most legs+1 calls, nothing left.
#[test]
fn s10_analogue_recovery_pair_close_other_splits_terminate() {
    for (split, expected) in [
        ([2_000u128, 1_000u128], vec![(FIRST_SHORT, 667), (FIRST_SHORT + 1, 333)]),
        ([2_998, 2], vec![(FIRST_SHORT, 1_000)]),
        // eff 1 + 1 > oi 1: the second short is residue once the side is exhausted; it owns
        // nothing, the side resets and the crank clears it (R1 in PLAN-delta-a29033c §3).
        ([1, 1], vec![(FIRST_SHORT, 1)]),
    ] {
        let label = format!("{split:?}");
        let oi = if split == [1, 1] { 1 } else { 1_000 };
        let mut book = haircut_recovery_book(&split, oi);
        let trace = drain_by_pair_close(&mut book, 2);
        assert!(trace.len() <= 3, "{label}: {trace:?}");
        assert_eq!(trace, expected, "{label}");
        assert_terminal(&mut book, &label);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    /// 2-4 short legs, side raw <= 10_000, any OI in 1..raw after the haircut:
    /// <= legs + 1 tag-64 calls empty the asset, no leg is ever at effective 0 while its
    /// side has OI, and both sides then reset and finalize.
    #[test]
    fn s10_analogue_recovery_pair_close_short_legs_terminate(
        raws in prop::collection::vec(1u128..=5_000, 2..=4)
            .prop_filter("side raw <= 10_000", |r| r.iter().sum::<u128>() <= 10_000),
        oi_frac in 0.0f64..1.0,
    ) {
        let raw: u128 = raws.iter().sum();
        let oi = 1 + ((raw - 1) as f64 * oi_frac) as u128;
        let oi = oi.min(raw - 1);
        let label = format!("raws {raws:?} oi {oi}");
        let mut book = haircut_recovery_book(&raws, oi);
        let trace = drain_by_pair_close(&mut book, raws.len());
        prop_assert!(trace.len() <= raws.len() + 2, "{}: {:?}", label, trace);
        prop_assert_eq!(trace.iter().map(|t| t.1).sum::<u128>(), oi, "{}", label);
        assert_terminal(&mut book, &label);
    }
}
