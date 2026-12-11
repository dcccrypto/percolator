//! RC25 (council rc-eng421-fc, attacker veto; replaces RC23-1). Tag 43 in market Resolved is
//! refused (`V16_RESOLVED_FORFEIT_OTHER_LEGS_OPEN` (= `V16Error::InvalidLeg`)) for an account with another active leg;
//! CloseResolved settles every leg together and is the exit there.
//!
//! Shape: L long on assets 0 and 1, the asset-0 leg is dead (Recovery) with a K/F loss beyond L's
//! capital, the asset-1 leg holds a larger unsettled gain. Under RC23-1 tag 43 in Resolved
//! skipped the other-leg settle, so asset-0 insurance (or B on the short side when insurance was
//! 0) paid the shortfall while L kept the asset-1 gain. Council PoCs adopted as is:
//! seats/attacker/zz_att_fc.rs (att_fc_*) and seats/risk/zz_risk_fc.rs (zz_risk_fc_*).
//! rc25_dead_loss_other_gain_all_modes runs the shape with funded and with zero insurance in
//! Live, market Recovery and Resolved.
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

// ===== ATTACKER seat rc-eng421-fc (round 3) =====
impl Book {
    fn catch_up(&mut self) {
        let n = self.n;
        for _ in 0..64 {
            let (slot, ps) = (self.slot, self.p.clone());
            let rec: Vec<bool> = (0..n)
                .map(|i| self.asset(i).lifecycle == AssetLifecycleV16::Recovery)
                .collect();
            let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
            for i in 0..n {
                if !rec[i] {
                    let _ = m.accrue_asset_to_not_atomic(i, slot, ps[i], 0, true);
                }
            }
        }
    }
    fn resolve(&mut self) {
        let slot = self.slot;
        self.m().resolve_market_not_atomic(slot).unwrap();
        assert_eq!(self.header.mode, 1);
    }
}

/// rc20 shape: L long 0 and 1; asset 0 deep loss, asset 1 larger unsettled gain; L stale.
fn rc20_shape(l_dep: u128, down0: u32, up1: u32, ins0: u128) -> Book {
    let n = 2;
    let mut b = Book::new(n, l_dep, &[ins0, 0]);
    for a in 0..=n {
        b.refresh(a).unwrap();
    }
    for _ in 0..down0 {
        b.step(0, false);
    }
    for _ in 0..up1 {
        b.step(1, true);
    }
    b.catch_up();
    for a in 1..=n {
        b.refresh(a).unwrap();
    }
    b.recover(0);
    b
}

/// setup_b with funded insurance on every domain.
fn setup_b_ins(k: usize, ins: u128) -> Book {
    let mut b = Book::new2(
        2,
        300_000,
        &[ins, ins],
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

/// A = `pre(A)` then CloseResolved all; C = CloseResolved all alone. Others must be equal.
fn cmp_close(label: &str, mut a: Book, mut c: Book, fa: String) -> Vec<String> {
    let mut bad = vec![];
    let mid = a.st();
    let (pa, ra) = a.close_all_resolved();
    let (pc, rc) = c.close_all_resolved();
    let (sa, sc) = (a.state(), c.state());
    println!(
        "{label}: tag43={fa}\n  after tag43 {mid}\n  A rounds {ra} payouts {pa:?}\n  C rounds {rc} payouts {pc:?}\n  A {} vault {}\n  C {} vault {}",
        a.st(), a.header.vault.get(), c.st(), c.header.vault.get()
    );
    if pa.iter().any(Option::is_none) {
        bad.push(format!("{label}: A did not finish {pa:?}"));
    }
    if (&sa.0, sa.1, &sa.2) != (&sc.0, sc.1, &sc.2) {
        bad.push(format!(
            "{label}: budgets/ins/B differ A {:?} {} vs C {:?} {}",
            sa.0, sa.1, sc.0, sc.1
        ));
    }
    if pa[1..] != pc[1..] {
        bad.push(format!(
            "{label}: other payouts differ {:?} vs {:?}",
            &pa[1..],
            &pc[1..]
        ));
    }
    bad
}

#[test]
fn rc25_att_resolved_dead_loss_other_gain_insured() {
    let mut bad = vec![];
    for (l_dep, down0, up1) in [(300_000u128, 7u32, 9u32), (300_000, 6, 8), (200_000, 7, 10)] {
        for via in [true, false] {
            let mut b = rc20_shape(l_dep, down0, up1, 10_000_000);
            if via {
                b.market_recovery(1, 1);
            }
            b.resolve();
            let mut a = b.clone();
            let fa = format!("{:?}", a.forfeit(0));
            bad.extend(cmp_close(
                &format!("S2 l_dep={l_dep} d{down0} u{up1} via_rec={via}"),
                a,
                b.clone(),
                fa,
            ));
        }
    }
    println!("RESULT att S2 bad={bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn rc25_att_resolved_dead_gain_other_loss_insured() {
    let mut bad = vec![];
    for k in [6usize, 10, 13, 14, 15] {
        let mut b = setup_b_ins(k, 5_000_000);
        b.market_recovery(1, 1);
        b.resolve();
        let mut a = b.clone();
        let fa = format!("{:?}", a.forfeit(0));
        bad.extend(cmp_close(&format!("S1 k={k}"), a, b.clone(), fa));
    }
    println!("RESULT att S1 bad={bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
}

/// Mode flips between chunked tag 43 calls.
#[test]
fn rc25_att_mode_flip_mid_chunk() {
    let mut bad = vec![];
    for k in [6usize, 10, 13, 15] {
        for ins in [0u128, 5_000_000] {
            // (1) Recovery: 3 chunk calls budget 1, then Resolve, then tag 43 again, then close all.
            let mut b = setup_b_ins(k, ins);
            b.market_recovery(1, 1);
            let mut x = b.clone();
            let mut partial = 0;
            for _ in 0..3 {
                let r = x.forfeit_b(0, 1);
                if x.leg_active(0) && r.is_ok() {
                    partial += 1;
                }
            }
            let mut y = b.clone();
            let yo = format!("{:?}", y.forfeit(0));
            y.resolve();
            x.resolve();
            let xo = format!("{:?}", x.forfeit(0));
            let mut c = b.clone();
            c.resolve();
            println!(
                "FLIP1 k={k} ins={ins} partial={partial} x_tag43_resolved={xo} y_onecall_rec={yo}"
            );
            bad.extend(cmp_close(
                &format!("FLIP1x k={k} ins={ins}"),
                x.clone(),
                c.clone(),
                xo,
            ));
            // y: finished in Recovery, then resolved, compare with close alone too (info)
            bad.extend(
                cmp_close(&format!("FLIP1y k={k} ins={ins}"), y.clone(), c.clone(), yo)
                    .into_iter()
                    .map(|s| format!("(info) {s}"))
                    .collect::<Vec<_>>(),
            );
            // (2) Live -> Recovery mid-chunk: compare with one call in Live.
            let base = setup_b_ins(k, ins);
            let mut live1 = base.clone();
            let lo = live1.forfeit(0);
            let mut z = base.clone();
            for _ in 0..3 {
                let _ = z.forfeit_b(0, 1);
            }
            z.market_recovery(1, 1);
            let mut calls = 0;
            while z.leg_active(0) && calls < 200_000 {
                calls += 1;
                if z.forfeit_b(0, 997).is_err() {
                    break;
                }
            }
            z.conservation("flip2");
            let (sz, sl) = (z.state(), live1.state());
            println!(
                "FLIP2 k={k} ins={ins} calls={calls} live={lo:?}\n  live {}\n  flip {}",
                live1.st(),
                z.st()
            );
            if (&sz.0, sz.1, &sz.3) != (&sl.0, sl.1, &sl.3) || z.leg_active(0) {
                bad.push(format!(
                    "FLIP2 k={k} ins={ins}: Live->Recovery mid-chunk != Live one call"
                ));
            }
        }
    }
    println!("RESULT att FLIP bad={bad:?}");
    let real: Vec<_> = bad.iter().filter(|s| !s.starts_with("(info)")).collect();
    assert!(real.is_empty(), "{bad:?}");
}

impl Book {
    fn topups(&mut self, po: &mut Vec<Option<u128>>) -> Vec<String> {
        let mut log = vec![];
        for _round in 0..8 {
            for i in 0..self.accounts.len() {
                let r = self.tx(i, |m, a| m.claim_resolved_payout_topup_not_atomic(a));
                if let Ok(x) = r {
                    if x > 0 {
                        po[i] = Some(po[i].unwrap_or(0) + x);
                        log.push(format!("acct{i}+{x}"));
                    }
                }
            }
        }
        log
    }
}

// ===== RISK seat rc-eng421-fc (round 3): Resolved tag 43 with dead leg K/F LOSS and other-asset GAIN =====
fn setup_loss(l_dep: u128, up1: usize, down0: usize, ins: u128) -> Book {
    let mut b = Book::new(2, l_dep, &[ins, ins]);
    for d in [0usize, 2] {
        b.m().deposit_domain_insurance_not_atomic(d, ins).unwrap();
        b.deposited += ins;
    }
    for _ in 0..up1 {
        b.step(1, true);
    }
    for _ in 0..down0 {
        b.step(0, false);
    }
    b.recover(0);
    b
}

#[test]
fn rc25_risk_resolved_tag43_dead_loss_other_gain() {
    let mut report = vec![];
    for (l_dep, up1, down0) in [
        (200_000u128, 4usize, 5usize),
        (200_000, 6, 6),
        (250_000, 3, 7),
        (200_000, 8, 4),
        (300_000, 3, 8),
    ] {
        for path in ["live-resolve", "mrec-resolve"] {
            let mut b = setup_loss(l_dep, up1, down0, 1_000_000);
            // Live / market-Recovery references for tag 43 (settles other legs first)
            let mut live = b.clone();
            let lo = live.forfeit(0);
            if path == "mrec-resolve" {
                b.market_recovery(1, 1);
            }
            let slot = b.slot;
            match b.m().resolve_market_not_atomic(slot) {
                Ok(()) => {}
                Err(e) => {
                    println!("{l_dep}/{up1}/{down0} {path}: resolve err {e:?}");
                    continue;
                }
            }
            assert_eq!(b.header.mode, 1);
            let mut a = b.clone();
            let mut c = b.clone();
            let l_before = (
                a.accounts[L].pnl.get(),
                a.accounts[L].capital.get(),
                a.eq(L),
            );
            let fa = a.forfeit(0);
            let l_after = (a.accounts[L].pnl.get(), a.accounts[L].capital.get());
            let (mut pa, ra) = a.close_all_resolved();
            let (mut pc, rc) = c.close_all_resolved();
            let ta = a.topups(&mut pa);
            let tc = c.topups(&mut pc);
            println!(
                "  topups A {ta:?} C {tc:?} L receipt A {:?} C {:?}",
                a.accounts[L].resolved_payout_receipt.try_to_runtime(),
                c.accounts[L].resolved_payout_receipt.try_to_runtime()
            );
            let (sa, sc) = (a.state(), c.state());
            let mut bad = vec![];
            for (bk, po, label) in [(&a, &pa, "A"), (&c, &pc, "C")] {
                let paid: u128 = po.iter().map(|p| p.unwrap_or(0)).sum();
                if bk.header.vault.get() + paid != bk.deposited {
                    bad.push(format!("{label} vault+paid != deposited"));
                }
            }
            if pa.iter().any(Option::is_none) || pc.iter().any(Option::is_none) {
                bad.push("unfinished".into());
            }
            if (&sa.0, sa.1, &sa.2) != (&sc.0, sc.1, &sc.2) {
                bad.push("budgets/ins/B differ".into());
            }
            if pa[1..] != pc[1..] {
                bad.push("other payouts differ".into());
            }
            if pa[L].unwrap_or(0) > pc[L].unwrap_or(0) {
                bad.push(format!(
                    "L paid MORE after tag43: {:?} vs {:?}",
                    pa[L], pc[L]
                ));
            }
            println!(
                "{l_dep}/{up1}/{down0} {path}: live tag43={lo:?}\n  live {}\n  L before {l_before:?} after tag43 {l_after:?} tag43={fa:?}\n  A rounds {ra} payouts {pa:?} {} vault {}\n  C rounds {rc} payouts {pc:?} {} vault {}\n  BAD {bad:?}",
                live.st(), a.st(), a.header.vault.get(), c.st(), c.header.vault.get()
            );
            if !bad.is_empty() {
                report.push(format!("{l_dep}/{up1}/{down0} {path}: {bad:?}"));
            }
        }
    }
    println!("RESULT zz resolved-loss bad={report:?}");
    assert!(report.is_empty(), "{report:?}");
}

/// RC25-2: the dead-loss / other-asset-gain shape with funded (10,000,000 per domain) and with
/// zero insurance, in market Live, market Recovery and Resolved (reached from Live and from
/// market Recovery).
/// - Live / Recovery: tag 43 succeeds, uses no insurance, books no residual, charges no other
///   domain, leaves every insurance budget, B index and every other account unchanged, and L's
///   asset-1 gain nets the asset-0 loss (L ends with the equity the honest order leaves:
///   refresh L, then tag 43). Market Recovery equals Live.
/// - Resolved: tag 43 is refused with `V16_RESOLVED_FORFEIT_OTHER_LEGS_OPEN` and changes nothing.
///   CloseResolved on every account then finishes, uses no insurance, moves no B index, and
///   pays out exactly the vault.
/// Red on ad9db769 (RC23-1): in Resolved tag 43 returned Ok with insurance_used 1,663 /
/// 101,663 (funded) and charged the short side through B (zero insurance).
#[test]
fn rc25_dead_loss_other_gain_all_modes() {
    let mut bad = vec![];
    let shapes: [(u128, u32, u32); 3] = [(300_000, 7, 9), (300_000, 6, 8), (200_000, 7, 10)];
    for (l_dep, down0, up1) in shapes {
        for ins in [0u128, 10_000_000] {
            let tag = format!("l_dep={l_dep} d{down0} u{up1} ins={ins}");
            let base = rc20_shape(l_dep, down0, up1, ins);
            // Live and market Recovery.
            let mut live_after = None;
            for mode in ["live", "mrec"] {
                let mut b = base.clone();
                if mode == "mrec" {
                    b.market_recovery(1, 1);
                }
                let before = b.state();
                let mut honest = b.clone();
                let hr = honest.refresh(L);
                let ho = honest.forfeit(0);
                let o = match b.forfeit(0) {
                    Ok(o) => o,
                    Err(e) => {
                        bad.push(format!("{tag} {mode}: tag 43 err {e:?}"));
                        continue;
                    }
                };
                b.conservation(mode);
                let after = b.state();
                println!(
                    "{tag} {mode}: tag43={o:?}\n  honest refresh={hr:?} tag43={ho:?}\n  before {before:?}\n  after  {}\n  honest {}",
                    b.st(),
                    honest.st()
                );
                if o.insurance_used != 0 || o.other_domain_charged != 0 || o.residual_booked != 0 {
                    bad.push(format!(
                        "{tag} {mode}: charged insurance/other domain/residual {o:?}"
                    ));
                }
                if (&after.0, after.1, &after.2) != (&before.0, before.1, &before.2) {
                    bad.push(format!(
                        "{tag} {mode}: insurance budgets / insurance / B moved"
                    ));
                }
                if after.3[1..] != before.3[1..] {
                    bad.push(format!("{tag} {mode}: another account was charged"));
                }
                if hr.is_ok() && ho.is_ok() && honest.eq(L) != b.eq(L) {
                    bad.push(format!(
                        "{tag} {mode}: L equity {} != honest order {}",
                        b.eq(L),
                        honest.eq(L)
                    ));
                }
                if hr.is_err() || ho.is_err() {
                    bad.push(format!(
                        "{tag} {mode}: honest order unavailable {hr:?} {ho:?}"
                    ));
                }
                if mode == "live" {
                    live_after = Some(after);
                } else if live_after.as_ref().map(|l| (&l.0, l.1, &l.3))
                    != Some((&after.0, after.1, &after.3))
                {
                    bad.push(format!("{tag}: market Recovery != Live"));
                }
            }
            // Resolved, from Live and from market Recovery.
            for via in [false, true] {
                let mut b = base.clone();
                if via {
                    b.market_recovery(1, 1);
                }
                b.resolve();
                let before = b.state();
                let l_legs = b.accounts[L].legs;
                match b.forfeit(0) {
                    Err(e) if e == percolator::V16_RESOLVED_FORFEIT_OTHER_LEGS_OPEN => {}
                    other => bad.push(format!(
                        "{tag} resolved via_rec={via}: tag 43 not refused: {other:?}"
                    )),
                }
                if b.state() != before || b.accounts[L].legs != l_legs {
                    bad.push(format!(
                        "{tag} resolved via_rec={via}: refused tag 43 changed state"
                    ));
                }
                let (po, rounds) = b.close_all_resolved();
                let after = b.state();
                let paid: u128 = po.iter().map(|p| p.unwrap_or(0)).sum();
                println!(
                    "{tag} resolved via_rec={via}: rounds {rounds} payouts {po:?}\n  before {before:?}\n  after  {} vault {}",
                    b.st(),
                    b.header.vault.get()
                );
                if po.iter().any(Option::is_none) {
                    bad.push(format!(
                        "{tag} resolved via_rec={via}: close did not finish {po:?}"
                    ));
                }
                if (&after.0, after.1) != (&before.0, before.1) {
                    bad.push(format!(
                        "{tag} resolved via_rec={via}: CloseResolved used insurance"
                    ));
                }
                if after.2 != before.2 {
                    bad.push(format!(
                        "{tag} resolved via_rec={via}: CloseResolved moved B"
                    ));
                }
                if b.header.vault.get() + paid != b.deposited {
                    bad.push(format!(
                        "{tag} resolved via_rec={via}: vault + payouts != deposited"
                    ));
                }
            }
        }
    }
    println!("RESULT rc25 all-modes bad={bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
}
