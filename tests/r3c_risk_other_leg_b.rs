//! RC7 (council rc-eng421-r2 finding 1, adopted from the risk seat's own cases): tag 43 (owner
//! forfeit) of a dead leg whose K/F net is a GAIN forfeits only the part of that gain the account
//! does not need. Before the fix the whole gain was forfeited even when the account's other legs
//! left it bankrupt, so the deficit the gain would have covered was charged to other users
//! (case 2d': 64,909 booked on asset 1's B index, 0 in the honest order).
//!
//! Property per case: stale order (L untouched, then tag 43 on each dead leg) vs honest order
//! (refresh L, then the same tag 43s): every insurance domain budget, global insurance, every B
//! index and every OTHER account's capital/PnL end equal; L's own deficit (negative PnL) is not
//! larger, and L does not end better off. Conservation holds in both.
//!
//! RC15-1 (council rc-eng421-r3c, risk seat's veto PoC, kept as a regression): the other leg
//! carries pending B loss; red on b96750f7 (k=13: 5,743 booked on others; k=14: 35,456), green
//! once tag 43 settles every other leg's B before the forfeit.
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

/// Break 1: the OTHER leg carries a pending B loss (social loss from a bankrupt short on asset 1).
/// RC7 counts only the dead leg's B loss, so the dead-leg gain is forfeited although the account
/// needs it to pay asset 1's B; the deficit then lands on other users.
#[test]
fn r3c_risk_other_leg_pending_b_loss() {
    let mut bad = vec![];
    for k in [6usize, 10, 12, 13, 14, 15] {
        if let Err(e) = std::panic::catch_unwind(|| case_b(k)) {
            bad.push((k, e.downcast_ref::<String>().cloned()));
        }
    }
    println!("RESULT B bad={bad:?}");
    assert!(bad.is_empty());
}
fn case_b(k: usize) {
    println!("==== case B k={k}");
    // L long 1000 on asset 0 (vs S0 rich), long 1000 on asset 1 vs S1 rich, + long 1000 vs X (small).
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
    println!(
        " X before liq: cap {} pnl {}",
        b.accounts[3].capital.get(),
        b.accounts[3].pnl.get()
    );
    println!(" liq X -> {}", b.liq(3, 1));
    println!(" after liq: {}", b.st());
    for _ in 0..k {
        b.step(1, false);
    }
    for _ in 0..3 {
        b.step(0, true);
    }
    for a in 1..=2 {
        println!(" refresh S{a} {:?}", b.refresh(a));
    }
    b.recover(0);
    let mut stale = b.clone();
    let mut honest = b.clone();
    println!(" stale forfeit -> {:?}", stale.forfeit(0));
    println!(" honest crank -> {:?}", honest.crank(L, 1));
    println!(" honest forfeit -> {:?}", honest.forfeit(0));
    // afterwards a keeper settles L in both worlds
    println!(" stale crank after -> {:?}", stale.crank(L, 1));
    println!(" honest crank after -> {:?}", honest.crank(L, 1));
    println!(" stale  {}\n honest {}", stale.st(), honest.st());
    println!(" L equity stale {} honest {}", stale.eq(L), honest.eq(L));
    // RC15-1: after the forfeit and a keeper settle, every charge (budgets, insurance, every B
    // index) and every OTHER account is equal in both orders, and L has no deficit left over.
    stale.conservation("stale");
    honest.conservation("honest");
    let (s, h) = (stale.state(), honest.state());
    assert!(
        stale.accounts[L].pnl.get().min(0) >= honest.accounts[L].pnl.get().min(0),
        "RC7 gap: stale L deficit {} vs honest {}",
        stale.accounts[L].pnl.get(),
        honest.accounts[L].pnl.get()
    );
    assert_eq!(
        (&s.0, s.1, &s.2, &s.3[1..]),
        (&h.0, h.1, &h.2, &h.3[1..]),
        "charges differ after forfeit"
    );
    // a keeper liquidates L's asset-1 leg in both worlds: who pays L's deficit?
    let stale_liq = stale.liq(L, 1);
    println!(" stale liq L a1 -> {stale_liq}");
    println!(" honest liq L a1 -> {}", honest.liq(L, 1));
    println!(
        " after liq stale  {}\n after liq honest {}",
        stale.st(),
        honest.st()
    );
    stale.conservation("stale");
    honest.conservation("honest");
    let (s, h) = (stale.state(), honest.state());
    // In the stale order the owner forfeited the dead-leg gain it did not need (its own choice),
    // so L sits at 0 equity and its asset-1 leg is liquidatable; that liquidation books nothing
    // (its side then empties and resets B, which no account holds). Nobody else pays.
    assert!(
        !stale_liq.contains("residual_booked: ") || stale_liq.contains("residual_booked: 0,"),
        "stale liquidation of L booked a residual: {stale_liq}"
    );
    assert_eq!(
        (&s.0, s.1, &s.3[1..]),
        (&h.0, h.1, &h.3[1..]),
        "charges differ after liquidation"
    );
}

/// Break 2: the dead leg's gain is only partly backed (its counterparty S0 is bankrupt), so a
/// gain credited at face only nets part of the loss. RC7 keeps exactly the deficit at FACE.
#[test]
fn r3c_risk_haircut_source_domain() {
    let mut bad = vec![];
    for k in [3usize, 4, 5, 6, 7] {
        if let Err(e) = std::panic::catch_unwind(|| case_h(k)) {
            bad.push((k, e.downcast_ref::<String>().cloned()));
        }
    }
    println!("RESULT H bad={bad:?}");
    assert!(bad.is_empty());
}
fn case_h(k: usize) {
    println!("==== case H k={k}");
    let mut b = Book::new2(2, 200_000, &[0, 0], &[100_000, RICH], None);
    for _ in 0..k {
        b.step(1, false);
    }
    for _ in 0..3 {
        b.step(0, true);
    }
    for a in 1..=2 {
        println!(" refresh S{a} {:?}", b.refresh(a));
    }
    b.recover(0);
    let mut stale = b.clone();
    let mut honest = b.clone();
    println!(" stale forfeit -> {:?}", stale.forfeit(0));
    println!(" honest refresh -> {:?}", honest.refresh(L));
    println!(" honest forfeit -> {:?}", honest.forfeit(0));
    println!(" stale  {}\n honest {}", stale.st(), honest.st());
    println!(" L equity stale {} honest {}", stale.eq(L), honest.eq(L));
    stale.conservation("stale");
    honest.conservation("honest");
    let (s, h) = (stale.state(), honest.state());
    assert!(
        stale.accounts[L].pnl.get().min(0) >= honest.accounts[L].pnl.get().min(0),
        "haircut gap: stale L pnl {} vs honest {}",
        stale.accounts[L].pnl.get(),
        honest.accounts[L].pnl.get()
    );
    assert_eq!((s.0, s.1, s.2), (h.0, h.1, h.2), "charges differ");
}

/// 3-asset partial: dead gain on 0 covers losses on 1 and 2 with some left over.
#[test]
fn r3c_risk_three_asset_partial() {
    let mut b = Book::new2(3, 300_000, &[0, 0, 0], &[RICH; 3], None);
    for _ in 0..3 {
        b.step(1, false);
    }
    for _ in 0..2 {
        b.step(2, false);
    }
    for _ in 0..6 {
        b.step(0, true);
    }
    for a in 1..=3 {
        b.refresh(a).unwrap();
    }
    b.recover(0);
    let mut stale = b.clone();
    let mut honest = b.clone();
    println!(" stale forfeit -> {:?}", stale.forfeit(0));
    honest.refresh(L).unwrap();
    println!(" honest forfeit -> {:?}", honest.forfeit(0));
    println!(" stale  {}\n honest {}", stale.st(), honest.st());
    stale.conservation("stale");
    honest.conservation("honest");
    let (s, h) = (stale.state(), honest.state());
    assert_eq!((s.0, s.1, s.2, &s.3[1..]), (h.0, h.1, h.2, &h.3[1..]));
    assert!(stale.eq(L) <= honest.eq(L));
}
