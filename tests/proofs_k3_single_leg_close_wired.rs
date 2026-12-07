#![cfg(kani)]
//! K3'' (sync d5d3ee7) WIRED Kani harnesses (council 2026-12-07 round 1, finding 1).
//!
//! Each harness runs the PRODUCTION entry point
//! `MarketGroupV16ViewMut::close_recovery_leg_at_mark_not_atomic` (wrapper tag 130) end to end,
//! with no stub, from a real pre-state: the market header, the asset slot and the account, as
//! built by the public calls in `tests/k3_recovery_single_leg_close.rs`
//! (`k3_kani_fixture_states`: pair at 1_000, the frozen mark 5% away, asset forced to Recovery,
//! optionally the short owner's tag-43 forfeit = the #815 one-sided residue; NOT cranked, so the
//! close settles the leg's K/F itself). `k3_kani_fixtures_are_current` keeps the bytes current.
//!
//! What this is: a CBMC-checked execution of the production close (no stub) from those fixed
//! pre-states. What this is NOT: a proof over all market states -- the full public setup (trade +
//! accrue + Recovery) under Kani does not finish within 15 minutes, which is why the pre-states
//! are fixed. LOSS path: harnesses for the loss fixture (`loss_one_sided.bin`, plain and with a
//! nondeterministic u8 capital top-up) did not finish within the 15-minute cap (2026-12-07), so
//! they are NOT claimed here; the loss path is pinned only by the deterministic/proptest suite
//! (`k3_uncranked_close_settles_nonzero_kf_itself`, `run_bankrupt` cases, and
//! `k3_kani_fixtures_are_current`, which replays `loss_one_sided` on the host).
//!
//! Properties asserted on the production result (each kills a council mutant):
//! * gain KEPT: `kf_net_settled == +50_000` and the account's pnl rises by exactly that, capital
//!   untouched (kills M2c: a positive pnl zeroed inside the close; and M2: the close skipping its
//!   own K/F settlement leaves `kf_net_settled == 0` or refuses Stale);
//! * OI only on the closed side: the closed side's OI and raw basis go to 0, the opposite side's
//!   OI / raw basis / A / K are unchanged (kills M4: the wrong side's OI used for the clear --
//!   in the one-sided fixtures the opposite OI is 0, so M4 clears nothing).

use percolator::{
    EngineAssetSlotV16Account, Market, MarketGroupV16HeaderAccount, MarketGroupV16ViewMut,
    PortfolioAccountV16Account, PortfolioV16ViewMut, SideV16, V16PodU128,
};

const GAIN_ONE_SIDED: &[u8] = include_bytes!("fixtures/k3_kani/gain_one_sided.bin");
const GAIN_OPPOSITE_OPEN: &[u8] = include_bytes!("fixtures/k3_kani/gain_opposite_open.bin");

const H: usize = core::mem::size_of::<MarketGroupV16HeaderAccount>();
const E: usize = core::mem::size_of::<EngineAssetSlotV16Account>();
const P: usize = core::mem::size_of::<PortfolioAccountV16Account>();

fn load(
    bytes: &[u8],
) -> (
    MarketGroupV16HeaderAccount,
    [Market<u64>; 1],
    PortfolioAccountV16Account,
) {
    assert!(bytes.len() == H + E + P);
    let header: MarketGroupV16HeaderAccount = bytemuck::pod_read_unaligned(&bytes[..H]);
    let engine: EngineAssetSlotV16Account = bytemuck::pod_read_unaligned(&bytes[H..H + E]);
    let account: PortfolioAccountV16Account = bytemuck::pod_read_unaligned(&bytes[H + E..]);
    (header, [Market::new(0u64, engine)], account)
}

/// Adds `extra` to the account's capital and, to keep `vault == c_tot + rest` and
/// `c_tot == sum of capital`, to `c_tot` and the vault (0 in the shipped harnesses).
fn add_capital(
    header: &mut MarketGroupV16HeaderAccount,
    account: &mut PortfolioAccountV16Account,
    extra: u128,
) {
    account.capital = V16PodU128::new(account.capital.get() + extra);
    header.c_tot = V16PodU128::new(header.c_tot.get() + extra);
    header.vault = V16PodU128::new(header.vault.get() + extra);
}

struct Sides {
    oi: u128,
    raw: u128,
    opp: (u128, u128, u128, i128),
}

fn sides(m: &[Market<u64>; 1], closed: SideV16) -> Sides {
    let a = m[0].engine.asset.try_to_runtime().unwrap();
    match closed {
        SideV16::Long => Sides {
            oi: a.oi_eff_long_q,
            raw: a.raw_basis_sum_long_q,
            opp: (a.oi_eff_short_q, a.raw_basis_sum_short_q, a.a_short, a.k_short),
        },
        SideV16::Short => Sides {
            oi: a.oi_eff_short_q,
            raw: a.raw_basis_sum_short_q,
            opp: (a.oi_eff_long_q, a.raw_basis_sum_long_q, a.a_long, a.k_long),
        },
    }
}

/// Runs the production close on the fixture and checks the money and OI properties.
/// `gain`: the frozen mark is in the closed leg's favour (+50_000) or against it (-50_000).
fn check(bytes: &[u8], closed: SideV16, gain: bool, extra: u128) {
    let (mut header, mut markets, mut account) = load(bytes);
    add_capital(&mut header, &mut account, extra);
    let cap0 = account.capital.get();
    let pnl0 = account.pnl.get();
    let ctot0 = header.c_tot.get();
    let vault0 = header.vault.get();
    let ins0 = header.insurance.get();
    let before = sides(&markets, closed);
    assert!(before.oi > 0 && before.raw > 0, "fixture: the closed side is open");

    let out = {
        let mut m = MarketGroupV16ViewMut::new(&mut header, &mut markets);
        let mut a = PortfolioV16ViewMut::new(&mut account);
        m.close_recovery_leg_at_mark_not_atomic(&mut a, 0)
    }
    .unwrap();

    assert!(out.position_closed);
    let after = sides(&markets, closed);
    // OI only on the closed side (the fixture's closed leg is its side's only leg)
    assert_eq!(after.oi, 0, "closed side OI removed");
    assert_eq!(after.raw, 0, "closed side raw basis removed");
    assert_eq!(after.opp, before.opp, "opposite side OI / raw / A / K untouched");
    assert_eq!(header.vault.get(), vault0, "no token value moves");
    assert_eq!(header.insurance.get(), ins0, "a solvent close draws no insurance");
    let cap1 = account.capital.get();
    let pnl1 = account.pnl.get();
    if gain {
        assert_eq!(out.kf_net_settled, 50_000, "the close settled the gain itself");
        assert_eq!(pnl1, pnl0 + 50_000, "positive PnL kept, never forfeited");
        assert!(pnl1 > 0);
        assert_eq!(cap1, cap0, "a gain is a pnl claim, capital untouched");
        assert_eq!(header.c_tot.get(), ctot0);
        assert_eq!(out.principal_used, 0);
    } else {
        assert_eq!(out.kf_net_settled, -50_000, "the close settled the loss itself");
        assert_eq!(cap0 - cap1, 50_000, "the holder pays its own loss from capital");
        assert_eq!(ctot0 - header.c_tot.get(), 50_000, "c_tot moves with capital");
        assert_eq!(out.principal_used, 50_000, "reported == measured");
        assert_eq!(out.loss_settled, 50_000);
        assert_eq!(pnl1, 0);
    }
}

/// #815 state, L's gain: L closed with no counterparty, gain kept, short side (only an
/// obligation, OI 0) untouched.
#[kani::proof]
#[kani::unwind(33)]
#[kani::solver(cadical)]
fn proof_k3_wired_close_keeps_gain_one_sided() {
    check(GAIN_ONE_SIDED, SideV16::Long, true, 0);
}

/// Both legs open, S's gain: S closed first; the long side (a real open leg) is untouched and
/// S's leg is retained as a zero-basis obligation; gain kept.
#[kani::proof]
#[kani::unwind(33)]
#[kani::solver(cadical)]
fn proof_k3_wired_close_keeps_gain_opposite_open() {
    check(GAIN_OPPOSITE_OPEN, SideV16::Short, true, 0);
}
