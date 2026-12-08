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
        b.dep(S1, RICH);
        b.trade(L, S0, 0, 1_000);
        b.trade(L, S1, 1, 1_000);
        if with_w {
            b.dep(W, RICH);
            b.trade(W, S1, 1, 1_000);
        }
        for a in 0..2 {
            if ins[a] != 0 {
                b.m()
                    .deposit_domain_insurance_not_atomic(long_draw_domain(a), ins[a])
                    .unwrap();
                b.deposited += ins[a];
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
    /// Everything asset `a`'s long-loss domain can be charged: remaining insurance budget,
    /// global insurance, and the asset's B indices.
    fn charge_state(&self, a: usize) -> (u128, u128, u128, u128) {
        let mut h = self.header;
        let mut mk = self.markets.clone();
        let budget = MarketGroupV16ViewMut::new(&mut h, &mut mk)
            .domain_insurance_budget_remaining(long_draw_domain(a))
            .unwrap();
        let s = self.asset(a);
        (
            budget,
            self.header.insurance.get(),
            s.b_short_num,
            s.b_long_num,
        )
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

/// The netting kernel no longer counts the same support twice. W holds an earlier claim on
/// (1,Short) that S1 has only partly backed (S1 refreshed after the first rise only), so L's
/// gain has real but PARTIAL support (0 < support < L's debt). The support L draws pays its debt
/// and the face it matched is burned; before, `kernel_gain_against_loss_after_support` burned only
/// `face - old_loss` whenever any loss remained, so L ALSO kept that face as a positive claim
/// (here +37,591 on an emptied domain) while its debt was cleared: W's backing was taken and L
/// was credited twice.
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
    assert!(d3.0 != 0 && d3.0 < d3.1, "(1,Short) partly backed: {d3:?}");
    let w_claim_before = b.accounts[W].pnl.get();
    let pre = check(&mut b, "gw6 pre");

    b.refresh(L).unwrap();
    let post = check(&mut b, "gw6 post");
    // Value can only move, never appear: L's equity is at most capital + gain - loss.
    let l_max = 200_000i128 + 102_500 - L_LOSS_7_FALLS;
    assert!(
        l_equity(&b) <= l_max,
        "L credited more than capital + gain - loss: {} > {l_max}",
        l_equity(&b)
    );
    assert!(
        b.accounts[L].pnl.get() <= 0,
        "L cannot hold a positive claim while it still owes ({})",
        b.accounts[L].pnl.get()
    );
    assert_eq!(
        b.accounts[W].pnl.get(),
        w_claim_before,
        "W's face untouched"
    );
    assert_eq!(post.v, pre.v);
    assert_eq!(post.r, pre.r, "nothing pushed into R");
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
}
