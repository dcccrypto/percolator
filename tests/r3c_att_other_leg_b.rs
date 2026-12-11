//! RC15-1/RC15-2 (council rc-eng421-r3c, attacker seat's PoCs, kept as regressions).
//! `att_r3c_b_only_bankrupt`: the other leg's pending B makes L bankrupt; red on b96750f7 (tag 43
//! forfeited the whole gain, L -11,309..-49,998 for others), green once tag 43 settles every
//! other leg's B first.
//! `att_r3c_note6_*` (attacker note 6): a gain credited onto negative PnL is cut at the deficit
//! (A1-38 gain wipe), so a stale tag 43 loses a different gain than the honest order. Owner-only:
//! every other account, budget, insurance and B index is equal (checked here). Full equality
//! needs percolator#429 (A1-38 fix); that check is `#[ignore]`d until #429 lands and passes on a
//! local merge of this branch with #429 (lane 421 r4 log scratch-with-429-r2.txt).
use percolator::{
    AssetLifecycleV16, AssetStateV16, EngineAssetSlotV16Account, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PortfolioAccountV16Account,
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
        let accounts = (0..=n)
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
            b.dep(a + 1, RICH);
            b.trade(L, a + 1, a, 1_000);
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
    fn add_account(&mut self, seed: u8, dep: u128) -> usize {
        let p = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new(
            [1; 32], [seed; 32], [3; 32],
        ));
        let mut a = PortfolioAccountV16Account::default();
        a.init_empty_in_place(p).unwrap();
        self.accounts.push(a);
        let i = self.accounts.len() - 1;
        self.dep(i, dep);
        i
    }
    fn trade_any(&mut self, long: usize, short: usize, asset: usize, q: i128) {
        if long < short {
            return self.trade(long, short, asset, q);
        }
        let px = self.p[asset];
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        let (l, r) = self.accounts.split_at_mut(long);
        m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
            &mut PortfolioV16ViewMut::new(&mut r[0]),
            &mut PortfolioV16ViewMut::new(&mut l[short]),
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
    fn liq(
        &mut self,
        i: usize,
        asset: usize,
    ) -> Result<percolator::LiquidationOutcomeV16, V16Error> {
        self.tx(i, |m, a| {
            m.liquidate_account_not_atomic(
                a,
                percolator::LiquidationRequestV16 { asset_index: asset },
            )
        })
    }
    fn settle_b(&mut self, i: usize, asset: usize) -> String {
        let (slot, px) = (self.slot, self.p[asset]);
        let r = self.tx(i, |m, a| {
            m.permissionless_crank_not_atomic(
                a,
                percolator::PermissionlessCrankRequestV16 {
                    now_slot: slot,
                    asset_index: asset,
                    effective_price: px,
                    funding_rate_e9: 0,
                    action: percolator::PermissionlessCrankActionV16::SettleB {
                        asset_index: asset,
                    },
                },
            )
        });
        format!("{r:?}")
    }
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
    fn pending_b(&self, i: usize, asset: usize) -> String {
        let a = &self.accounts[i];
        let s = self.asset(asset);
        format!(
            "legs={:?} b_long={} b_short={}",
            a.legs
                .iter()
                .filter(|l| l
                    .try_to_runtime()
                    .map(|r| r.active && r.asset_index as usize == asset)
                    .unwrap_or(false))
                .map(|l| {
                    let r = l.try_to_runtime().unwrap();
                    (r.side, r.b_snap, r.loss_weight)
                })
                .collect::<Vec<_>>(),
            s.b_long_num,
            s.b_short_num
        )
    }
}

/// ATTACKER r3c: L long on assets 0 (dead, gain), 1 (pending B loss from a bankrupt short X),
/// 2 (big K/F loss). Tag 43 on asset 0 without a refresh counts only K/F of the other legs as
/// "own deficit", not the other legs' pending B loss; the honest order (refresh, then tag 43)
/// counts it. Compare L's deficit after both orders and a final refresh.
fn attack(l_dep: u128, x_dep: u128, up1: u32, down2: u32, up0: u32) -> bool {
    attack2(l_dep, x_dep, up1, 0, down2, up0)
}
fn attack2(l_dep: u128, x_dep: u128, up1: u32, down1: u32, down2: u32, up0: u32) -> bool {
    let n = 3;
    let mut b = Book::new(n, l_dep, &[0, 0, 0]);
    let y = b.add_account(77, RICH);
    let x = b.add_account(78, x_dep);
    println!(
        "loss_stale_active={:?} slot={} asset1 slot_last={}",
        b.header.loss_stale_active,
        b.slot,
        b.asset(1).slot_last
    );
    for a in 0..=n {
        b.refresh(a).unwrap();
    }
    b.step(1, true);
    b.step(1, false);
    b.catch_up();
    for a in 0..=n {
        b.refresh(a).unwrap();
    }
    println!(
        "loss_stale_active={:?} hdr_slot={} b.slot={} sl={:?} stale={:?}",
        b.header.loss_stale_active,
        b.header.current_slot.get(),
        b.slot,
        (0..n).map(|i| b.asset(i).slot_last).collect::<Vec<_>>(),
        (0..n)
            .map(|i| (
                b.asset(i).stale_account_count_long,
                b.asset(i).stale_account_count_short
            ))
            .collect::<Vec<_>>()
    );
    b.trade_any(y, x, 1, 1_000);
    for _ in 0..up1 {
        b.step(1, true);
    }
    b.catch_up();
    for a in 1..=n {
        b.refresh(a).unwrap();
    }
    b.refresh(y).unwrap();
    let lo = b.liq(x, 1);
    println!("liq X: {lo:?}");
    println!("after liq: L asset1 {}", b.pending_b(L, 1));
    for _ in 0..down1 {
        b.step(1, false);
    }
    for _ in 0..down2 {
        b.step(2, false);
    }
    for _ in 0..up0 {
        b.step(0, true);
    }
    b.catch_up();
    for a in 1..=n {
        b.refresh(a).unwrap();
    }
    let _ = b.refresh(y);
    b.recover(0);
    let mut stale = b.clone();
    let mut honest = b.clone();
    let dbg = |b: &Book, tag: &str| {
        let a = &b.accounts[L];
        println!("   [{tag}] L cap={} pnl={} reserved={} fee_credits={} res_cryst={} res_spent={} res_recv={} lp={:?} legs={:?}", a.capital.get(), a.pnl.get(), a.reserved_pnl.get(), a.fee_credits.get(), a.residual_crystallized_loss_atoms_total.get(), a.residual_spent_principal_atoms_total.get(), a.residual_received_atoms_total.get(), a.loss_provenance.get(), a.legs.iter().filter_map(|l| l.try_to_runtime().ok()).filter(|r| r.active).map(|r| (r.asset_index, r.side, r.k_snap, r.b_snap)).collect::<Vec<_>>());
    };
    dbg(&b, "pre");
    let s_out = stale.forfeit(0);
    dbg(&stale, "stale after tag43");
    let hr = honest.settle_b(L, 1);
    dbg(&honest, "honest after SettleB crank");
    let h_out = honest.forfeit(0);
    dbg(&honest, "honest after tag43");
    println!(" stale out {s_out:?}\n honest refresh {hr:?} out {h_out:?}");
    println!(
        " pre-final stale L (cap,pnl)=({},{}) honest L=({},{})",
        stale.accounts[L].capital.get(),
        stale.accounts[L].pnl.get(),
        honest.accounts[L].capital.get(),
        honest.accounts[L].pnl.get()
    );
    let sr = stale.settle_b(L, 1);
    let hr2 = honest.settle_b(L, 1);
    println!(" final refresh stale {sr:?} honest {hr2:?}");
    stale.conservation("stale");
    honest.conservation("honest");
    let (s, h) = (stale.state(), honest.state());
    println!(
        " stale  budgets {:?} ins {} B {:?} accts {:?}",
        s.0, s.1, s.2, s.3
    );
    println!(
        " honest budgets {:?} ins {} B {:?} accts {:?}",
        h.0, h.1, h.2, h.3
    );
    let s_def = (s.3[L].1 + s.3[L].0 as i128).min(0);
    let h_def = (h.3[L].1 + h.3[L].0 as i128).min(0);
    println!(" L equity-deficit stale={s_def} honest={h_def}");
    s_def >= h_def
}
type St = (Vec<u128>, u128, Vec<(u128, u128)>, Vec<(u128, i128)>);
fn attack_states(l_dep: u128, x_dep: u128, up1: u32, down1: u32, down2: u32, up0: u32) -> (St, St) {
    let n = 3;
    let mut b = Book::new(n, l_dep, &[0, 0, 0]);
    let y = b.add_account(77, RICH);
    let x = b.add_account(78, x_dep);
    for a in 0..=n {
        b.refresh(a).unwrap();
    }
    b.step(1, true);
    b.step(1, false);
    b.catch_up();
    for a in 0..=n {
        b.refresh(a).unwrap();
    }
    b.trade_any(y, x, 1, 1_000);
    for _ in 0..up1 {
        b.step(1, true);
    }
    b.catch_up();
    for a in 1..=n {
        b.refresh(a).unwrap();
    }
    b.refresh(y).unwrap();
    let _ = b.liq(x, 1); // a rich X is not liquidatable (NonProgress), as in `attack2`
    for _ in 0..down1 {
        b.step(1, false);
    }
    for _ in 0..down2 {
        b.step(2, false);
    }
    for _ in 0..up0 {
        b.step(0, true);
    }
    b.catch_up();
    for a in 1..=n {
        b.refresh(a).unwrap();
    }
    let _ = b.refresh(y);
    b.recover(0);
    let mut stale = b.clone();
    let mut honest = b.clone();
    stale.forfeit(0).unwrap();
    honest.settle_b(L, 1);
    honest.forfeit(0).unwrap();
    stale.settle_b(L, 1);
    honest.settle_b(L, 1);
    stale.conservation("stale");
    honest.conservation("honest");
    (stale.state(), honest.state())
}

const NOTE6_CASES: [(u128, u128, u32, u32, u32); 7] = [
    (300_000u128, 120_000u128, 4u32, 7u32, 3u32),
    (300_000, 120_000, 5, 6, 4),
    (300_000, 110_000, 6, 7, 2),
    (300_000, 110_000, 6, 7, 1),
    (300_000, RICH, 6, 7, 1),
    (300_000, RICH, 6, 5, 1),
    (300_000, RICH, 2, 1, 1),
];

/// RC15-2: whatever the stale tag 43 does to L's own gains, nobody else is charged.
#[test]
fn att_r3c_note6_stale_forfeit_charges_only_the_owner() {
    for (l_dep, x_dep, up1, down2, up0) in NOTE6_CASES {
        let (s, h) = attack_states(l_dep, x_dep, up1, 0, down2, up0);
        assert_eq!(
            (&s.0, s.1, &s.2, &s.3[1..]),
            (&h.0, h.1, &h.2, &h.3[1..]),
            "l_dep={l_dep} x_dep={x_dep} up1={up1} down2={down2} up0={up0}: others charged"
        );
    }
}

#[test]
#[ignore = "A1-38 gain wipe: green with percolator#429 merged (lane 421 r4 scratch-with-429-r2.txt)"]
fn att_r3c_other_leg_pending_b_not_counted_as_own_deficit() {
    let mut bad = vec![];
    for (l_dep, x_dep, up1, down2, up0) in [
        (300_000u128, 120_000u128, 4u32, 7u32, 3u32),
        (300_000, 120_000, 5, 6, 4),
        (300_000, 110_000, 6, 7, 2),
        (300_000, 110_000, 6, 7, 1),
        (300_000, RICH, 6, 7, 1),
        (300_000, RICH, 6, 5, 1),
        (300_000, RICH, 2, 1, 1),
    ] {
        let label = format!("l_dep={l_dep} x_dep={x_dep} up1={up1} down2={down2} up0={up0}");
        println!("== {label}");
        match std::panic::catch_unwind(|| attack(l_dep, x_dep, up1, down2, up0)) {
            Ok(true) => {}
            Ok(false) => bad.push(format!("{label}: L deficit larger in stale order")),
            Err(_) => bad.push(format!("{label}: panicked")),
        }
    }
    println!("RESULT bad={bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn att_r3c_b_only_bankrupt() {
    let mut bad = vec![];
    for (up1, down1, down2, up0) in [
        (6u32, 12u32, 5u32, 1u32),
        (6, 13, 5, 1),
        (6, 14, 5, 1),
        (6, 12, 6, 1),
    ] {
        let label = format!("B-only up1={up1} down1={down1} down2={down2} up0={up0}");
        println!("== {label}");
        match std::panic::catch_unwind(|| attack2(300_000, 110_000, up1, down1, down2, up0)) {
            Ok(true) => {}
            Ok(false) => bad.push(format!("{label}: L deficit larger in stale order")),
            Err(_) => bad.push(format!("{label}: panicked")),
        }
    }
    println!("RESULT2 bad={bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
}
