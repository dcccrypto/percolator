//! RC23 (council rc-eng421-fb, recheck round 2 of rc-eng421-f).
//!
//! RC23-2: Risk seat's chunked-budget regression, adopted as is (seats/risk/zz_risk_fb.rs). Tag 43
//! with a small caller B budget (1, 7, 997, 10,000), repeated until the dead leg is gone, ends in
//! exactly the state of one call with PUBLIC_B_CHUNK_ATOMS, and charges every other party what the
//! honest order (settle L, then tag 43) charges. The other leg carries pending B loss. Run in market
//! Live and in market-wide Recovery (mode 2); the Recovery one-call result also equals Live.
//!
//! RC23-1: in market RESOLVED tag 43 skips the other-leg settle (Live path) and keeps the pre-RC20
//! behaviour; legs settle only through CloseResolved. Test: tag 43, then CloseResolved round-robin
//! over EVERY account until each is Closed, ends with every account closed and with budgets,
//! insurance, B indices and every other account (capital, pnl, payout) equal to CloseResolved
//! alone. L's payout is not larger; what L forfeited stays in the vault.
use percolator::{
    AssetLifecycleV16, AssetStateV16, EngineAssetSlotV16Account, LiquidationRequestV16, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PermissionlessCrankActionV16,
    PermissionlessCrankRequestV16, PermissionlessProgressOutcomeV16, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account, TradeRequestV16,
    V16Config, V16Error,
};

const PRICE: u64 = 1_000_000_000;
const RICH: u128 = 1_000_000_000_000;
const L: usize = 0;

#[derive(Clone)]
struct Book {
    n: usize,
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accounts: Vec<PortfolioAccountV16Account>,
    slot: u64,
    p: Vec<u64>,
    deposited: u128,
}

impl Book {
    /// L long `q` on each of n assets against short S_a = account a+1. ins[a] into (a, Short).
    fn new(n: usize, l_dep: u128, ins: &[u128]) -> Self {
        Self::new2(n, l_dep, ins, &vec![RICH; n], None)
    }
    fn new2(
        n: usize,
        l_dep: u128,
        ins: &[u128],
        sdep: &[u128],
        x: Option<(usize, u128, i128)>,
    ) -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(n as u16, n as u32, 0, 10);
        cfg.initial_margin_bps = 1_000;
        cfg.maintenance_margin_bps = 1_000;
        cfg.max_price_move_bps_per_slot = 500;
        let mut header =
            MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, n as u32, 0).unwrap();
        let mut markets: Vec<Market<u64>> = (0..n as u64)
            .map(|i| Market::new(i, EngineAssetSlotV16Account::default()))
            .collect();
        for i in 0..n {
            header
                .activate_empty_asset_slot_not_atomic(
                    i as u32,
                    &mut markets[i].engine,
                    PRICE,
                    1 + 2 * i as u64,
                )
                .unwrap();
        }
        let accounts = (0..=n + 1)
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
            n,
            header,
            markets,
            accounts,
            slot: (2 * n as u64 - 1).max(3),
            p: vec![PRICE; n],
            deposited: 0,
        };
        b.dep(L, l_dep);
        for a in 0..n {
            b.dep(a + 1, sdep[a]);
            b.trade(L, a + 1, a, 1_000);
        }
        if let Some((xa, xdep, xq)) = x {
            b.dep(n + 1, xdep);
            b.trade(L, n + 1, xa, xq);
        }
        for a in 0..n {
            if ins[a] != 0 {
                b.m()
                    .deposit_domain_insurance_not_atomic(a * 2 + 1, ins[a])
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
        let (l, r) = self.accounts.split_at_mut(short);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut l[long]),
            &mut PortfolioV16ViewMut::new(&mut r[0]),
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
    fn step(&mut self, which: usize, up: bool) {
        self.slot += 1;
        let d = self.p[which] * 500 / 10_000;
        if up {
            self.p[which] += d
        } else {
            self.p[which] -= d
        }
        let (slot, ps) = (self.slot, self.p.clone());
        let rec: Vec<bool> = (0..self.n)
            .map(|i| self.asset(i).lifecycle == AssetLifecycleV16::Recovery)
            .collect();
        let n = self.n;
        let mut m = self.m();
        for i in 0..n {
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
    }
    fn forfeit(&mut self, asset: usize) -> Result<percolator::DeadLegForfeitOutcomeV16, V16Error> {
        self.tx(L, |m, a| {
            m.forfeit_recovery_leg_not_atomic(a, asset, percolator::PUBLIC_B_CHUNK_ATOMS)
        })
    }
    fn forfeit_b(
        &mut self,
        asset: usize,
        budget: u128,
    ) -> Result<percolator::DeadLegForfeitOutcomeV16, V16Error> {
        self.tx(L, |m, a| {
            m.forfeit_recovery_leg_not_atomic(a, asset, budget)
        })
    }
    fn leg_active(&self, asset: usize) -> bool {
        self.accounts[L]
            .legs
            .iter()
            .filter_map(|l| l.try_to_runtime().ok())
            .any(|r| r.active && r.asset_index as usize == asset && r.basis_pos_q != 0)
    }
    /// Everything any party can be charged: per-domain insurance budgets, global insurance,
    /// every B index, and every account's capital / pnl.
    fn state(&self) -> (Vec<u128>, u128, Vec<(u128, u128)>, Vec<(u128, i128)>) {
        let mut h = self.header;
        let mut mk = self.markets.clone();
        let m = MarketGroupV16ViewMut::new(&mut h, &mut mk);
        let budgets = (0..2 * self.n)
            .map(|d| m.domain_insurance_budget_remaining(d).unwrap())
            .collect();
        let bs = (0..self.n)
            .map(|a| {
                let s = self.asset(a);
                (s.b_long_num, s.b_short_num)
            })
            .collect();
        let accts = self
            .accounts
            .iter()
            .map(|a| (a.capital.get(), a.pnl.get()))
            .collect();
        (budgets, self.header.insurance.get(), bs, accts)
    }
    fn conservation(&mut self, label: &str) {
        assert_eq!(self.header.vault.get(), self.deposited, "{label}: vault");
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

impl Book {
    fn st(&self) -> String {
        let s = self.state();
        format!("budgets {:?} ins {} B {:?} accts {:?}", s.0, s.1, s.2, s.3)
    }
    /// Honest keeper settle of account i: crank Refresh on a live asset until current.
    fn crank(&mut self, i: usize, live: usize) -> Result<(), V16Error> {
        for _ in 0..64 {
            let (slot, px) = (self.slot, self.p[live]);
            let r = self.tx(i, |m, a| {
                m.permissionless_crank_not_atomic(
                    a,
                    PermissionlessCrankRequestV16 {
                        now_slot: slot,
                        asset_index: live,
                        effective_price: px,
                        funding_rate_e9: 0,
                        action: PermissionlessCrankActionV16::Refresh,
                    },
                )
            })?;
            match r {
                PermissionlessProgressOutcomeV16::AccountCurrent => return Ok(()),
                PermissionlessProgressOutcomeV16::AccountBChunk(_) => continue,
                PermissionlessProgressOutcomeV16::SourceBackingExpired { .. } => continue,
                o => {
                    println!("   crank {i} -> {o:?}");
                    return Ok(());
                }
            }
        }
        Err(V16Error::NonProgress)
    }
    fn liq(&mut self, i: usize, asset: usize) -> String {
        format!(
            "{:?}",
            self.tx(i, |m, a| m.liquidate_account_not_atomic(
                a,
                LiquidationRequestV16 { asset_index: asset }
            ))
        )
    }
    fn eq(&self, i: usize) -> i128 {
        self.accounts[i].capital.get() as i128 + self.accounts[i].pnl.get()
    }
}

/// RISK seat rc-eng421-f: tag 43 with a SMALL caller B budget, repeated until the dead leg is gone,
/// must end in exactly the state of a single tag 43 with PUBLIC_B_CHUNK_ATOMS (chunking is
/// path-independent) and charge others what the honest order charges.
fn setup_b(k: usize) -> Book {
    let mut b = Book::new2(
        2,
        300_000,
        &[0, 0],
        &[RICH, RICH],
        Some((1, 100_000, 1_000)),
    );
    for _ in 0..3 {
        b.step(1, true);
    }
    for a in 1..=2 {
        b.refresh(a).unwrap();
    }
    b.refresh(3).ok();
    let _ = b.liq(3, 1);
    for _ in 0..k {
        b.step(1, false);
    }
    for _ in 0..3 {
        b.step(0, true);
    }
    for a in 1..=2 {
        let _ = b.refresh(a);
    }
    b.recover(0);
    b
}
#[test]
fn rc23_chunked_tag43_live_equals_one_call_and_honest() {
    let mut bad = vec![];
    for k in [6usize, 10, 13, 14, 15] {
        for budget in [1u128, 7, 997, 10_000] {
            let b = setup_b(k);
            let mut one = b.clone();
            let mut ch = b.clone();
            let mut honest = b.clone();
            let o1 = one.forfeit(0);
            let mut calls = 0usize;
            let mut last = None;
            let mut partial_calls = 0usize;
            while ch.leg_active(0) && calls < 200_000 {
                let r = ch.forfeit_b(0, budget);
                calls += 1;
                match r {
                    Ok(o) => {
                        if !ch.leg_active(0) {
                            last = Some(o);
                        } else {
                            partial_calls += 1;
                        }
                    }
                    Err(e) => {
                        last = None;
                        println!("  k={k} budget={budget} call {calls} err {e:?}");
                        break;
                    }
                }
            }
            honest.crank(L, 1).unwrap();
            let _ = honest.forfeit(0);
            one.crank(L, 1).ok();
            ch.crank(L, 1).ok();
            honest.crank(L, 1).ok();
            one.conservation("one");
            ch.conservation("chunked");
            honest.conservation("honest");
            let (s1, sc, h) = (one.state(), ch.state(), honest.state());
            println!("k={k} budget={budget} calls={calls} partial={partial_calls} one={o1:?}\n   last={last:?}\n   one {}\n   chk {}\n   hon {}", one.st(), ch.st(), honest.st());
            if s1 != sc {
                bad.push(format!("k={k} budget={budget}: chunked != one-call"));
            }
            if (&sc.0, sc.1, &sc.2, &sc.3[1..]) != (&h.0, h.1, &h.2, &h.3[1..]) {
                bad.push(format!(
                    "k={k} budget={budget}: chunked charges others differently from honest"
                ));
            }
        }
    }
    println!("RESULT chunk bad={bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
}

// ===== RISK seat rc-eng421-fb (round 2) =====
impl Book {
    fn market_recovery(&mut self, via: usize, live_asset: usize) {
        let (slot, px) = (self.slot, self.p[live_asset]);
        self.tx(via, |m, a| {
            m.permissionless_crank_not_atomic(
                a,
                PermissionlessCrankRequestV16 {
                    now_slot: slot,
                    asset_index: live_asset,
                    effective_price: px,
                    funding_rate_e9: 0,
                    action: PermissionlessCrankActionV16::Recover(
                        percolator::PermissionlessRecoveryReasonV16::BelowProgressFloor,
                    ),
                },
            )
        })
        .unwrap();
        assert_eq!(self.header.mode, 2, "market Recovery not reached");
    }
    /// Honest settle without crank: full refresh, B chunks via refresh-with-B loop is not public,
    /// so try the crank first and fall back to full refresh.
    fn honest_settle(&mut self, i: usize, live: usize) -> String {
        match self.crank(i, live) {
            Ok(()) => "crank ok".into(),
            Err(e) => format!("crank err {e:?}; refresh {:?}", self.refresh(i)),
        }
    }
    fn close_resolved_loop(&mut self, i: usize) -> String {
        let mut log = vec![];
        for _ in 0..64 {
            let r = self.tx(i, |m, a| m.close_resolved_account_not_atomic(a, 0));
            log.push(format!("{r:?}"));
            match r {
                Ok(percolator::ResolvedCloseOutcomeV16::Closed { .. }) | Err(_) => break,
                _ => {}
            }
        }
        log.join(",")
    }
}

/// Market-wide Recovery (mode 2) with pending B on the OTHER leg: small-budget chunked tag 43
/// == one call == honest order (settle L, then tag 43), and == the Live result for others.
#[test]
fn rc23_chunked_tag43_market_recovery_equals_one_call_honest_and_live() {
    let mut bad = vec![];
    for k in [6usize, 10, 13, 14, 15] {
        for budget in [1u128, 7, 997, 10_000] {
            let base = setup_b(k);
            let mut live = base.clone();
            let lo = live.forfeit(0);
            let mut b = base.clone();
            b.market_recovery(1, 1);
            let mut one = b.clone();
            let mut ch = b.clone();
            let mut honest = b.clone();
            let o1 = one.forfeit(0);
            let mut calls = 0usize;
            let mut last = None;
            let mut partial = 0usize;
            while ch.leg_active(0) && calls < 200_000 {
                let r = ch.forfeit_b(0, budget);
                calls += 1;
                match r {
                    Ok(o) => {
                        if !ch.leg_active(0) {
                            last = Some(o);
                        } else {
                            partial += 1;
                        }
                    }
                    Err(e) => {
                        println!("  k={k} budget={budget} call {calls} err {e:?}");
                        break;
                    }
                }
                // a retained obligation leg has basis 0 -> leg_active false; also stop if detached-noop
                if partial > 100_000 {
                    break;
                }
            }
            let hs = honest.honest_settle(L, 1);
            let ho = honest.forfeit(0);
            one.conservation("one");
            ch.conservation("chunked");
            honest.conservation("honest");
            live.conservation("live");
            let (s1, sc, h, sl) = (one.state(), ch.state(), honest.state(), live.state());
            println!("k={k} budget={budget} calls={calls} partial={partial} live={lo:?}\n  one={o1:?}\n  last={last:?}\n  honest[{hs}]={ho:?}\n  live {}\n  one  {}\n  chk  {}\n  hon  {}", live.st(), one.st(), ch.st(), honest.st());
            if s1 != sc {
                bad.push(format!("k={k} budget={budget}: chunked != one-call"));
            }
            if (&sc.0, sc.1, &sc.2, &sc.3[1..]) != (&h.0, h.1, &h.2, &h.3[1..]) {
                bad.push(format!(
                    "k={k} budget={budget}: chunked charges others != honest"
                ));
            }
            if (&s1.0, s1.1, &s1.3) != (&sl.0, sl.1, &sl.3) {
                bad.push(format!("k={k} budget={budget}: market-Recovery one-call != Live (budgets/ins/accounts)"));
            }
            if one.leg_active(0) {
                bad.push(format!("k={k}: one-call left dead leg active"));
            }
        }
    }
    println!("RESULT mrec-chunk bad={bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
}

impl Book {
    /// CloseResolved round-robin over every account until all are Closed (bounded).
    fn close_all_resolved(&mut self) -> (Vec<Option<u128>>, usize) {
        let n = self.accounts.len();
        let mut payout: Vec<Option<u128>> = vec![None; n];
        let mut rounds = 0;
        while payout.iter().any(Option::is_none) && rounds < 256 {
            rounds += 1;
            for i in 0..n {
                if payout[i].is_some() {
                    continue;
                }
                match self.tx(i, |m, a| m.close_resolved_account_not_atomic(a, 0)) {
                    Ok(percolator::ResolvedCloseOutcomeV16::Closed { payout: p }) => {
                        payout[i] = Some(p)
                    }
                    Ok(percolator::ResolvedCloseOutcomeV16::ProgressOnly) => {}
                    Err(e) => panic!("close_resolved account {i}: {e:?}"),
                }
            }
        }
        (payout, rounds)
    }
}

/// RC23-1: market RESOLVED (mode 1, reached through market Recovery). Tag 43 on L's dead leg,
/// then CloseResolved for every account, runs to completion and equals CloseResolved alone for
/// every party but L (budgets, insurance, B, other accounts' capital/pnl and payouts). L's own
/// payout is not larger (the forfeit is the owner's choice); the vault differs only by it.
/// At k=15 the risk seat's run on 586d238e left L at ProgressOnly after 64 calls once tag 43
/// ran first (Live settle path in Resolved).
#[test]
fn rc23_resolved_tag43_then_close_all_equals_close_alone() {
    let mut bad = vec![];
    for k in [6usize, 10, 13, 14, 15] {
        let mut b = setup_b(k);
        b.market_recovery(1, 1);
        let slot = b.slot;
        b.m().resolve_market_not_atomic(slot).unwrap();
        assert_eq!(b.header.mode, 1);
        let mut a = b.clone();
        let mut c = b.clone();
        let l_before = (b.accounts[L].pnl.get(), b.accounts[L].capital.get());
        let fa = a.forfeit(0);
        let after_tag43 = (a.accounts[L].pnl.get(), a.accounts[L].capital.get());
        let (pa, ra) = a.close_all_resolved();
        let (pc, rc) = c.close_all_resolved();
        for (bk, po, label) in [(&mut a, &pa, "tag43+close"), (&mut c, &pc, "close alone")] {
            let paid: u128 = po.iter().map(|p| p.unwrap_or(0)).sum();
            assert_eq!(
                bk.header.vault.get() + paid,
                bk.deposited,
                "{label}: vault + payouts"
            );
            bk.m()
                .validate_shape()
                .unwrap_or_else(|e| panic!("{label}: shape {e:?}"));
        }
        let (sa, sc) = (a.state(), c.state());
        println!(
            "k={k} tag43={fa:?}\n  L (pnl,cap) before {l_before:?} after tag43 {after_tag43:?}\n  A rounds {ra} payouts {pa:?}\n  C rounds {rc} payouts {pc:?}\n  A {} vault {}\n  C {} vault {}",
            a.st(),
            a.header.vault.get(),
            c.st(),
            c.header.vault.get()
        );
        // RC23-1 behaviour pin: in Resolved, tag 43 runs no Live settle on the other legs, so L's
        // capital/pnl are untouched and nothing is reported settled (586d238e: loss_settled
        // 57,625 and principal_used 49,040 at k=6). Settlement happens only in CloseResolved.
        let o = fa.as_ref().expect("tag 43 in Resolved");
        if after_tag43 != l_before || o.loss_settled != 0 || o.principal_used != 0 {
            bad.push(format!(
                "k={k}: tag 43 in Resolved ran the other-leg settle: L {l_before:?} -> {after_tag43:?}, loss_settled {}, principal_used {}",
                o.loss_settled, o.principal_used
            ));
        }
        if pa.iter().any(Option::is_none) {
            bad.push(format!("k={k}: tag43 then close did not finish: {pa:?}"));
        }
        if pc.iter().any(Option::is_none) {
            bad.push(format!("k={k}: close alone did not finish: {pc:?}"));
        }
        if (&sa.0, sa.1, &sa.2, &sa.3[1..]) != (&sc.0, sc.1, &sc.2, &sc.3[1..]) {
            bad.push(format!("k={k}: tag43+close charges others != close alone"));
        }
        if pa[1..] != pc[1..] {
            bad.push(format!(
                "k={k}: other payouts differ {:?} vs {:?}",
                &pa[1..],
                &pc[1..]
            ));
        }
        if pa[L].unwrap_or(0) > pc[L].unwrap_or(0) {
            bad.push(format!("k={k}: L paid more after tag 43"));
        }
        // The only difference is L's forfeited gain, which stays in the vault (nobody is paid
        // or charged for it).
        let (pal, pcl) = (pa[L].unwrap_or(0), pc[L].unwrap_or(0));
        if a.header.vault.get() + pal != c.header.vault.get() + pcl {
            bad.push(format!("k={k}: vault differs beyond L's forfeited payout"));
        }
    }
    println!("RESULT resolved bad={bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
}
