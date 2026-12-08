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
    // S1 paid before the mid-way refresh, so L's claim is fully backed when the asset-0 loss
    // settles: it nets first, as upstream (D24): same value as the honest order, held as capital.
    assert_eq!(
        (mid.accounts[L].capital.get(), mid.accounts[L].pnl.get()),
        (37_591, 0),
        "mid-way order: the backed claim netted first (upstream rule)"
    );
    assert!(
        same_value(&fin(&mid), &fin(&honest)),
        "same value as the honest order"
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
    // fix429 r4: L settles at once, at par: the pool is below rate 1 while S1 has not paid, so
    // nothing of W's backing is spent; the whole 101,663 of debt the gain cures is (1,Short)'s
    // receivable owed to (0,Long), and L keeps an 837 claim.
    assert_eq!(
        (post.capital[L], post.pnl[L]),
        (0, 837),
        "200,000 + 102,500 - 301,663, nothing spent below par"
    );
    assert!(!l_gain_pending(&b), "nothing waits");
    assert_eq!(receivables(&b, DOM_L_GAIN_SRC), vec![(0, 101_663)]);
    assert_eq!(dom(&b, 1, true).0, d3.0, "W's backing untouched");
    assert_eq!(dom(&b, 1, true).1, d3.1 + 837, "W's claim + L's 837");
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
        // fix429 r4: L settles at once to its honest value; the 64,909 its unbacked gain paid
        // toward the debt is (1,Short)'s receivable owed to (0,Long); nothing is burned.
        assert_eq!(
            (mid.capital[L], mid.pnl[L]),
            (0, 37_591),
            "{label}: capital paid the loss, the gain cured the rest"
        );
        assert!(!l_gain_pending(&b), "{label}: nothing waits");
        assert_eq!(
            receivables(&b, DOM_L_GAIN_SRC),
            vec![(0, 64_909)],
            "{label}"
        );
        assert_eq!(
            dom(&b, 1, true),
            (0, 37_591, 0),
            "{label}: L's claim, unbacked yet"
        );
        assert_eq!(dom(&b, 0, false), (200_000, 264_908, 754_979_087_079));
        // A second refresh before S1 pays changes nothing, and neither does the refresh crank
        // (what a keeper runs).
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
        assert_eq!(fin(&b), mid, "{label}: crank changed nothing");
        b.refresh(S1).unwrap();
        indep(&mut b, &format!("{label}: after S1"));
        assert_eq!(
            dom(&b, 1, true),
            (37_591, 37_591, RATE_ONE),
            "{label}: S1 paid; 64,909 of it routed to (0,Long)"
        );
        assert!(receivables(&b, DOM_L_GAIN_SRC).is_empty(), "{label}");
        assert_eq!(dom(&b, 0, false), (264_909, 264_908, RATE_ONE), "{label}");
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
        // fix429 r4: the 50,000 S1 paid pays the debt at par (booked to (0,Long)), the other
        // 14,909 is routed, L keeps a 37,591 claim.
        assert_eq!((mid.capital[L], mid.pnl[L]), (0, 37_591), "{label}");
        assert!(!l_gain_pending(&b), "{label}");
        assert_eq!(
            receivables(&b, DOM_L_GAIN_SRC),
            vec![(0, 14_909)],
            "{label}"
        );
        assert_eq!(dom(&b, 1, true), (0, 37_591, 0), "{label}");
        assert_eq!(
            dom(&b, 0, false).0,
            250_000,
            "{label}: capital + S1's 50,000"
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
            // fix429 r4: settled at once and at par: below rate 1 nothing of the pool is spent,
            // the whole 101,663 of debt is (1,Short)'s receivable owed to (0,Long).
            assert_eq!(
                (mid.capital[L], mid.pnl[L]),
                (0, fair),
                "{label}: L == fair now"
            );
            assert!(!l_gain_pending(&b), "{label}");
            assert_eq!(
                receivables(&b, DOM_L_GAIN_SRC),
                vec![(0, 101_663)],
                "{label}"
            );
            assert_eq!(dom(&b, 1, true).0, f0, "{label}: pool backing untouched");
            assert_eq!(
                dom(&b, 1, true).1,
                c0 + fair as u128,
                "{label}: + L's claim"
            );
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

/// Forced settlement with a half-paid pool (council L3 / C8; was the D16 pin). S1 has paid only
/// the first rise. Before round 3 the permissionless fee sync settled every leg at once: the gain
/// was valued at the 50,000 S1 had paid, the other 14,909 of debt netted 1:1 against unsupported
/// face, and S1's later 52,500 met only 37,591 of claims (14,909 unowned, (0,Long) 14,908 short).
/// Now the fee sync reaches the gain through the shared resolver: it stays pending, and once S1
/// has paid the rest the state is exactly the honest order's.
#[test]
fn gw13_forced_fee_sync_on_a_half_paid_pool_leaves_the_gain_pending() {
    let ins = [1_000_000u128, 1_000_000];
    let mut h = r3_book(200_000, 6, 2, 1, false, true, ins, None);
    let reference = r3_honest(&mut h, 3, true);
    assert_eq!(reference.capital[L] as i128 + reference.pnl[L], 37_591);
    let mut b = r3_book(200_000, 6, 2, 1, false, true, ins, None);
    b.refresh(L).unwrap();
    // fix429 r4: L settles at once: S1's 50,000 pays the debt at par, the other 14,909 is routed.
    assert!(!l_gain_pending(&b));
    assert_eq!(receivables(&b, DOM_L_GAIN_SRC), vec![(0, 14_909)]);
    let to = b.slot + 1;
    idle_to(&mut b, to);
    let pre = indep(&mut b, "gw13 before fee sync");
    let r = fee_sync(&mut b, L);
    let post = indep(&mut b, "gw13 after fee sync");
    assert_eq!(
        (post.capital[L], post.pnl[L]),
        (pre.capital[L], pre.pnl[L]),
        "fee sync ({r:?}) changes nothing"
    );
    assert_eq!(receivables(&b, DOM_L_GAIN_SRC), vec![(0, 14_909)]);
    b.refresh(S1).unwrap();
    let got = keeper_pass(&mut b, 3, true, "gw13");
    assert_eq!(got, reference);
    assert_eq!(unowned(&got), unowned(&reference));
}

/// fix429 r4 (spec §11.1 D16(b)): S1 (deposit 100,000, the initial margin) is bankrupt after 4
/// rises: it pays its 100,000 and owes the rest. Order 1 (L touched while S1 is stale): L settles
/// at once to 200,000 + 215,506 - 301,663 = 113,843; 101,663 of debt is routed; S1's 100,000 pays
/// the receivable and the unpayable 1,663 is dropped when S1's leg settles. Order 2 (S1 first):
/// the 100,000 pays L's debt directly and 1,663 nets against unsupported face (no loser left).
/// Both orders end identical: (0,Long) 300,000, L 113,843, nothing unowned.
#[test]
fn gw15_insolvent_loser_routed_or_not_ends_identical() {
    let run = |l_first: bool| {
        let mut b = Book::build_s1(200_000, [1_000_000, 1_000_000], false, 100_000);
        for _ in 0..4 {
            b.step(1, true);
        }
        for _ in 0..7 {
            b.step(0, false);
        }
        b.refresh(S0).unwrap();
        b.recover(0);
        if l_first {
            b.refresh(L).unwrap();
            assert!(!l_gain_pending(&b));
            assert_eq!(receivables(&b, DOM_L_GAIN_SRC), vec![(0, 101_663)]);
            b.refresh(S1).unwrap();
            assert!(
                receivables(&b, DOM_L_GAIN_SRC).is_empty(),
                "S1 settled: dropped"
            );
        } else {
            b.refresh(S1).unwrap();
            assert_eq!(dom(&b, 1, true).0, 100_000, "all S1 could pay");
            b.refresh(L).unwrap();
        }
        b.refresh(L).unwrap();
        let f = indep(&mut b, &format!("gw15 l_first={l_first}"));
        assert_eq!((f.capital[L], f.pnl[L]), (0, 113_843), "l_first={l_first}");
        assert_eq!(
            dom(&b, 0, false).0,
            300_000,
            "capital + S1's 100,000 to (0,Long)"
        );
        for d in 0..DOMAINS {
            assert!(
                receivables(&b, d).is_empty(),
                "l_first={l_first}: no receivable outlives its losers (domain {d})"
            );
        }
        f
    };
    assert_eq!(run(true), run(false));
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
    pub(super) fn perm(n: usize, k: usize) -> Vec<usize> {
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

// ---------------------------------------------------------------------------------------------
// fix429 ROUND 3 (council gainfix429r2 H1'/M2'): ONE shared pending-gain resolver on EVERY path.
// The paths the council found still netting the unbacked gain at once (auto-crank -> liquidate,
// a no-op SettleB, fee sync, tag 130, a plain refresh of L between the two price moves) are all
// driven here in random orders and must end in exactly the honest order's state.
// ---------------------------------------------------------------------------------------------

/// Every permissionless entry the council named (plus the explicit liquidation of L).
#[derive(Clone, Copy, Debug)]
enum Act {
    Refresh(usize),
    AutoCrank(usize),
    FeeSync(usize),
    SettleB(usize, usize),
    Tag130(usize),
    LiquidateL(usize),
}

fn auto_crank(b: &mut Book, i: usize) -> Result<String, V16Error> {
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
        .map(|o| format!("{o:?}"))
    })
}

fn liquidate(
    b: &mut Book,
    i: usize,
    asset: usize,
) -> Result<percolator::LiquidationOutcomeV16, V16Error> {
    b.tx(i, |m, a| {
        m.liquidate_account_not_atomic(a, percolator::LiquidationRequestV16 { asset_index: asset })
    })
}

fn settle_b(b: &mut Book, i: usize, asset: usize) -> Result<(), V16Error> {
    let (slot, p) = (b.slot, b.p[asset]);
    b.tx(i, |m, a| {
        m.permissionless_crank_not_atomic(
            a,
            percolator::PermissionlessCrankRequestV16 {
                now_slot: slot,
                asset_index: asset,
                effective_price: p,
                funding_rate_e9: 0,
                action: percolator::PermissionlessCrankActionV16::SettleB { asset_index: asset },
            },
        )
        .map(|_| ())
    })
}

fn fee_sync(b: &mut Book, i: usize) -> Result<(), V16Error> {
    let now = b.slot;
    b.tx(i, |m, a| {
        m.sync_account_fee_to_slot_not_atomic(a, now, 0).map(|_| ())
    })
}

/// Run one action (a refused action leaves the book untouched: `Book::tx` restores it).
fn act(b: &mut Book, a: Act, n: usize, recover: bool) -> String {
    match a {
        Act::Refresh(i) if i < n => format!("{:?}", b.refresh(i)),
        Act::AutoCrank(i) if i < n => format!("{:?}", auto_crank(b, i)),
        Act::FeeSync(i) if i < n => format!("{:?}", fee_sync(b, i)),
        Act::SettleB(i, asset) if i < n => format!("{:?}", settle_b(b, i, asset)),
        Act::Tag130(i) if i < n && recover && b.has_leg(i, 0) => {
            format!("{:?}", b.close_leg(i, 0).map(|_| ()))
        }
        Act::LiquidateL(asset) => format!("{:?}", liquidate(b, L, asset).map(|_| ())),
        _ => "skip".into(),
    }
}

/// The keeper's closing pass, identical for every order: refresh and auto-crank every account
/// until idle (the crank liquidates whoever is liquidatable), then tag 130 the Recovery legs, a
/// second round. Conservation (independent terms) after every step.
fn keeper_pass(b: &mut Book, n: usize, recover: bool, label: &str) -> Fin {
    for round in 0..2 {
        for who in [S0, S1, W, L] {
            if who >= n {
                continue;
            }
            let _ = b.refresh(who);
            indep(b, &format!("{label}: keeper r{round} refresh {who}"));
            for _ in 0..8 {
                match auto_crank(b, who) {
                    Ok(s) if s != "NoAction" => {
                        indep(b, &format!("{label}: keeper r{round} crank {who} {s}"));
                    }
                    _ => break,
                }
            }
        }
        if recover {
            for who in [L, S0] {
                if b.has_leg(who, 0) {
                    let _ = b.close_leg(who, 0);
                    indep(b, &format!("{label}: keeper r{round} tag130 {who}"));
                }
            }
        }
    }
    fin(b)
}

/// The market of the H1 scenario with the knobs of `prop_every_refresh_order_ends_identical`,
/// plus `mid`: an action on L between the asset-1 rise and the asset-0 fall (site 1).
#[allow(clippy::too_many_arguments)]
fn r3_book(
    l_dep: u128,
    falls: usize,
    rises: usize,
    paid: usize,
    with_w: bool,
    recover: bool,
    ins: [u128; 2],
    mid: Option<Act>,
) -> Book {
    let n = if with_w { 4 } else { 3 };
    let mut b = Book::build(l_dep, ins, with_w);
    for i in 0..rises {
        b.step(1, true);
        if i < paid {
            b.refresh(S1).unwrap();
            if with_w {
                b.refresh(W).unwrap();
            }
        }
    }
    if let Some(a) = mid {
        act(&mut b, a, n, false);
        indep(&mut b, "mid-move action");
    }
    for _ in 0..falls {
        b.step(0, false);
    }
    if recover {
        b.refresh(S0).unwrap();
        b.recover(0);
    }
    b
}

/// The honest order on the same market: every loser pays first, then the winners, then L,
/// then the keeper's pass.
fn r3_honest(b: &mut Book, n: usize, recover: bool) -> Fin {
    for who in [S0, S1, W, L] {
        if who < n {
            b.refresh(who).unwrap();
            indep(b, &format!("honest refresh {who}"));
        }
    }
    keeper_pass(b, n, recover, "honest")
}

/// r3-1 (council gainfix429r2 risk rk5 / operator OP1 / attacker run2:238): the keeper's
/// auto-crank reaches L BEFORE S1 pays. Before: it liquidated L at once (the gain netted
/// unbacked): L 37,591 but (0,Long) 200,000 for 264,908 of claims and 64,909 of S1's payment
/// unowned. Now the crank refuses (`NonProgress`: L's gain is pending and liquidation waits for
/// the losers), and after S1 pays the same crank gives exactly the honest-order state.
#[test]
fn gw16_auto_crank_before_s1_pays_ends_honest() {
    let ins = [1_000_000u128, 1_000_000];
    let mut h = r3_book(200_000, 6, 2, 0, false, false, ins, None);
    let reference = r3_honest(&mut h, 3, false);
    assert_eq!(reference.capital[L] as i128 + reference.pnl[L], 37_591);
    assert_eq!(
        dom(&h, 0, false).0,
        264_909,
        "honest: (0,Long) fully backed"
    );
    assert_eq!(
        unowned(&reference),
        1,
        "honest: 1 atom of rounding dust only"
    );

    let mut b = r3_book(200_000, 6, 2, 0, false, false, ins, None);
    b.refresh(S0).unwrap();
    // fix429 r4: no wait: the crank settles L at once (and liquidates whatever is due), the
    // unbacked part is routed, and S1's later payment reaches (0,Long).
    let first = auto_crank(&mut b, L);
    assert!(first.is_ok(), "crank L before S1: {first:?}");
    indep(&mut b, "gw16 after crank L");
    assert!(!l_gain_pending(&b));
    for asset in [0, 1] {
        let _ = liquidate(&mut b, L, asset);
        indep(&mut b, "gw16 liquidate");
    }
    let got = keeper_pass(&mut b, 3, false, "gw16");
    assert_eq!(got, reference);
}

/// fix429 r4 (D19 removed; spec §11.1 D22): there is no pending gain any more. L touched before
/// S1 pays nets its gain at once (routed), so its certificate counts the 37,591 claim like every
/// in-flight claim (haircut-order fix B, Khubair 2026-11-14), never refuses, and a liquidation of
/// either leg proceeds immediately, ending exactly as the same liquidation after S1 paid.
#[test]
fn gw17_routed_gain_counts_like_any_in_flight_claim_and_liquidation_proceeds() {
    let ins = [1_000_000u128, 1_000_000];
    for asset in [0usize, 1] {
        let mut h = r3_book(200_000, 6, 2, 0, false, false, ins, None);
        h.refresh(S0).unwrap();
        h.refresh(S1).unwrap();
        h.refresh(L).unwrap();
        let hl = liquidate(&mut h, L, asset).map(|_| ());
        let reference = keeper_pass(&mut h, 3, false, "gw17 honest");
        let mut b = r3_book(200_000, 6, 2, 0, false, false, ins, None);
        b.refresh(S0).unwrap();
        b.refresh(L).unwrap();
        assert!(!l_gain_pending(&b));
        assert_eq!(
            b.accounts[L].capital.get() as i128 + b.accounts[L].pnl.get(),
            37_591
        );
        let bl = liquidate(&mut b, L, asset).map(|_| ());
        assert_eq!(
            bl.is_ok(),
            hl.is_ok(),
            "asset {asset}: same liquidation outcome {bl:?} {hl:?}"
        );
        assert_ne!(
            bl,
            Err(V16Error::NonProgress),
            "asset {asset}: liquidation is never refused to wait"
        );
        indep(&mut b, "gw17 liquidated");
        let got = keeper_pass(&mut b, 3, false, "gw17");
        assert_eq!(got, reference, "asset {asset}");
    }
}

/// r3-3 (council attacker run3:271): a no-op SettleB on asset 0 and a fee sync on L before S1
/// pays no longer net the gain; both leave it pending.
#[test]
fn gw18_noop_settle_b_and_fee_sync_leave_the_gain_pending() {
    let ins = [1_000_000u128, 1_000_000];
    let mut h = r3_book(200_000, 6, 2, 0, false, false, ins, None);
    let reference = r3_honest(&mut h, 3, false);
    for path in 0..2 {
        let mut b = r3_book(200_000, 6, 2, 0, false, false, ins, None);
        b.refresh(S0).unwrap();
        let r = if path == 0 {
            settle_b(&mut b, L, 0)
        } else {
            fee_sync(&mut b, L)
        };
        indep(&mut b, &format!("gw18 forced path {path} {r:?}"));
        let got = keeper_pass(&mut b, 3, false, "gw18");
        assert_eq!(got, reference, "path {path}");
    }
}

/// fix429 r4 (site 1; was the D16(c) departure pin): L touched BETWEEN the two moves before S1
/// pays, by any path. Its gain registers as a claim (fix B); the later asset-0 loss is paid from
/// capital first and only its 64,909 tail nets against the claim, routed. S1's payment then pays
/// (0,Long): the end state is EXACTLY the honest one (was: 64,909 unowned, (0,Long) short).
#[test]
fn gw19_mid_move_touch_before_s1_pays_ends_honest() {
    let ins = [1_000_000u128, 1_000_000];
    let mut h = r3_book(200_000, 6, 2, 0, false, true, ins, None);
    let reference = r3_honest(&mut h, 3, true);
    assert_eq!(unowned(&reference), 1, "honest: 1 atom of rounding dust");
    for mid in [Act::Refresh(L), Act::AutoCrank(L), Act::FeeSync(L)] {
        let mut b = r3_book(200_000, 6, 2, 0, false, true, ins, Some(mid));
        assert_eq!(
            b.accounts[L].pnl.get(),
            102_500,
            "{mid:?}: claim registered (fix B)"
        );
        b.refresh(L).unwrap();
        let f = indep(&mut b, "gw19 L after the fall");
        assert_eq!(
            (f.capital[L], f.pnl[L]),
            (0, 37_591),
            "{mid:?}: capital first"
        );
        assert_eq!(
            receivables(&b, DOM_L_GAIN_SRC),
            vec![(0, 64_909)],
            "{mid:?}"
        );
        b.refresh(S1).unwrap();
        b.refresh(L).unwrap();
        let got = keeper_pass(&mut b, 3, true, "gw19");
        assert_eq!(got, reference, "{mid:?}");
        assert_eq!(
            dom(&b, 0, false).0,
            dom(&h, 0, false).0,
            "{mid:?}: (0,Long) whole"
        );
    }
}

/// r3-5 / r4 (council lp lp_p1, M2'; D18 removed): L touched before S1 pays, then tag 130 on L's
/// dead asset-0 leg. Before round 3 tag 130 charged insurance 64,909 and L kept the whole gain;
/// round 3 refused (`NonProgress`). Now nothing waits: L's gain already cured its debt (routed),
/// tag 130 settles every leg (identical to percolator#421) and charges nothing, and the end state
/// is the honest one with no insurance drawn.
#[test]
fn gw12_tag130_after_l_was_touched_draws_no_insurance() {
    let ins = [1_000_000u128, 1_000_000];
    let mut h = r3_book(200_000, 6, 2, 0, false, true, ins, None);
    let reference = r3_honest(&mut h, 3, true);
    assert_eq!(
        reference.insurance,
        ins[0] + ins[1],
        "honest: no insurance drawn"
    );
    for l_first in [true, false] {
        let mut b = r3_book(200_000, 6, 2, 0, false, true, ins, None);
        if l_first {
            b.refresh(L).unwrap();
        }
        let out = b.close_leg(L, 0).unwrap();
        assert_eq!(
            charged(&out),
            0,
            "l_first={l_first}: nothing charged to asset 0's loss domain"
        );
        indep(&mut b, "gw12 cleared");
        b.refresh(S1).unwrap();
        let got = keeper_pass(&mut b, 3, true, "gw12");
        assert_eq!(got, reference, "l_first={l_first}");
        assert_eq!(got.insurance, ins[0] + ins[1]);
    }
}

/// Spec §11.1 D20 (what remains; upstream v16 rule): the gain's losers paid, and the source bucket
/// lapses before the winner is touched AT ALL after the moves (no wait is involved any more: a
/// winner touched before its losers paid is routed and unaffected, gw25). Upstream's bucket
/// lifetime (c09d4575 / #243) returns unclaimed backing to R; the winner's gain then meets no
/// backing and its debt nets 1:1. Pinned exactly: R 102,500 and (0,Long) 200,000, vs 37,591 and
/// 264,909 when L is touched once inside the bucket lifetime (any keeper crank of L).
#[test]
fn gw20_winner_untouched_for_the_whole_bucket_lifetime_is_the_recorded_departure() {
    let mut b = r3_book(200_000, 6, 2, 0, false, false, [0, 0], None);
    b.refresh(S0).unwrap();
    b.refresh(S1).unwrap();
    let exp = b.markets[1]
        .engine
        .backing_short
        .try_to_runtime()
        .unwrap()
        .expiry_slot;
    idle_to(&mut b, exp);
    let now = b.slot;
    b.m()
        .expire_source_backing_bucket_not_atomic(DOM_L_GAIN_SRC, now)
        .unwrap();
    let _ = b.refresh(L);
    let f = indep(&mut b, "gw20");
    assert_eq!(
        f.capital[L] as i128 + f.pnl[L],
        37_591,
        "L's own value is unchanged"
    );
    assert_eq!((f.r, dom(&b, 0, false).0), (102_500, 200_000));
}

/// r3-6 (council prover/skeptic: mutant W2 survived this file). A SAME-asset debt never holds a
/// gain pending: L's asset-1 long falls (debt realized in (1,Long)), then asset 1 rises back. The
/// gain is sourced from (1,Short), whose loser S1 netted its own round trip and never pays in, so
/// waiting would only freeze L (9a681a69, issue #127). L's refresh settles the gain at once.
#[test]
fn gw21_same_asset_reversal_never_waits() {
    let mut b = Book::new(200_000, [1_000_000, 1_000_000]);
    for _ in 0..6 {
        b.step(1, false);
    }
    b.refresh(L).unwrap();
    assert!(
        b.accounts[L].pnl.get() < 0,
        "L owes a debt realized on asset 1"
    );
    for _ in 0..6 {
        b.step(1, true);
    }
    let before = b.accounts[L].pnl.get();
    b.refresh(L).unwrap(); // S1 is stale (in flight) and unbacked: only the same-asset rule lets L settle
    indep(&mut b, "gw21");
    assert!(!l_gain_pending(&b), "a same-asset debt never waits");
    for d in 0..DOMAINS {
        assert!(
            receivables(&b, d).is_empty(),
            "a same-asset reversal is never routed (domain {d})"
        );
    }
    assert!(
        b.accounts[L].pnl.get() > before,
        "the reversal's gain is netted against the debt"
    );
}

/// r3-7 (council prover: mutant PM1 survived the tests). The wait compares the backing with the part
/// of the face that must pay the debt, `min(face, debt)`, not with the whole face. Here S1 has paid
/// 2 of 3 rises (102,500 of backing for a 157,625 gain) and L's debt is 26,220 (5 falls on 200,000):
/// the backing already pays the whole debt at par, so the gain settles at once (the debt is paid
/// from real backing, booked to (0,Long), and the rest of the face is L's claim). Waiting for the
/// whole face would only delay L.
#[test]
fn gw22_gain_settles_once_its_backing_pays_the_whole_debt() {
    let mut b = r3_book(200_000, 5, 3, 2, false, false, [1_000_000, 1_000_000], None);
    b.refresh(S0).unwrap();
    assert_eq!(dom(&b, 1, true).0, 102_500, "S1 paid 2 of 3 rises");
    b.refresh(L).unwrap();
    let f = indep(&mut b, "gw22");
    assert!(!l_gain_pending(&b), "backing >= debt: the gain settles");
    assert_eq!(f.capital[L] as i128 + f.pnl[L], 200_000 - 226_220 + 157_625); // loss rounded up
    assert_eq!(
        dom(&b, 0, false).0,
        226_220,
        "200,000 capital + 26,220 of S1's backing booked"
    );
}

mod prop_r3 {
    use super::*;
    use proptest::prelude::*;

    fn arb_act() -> impl Strategy<Value = Act> {
        prop_oneof![
            (0usize..4).prop_map(Act::Refresh),
            (0usize..4).prop_map(Act::AutoCrank),
            (0usize..4).prop_map(Act::FeeSync),
            ((0usize..4), (0usize..2)).prop_map(|(i, a)| Act::SettleB(i, a)),
            (0usize..2).prop_map(|i| Act::Tag130(if i == 0 { L } else { S0 })),
            (0usize..2).prop_map(Act::LiquidateL),
        ]
    }

    fn arb_mid() -> impl Strategy<Value = Option<Act>> {
        prop_oneof![
            // a touch of L between the moves registers its gain (site 1, D16; gw19 pins it);
            // a touch of S1 there is a partial payment (`paid`), so only the losers' side varies
            Just(None),
            Just(Some(Act::Refresh(S0))),
            Just(Some(Act::AutoCrank(S1))),
            Just(Some(Act::FeeSync(S1))),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 160, .. ProptestConfig::default() })]

        /// fix429 r3: EVERY listed path in RANDOM order. A random sequence of plain refreshes,
        /// auto-cranks (which liquidate), explicit liquidations of L, no-op/real SettleB, fee
        /// syncs and tag 130 on any account, optionally a loser's action between the two price
        /// moves, over amounts (L's capital, falls, rises, partial S1 payment, a second winner W,
        /// Recovery of asset 0, non-zero insurance on both assets). Conservation with
        /// independently read terms after EVERY step; after the keeper's pass the state is
        /// IDENTICAL to the honest order's (every account's capital and PnL, every domain's
        /// backing and claims, insurance, R), so S0's domain is backed exactly as honest,
        /// nothing more is unowned or lapsed to R, and insurance is not drawn.
        #[test]
        fn prop_every_path_every_order_ends_honest(
            l_dep in 200_000u128..400_000,
            falls in 1usize..=7,
            rises in 1usize..=3,
            paid in 0usize..=3,
            with_w in any::<bool>(),
            recover in any::<bool>(),
            ins0 in 1u128..5_000_000,
            ins1 in 1u128..5_000_000,
            mid in arb_mid(),
            acts in proptest::collection::vec(arb_act(), 0..10),
        ) {
            let paid = paid.min(rises);
            let n = if with_w { 4 } else { 3 };
            let ins = [ins0, ins1];
            let mut h = r3_book(l_dep, falls, rises, paid, with_w, recover, ins, None);
            indep(&mut h, "honest pre");
            let reference = r3_honest(&mut h, n, recover);

            let mut b = r3_book(l_dep, falls, rises, paid, with_w, recover, ins, mid);
            let mut log = Vec::new();
            for &a in &acts {
                let r = act(&mut b, a, n, recover);
                log.push(format!("{a:?}={r}"));
                indep(&mut b, &format!("after {log:?}"));
            }
            let got = keeper_pass(&mut b, n, recover, "random");
            prop_assert_eq!(&got, &reference, "mid {:?} acts {:?}", mid, log);
            prop_assert!(got.r >= 0);
            prop_assert_eq!(got.insurance, reference.insurance);
            prop_assert_eq!(unowned(&got), unowned(&reference));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// fix429 ROUND 4 (council gainfix429r3: Risk veto H-A, Clerk H-B, Trader M-new-1, Risk/LP
// M-new-2). The wait of round 3 is gone: every K/F settlement settles at once, and the part of a
// gain that its source domain cannot back yet becomes a ROUTED RECEIVABLE of that domain, owned by
// the loss domain the gain paid; the domain's losers' payment is routed there when it arrives
// (`route_kf_loser_payment_not_atomic`, the one shared resolver). A loss against a gain held on
// another asset is paid from free capital first (honest-order form). Principal that pays a debt
// books to the debt's loss domain. Every case below must end in EXACTLY the honest order's state.
// ---------------------------------------------------------------------------------------------

/// Routed receivable entries `(dest domain, atoms)` of source domain `d`.
fn receivables(b: &Book, d: usize) -> Vec<(usize, u128)> {
    let slot = &b.markets[d / 2].engine;
    let entries = if d.is_multiple_of(2) {
        slot.kf_receivable_long
    } else {
        slot.kf_receivable_short
    };
    entries
        .iter()
        .filter(|e| e.dest_plus_one.get() != 0)
        .map(|e| (e.dest_plus_one.get() as usize - 1, e.amount.get()))
        .collect()
}

/// fix429 r4: the same outcome up to FORM (spec §11.1 D24): when L's claim on asset 1 is already
/// fully backed at the moment its asset-0 loss settles, the loss nets against that backed claim
/// first, exactly as upstream does (the backing moves to the loss domain), and L ends holding the
/// same value as capital instead of as an equally backed claim. Everything of value is identical:
/// every account's equity, insurance, vault, R, both domains of the loss asset (backing and
/// claims), and nothing unowned anywhere.
fn same_value(a: &Fin, b: &Fin) -> bool {
    let eq = |f: &Fin| -> Vec<i128> {
        f.capital
            .iter()
            .zip(f.pnl.iter())
            .map(|(c, p)| *c as i128 + p)
            .collect()
    };
    eq(a) == eq(b)
        && a.insurance == b.insurance
        && a.vault == b.vault
        && a.r == b.r
        && a.fresh[..2] == b.fresh[..2]
        && a.claims[..2] == b.claims[..2]
        && unowned(a) == unowned(b)
}

/// r4-1 (mechanism pin, council H1 scenario): L refreshed BEFORE S1 pays settles at once: L ends
/// 37,591 (its honest value), its asset-0 debt is cured, and (1,Short) records that the next
/// 64,909 atoms S1 pays belong to (0,Long). S1's refresh routes them; the state is then exactly
/// the honest one and the receivable is gone.
#[test]
fn gw29_routed_receivable_is_paid_by_the_losers_payment() {
    let ins = [1_000_000u128, 1_000_000];
    let mut h = r3_book(200_000, 6, 2, 0, false, false, ins, None);
    let reference = r3_honest(&mut h, 3, false);
    let mut b = r3_book(200_000, 6, 2, 0, false, false, ins, None);
    b.refresh(S0).unwrap();
    b.refresh(L).unwrap();
    let f = indep(&mut b, "gw29 L first");
    assert!(!l_gain_pending(&b), "nothing waits");
    assert_eq!((f.capital[L], f.pnl[L]), (0, 37_591));
    assert_eq!(receivables(&b, DOM_L_GAIN_SRC), vec![(0, 64_909)]);
    assert_eq!(dom(&b, 0, false).0, 200_000, "(0,Long): L's capital so far");
    assert_eq!(
        dom(&b, 1, true),
        (0, 37_591, 0),
        "(1,Short): L's claim, nothing paid yet"
    );
    b.refresh(S1).unwrap();
    indep(&mut b, "gw29 S1 pays");
    assert!(
        receivables(&b, DOM_L_GAIN_SRC).is_empty(),
        "paid and cleared"
    );
    assert_eq!(dom(&b, 0, false).0, 264_909, "(0,Long) fully backed");
    assert_eq!(
        dom(&b, 1, true).0,
        37_591,
        "(1,Short) backs L's claim exactly"
    );
    let got = keeper_pass(&mut b, 3, false, "gw29");
    assert_eq!(got, reference);
    assert_eq!(unowned(&got), 1, "1 atom of rounding dust, as honest");
}

/// r4-2 (council H-A, the Risk veto; risk4 seeds 21-26): the GAIN asset enters Recovery after L
/// was touched and before S1 paid. Lean keeps the gain pending (:583-584) and resolves it when the
/// losers pay; here the receivable is paid by S1's Recovery settlement. Every order of the
/// remaining permissionless actions ends in the honest state.
#[test]
fn gw24_gain_asset_recovery_after_l_was_touched_ends_honest() {
    let ins = [1_000_000u128, 1_000_000];
    let mut h = r3_book(200_000, 6, 2, 0, false, false, ins, None);
    h.refresh(S0).unwrap();
    h.refresh(S1).unwrap();
    h.refresh(L).unwrap();
    h.recover(1);
    let reference = keeper_pass(&mut h, 3, false, "gw24 honest");
    let acts = [
        Act::Refresh(L),
        Act::Refresh(S1),
        Act::AutoCrank(L),
        Act::LiquidateL(0),
    ];
    for order in 0..24usize {
        let mut b = r3_book(200_000, 6, 2, 0, false, false, ins, None);
        b.refresh(S0).unwrap();
        b.refresh(L).unwrap();
        b.recover(1);
        indep(&mut b, "gw24 recovered");
        for k in prop::perm(4, order) {
            act(&mut b, acts[k], 3, false);
            indep(&mut b, &format!("gw24 order {order} {:?}", acts[k]));
        }
        let got = keeper_pass(&mut b, 3, false, "gw24");
        assert_eq!(got, reference, "order {order}");
    }
}

/// r4-3 (council H-B, Clerk's own harness, every mid-move path x seeded random orders): a touch
/// of L (or W, or a SettleB) BETWEEN the two price moves registers L's gain before its losers
/// paid (site 1). Before: the later asset-0 loss netted the unbacked claim, 64,909 of S1's
/// payment had no owner and (0,Long) stayed short; with W and a liquidation L itself ended 3,580
/// short (clerk-run2.log:202). Now every case equals the honest order exactly.
#[test]
fn gw23_mid_move_touch_every_path_ends_honest() {
    fn lcg(s: &mut u64) -> u64 {
        *s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *s >> 33
    }
    fn rand_act(s: &mut u64) -> Act {
        let i = (lcg(s) % 4) as usize;
        match lcg(s) % 6 {
            0 => Act::Refresh(i),
            1 => Act::AutoCrank(i),
            2 => Act::FeeSync(i),
            3 => Act::SettleB(i, (lcg(s) % 2) as usize),
            4 => Act::Tag130(if lcg(s).is_multiple_of(2) { L } else { S0 }),
            _ => Act::LiquidateL((lcg(s) % 2) as usize),
        }
    }
    let cases: [(u128, usize, usize, usize, bool, bool); 3] = [
        (200_000, 6, 2, 0, false, false),
        (300_000, 7, 3, 1, true, false),
        (250_000, 6, 2, 0, false, true),
    ];
    let mids = [
        Act::Refresh(L),
        Act::AutoCrank(L),
        Act::FeeSync(L),
        Act::SettleB(L, 0),
        Act::SettleB(L, 1),
        Act::Refresh(W),
    ];
    let ins = [1_000_000u128, 1_000_000];
    for (ci, &(l_dep, falls, rises, paid, with_w, recover)) in cases.iter().enumerate() {
        let n = if with_w { 4 } else { 3 };
        let mut h = r3_book(l_dep, falls, rises, paid, with_w, recover, ins, None);
        let reference = r3_honest(&mut h, n, recover);
        for mid in mids {
            if matches!(mid, Act::Refresh(W)) && !with_w {
                continue;
            }
            for seed in 0..12u64 {
                let mut s = 0xC1E2 + seed * 7 + ci as u64;
                let mut b = r3_book(l_dep, falls, rises, paid, with_w, recover, ins, Some(mid));
                let mut log = Vec::new();
                for _ in 0..(lcg(&mut s) % 8) {
                    let a = rand_act(&mut s);
                    let r = act(&mut b, a, n, recover);
                    log.push(format!("{a:?}={r}"));
                    indep(&mut b, &format!("gw23 case{ci} {mid:?} {log:?}"));
                }
                let got = keeper_pass(&mut b, n, recover, "gw23");
                assert!(
                    got == reference || same_value(&got, &reference),
                    "case{ci} mid {mid:?} seed {seed} {log:?}\n{got:?}\n{reference:?}"
                );
            }
        }
    }
    // Clerk case1 exactly (clerk-run2.log:202): mid refresh of L, then W, then liquidation of L's
    // asset-1 leg. Before: L 152,382 (honest 155,962).
    let mut h = r3_book(300_000, 7, 3, 1, true, false, ins, None);
    let reference = r3_honest(&mut h, 4, false);
    assert_eq!(reference.capital[L] as i128 + reference.pnl[L], 155_962);
    let mut b = r3_book(300_000, 7, 3, 1, true, false, ins, Some(Act::Refresh(L)));
    for a in [Act::Refresh(W), Act::LiquidateL(1), Act::LiquidateL(0)] {
        act(&mut b, a, 4, false);
        indep(&mut b, &format!("gw23 clerk case1 {a:?}"));
    }
    let got = keeper_pass(&mut b, 4, false, "gw23 case1");
    assert_eq!(
        got.capital[L] as i128 + got.pnl[L],
        155_962,
        "L == honest (was 152,382)"
    );
    assert!(
        got == reference || same_value(&got, &reference),
        "{got:?}\n{reference:?}"
    );
}

/// r4-4 (council H-B / M4', D20): the source bucket lapses after L was touched before S1 paid.
/// L no longer waits, so S1's payment is routed when it arrives: the lapse takes exactly what it
/// takes in the honest order (L's own 37,591 claim backing, the pre-existing bucket-lifetime rule
/// of v16, spec §11.1 D20) and (0,Long) is whole in both.
#[test]
fn gw25_bucket_expiry_after_l_was_touched_first_matches_honest() {
    let run = |l_before_s1: bool| {
        let mut b = r3_book(200_000, 6, 2, 0, false, false, [0, 0], None);
        b.refresh(S0).unwrap();
        if l_before_s1 {
            b.refresh(L).unwrap();
            b.refresh(S1).unwrap();
        } else {
            b.refresh(S1).unwrap();
            b.refresh(L).unwrap();
        }
        let exp = b.markets[1]
            .engine
            .backing_short
            .try_to_runtime()
            .unwrap()
            .expiry_slot;
        idle_to(&mut b, exp);
        let now = b.slot;
        b.m()
            .expire_source_backing_bucket_not_atomic(DOM_L_GAIN_SRC, now)
            .unwrap();
        indep(&mut b, "gw25 expired");
        let _ = b.refresh(L);
        (indep(&mut b, "gw25 L"), dom(&b, 0, false).0)
    };
    let (honest, honest_d0) = run(false);
    let (late, late_d0) = run(true);
    assert_eq!(late, honest);
    assert_eq!((honest.r, honest_d0), (37_591, 264_909));
    assert_eq!((late.r, late_d0), (37_591, 264_909));
}

/// r4-5 (council M-new-1, trader TR2 exactly): S0 pays, L is refreshed before S1 pays, then L
/// deposits, then everything settles. Round 3 held L's gain pending with a 64,909 debt, so the
/// deposit paid that debt into R and (0,Long) stayed up to 64,909 short. With nothing waiting, L's
/// refresh already cured the debt (routed), the deposit stays L's capital, and every deposit size
/// ends in exactly the honest order's state (deposit after the honest settlement).
/// TR5 control (a plain debt, no gain anywhere): principal that later pays a debt goes to the
/// junior residual R, upstream's unchanged rule (spec §11.1 D22); pinned so a change is visible.
#[test]
fn gw26_deposit_after_l_was_touched_ends_honest() {
    let ins = [1_000_000u128, 1_000_000];
    for dep in [10_000u128, 64_909, 100_000] {
        let mut h = r3_book(200_000, 6, 2, 0, false, false, ins, None);
        h.refresh(S0).unwrap();
        h.refresh(S1).unwrap();
        h.refresh(L).unwrap();
        h.dep(L, dep);
        let _ = h.refresh(L);
        let hf = keeper_pass(&mut h, 3, false, "gw26 honest");
        let mut b = r3_book(200_000, 6, 2, 0, false, false, ins, None);
        b.refresh(S0).unwrap();
        b.refresh(L).unwrap();
        assert_eq!(b.accounts[L].pnl.get(), 37_591, "no debt left to pay");
        b.dep(L, dep);
        let _ = b.refresh(L);
        indep(&mut b, "gw26 window");
        let bf = keeper_pass(&mut b, 3, false, "gw26 window");
        assert_eq!(bf, hf, "deposit {dep}");
        assert_eq!(bf.fresh[0], 264_909, "deposit {dep}: (0,Long) whole");
        assert_eq!(bf.r, 0, "deposit {dep}: nothing to R");
    }
    let mut c = r3_book(200_000, 6, 0, 0, false, false, ins, None);
    c.refresh(S0).unwrap();
    c.refresh(L).unwrap();
    let r_before = indep(&mut c, "tr5 debt").r;
    c.dep(L, 10_000);
    c.refresh(L).unwrap();
    let f = indep(&mut c, "tr5 paid");
    assert_eq!(
        f.r,
        r_before + 10_000,
        "upstream rule: principal paying a debt goes to R (D22)"
    );
    assert_eq!(dom(&c, 0, false).0, 200_000);
}

/// r4-6 (council M-new-2, risk6 / LP): S1 is never cranked and asset 0 keeps falling. There is
/// no wait any more: once L is under maintenance counting its gain the keeper liquidates it at
/// once, and every order (S1 paying before or after) ends in the same state with the same
/// insurance draw.
#[test]
fn gw27_liquidation_never_waits_and_draws_the_honest_insurance() {
    let ins = [1_000_000u128, 1_000_000];
    for falls in [6usize, 8, 10] {
        let mut h = r3_book(200_000, falls, 2, 0, false, false, ins, None);
        let reference = r3_honest(&mut h, 3, false);
        // keeper reaches L (and liquidates if due) before S1 is ever touched
        let mut b = r3_book(200_000, falls, 2, 0, false, false, ins, None);
        b.refresh(S0).unwrap();
        for _ in 0..8 {
            match auto_crank(&mut b, L) {
                Ok(s) if s != "NoAction" && !s.contains("NoAction") => {
                    indep(&mut b, &format!("gw27 falls {falls} crank L {s}"));
                }
                Ok(_) => break,
                Err(e) => panic!("falls {falls}: the crank must not refuse: {e:?}"),
            }
        }
        let got = keeper_pass(&mut b, 3, false, "gw27");
        assert_eq!(got, reference, "falls {falls}");
    }
}

mod prop_r4 {
    use super::*;
    use proptest::prelude::*;

    /// Everything a permissionless caller (or the owner, for a deposit) can do in the window.
    #[derive(Clone, Copy, Debug)]
    pub(super) enum Ev {
        Refresh(usize),
        AutoCrank(usize),
        FeeSync(usize),
        SettleB(usize, usize),
        Tag130(usize, usize),
        Liquidate(usize, usize),
        DepositL(u128),
    }

    pub(super) fn ev(b: &mut Book, e: Ev, n: usize) -> String {
        match e {
            Ev::Refresh(i) if i < n => format!("{:?}", b.refresh(i)),
            Ev::AutoCrank(i) if i < n => format!("{:?}", auto_crank(b, i)),
            Ev::FeeSync(i) if i < n => format!("{:?}", fee_sync(b, i)),
            Ev::SettleB(i, a) if i < n => format!("{:?}", settle_b(b, i, a)),
            Ev::Tag130(i, a)
                if i < n
                    && b.asset(a).lifecycle == AssetLifecycleV16::Recovery
                    && b.has_leg(i, a) =>
            {
                format!("{:?}", b.close_leg(i, a).map(|_| ()))
            }
            Ev::Liquidate(i, a) if i < n => format!("{:?}", liquidate(b, i, a).map(|_| ())),
            Ev::DepositL(x) => {
                b.dep(L, x);
                "dep".into()
            }
            _ => "skip".into(),
        }
    }

    /// The keeper's closing pass for any Recovery asset: refresh + auto-crank everyone until
    /// idle, tag 130 every leg on a Recovery asset, twice.
    pub(super) fn keeper4(b: &mut Book, n: usize, label: &str) -> Fin {
        for round in 0..2 {
            for who in [S0, S1, W, L] {
                if who >= n {
                    continue;
                }
                let _ = b.refresh(who);
                indep(b, &format!("{label}: keeper r{round} refresh {who}"));
                for _ in 0..8 {
                    match auto_crank(b, who) {
                        Ok(s) if !s.contains("NoAction") => {
                            indep(b, &format!("{label}: keeper r{round} crank {who} {s}"));
                        }
                        _ => break,
                    }
                }
            }
            for a in 0..2 {
                if b.asset(a).lifecycle == AssetLifecycleV16::Recovery {
                    for who in [L, S0, S1, W] {
                        if who < n && b.has_leg(who, a) {
                            let _ = b.close_leg(who, a);
                            indep(b, &format!("{label}: keeper r{round} tag130 {who}/{a}"));
                        }
                    }
                }
            }
        }
        fin(b)
    }

    fn arb_ev() -> impl Strategy<Value = Ev> {
        prop_oneof![
            (0usize..4).prop_map(Ev::Refresh),
            (0usize..4).prop_map(Ev::AutoCrank),
            (0usize..4).prop_map(Ev::FeeSync),
            (0usize..4, 0usize..2).prop_map(|(i, a)| Ev::SettleB(i, a)),
            (0usize..4, 0usize..2).prop_map(|(i, a)| Ev::Tag130(i, a)),
            (0usize..4, 0usize..2).prop_map(|(i, a)| Ev::Liquidate(i, a)),
        ]
    }

    fn arb_mid() -> impl Strategy<Value = Option<Ev>> {
        prop_oneof![
            Just(None),
            Just(Some(Ev::Refresh(L))),
            Just(Some(Ev::AutoCrank(L))),
            Just(Some(Ev::FeeSync(L))),
            Just(Some(Ev::SettleB(L, 1))),
            Just(Some(Ev::Refresh(W))),
            Just(Some(Ev::Refresh(S1))),
        ]
    }

    #[allow(clippy::too_many_arguments)]
    fn book4(
        l_dep: u128,
        falls: usize,
        rises: usize,
        paid: usize,
        with_w: bool,
        ins: [u128; 2],
        mid: Option<Ev>,
    ) -> Book {
        let n = if with_w { 4 } else { 3 };
        let mut b = Book::build(l_dep, ins, with_w);
        for i in 0..rises {
            b.step(1, true);
            if i < paid {
                b.refresh(S1).unwrap();
                if with_w {
                    b.refresh(W).unwrap();
                }
            }
        }
        if let Some(e) = mid {
            ev(&mut b, e, n);
            indep(&mut b, "r4 mid-move");
        }
        for _ in 0..falls {
            b.step(0, false);
        }
        b
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 1000, .. ProptestConfig::default() })]

        /// THE round-4 property (council gainfix429r3 goal (e)): every listed path in random
        /// orders (plain refresh, auto-crank, liquidation of either leg, SettleB incl. no-op,
        /// fee sync, tag 130 on either asset), a touch of L / W / S1 between the two price moves,
        /// partial payments, a second winner, Recovery of EITHER asset at any step, and a deposit
        /// by L at any step, all with insurance != 0: the final state (every account's capital
        /// and PnL, insurance, every domain's backing and claims, R) is IDENTICAL to the honest
        /// order's, and V == C + I + P + Bfresh + R (R >= 0, independent terms) at every step.
        #[test]
        fn prop_every_path_every_order_every_window_ends_honest(
            l_dep in proptest::sample::select(vec![200_000u128, 260_000, 320_000]),
            // rises + falls <= 10: every scenario stays inside one backing-bucket lifetime
            // (h_max = 10). A winner untouched for a whole bucket lifetime is upstream v16's
            // bucket rule, spec §11.1 D20, pinned by gw20 / gw25 instead.
            falls in 4usize..8,
            rises in 1usize..4,
            paid_raw in 0usize..4,
            with_w in any::<bool>(),
            mid in arb_mid(),
            evs in proptest::collection::vec(arb_ev(), 0..9),
            recover in proptest::option::of((0usize..2, 0usize..10)),
            deposit in proptest::option::of((proptest::sample::select(vec![10_000u128, 64_909, 100_000]), 0usize..10)),
            ins0 in proptest::sample::select(vec![1_000_000u128, 50_000]),
        ) {
            let paid = paid_raw.min(rises);
            let n = if with_w { 4 } else { 3 };
            let ins = [ins0, 1_000_000];
            // honest: L's deposit (if any) lands before anything touches L, as in the run below;
            // then every loser, then the winners, then L; then the same external events.
            let mut h = book4(l_dep, falls, rises, paid, with_w, ins, None);
            if let Some((x, _)) = deposit {
                h.dep(L, x);
            }
            for who in [S0, S1, W, L] {
                if who < n {
                    let _ = h.refresh(who);
                    indep(&mut h, "r4 honest");
                }
            }
            if let Some((a, _)) = recover {
                h.recover(a);
            }
            let reference = keeper4(&mut h, n, "r4 honest");

            let mut b = book4(l_dep, falls, rises, paid, with_w, ins, mid);
            let mut log = Vec::new();
            // L's deposit lands at a random point of the window but before anything that can
            // liquidate L: money L adds after being liquidated stays L's (the owner's own timing,
            // not a path order; gw26 pins the deposit cases).
            let first_l = evs
                .iter()
                .position(|e| match e {
                    Ev::Refresh(i) | Ev::AutoCrank(i) | Ev::FeeSync(i) | Ev::SettleB(i, _)
                    | Ev::Tag130(i, _) | Ev::Liquidate(i, _) => *i == L,
                    Ev::DepositL(_) => false,
                })
                .unwrap_or(evs.len());
            let deposit = deposit.map(|(x, at)| (x, at.min(first_l)));
            for k in 0..=evs.len() {
                if let Some((a, at)) = recover {
                    if at.min(evs.len()) == k {
                        b.recover(a);
                        log.push(format!("Recover({a})"));
                        indep(&mut b, &format!("r4 {log:?}"));
                    }
                }
                if let Some((x, at)) = deposit {
                    if at.min(evs.len()) == k {
                        ev(&mut b, Ev::DepositL(x), n);
                        log.push(format!("DepositL({x})"));
                        indep(&mut b, &format!("r4 {log:?}"));
                    }
                }
                if k < evs.len() {
                    let r = ev(&mut b, evs[k], n);
                    log.push(format!("{:?}={r}", evs[k]));
                    indep(&mut b, &format!("r4 {log:?}"));
                }
            }
            let got = keeper4(&mut b, n, "r4");
            prop_assert!(
                got == reference || same_value(&got, &reference),
                "mid {:?} log {:?}\n{:?}\n{:?}", mid, log, got, reference
            );
        }
    }
}

/// r4-7 (site 1 on a partly paid pool; found by prop_r4, mutants N8/N13): L touched between the
/// moves after S1 paid the first of two rises. The later loss is paid from capital first; the
/// 64,909 tail nets against L's 102,500 claim, and the 50,000 S1 had already paid stood partly
/// behind the burned face: what no remaining claim can call on (12,409) is routed to (0,Long) at
/// once, the other 52,500 when S1 pays. A deeper fall (L insolvent even counting the claim) routes
/// only the face, never the debt beyond it. Both end exactly as the honest order.
#[test]
fn gw30_site1_on_a_partly_paid_pool_routes_the_surplus_and_only_the_face() {
    let ins = [1_000_000u128, 1_000_000];
    for (falls, paid) in [(6usize, 1usize), (6, 0), (8, 1), (8, 0)] {
        let mut h = r3_book(200_000, falls, 2, paid, false, false, ins, None);
        let reference = r3_honest(&mut h, 3, false);
        let mut b = r3_book(
            200_000,
            falls,
            2,
            paid,
            false,
            false,
            ins,
            Some(Act::Refresh(L)),
        );
        b.refresh(S0).unwrap();
        b.refresh(L).unwrap();
        indep(&mut b, "gw30 L after the fall");
        if (falls, paid) == (6, 1) {
            assert_eq!(receivables(&b, DOM_L_GAIN_SRC), vec![(0, 52_500)]);
            assert_eq!(
                dom(&b, 0, false).0,
                200_000 + 12_409,
                "surplus routed at once"
            );
            assert_eq!(
                dom(&b, 1, true),
                (37_591, 37_591, RATE_ONE),
                "L's claim exactly backed"
            );
        }
        let routed: u128 = receivables(&b, DOM_L_GAIN_SRC).iter().map(|e| e.1).sum();
        assert!(
            routed <= 102_500,
            "falls {falls}: never more than the face is routed"
        );
        let got = keeper_pass(&mut b, 3, false, "gw30");
        assert_eq!(got, reference, "falls {falls} paid {paid}");
    }
}

/// r4-8 (router guard, mutant N11; spec §11.1 D20): the receivable's destination cannot take a
/// booking when the losers pay (here (0,Long)'s bucket has lapsed: L was routed, then nothing
/// touched (0,Long) for a whole bucket lifetime). The router never books into a closed bucket: S1's
/// settlement succeeds, (0,Long) is untouched, S1's payment stays in (1,Short), and the receivable
/// is dropped with S1's last stale leg (nothing else can pay it). A bucket-lifetime case (D20).
#[test]
fn gw31_router_never_pays_a_destination_that_cannot_take_a_booking() {
    let mut b = r3_book(200_000, 6, 2, 0, false, false, [0, 0], None);
    b.refresh(S0).unwrap();
    b.refresh(L).unwrap();
    assert_eq!(receivables(&b, DOM_L_GAIN_SRC), vec![(0, 64_909)]);
    let exp0 = b.markets[0]
        .engine
        .backing_long
        .try_to_runtime()
        .unwrap()
        .expiry_slot;
    idle_to(&mut b, exp0 + 1);
    let d0 = dom(&b, 0, false);
    b.refresh(S1)
        .expect("S1's settlement never fails on a closed destination");
    let f = indep(&mut b, "gw31 S1 paid");
    assert_eq!(
        dom(&b, 0, false),
        d0,
        "(0,Long) untouched: its bucket cannot take a booking"
    );
    assert_eq!(
        dom(&b, 1, true).0,
        102_500,
        "S1's whole payment stays in (1,Short)"
    );
    assert!(
        receivables(&b, DOM_L_GAIN_SRC).is_empty(),
        "dropped with S1's last stale leg"
    );
    assert_eq!(
        f.capital[L] as i128 + f.pnl[L],
        37_591,
        "L's own value unchanged"
    );
}
