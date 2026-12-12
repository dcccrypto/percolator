//! Round 8 cross tests: #431 (Lean 74d0e1b S1(a): a solvent unilateral close may not take an asset
//! out of unit `A`; any bankrupt cut below unit `A` arms the wrapper's D24 episode) against #421 R2
//! (tag 130 / tag 43 settle every other leg K/F + pending B before the dead-leg exit).
//!
//! The Recovery-leg exits never remove opposite-side effective OI: the dead leg is cleared from its
//! own side and a residual goes to insurance, then the opposite side's B index (never `A`). So
//! S1(a) has nothing to gate on these paths and they cannot arm D24 (its input is `A < ADL_ONE`).
//! The other-leg settle is the refresh crank's settlement, which moves no OI either.
//! - I1 `r8_i1_exit_at_unit_a_moves_no_a_and_no_opposite_oi`: dead leg at unit `A`, both exits,
//!   all modes they run in, funded and zero insurance (B booking path).
//! - I2 `r8_i2_exit_after_bankrupt_cut_on_other_asset_moves_no_a`: the other leg's asset is below
//!   unit `A` after a bankrupt liquidation (the S1(a)-admitted mode-0 cut); the exit settles that
//!   leg at its effective quantity and leaves every `A` and OI where the cut put them.
//! Fixture copied from tests/rc25_resolved_tag43_refused.rs.
#![allow(dead_code)]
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

/// (a_long, a_short, oi_eff_long, oi_eff_short) for every asset.
fn adl(b: &Book) -> Vec<(u128, u128, u128, u128)> {
    (0..b.n)
        .map(|a| {
            let s = b.asset(a);
            (s.a_long, s.a_short, s.oi_eff_long_q, s.oi_eff_short_q)
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
enum Exit {
    Tag43Live,
    Tag43MarketRecovery,
    Tag130Live,
}

fn run_exit(b: &mut Book, e: Exit) -> String {
    match e {
        Exit::Tag43Live => format!("{:?}", b.forfeit(0)),
        Exit::Tag43MarketRecovery => {
            b.market_recovery(1, 1);
            format!("{:?}", b.forfeit(0))
        }
        Exit::Tag130Live => format!(
            "{:?}",
            b.tx(L, |m, a| m.close_recovery_leg_at_mark_not_atomic(a, 0))
        ),
    }
}

/// The dead asset 0's long side loses the leg's OI and nothing else may move: asset 0's short-side
/// effective OI (what S1(a) protects), every `A`, and asset 1 entirely.
fn assert_exit_moved_no_a(label: &str, before: &[(u128, u128, u128, u128)], b: &Book) {
    let after = adl(b);
    for a in 0..b.n {
        let (al0, as0, ol0, os0) = before[a];
        let (al1, as1, ol1, os1) = after[a];
        assert_eq!((al1, as1), (al0, as0), "{label}: asset {a} A moved");
        assert_eq!(
            os1, os0,
            "{label}: asset {a} short (opposite) effective OI moved"
        );
        if a != 0 {
            assert_eq!(ol1, ol0, "{label}: asset {a} long effective OI moved");
        }
    }
}

#[test]
fn r8_i1_exit_at_unit_a_moves_no_a_and_no_opposite_oi() {
    let mut ran = 0;
    for ins0 in [10_000_000u128, 0] {
        for (l_dep, down0, up1) in [(300_000u128, 7u32, 9u32), (300_000, 6, 8), (200_000, 7, 10)] {
            for e in [Exit::Tag43Live, Exit::Tag43MarketRecovery, Exit::Tag130Live] {
                let mut b = rc20_shape(l_dep, down0, up1, ins0);
                let before = adl(&b);
                for (a, &(al, ash, _, _)) in before.iter().enumerate() {
                    assert_eq!(
                        (al, ash),
                        (percolator::ADL_ONE, percolator::ADL_ONE),
                        "asset {a} not at unit A"
                    );
                }
                let label = format!("ins0 {ins0} shape ({l_dep},{down0},{up1}) {e:?}");
                let before = adl(&b);
                let r = run_exit(&mut b, e);
                println!("{label}: {r}\n  {:?}\n  {}", adl(&b), b.st());
                assert!(r.starts_with("Ok"), "{label}: exit refused {r}");
                assert!(!b.leg_active(0), "{label}: dead leg still open");
                assert_exit_moved_no_a(&label, &before, &b);
                b.conservation(&label);
                ran += 1;
            }
        }
    }
    assert_eq!(ran, 18);
}

#[test]
fn r8_i2_exit_after_bankrupt_cut_on_other_asset_moves_no_a() {
    let mut cut_seen = 0;
    for k in 6..=12usize {
        for ins in [0u128, 10_000_000] {
            for e in [Exit::Tag43Live, Exit::Tag43MarketRecovery, Exit::Tag130Live] {
                let mut b = setup_b_ins(k, ins);
                let before = adl(&b);
                let (a1l, a1s, _, _) = before[1];
                let label = format!("k {k} ins {ins} {e:?} A1 ({a1l},{a1s})");
                if a1l == percolator::ADL_ONE && a1s == percolator::ADL_ONE {
                    println!("{label}: no cut below unit A on asset 1, skipped");
                    continue;
                }
                cut_seen += 1;
                let r = run_exit(&mut b, e);
                println!("{label}: {r}\n  {:?}\n  {}", adl(&b), b.st());
                assert!(r.starts_with("Ok"), "{label}: exit refused {r}");
                assert_exit_moved_no_a(&label, &before, &b);
                b.conservation(&label);
            }
        }
    }
    assert!(
        cut_seen > 0,
        "fixture never produced a bankrupt cut below unit A on asset 1"
    );
}
