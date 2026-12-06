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
