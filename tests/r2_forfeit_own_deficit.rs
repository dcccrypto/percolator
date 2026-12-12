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

/// moves[a] = signed 5% steps of asset a before (dead assets) / after Recovery is forced.
/// `dead`: assets forced into Recovery (in that order); the forfeit runs on dead[0] (then dead[1..]).
/// Returns (stale, honest) final states.
fn run(n: usize, l_dep: u128, ins: &[u128], moves: &[i32], dead: &[usize], label: &str) -> bool {
    let mut b = Book::new(n, l_dep, ins);
    // live assets move first, then dead assets, so the dead legs' moves are accrued.
    for a in (0..n)
        .filter(|a| !dead.contains(a))
        .chain(dead.iter().copied())
    {
        for _ in 0..moves[a].unsigned_abs() {
            b.step(a, moves[a] > 0);
        }
    }
    for a in 1..=n {
        b.refresh(a).unwrap();
    }
    for &d in dead {
        b.recover(d);
    }
    // L untouched since the trade: every leg's K/F stale.
    let mut stale = b.clone();
    let mut honest = b.clone();
    let mut s_out = Vec::new();
    let mut h_out = Vec::new();
    for &d in dead {
        s_out.push(format!("{:?}", stale.forfeit(d)));
    }
    honest.refresh(L).unwrap();
    for &d in dead {
        h_out.push(format!("{:?}", honest.forfeit(d)));
    }
    stale.conservation(&format!("{label} stale"));
    honest.conservation(&format!("{label} honest"));
    let (s, h) = (stale.state(), honest.state());
    let same_charges = s.0 == h.0 && s.1 == h.1 && s.2 == h.2 && s.3[1..] == h.3[1..];
    let l_not_better = (s.3[L].0 as i128 + s.3[L].1) <= (h.3[L].0 as i128 + h.3[L].1)
        && s.3[L].1.min(0) >= h.3[L].1.min(0);
    println!("== {label}\n stale  out {s_out:?}\n honest out {h_out:?}");
    println!(
        " stale  budgets {:?} ins {} B {:?} accts {:?}",
        s.0, s.1, s.2, s.3
    );
    println!(
        " honest budgets {:?} ins {} B {:?} accts {:?}",
        h.0, h.1, h.2, h.3
    );
    println!(" same_charges={same_charges} l_not_better={l_not_better}");
    same_charges && l_not_better
}

/// Case 2d' alone, with the exact number the council reproduced.
#[test]
fn r2o_2d_prime_gain_then_loss_books_nothing_on_asset_1() {
    assert!(run(2, 200_000, &[0, 0], &[2, -6], &[0, 1], "2d'"));
}

#[test]
fn r2o_tag43_forfeit_never_moves_own_deficit_to_others() {
    let mut bad = Vec::new();
    let cases: Vec<(&str, usize, u128, Vec<u128>, Vec<i32>, Vec<usize>)> = vec![
        // dead leg LOSS, other leg gain (boring_57 shape, tag 43)
        (
            "2a dead loss / other gain",
            2,
            200_000,
            vec![0, 0],
            vec![-6, 2],
            vec![0],
        ),
        (
            "2a' with insurance",
            2,
            200_000,
            vec![500_000, 0],
            vec![-6, 2],
            vec![0],
        ),
        // net>0 branch: dead leg GAIN, other leg big loss (L bankrupt on asset 1)
        (
            "2b dead gain / other loss bankrupt",
            2,
            200_000,
            vec![0, 0],
            vec![3, -6],
            vec![0],
        ),
        (
            "2b' dead gain / other loss, ins on 1",
            2,
            200_000,
            vec![0, 500_000],
            vec![3, -6],
            vec![0],
        ),
        (
            "2b'' dead gain / other small loss",
            2,
            200_000,
            vec![0, 0],
            vec![3, -1],
            vec![0],
        ),
        // 3 assets
        (
            "3a dead loss / two gains",
            3,
            300_000,
            vec![0, 0, 0],
            vec![-6, 1, 2],
            vec![0],
        ),
        (
            "3b dead loss / gain + loss",
            3,
            300_000,
            vec![0, 0, 0],
            vec![-6, 3, -2],
            vec![0],
        ),
        (
            "3c dead gain / two losses",
            3,
            300_000,
            vec![0, 300_000, 0],
            vec![2, -4, -3],
            vec![0],
        ),
        // both legs dead
        (
            "2d both dead, loss then gain",
            2,
            200_000,
            vec![0, 0],
            vec![-6, 2],
            vec![0, 1],
        ),
        (
            "2d' both dead, gain then loss",
            2,
            200_000,
            vec![0, 0],
            vec![2, -6],
            vec![0, 1],
        ),
        // partial: the gain covers the deficit with some left over (only the excess forfeited)
        (
            "2e dead big gain / other loss bankrupt",
            2,
            200_000,
            vec![0, 0],
            vec![8, -6],
            vec![0],
        ),
        (
            "2e' both dead, big gain then loss",
            2,
            200_000,
            vec![0, 0],
            vec![8, -6],
            vec![0, 1],
        ),
        // solvent: the whole gain is still forfeited (r2f)
        (
            "2f dead gain / other loss solvent",
            2,
            2_000_000,
            vec![0, 0],
            vec![3, -6],
            vec![0],
        ),
    ];
    for (label, n, dep, ins, mv, dead) in cases {
        let ok = std::panic::catch_unwind(|| run(n, dep, &ins, &mv, &dead, label));
        match ok {
            Ok(true) => {}
            Ok(false) => bad.push(format!("{label}: differs")),
            Err(_) => bad.push(format!("{label}: panicked")),
        }
    }
    println!("RESULT bad={bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
}
