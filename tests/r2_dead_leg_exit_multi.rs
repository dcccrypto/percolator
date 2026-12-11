//! R2 follow-up (council percolator421 findings 1 and 3): both Recovery-leg exits, tag 43 (owner
//! forfeit) and tag 130 (permissionless close at mark), on a 3-asset cross-margin account.
//!
//! Rule pinned here: an exit of the dead asset-0 leg taken in the STALE order (nobody refreshed
//! the account, other legs' gain backing may have lapsed) charges asset 0's insurance and B index
//! exactly what the HONEST keeper order charges (expire every lapsed bucket, refresh the account,
//! then the same exit). A stale other-asset gain therefore never lets the dead leg's shortfall land
//! on asset 0 (Toly percolator-lean 08abab6 #25.2), and the exit is never refused (#34).
//!
//! * `r2g_*`: two lapsed gain buckets at once (both other legs), tag 130 and tag 43 (kills an
//!   "expire one bucket" mutant; adopted from the council risk seat's probe).
//! * `r2p_*`: proptest over moves, idle time, insurance, capital, a second Recovery asset and
//!   (RC15-1) a bankrupt short on asset 1 that leaves pending B on L's LIVE asset-1 leg.
//! * `r2q_*`: fixed B-victim grid (every shape with the pending other-leg B), both exits.
use percolator::{
    AssetLifecycleV16, AssetStateV16, EngineAssetSlotV16Account, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account, TradeRequestV16,
    V16Config, V16Error,
};
use proptest::prelude::*;

const N: usize = 3;
const PRICE: u64 = 1_000_000_000;
const RICH: u128 = 1_000_000_000_000;
const L: usize = 0; // long 1_000 on every asset; account a+1 is the asset-a short

/// Insurance domain an asset-`a` LONG's bankruptcy draws (`(a, Short)`).
fn long_draw_domain(a: usize) -> usize {
    a * 2 + 1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Exit {
    Forfeit43,
    Close130,
}

#[derive(Clone)]
struct Book {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accounts: Vec<PortfolioAccountV16Account>,
    slot: u64,
    p: [u64; N],
    deposited: u128,
}

impl Book {
    fn new(l_dep: u128, ins0: u128, b_victim: bool) -> Self {
        let mut cfg = V16Config::public_user_fund_with_market_slots(N as u16, N as u32, 0, 10);
        cfg.initial_margin_bps = 1_000;
        cfg.maintenance_margin_bps = 1_000;
        cfg.max_price_move_bps_per_slot = 500;
        let mut header =
            MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, N as u32, 0).unwrap();
        let mut markets: Vec<Market<u64>> = (0..N as u64)
            .map(|i| Market::new(i, EngineAssetSlotV16Account::default()))
            .collect();
        for i in 0..N {
            header
                .activate_empty_asset_slot_not_atomic(
                    i as u32,
                    &mut markets[i].engine,
                    PRICE,
                    1 + i as u64,
                )
                .unwrap();
        }
        let accounts = (0..N + 3)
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
            p: [PRICE; N],
            deposited: 0,
        };
        b.dep(L, l_dep);
        for a in 0..N {
            b.dep(a + 1, RICH);
            b.trade(L, a + 1, a, 1_000);
        }
        if b_victim {
            b.dep(Y, RICH);
            b.dep(X, 100_000);
            // warm-up as in the attacker PoC (att_r3c_*): every asset caught up and every account
            // settled once, else the new trade is refused LossStale
            for i in 0..=N {
                b.refresh(i).unwrap();
            }
            b.step(1, true);
            b.step(1, false);
            for _ in 0..64 {
                b.accrue_all();
            }
            for i in 0..=N {
                b.refresh(i).unwrap();
            }
            let st = format!(
                "{:?} {:?}",
                b.header.loss_stale_active,
                (0..N)
                    .map(|i| (
                        b.asset(i).slot_last,
                        b.asset(i).stale_account_count_long,
                        b.asset(i).stale_account_count_short
                    ))
                    .collect::<Vec<_>>()
            );
            let r = {
                let px = b.p[1];
                let mut m = MarketGroupV16ViewMut::new(&mut b.header, &mut b.markets);
                let (l, r) = b.accounts.split_at_mut(X);
                m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
                    &mut PortfolioV16ViewMut::new(&mut l[Y]),
                    &mut PortfolioV16ViewMut::new(&mut r[0]),
                    TradeRequestV16 {
                        asset_index: 1,
                        size_q: 1_000,
                        exec_price: px,
                        fee_bps: 0,
                    },
                    true,
                )
            };
            r.unwrap_or_else(|e| panic!("Y/X trade {e:?} state {st}"));
        }
        if ins0 != 0 {
            b.m()
                .deposit_domain_insurance_not_atomic(long_draw_domain(0), ins0)
                .unwrap();
            b.deposited += ins0;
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
    /// One 5% step of asset `which`; every non-Recovery asset is accrued to the new slot.
    fn step(&mut self, which: usize, up: bool) {
        self.slot += 1;
        let d = self.p[which] * 500 / 10_000;
        if up {
            self.p[which] += d
        } else {
            self.p[which] -= d
        }
        self.accrue_all();
    }
    fn accrue_all(&mut self) {
        let (slot, ps) = (self.slot, self.p);
        let rec: Vec<bool> = (0..N)
            .map(|i| self.asset(i).lifecycle == AssetLifecycleV16::Recovery)
            .collect();
        let mut m = self.m();
        for i in 0..N {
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
    /// Run `exit` on L's asset-0 leg. Ok(true) if the leg left.
    fn exit(&mut self, exit: Exit) -> Result<String, V16Error> {
        match exit {
            Exit::Close130 => self
                .tx(L, |m, a| m.close_recovery_leg_at_mark_not_atomic(a, 0))
                .map(|o| format!("{o:?}")),
            Exit::Forfeit43 => self
                .tx(L, |m, a| {
                    m.forfeit_recovery_leg_not_atomic(a, 0, percolator::PUBLIC_B_CHUNK_ATOMS)
                })
                .map(|o| format!("{o:?}")),
        }
    }
    fn settle_b(&mut self, i: usize, asset: usize) -> Result<(), V16Error> {
        let (slot, px) = (self.slot, self.p[asset]);
        self.tx(i, |m, a| {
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
            .map(|_| ())
        })
    }
    /// Any active leg of account `i` whose B snapshot is behind its side's B index.
    fn pending_b(&self, i: usize) -> bool {
        self.accounts[i]
            .legs
            .iter()
            .map(|l| l.try_to_runtime().unwrap())
            .any(|l| {
                if !l.active {
                    return false;
                }
                let s = self.asset(l.asset_index as usize);
                let target = match l.side {
                    percolator::SideV16::Long => s.b_long_num,
                    percolator::SideV16::Short => s.b_short_num,
                };
                target > l.b_snap
            })
    }
    fn expire_all(&mut self) {
        let now = self.header.current_slot.get();
        for d in 0..2 * N {
            let _ = self.m().expire_source_backing_bucket_not_atomic(d, now);
        }
    }
    fn has_leg(&self, i: usize, asset: usize) -> bool {
        self.accounts[i]
            .legs
            .iter()
            .map(|l| l.try_to_runtime().unwrap())
            .any(|l| l.active && l.asset_index == asset as u32 && l.basis_pos_q != 0)
    }
    /// Non-empty backing buckets whose expiry slot has passed (nobody expired them yet).
    fn lapsed(&self) -> usize {
        let now = self.header.current_slot.get();
        let mut n = 0;
        for a in 0..N {
            let e = &self.markets[a].engine;
            for b in [&e.backing_long, &e.backing_short] {
                if b.expiry_slot.get() <= now && b.status != 0 {
                    n += 1;
                }
            }
        }
        n
    }
    /// Everything any party can be charged, on EVERY asset (RC7 note 3): global insurance, then
    /// per asset both insurance domain budgets and both B indices.
    fn charge_state(&self) -> Vec<u128> {
        let mut h = self.header;
        let mut mk = self.markets.clone();
        let m = MarketGroupV16ViewMut::new(&mut h, &mut mk);
        let mut v = vec![self.header.insurance.get()];
        for a in 0..N {
            let s = self.asset(a);
            v.push(m.domain_insurance_budget_remaining(2 * a).unwrap());
            v.push(
                m.domain_insurance_budget_remaining(long_draw_domain(a))
                    .unwrap(),
            );
            v.push(s.b_short_num);
            v.push(s.b_long_num);
        }
        v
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

/// Charge of one exit on every asset: signed change of each `charge_state` entry.
fn charge(before: Vec<u128>, after: Vec<u128>) -> Vec<i128> {
    before
        .iter()
        .zip(&after)
        .map(|(b, a)| *a as i128 - *b as i128)
        .collect()
}

#[derive(Clone, Copy, Debug)]
struct Shape {
    l_dep: u128,
    ins0: u128,
    /// signed 5% steps of assets 1 and 2 (positive = up, L gains) and of asset 0
    moves: [i8; N],
    idle: u16,
    other_in_recovery: bool,
    /// RC15-1: a bankrupt short X on asset 1 (vs a rich long Y) is liquidated first, so L's LIVE
    /// asset-1 leg carries pending B loss when the exit runs.
    b_victim: bool,
}

const Y: usize = N + 1;
const X: usize = N + 2;

/// The book just before the exit: moves applied, counterparties refreshed (losers paid in, so
/// L's gains are backed), asset 0 (and optionally asset 2) in Recovery, then `idle` slots of
/// accrual so the gain backing can lapse. L is never refreshed.
fn build(s: Shape) -> Book {
    let mut b = Book::new(s.l_dep, s.ins0, s.b_victim);
    if s.b_victim {
        for _ in 0..3 {
            b.step(1, true);
        }
        for i in 1..=Y {
            b.refresh(i).unwrap();
        }
        let liq = b
            .tx(X, |m, a| {
                m.liquidate_account_not_atomic(
                    a,
                    percolator::LiquidationRequestV16 { asset_index: 1 },
                )
            })
            .unwrap();
        assert!(
            liq.residual_booked != 0,
            "X must leave a B residual: {liq:?}"
        );
        assert!(b.asset(1).b_long_num != 0, "B on asset 1 long side");
        for _ in 0..3 {
            b.step(1, false);
        }
    }
    for a in [1usize, 2, 0] {
        for _ in 0..s.moves[a].unsigned_abs() {
            b.step(a, s.moves[a] > 0);
        }
    }
    for i in 1..=N {
        // with the B victim, a counterparty's side may be in a lock after X's liquidation
        // (LockActive); the stale and honest worlds start from the same book either way
        let r = b.refresh(i);
        if !s.b_victim {
            r.unwrap();
        }
    }
    b.recover(0);
    if s.other_in_recovery {
        b.recover(2);
    }
    for _ in 0..s.idle {
        b.slot += 1;
        b.accrue_all();
    }
    b
}

/// Stale exit vs honest order (expire all, refresh L, exit). Returns the number of lapsed buckets
/// the stale exit faced.
fn stale_equals_honest(s: Shape, exit: Exit) -> usize {
    let label = format!("{exit:?} {s:?}");
    let base = build(s);
    let lapsed = base.lapsed();

    let mut honest = base.clone();
    honest.expire_all();
    // a keeper settles L's pending B (SettleB crank, chunked) before the refresh
    for _ in 0..64 {
        if honest.refresh(L) != Err(V16Error::BStale) {
            break;
        }
        honest
            .settle_b(L, 1)
            .unwrap_or_else(|e| panic!("{label}: honest SettleB {e:?}"));
    }
    honest
        .refresh(L)
        .unwrap_or_else(|e| panic!("{label}: honest refresh {e:?}"));
    let h0 = honest.charge_state();
    let oh = honest
        .exit(exit)
        .unwrap_or_else(|e| panic!("{label}: honest exit {e:?}"));
    let h1 = honest.charge_state();

    let mut stale = base.clone();
    let s0 = stale.charge_state();
    let os = stale
        .exit(exit)
        .unwrap_or_else(|e| panic!("{label}: stale exit must succeed in ONE call: {e:?}"));
    if s.b_victim {
        // a keeper settles L afterwards in the stale world too (B already settled by the exit)
        assert!(
            !stale.pending_b(L),
            "{label}: stale exit left L's other-leg B unsettled"
        );
    }
    let s1 = stale.charge_state();
    assert!(!stale.has_leg(L, 0), "{label}: dead leg left: {os}");
    assert!(
        stale.has_leg(L, 1) && stale.has_leg(L, 2),
        "{label}: the other legs stay"
    );
    assert_eq!(
        charge(s0, s1),
        charge(h0, h1),
        "{label}: charge (insurance; per asset budgets, B short, B long) differs by order\n  stale  {os}\n  honest {oh}"
    );
    // No other account pays for the order either.
    for i in 1..stale.accounts.len() {
        assert_eq!(
            (stale.accounts[i].capital.get(), stale.accounts[i].pnl.get()),
            (
                honest.accounts[i].capital.get(),
                honest.accounts[i].pnl.get()
            ),
            "{label}: account {i} differs by order"
        );
    }
    // Every asset's backing buckets end the same (the same lapsed set was committed and the legs
    // were settled the same way). Tag 43 with a dead-leg LOSS settles every leg the ordinary way
    // first, so it equals the honest order bucket for bucket too. Tag 43 with a dead-leg GAIN
    // forfeits that gain, while the honest order's refresh credited it first, so there only the
    // asset-0 charge above is comparable (the owner's own choice; r2f pins the forfeit itself).
    let dead_leg_gains = s.moves[0] > 0;
    let first = if exit == Exit::Forfeit43 && dead_leg_gains {
        N
    } else {
        0
    };
    if first != 0 {
        // RC7: a forfeited gain never leaves L with a larger deficit than the honest order (the
        // part L needs is credited), and the forfeit never leaves L better off.
        let (sc, sp) = (stale.accounts[L].capital.get(), stale.accounts[L].pnl.get());
        let (hc, hp) = (
            honest.accounts[L].capital.get(),
            honest.accounts[L].pnl.get(),
        );
        assert!(
            sp.min(0) >= hp.min(0),
            "{label}: L deficit {sp} vs honest {hp}"
        );
        // "Better off" = more value L can claim. Negative equity is not L's money: with the A1-38
        // gain wipe (percolator#429) the honest refresh can cut the dead-leg gain at the other
        // legs' K/F deficit and then leave B unpaid (honest -28,615 vs stale 0 in r2q), which is
        // worse for OTHERS, not better for L. The strict form `sc + sp <= hc + hp` holds once
        // #429 is merged (lane 421 r4 log scratch-with-429-r2.txt).
        assert!(
            (sc as i128 + sp).max(0) <= (hc as i128 + hp).max(0),
            "{label}: L better off by forfeiting: stale ({sc}, {sp}) honest ({hc}, {hp})\n  stale  {os}\n  honest {oh}"
        );
    }
    if first == 0 {
        // ...and L ends with the same capital and PnL (no order keeps a gain the other pays).
        assert_eq!(
            (stale.accounts[L].capital.get(), stale.accounts[L].pnl.get()),
            (
                honest.accounts[L].capital.get(),
                honest.accounts[L].pnl.get()
            ),
            "{label}: L's capital / PnL differ by order"
        );
    }
    for a in first..N {
        assert_eq!(
            format!(
                "{:?}{:?}",
                stale.markets[a].engine.backing_long, stale.markets[a].engine.backing_short
            ),
            format!(
                "{:?}{:?}",
                honest.markets[a].engine.backing_long, honest.markets[a].engine.backing_short
            ),
            "{label}: asset {a} buckets differ by order"
        );
    }
    stale.conservation(&label);
    honest.conservation(&label);
    lapsed
}

/// (g) Both other legs hold gains whose backing buckets have BOTH lapsed (optionally asset 2 is
/// itself in Recovery). One call clears asset 0 and charges it what the honest order charges.
fn two_lapsed(exit: Exit) {
    let mut saw_two = false;
    for ins0 in [0u128, 1_000_000] {
        for (r1, r2) in [(1i8, 1i8), (3, 2), (1, 4)] {
            for falls in [6i8, 8, 10] {
                for other_in_recovery in [false, true] {
                    let s = Shape {
                        l_dep: 300_000,
                        ins0,
                        moves: [-falls, r1, r2],
                        idle: 200,
                        other_in_recovery,
                        b_victim: false,
                    };
                    if stale_equals_honest(s, exit) >= 2 {
                        saw_two = true;
                    }
                }
            }
        }
    }
    assert!(saw_two, "fixture never produced two lapsed buckets at once");
}

#[test]
fn r2g_tag130_two_lapsed_gain_buckets_one_call_equals_honest_order() {
    two_lapsed(Exit::Close130);
}

#[test]
fn r2g_tag43_two_lapsed_gain_buckets_one_call_equals_honest_order() {
    two_lapsed(Exit::Forfeit43);
}

fn shape() -> impl Strategy<Value = Shape> {
    (
        prop_oneof![Just(300_000u128), Just(450_000), Just(2_000_000)],
        prop_oneof![Just(0u128), Just(1_000_000)],
        -10i8..=4,
        -7i8..=4,
        -7i8..=4,
        prop_oneof![Just(0u16), 1u16..40, Just(200)],
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(l_dep, ins0, m0, m1, m2, idle, other_in_recovery, b_victim)| Shape {
                l_dep,
                ins0,
                moves: [m0, m1, m2],
                idle,
                other_in_recovery,
                b_victim,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// (p) tag 43: stale forfeit == honest order, for any mix of other-leg gains/losses, lapsed or
    /// not, dead leg gaining or losing, insurance or none, solvent or bankrupt.
    #[test]
    fn r2p_tag43_stale_forfeit_equals_honest_order(s in shape()) {
        stale_equals_honest(s, Exit::Forfeit43);
    }

    /// (p) tag 130: the same rule.
    #[test]
    fn r2p_tag130_stale_close_equals_honest_order(s in shape()) {
        stale_equals_honest(s, Exit::Close130);
    }
}

/// (q) RC15-1: the pending-B shapes on a fixed grid, both exits (red on b96750f7 for tag 43).
fn b_victim_grid(exit: Exit) {
    for l_dep in [300_000u128, 450_000] {
        for m0 in [-6i8, -2, 2, 3] {
            for m1 in [-7i8, -4, 0, 2] {
                for m2 in [-5i8, 0, 3] {
                    stale_equals_honest(
                        Shape {
                            l_dep,
                            ins0: 0,
                            moves: [m0, m1, m2],
                            idle: 0,
                            other_in_recovery: false,
                            b_victim: true,
                        },
                        exit,
                    );
                }
            }
        }
    }
}

#[test]
fn r2q_tag43_pending_other_leg_b_equals_honest_order() {
    b_victim_grid(Exit::Forfeit43);
}

#[test]
fn r2q_tag130_pending_other_leg_b_equals_honest_order() {
    b_victim_grid(Exit::Close130);
}

/// RC15-4 (kills mutant M4: the tag-43 prelude settling with `normalize_exhausted_sides = false`).
/// Asset 1 carries a legacy exhausted residue (zero effective OI under stored legs, the state the
/// repo's own `v16_auto_crank_migrates_exhausted_residue_behind_a_current_certificate` builds; an
/// older program version can leave it behind at upgrade). The refresh crank migrates it into the
/// reset epoch before settling. Tag 43 on the dead asset-0 leg must do the same for the other leg
/// (else it settles K/F against an index the reset would have frozen), so after the forfeit asset
/// 1's long side is ResetPending; after the keeper's next refresh the book equals the honest order.
fn exhausted_residue_case(exit: Exit) -> (Book, Book) {
    let mut b = Book::new(300_000, 0, false);
    b.step(0, false);
    for i in 1..=N {
        b.refresh(i).unwrap();
    }
    b.recover(0);
    let mut asset = b.asset(1);
    asset.oi_eff_long_q = 0;
    asset.oi_eff_short_q = 0;
    asset.a_long = 1;
    asset.a_short = 1;
    b.markets[1].engine.asset = percolator::AssetStateV16Account::from_runtime(&asset);
    b.m()
        .validate_shape()
        .expect("residue fixture must be a valid shape");
    let mut honest = b.clone();
    let _ = honest.refresh(L);
    honest.exit(exit).expect("honest exit");
    let mut stale = b.clone();
    stale.exit(exit).expect("stale exit must succeed");
    (stale, honest)
}

fn exhausted_residue(exit: Exit) {
    let (mut stale, honest) = exhausted_residue_case(exit);
    assert_eq!(
        stale.asset(1).mode_long,
        percolator::SideModeV16::ResetPending,
        "{exit:?}: the exit did not move the exhausted residue into the reset epoch"
    );
    assert_eq!(
        honest.asset(1).mode_long,
        percolator::SideModeV16::ResetPending
    );
    // the exit leaves L's reset leg for the keeper's next refresh to detach (the refresh crank
    // detaches in the same call); after that refresh both orders hold the same book
    let _ = stale.refresh(L);
    let (s1, h1) = (stale.asset(1), honest.asset(1));
    assert_eq!(
        (s1.mode_long, s1.stored_pos_count_long),
        (h1.mode_long, h1.stored_pos_count_long),
        "{exit:?}: asset-1 long side differs from the honest order"
    );
    assert_eq!(
        stale.has_leg(L, 1),
        honest.has_leg(L, 1),
        "{exit:?}: L's asset-1 leg"
    );
    assert_eq!(
        stale.charge_state(),
        honest.charge_state(),
        "{exit:?}: charges differ"
    );
    assert_eq!(
        (stale.accounts[L].capital.get(), stale.accounts[L].pnl.get()),
        (
            honest.accounts[L].capital.get(),
            honest.accounts[L].pnl.get()
        ),
        "{exit:?}: L differs"
    );
}

#[test]
fn r4_m4_tag43_migrates_exhausted_residue_on_other_leg() {
    exhausted_residue(Exit::Forfeit43);
}

#[test]
fn r4_m4_tag130_migrates_exhausted_residue_on_other_leg() {
    exhausted_residue(Exit::Close130);
}
