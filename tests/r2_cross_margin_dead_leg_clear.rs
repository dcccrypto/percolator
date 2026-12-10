//! R2 (v22 launch rebase onto Toly percolator-lean 08abab6), the #25 / #34 pair for our tag 130.
//!
//! Upstream 08abab6 (fix #25.2, `handleClearDeadLeg` Program.lean:1875-1887) made Op 13 require,
//! when the cleared leg leaves a shortfall, that every other open leg of the portfolio was
//! refreshed in the same slot (and its market passed). Without that, an account holding a dead
//! bankrupt leg and an UNREFRESHED gain on another market could have the dead leg's shortfall
//! written off while the gain stays with the owner ("selective bankruptcy", boring_57).
//! Public issue percolator-lean #34 then argues the same check stops clearing a dead bankrupt leg
//! of a cross-margin portfolio unless the other leg is refreshed in the same slot.
//!
//! Our analogue is the engine body of wrapper tag 130 (`close_recovery_leg_at_mark_not_atomic`).
//! Every asset of one market group lives in the same market account, so tag 130 never needs extra
//! accounts. These tests pin both failure modes:
//! (a) a stale gain on another asset must not let the Recovery leg's loss be charged to that
//!     asset's insurance / B index (charge after a stale clear <= charge after an honest refresh);
//! (b) the clear must always succeed: with the other leg stale, unrefreshable-by-anyone (owner
//!     absent), losing, winning, or itself dead.
use percolator::{
    AssetLifecycleV16, AssetStateV16, EngineAssetSlotV16Account, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account, TradeRequestV16,
    V16Config, V16Error,
};

const PRICE: u64 = 1_000_000_000;
const MARGIN_BPS: u64 = 1_000;
const RICH: u128 = 1_000_000_000_000;

const L: usize = 0; // long on asset 0 and on asset 1, thin capital
const S0: usize = 1; // short asset 0 (L's asset-0 counterparty)
const S1: usize = 2; // short asset 1 (L's asset-1 counterparty)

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
        let accounts = (0..3)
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
    /// Tag 43 (owner forfeit) on portfolio `who`'s leg, with the wrapper's chunk budget.
    fn forfeit_leg(
        &mut self,
        who: usize,
        asset: usize,
    ) -> Result<percolator::DeadLegForfeitOutcomeV16, V16Error> {
        self.tx(who, |m, a| {
            m.forfeit_recovery_leg_not_atomic(a, asset, percolator::PUBLIC_B_CHUNK_ATOMS)
        })
    }
    fn has_leg(&self, i: usize, asset: usize) -> bool {
        self.accounts[i]
            .legs
            .iter()
            .map(|l| l.try_to_runtime().unwrap())
            .any(|l| l.active && l.asset_index == asset as u32 && l.basis_pos_q != 0)
    }
    /// (side, basis size) of portfolio `i`'s open leg on `asset`, if any.
    fn live_leg(&self, i: usize, asset: usize) -> Option<(String, i128)> {
        self.accounts[i]
            .legs
            .iter()
            .map(|l| l.try_to_runtime().unwrap())
            .find(|l| l.active && l.asset_index == asset as u32 && l.basis_pos_q != 0)
            .map(|l| (format!("{:?}", l.side), l.basis_pos_q))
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
    let mut b = Book::new(200_000, [ins0, 0]);
    for _ in 0..rises {
        b.step(1, true);
    }
    for _ in 0..falls {
        b.step(0, false);
    }
    // Counterparties are kept current (a keeper does this); L is NOT touched.
    b.refresh(S0).unwrap();
    b.refresh(S1).unwrap();
    b.recover(0);
    b
}

/// (a) #25.2 analogue. A stranger's tag 130 on L's dead asset-0 leg, with L's asset-1 gain still
/// unrealized, must not charge asset 0 more than the same tag 130 after an honest refresh of L
/// (which nets the asset-1 gain first). Equivalently: the gain must not survive while asset 0 pays.
#[test]
fn r2a_stale_gain_on_other_asset_cannot_dodge_recovery_leg_loss() {
    for ins0 in [0u128, 1_000_000] {
        for (falls, rises) in [(6usize, 2usize), (6, 4), (8, 3)] {
            let label = format!("ins0={ins0} falls={falls} rises={rises}");
            let base = selective_bankruptcy_book(ins0, falls, rises);

            // Honest order: L refreshed first (keeper), then the clear.
            let mut honest = base.clone();
            honest
                .refresh(L)
                .unwrap_or_else(|e| panic!("{label}: honest refresh {e:?}"));
            let a0h = honest.charge_state(0);
            let out_h = honest
                .close_leg(L, 0)
                .unwrap_or_else(|e| panic!("{label}: honest tag 130 {e:?}"));
            let charged_h = a0h.0 - honest.charge_state(0).0;
            let _ = out_h;

            // Stale order: tag 130 straight away, L's asset-1 gain still unrealized.
            let mut stale = base.clone();
            let a0s = stale.charge_state(0);
            let out_s = stale
                .close_leg(L, 0)
                .unwrap_or_else(|e| panic!("{label}: stale tag 130 must succeed (#34): {e:?}"));
            assert!(
                out_s.position_closed && !stale.has_leg(L, 0),
                "{label}: {out_s:?}"
            );
            // Then L's owner realizes the asset-1 gain.
            stale
                .refresh(L)
                .unwrap_or_else(|e| panic!("{label}: post refresh {e:?}"));
            let after = stale.charge_state(0);
            let charged_s_ins = a0s.0 - after.0;
            let booked_s = (after.2 - a0s.2) + (after.3 - a0s.3);
            let booked_h = {
                let a = honest.charge_state(0);
                (a.2 - a0h.2) + (a.3 - a0h.3)
            };
            eprintln!(
                "{label}: honest ins {charged_h} B {booked_h} | stale out {out_s:?} ins {charged_s_ins} B {booked_s} | L eq stale {} honest {}",
                stale.accounts[L].capital.get() as i128 + stale.accounts[L].pnl.get(),
                honest.accounts[L].capital.get() as i128 + honest.accounts[L].pnl.get(),
            );
            assert!(
                charged(&out_s) <= charged_h + booked_h,
                "{label}: stale clear charged asset 0 {} > honest {} (gain on asset 1 dodged the loss)",
                charged(&out_s),
                charged_h + booked_h
            );
            assert!(
                charged_s_ins <= charged_h && booked_s <= booked_h,
                "{label}: asset-0 domain charged more on the stale order (ins {charged_s_ins} vs {charged_h}, B {booked_s} vs {booked_h})"
            );
            stale.conservation(&label);
            honest.conservation(&label);
        }
    }
}

/// Tag 130 on L's dead asset-0 leg as a stranger runs it, robust to whether the engine makes the
/// clear WAIT while L holds a pending cross-asset gain (percolator#429 r3 rule D18) or not.
///
/// Tag 130's own liveness property (#34): the clear never needs L's owner, a refresh of L's other
/// leg, or a same-slot fresh oracle. The only refusal tolerated is `NonProgress` (no state change)
/// while `other_leg_has_gain` (L's asset-1 gain is still unpaid by its loser S1). One permissionless
/// crank of that LOSER (S1, a third party; never L) must then let the clear through in one call.
/// Without #429 the first call always succeeds and the wait branch never runs.
/// Returns the outcome and whether the wait happened.
fn stranger_clears_l_dead_leg(
    b: &mut Book,
    label: &str,
    other_leg_has_gain: bool,
) -> (percolator::RecoveryLegCloseOutcomeV16, bool) {
    match b.close_leg(L, 0) {
        Ok(out) => (out, false),
        Err(V16Error::NonProgress) => {
            assert!(
                other_leg_has_gain,
                "{label}: tag 130 may only wait on a pending gain of the other leg"
            );
            assert!(
                b.has_leg(L, 0),
                "{label}: the dead leg is still there while waiting"
            );
            // A stranger cranks the gain's LOSER (not L, not L's owner).
            b.refresh(S1)
                .unwrap_or_else(|e| panic!("{label}: crank of the loser S1 {e:?}"));
            let out = b
                .close_leg(L, 0)
                .unwrap_or_else(|e| panic!("{label}: tag 130 after the loser's crank {e:?}"));
            (out, true)
        }
        Err(e) => panic!("{label}: tag 130 blocked by the other leg: {e:?}"),
    }
}

/// (b) #34 analogue, liveness: a cross-margin account with a dead bankrupt leg plus another open
/// leg can ALWAYS have the dead leg cleared by a stranger, with no refresh of the other leg in the
/// same slot and no owner signature, whatever the other leg is doing.
/// - `keeper = true`: the counterparties S0/S1 are kept current (as a keeper does). The clear must
///   succeed in ONE call on every engine (with or without a pending-gain wait rule).
/// - `keeper = false`: nobody but the stranger acts. The clear succeeds in one call, or (only with
///   a gain on the other leg) waits until one permissionless crank of the gain's loser.
#[test]
fn r2b_dead_bankrupt_leg_always_clearable_with_other_leg_open() {
    // (other-asset steps up, steps down) for the live leg; L's asset-0 leg is bankrupt.
    for keeper in [true, false] {
        for ins0 in [0u128, 1_000_000] {
            for (rises, falls1) in [(0usize, 0usize), (3, 0), (0, 1), (0, 3)] {
                let label = format!("keeper={keeper} ins0={ins0} rises={rises} falls1={falls1}");
                let mut b = Book::new(200_000, [ins0, 0]);
                for _ in 0..rises {
                    b.step(1, true);
                }
                for _ in 0..falls1 {
                    b.step(1, false);
                }
                for _ in 0..6 {
                    b.step(0, false);
                }
                if keeper {
                    b.refresh(S0).unwrap();
                    b.refresh(S1).unwrap();
                }
                b.recover(0);
                // Many slots pass with no refresh of L's asset-1 leg (owner absent).
                for _ in 0..20 {
                    b.slot += 1;
                    let slot = b.slot;
                    let p1 = b.p[1];
                    b.m()
                        .accrue_asset_to_not_atomic(1, slot, p1, 0, true)
                        .unwrap();
                }
                let l1_before = b.live_leg(L, 1);
                let (out, waited) = stranger_clears_l_dead_leg(&mut b, &label, rises > 0);
                assert!(
                    !(keeper && waited),
                    "{label}: with counterparties current the clear must take ONE call"
                );
                eprintln!("{label}: waited={waited} out={out:?}");
                assert!(out.position_closed && !b.has_leg(L, 0), "{label}: {out:?}");
                assert!(b.has_leg(L, 1), "{label}: the live leg stays");
                // The live asset-1 leg keeps its side and size: the clear only settles its K/F.
                assert_eq!(b.live_leg(L, 1), l1_before, "{label}: live leg size/side");
                b.conservation(&label);
                // S0 (the asset-0 counterparty) can also leave.
                let s0 = b
                    .close_leg(S0, 0)
                    .unwrap_or_else(|e| panic!("{label}: S0 exit {e:?}"));
                assert!(s0.position_closed, "{label}: {s0:?}");
                b.conservation(&label);
            }
        }
    }
}

/// (b) both legs dead: asset 0 and asset 1 both in Recovery, L bankrupt on both. Either order of
/// clears must succeed, each in one call with no refresh of the other leg.
#[test]
fn r2b_two_dead_bankrupt_legs_clear_in_either_order() {
    for first in [0usize, 1] {
        for ins in [[0u128, 0], [1_000_000, 1_000_000]] {
            let label = format!("first={first} ins={ins:?}");
            let mut b = Book::new(200_000, ins);
            for _ in 0..4 {
                b.step(0, false);
                b.step(1, false);
            }
            b.recover(0);
            b.recover(1);
            let second = 1 - first;
            let o1 = b
                .close_leg(L, first)
                .unwrap_or_else(|e| panic!("{label}: first clear {e:?}"));
            assert!(
                o1.position_closed && !b.has_leg(L, first),
                "{label}: {o1:?}"
            );
            let o2 = b
                .close_leg(L, second)
                .unwrap_or_else(|e| panic!("{label}: second clear {e:?}"));
            assert!(
                o2.position_closed && !b.has_leg(L, second),
                "{label}: {o2:?}"
            );
            b.conservation(&label);
        }
    }
}

/// (a) generalized: for the other leg winning, flat or losing (stale, owner absent), tag 130 on
/// the dead leg charges the Recovery asset's domain exactly what an honest keeper order (refresh
/// the account, then tag 130) charges, and the account ends with the same equity. The stale
/// order is never an advantage to the owner.
#[test]
fn r2a_stale_clear_equals_refresh_then_clear() {
    for ins0 in [0u128, 1_000_000] {
        for falls in [4usize, 6, 8] {
            for other in [-3i32, -1, 0, 1, 2, 4] {
                let label = format!("ins0={ins0} falls={falls} other={other}");
                let mut base = Book::new(200_000, [ins0, 0]);
                for _ in 0..other.unsigned_abs() {
                    base.step(1, other > 0);
                }
                for _ in 0..falls {
                    base.step(0, false);
                }
                base.refresh(S0).unwrap();
                base.refresh(S1).unwrap();
                base.recover(0);

                let mut honest = base.clone();
                honest
                    .refresh(L)
                    .unwrap_or_else(|e| panic!("{label}: refresh {e:?}"));
                let h0 = honest.charge_state(0);
                honest
                    .close_leg(L, 0)
                    .unwrap_or_else(|e| panic!("{label}: honest 130 {e:?}"));
                let h1 = honest.charge_state(0);

                let mut stale = base.clone();
                let s0 = stale.charge_state(0);
                let out = stale
                    .close_leg(L, 0)
                    .unwrap_or_else(|e| panic!("{label}: stale 130 must succeed {e:?}"));
                assert!(
                    out.position_closed && !stale.has_leg(L, 0),
                    "{label}: {out:?}"
                );
                let s1 = stale.charge_state(0);
                assert_eq!(
                    (s0.0 - s1.0, s1.2 - s0.2, s1.3 - s0.3, s0.1 - s1.1),
                    (h0.0 - h1.0, h1.2 - h0.2, h1.3 - h0.3, h0.1 - h1.1),
                    "{label}: asset-0 charge (budget, B short, B long, insurance) differs by order"
                );
                let eq = |b: &Book| b.accounts[L].capital.get() as i128 + b.accounts[L].pnl.get();
                assert_eq!(
                    eq(&stale),
                    eq(&honest),
                    "{label}: L equity differs by order"
                );
                assert_eq!(
                    stale.accounts[L].pnl.get(),
                    honest.accounts[L].pnl.get(),
                    "{label}: L pnl differs by order"
                );
                stale.conservation(&label);
                honest.conservation(&label);
            }
        }
    }
}

/// (c) the other leg's gain is backed by a counterparty bucket whose expiry slot has PASSED and
/// nobody has run the permissionless expiry yet (wrapper tag 89 `ExpireBackingBucket`, or a crank).
/// Settling that gain against the dead leg's loss reads the lapsed bucket, which on its own refuses
/// `Stale` (`validate_source_domain_ledger_current`): the refresh crank first commits the expiry
/// and an honest refresh of L waits for it. Tag 130 must still clear in ONE call (#34), and it must
/// charge the Recovery asset exactly what the honest keeper order charges: expire every lapsed
/// bucket, refresh L, then tag 130.
#[test]
fn r2c_lapsed_backing_on_other_leg_does_not_block_the_clear() {
    for ins0 in [0u128, 1_000_000] {
        for rises in [1usize, 3] {
            for idle in [0usize, 20, 200] {
                let label = format!("ins0={ins0} rises={rises} idle={idle}");
                let mut base = Book::new(200_000, [ins0, 0]);
                for _ in 0..rises {
                    base.step(1, true);
                }
                for _ in 0..6 {
                    base.step(0, false);
                }
                // The keeper cranks the counterparties (S1 pays in: L's asset-1 gain gets backed).
                base.refresh(S0).unwrap();
                base.refresh(S1).unwrap();
                base.recover(0);
                for _ in 0..idle {
                    base.slot += 1;
                    let slot = base.slot;
                    let p1 = base.p[1];
                    base.m()
                        .accrue_asset_to_not_atomic(1, slot, p1, 0, true)
                        .unwrap();
                }
                let now = base.header.current_slot.get();

                // Honest keeper order: permissionless expiry of every lapsed bucket (tag 89 refuses
                // a bucket that has not lapsed, so that refusal is ignored), refresh L, tag 130.
                let mut honest = base.clone();
                for d in 0..4 {
                    let _ = honest.m().expire_source_backing_bucket_not_atomic(d, now);
                }
                honest
                    .refresh(L)
                    .unwrap_or_else(|e| panic!("{label}: honest refresh {e:?}"));
                let h0 = honest.charge_state(0);
                honest
                    .close_leg(L, 0)
                    .unwrap_or_else(|e| panic!("{label}: honest tag 130 {e:?}"));
                let h1 = honest.charge_state(0);

                // Stale order: a stranger's tag 130 straight away, in ONE call.
                let mut stale = base.clone();
                let s0 = stale.charge_state(0);
                let out = stale.close_leg(L, 0).unwrap_or_else(|e| {
                    panic!("{label}: tag 130 blocked by the other leg's lapsed backing: {e:?}")
                });
                assert!(
                    out.position_closed && !stale.has_leg(L, 0),
                    "{label}: {out:?}"
                );
                assert!(stale.has_leg(L, 1), "{label}: the live leg stays");
                let s1 = stale.charge_state(0);
                assert_eq!(
                    (s0.0 - s1.0, s1.2 - s0.2, s1.3 - s0.3, s0.1 - s1.1),
                    (h0.0 - h1.0, h1.2 - h0.2, h1.3 - h0.3, h0.1 - h1.1),
                    "{label}: asset-0 charge (budget, B short, B long, insurance) differs by order"
                );
                let eq = |b: &Book| b.accounts[L].capital.get() as i128 + b.accounts[L].pnl.get();
                assert_eq!(
                    eq(&stale),
                    eq(&honest),
                    "{label}: L equity differs by order"
                );
                assert_eq!(
                    stale.accounts[L].pnl.get(),
                    honest.accounts[L].pnl.get(),
                    "{label}: L pnl differs by order"
                );
                stale.conservation(&label);
                honest.conservation(&label);
            }
        }
    }
}

/// What the Recovery asset 0's loss domain paid in one tag-43 outcome.
fn charged_forfeit(out: &percolator::DeadLegForfeitOutcomeV16) -> u128 {
    out.insurance_used + out.residual_booked + out.explicit_loss
}

/// (d) council percolator421 HIGH (tag 43 Forfeit arm). Alice (L) is thin and long on both assets
/// (Bob = S0 short asset 0, Carol = S1 short asset 1). Asset 1 rises, asset 0 falls hard: Alice is
/// bankrupt on asset 0 and holds an UNSETTLED gain on asset 1. Asset 0 goes to Recovery. Alice, the
/// owner, forfeits her dead asset-0 leg (tag 43) before anyone refreshes her: the dead leg's
/// shortfall must not be written to asset 0's insurance / B index while the asset-1 gain stays
/// with her. Same rule as tag 130 (`r2a_*`): the forfeit charges asset 0 no more than the honest
/// order (refresh Alice, then forfeit), and Alice ends no better off.
#[test]
fn r2d_tag43_forfeit_stale_gain_on_other_asset_cannot_dodge_dead_leg_loss() {
    for ins0 in [0u128, 1_000_000] {
        for (falls, rises) in [(6usize, 2usize), (6, 4), (8, 3)] {
            let label = format!("ins0={ins0} falls={falls} rises={rises}");
            let base = selective_bankruptcy_book(ins0, falls, rises);

            let mut honest = base.clone();
            honest
                .refresh(L)
                .unwrap_or_else(|e| panic!("{label}: honest refresh {e:?}"));
            let h0 = honest.charge_state(0);
            let out_h = honest
                .forfeit_leg(L, 0)
                .unwrap_or_else(|e| panic!("{label}: honest tag 43 {e:?}"));
            let h1 = honest.charge_state(0);

            let mut stale = base.clone();
            let s0 = stale.charge_state(0);
            let out_s = stale
                .forfeit_leg(L, 0)
                .unwrap_or_else(|e| panic!("{label}: stale tag 43 must succeed (exits never refused): {e:?}"));
            assert!(!stale.has_leg(L, 0), "{label}: dead leg left: {out_s:?}");
            let s1 = stale.charge_state(0);
            eprintln!(
                "{label}: honest {out_h:?} | stale {out_s:?} | asset-0 charge honest (budget {}, B {}) stale (budget {}, B {})",
                h0.0 - h1.0,
                (h1.2 - h0.2) + (h1.3 - h0.3),
                s0.0 - s1.0,
                (s1.2 - s0.2) + (s1.3 - s0.3),
            );
            assert_eq!(
                (s0.0 - s1.0, s1.2 - s0.2, s1.3 - s0.3, s0.1 - s1.1),
                (h0.0 - h1.0, h1.2 - h0.2, h1.3 - h0.3, h0.1 - h1.1),
                "{label}: asset-0 charge (budget, B short, B long, insurance) differs by order: stale forfeit charged {} vs honest {}",
                charged_forfeit(&out_s),
                charged_forfeit(&out_h),
            );
            // The owner realizes the rest afterwards. Alice keeps her true net worth (capital plus
            // the asset-1 gain Carol paid minus the whole asset-0 loss) and not a unit more: the
            // honest order parks that same surplus as fresh backing, so the equities are not
            // compared, the true net is the bound.
            stale
                .refresh(L)
                .unwrap_or_else(|e| panic!("{label}: post refresh {e:?}"));
            let eq = |b: &Book| b.accounts[L].capital.get() as i128 + b.accounts[L].pnl.get();
            let gain = (RICH - base.accounts[S1].capital.get()) as i128;
            let true_net = (200_000 + gain - out_s.loss_settled as i128).max(0);
            assert!(
                eq(&stale) <= true_net,
                "{label}: L equity {} > true net worth {true_net} (gain kept while asset 0 pays)",
                eq(&stale),
            );
            stale.conservation(&label);
            honest.conservation(&label);
        }
    }
}

/// (e) tag 43 with the other leg's backing bucket LAPSED (expiry slot passed, nobody expired it):
/// the settlement of the other leg reads that bucket and refuses `Stale` unless the lapsed expiry is
/// committed first (as tag 130 does, `r2c`). The owner's exit must not be refused, and must charge
/// the Recovery asset exactly what the honest keeper order (expire, refresh, forfeit) charges.
#[test]
fn r2e_tag43_lapsed_backing_on_other_leg_does_not_block_the_forfeit() {
    for ins0 in [0u128, 1_000_000] {
        for rises in [1usize, 3] {
            for idle in [0usize, 20, 200] {
                let label = format!("ins0={ins0} rises={rises} idle={idle}");
                let mut base = Book::new(200_000, [ins0, 0]);
                for _ in 0..rises {
                    base.step(1, true);
                }
                for _ in 0..6 {
                    base.step(0, false);
                }
                base.refresh(S0).unwrap();
                base.refresh(S1).unwrap();
                base.recover(0);
                for _ in 0..idle {
                    base.slot += 1;
                    let slot = base.slot;
                    let p1 = base.p[1];
                    base.m()
                        .accrue_asset_to_not_atomic(1, slot, p1, 0, true)
                        .unwrap();
                }
                let now = base.header.current_slot.get();

                let mut honest = base.clone();
                for d in 0..4 {
                    let _ = honest.m().expire_source_backing_bucket_not_atomic(d, now);
                }
                honest
                    .refresh(L)
                    .unwrap_or_else(|e| panic!("{label}: honest refresh {e:?}"));
                let h0 = honest.charge_state(0);
                honest
                    .forfeit_leg(L, 0)
                    .unwrap_or_else(|e| panic!("{label}: honest tag 43 {e:?}"));
                let h1 = honest.charge_state(0);

                let mut stale = base.clone();
                let s0 = stale.charge_state(0);
                let out = stale.forfeit_leg(L, 0).unwrap_or_else(|e| {
                    panic!("{label}: tag 43 blocked by the other leg's lapsed backing: {e:?}")
                });
                assert!(!stale.has_leg(L, 0), "{label}: {out:?}");
                assert!(stale.has_leg(L, 1), "{label}: the live leg stays");
                let s1 = stale.charge_state(0);
                assert_eq!(
                    (s0.0 - s1.0, s1.2 - s0.2, s1.3 - s0.3, s0.1 - s1.1),
                    (h0.0 - h1.0, h1.2 - h0.2, h1.3 - h0.3, h0.1 - h1.1),
                    "{label}: asset-0 charge (budget, B short, B long, insurance) differs by order"
                );
                stale.conservation(&label);
                honest.conservation(&label);
            }
        }
    }
}

/// (f) the forfeit still forfeits: the dead leg's OWN gain is dropped (not credited), while the
/// other leg's loss is settled first. Alice is long both; asset 0 rises (her asset-0 leg holds a
/// gain, then asset 0 goes to Recovery) and asset 1 falls (an unsettled loss on the other leg).
#[test]
fn r2f_tag43_still_forfeits_the_dead_legs_own_gain() {
    for falls1 in [1usize, 2, 3] {
        let label = format!("falls1={falls1}");
        let mut b = Book::new(200_000, [0, 0]);
        for _ in 0..3 {
            b.step(0, true);
        }
        for _ in 0..falls1 {
            b.step(1, false);
        }
        b.refresh(S0).unwrap();
        b.refresh(S1).unwrap();
        b.recover(0);
        let cap_before = b.accounts[L].capital.get();
        let out = b
            .forfeit_leg(L, 0)
            .unwrap_or_else(|e| panic!("{label}: tag 43 {e:?}"));
        assert!(!b.has_leg(L, 0), "{label}: {out:?}");
        assert!(
            out.positive_pnl_forfeited > 0,
            "{label}: the dead leg's gain must be forfeited, not credited: {out:?}"
        );
        // the other leg's loss was settled against Alice's capital, and no gain was credited
        let cap_after = b.accounts[L].capital.get();
        assert!(cap_after < cap_before, "{label}: asset-1 loss settled");
        assert_eq!(b.accounts[L].pnl.get(), 0, "{label}: no gain credited");
        b.conservation(&label);
    }
}
