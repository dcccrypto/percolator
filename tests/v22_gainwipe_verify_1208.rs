use percolator::{
    active_bitmap_is_empty, AssetLifecycleV16, AssetStateV16, AutoCrankWorkV16,
    EngineAssetSlotV16Account, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    PortfolioAccountV16Account, PortfolioV16ViewMut, ProvenanceHeaderV16,
    ProvenanceHeaderV16Account, SideModeV16, SideV16, TradeRequestV16, V16Config, V16Error,
    V16PodU64, BOUND_SCALE,
};

const PRICE: u64 = 1_000_000_000;
const MARGIN_BPS: u64 = 1_000;
const RICH: u128 = 1_000_000_000_000;

const L: usize = 0; // long on asset 0 and on asset 1, thin capital
const S0: usize = 1; // short asset 0 (L's asset-0 counterparty)
const S1: usize = 2; // short asset 1 (L's asset-1 counterparty)
const W: usize = 3; // optional second long on asset 1 (an earlier claimant of (1,Short))

/// Insurance domain an asset-`a` LONG's bankruptcy draws (`(a, Short)`).
fn long_draw_domain(a: usize) -> usize {
    a * 2 + 1
}

#[derive(Clone)]
struct Book {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accounts: Vec<PortfolioAccountV16Account>,
    slot: u64,
    p: [u64; 2],
    deposited: u128,
}

impl Book {
    fn new(l_dep: u128, ins: [u128; 2]) -> Self {
        Self::build(l_dep, ins, false)
    }
    /// `with_w`: a fourth account W, also long 1,000 on asset 1 against S1.
    fn build(l_dep: u128, ins: [u128; 2], with_w: bool) -> Self {
        Self::build_s1(l_dep, ins, with_w, RICH)
    }
    /// `build` with S1's deposit set (fix429 gw15: a thin, bankruptable S1).
    fn build_s1(l_dep: u128, ins: [u128; 2], with_w: bool, s1_dep: u128) -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(2, 2, 0, 10);
        cfg.initial_margin_bps = MARGIN_BPS;
        cfg.maintenance_margin_bps = MARGIN_BPS;
        cfg.max_price_move_bps_per_slot = 500;
        let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 2, 0).unwrap();
        let mut markets: Vec<Market<u64>> = (0..2u64)
            .map(|i| Market::new(i, EngineAssetSlotV16Account::default()))
            .collect();
        for (i, market) in markets.iter_mut().enumerate() {
            header
                .activate_empty_asset_slot_not_atomic(
                    i as u32,
                    &mut market.engine,
                    PRICE,
                    1 + 2 * i as u64,
                )
                .unwrap();
        }
        let accounts = (0..if with_w { 4 } else { 3 })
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
            slot: 3,
            p: [PRICE, PRICE],
            deposited: 0,
        };
        b.dep(L, l_dep);
        b.dep(S0, RICH);
        b.dep(S1, s1_dep);
        b.trade(L, S0, 0, 1_000);
        b.trade(L, S1, 1, 1_000);
        if with_w {
            b.dep(W, RICH);
            b.trade(W, S1, 1, 1_000);
        }
        for (a, &amount) in ins.iter().enumerate() {
            if amount != 0 {
                b.m()
                    .deposit_domain_insurance_not_atomic(long_draw_domain(a), amount)
                    .unwrap();
                b.deposited += amount;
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
        m.deposit_not_atomic(&mut PortfolioV16ViewMut::new(&mut self.accounts[i]), amt)
            .unwrap();
        self.deposited += amt;
    }
    fn trade(&mut self, long: usize, short: usize, asset: usize, q: i128) {
        let px = self.p[asset];
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        let (lo, hi) = (long.min(short), long.max(short));
        let (l, r) = self.accounts.split_at_mut(hi);
        let (a_long, a_short) = if long < short {
            (&mut l[lo], &mut r[0])
        } else {
            (&mut r[0], &mut l[lo])
        };
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(a_long),
            &mut PortfolioV16ViewMut::new(a_short),
            TradeRequestV16 {
                asset_index: asset as _,
                size_q: q,
                exec_price: px,
                fee_bps: 0,
            },
            true,
        )
        .unwrap();
    }
    /// One 5% step of asset `which` (`up` or down); every non-Recovery asset is accrued.
    fn step(&mut self, which: usize, up: bool) {
        self.slot += 1;
        let d = self.p[which] * 500 / 10_000;
        if up {
            self.p[which] += d;
        } else {
            self.p[which] -= d;
        }
        let (slot, ps) = (self.slot, self.p);
        let rec: Vec<bool> = (0..2)
            .map(|i| self.asset(i).lifecycle == AssetLifecycleV16::Recovery)
            .collect();
        let mut m = self.m();
        for i in 0..2 {
            if !rec[i] {
                m.set_asset_raw_oracle_target_not_atomic(i, ps[i]).unwrap();
                m.accrue_asset_to_not_atomic(i, slot, ps[i], 0, true)
                    .unwrap();
            }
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
    fn refresh(&mut self, i: usize) -> Result<(), V16Error> {
        self.tx(i, |m, a| m.full_account_refresh_not_atomic(a).map(|_| ()))
    }
    fn recover(&mut self, asset: usize) {
        let slot = self.slot;
        self.m()
            .force_asset_recovery_not_atomic(asset, slot)
            .unwrap();
        assert_eq!(self.asset(asset).lifecycle, AssetLifecycleV16::Recovery);
    }
    /// Tag 130 on portfolio `who`'s leg (permissionless: the caller is not an engine input).
    fn close_leg(
        &mut self,
        who: usize,
        asset: usize,
    ) -> Result<percolator::RecoveryLegCloseOutcomeV16, V16Error> {
        self.tx(who, |m, a| {
            m.close_recovery_leg_at_mark_not_atomic(a, asset)
        })
    }
    fn leg_active(&self, i: usize, asset: usize) -> bool {
        self.accounts[i]
            .legs
            .iter()
            .map(|l| l.try_to_runtime().unwrap())
            .any(|l| l.active && l.asset_index == asset as u32)
    }
    fn has_leg(&self, i: usize, asset: usize) -> bool {
        self.accounts[i]
            .legs
            .iter()
            .map(|l| l.try_to_runtime().unwrap())
            .any(|l| l.active && l.asset_index == asset as u32 && l.basis_pos_q != 0)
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
        for (i, account) in self.accounts.iter_mut().enumerate() {
            PortfolioV16ViewMut::new(account)
                .validate_with_market(&market.as_view())
                .unwrap_or_else(|e| panic!("{label}: account {i} validate {e:?}"));
        }
    }
}

/// What the Recovery asset 0's loss domain paid for L's asset-0 bankruptcy in one outcome:
/// insurance drawn + residual booked on B + explicit loss.
fn charged(out: &percolator::RecoveryLegCloseOutcomeV16) -> u128 {
    out.insurance_used + out.residual_booked + out.explicit_loss
}

/// Scenario of boring_57: asset 0 falls hard (L bankrupt on its asset-0 leg), asset 1 rises (L
/// holds an UNREFRESHED gain on asset 1), asset 0 goes to Recovery. Returns the book just before
/// any refresh of L.
fn selective_bankruptcy_book(ins0: u128, falls: usize, rises: usize) -> Book {
    // Counterparties are kept current (a keeper does this); L is NOT touched.
    selective_bankruptcy_book_with(200_000, ins0, falls, rises)
}

// ---------------------------------------------------------------------------------------------
// A1-38 gain-wipe REGRESSION (v22dev/dev-gainfix, 2026-12-08). Started as the dev-gainwipe
// verification (test/v22-gainwipe-verify-1208 @8cae6bc2), which pinned the bug: the honest
// refresh of L valued L's asset-1 gain at ZERO support because it was the first claim on
// (1,Short) (`source_credit_state_realizable_support_for_claim_num`, `positive_claim_bound_num
// == 0 -> 0`), so `kernel_gain_against_loss_after_support` burned 37,591 of it, netted the other
// 64,909 against L's debt without moving any backing, and left S1's whole 102,500 payment with no
// claimant in (1,Short) (LockActive; lapses into R) while S0's domain (0,Long) stayed 64,908 short
// and insurance was never drawn.
//
// Fix (option (a), Toly's Lean 08abab6): the gain is valued against its source domain's backing
// like any registered claim, first claim included (Program.lean:585-590 `realizeWinnerPnl`:
// realized from R_m when the pool covers it), and the backing it pays toward L's debt is booked
// to the domain the debt is owed to (Program.lean:656-677 `settleFirewallLoss` ->
// `creditMarketFromLoser`; ClearDeadLeg :1875-1887 requires the gain leg fresh first). Result =
// the Lean result = the mid-way-refresh result: L keeps 200,000 + 102,500 - 264,909 = 37,591.
// ---------------------------------------------------------------------------------------------

/// Domain index `asset * 2 + side` (Long 0, Short 1); L's asset-1 gain is sourced from (1,Short)=3,
/// L's asset-0 loss is booked to (0,Long)=0 (S0's source domain).
const DOM_L_GAIN_SRC: usize = 3;
const RATE_ONE: u128 = 1_000_000_000_000;

/// Senior stack per `residual()` (src/v16.rs): V = C + I + P + Bfresh + R, where
/// P = backing-provider earnings, Bfresh = fresh counterparty backing (atoms), R = junior residual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Atoms {
    v: u128,
    c: u128,
    i: u128,
    p: u128,
    bfresh: u128,
    r: i128,
}

fn atoms(b: &Book) -> Atoms {
    let h = &b.header;
    let (v, c, i) = (h.vault.get(), h.c_tot.get(), h.insurance.get());
    let p = h.backing_provider_earnings_total.get();
    let bfresh = h.source_fresh_backing_total_num.get() / BOUND_SCALE;
    Atoms {
        v,
        c,
        i,
        p,
        bfresh,
        r: v as i128 - c as i128 - i as i128 - p as i128 - bfresh as i128,
    }
}

/// Conservation at a step: V == C+I+P+Bfresh+R with R >= 0 (nothing created), plus the Book's own
/// vault/c_tot/shape/account checks.
fn check(b: &mut Book, label: &str) -> Atoms {
    let a = atoms(b);
    assert_eq!(
        a.v as i128,
        (a.c + a.i + a.p + a.bfresh) as i128 + a.r,
        "{label}: V == C+I+P+Bfresh+R"
    );
    assert!(a.r >= 0, "{label}: R >= 0 ({a:?})");
    b.conservation(label);
    a
}

/// (fresh backing atoms, registered claim atoms, credit rate num) of a source domain.
fn dom(b: &Book, asset: usize, short: bool) -> (u128, u128, u128) {
    let m = &b.markets[asset].engine;
    let s = if short {
        m.source_credit_short
    } else {
        m.source_credit_long
    }
    .try_to_runtime()
    .unwrap();
    (
        s.fresh_reserved_backing_num / BOUND_SCALE,
        s.positive_claim_bound_num / BOUND_SCALE,
        s.credit_rate_num,
    )
}

fn equity(b: &Book, i: usize) -> i128 {
    b.accounts[i].capital.get() as i128 + b.accounts[i].pnl.get()
}

fn l_equity(b: &Book) -> i128 {
    equity(b, L)
}

/// Same economics, L refreshed once between the asset-1 rise and the asset-0 fall.
fn book_l_refreshed_mid(ins0: u128) -> Book {
    book_l_refreshed_mid_with(200_000, ins0, 6, 2)
}

fn book_l_refreshed_mid_with(l_dep: u128, ins0: u128, falls: usize, rises: usize) -> Book {
    let mut b = Book::new(l_dep, [ins0, 0]);
    for _ in 0..rises {
        b.step(1, true);
    }
    b.refresh(S1).unwrap();
    b.refresh(L).unwrap();
    for _ in 0..falls {
        b.step(0, false);
    }
    b.refresh(S0).unwrap();
    b.refresh(S1).unwrap();
    b.recover(0);
    b
}

fn selective_bankruptcy_book_with(l_dep: u128, ins0: u128, falls: usize, rises: usize) -> Book {
    let mut b = Book::new(l_dep, [ins0, 0]);
    for _ in 0..rises {
        b.step(1, true);
    }
    for _ in 0..falls {
        b.step(0, false);
    }
    b.refresh(S0).unwrap();
    b.refresh(S1).unwrap();
    b.recover(0);
    b
}

fn idle_to(b: &mut Book, slot: u64) {
    while b.slot < slot {
        b.slot += 1;
        let (s, p1) = (b.slot, b.p[1]);
        b.m().accrue_asset_to_not_atomic(1, s, p1, 0, true).unwrap();
    }
}

/// L exits completely: tag 130 on L's and S0's Recovery asset-0 legs (permissionless), L closes
/// its asset-1 leg against S1 at the mark, asset 0's sides are reset and finalized (as in
/// tests/k3_recovery_single_leg_close.rs), L's flat legs are retired, L converts its released
/// PnL and withdraws all its capital. Returns the atoms L withdrew. Conservation every step.
fn exit_l(b: &mut Book, label: &str) -> u128 {
    for who in [L, S0] {
        if b.has_leg(who, 0) {
            b.close_leg(who, 0).unwrap();
            check(b, &format!("{label}: after tag 130 on {who}"));
        }
    }
    if b.has_leg(L, 1) {
        b.trade(S1, L, 1, 1_000);
        check(b, &format!("{label}: after L closes asset 1"));
    }
    assert!(!b.has_leg(L, 0) && !b.has_leg(L, 1), "{label}: L flat");
    // Permissionless cranks retire the closed Recovery legs (as in the K3 tests).
    let crank = |b: &mut Book, i: usize| {
        b.tx(i, |m, a| {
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
    };
    for i in [L, S0] {
        for _ in 0..4 {
            if !b.leg_active(i, 0) {
                break;
            }
            crank(b, i).unwrap_or_else(|e| panic!("{label}: crank {i}: {e:?}"));
        }
        check(b, &format!("{label}: after crank {i}"));
    }
    for side in [SideV16::Long, SideV16::Short] {
        let mode = |b: &Book| match side {
            SideV16::Long => b.asset(0).mode_long,
            SideV16::Short => b.asset(0).mode_short,
        };
        if mode(b) == SideModeV16::ResetPending {
            for i in [L, S0] {
                let _ = crank(b, i);
            }
        }
        if mode(b) != SideModeV16::Normal {
            b.m()
                .finalize_side_reset_not_atomic(0, side)
                .unwrap_or_else(|e| panic!("{label}: finalize {side:?}: {e:?}"));
        }
        check(b, &format!("{label}: asset 0 {side:?} side finalized"));
    }
    // A refresh retires the flat legs (withdraw needs an empty active bitmap).
    b.refresh(L).unwrap();
    assert!(
        active_bitmap_is_empty(b.accounts[L].active_bitmap.map(V16PodU64::get)),
        "{label}: flat legs retired: bitmap {:?}",
        b.accounts[L].active_bitmap.map(V16PodU64::get)
    );
    check(b, &format!("{label}: after L flat refresh"));
    // Convert released PnL (warmup permitting) before the backing bucket lapses.
    let mut tries = 0;
    while b.accounts[L].pnl.get() > 0 {
        let r = b.tx(L, |m, a| m.convert_released_pnl_to_capital_not_atomic(a));
        check(b, &format!("{label}: after L convert try {tries}: {r:?}"));
        if b.accounts[L].pnl.get() == 0 {
            break;
        }
        tries += 1;
        assert!(tries <= 12, "{label}: L could not convert ({r:?})");
        let to = b.slot + 1;
        idle_to(b, to);
    }
    assert_eq!(b.accounts[L].pnl.get(), 0, "{label}: L pnl realized");
    let out = b.accounts[L].capital.get();
    if out != 0 {
        b.tx(L, |m, a| m.withdraw_not_atomic(a, out)).unwrap();
        b.deposited -= out;
    }
    check(b, &format!("{label}: after L withdraws"));
    out
}

/// R2 fixture (capital 200,000, loss 264,909 ceil, gain 102,500). FIXED: the honest refresh
/// credits L's first claim on (1,Short) against S1's 102,500 payment: 64,909 of it pays L's debt
/// and is booked to S0's domain (0,Long), L keeps a 37,591 claim backed 1:1 by the rest. Nothing
/// is stranded, nothing reaches R. (Before the fix: L 0/0, (1,Short) 102,500 unowned, (0,Long)
/// 200,000 for 264,908 of claims.)
#[test]
fn gw1_honest_refresh_credits_l_gain_and_nothing_is_stranded() {
    let mut b = selective_bankruptcy_book(0, 6, 2);
    assert_eq!(
        (b.accounts[L].capital.get(), b.accounts[L].pnl.get()),
        (200_000, 0)
    );
    assert_eq!(
        dom(&b, 1, true),
        (102_500, 0, RATE_ONE),
        "S1 already paid 102,500 into (1,Short) at rate 1.0"
    );
    let pre = check(&mut b, "gw1 pre");
    assert_eq!(
        pre,
        Atoms {
            v: 2_000_000_200_000,
            c: 2_000_000_097_500,
            i: 0,
            p: 0,
            bfresh: 102_500,
            r: 0
        }
    );

    b.refresh(L).unwrap();

    let expected_l = 200_000i128 - 264_909 + 102_500; // loss rounded up, gain down
    assert_eq!(expected_l, 37_591);
    assert_eq!(
        (b.accounts[L].capital.get(), b.accounts[L].pnl.get()),
        (0, 37_591),
        "L keeps capital + gain - loss (Lean 08abab6 result), as a claim on (1,Short)"
    );
    assert_eq!(l_equity(&b), 37_591);
    // S1's payment is owned: the rest of it backs L's claim 1:1, nothing unowned.
    assert_eq!(dom(&b, 1, true), (37_591, 37_591, RATE_ONE));
    // S0's domain is fully backed: 200,000 of L's capital + 64,909 of S1's payment.
    assert_eq!(dom(&b, 0, false), (264_909, 264_908, RATE_ONE));
    let post = check(&mut b, "gw1 post");
    assert_eq!(
        post,
        Atoms {
            v: 2_000_000_200_000,
            c: 1_999_999_897_500,
            i: 0,
            p: 0,
            bfresh: 302_500,
            r: 0
        }
    );
}

/// Order independence: the honest order and the mid-way-refresh order (a permissionless keeper
/// action between the moves) give L the same 37,591 and S0's domain the same full backing, with
/// identical prices, and L walks out with exactly 37,591 either way.
#[test]
fn gw2_refresh_order_does_not_decide_l_terminal_value() {
    let mut honest = selective_bankruptcy_book(0, 6, 2);
    honest.refresh(L).unwrap();
    let mut mid = book_l_refreshed_mid(0);
    mid.refresh(L).unwrap();

    assert_eq!(l_equity(&honest), 37_591);
    assert_eq!(l_equity(&mid), 37_591);
    assert_eq!(
        (mid.accounts[L].capital.get(), mid.accounts[L].pnl.get()),
        (37_591, 0),
        "mid-way order unchanged by the fix"
    );
    assert_eq!(dom(&mid, 0, false), (264_909, 264_908, RATE_ONE));
    assert_eq!(
        dom(&honest, 0, false),
        dom(&mid, 0, false),
        "S0 equally backed"
    );
    assert_eq!(check(&mut honest, "gw2 honest").r, 0);
    assert_eq!(check(&mut mid, "gw2 mid").r, 0);
    assert_eq!(atoms(&mid).bfresh, 264_909);

    let out_honest = exit_l(&mut honest, "gw2 honest");
    let out_mid = exit_l(&mut mid, "gw2 mid");
    assert_eq!((out_honest, out_mid), (37_591, 37_591), "same money out");
    assert_eq!(atoms(&honest).r, 0);
    assert_eq!(atoms(&mid).r, 0);
}

/// Where the atoms go now: L's debt is paid by its gain, so tag 130 has no deficit to charge
/// (insurance not drawn and not worsened, vs the control which still charges 64,909 exactly as
/// before); S0's claim is backed in full; the 37,591 left in (1,Short) is L's, and once L takes it
/// nothing is left in that domain to lapse into R at bucket expiry.
#[test]
fn gw3_no_stranded_payment_and_insurance_not_worsened() {
    for ins0 in [0u128, 1_000_000] {
        let label = format!("ins0={ins0}");
        // Control: no gain at all -> L carries -64,909 and tag 130 charges it (insurance or B).
        // UNCHANGED by the fix.
        let mut ctl = selective_bankruptcy_book(ins0, 6, 0);
        ctl.refresh(L).unwrap();
        assert_eq!(ctl.accounts[L].pnl.get(), -64_909, "{label}");
        let c130 = ctl.close_leg(L, 0).unwrap();
        assert_eq!(
            c130.insurance_used + c130.residual_booked,
            64_909,
            "{label}: control charges the deficit"
        );
        assert_eq!(charged(&c130), 64_909, "{label}: control");
        if ins0 != 0 {
            assert_eq!(
                c130.insurance_used, 64_909,
                "{label}: control draws insurance"
            );
        }
        check(&mut ctl, &format!("{label} ctl"));

        let mut b = selective_bankruptcy_book(ins0, 6, 2);
        b.refresh(L).unwrap();
        check(&mut b, &format!("{label}: after L refresh"));
        let o = b.close_leg(L, 0).unwrap();
        assert_eq!(
            (o.insurance_used, o.residual_booked, o.explicit_loss),
            (0, 0, 0),
            "{label}: L's debt was paid by its own gain, nothing to charge"
        );
        assert_eq!(
            b.header.insurance.get(),
            ins0,
            "{label}: insurance not worsened"
        );
        check(&mut b, &format!("{label}: after tag 130 L"));
        // The 37,591 left in (1,Short) backs L's claim: not withdrawable by anyone else.
        assert_eq!(dom(&b, 1, true), (37_591, 37_591, RATE_ONE), "{label}");
        assert_eq!(
            b.m()
                .withdraw_fresh_counterparty_backing_not_atomic(DOM_L_GAIN_SRC, 1),
            Err(V16Error::LockActive),
            "{label}: L's backing is not anybody's withdrawal"
        );
        b.close_leg(S0, 0).unwrap();
        check(&mut b, &format!("{label}: after tag 130 S0"));
        assert_eq!(b.accounts[S0].pnl.get(), 264_908, "{label}: S0 face claim");
        assert!(
            dom(&b, 0, false).0 >= 264_908,
            "{label}: ...fully backed ({:?})",
            dom(&b, 0, false)
        );
        // L takes its 37,591; then (1,Short) holds nothing for its bucket to lapse into R.
        let out = exit_l(&mut b, &label);
        assert_eq!(out, 37_591, "{label}: L withdraws capital + gain - loss");
        assert_eq!(
            (dom(&b, 1, true).0, dom(&b, 1, true).1),
            (0, 0),
            "{label}: (1,Short) fully paid out to its owner"
        );
        let before = atoms(&b);
        let to = b.slot.max(40);
        idle_to(&mut b, to);
        let s = b.slot;
        // Expiry has nothing to lapse (an empty bucket may refuse the call; either way R is flat).
        let _ = b
            .m()
            .expire_source_backing_bucket_not_atomic(DOM_L_GAIN_SRC, s);
        let after = check(&mut b, &format!("{label}: after expiry"));
        assert_eq!(after.r - before.r, 0, "{label}: nothing lapses into R");
        assert_eq!(after.r, 0, "{label}: R stays 0");
        assert_eq!(b.header.insurance.get(), ins0, "{label}: insurance intact");
    }
}

/// The order-independent outcome (Toly's Lean 08abab6). FAILED on e0f4a026 / ee9e9192 (left 0).
#[test]
fn gw4_honest_refresh_keeps_l_net_equity() {
    let mut b = selective_bankruptcy_book(0, 6, 2);
    b.refresh(L).unwrap();
    assert_eq!(l_equity(&b), 37_591, "L should keep capital + gain - loss");
    assert_eq!(
        dom(&b, 0, false).0,
        264_909,
        "S0's domain should be fully backed"
    );
    assert_eq!(atoms(&b).r, 0);
}

/// Loss of L's 1,000-unit asset-0 long after 7 falls of 5% (rounded up), and S0's matching face.
const L_LOSS_7_FALLS: i128 = 301_663;

/// Gain short of the debt (7 falls, 1 rise: loss 301,663 vs capital 200,000 + gain 50,000). All
/// of S1's 50,000 pays L's debt and is booked to (0,Long); L still owes 51,663, which tag 130
/// charges exactly like the control does (insurance, else B), so S0's domain ends fully covered.
/// Before the fix the 50,000 stayed unowned in (1,Short) and S0's domain stayed short by it.
#[test]
fn gw5_gain_short_of_debt_pays_all_it_has_to_the_loss_domain() {
    for ins0 in [0u128, 1_000_000] {
        let label = format!("ins0={ins0}");
        let mut b = selective_bankruptcy_book_with(200_000, ins0, 7, 1);
        assert_eq!(dom(&b, 1, true), (50_000, 0, RATE_ONE), "{label}: S1 paid");
        b.refresh(L).unwrap();
        check(&mut b, &format!("{label}: after L refresh"));
        let owed = L_LOSS_7_FALLS - 200_000 - 50_000;
        assert_eq!(owed, 51_663);
        assert_eq!(
            (b.accounts[L].capital.get(), b.accounts[L].pnl.get()),
            (0, -owed),
            "{label}: L owes loss - capital - gain"
        );
        assert_eq!(
            dom(&b, 1, true),
            (0, 0, RATE_ONE),
            "{label}: nothing stranded"
        );
        assert_eq!(
            dom(&b, 0, false).0,
            250_000,
            "{label}: capital + gain booked"
        );
        let mut mid = book_l_refreshed_mid_with(200_000, ins0, 7, 1);
        mid.refresh(L).unwrap();
        check(&mut mid, &format!("{label}: mid"));
        assert_eq!(l_equity(&b), l_equity(&mid), "{label}: order independent");
        assert_eq!(dom(&b, 0, false), dom(&mid, 0, false), "{label}");
        let o = b.close_leg(L, 0).unwrap();
        assert_eq!(
            charged(&o),
            owed as u128,
            "{label}: the true deficit is charged"
        );
        if ins0 != 0 {
            assert_eq!(o.insurance_used, owed as u128, "{label}: from insurance");
        }
        let a = check(&mut b, &format!("{label}: after tag 130 L"));
        // The insurance draw (if any) is held as junior support for S0's claims, exactly as in
        // the no-gain control; nothing else reaches R.
        assert_eq!(a.r, o.insurance_used as i128, "{label}");
    }
}

/// The netting kernel no longer counts the same support twice, and (fix429, council L1) the
/// test pins exact values. W holds an earlier claim on (1,Short) that S1 has only partly backed
/// (S1 refreshed after the first rise only), so the pool is below rate 1 when L arrives owing
/// 101,663. Before A1-38 the kernel kept the support-matched face as well as spending its support
/// (L credited twice from W's backing); A1-38 then spent L's gain at the transient rate (L -1,663,
/// fair +837, the rest stranded). Now L's gain waits: the refresh changes nothing but L's own
/// loss leg (capital 200,000 into (0,Long)), W's claim and the pool are untouched, and once S1
/// has paid, L is credited at par to exactly 837.
#[test]
fn gw6_partial_support_is_not_counted_twice() {
    let mut b = Book::build(200_000, [0, 0], true);
    b.step(1, true);
    b.refresh(S1).unwrap(); // S1 pays the first 5% for both longs
    b.refresh(W).unwrap(); // W registers its first-step claim
    b.step(1, true);
    b.refresh(W).unwrap(); // W's claim grows; S1 has not paid the second step yet
    for _ in 0..7 {
        b.step(0, false);
    }
    b.refresh(S0).unwrap();
    b.recover(0);
    let d3 = dom(&b, 1, true);
    assert_eq!(
        d3,
        (100_000, 102_500, 975_609_756_097),
        "(1,Short) partly backed"
    );
    let w_before = (b.accounts[W].capital.get(), b.accounts[W].pnl.get());
    assert_eq!(w_before.1, 102_500);
    let pre = indep(&mut b, "gw6 pre");

    b.refresh(L).unwrap();
    let post = indep(&mut b, "gw6 post");
    assert_eq!(
        (post.capital[L], post.pnl[L]),
        (0, 200_000 - L_LOSS_7_FALLS),
        "L's capital paid its loss; the debt waits for the gain"
    );
    assert!(
        l_gain_pending(&b),
        "the gain is not spent at the transient rate"
    );
    assert_eq!(dom(&b, 1, true), d3, "W's pool untouched");
    assert_eq!((post.capital[W], post.pnl[W]), w_before, "W untouched");
    assert_eq!(
        post.fresh[0],
        pre.fresh[0] + 200_000,
        "L's capital booked to (0,Long)"
    );
    assert_eq!(post.vault, pre.vault);
    assert_eq!(post.r, pre.r, "nothing pushed into R");

    b.refresh(S1).unwrap();
    b.refresh(L).unwrap();
    let end = indep(&mut b, "gw6 end");
    assert_eq!(
        (end.capital[L], end.pnl[L]),
        (0, 837),
        "200,000 + 102,500 - 301,663"
    );
    assert_eq!(
        dom(&b, 1, true),
        (103_337, 103_337, RATE_ONE),
        "W 102,500 + L 837, all owned"
    );
    assert_eq!(
        dom(&b, 0, false),
        (301_663, 301_662, RATE_ONE),
        "S0 fully backed"
    );
    assert_eq!(end.r, 0);
}

// ---------------------------------------------------------------------------------------------
// fix429 (v22fix, 2026-12-08), council gainfix429 H1/M3/L1/L3: the result must not depend on the
// refresh order. Toly's Lean 08abab6 `realizeWinnerPnl` (Program.lean:592-608) leaves a gain the
// pool cannot cover PENDING until the losers settle into R_m; it never burns it. Here a plain
// refresh (or the refresh crank) leaves a K/F gain leg that cannot pay the account's debt in full
// at rate 1 from fresh counterparty backing UNSETTLED (the gain stays in the leg, exactly as if the
// leg had not been touched), and the next refresh after the losers have paid credits it. Every
// test below compares an adversarial order with the honest order (losers first) on exact values.
// ---------------------------------------------------------------------------------------------

/// Number of source domains in the 2-asset book: (0,Long)=0, (0,Short)=1, (1,Long)=2, (1,Short)=3.
const DOMAINS: usize = 4;

/// Everything a refresh order could change. Read field by field from the accounts and the
/// per-domain states, never from the header's own aggregates.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fin {
    capital: Vec<u128>,
    pnl: Vec<i128>,
    insurance: u128,
    vault: u128,
    fresh: [u128; DOMAINS],
    claims: [u128; DOMAINS],
    r: i128,
}

fn dom_idx(b: &Book, d: usize) -> (u128, u128, u128) {
    dom(b, d / 2, d % 2 == 1)
}

fn fin(b: &Book) -> Fin {
    let mut fresh = [0u128; DOMAINS];
    let mut claims = [0u128; DOMAINS];
    for d in 0..DOMAINS {
        let (f, c, _) = dom_idx(b, d);
        fresh[d] = f;
        claims[d] = c;
    }
    Fin {
        capital: b.accounts.iter().map(|a| a.capital.get()).collect(),
        pnl: b.accounts.iter().map(|a| a.pnl.get()).collect(),
        insurance: b.header.insurance.get(),
        vault: b.header.vault.get(),
        fresh,
        claims,
        r: atoms(b).r,
    }
}

/// Atoms sitting in a domain above its registered claims (no owner): they lapse into R at
/// bucket expiry. Fresh backing is whole atoms and claims round down, so the honest order
/// leaves 1 atom of rounding dust in (0,Long) (S0's face 264,908 vs L's loss 264,909 rounded
/// up); every comparison below is against the honest order, not against 0.
fn unowned(f: &Fin) -> u128 {
    (0..DOMAINS)
        .map(|d| f.fresh[d].saturating_sub(f.claims[d]))
        .sum()
}

/// Conservation that is NOT the definition of R (council L1): every term is read independently
/// and compared with a ground truth the test keeps itself. V == what was deposited less what was
/// withdrawn; C == sum of the accounts' capital; Bfresh == sum of the per-domain fresh backing;
/// then V == C + I + P + Bfresh + R with R >= 0 (nothing is created).
fn indep(b: &mut Book, label: &str) -> Fin {
    let h = b.header;
    let v = h.vault.get();
    assert_eq!(v, b.deposited, "{label}: V == deposits - withdrawals");
    let c: u128 = b.accounts.iter().map(|a| a.capital.get()).sum();
    assert_eq!(h.c_tot.get(), c, "{label}: C == sum of capital");
    let f = fin(b);
    let bfresh: u128 = f.fresh.iter().sum();
    assert_eq!(
        h.source_fresh_backing_total_num.get() / BOUND_SCALE,
        bfresh,
        "{label}: Bfresh == sum of the domains' fresh backing"
    );
    let i = h.insurance.get();
    let p = h.backing_provider_earnings_total.get();
    let r = v as i128 - (c + i + p + bfresh) as i128;
    assert!(
        r >= 0,
        "{label}: R >= 0 (V {v} < C {c} + I {i} + P {p} + Bfresh {bfresh})"
    );
    assert_eq!(f.r, r, "{label}: R");
    b.conservation(label);
    f
}

/// L's asset-1 leg still holds its K/F gain: its snapshot has not moved since the trade.
fn l_gain_pending(b: &Book) -> bool {
    let leg = b.accounts[L]
        .legs
        .iter()
        .map(|l| l.try_to_runtime().unwrap())
        .find(|l| l.active && l.asset_index == 1)
        .unwrap();
    leg.k_snap != b.asset(1).k_long
}

/// H1 (attacker atk1, trader T1, risk r1): L refreshed BEFORE S1 has paid. Before this fix L
/// ended at 0 and S1's later 102,500 sat unowned in (1,Short) (lapsing to R) with (0,Long)
/// 64,908 short. Now the refresh leaves the gain pending; once S1 pays, the next refresh gives
/// exactly the honest result: L 37,591, S1's payment owned, (0,Long) fully backed, R 0.
#[test]
fn gw7_l_refreshed_before_s1_pays_keeps_the_gain_pending() {
    for ins in [[0u128, 0], [1_000_000, 1_000_000]] {
        let label = format!("ins={ins:?}");
        let mut b = Book::new(200_000, ins);
        b.step(1, true);
        b.step(1, true);
        for _ in 0..6 {
            b.step(0, false);
        }
        b.refresh(S0).unwrap();
        b.recover(0);
        indep(&mut b, &format!("{label}: pre"));
        b.refresh(L).unwrap();
        let mid = indep(&mut b, &format!("{label}: after L (S1 unpaid)"));
        assert_eq!(
            (mid.capital[L], mid.pnl[L]),
            (0, -64_909),
            "{label}: capital paid the loss, the debt waits for the gain"
        );
        assert!(
            l_gain_pending(&b),
            "{label}: the gain stays pending in its leg"
        );
        assert_eq!(
            dom(&b, 1, true),
            (0, 0, RATE_ONE),
            "{label}: nothing burned"
        );
        assert_eq!(dom(&b, 0, false), (200_000, 264_908, 754_979_087_079));
        // A second refresh before S1 pays changes nothing, and neither does the refresh crank
        // (what a keeper runs): both leave the gain pending.
        b.refresh(L).unwrap();
        assert_eq!(fin(&b), mid, "{label}: idempotent while S1 has not paid");
        let (slot, p1) = (b.slot, b.p[1]);
        let crank = b.tx(L, |m, a| {
            m.permissionless_crank_not_atomic(
                a,
                percolator::PermissionlessCrankRequestV16 {
                    now_slot: slot,
                    asset_index: 1,
                    effective_price: p1,
                    funding_rate_e9: 0,
                    action: percolator::PermissionlessCrankActionV16::Refresh,
                },
            )
        });
        assert!(crank.is_ok(), "{label}: refresh crank {crank:?}");
        assert!(
            l_gain_pending(&b),
            "{label}: the crank leaves it pending too"
        );
        assert_eq!(fin(&b), mid, "{label}: crank changed nothing");
        b.refresh(S1).unwrap();
        indep(&mut b, &format!("{label}: after S1"));
        assert_eq!(dom(&b, 1, true), (102_500, 0, RATE_ONE), "{label}: S1 paid");
        b.refresh(L).unwrap();
        let end = indep(&mut b, &format!("{label}: after 2nd L"));
        assert!(!l_gain_pending(&b), "{label}: credited");
        assert_eq!((end.capital[L], end.pnl[L]), (0, 37_591), "{label}");
        assert_eq!(
            dom(&b, 1, true),
            (37_591, 37_591, RATE_ONE),
            "{label}: owned"
        );
        assert_eq!(dom(&b, 0, false), (264_909, 264_908, RATE_ONE), "{label}");
        assert_eq!(end.r, 0, "{label}: nothing in R");
        assert_eq!(
            end.insurance,
            ins[0] + ins[1],
            "{label}: insurance untouched"
        );

        let mut h = Book::new(200_000, ins);
        h.step(1, true);
        h.step(1, true);
        for _ in 0..6 {
            h.step(0, false);
        }
        h.refresh(S0).unwrap();
        h.refresh(S1).unwrap();
        h.recover(0);
        h.refresh(L).unwrap();
        assert_eq!(end, fin(&h), "{label}: identical to the honest order");

        // ...and L walks out with exactly 37,591; nothing lapses into R afterwards.
        let o = b.close_leg(L, 0).unwrap();
        assert_eq!(charged(&o), 0, "{label}: no deficit left to charge");
        let out = exit_l(&mut b, &label);
        assert_eq!(out, 37_591, "{label}");
        assert_eq!(
            dom(&b, 1, true).0,
            0,
            "{label}: (1,Short) paid out to its owner"
        );
        let to = b.slot.max(40);
        idle_to(&mut b, to);
        let s = b.slot;
        let _ = b
            .m()
            .expire_source_backing_bucket_not_atomic(DOM_L_GAIN_SRC, s);
        let after = indep(&mut b, &format!("{label}: after expiry"));
        assert_eq!(after.r, 0, "{label}: nothing lapses into R");
        assert_eq!(after.insurance, ins[0] + ins[1], "{label}");
    }
}

/// H1 (risk r4): S1 has paid only the first of the two rises (50,000 of 102,500) when L is
/// refreshed. Before: 50,000 paid toward the debt, the other 52,500 of face netted/burned, L 0,
/// S1's later 52,500 unowned. Now the gain waits for the rest, then gives the honest result.
#[test]
fn gw8_partial_s1_payment_waits_then_credits_in_full() {
    for ins in [[0u128, 0], [1_000_000, 1_000_000]] {
        let label = format!("ins={ins:?}");
        let mut b = Book::new(200_000, ins);
        b.step(1, true);
        b.refresh(S1).unwrap();
        b.step(1, true);
        for _ in 0..6 {
            b.step(0, false);
        }
        b.refresh(S0).unwrap();
        b.recover(0);
        assert_eq!(
            dom(&b, 1, true),
            (50_000, 0, RATE_ONE),
            "{label}: half paid"
        );
        b.refresh(L).unwrap();
        let mid = indep(&mut b, &format!("{label}: after L"));
        assert_eq!((mid.capital[L], mid.pnl[L]), (0, -64_909), "{label}");
        assert!(l_gain_pending(&b), "{label}");
        assert_eq!(
            dom(&b, 1, true),
            (50_000, 0, RATE_ONE),
            "{label}: untouched"
        );
        b.refresh(S1).unwrap();
        b.refresh(L).unwrap();
        let end = indep(&mut b, &format!("{label}: end"));
        assert_eq!((end.capital[L], end.pnl[L]), (0, 37_591), "{label}");
        assert_eq!(dom(&b, 1, true), (37_591, 37_591, RATE_ONE), "{label}");
        assert_eq!(dom(&b, 0, false), (264_909, 264_908, RATE_ONE), "{label}");
        assert_eq!(end.r, 0, "{label}");
        let mut h = selective_bankruptcy_book_with(200_000, 0, 6, 2);
        if ins != [0, 0] {
            h = Book::new(200_000, ins);
            h.step(1, true);
            h.step(1, true);
            for _ in 0..6 {
                h.step(0, false);
            }
            h.refresh(S0).unwrap();
            h.refresh(S1).unwrap();
            h.recover(0);
        }
        h.refresh(L).unwrap();
        assert_eq!(end, fin(&h), "{label}: identical to the honest order");
    }
}

/// Book with W (an earlier claimant of (1,Short)) where S1 has paid `paid` of `rises` 5% rises
/// and W registered its claim after each paid rise; asset 0 then falls `falls` times, S0 settles
/// and asset 0 goes to Recovery. L is not touched.
fn thin_pool_book(ins: [u128; 2], rises: usize, paid: usize, falls: usize) -> Book {
    let mut b = Book::build(200_000, ins, true);
    for i in 0..rises {
        b.step(1, true);
        if i < paid {
            b.refresh(S1).unwrap();
        }
        b.refresh(W).unwrap();
    }
    for _ in 0..falls {
        b.step(0, false);
    }
    b.refresh(S0).unwrap();
    b.recover(0);
    b
}

/// M3 (lp_p1 / lp_p3 / trader T2) and L1 (gw6 exact): an earlier claimant W on a partly paid
/// pool. Before: L's gain was spent at the transient stored rate (< 1), L ended at -1,663 (fair
/// +837), tag 130 drew 1,663 from insurance and up to 57,626 later sat unowned in (1,Short).
/// Now L's gain waits while the pool is below rate 1 and is credited at par once S1 has paid:
/// L ends at exactly 200,000 + 102,500 - 301,663 = 837 (two rises) in either order, tag 130
/// charges nothing, and (1,Short)'s backing equals its claims.
#[test]
fn gw10_earlier_claimant_on_a_partly_paid_pool() {
    for (rises, gain) in [(2usize, 102_500i128), (3, 157_625)] {
        for ins in [[1_000_000u128, 1_000_000], [10_000_000, 0]] {
            let label = format!("rises={rises} ins={ins:?}");
            let fair = 200_000 + gain - L_LOSS_7_FALLS;
            // Adversarial: L refreshed while (1,Short) is partly paid.
            let mut b = thin_pool_book(ins, rises, 1, 7);
            let (f0, c0, r0) = dom(&b, 1, true);
            assert!(
                f0 != 0 && r0 < RATE_ONE && f0 < c0,
                "{label}: partly paid {f0} {c0} {r0}"
            );
            let w_before = (b.accounts[W].capital.get(), b.accounts[W].pnl.get());
            b.refresh(L).unwrap();
            let mid = indep(&mut b, &format!("{label}: after L"));
            assert_eq!(
                (mid.capital[L], mid.pnl[L]),
                (0, -101_663),
                "{label}: debt waits"
            );
            assert!(l_gain_pending(&b), "{label}");
            assert_eq!(dom(&b, 1, true), (f0, c0, r0), "{label}: pool untouched");
            assert_eq!(
                (mid.capital[W], mid.pnl[W]),
                w_before,
                "{label}: W untouched"
            );
            b.refresh(S1).unwrap();
            b.refresh(W).unwrap();
            b.refresh(L).unwrap();
            let end = indep(&mut b, &format!("{label}: end"));
            assert_eq!(
                (end.capital[L], end.pnl[L]),
                (0, fair),
                "{label}: L == fair"
            );
            let (f1, c1, r1) = dom(&b, 1, true);
            assert_eq!(
                (f1, r1),
                (c1, RATE_ONE),
                "{label}: no unowned atoms in (1,Short)"
            );
            assert_eq!(end.pnl[W], gain, "{label}: W keeps its whole gain");
            assert_eq!(end.r, 0, "{label}");
            let o = b.close_leg(L, 0).unwrap();
            assert_eq!(charged(&o), 0, "{label}: no deficit, insurance not drawn");
            assert_eq!(b.header.insurance.get(), ins[0] + ins[1], "{label}");
            // Honest: S1 pays first.
            let mut h = thin_pool_book(ins, rises, 1, 7);
            h.refresh(S1).unwrap();
            h.refresh(W).unwrap();
            h.refresh(L).unwrap();
            assert_eq!(end, fin(&h), "{label}: identical to the honest order");
        }
    }
}

/// Every order of the three refreshes that matter (L, W, S1) on a pool S1 has not paid at all,
/// two winners: the final state after a settling pass is identical, with W and L both whole.
#[test]
fn gw9_two_winners_every_refresh_order() {
    let orders: [[usize; 3]; 6] = [
        [L, W, S1],
        [L, S1, W],
        [W, L, S1],
        [W, S1, L],
        [S1, L, W],
        [S1, W, L],
    ];
    for ins in [[0u128, 0], [1_000_000, 1_000_000]] {
        let mut reference: Option<Fin> = None;
        for order in orders {
            let label = format!("ins={ins:?} order={order:?}");
            let mut b = Book::build(200_000, ins, true);
            b.step(1, true);
            b.step(1, true);
            for _ in 0..6 {
                b.step(0, false);
            }
            b.refresh(S0).unwrap();
            b.recover(0);
            for who in order {
                b.refresh(who).unwrap();
                indep(&mut b, &format!("{label}: after {who}"));
            }
            for who in [S1, W, L] {
                b.refresh(who).unwrap();
            }
            let f = indep(&mut b, &format!("{label}: settled"));
            assert_eq!((f.capital[L], f.pnl[L]), (0, 37_591), "{label}");
            assert_eq!(f.pnl[W], 102_500, "{label}");
            assert_eq!(dom(&b, 1, true), (140_091, 140_091, RATE_ONE), "{label}");
            assert_eq!(f.r, 0, "{label}");
            match &reference {
                None => reference = Some(f),
                Some(r) => assert_eq!(&f, r, "{label}: order independent"),
            }
        }
    }
}

/// atk2 (attacker): two winners on a partly paid pool, W first vs L first. Before: W-first left
/// L at 35,968 and 1,623 atoms unowned. Now both orders end identical, L 37,591.
#[test]
fn gw11_winner_refresh_order_strands_nothing() {
    let run = |l_first: bool| {
        let mut b = Book::build(200_000, [1_000_000, 1_000_000], true);
        b.step(1, true);
        b.refresh(S1).unwrap();
        b.step(1, true);
        for _ in 0..6 {
            b.step(0, false);
        }
        b.refresh(S0).unwrap();
        b.recover(0);
        let first = if l_first { [L, W] } else { [W, L] };
        for who in first {
            b.refresh(who).unwrap();
            indep(&mut b, &format!("l_first={l_first} after {who}"));
        }
        b.refresh(S1).unwrap();
        b.refresh(L).unwrap();
        b.refresh(W).unwrap();
        indep(&mut b, &format!("l_first={l_first} end"))
    };
    let a = run(true);
    let c = run(false);
    assert_eq!(a, c, "winner refresh order");
    assert_eq!((a.capital[L], a.pnl[L]), (0, 37_591));
    assert_eq!(unowned(&a), unowned(&c));
    assert_eq!(
        a.fresh[DOM_L_GAIN_SRC], a.claims[DOM_L_GAIN_SRC],
        "(1,Short) fully owned"
    );
}

/// Product call (decision file, NEEDS KHUBAIR): tag 130 on L's dead leg while L's gain is still
/// pending (L refreshed, S1 not yet paid) charges L's debt exactly as tag 130 always did on an
/// account whose gain leg is unsettled (Lean ClearDeadLeg :1847-1887 writes the shortfall off;
/// the gain stays pending, realizeWinnerPnl). The pending refresh adds no new outcome: the state
/// is identical to tag 130 with no refresh of L at all (base behaviour, unchanged here).
#[test]
fn gw12_tag130_while_the_gain_is_pending_equals_tag130_without_a_refresh() {
    let ins = [1_000_000u128, 1_000_000];
    let book = || {
        let mut b = Book::new(200_000, ins);
        b.step(1, true);
        b.step(1, true);
        for _ in 0..6 {
            b.step(0, false);
        }
        b.refresh(S0).unwrap();
        b.recover(0);
        b
    };
    let mut a = book();
    a.refresh(L).unwrap();
    assert!(l_gain_pending(&a));
    let oa = a.close_leg(L, 0).unwrap();
    let mut c = book();
    let oc = c.close_leg(L, 0).unwrap();
    assert_eq!(oa.insurance_used, 64_909);
    assert_eq!(oc.insurance_used, 64_909);
    for b in [&mut a, &mut c] {
        b.refresh(S1).unwrap();
        b.refresh(L).unwrap();
    }
    let fa = indep(&mut a, "refresh-then-130");
    let fc = indep(&mut c, "130-only");
    assert_eq!(fa, fc);
    assert_eq!((fa.capital[L], fa.pnl[L]), (0, 102_500));
    assert_eq!(
        dom(&a, 1, true),
        (102_500, 102_500, RATE_ONE),
        "S1's payment owned by L"
    );
    assert_eq!(fa.insurance, ins[0] + ins[1] - 64_909);
}

/// Forced settlement (council L3 / C8 fallback, spec §11.1 D16): a forced path (here the
/// permissionless fee sync; also liquidation, position actions, tag 130, SettleB) settles every
/// leg at once, so a gain that is still waiting is settled with the support it has. S1 has paid
/// only half: adf5cb64 values the gain at the 50,000 S1
/// paid, that pays 50,000 of L's 64,909 debt (booked to (0,Long)), and the unsupported 52,500 of
/// face is KEPT: 14,909 nets against the rest of the debt (fork rule 9a681a69) and 37,591 stays
/// L's claim. L's own value is the honest 37,591 (before fix429 the kernel burned the 37,591 and
/// L ended at 0). The departure that remains: S1's later 52,500 meets only 37,591 of claims, so
/// 14,909 sits in (1,Short) under no claim (lapses into R) and (0,Long) stays 14,908 short.
#[test]
fn gw13_forced_settlement_keeps_the_unsupported_face() {
    let mut b = Book::new(200_000, [1_000_000, 1_000_000]);
    b.step(1, true);
    b.refresh(S1).unwrap();
    b.step(1, true);
    for _ in 0..6 {
        b.step(0, false);
    }
    b.refresh(S0).unwrap();
    b.recover(0);
    b.refresh(L).unwrap();
    assert!(l_gain_pending(&b));
    // A forced settlement of L alone (the permissionless fee sync settles every leg first; S1,
    // the loser, is not touched and has still paid only half).
    let to = b.slot + 1;
    idle_to(&mut b, to);
    let now = b.slot;
    b.tx(L, |m, a| m.sync_account_fee_to_slot_not_atomic(a, now, 0))
        .unwrap();
    let f = indep(&mut b, "gw13 after forced settle");
    assert!(!l_gain_pending(&b));
    assert_eq!(
        f.capital[L] as i128 + f.pnl[L],
        37_591,
        "L keeps capital + gain - loss"
    );
    assert_eq!(
        dom(&b, 0, false).0,
        250_000,
        "200,000 capital + 50,000 support booked"
    );
    b.refresh(S1).unwrap();
    let g = indep(&mut b, "gw13 after S1 pays");
    let (fresh, claims, _) = dom(&b, 1, true);
    assert_eq!(
        fresh - claims,
        14_909,
        "the netted face's backing has no owner (D16)"
    );
    assert_eq!(g.capital[L] as i128 + g.pnl[L], 37_591);
}

/// Site 1 (spec §11.1 D16, pinned departure): L is refreshed BETWEEN the moves while S1 has not
/// paid, so its gain is registered as an unbacked claim (L has no debt then: nothing waits); the
/// loss then arrives at an account holding that face. Capital pays first and keeps the face
/// (#457 step 3); the tail nets 1:1 against the unbacked face (9a681a69). L's own value is the
/// honest 37,591, but S1's later payment for the netted 64,909 meets no claim in (1,Short).
#[test]
fn gw14_site1_mid_refresh_before_s1_pays_is_the_recorded_departure() {
    let mut b = Book::new(200_000, [1_000_000, 1_000_000]);
    b.step(1, true);
    b.step(1, true);
    b.refresh(L).unwrap(); // L registers 102,500 unbacked (S1 has not paid)
    assert_eq!(b.accounts[L].pnl.get(), 102_500);
    for _ in 0..6 {
        b.step(0, false);
    }
    b.refresh(S0).unwrap();
    b.recover(0);
    b.refresh(L).unwrap();
    b.refresh(S1).unwrap();
    b.refresh(L).unwrap();
    let f = indep(&mut b, "gw14");
    assert_eq!(
        f.capital[L] as i128 + f.pnl[L],
        37_591,
        "L's value is the honest one"
    );
    let (fresh, claims, _) = dom(&b, 1, true);
    assert_eq!(
        fresh - claims,
        64_909,
        "the netted face's backing has no owner (D16)"
    );
}

/// fix429 liveness (spec §11.1 D16): a gain waits only while its source domain's losers can still
/// pay in. S1 (deposit 100,000, the initial margin) is bankrupt after 4 rises: it pays its
/// 100,000 and owes the rest. Once S1 has settled no loser of (1,Short) is stale, so L's gain no
/// longer waits for backing that cannot come: the refresh consumes the 100,000 for L's debt
/// (booked to (0,Long)), the other 1,663 of debt nets 1:1 against the unsupported face, and L
/// keeps 200,000 + 215,506 - 301,663 = 113,843. Before S1 settles, L waits.
#[test]
fn gw15_gain_does_not_wait_once_no_loser_can_pay() {
    let mut b = Book::build_s1(200_000, [1_000_000, 1_000_000], false, 100_000);
    for _ in 0..4 {
        b.step(1, true);
    }
    for _ in 0..7 {
        b.step(0, false);
    }
    b.refresh(S0).unwrap();
    b.recover(0);
    b.refresh(L).unwrap();
    assert!(l_gain_pending(&b), "S1 is stale: L waits");
    b.refresh(S1).unwrap();
    indep(&mut b, "gw15 after S1");
    assert_eq!(dom(&b, 1, true).0, 100_000, "all S1 could pay");
    b.refresh(L).unwrap();
    let f = indep(&mut b, "gw15 after L");
    assert!(!l_gain_pending(&b), "nothing more can arrive: L settles");
    assert_eq!((f.capital[L], f.pnl[L]), (0, 113_843));
    assert_eq!(
        dom(&b, 0, false).0,
        300_000,
        "capital + S1's 100,000 booked to (0,Long)"
    );
}

mod prop {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 48, .. ProptestConfig::default() })]

        /// Refresh-order independence over amounts: L's capital, how far asset 0 falls and asset 1
        /// rises, and insurance. Honest order (L refreshed only at the end) and mid-way order (L
        /// refreshed between the moves) must give L the same equity and S0's domain the same
        /// backing; nothing is left unowned in (1,Short); R never goes negative and stays 0 here;
        /// conservation holds at every step.
        #[test]
        fn prop_refresh_order_independent(
            l_dep in 200_000u128..600_000,
            falls in 1usize..=7,
            rises in 0usize..=3,
            ins0 in prop_oneof![Just(0u128), Just(1_000_000u128)],
        ) {
            let mut honest = selective_bankruptcy_book_with(l_dep, ins0, falls, rises);
            check(&mut honest, "honest pre");
            honest.refresh(L).unwrap();
            let h = check(&mut honest, "honest post");
            let mut mid = book_l_refreshed_mid_with(l_dep, ins0, falls, rises);
            check(&mut mid, "mid pre");
            mid.refresh(L).unwrap();
            let m = check(&mut mid, "mid post");

            prop_assert_eq!(l_equity(&honest), l_equity(&mid));
            prop_assert_eq!(dom(&honest, 0, false).0, dom(&mid, 0, false).0);
            prop_assert_eq!(dom(&honest, 0, false).1, dom(&mid, 0, false).1);
            let d3 = dom(&honest, 1, true);
            prop_assert_eq!(d3.0, d3.1, "(1,Short) backing == its claims: nothing unowned");
            prop_assert_eq!(h.r, 0);
            prop_assert_eq!(m.r, 0);
            prop_assert_eq!(h.v, m.v);
            prop_assert_eq!(honest.header.insurance.get(), mid.header.insurance.get());
        }
    }

    /// The refresh order of the four accounts once both moves have happened.
    fn perm(n: usize, k: usize) -> Vec<usize> {
        let mut pool: Vec<usize> = (0..n).collect();
        let mut out = Vec::with_capacity(n);
        let mut k = k;
        for m in (1..=n).rev() {
            out.push(pool.remove(k % m));
            k /= m;
        }
        out
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 96, .. ProptestConfig::default() })]

        /// fix429: order independence over EVERY permutation of the refresh order of L, S0, S1
        /// (and W) after the moves, over amounts (L's capital, falls, rises, how many rises S1
        /// had already paid, whether W holds an earlier claim) with non-zero insurance on both
        /// assets. After a settling pass every order ends in exactly the honest order's state
        /// (each account's capital and PnL, every domain's backing and claims, insurance, R),
        /// with the independent conservation check after every single refresh.
        #[test]
        fn prop_every_refresh_order_ends_identical(
            l_dep in 200_000u128..400_000,
            falls in 1usize..=7,
            rises in 1usize..=3,
            paid in 0usize..=3,
            with_w in any::<bool>(),
            recover in any::<bool>(),
            ins0 in 1u128..5_000_000,
            ins1 in 1u128..5_000_000,
            k in 0usize..24,
        ) {
            let paid = paid.min(rises);
            let n = if with_w { 4 } else { 3 };
            let order = perm(n, k);
            let build = || {
                let mut b = Book::build(l_dep, [ins0, ins1], with_w);
                for i in 0..rises {
                    b.step(1, true);
                    if i < paid {
                        b.refresh(S1).unwrap();
                        if with_w {
                            b.refresh(W).unwrap();
                        }
                    }
                }
                for _ in 0..falls {
                    b.step(0, false);
                }
                if recover {
                    b.refresh(S0).unwrap();
                    b.recover(0);
                }
                b
            };
            let settle = |b: &mut Book, label: &str| {
                for who in [S0, S1, W, L, W, L] {
                    if who < n {
                        b.refresh(who).unwrap();
                        indep(b, &format!("{label}: settle {who}"));
                    }
                }
                fin(b)
            };
            let mut h = build();
            indep(&mut h, "honest pre");
            let honest_order: Vec<usize> = [S0, S1, W, L].into_iter().filter(|&a| a < n).collect();
            for &who in &honest_order {
                h.refresh(who).unwrap();
                indep(&mut h, &format!("honest after {who}"));
            }
            let reference = settle(&mut h, "honest");

            let mut b = build();
            for &who in &order {
                b.refresh(who).unwrap();
                indep(&mut b, &format!("order {order:?}: after {who}"));
            }
            let got = settle(&mut b, &format!("order {order:?}"));
            prop_assert_eq!(&got, &reference, "order {:?}", order);
            prop_assert!(got.r >= 0);
            prop_assert_eq!(unowned(&got), unowned(&reference));
            prop_assert_eq!(got.insurance, ins0 + ins1);
        }
    }
}
