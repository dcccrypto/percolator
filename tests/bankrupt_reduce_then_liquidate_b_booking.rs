//! A bankrupt short that sheds most of its position by trade before it is liquidated has its
//! whole deficit booked onto the B index of the one small long left on the other side.
use percolator::{
    AutoCrankObservationV16, AutoCrankWorkV16, EngineAssetSlotV16Account, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account,
    LiquidationRequestV16, ResolvedCloseOutcomeV16, TradeRequestV16, V16Config, V16Result,
    POS_SCALE,
};

#[derive(Clone)]
struct World {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accounts: Vec<PortfolioAccountV16Account>,
    px: Vec<u64>,
    slot: u64,
}

impl World {
    fn new(h_min: u64) -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(1, 1, h_min, 100_000);
        cfg.maintenance_margin_bps = 1_000;
        cfg.initial_margin_bps = 2_000;
        cfg.max_trading_fee_bps = 30;
        cfg.liquidation_fee_bps = 50;
        cfg.liquidation_fee_cap = 1_000_000_000_000;
        cfg.min_nonzero_mm_req = 100;
        cfg.min_nonzero_im_req = 200;
        cfg.max_price_move_bps_per_slot = 50;
        cfg.max_accrual_dt_slots = 4;
        cfg.min_funding_lifetime_slots = 4;
        let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0).unwrap();
        let mut markets = vec![Market::new(0, EngineAssetSlotV16Account::default())];
        header.activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, 1_000_000, 1).unwrap();
        let accounts = (0..3u8)
            .map(|i| {
                let p = ProvenanceHeaderV16Account::from_runtime(&ProvenanceHeaderV16::new([1; 32], [10 + i; 32], [3; 32]));
                let mut a = PortfolioAccountV16Account::default();
                a.init_empty_in_place(p).unwrap();
                a
            })
            .collect();
        let mut w = World { header, markets, accounts, px: vec![1_000_000], slot: 1 };
        w.exec(|m, _| {
            m.accrue_asset_to_not_atomic(0, 1, 1_000_000, 0, true)?;
            Ok(())
        }).unwrap();
        for i in 0..3 {
            w.exec(|m, a| m.register_empty_materialized_portfolio_not_atomic(&PortfolioV16ViewMut::new(&mut a[i]).as_view())).unwrap();
        }
        w
    }

    /// The entry points are `_not_atomic`: roll back a failed call, as the SVM would.
    fn exec<R>(&mut self, f: impl FnOnce(&mut MarketGroupV16ViewMut<'_, u64>, &mut [PortfolioAccountV16Account]) -> V16Result<R>) -> V16Result<R> {
        let snap = self.clone();
        let out = {
            let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
            f(&mut m, &mut self.accounts)
        };
        if out.is_err() { *self = snap; }
        out
    }
    fn on<R>(&mut self, i: usize, f: impl FnOnce(&mut MarketGroupV16ViewMut<'_, u64>, &mut PortfolioV16ViewMut<'_>) -> V16Result<R>) -> V16Result<R> {
        self.exec(|m, a| f(m, &mut PortfolioV16ViewMut::new(&mut a[i])))
    }
    fn deposit(&mut self, i: usize, amt: u128) { self.on(i, |m, a| m.deposit_not_atomic(a, amt)).unwrap(); }
    fn refresh(&mut self, i: usize) { self.on(i, |m, a| m.full_account_refresh_not_atomic(a).map(|_| ())).unwrap(); }
    fn trade(&mut self, long: usize, short: usize, asset: usize, size_q: u128, exec_price: u64, fee_bps: u64) {
        self.exec(|m, a| {
            let (lo, hi) = a.split_at_mut(long.max(short));
            let (l, s) = if long < short { (&mut lo[long], &mut hi[0]) } else { (&mut hi[0], &mut lo[short]) };
            m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
                &mut PortfolioV16ViewMut::new(l), &mut PortfolioV16ViewMut::new(s),
                TradeRequestV16 { asset_index: asset, size_q: size_q as i128, exec_price, fee_bps }, true)
        }).unwrap();
    }
    fn step(&mut self, slot: u64, px: &[u64], funding: &[i128]) {
        self.exec(|m, _| {
            for a in 0..px.len() {
                m.set_asset_raw_oracle_target_not_atomic(a, px[a])?;
                m.accrue_asset_to_not_atomic(a, slot, px[a], funding[a], true)?;
            }
            Ok(())
        }).unwrap();
        self.slot = slot;
        self.px = px.to_vec();
    }
    fn liquidate(&mut self, i: usize) {
        self.on(i, |m, a| m.liquidate_account_not_atomic(a, LiquidationRequestV16 { asset_index: 0 })).unwrap();
    }
    fn close(&mut self, i: usize) -> ResolvedCloseOutcomeV16 {
        self.on(i, |m, a| m.close_resolved_account_not_atomic(a, 0)).unwrap()
    }
    fn crank(&mut self, i: usize) {
        let obs: Vec<_> = self.px.iter().enumerate()
            .map(|(asset_index, p)| AutoCrankObservationV16 { asset_index, effective_price: *p, funding_rate_e9: 0 }).collect();
        let now_slot = self.slot;
        self.on(i, |m, a| m.permissionless_auto_crank_not_atomic(a, AutoCrankWorkV16 { now_slot, observations: &obs, resolved_close_fee_rate_per_slot: 0 })).unwrap();
    }
}

const ALICE: usize = 0;
const BOB: usize = 1;
const CAROL: usize = 2;

/// Alice long 1 unit, Bob long 1,000 units, Carol short 1,001 units against both.
/// The price then rises 25% with nobody touching Carol, so she is bankrupt.
fn world() -> World {
    let mut w = World::new(0);
    w.deposit(ALICE, 1_000_000);
    w.deposit(BOB, 1_000_000_000);
    w.deposit(CAROL, 210_000_000);
    w.step(2, &[1_000_000], &[0]);
    w.trade(ALICE, CAROL, 0, POS_SCALE, 1_000_000, 0);
    w.trade(BOB, CAROL, 0, 1_000 * POS_SCALE, 1_000_000, 0);
    let mut px = 1_000_000u64;
    while px < 1_250_000 {
        px = px * 10_200 / 10_000;
        let s = w.slot + 4;
        w.step(s, &[px], &[0]);
    }
    w
}

/// Liquidates Carol (after Bob trades out through her, if `bob_closes_first`), settles, then
/// resolves and closes everyone. Returns the payouts.
fn run(bob_closes_first: bool) -> Vec<u128> {
    let mut w = world();
    if bob_closes_first {
        // Bob sells his whole long to Carol. For Carol it is a reducing fill, so it is accepted
        // although she is below zero equity. She is left short 1 unit with the same deficit.
        let px = w.px[0];
        w.trade(CAROL, BOB, 0, 1_000 * POS_SCALE, px, 0);
    } else {
        w.refresh(CAROL);
    }
    w.liquidate(CAROL);
    for _ in 0..4 {
        for i in [ALICE, BOB] { w.crank(i); }
    }
    println!(
        "bob_closes_first {bob_closes_first}: Alice cap {} pnl {} | Bob cap {} pnl {}",
        w.accounts[ALICE].capital.get(), w.accounts[ALICE].pnl.get(),
        w.accounts[BOB].capital.get(), w.accounts[BOB].pnl.get(),
    );
    for i in 0..3 { w.refresh(i); }
    let s = w.slot + 1;
    w.exec(|m, _| m.resolve_market_not_atomic(s)).unwrap();
    let mut paid = vec![None; 3];
    for _ in 0..32 {
        for i in 0..3 {
            if paid[i].is_none() {
                if let ResolvedCloseOutcomeV16::Closed { payout } = w.close(i) { paid[i] = Some(payout); }
            }
        }
    }
    println!("   payouts Alice {:?} Bob {:?} Carol {:?}", paid[ALICE], paid[BOB], paid[CAROL]);
    paid.into_iter().map(|p| p.expect("account closed")).collect()
}

#[test]
#[ignore = "upstream issue 280: reproduces on fork (e474de3d); un-ignore with the fix"]
fn bankrupt_deficit_follows_the_opposite_side_weight() {
    let reference = run(false);
    let after_bob = run(true);
    // master afdadeca:
    //   bob_closes_first false: Alice cap 1000000 pnl 209791 | Bob cap 1000000000 pnl 209790210
    //      payouts Alice Some(1209790) Bob Some(1209790210) Carol Some(0)
    //   bob_closes_first true: Alice cap 0 pnl -57237000 | Bob cap 1000000000 pnl 268237000
    //      payouts Alice Some(0) Bob Some(1210999999) Carol Some(0)
    assert!(
        after_bob[ALICE] + 1_000 >= reference[ALICE],
        "Alice is paid {} instead of {} because Bob traded out through Carol first",
        after_bob[ALICE], reference[ALICE]
    );
}
