//! sync d5d3ee7 K3'' (Khubair decision 4, 6 Dec 2026): permissionless single-leg Recovery close at
//! the frozen mark, copied from Toly's percolator-lean d5d3ee75 Op 13 in WINDDOWN
//! (`handleClearDeadLeg` Program.lean:1918-1960, `closeSingleLegSide` :1899-1916):
//! after the exit window anyone closes ONE open leg at the frozen mark, with no counterparty
//! and no owner signature. The leg is settled like any settlement (`settleAndRefreshLeg` :666-694):
//! a gain is credited and KEPT as a claim (`creditSatGain` :679, `freeLegIfEmpty` :395), a loss is
//! paid by the leg's owner. Only the leg's own side loses OI; the opposite side is untouched.
//!
//! Engine entry: `close_recovery_leg_at_mark_not_atomic` (wrapper tag 130). Fixture copied from
//! `tests/s10_analogue_recovery_pair_close.rs` (every call is a public `*_not_atomic` call; a failed
//! call is rolled back, as the wrapper's transaction would be).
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
            // a zero-basis leg is a retained pending obligation (owns no OI by definition)
            if oi == 0 || leg.epoch_snap != epoch || leg.basis_pos_q == 0 {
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
    assert_eq!(
        liquidation.closed_q, bankrupt_raw,
        "full close: {liquidation:?}"
    );
    assert!(!book.has_leg(BANKRUPT_LONG));
    let asset = book.asset();
    assert_eq!(asset.oi_eff_long_q, oi_after);
    assert_eq!(
        asset.oi_eff_short_q, oi_after,
        "shorts ADL'd to the long side"
    );
    assert_eq!(
        asset.raw_basis_sum_short_q, raw_short,
        "short raw basis untouched"
    );
    for (i, &raw) in short_raws.iter().enumerate() {
        assert_eq!(book.raw(FIRST_SHORT + i), raw);
    }
    assert_eq!(asset.a_short, (ADL_ONE * oi_after / raw_short).max(1));
    book.force_recovery();
    book.assert_no_zero_effective_leg("after haircut");
    book.assert_conservation("after haircut");
    book
}

// ------------------------------------------------------------------------------------------
// K3'' helpers
// ------------------------------------------------------------------------------------------

const LONG: usize = 0;
const SHORT: usize = 1;

impl Book {
    /// Moves the oracle target and the mark up by 5% in one slot.
    fn mark_up_5pct(&mut self) {
        let price = self.price + self.price * 500 / 10_000;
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

    /// Wrapper tag 130 (`CloseRecoveryLegAtMark`): permissionless single-leg close.
    fn close_leg(
        &mut self,
        account: usize,
    ) -> Result<percolator::RecoveryLegCloseOutcomeV16, V16Error> {
        self.with(account, |m, a| {
            m.close_recovery_leg_at_mark_not_atomic(a, 0)
        })
    }

    /// Same, retried once after a permissionless crank when the account is B-stale (as the
    /// wrapper documents for tag 64).
    fn close_leg_cranked(
        &mut self,
        account: usize,
    ) -> Result<percolator::RecoveryLegCloseOutcomeV16, V16Error> {
        let r = self.close_leg(account);
        if r == Err(V16Error::BStale) || r == Err(V16Error::Stale) {
            let _ = self.crank(account);
            return self.close_leg(account);
        }
        r
    }

    /// Wrapper tag 43 (owner-signed forfeit).
    fn owner_forfeit(
        &mut self,
        account: usize,
    ) -> Result<percolator::DeadLegForfeitOutcomeV16, V16Error> {
        self.with(account, |m, a| {
            m.forfeit_recovery_leg_not_atomic(a, 0, u64::MAX as u128)
        })
    }

    fn withdraw(&mut self, account: usize, amount: u128) -> Result<(), V16Error> {
        let r = self.with(account, |m, a| m.withdraw_not_atomic(a, amount));
        if r.is_ok() {
            self.deposited -= amount;
        }
        r
    }

    fn capital(&self, account: usize) -> u128 {
        self.accounts[account].capital.get()
    }

    fn pnl(&self, account: usize) -> i128 {
        self.accounts[account].pnl.get()
    }

    /// capital + pnl: what the account owns (positive pnl is a claim).
    fn equity(&self, account: usize) -> i128 {
        self.capital(account) as i128 + self.pnl(account)
    }

    fn snapshot(
        &self,
    ) -> (
        MarketGroupV16HeaderAccount,
        Vec<Market<u64>>,
        Vec<PortfolioAccountV16Account>,
    ) {
        (self.header, self.markets.clone(), self.accounts.clone())
    }
}

/// L long `q` vs S short `q` at PRICE, both rich; the mark then moves 5% (up if `up`) and the
/// asset is forced into Recovery (mark frozen).
fn pair_book(q: u128, up: bool) -> Book {
    let mut book = Book::new(2);
    book.deposit(LONG, RICH);
    book.deposit(SHORT, RICH);
    book.trade(LONG, SHORT, q).expect("open pair");
    if up {
        book.mark_up_5pct();
    } else {
        book.mark_down_5pct();
    }
    book.force_recovery();
    book.assert_conservation("pair book");
    book
}

#[track_caller]
fn assert_terminal_and_finalize(book: &mut Book, label: &str) {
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
            for i in 0..book.accounts.len() {
                let _ = book.crank(i);
            }
        }
        book.finalize(side)
            .unwrap_or_else(|e| panic!("{label}: finalize {side:?}: {e:?}"));
        assert_eq!(
            book.side_mode(side),
            SideModeV16::Normal,
            "{label}: {side:?}"
        );
    }
    book.assert_conservation(label);
}

// ------------------------------------------------------------------------------------------
// Tests
// ------------------------------------------------------------------------------------------

/// The #815 state at engine level: S's owner used tag 43 while L still held its leg, so S's
/// leg is RETAINED as a pending obligation (oi_short 0, pending_short 1). L's owner is absent.
/// The pair close cannot land (NonProgress). The single-leg close of L lands with no L
/// signature: oi_long -> 0, L keeps its gain, S's obligation then clears by crank, both sides
/// finalize and S withdraws everything it owns.
#[test]
fn k3_one_sided_residue_single_leg_close_unblocks_exit() {
    for up in [true, false] {
        let label = format!("up={up}");
        let mut book = pair_book(1_000, up);
        let mut r = book.owner_forfeit(SHORT);
        if r.is_err() {
            book.crank(SHORT).unwrap();
            r = book.owner_forfeit(SHORT);
        }
        let out = r.unwrap_or_else(|e| panic!("{label}: S owner forfeit {e:?}"));
        assert!(!out.detached, "{label}: S retained as obligation: {out:?}");
        let a = book.asset();
        assert_eq!(
            (a.oi_eff_short_q, a.pending_obligation_count_short),
            (0, 1),
            "{label}"
        );
        assert_eq!(a.oi_eff_long_q, 1_000, "{label}");
        assert_eq!(
            book.with_pair(LONG, SHORT, |m, a, b| m
                .force_close_recovery_pair_not_atomic(a, b, 0, u128::MAX)),
            Err(V16Error::NonProgress),
            "{label}: tag 64 cannot land on a one-sided residue"
        );
        let eq_l = book.equity(LONG);
        let out = book
            .close_leg_cranked(LONG)
            .unwrap_or_else(|e| panic!("{label}: single-leg close of L {e:?}"));
        assert!(out.position_closed, "{label}: {out:?}");
        assert!(!book.has_leg(LONG), "{label}: L detached");
        let a = book.asset();
        assert_eq!((a.oi_eff_long_q, a.raw_basis_sum_long_q), (0, 0), "{label}");
        // L's own result at the frozen mark: a gain is kept as a claim, a loss is paid.
        if up {
            assert!(
                book.equity(LONG) >= eq_l,
                "{label}: L gain kept {} -> {}",
                eq_l,
                book.equity(LONG)
            );
        } else {
            assert!(book.equity(LONG) <= eq_l, "{label}: L loss paid");
        }
        book.assert_conservation(&format!("{label} after L close"));
        // S's obligation clears with a permissionless crank, then the sides finalize.
        for _ in 0..4 {
            if !book.has_leg(SHORT) {
                break;
            }
            book.crank(SHORT)
                .unwrap_or_else(|e| panic!("{label}: crank S {e:?}"));
        }
        assert!(!book.has_leg(SHORT), "{label}: S obligation cleared");
        assert_terminal_and_finalize(&mut book, &label);
        let cap_s = book.capital(SHORT);
        assert!(cap_s > 0);
        book.withdraw(SHORT, cap_s)
            .unwrap_or_else(|e| panic!("{label}: S withdraws all {cap_s}: {e:?}"));
        book.assert_conservation(&format!("{label} after S withdraw"));
    }
}

/// A single-leg close with the opposite side still open: only the closed leg's side loses OI
/// (Toly `closeSingleLegSide` touches one side). Then the other leg closes the same way and the
/// asset empties in exactly two calls. Gains are kept, losses are paid by their owner only:
/// total equity (capital + pnl) of the two accounts is conserved up to rounding, the vault is
/// untouched, and no positive PnL is forfeited.
#[test]
fn k3_single_leg_close_touches_one_side_and_keeps_gains() {
    for (up, first) in [(true, LONG), (true, SHORT), (false, LONG), (false, SHORT)] {
        let label = format!("up={up} first={first}");
        let mut book = pair_book(1_000, up);
        let second = 1 - first;
        let total_before = book.equity(LONG) + book.equity(SHORT);
        let ins_before = book.header.insurance.get();
        let out = book
            .close_leg_cranked(first)
            .unwrap_or_else(|e| panic!("{label}: close first {e:?}"));
        // The opposite side still holds a real leg, so the closed leg is RETAINED as a
        // zero-basis pending obligation (it keeps its Recovery loss weight until that side
        // empties); its position is gone either way.
        assert!(out.position_closed && !out.detached, "{label}: {out:?}");
        assert_eq!(book.raw(first), 0, "{label}: no basis left");
        let a = book.asset();
        let (closed_oi, other_oi) = if first == LONG {
            (a.oi_eff_long_q, a.oi_eff_short_q)
        } else {
            (a.oi_eff_short_q, a.oi_eff_long_q)
        };
        assert_eq!(closed_oi, 0, "{label}: closed side OI");
        assert_eq!(other_oi, 1_000, "{label}: opposite side untouched");
        assert!(book.has_leg(second), "{label}: opposite leg untouched");
        book.assert_conservation(&format!("{label} after first"));
        let out = book
            .close_leg_cranked(second)
            .unwrap_or_else(|e| panic!("{label}: close second {e:?}"));
        assert!(out.position_closed, "{label}: {out:?}");
        for i in [LONG, SHORT] {
            for _ in 0..4 {
                if !book.has_leg(i) {
                    break;
                }
                book.crank(i).unwrap();
            }
            assert!(!book.has_leg(i), "{label}: {i} detached");
        }
        assert_terminal_and_finalize(&mut book, &label);
        let total_after = book.equity(LONG) + book.equity(SHORT);
        assert_eq!(
            book.header.insurance.get(),
            ins_before,
            "{label}: insurance untouched (solvent)"
        );
        assert!(
            (total_before - total_after).abs() <= 2,
            "{label}: equity conserved within rounding: {total_before} -> {total_after}"
        );
        let winner = if up { LONG } else { SHORT };
        let loser = 1 - winner;
        assert!(
            book.equity(winner) > RICH as i128,
            "{label}: winner keeps its gain"
        );
        assert!(book.equity(loser) < RICH as i128, "{label}: loser paid");
    }
}

/// The close keeps the gain that the owner forfeit drops: from the same state, the winner's
/// equity after the close is strictly above its equity after a tag-43 forfeit.
#[test]
fn k3_close_keeps_positive_pnl_that_forfeit_drops() {
    let base = pair_book(1_000, true);
    let mut by_close = Book {
        header: base.header,
        markets: base.markets.clone(),
        accounts: base.accounts.clone(),
        slot: base.slot,
        price: base.price,
        deposited: base.deposited,
    };
    let mut by_forfeit = Book {
        header: base.header,
        markets: base.markets.clone(),
        accounts: base.accounts.clone(),
        slot: base.slot,
        price: base.price,
        deposited: base.deposited,
    };
    let c = by_close.close_leg_cranked(LONG).expect("close");
    let mut f = by_forfeit.owner_forfeit(LONG);
    if f.is_err() {
        by_forfeit.crank(LONG).unwrap();
        f = by_forfeit.owner_forfeit(LONG);
    }
    let f = f.expect("forfeit");
    assert!(
        f.positive_pnl_forfeited > 0,
        "forfeit drops the gain: {f:?}"
    );
    assert_eq!(
        c.kf_net_settled > 0 || by_close.pnl(LONG) > 0 || by_close.capital(LONG) > RICH,
        true,
        "{c:?}"
    );
    assert!(
        by_close.equity(LONG) > by_forfeit.equity(LONG),
        "close keeps {} vs forfeit {}",
        by_close.equity(LONG),
        by_forfeit.equity(LONG)
    );
    by_close.assert_conservation("close");
}

/// Refusals write nothing: an Active asset (LockActive), an account with no leg on the asset
/// (InvalidLeg), and a retained obligation leg (basis 0 -> InvalidLeg, Toly `invalidSide`).
#[test]
fn k3_close_refusals_write_nothing() {
    // Active asset: no Recovery.
    let mut book = Book::new(3);
    book.deposit(LONG, RICH);
    book.deposit(SHORT, RICH);
    book.trade(LONG, SHORT, 1_000).unwrap();
    let before = book.snapshot();
    let r = {
        let mut m = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
        m.close_recovery_leg_at_mark_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut book.accounts[LONG]),
            0,
        )
    };
    assert_eq!(r.map(|_| ()), Err(V16Error::LockActive), "Active asset");
    assert_eq!(book.snapshot(), before, "Active: nothing written");

    // Recovery, but account 2 has no leg.
    book.force_recovery();
    let before = book.snapshot();
    let r = {
        let mut m = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
        m.close_recovery_leg_at_mark_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut book.accounts[2]),
            0,
        )
    };
    assert_eq!(r.map(|_| ()), Err(V16Error::InvalidLeg), "no leg");
    assert_eq!(book.snapshot(), before, "no leg: nothing written");

    // Retained obligation leg (S forfeited while L still stored).
    let mut book = pair_book(1_000, true);
    if book.owner_forfeit(SHORT).is_err() {
        book.crank(SHORT).unwrap();
        book.owner_forfeit(SHORT).unwrap();
    }
    assert!(book.has_leg(SHORT) && book.raw(SHORT) == 0);
    let before = book.snapshot();
    let r = {
        let mut m = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
        m.close_recovery_leg_at_mark_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut book.accounts[SHORT]),
            0,
        )
    };
    assert_eq!(r.map(|_| ()), Err(V16Error::InvalidLeg), "obligation leg");
    assert_eq!(book.snapshot(), before, "obligation leg: nothing written");
}

/// F2 + S10 analogue: after an uneven ADL haircut, closing the legs ONE AT A TIME (no pair)
/// empties the asset in exactly `legs` calls, every call removes only the closed leg's side
/// OI, and `risk_epoch` moves whenever the closed side's A index moved while other raw basis
/// stayed on that side (F2: certificates issued at the old A are no longer current).
static F2_CASES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn drain_by_single_leg_close(book: &mut Book, shorts: usize, label: &str) {
    let order: Vec<usize> = (FIRST_SHORT..FIRST_SHORT + shorts)
        .chain(std::iter::once(SURVIVOR_LONG))
        .collect();
    for (n, &i) in order.iter().enumerate() {
        assert!(book.has_leg(i), "{label}: leg {i} present");
        let before = book.asset();
        let epoch_before = book.header.risk_epoch.get();
        let side = book.leg(i).side;
        let eff = book.effective(i);
        let out = book.close_leg_cranked(i).unwrap_or_else(|e| {
            panic!(
                "{label}: close {i} (call {n}) {e:?}; asset {:?}",
                book.asset()
            )
        });
        assert!(out.position_closed, "{label}: {out:?}");
        let after = book.asset();
        let (oi_b, oi_a, other_b, other_a, a_b, a_a, raw_left) = match side {
            SideV16::Long => (
                before.oi_eff_long_q,
                after.oi_eff_long_q,
                before.oi_eff_short_q,
                after.oi_eff_short_q,
                before.a_long,
                after.a_long,
                after.raw_basis_sum_long_q,
            ),
            SideV16::Short => (
                before.oi_eff_short_q,
                after.oi_eff_short_q,
                before.oi_eff_long_q,
                after.oi_eff_long_q,
                before.a_short,
                after.a_short,
                after.raw_basis_sum_short_q,
            ),
        };
        assert_eq!(
            oi_a,
            oi_b - eff.min(oi_b),
            "{label}: closed side loses min(eff, oi)"
        );
        assert_eq!(other_a, other_b, "{label}: opposite side OI untouched");
        if a_a != a_b && raw_left != 0 {
            F2_CASES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            assert!(
                book.header.risk_epoch.get() > epoch_before,
                "{label}: F2 risk_epoch must move when A moves under other raw basis"
            );
        }
        book.assert_no_zero_effective_leg(&format!("{label} after call {n}"));
        book.assert_conservation(&format!("{label} after call {n}"));
    }
    for i in 0..book.accounts.len() {
        for _ in 0..4 {
            if !book.has_leg(i) {
                break;
            }
            book.crank(i)
                .unwrap_or_else(|e| panic!("{label}: crank {i}: {e:?}"));
        }
        assert!(!book.has_leg(i), "{label}: account {i} still holds a leg");
    }
    assert_terminal_and_finalize(book, label);
}

#[test]
fn k3_haircut_asset_drains_by_single_leg_closes() {
    for (split, oi) in [
        (vec![2_997u128, 3], 1_000u128),
        (vec![2_000, 1_000], 1_000),
        (vec![1, 1], 1),
    ] {
        let label = format!("{split:?} oi {oi}");
        let mut book = haircut_recovery_book(&split, oi);
        drain_by_single_leg_close(&mut book, split.len(), &label);
    }
    // non-vacuity: at least one close moved A under other raw basis (the F2 case)
    assert!(
        F2_CASES.load(std::sync::atomic::Ordering::Relaxed) > 0,
        "F2 case never exercised"
    );
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    #[test]
    fn k3_haircut_asset_drains_by_single_leg_closes_prop(
        raws in prop::collection::vec(1u128..=5_000, 2..=4)
            .prop_filter("side raw <= 10_000", |r| r.iter().sum::<u128>() <= 10_000),
        oi_frac in 0.0f64..1.0,
    ) {
        let raw: u128 = raws.iter().sum();
        let oi = (1 + ((raw - 1) as f64 * oi_frac) as u128).min(raw - 1);
        let label = format!("raws {raws:?} oi {oi}");
        let mut book = haircut_recovery_book(&raws, oi);
        drain_by_single_leg_close(&mut book, raws.len(), &label);
    }
}

// ------------------------------------------------------------------------------------------
// Council round 1 (2026-12-07) follow-ups: the bad-debt waterfall through the close
// (ported from the Risk seat's scratch suite), the uncranked close, the engine-level lifecycle
// gate and the zero-basis guard.
// ------------------------------------------------------------------------------------------

impl Book {
    fn ins(&self) -> u128 {
        self.header.insurance.get()
    }
}

/// L long `q` with margin deposit `l_dep`, S rich short; three 5% falls (frozen loss
/// 142.625 quote atoms per position atom), asset -> Recovery. Optional insurance on the
/// SHORT domain (1), the domain a bankrupt long draws (D8).
fn bankrupt_book(q: u128, l_dep: u128, insurance: u128) -> Book {
    let mut book = Book::new(2);
    book.deposit(LONG, l_dep);
    book.deposit(SHORT, RICH);
    book.trade(LONG, SHORT, q).expect("open pair");
    if insurance != 0 {
        book.market(|m| m.deposit_domain_insurance_not_atomic(1, insurance))
            .unwrap();
        book.deposited += insurance;
    }
    for _ in 0..3 {
        book.mark_down_5pct();
    }
    book.force_recovery();
    book.assert_conservation("bankrupt book");
    book
}

/// Closes the (possibly bankrupt) long by tag-130 calls only, then the winner, and checks the
/// waterfall: principal = min(capital, loss), insurance next and capped, the rest booked once;
/// the winner's gain is haircut by at most the booked residual; the reported outcome matches
/// the measured capital/insurance moves; everyone can withdraw.
fn run_bankrupt(q: u128, l_dep: u128, insurance: u128, label: &str) {
    let mut book = bankrupt_book(q, l_dep, insurance);
    let ins0 = book.ins();
    let eq_s0 = book.equity(SHORT);
    let (mut calls, mut principal, mut ins_used, mut booked, mut expl, mut loss) =
        (0, 0u128, 0u128, 0u128, 0u128, 0u128);
    loop {
        calls += 1;
        assert!(calls <= 8, "{label}: no progress after 8 calls");
        let cap_before = book.capital(LONG);
        let ins_before = book.ins();
        let out = book.close_leg_cranked(LONG).unwrap_or_else(|e| {
            panic!("{label}: close call {calls}: {e:?} asset {:?}", book.asset())
        });
        // finding 9: the outcome reports what the call really took
        assert_eq!(
            out.principal_used,
            cap_before - book.capital(LONG),
            "{label}: principal_used == capital debit"
        );
        assert_eq!(out.insurance_used, ins_before - book.ins(), "{label}");
        principal += out.principal_used;
        ins_used += out.insurance_used;
        booked += out.residual_booked;
        expl += out.explicit_loss;
        loss += out.loss_settled;
        book.assert_conservation(&format!("{label} call {calls}"));
        if out.position_closed {
            break;
        }
        assert_eq!(book.header.mode, 0, "{label}: market committed to Recovery");
    }
    let frozen_loss = (q * 142_625).div_ceil(1000);
    assert!(
        loss + 1 >= frozen_loss && loss <= frozen_loss + 1,
        "{label}: loss_settled {loss} == frozen loss {frozen_loss}"
    );
    assert_eq!(principal, l_dep - book.capital(LONG), "{label}");
    assert_eq!(
        principal,
        l_dep.min(frozen_loss),
        "{label}: principal takes min(capital, loss)"
    );
    assert!(book.pnl(LONG) >= 0, "{label}: no negative pnl left on a closed account");
    assert_eq!(ins0 - book.ins(), ins_used, "{label}: insurance debit == reported");
    let shortfall = frozen_loss.saturating_sub(l_dep);
    assert_eq!(
        ins_used,
        shortfall.min(insurance),
        "{label}: insurance next, capped"
    );
    let sourced = principal + ins_used + booked + expl;
    assert!(
        sourced + 1 >= frozen_loss && sourced <= frozen_loss + 1,
        "{label}: loss sourced exactly once: {sourced} vs {frozen_loss}"
    );
    assert!(book.has_leg(SHORT));
    assert_eq!(book.asset().oi_eff_short_q, q, "{label}: short OI untouched");
    assert_eq!(book.asset().oi_eff_long_q, 0, "{label}: long OI gone");
    // the winner: its gain is a claim haircut only by the booked residual
    book.close_leg_cranked(SHORT)
        .unwrap_or_else(|e| panic!("{label}: close S {e:?}"));
    for i in [LONG, SHORT] {
        for _ in 0..4 {
            if !book.has_leg(i) {
                break;
            }
            book.crank(i).unwrap();
        }
    }
    assert_terminal_and_finalize(&mut book, label);
    let gain_s = book.equity(SHORT) - eq_s0;
    let gain = frozen_loss as i128;
    assert!(gain_s <= gain + 1, "{label}: winner never gets more than the gain");
    assert!(
        gain_s + (booked + expl) as i128 + 2 >= gain,
        "{label}: winner haircut <= booked residual"
    );
    let cap_s = book.capital(SHORT);
    book.withdraw(SHORT, cap_s)
        .unwrap_or_else(|e| panic!("{label}: S withdraw {cap_s}: {e:?}"));
    let cap_l = book.capital(LONG);
    if cap_l > 0 {
        book.withdraw(LONG, cap_l)
            .unwrap_or_else(|e| panic!("{label}: L withdraw {e:?}"));
    }
    book.assert_conservation(&format!("{label} after withdrawals"));
}

#[test]
fn k3_bankrupt_close_empty_insurance() {
    run_bankrupt(1_000, 100_000, 0, "bankrupt/ins0");
}

#[test]
fn k3_bankrupt_close_partial_insurance() {
    run_bankrupt(1_000, 100_000, 10_000, "bankrupt/ins10k");
}

#[test]
fn k3_bankrupt_close_full_insurance() {
    run_bankrupt(1_000, 100_000, 1_000_000, "bankrupt/insfull");
}

#[test]
fn k3_close_at_exact_zero_equity() {
    run_bankrupt(1_000, 142_625, 0, "zero-equity");
}

#[test]
fn k3_close_one_atom_short_of_zero_equity() {
    run_bankrupt(1_000, 142_624, 0, "minus1");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]
    /// Margin deposit around the bankruptcy line, insurance none / dust / partial / full.
    #[test]
    fn k3_bankrupt_close_prop(
        q in 1u128..=3_000,
        extra in 0u128..=60_000,
        ins in prop::sample::select(vec![0u128, 1, 7_777, 1_000_000_000]),
    ) {
        let l_dep = q * 100 + extra * q / 1000;
        run_bankrupt(q, l_dep, ins, &format!("prop q {q} dep {l_dep} ins {ins}"));
    }
}

/// Repeat-call safety: after a close a second call is refused and writes nothing; the gain
/// is credited once (q * 50 at the frozen +5% mark) and kept.
#[test]
fn k3_second_close_refused_no_double_credit() {
    let mut book = pair_book(1_000, true);
    let out = book.close_leg_cranked(LONG).unwrap();
    assert!(out.position_closed && out.kf_net_settled > 0, "{out:?}");
    assert_eq!(out.kf_net_settled, 50_000, "gain at the frozen mark = q * 50");
    let eq = book.equity(LONG);
    let snap = book.snapshot();
    let r = {
        let mut m = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
        m.close_recovery_leg_at_mark_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut book.accounts[LONG]),
            0,
        )
    };
    assert_eq!(r.map(|_| ()), Err(V16Error::InvalidLeg));
    assert_eq!(book.snapshot(), snap, "refused without rollback: nothing written");
    assert_eq!(book.equity(LONG), eq);
    assert!(book.pnl(LONG) >= 50_000, "gain kept as a pnl claim: {}", book.pnl(LONG));
}

/// Mutant M2 control (the close skips its own K/F settlement): a close with NO crank before it
/// lands and settles the leg's nonzero K/F itself, both directions.
#[test]
fn k3_uncranked_close_settles_nonzero_kf_itself() {
    for up in [true, false] {
        let mut book = pair_book(1_000, up);
        let cap0 = book.capital(LONG);
        let out = book
            .close_leg(LONG)
            .unwrap_or_else(|e| panic!("up={up}: uncranked close {e:?}"));
        assert!(out.position_closed, "up={up}: {out:?}");
        let want = if up { 50_000 } else { -50_000 };
        assert_eq!(out.kf_net_settled, want, "up={up}: the close settled K/F itself");
        if up {
            assert_eq!(book.pnl(LONG), 50_000, "gain kept");
            assert_eq!(out.principal_used, 0);
        } else {
            assert_eq!(out.loss_settled, 50_000, "up={up}: loss reported on the fast path");
            assert_eq!(out.principal_used, cap0 - book.capital(LONG));
            assert_eq!(cap0 - book.capital(LONG), 50_000, "loss paid from capital");
        }
        book.assert_conservation(&format!("uncranked up={up}"));
    }
}

/// A DrainOnly asset whose counterparty exposure is still live is refused at the ENGINE
/// (LockActive) with nothing written, without relying on rollback.
///
/// NOT a control for mutant M1 (the engine's `lifecycle != Recovery` gate in
/// `close_recovery_leg_at_mark_not_atomic` dropped): this state is ALSO refused, with the same
/// error, by the dead-leg classifier (`leg_is_dead_for_forfeit`) inside the shared exit body, so
/// it passes with or without that gate (council r2 finding 6 / J1). The only non-Recovery states
/// the classifier admits (zero-OI DrainOnly / Retired with a DrainOnly or ResetPending side, a
/// leg with basis but exhausted effective OI) are not reachable from this fixture. M1 is killed
/// by the `k3_m1_*` controls below (fffu); the wrapper's tag-130 handler also checks
/// `lifecycle == RECOVERY` before calling the engine.
#[test]
fn k3_drain_only_leg_with_live_counterparty_is_refused() {
    let mut book = Book::new(2);
    book.deposit(LONG, RICH);
    book.deposit(SHORT, RICH);
    book.trade(LONG, SHORT, 1_000).unwrap();
    book.market(|m| m.mark_asset_drain_only_not_atomic(0)).unwrap();
    assert_eq!(book.asset().lifecycle, AssetLifecycleV16::DrainOnly);
    for i in [LONG, SHORT] {
        let before = book.snapshot();
        let r = {
            let mut m = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
            m.close_recovery_leg_at_mark_not_atomic(
                &mut PortfolioV16ViewMut::new(&mut book.accounts[i]),
                0,
            )
        };
        assert_eq!(r.map(|_| ()), Err(V16Error::LockActive), "DrainOnly account {i}");
        assert_eq!(book.snapshot(), before, "DrainOnly: nothing written");
    }
}

/// Skeptic mutB control (zero-basis / prior-reset obligation guard dropped): a retained
/// obligation leg is refused InvalidLeg BEFORE any write, called without rollback, and it is
/// still refused after the opposite leg has gone.
#[test]
fn k3_zero_basis_obligation_guard_refuses_before_any_write() {
    for up in [true, false] {
        let mut book = pair_book(1_000, up);
        if book.owner_forfeit(SHORT).is_err() {
            book.crank(SHORT).unwrap();
            book.owner_forfeit(SHORT).unwrap();
        }
        assert!(book.has_leg(SHORT) && book.raw(SHORT) == 0, "up={up}: S retained");
        for stage in ["L open", "L closed"] {
            if stage == "L closed" {
                book.close_leg_cranked(LONG).unwrap();
            }
            if !book.has_leg(SHORT) {
                continue;
            }
            let before = book.snapshot();
            let r = {
                let mut m = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
                m.close_recovery_leg_at_mark_not_atomic(
                    &mut PortfolioV16ViewMut::new(&mut book.accounts[SHORT]),
                    0,
                )
            };
            assert_eq!(
                r.map(|_| ()),
                Err(V16Error::InvalidLeg),
                "up={up} {stage}: obligation leg"
            );
            assert_eq!(book.snapshot(), before, "up={up} {stage}: nothing written");
        }
    }
}

// ---- two-asset portfolio: the other asset's leg is untouched (D9 whole-portfolio capital) ----

struct TwoAssetBook {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accounts: Vec<PortfolioAccountV16Account>,
    slot: u64,
}

impl TwoAssetBook {
    fn new() -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(2, 2, 0, 10);
        cfg.initial_margin_bps = MARGIN_BPS;
        cfg.maintenance_margin_bps = MARGIN_BPS;
        cfg.max_price_move_bps_per_slot = 500;
        let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 2, 0).unwrap();
        let mut markets: Vec<Market<u64>> = (0..2u64)
            .map(|i| Market::new(i, EngineAssetSlotV16Account::default()))
            .collect();
        for i in 0..2 {
            header
                .activate_empty_asset_slot_not_atomic(
                    i as u32,
                    &mut markets[i].engine,
                    PRICE,
                    1 + 2 * i as u64,
                )
                .unwrap();
        }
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
        TwoAssetBook {
            header,
            markets,
            accounts,
            slot: 3,
        }
    }

    fn m(&mut self) -> MarketGroupV16ViewMut<'_, u64> {
        MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets)
    }

    fn asset(&self, i: usize) -> AssetStateV16 {
        self.markets[i].engine.asset.try_to_runtime().unwrap()
    }

    fn leg_on(&self, account: usize, asset_index: u16) -> Option<PortfolioLegV16> {
        self.accounts[account]
            .legs
            .iter()
            .map(|l| l.try_to_runtime().unwrap())
            .find(|l| l.active && l.asset_index == u32::from(asset_index))
    }
}

/// L holds legs on two assets and shares one capital pool. Asset 0 falls 15% and goes to
/// Recovery; asset 1 stays Active. Closing L's asset-0 leg moves nothing on asset 1 (state and
/// leg byte-identical), removes only asset 0's long OI, and draws exactly that leg's frozen
/// loss from the shared capital (D9: whole-portfolio capital, Toly: this leg's own MM).
#[test]
fn k3_two_asset_close_touches_only_the_recovery_asset() {
    let mut b = TwoAssetBook::new();
    {
        let (h, mk, ac) = (&mut b.header, &mut b.markets, &mut b.accounts);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        let (l, s) = ac.split_at_mut(1);
        let mut la = PortfolioV16ViewMut::new(&mut l[0]);
        let mut sa = PortfolioV16ViewMut::new(&mut s[0]);
        m.deposit_not_atomic(&mut la, 400_000).unwrap();
        m.deposit_not_atomic(&mut sa, RICH).unwrap();
        for asset_index in 0..2 {
            m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
                &mut la,
                &mut sa,
                TradeRequestV16 {
                    asset_index,
                    size_q: 1_000,
                    exec_price: PRICE,
                    fee_bps: 0,
                },
                true,
            )
            .unwrap();
        }
    }
    let mut price = PRICE;
    for _ in 0..3 {
        price -= price * 500 / 10_000;
        b.slot += 1;
        let slot = b.slot;
        let mut m = b.m();
        m.set_asset_raw_oracle_target_not_atomic(0, price).unwrap();
        m.accrue_asset_to_not_atomic(0, slot, price, 0, true).unwrap();
        m.accrue_asset_to_not_atomic(1, slot, PRICE, 0, true).unwrap();
    }
    let slot = b.slot;
    b.m().force_asset_recovery_not_atomic(0, slot).unwrap();
    let a1_before = b.asset(1);
    let a0_before = b.asset(0);
    let leg1_before = b.leg_on(0, 1).unwrap();
    let cap_before = b.accounts[0].capital.get();
    let vault_before = b.header.vault.get();
    let out = {
        let (h, mk, ac) = (&mut b.header, &mut b.markets, &mut b.accounts);
        let mut m = MarketGroupV16ViewMut::new(h, mk);
        m.close_recovery_leg_at_mark_not_atomic(&mut PortfolioV16ViewMut::new(&mut ac[0]), 0)
    }
    .expect("close the asset-0 leg");
    assert!(out.position_closed, "{out:?}");
    assert_eq!(b.asset(1), a1_before, "asset 1 state byte-identical");
    assert_eq!(b.leg_on(0, 1).unwrap(), leg1_before, "the asset-1 leg untouched");
    let a0 = b.asset(0);
    assert_eq!(a0.oi_eff_long_q, 0);
    assert_eq!(a0.oi_eff_short_q, a0_before.oi_eff_short_q, "opposite side untouched");
    assert_eq!(b.header.vault.get(), vault_before, "vault untouched");
    let cap_after = b.accounts[0].capital.get();
    assert_eq!(
        cap_before - cap_after,
        142_625,
        "D9: exactly the leg's frozen loss is drawn from the shared capital"
    );
    assert_eq!(out.principal_used, 142_625, "reported == measured");
    let caps: u128 = b.accounts.iter().map(|a| a.capital.get()).sum();
    assert_eq!(b.header.c_tot.get(), caps);
    b.m().validate_shape().unwrap();
}

/// The Recovery mark is frozen: an accrue at a different price does not move K.
#[test]
fn k3_recovery_mark_is_frozen() {
    let mut book = pair_book(1_000, true);
    let a0 = book.asset();
    let slot = book.slot + 1;
    let _ = book.market(|m| {
        m.set_asset_raw_oracle_target_not_atomic(0, PRICE / 2)?;
        m.accrue_asset_to_not_atomic(0, slot, PRICE / 2, 0, true)
            .map(|_| ())
    });
    let a1 = book.asset();
    assert_eq!(a1.k_long, a0.k_long, "K must not move on a Recovery asset");
    assert_eq!(a1.k_short, a0.k_short, "K must not move on a Recovery asset");
}

// ---- Kani fixtures: concrete pre-states for `tests/proofs_k3_single_leg_close_wired.rs` ----

/// Writes the pre-states the wired Kani harnesses load (`tests/fixtures/k3_kani/*.bin`): the
/// market header, the asset slot and the account to close, as raw Pod bytes. Each state is
/// built here with real public calls and NOT cranked, so the close settles the K/F itself.
/// Regenerate with `cargo test --release --test k3_recovery_single_leg_close -- --ignored
/// k3_write_kani_fixtures`; `k3_kani_fixtures_are_current` fails if a file is stale.
fn k3_kani_fixture_states() -> Vec<(&'static str, Book, usize)> {
    let mut out = Vec::new();
    for (name, up, forfeit_short, close) in [
        ("gain_one_sided", true, true, LONG),
        ("loss_one_sided", false, true, LONG),
        ("gain_opposite_open", false, false, SHORT),
    ] {
        let mut book = pair_book(1_000, up);
        if forfeit_short {
            if book.owner_forfeit(SHORT).is_err() {
                book.crank(SHORT).unwrap();
                book.owner_forfeit(SHORT).unwrap();
            }
        }
        // NOT cranked: the close must settle the leg's K/F itself.
        out.push((name, book, close));
    }
    out
}

fn k3_kani_fixture_bytes(book: &Book, close: usize) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(bytemuck::bytes_of(&book.header));
    assert_eq!(book.markets[0].wrapper, 0);
    v.extend_from_slice(bytemuck::bytes_of(&book.markets[0].engine));
    // The account in the Kani layout: under `cfg(kani)` `PORTFOLIO_SOURCE_DOMAIN_CAP` is 4, so
    // keep only the first 4 source-domain slots and require the rest to be empty (lossless).
    const KANI_SOURCE_DOMAIN_CAP: usize = 4;
    let acc = bytemuck::bytes_of(&book.accounts[close]);
    let off = core::mem::offset_of!(PortfolioAccountV16Account, source_domains);
    let dom = core::mem::size_of::<percolator::PortfolioSourceDomainV16Account>();
    let cap = book.accounts[close].source_domains.len();
    let keep_end = off + KANI_SOURCE_DOMAIN_CAP * dom;
    let arr_end = off + cap * dom;
    assert!(
        acc[keep_end..arr_end].iter().all(|b| *b == 0),
        "fixture uses more than {KANI_SOURCE_DOMAIN_CAP} source domains"
    );
    v.extend_from_slice(&acc[..keep_end]);
    v.extend_from_slice(&acc[arr_end..]);
    v
}

fn k3_kani_fixture_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/k3_kani")
        .join(format!("{name}.bin"))
}

#[test]
#[ignore]
fn k3_write_kani_fixtures() {
    for (name, book, close) in k3_kani_fixture_states() {
        let p = k3_kani_fixture_path(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, k3_kani_fixture_bytes(&book, close)).unwrap();
    }
}

/// The committed Kani fixtures are exactly what the current engine builds, and the
/// production close on each behaves as the wired harnesses assert (host replay).
#[test]
fn k3_kani_fixtures_are_current() {
    for (name, mut book, close) in k3_kani_fixture_states() {
        let want = k3_kani_fixture_bytes(&book, close);
        let got = std::fs::read(k3_kani_fixture_path(name))
            .unwrap_or_else(|e| panic!("{name}: fixture missing ({e}); run k3_write_kani_fixtures"));
        assert!(got == want, "{name}: fixture stale; run k3_write_kani_fixtures");
        let out = book.close_leg(close).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        eprintln!("{name}: {out:?} pnl {} cap {} asset oi L {} S {}", book.pnl(close), book.capital(close), book.asset().oi_eff_long_q, book.asset().oi_eff_short_q);
        assert!(out.position_closed, "{name}");
        assert_eq!(out.kf_net_settled.unsigned_abs(), 50_000, "{name}: the close settled K/F");
    }
}

// ---- council r2 veto (Risk, finding 11): loss provenance on the recovery-leg exit ----
//
// Tag 130 (and the owner's tag 43, same engine body) may charge THIS asset's insurance domain and
// B index only with the loss this leg's domain is on record as having realized: the attribution
// rule the liquidation body applies (`liquidation_residual_charge`, #299 / spec req 5 + 27: no
// invented attribution; the AMOUNT differs: a locked liquidation charges one step of capacity and
// never declares Recovery, this exit runs the full waterfall). A deficit realized on another asset, or by more than one loss domain, stays on
// the account (reduce-only) while other legs remain, and on the close that leaves the account
// flat is resolved as liquidation's `ResolveFlat` does (recorded live domain, else account-local
// write-off). Toly's Op 13 (`handleClearDeadLeg`) only settles the closed leg
// (`settleAndRefreshLeg`); it books nothing else. Fixture ported from the Risk seat's round-2
// scratch (`round-2/seats/risk/zz_risk_r2_scratch.rs`).

const PB_L: usize = 0; // long on asset 0 and on asset 1, thin capital
const PB_S0: usize = 1; // short asset 0 (the Recovery asset): a bystander to L's asset-1 loss
const PB_S1: usize = 2; // short asset 1: L's asset-1 counterparty
/// Insurance domain an asset-`a` LONG's bankruptcy draws (`(a, Short)`).
fn long_draw_domain(a: usize) -> usize {
    a * 2 + 1
}
/// Loss-provenance wire value for a loss realized by an asset-`a` LONG leg (`1 + (a, Long)`).
fn long_loss_record(a: usize) -> u32 {
    1 + (a as u32) * 2
}

struct ProvBook {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accounts: Vec<PortfolioAccountV16Account>,
    slot: u64,
    p: [u64; 2],
}

impl ProvBook {
    /// L longs 1_000 on both assets (capital `l_dep`) against S0 (asset 0) and S1 (asset 1).
    fn new(l_dep: u128, ins: [u128; 2]) -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(2, 2, 0, 10);
        cfg.initial_margin_bps = MARGIN_BPS;
        cfg.maintenance_margin_bps = MARGIN_BPS;
        cfg.max_price_move_bps_per_slot = 500;
        let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 2, 0).unwrap();
        let mut markets: Vec<Market<u64>> = (0..2u64)
            .map(|i| Market::new(i, EngineAssetSlotV16Account::default()))
            .collect();
        for i in 0..2 {
            header
                .activate_empty_asset_slot_not_atomic(i as u32, &mut markets[i].engine, PRICE, 1 + 2 * i as u64)
                .unwrap();
        }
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
        let mut b = ProvBook { header, markets, accounts, slot: 3, p: [PRICE, PRICE] };
        b.dep(PB_L, l_dep);
        b.dep(PB_S0, RICH);
        b.dep(PB_S1, RICH);
        b.trade(PB_L, PB_S0, 0, 1_000);
        b.trade(PB_L, PB_S1, 1, 1_000);
        for a in 0..2 {
            if ins[a] != 0 {
                b.m().deposit_domain_insurance_not_atomic(long_draw_domain(a), ins[a]).unwrap();
            }
        }
        b
    }
    fn m(&mut self) -> MarketGroupV16ViewMut<'_, u64> {
        MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets)
    }
    fn asset(&self, i: usize) -> AssetStateV16 {
        self.markets[i].engine.asset.try_to_runtime().unwrap()
    }
    fn dep(&mut self, i: usize, amt: u128) {
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut self.accounts[i]), amt).unwrap();
    }
    fn trade(&mut self, long: usize, short: usize, asset: usize, q: i128) {
        let px = self.p[asset];
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        let (l, r) = self.accounts.split_at_mut(short);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut l[long]),
            &mut PortfolioV16ViewMut::new(&mut r[0]),
            TradeRequestV16 { asset_index: asset as _, size_q: q, exec_price: px, fee_bps: 0 },
            true,
        )
        .unwrap();
    }
    /// One 5% fall of asset `which`; every non-Recovery asset is accrued to the new slot.
    fn fall(&mut self, which: usize) {
        self.slot += 1;
        self.p[which] -= self.p[which] * 500 / 10_000;
        let (slot, ps) = (self.slot, self.p);
        let rec: Vec<bool> =
            (0..2).map(|i| self.asset(i).lifecycle == AssetLifecycleV16::Recovery).collect();
        let mut m = self.m();
        for i in 0..2 {
            if !rec[i] {
                m.set_asset_raw_oracle_target_not_atomic(i, ps[i]).unwrap();
                m.accrue_asset_to_not_atomic(i, slot, ps[i], 0, true).unwrap();
            }
        }
    }
    /// An ordinary permissionless refresh (a crank). A failed call is rolled back.
    fn refresh(&mut self, i: usize) -> Result<(), V16Error> {
        self.tx(i, |m, a| m.full_account_refresh_not_atomic(a).map(|_| ()))
    }
    fn recover(&mut self, asset: usize) {
        let slot = self.slot;
        self.m().force_asset_recovery_not_atomic(asset, slot).unwrap();
    }
    fn tx<R>(
        &mut self,
        i: usize,
        f: impl FnOnce(&mut MarketGroupV16ViewMut<'_, u64>, &mut PortfolioV16ViewMut<'_>) -> Result<R, V16Error>,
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
    fn close_leg(&mut self, asset: usize) -> Result<percolator::RecoveryLegCloseOutcomeV16, V16Error> {
        self.tx(PB_L, |m, a| m.close_recovery_leg_at_mark_not_atomic(a, asset))
    }
    fn owner_forfeit(&mut self, asset: usize) -> Result<percolator::DeadLegForfeitOutcomeV16, V16Error> {
        self.tx(PB_L, |m, a| m.forfeit_recovery_leg_not_atomic(a, asset, u64::MAX as u128))
    }
    fn liquidate(&mut self, asset: usize) -> Result<percolator::LiquidationOutcomeV16, V16Error> {
        self.tx(PB_L, |m, a| {
            m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: asset })
        })
    }
    fn eq(&self, i: usize) -> i128 {
        self.accounts[i].capital.get() as i128 + self.accounts[i].pnl.get()
    }
    fn pnl(&self, i: usize) -> i128 {
        self.accounts[i].pnl.get()
    }
    fn has_leg(&self, i: usize, asset: usize) -> bool {
        self.accounts[i]
            .legs
            .iter()
            .map(|l| l.try_to_runtime().unwrap())
            .any(|l| l.active && l.asset_index == asset as u32 && l.basis_pos_q != 0)
    }
    /// What asset `a`'s loss domain for a bankrupt long can still pay / has booked.
    fn domain(&self, a: usize) -> (u128, u128, u128) {
        let m = MarketGroupV16ViewMut::new(
            &mut self.header.clone(),
            &mut self.markets.clone(),
        )
        .domain_insurance_budget_remaining(long_draw_domain(a))
        .unwrap();
        let s = self.asset(a);
        (m, s.b_short_num, s.b_long_num)
    }
    fn conservation(&mut self, label: &str) {
        let caps: u128 = self.accounts.iter().map(|a| a.capital.get()).sum();
        assert_eq!(self.header.c_tot.get(), caps, "{label}: c_tot");
        self.m().validate_shape().unwrap_or_else(|e| panic!("{label}: shape {e:?}"));
    }
}

/// What the Recovery asset 0's loss domain looks like, plus the global insurance.
fn a0_state(b: &ProvBook) -> ((u128, u128, u128), u128) {
    (b.domain(0), b.header.insurance.get())
}

/// Risk r2 repro, order 1: L's asset-1 loss is realized (refresh) beyond its capital while L also
/// holds asset 0; then asset 0 goes to Recovery and a stranger closes L's ASSET-0 leg (tag 130).
/// On f9dec9a4 the 64,909 deficit was booked onto asset 0's B index (shorts S0 charged, ins 0) or
/// drawn from asset 0's insurance (ins 1,000,000 -> 935,091). It must stay on the account, then
/// the keeper's liquidation of the asset-1 leg charges asset 1 (S1, the real counterparty).
#[test]
fn k3_cross_asset_deficit_not_charged_to_recovery_asset() {
    for ins0 in [0u128, 1_000_000] {
        let label = format!("ins0={ins0}");
        let mut b = ProvBook::new(200_000, [ins0, 0]);
        for _ in 0..6 {
            b.fall(1);
        }
        b.refresh(PB_L).unwrap();
        let (lp, lcap) = (b.pnl(PB_L), b.accounts[PB_L].capital.get());
        assert!(lp < 0 && lcap == 0, "{label}: L bankrupt on asset 1 (pnl {lp} cap {lcap})");
        assert_eq!(b.accounts[PB_L].liquidation_lock, 1, "{label}: locked");
        assert_eq!(b.accounts[PB_L].loss_provenance.get(), long_loss_record(1), "{label}: asset-1 loss on record");
        b.recover(0);
        let a0_before = a0_state(&b);
        let s0_oi = b.asset(0).oi_eff_short_q;
        let out = b.close_leg(0).unwrap_or_else(|e| panic!("{label}: tag 130 {e:?}"));
        eprintln!("{label}: {out:?} pnl {lp} -> {}", b.pnl(PB_L));
        assert_eq!(
            (out.insurance_used, out.residual_booked, out.explicit_loss),
            (0, 0, 0),
            "{label}: asset-1 deficit {lp} charged to asset 0: {out:?}"
        );
        assert_eq!(a0_state(&b), a0_before, "{label}: asset-0 insurance domain and B index untouched");
        assert_eq!(b.pnl(PB_L), lp, "{label}: the deficit stays on the account");
        assert_eq!(b.accounts[PB_L].liquidation_lock, 1, "{label}: still locked");
        assert_eq!(b.accounts[PB_L].loss_provenance.get(), long_loss_record(1), "{label}: record kept");
        assert!(out.position_closed && !b.has_leg(PB_L, 0), "{label}: the leg is closed (reduce-only)");
        assert_eq!(b.asset(0).oi_eff_short_q, s0_oi, "{label}: opposite side untouched");
        assert_eq!(b.asset(0).oi_eff_long_q, 0, "{label}: L's asset-0 OI removed");
        assert!(b.has_leg(PB_L, 1), "{label}: the asset-1 leg is untouched");
        b.conservation(&label);
        // S0 is a bystander: no B stale, equity unchanged.
        let s0 = b.eq(PB_S0);
        b.refresh(PB_S0).unwrap_or_else(|e| panic!("{label}: S0 refresh {e:?}"));
        assert_eq!(b.eq(PB_S0), s0, "{label}: S0 equity unchanged");
        // The keeper liquidates L on asset 1: the deficit goes to asset 1's domain (S1).
        let a1_before = b.domain(1);
        let liq = b.liquidate(1).unwrap_or_else(|e| panic!("{label}: liquidate asset 1 {e:?}"));
        eprintln!("{label}: then {liq:?}");
        assert_eq!(
            liq.insurance_used + liq.residual_booked + liq.explicit_loss,
            lp.unsigned_abs(),
            "{label}: asset 1 absorbs the whole deficit"
        );
        let _ = a1_before;
        // Booked against asset 1's shorts (S1 must settle the B loss: BStale until cranked),
        // never against asset 0's (S0 refreshes cleanly, equity unchanged).
        assert_eq!(b.refresh(PB_S1), Err(V16Error::BStale), "{label}: S1 (asset-1 winner) charged");
        b.refresh(PB_S0).unwrap_or_else(|e| panic!("{label}: S0 refresh after liquidation {e:?}"));
        assert_eq!(b.eq(PB_S0), s0, "{label}: S0 still not charged");
        assert!(b.pnl(PB_L) >= 0, "{label}: L resolved");
        assert_eq!(a0_state(&b), a0_before, "{label}: asset 0 still untouched");
        b.conservation(&label);
    }
}

/// Risk r2 repro, order 2 (the realistic one): asset 0 is already in Recovery, then asset 1
/// falls; S1 (the asset-1 short who would be charged) bundles [crank L, tag 130 on L's asset-0
/// leg]. The asset-0 short S0 must not be charged and asset 0's insurance must not move.
#[test]
fn k3_beneficiary_cannot_move_its_haircut_to_the_recovery_asset() {
    for ins0 in [0u128, 1_000_000] {
        let label = format!("ins0={ins0}");
        let mut b = ProvBook::new(200_000, [ins0, 0]);
        b.recover(0);
        for _ in 0..6 {
            b.fall(1);
        }
        b.refresh(PB_S0).unwrap();
        b.refresh(PB_S1).unwrap();
        let (s0, s1) = (b.eq(PB_S0), b.eq(PB_S1));
        let a0_before = a0_state(&b);
        b.refresh(PB_L).unwrap();
        let lp = b.pnl(PB_L);
        assert!(lp < 0, "{label}: L bankrupt");
        let out = b.close_leg(0).unwrap_or_else(|e| panic!("{label}: tag 130 {e:?}"));
        assert_eq!((out.insurance_used, out.residual_booked, out.explicit_loss), (0, 0, 0), "{label}: {out:?}");
        assert_eq!(a0_state(&b), a0_before, "{label}: asset 0 untouched");
        assert_eq!(b.pnl(PB_L), lp, "{label}: deficit stays on L");
        b.refresh(PB_S0).unwrap_or_else(|e| panic!("{label}: S0 refresh {e:?}"));
        assert_eq!(b.eq(PB_S0), s0, "{label}: bystander S0 not charged");
        b.refresh(PB_S1).unwrap();
        assert_eq!(b.eq(PB_S1), s1, "{label}: S1 unchanged until L's asset-1 leg is liquidated");
        b.conservation(&label);
    }
}

/// The same cross-asset deficit through the owner's tag 43 (same engine body): the forfeit also
/// must not charge asset 0 with an asset-1 loss.
#[test]
fn k3_owner_forfeit_cross_asset_deficit_not_charged_to_recovery_asset() {
    for ins0 in [0u128, 1_000_000] {
        let label = format!("ins0={ins0}");
        let mut b = ProvBook::new(200_000, [ins0, 0]);
        for _ in 0..6 {
            b.fall(1);
        }
        b.refresh(PB_L).unwrap();
        let lp = b.pnl(PB_L);
        assert!(lp < 0);
        b.recover(0);
        let a0_before = a0_state(&b);
        let out = b.owner_forfeit(0).unwrap_or_else(|e| panic!("{label}: tag 43 {e:?}"));
        assert_eq!((out.insurance_used, out.residual_booked, out.explicit_loss), (0, 0, 0), "{label}: {out:?}");
        assert_eq!(a0_state(&b), a0_before, "{label}: asset 0 untouched");
        assert_eq!(b.pnl(PB_L), lp, "{label}: deficit stays on L");
        assert!(!b.has_leg(PB_L, 0), "{label}: leg gone");
        b.conservation(&label);
    }
}

/// Unattributable deficit: L's capital is exhausted by losses realized on BOTH assets in one
/// refresh, so the record is `Unattributable`. Neither asset's insurance or B may be charged.
/// (a) tag 130 while the asset-1 leg is still open: reduce-only, deficit stays on L; the keeper's
///     liquidation of asset 1 is then the flat close and writes it off account-locally.
/// (b) liquidation of asset 1 first (reduce-only), then tag 130 is the flat close: written off
///     account-locally (liquidation's `ResolveFlat` with no recorded domain), not booked on asset 0.
#[test]
fn k3_unattributable_deficit_not_charged_to_recovery_asset() {
    for (ins, tag130_first) in [([0u128, 0], true), ([1_000_000, 1_000_000], true), ([0, 0], false), ([1_000_000, 1_000_000], false)] {
        let label = format!("ins={ins:?} tag130_first={tag130_first}");
        let mut b = ProvBook::new(200_000, ins);
        for _ in 0..3 {
            b.fall(0);
            b.fall(1);
        }
        b.fall(1);
        b.refresh(PB_L).unwrap();
        let lp = b.pnl(PB_L);
        assert!(lp < 0 && b.accounts[PB_L].capital.get() == 0, "{label}: bankrupt ({lp})");
        assert_eq!(
            b.accounts[PB_L].loss_provenance.get(),
            percolator::LOSS_PROVENANCE_UNATTRIBUTABLE,
            "{label}: two loss domains on record"
        );
        b.recover(0);
        let (a0_before, a1_before) = (a0_state(&b), b.domain(1));
        if tag130_first {
            let out = b.close_leg(0).unwrap_or_else(|e| panic!("{label}: tag 130 {e:?}"));
            eprintln!("{label}: {out:?}");
            assert_eq!((out.insurance_used, out.residual_booked, out.explicit_loss), (0, 0, 0), "{label}: {out:?}");
            assert_eq!(b.pnl(PB_L), lp, "{label}: deficit stays on L");
            assert!(!b.has_leg(PB_L, 0), "{label}: leg closed");
            assert_eq!(a0_state(&b), a0_before, "{label}: asset 0 untouched");
            let liq = b.liquidate(1).unwrap_or_else(|e| panic!("{label}: liquidate {e:?}"));
            eprintln!("{label}: then {liq:?}");
        } else {
            let liq = b.liquidate(1).unwrap_or_else(|e| panic!("{label}: liquidate {e:?}"));
            eprintln!("{label}: {liq:?}");
            assert_eq!(b.pnl(PB_L), lp, "{label}: reduce-only liquidation keeps the deficit");
            assert!(!b.has_leg(PB_L, 1));
            let out = b.close_leg(0).unwrap_or_else(|e| panic!("{label}: flat tag 130 {e:?}"));
            eprintln!("{label}: then {out:?}");
            assert_eq!((out.insurance_used, out.residual_booked, out.explicit_loss), (0, 0, 0), "{label}: {out:?}");
            assert!(out.position_closed, "{label}");
        }
        assert_eq!(a0_state(&b).0, a0_before.0, "{label}: asset-0 domain untouched");
        assert_eq!(b.header.insurance.get(), a0_before.1, "{label}: no insurance drawn anywhere");
        assert_eq!(b.domain(1), a1_before, "{label}: asset-1 domain untouched");
        assert!(!b.has_leg(PB_L, 0) && !b.has_leg(PB_L, 1), "{label}: no open risk left");
        // The closed asset-0 leg may stay attached as a zero-basis pending obligation (S0 still
        // holds real legs): then the account is not flat yet and the deficit waits on it, still
        // charged to nobody; once flat it is written off account-locally (`ResolveFlat`).
        let obligation_left = b.accounts[PB_L].legs.iter().any(|l| l.try_to_runtime().unwrap().active);
        eprintln!("{label}: obligation_left={obligation_left} pnl {}", b.pnl(PB_L));
        if obligation_left {
            assert_eq!(b.pnl(PB_L), lp, "{label}: deficit waits on the obligation, uncharged");
        } else {
            assert_eq!(b.pnl(PB_L), 0, "{label}: written off account-locally once flat");
        }
        b.refresh(PB_S0).unwrap_or_else(|e| panic!("{label}: S0 refresh {e:?}"));
        b.conservation(&label);
    }
}

/// Positive control (the gate is not over-broad): the deficit IS asset 0's own (asset 0 fell,
/// asset 1 flat; L locked with asset 0's loss on record). Tag 130 on the asset-0 leg charges asset
/// 0's domain as before: insurance first, then B on asset-0 shorts.
#[test]
fn k3_own_domain_deficit_still_charged_to_recovery_asset() {
    for ins0 in [0u128, 1_000_000] {
        let label = format!("ins0={ins0}");
        let mut b = ProvBook::new(200_000, [ins0, 0]);
        for _ in 0..6 {
            b.fall(0);
        }
        b.refresh(PB_L).unwrap();
        let lp = b.pnl(PB_L);
        assert!(lp < 0, "{label}: bankrupt");
        assert_eq!(b.accounts[PB_L].liquidation_lock, 1);
        assert_eq!(b.accounts[PB_L].loss_provenance.get(), long_loss_record(0), "{label}: asset-0 loss on record");
        b.recover(0);
        let a0_before = a0_state(&b);
        let out = b.close_leg(0).unwrap_or_else(|e| panic!("{label}: tag 130 {e:?}"));
        eprintln!("{label}: {out:?}");
        assert_eq!(out.insurance_used + out.residual_booked + out.explicit_loss, lp.unsigned_abs(), "{label}: {out:?}");
        if ins0 != 0 {
            assert_eq!(out.insurance_used, lp.unsigned_abs(), "{label}");
            assert_eq!(b.header.insurance.get(), a0_before.1 - lp.unsigned_abs());
        } else {
            assert_eq!(out.residual_booked, lp.unsigned_abs(), "{label}");
            assert!(b.asset(0).b_short_num > a0_before.0 .1, "{label}: booked to asset-0 shorts");
        }
        assert_eq!(b.pnl(PB_L), 0, "{label}: resolved");
        assert!(b.has_leg(PB_L, 1), "{label}: asset-1 leg untouched");
        b.conservation(&label);
    }
}

/// Unattributable deficit, the tag-130 exit that really leaves the account FLAT: S0 has already
/// left asset 0 (its own tag 130, gain kept), the keeper's liquidation of L's asset-1 leg was
/// reduce-only (no record to charge), so L's asset-0 leg detaches and the exit is liquidation's
/// `ResolveFlat`: no recorded domain, so the deficit is written off account-locally. Neither
/// asset's insurance nor B index moves.
#[test]
fn k3_unattributable_flat_exit_writes_off_locally() {
    for ins in [[0u128, 0], [1_000_000, 1_000_000]] {
        let label = format!("ins={ins:?}");
        let mut b = ProvBook::new(200_000, ins);
        for _ in 0..3 {
            b.fall(0);
            b.fall(1);
        }
        b.fall(1);
        b.refresh(PB_L).unwrap();
        let lp = b.pnl(PB_L);
        assert!(lp < 0);
        assert_eq!(b.accounts[PB_L].loss_provenance.get(), percolator::LOSS_PROVENANCE_UNATTRIBUTABLE);
        b.recover(0);
        let s0_close = b
            .tx(PB_S0, |m, a| m.close_recovery_leg_at_mark_not_atomic(a, 0))
            .unwrap_or_else(|e| panic!("{label}: S0 tag 130 {e:?}"));
        assert!(s0_close.position_closed, "{label}: {s0_close:?}");
        let liq = b.liquidate(1).unwrap_or_else(|e| panic!("{label}: liquidate {e:?}"));
        assert_eq!(b.pnl(PB_L), lp, "{label}: reduce-only liquidation {liq:?}");
        let (a0_before, a1_before, ins_before) = (b.domain(0), b.domain(1), b.header.insurance.get());
        let out = b.close_leg(0).unwrap_or_else(|e| panic!("{label}: flat tag 130 {e:?}"));
        eprintln!("{label}: {out:?}");
        assert!(out.position_closed && out.detached, "{label}: detached, flat {out:?}");
        assert_eq!(
            (out.insurance_used, out.residual_booked, out.explicit_loss, out.other_domain_charged),
            (0, 0, 0, 0),
            "{label}: {out:?}"
        );
        assert!(b.accounts[PB_L].legs.iter().all(|l| !l.try_to_runtime().unwrap().active), "{label}: flat");
        assert_eq!(b.pnl(PB_L), 0, "{label}: written off account-locally");
        assert_eq!((b.domain(0), b.domain(1), b.header.insurance.get()), (a0_before, a1_before, ins_before), "{label}: no domain charged");
        b.conservation(&label);
    }
}

// ---- council r3 must-fix-later (fffu): liveness of the retained-obligation deficit ----

impl ProvBook {
    /// The permissionless auto-crank (`permissionless_auto_crank_not_atomic`, the keeper's
    /// account crank). A failed call is rolled back.
    fn auto_crank(&mut self, i: usize) -> Result<(), V16Error> {
        self.tx(i, |m, a| {
            let now_slot = m.header.current_slot.get();
            m.permissionless_auto_crank_not_atomic(
                a,
                AutoCrankWorkV16 { now_slot, observations: &[], resolved_close_fee_rate_per_slot: 0 },
            )
            .map(|_| ())
        })
    }
    fn any_active_leg(&self, i: usize) -> bool {
        self.accounts[i].legs.iter().any(|l| l.try_to_runtime().unwrap().active)
    }
}

/// Council r3 finding 1 (must-fix-later): a tag-130 close that takes the reduce-only branch while
/// asset 0's other side still holds real legs RETAINS L's asset-0 leg as a zero-basis pending
/// obligation, and L's unattributable deficit waits on the account. Pins the eventual
/// resolution:
/// * `full_account_refresh_not_atomic` alone (any number of times, before and after asset 0's
///   other side has left and its side resets were attempted) never clears it: the deficit stays
///   on L, uncharged, and L is still counted negative;
/// * the permissionless auto-crank does: the obligation leg clears, the account is flat, and the
///   deficit is written off account-locally (`ResolveFlat`, no recorded domain), with neither
///   asset's insurance domain, the global insurance, or either B index moved, and conservation
///   holding.
/// Both orders the council ran are covered: finalize-then-crank (convener
/// `conv_finalize_then_crank_liveness`) and crank-then-finalize (Risk C3b).
#[test]
fn k3_retained_obligation_deficit_cleared_by_auto_crank_not_by_refresh() {
    for (ins, finalize_first) in [
        ([0u128, 0], true),
        ([0, 0], false),
        ([1_000_000, 1_000_000], true),
        ([1_000_000, 1_000_000], false),
    ] {
        let label = format!("ins={ins:?} finalize_first={finalize_first}");
        let mut b = ProvBook::new(200_000, ins);
        for _ in 0..3 {
            b.fall(0);
            b.fall(1);
        }
        b.fall(1);
        b.refresh(PB_L).unwrap();
        let lp = b.pnl(PB_L);
        assert!(lp < 0 && b.accounts[PB_L].capital.get() == 0, "{label}: bankrupt ({lp})");
        assert_eq!(b.accounts[PB_L].loss_provenance.get(), percolator::LOSS_PROVENANCE_UNATTRIBUTABLE);
        b.recover(0);
        let (d0, d1, ins_g) = (b.domain(0), b.domain(1), b.header.insurance.get());

        // Tag 130 while L's asset-1 leg is open (reduce-only), then the keeper's liquidation of
        // asset 1 (reduce-only: nothing on record to charge).
        let out = b.close_leg(0).unwrap_or_else(|e| panic!("{label}: tag 130 {e:?}"));
        assert!(out.position_closed && !out.detached, "{label}: retained as obligation {out:?}");
        b.liquidate(1).unwrap_or_else(|e| panic!("{label}: liquidate a1 {e:?}"));
        assert!(!b.has_leg(PB_L, 0) && !b.has_leg(PB_L, 1), "{label}: no open risk");
        assert!(b.any_active_leg(PB_L), "{label}: the zero-basis obligation leg is retained");
        assert_eq!(b.pnl(PB_L), lp, "{label}: the deficit waits on the obligation");

        // Asset 0's other side leaves (S0's own tag 130, gain kept); optionally the side resets
        // are attempted before any crank.
        let s0 = b
            .tx(PB_S0, |m, a| m.close_recovery_leg_at_mark_not_atomic(a, 0))
            .unwrap_or_else(|e| panic!("{label}: S0 tag 130 {e:?}"));
        assert!(s0.position_closed, "{label}: {s0:?}");
        let finalize = |b: &mut ProvBook| {
            for side in [SideV16::Long, SideV16::Short] {
                let _ = b.m().finalize_side_reset_not_atomic(0, side);
            }
        };
        if finalize_first {
            finalize(&mut b);
        }

        // Refresh only: never clears it.
        for _ in 0..3 {
            for i in [PB_L, PB_S0, PB_S1] {
                let _ = b.refresh(i);
            }
            assert_eq!(b.pnl(PB_L), lp, "{label}: refresh alone cleared the deficit");
        }
        assert!(b.any_active_leg(PB_L), "{label}: refresh alone cleared the obligation");
        assert!(b.header.negative_pnl_account_count.get() >= 1, "{label}: L still counted negative");

        // The permissionless auto-crank does.
        b.auto_crank(PB_L).unwrap_or_else(|e| panic!("{label}: auto-crank L {e:?}"));
        if !finalize_first {
            finalize(&mut b);
            let _ = b.auto_crank(PB_L);
        }
        assert!(!b.any_active_leg(PB_L), "{label}: obligation leg cleared by the auto-crank");
        assert_eq!(b.pnl(PB_L), 0, "{label}: deficit resolved by the auto-crank (was {lp})");
        assert_eq!(b.header.negative_pnl_account_count.get(), 0, "{label}: neg count");
        assert_eq!(
            (b.domain(0).0, b.domain(1).0, b.header.insurance.get()),
            (d0.0, d1.0, ins_g),
            "{label}: written off account-locally, no insurance drawn"
        );
        assert_eq!((b.domain(0).1, b.domain(1).1), (d0.1, d1.1), "{label}: no B booked on the shorts");
        b.conservation(&label);
    }
}

// ---- council r3 must-fix-later (fffu): M1 control ----

/// M1 control (council r1-6 / r3 n3): the engine's `lifecycle != Recovery` gate in
/// `close_recovery_leg_at_mark_not_atomic` is load-bearing on its own, without the wrapper's
/// RECOVERY check. State built with real calls only: asset 0 is DrainOnly (admin wind-down),
/// the long side was liquidated away with no counterparty (L1 deep enough to push the short
/// side's A below `MIN_A_SIDE` -> side DrainOnly, then L2), so BOTH effective OI are 0, the short
/// side is ResetPending and S still holds its raw basis. The shared exit body admits this leg:
/// the owner's tag-43 forfeit lands on the identical state (`leg_is_dead_for_forfeit`'s
/// DrainOnly wind-down disjunct). Tag 130 must refuse it at the lifecycle gate with LockActive
/// and write nothing. With the gate dropped (mutant M1) the call falls through to the leg
/// checks and returns InvalidLeg, so this test is red on the mutant.
#[test]
fn k3_m1_close_refuses_non_recovery_wind_down_leg_at_the_lifecycle_gate() {
    for l2 in [50u128, 5] {
        let label = format!("l2={l2}");
        const L1: usize = 0;
        const L2: usize = 1;
        const S: usize = 2;
        let mut book = Book::new(3);
        book.deposit(S, RICH);
        book.deposit(L1, (1_000 - l2) * 100);
        book.deposit(L2, l2 * 100);
        book.trade(L1, S, 1_000 - l2).unwrap();
        book.trade(L2, S, l2).unwrap();
        book.market(|m| m.mark_asset_drain_only_not_atomic(0)).unwrap();
        for _ in 0..3 {
            book.mark_down_5pct();
        }
        for l in [L1, L2] {
            book.with(l, |m, a| m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: 0 }))
                .unwrap_or_else(|e| panic!("{label}: liquidate {l} {e:?}"));
        }
        let a = book.asset();
        assert_eq!(a.lifecycle, AssetLifecycleV16::DrainOnly, "{label}");
        assert_eq!((a.oi_eff_long_q, a.oi_eff_short_q), (0, 0), "{label}: both OI 0");
        assert_eq!(a.mode_short, SideModeV16::ResetPending, "{label}");
        assert!(book.has_leg(S) && book.raw(S) == 1_000, "{label}: S keeps its basis");

        let before = book.snapshot();
        let r = {
            let mut m = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
            m.close_recovery_leg_at_mark_not_atomic(&mut PortfolioV16ViewMut::new(&mut book.accounts[S]), 0)
        };
        assert_eq!(r.map(|_| ()), Err(V16Error::LockActive), "{label}: refused at the Recovery gate");
        assert_eq!(book.snapshot(), before, "{label}: nothing written");

        // The shared exit body would take this leg: the owner forfeit lands on the same state.
        let forfeit = book
            .with(S, |m, a| m.forfeit_recovery_leg_not_atomic(a, 0, u64::MAX as u128))
            .unwrap_or_else(|e| panic!("{label}: tag 43 on the same state {e:?}"));
        assert!(forfeit.detached, "{label}: {forfeit:?}");
    }
}

/// M1 control, engine-level state the wrapper can never present (direct state write, as
/// `gh290_recovery_leg_rounding_gap.rs` does): the same DrainOnly / both-OI-0 wind-down, but the
/// short side's reset is not begun yet, so S's leg is a CURRENT-epoch leg with basis on a
/// DrainOnly side. Every check after the lifecycle gate admits it (nonzero basis, not a
/// prior-reset obligation, `leg_is_dead_for_forfeit`'s DrainOnly zero-OI disjunct), so with the
/// gate dropped (M1) tag 130 would run the whole exit on a non-Recovery asset. Must be
/// LockActive with nothing written.
#[test]
fn k3_m1_close_refuses_current_epoch_drain_only_leg_at_the_lifecycle_gate() {
    const L1: usize = 0;
    const L2: usize = 1;
    const S: usize = 2;
    let mut book = Book::new(3);
    book.deposit(S, RICH);
    book.deposit(L1, 950 * 100);
    book.deposit(L2, 50 * 100);
    book.trade(L1, S, 950).unwrap();
    book.trade(L2, S, 50).unwrap();
    book.market(|m| m.mark_asset_drain_only_not_atomic(0)).unwrap();
    for _ in 0..3 {
        book.mark_down_5pct();
    }
    for l in [L1, L2] {
        book.with(l, |m, a| m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: 0 }))
            .unwrap();
    }
    // Undo only the short side's reset begin: side DrainOnly (it was, after L1), epoch back to
    // S's snapshot. OI stays 0 / 0 and S keeps its stored basis.
    let mut a = book.asset();
    assert_eq!((a.mode_short, a.epoch_short), (SideModeV16::ResetPending, book.leg(S).epoch_snap + 1));
    a.mode_short = SideModeV16::DrainOnly;
    a.epoch_short = book.leg(S).epoch_snap;
    book.markets[0].engine.asset = percolator::AssetStateV16Account::from_runtime(&a);
    let a = book.asset();
    assert_eq!(a.lifecycle, AssetLifecycleV16::DrainOnly);
    assert_eq!((a.oi_eff_long_q, a.oi_eff_short_q), (0, 0));
    assert!(book.has_leg(S) && book.raw(S) == 1_000 && book.leg(S).epoch_snap == a.epoch_short);

    let before = book.snapshot();
    let r = {
        let mut m = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
        m.close_recovery_leg_at_mark_not_atomic(&mut PortfolioV16ViewMut::new(&mut book.accounts[S]), 0)
    };
    assert_eq!(r.map(|_| ()), Err(V16Error::LockActive), "refused at the Recovery gate");
    assert_eq!(book.snapshot(), before, "nothing written");
}
