//! RC20-1 (council rc-eng421-f, attacker finding 1, MED, pre-existing in base and in Toly).
//! L is long on assets 0 and 1: the asset-0 leg is deep in loss (beyond capital), the asset-1
//! leg holds a larger unsettled gain, and L is stale (nobody cranked it). Asset 0 goes to
//! Recovery, then the whole market is declared Recovery (mode 2). Tag 43 on asset 0 used to skip
//! the other-leg settle outside Live, so asset-0 insurance paid 1,663 for a loss L's own asset-1
//! gain covers (0 in Live). Tag 43 now settles every other leg (K/F + pending B) in market
//! Recovery too, and the result equals the Live result and the honest order (refresh L, then
//! tag 43). Book harness copied from the council PoC (seats/attacker/poc-market-recovery-tag43.rs).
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
}

type Snapshot = (Vec<u128>, u128, Vec<(u128, u128)>, Vec<(u128, i128)>);

/// Returns the tag 43 outcome and the full chargeable state (budgets, insurance, B, accounts)
/// before and after it.
fn run(
    market_recovery: bool,
    honest: bool,
    l_dep: u128,
    down0: u32,
    up1: u32,
) -> (percolator::DeadLegForfeitOutcomeV16, Snapshot, Snapshot) {
    let n = 2;
    let mut b = Book::new(n, l_dep, &[10_000_000, 0]);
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
    // Counterparties refreshed; L left stale.
    for a in 1..=n {
        b.refresh(a).unwrap();
    }
    b.recover(0);
    if market_recovery {
        let (slot, px) = (b.slot, b.p[1]);
        b.tx(1, |m, a| {
            m.permissionless_crank_not_atomic(
                a,
                percolator::PermissionlessCrankRequestV16 {
                    now_slot: slot,
                    asset_index: 1,
                    effective_price: px,
                    funding_rate_e9: 0,
                    action: percolator::PermissionlessCrankActionV16::Recover(
                        percolator::PermissionlessRecoveryReasonV16::BelowProgressFloor,
                    ),
                },
            )
        })
        .unwrap();
        assert_eq!(b.header.mode, 2, "market Recovery not reached");
    }
    if honest {
        b.refresh(L).unwrap();
    }
    let before = b.state();
    let out = b.forfeit(0).expect("tag 43");
    b.conservation("after tag 43");
    (out, before, b.state())
}

#[test]
fn rc20_market_recovery_tag43_settles_other_legs_like_live() {
    for (l_dep, down0, up1) in [(300_000u128, 7u32, 9u32), (300_000, 6, 8), (200_000, 7, 10)] {
        let (live, live_before, live_after) = run(false, false, l_dep, down0, up1);
        let (rec, rec_before, rec_after) = run(true, false, l_dep, down0, up1);
        let (honest, _, honest_after) = run(true, true, l_dep, down0, up1);
        println!("l_dep={l_dep} down0={down0} up1={up1}\n live={live:?}\n rec={rec:?}\n honest={honest:?}");
        assert_eq!(live.insurance_used, 0, "Live tag 43 charged insurance");
        assert_eq!(
            rec.insurance_used, 0,
            "market-Recovery tag 43 charged insurance for a loss the owner's own gain covers"
        );
        assert_eq!(
            rec.residual_booked, 0,
            "market-Recovery tag 43 booked a residual"
        );
        // Nobody but L is charged: budgets, global insurance and B indexes are untouched.
        assert_eq!(rec_after.0, rec_before.0, "insurance budgets");
        assert_eq!(rec_after.1, rec_before.1, "global insurance");
        assert_eq!(rec_after.2, rec_before.2, "B indexes");
        assert_eq!(live_after.0, live_before.0, "Live insurance budgets");
        // Same end state as Live and as the honest order (refresh L, then tag 43).
        assert_eq!(
            rec_after.3, live_after.3,
            "accounts: market Recovery vs Live"
        );
        assert_eq!(
            rec_after.3, honest_after.3,
            "accounts: stale vs honest order"
        );
        assert_eq!(
            rec_after.0, honest_after.0,
            "budgets: stale vs honest order"
        );
    }
}
