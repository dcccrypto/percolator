//! v22(d5d3ee7) — optional bounded insurance fronting (Khubair decision 2).
//!
//! Toly percolator-lean d5d3ee75, `Percolator/Program.lean`:
//! - `realizeWinnerPnl` branch 3 (L:572-592) + `realizeFrontedPnl` (L:515-532): when the realized
//!   pool `R_m` cannot pay every winner, insurance `I_m` pays the difference into the winner's
//!   capital, up to `maxFrontBps` of `I_m + insFronted`, all-or-nothing over the market's winners,
//!   only while the market is healthy (no deficit, no running ADL episode, ACTIVE; the d5d3ee75
//!   ramp window and `A == ADL_ONE` term were deleted at 06b4f17).
//! - `creditMarketFromLoser` (L:498-512): every loser payment repays `insFronted` FIRST.
//! - `handleResolveMarket` / `sweepResolvedDust`: the unpaid front is written off at resolve. Toly
//!   resolves only with `activeLegs == 0` (every loser has repaid); v2.2 resolves with legs open,
//!   so ours writes off where that precondition holds: the payout snapshot (no negative-PnL account
//!   left), the empty-asset normalizer and the terminal sweep (round 4, A1-06).
//!
//! Mapping (seat-front/DESIGN.md §2): the market is an asset slot; `R_m` is the backing of the
//! source domain `D = 2*asset + loser_side`; the outstanding front of `D` is stored in
//! `InsuranceCreditReservationV16::consumed_insurance_num` of `D` (BOUND_SCALE units, whole atoms;
//! no layout change); the insurance it is drawn from is the winners' insurance domain `W = D ^ 1`
//! (the same domain the bad debt of `D`'s losers is charged to). Round 3: fronting runs on EVERY
//! certifying settle, open positions included (`front_at_settle_not_atomic`, Toly
//! `settleAndRefreshLeg` -> `realizeWinnerPnl`), and at conversion (tags 28/100). The policy is
//! engine state (asset 0's `front_policy_word`s). The unrepaid front is written off at the payout
//! snapshot / terminal, never at ResolveMarket itself (round 4, A1-06): a solvent loser settling
//! after resolve repays insurance first.
//!
//! This is a child module of `v16` so it can use the engine's private helpers without widening
//! their visibility.

use super::*;

/// Per-call fronting policy, supplied by the wrapper from its birth-frozen market config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrontPolicyV16 {
    /// Toly `maxFrontBps` (0..=10_000). 0 = fronting off: the call is exactly the plain conversion.
    pub max_front_bps: u16,
    /// Other outstanding receivables of asset 0's insurance pool that share its origination cap
    /// (the G9 backstop loan to the LP vault lives on asset 0). Counted in asset 0's NAV and cap
    /// only; assets 1..N use their own `I` and `F` alone.
    pub external_receivable_atoms: u128,
}

impl FrontPolicyV16 {
    pub const OFF: Self = Self {
        max_front_bps: 0,
        external_receivable_atoms: 0,
    };
}

const FRONT_BPS_DEN: u128 = 10_000;

impl V16Core {
    /// PRODUCTION KERNEL (Toly `capIns - insFronted`, Program.lean:581-591, with the shared G9
    /// receivable): the insurance a new front may still draw so that, after it,
    /// `(F' + G) * 1e4 <= (I' + F' + G) * bps`. A front moves `x` from `I` to `F`, so the NAV
    /// `I + F + G` is unchanged and the room is `floor(NAV * bps / 1e4) - (F + G)`, saturating.
    /// Never more than the cash `I` itself.
    pub(crate) fn kernel_front_room_atoms(
        insurance_atoms: u128,
        fronted_atoms: u128,
        external_receivable_atoms: u128,
        max_front_bps: u16,
    ) -> V16Result<u128> {
        let bps = u128::from(max_front_bps);
        if bps == 0 {
            return Ok(0);
        }
        if bps > FRONT_BPS_DEN {
            return Err(V16Error::InvalidConfig);
        }
        let outstanding = fronted_atoms
            .checked_add(external_receivable_atoms)
            .ok_or(V16Error::ArithmeticOverflow)?;
        let nav = insurance_atoms
            .checked_add(outstanding)
            .ok_or(V16Error::ArithmeticOverflow)?;
        let cap = Self::kernel_floor_bps_of(nav, max_front_bps);
        Ok(cap.saturating_sub(outstanding).min(insurance_atoms))
    }

    /// PRODUCTION KERNEL: `floor(min(nav, u64::MAX) * bps / 1e4)` for `bps <= 1e4`, exact in u64
    /// (`nav = q*1e4 + r`: `q*bps <= nav`, `r*bps < 1e8`). A NAV above u64::MAX atoms (1.8e13
    /// whole tokens at 6 decimals) is clamped, which can only LOWER the cap: never over-fronts.
    pub(crate) fn kernel_floor_bps_of(nav: u128, max_front_bps: u16) -> u128 {
        let b = max_front_bps as u64;
        let n = u64::try_from(nav).unwrap_or(u64::MAX);
        ((n / 10_000) * b + (n % 10_000) * b / 10_000) as u128
    }

    /// PRODUCTION KERNEL (Toly `creditMarketFromLoser`, Program.lean:498-512): a loser payment of
    /// `paid` atoms into a domain with `fronted` atoms outstanding repays `min(paid, fronted)` to
    /// insurance first; only the rest may become backing. Returns `(repay, rest)`.
    pub(crate) fn kernel_fronted_repay_split(paid: u128, fronted: u128) -> (u128, u128) {
        let repay = paid.min(fronted);
        (repay, paid - repay)
    }

    /// PRODUCTION KERNEL (all-or-nothing + precedence, DESIGN §3): an asset is fronted only if
    /// each source domain's gap fits what its winners' insurance domain may lend (`gap(D) <=
    /// free(D ^ 1)`, where `free` already excludes the bad-debt reserve) AND both gaps together fit
    /// the origination room. `gap0`/`gap1` are domains `2a`/`2a+1`; `free0`/`free1` likewise.
    pub(crate) fn kernel_front_admissible(
        gap0: u128,
        gap1: u128,
        free0: u128,
        free1: u128,
        room: u128,
    ) -> V16Result<bool> {
        let need = gap0.checked_add(gap1).ok_or(V16Error::ArithmeticOverflow)?;
        Ok(gap0 <= free1 && gap1 <= free0 && need <= room)
    }

    /// PRODUCTION KERNEL (all-or-nothing, Toly `R + availIns >= P+`, Program.lean:517): insurance
    /// that the source domain needs so that every unliened claim on it is backed in full,
    /// `ceil(max(0, unliened_claim_bound - available_backing) / BOUND_SCALE)` atoms.
    pub(crate) fn kernel_front_domain_gap_atoms(state: SourceCreditStateV16) -> V16Result<u128> {
        let available = Self::available_backing_num_for_source_credit_state(state)?;
        let unliened = Self::unliened_claim_bound_num_for_source_credit_state(state)?;
        let gap_num = unliened.saturating_sub(available);
        Ok(gap_num
            .checked_add(BOUND_SCALE - 1)
            .ok_or(V16Error::ArithmeticOverflow)?
            / BOUND_SCALE)
    }
}

#[cfg(kani)]
pub fn kani_v22_front_room_atoms(i: u128, f: u128, g: u128, bps: u16) -> V16Result<u128> {
    V16Core::kernel_front_room_atoms(i, f, g, bps)
}

#[cfg(kani)]
pub fn kani_v22_fronted_repay_split(paid: u128, fronted: u128) -> (u128, u128) {
    V16Core::kernel_fronted_repay_split(paid, fronted)
}

#[cfg(kani)]
pub fn kani_v22_front_admissible(
    gap0: u128,
    gap1: u128,
    free0: u128,
    free1: u128,
    room: u128,
) -> V16Result<bool> {
    V16Core::kernel_front_admissible(gap0, gap1, free0, free1, room)
}

/// Kani: the production haircut-equity kernel (the certificate's equity).
#[cfg(kani)]
pub fn kani_v22_haircut_equity(
    capital: u128,
    pnl: i128,
    fee_credits: i128,
    positive_support: u128,
) -> V16Result<i128> {
    V16Core::kernel_haircut_equity(capital, pnl, fee_credits, positive_support)
}

/// Kani: the production released-PnL conversion partition (what a front debits from PnL).
#[cfg(kani)]
pub fn kani_v22_conversion_partition(
    positive_face: u128,
    converted: u128,
    source_face_burn: u128,
) -> V16Result<(u128, u128)> {
    V16Core::kernel_released_pnl_conversion_partition(
        positive_face,
        converted,
        source_face_burn,
        false,
    )
}

/// Kani: the production rated support of `claim_num` at `rate_num` (the backed part of a front,
/// `front_domain_split`'s `cp_take` before the `min(full)`).
#[cfg(kani)]
pub fn kani_v22_support_at_rate(
    state: SourceCreditStateV16,
    claim_num: u128,
    rate_num: u128,
) -> V16Result<u128> {
    V16Core::source_credit_state_realizable_support_for_claim_num_at_rate(
        state, claim_num, rate_num,
    )
}

#[cfg(kani)]
pub fn kani_v22_front_domain_gap_atoms(state: SourceCreditStateV16) -> V16Result<u128> {
    V16Core::kernel_front_domain_gap_atoms(state)
}

/// What one fronted realization of one account will do, decided before any mutation.
#[derive(Clone, Copy, Debug)]
struct FrontPlanV16 {
    /// Atoms realized into capital (released PnL, capped by the admitted unliened claim face),
    /// all at the full rate.
    converted: u128,
    /// Source-domain roster slots (`account.source_domains()[i]`) admitted: their asset's gate,
    /// all-or-nothing test and cap hold. Toly fronts per market; ours per asset.
    slot_mask: u32,
}

/// When a front is attempted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrontWhenV16 {
    /// Tags 28 / 100: the owner converts a CLOSED winner (round 1/2 rule, kept).
    Conversion,
    /// Every certifying settle (refresh, crank, trade, liquidation, ADL wind-down, recovery
    /// refresh), INCLUDING an open position (Toly `settleAndRefreshLeg` -> `realizeWinnerPnl`).
    Settle,
}

impl TokenValueFlowProofV16 {
    /// Senior repay of a front: loser money that would have been booked as backing (or moved from
    /// a netted twin domain) returns to insurance instead. Vault unchanged.
    fn realized_loss_to_insurance_capital(
        amount: u128,
        vault_before: u128,
        vault_after: u128,
    ) -> V16Result<Self> {
        let mut proof = Self::empty(vault_before, vault_after);
        proof.debit(TokenValueClassV16::ExplicitBackedLoss, amount)?;
        proof.credit(TokenValueClassV16::InsuranceCapital, amount)?;
        Ok(proof)
    }
}

impl<'a, T> MarketGroupV16ViewMut<'a, T> {
    /// Outstanding insurance fronted to the claims of source `domain`, in atoms.
    pub fn fronted_insurance_atoms(&self, domain: usize) -> V16Result<u128> {
        Ok(self
            .insurance_reservation_for_domain(domain)?
            .consumed_insurance_num
            / BOUND_SCALE)
    }

    /// Outstanding fronted insurance of one asset (both source domains), in atoms.
    pub fn asset_fronted_insurance_atoms(&self, asset_index: usize) -> V16Result<u128> {
        let d = asset_index
            .checked_mul(2)
            .ok_or(V16Error::ArithmeticOverflow)?;
        self.fronted_insurance_atoms(d)?
            .checked_add(self.fronted_insurance_atoms(d + 1)?)
            .ok_or(V16Error::ArithmeticOverflow)
    }

    /// Outstanding fronted insurance over every configured asset, in atoms (Toly `insFronted`).
    pub fn market_fronted_insurance_total_atoms(&self) -> V16Result<u128> {
        let n = (self.header.config.max_market_slots.get() as usize).min(self.markets.len());
        let mut total = 0u128;
        let mut asset = 0usize;
        while asset < n {
            total = total
                .checked_add(self.asset_fronted_insurance_atoms(asset)?)
                .ok_or(V16Error::ArithmeticOverflow)?;
            asset += 1;
        }
        Ok(total)
    }

    fn set_fronted_insurance_num(&mut self, domain: usize, num: u128) -> V16Result<()> {
        let mut reservation = self.insurance_reservation_for_domain(domain)?;
        reservation.consumed_insurance_num = num;
        self.set_insurance_reservation_for_domain(domain, reservation)
    }

    /// Insurance budget remaining of an asset's two domains (the `I_m` of the cap; the same
    /// reading the wrapper's G9 backstop uses), capped by the unreserved global insurance.
    fn asset_insurance_gross_atoms(&self, asset_index: usize) -> V16Result<u128> {
        let d = asset_index
            .checked_mul(2)
            .ok_or(V16Error::ArithmeticOverflow)?;
        let (b0, s0) = self.domain_insurance_budget_spent(d)?;
        let (b1, s1) = self.domain_insurance_budget_spent(d + 1)?;
        let budgets = b0
            .saturating_sub(s0)
            .checked_add(b1.saturating_sub(s1))
            .ok_or(V16Error::ArithmeticOverflow)?;
        let global = self.header.insurance.get().saturating_sub(
            self.header
                .source_insurance_credit_reserved_total_atoms
                .get(),
        );
        Ok(budgets.min(global))
    }

    /// Toly's fronting gate (Program.lean:572-580 at d5d3ee75; at 06b4f17 / 08abab6 only `status ==
    /// ACTIVE` is left), mapped and kept conservative where a hazard is written down:
    /// - the asset is Active (Toly `status == ACTIVE`);
    /// - no ADL EPISODE is running: both sides Normal. `DrainOnly` / `ResetPending` mean a side's
    ///   positions are being wound down and its K/F epoch is about to reset, so its losers'
    ///   remaining payments are not settled yet;
    /// - no loss is being booked or socialised on it (explicit unallocated loss, pending domain loss
    ///   barrier): the winners' claim is not yet net of that loss;
    /// - the price is not mid-ramp (`effective == raw target`): the claim is not final.
    ///
    /// Round 4 (council fronting-es-r2 finding 1, clerk HIGH): the `A == ADL_ONE` terms are GONE.
    /// `A < ADL_ONE` is left behind by ordinary solvent events (a partial liquidation, a 1-unit
    /// RebalanceReduce) with both sides still Normal and no loss in flight; it records a past
    /// quantity scale, not a running hazard, and kept every-settle fronting off for the asset until
    /// the opposite side fully drained. Toly removed the ADL term at 06b4f17. The 150-slot
    /// ramp/bankruptcy cooldown (F-D3) is gone too: Toly deleted `RAMP_FRONT_COOLDOWN` at 06b4f17.
    fn front_gate_open_for_asset(&self, asset_index: usize) -> V16Result<bool> {
        let asset = self.asset_state(asset_index)?;
        Ok(asset.lifecycle == AssetLifecycleV16::Active
            && asset.mode_long == SideModeV16::Normal
            && asset.mode_short == SideModeV16::Normal
            && asset.explicit_unallocated_loss_long == 0
            && asset.explicit_unallocated_loss_short == 0
            && asset.effective_price == asset.raw_oracle_target_price
            && !self.has_pending_domain_loss_barrier(asset_index, SideV16::Long)?
            && !self.has_pending_domain_loss_barrier(asset_index, SideV16::Short)?)
    }

    /// The market's stored fronting policy (asset 0's `front_policy_word`s, written by the
    /// wrapper: `max_front_bps` once at InitMarket, the G9 receivable mirror whenever it moves).
    /// Every settle path reads it here, so no settle entry can miss it.
    pub fn stored_front_policy(&self) -> FrontPolicyV16 {
        match self.markets.first() {
            Some(m) => FrontPolicyV16 {
                max_front_bps: u16::try_from(
                    m.engine.insurance_reservation_long.front_policy_word.get(),
                )
                .unwrap_or(0),
                external_receivable_atoms: u128::from(
                    m.engine.insurance_reservation_short.front_policy_word.get(),
                ),
            },
            None => FrontPolicyV16::OFF,
        }
    }

    /// Cheap read of the stored `max_front_bps` (the only read a default market pays per settle).
    #[inline(always)]
    fn stored_front_bps_is_zero(&self) -> bool {
        match self.markets.first() {
            Some(m) => m.engine.insurance_reservation_long.front_policy_word.get() == 0,
            None => true,
        }
    }

    /// Wrapper InitMarket: set the market's birth-frozen `max_front_bps` (Toly CreateMarket,
    /// `<= 10_000` else invalid). Once non-zero it can never change (a repeat with the same value
    /// is a no-op, any other value is refused).
    pub fn set_front_max_bps_not_atomic(&mut self, max_front_bps: u16) -> V16Result<()> {
        if u128::from(max_front_bps) > FRONT_BPS_DEN {
            return Err(V16Error::InvalidConfig);
        }
        let m = self.markets.first_mut().ok_or(V16Error::InvalidConfig)?;
        let word = &mut m
            .engine_slot_mut()
            .insurance_reservation_long
            .front_policy_word;
        let cur = word.get();
        if cur == u64::from(max_front_bps) {
            return Ok(());
        }
        if cur != 0 {
            return Err(V16Error::LockActive);
        }
        *word = V16PodU64::new(u64::from(max_front_bps));
        Ok(())
    }

    /// Wrapper G9 bookkeeping: mirror the backstop receivable that shares asset 0's fronting
    /// cap. Saturates at `u64::MAX` (a larger receivable can only shrink the room). A market
    /// with fronting off stores nothing (byte-identical to a no-fronting build).
    pub fn set_front_external_receivable_not_atomic(&mut self, atoms: u128) -> V16Result<()> {
        if self.stored_front_bps_is_zero() {
            return Ok(());
        }
        let m = self.markets.first_mut().ok_or(V16Error::InvalidConfig)?;
        m.engine_slot_mut()
            .insurance_reservation_short
            .front_policy_word = V16PodU64::new(u64::try_from(atoms).unwrap_or(u64::MAX));
        Ok(())
    }

    /// The split of fronting `full` atoms of source domain `d`'s claim: `(cp_take, cp_face_num,
    /// backing_num)` — the part the domain's backing covers at its CURRENT credit rate (consumed
    /// through a lien exactly as the plain conversion would, so the rate other claimants see is
    /// not lowered) and the face it burns; the rest (`full - cp_take`) comes from insurance.
    /// `None` when the backed part could not be consumed (the apply step would refuse), so the
    /// plan falls back instead of erroring on a settle path.
    fn front_domain_split(&self, d: usize, full: u128) -> V16Result<Option<(u128, u128, u128)>> {
        let source_credit = self.source_credit_for_domain_shape(d)?;
        let full_num = V16Core::bound_num_from_amount(full)?;
        let rate = source_credit.credit_rate_num;
        let cp_take = if rate == 0 {
            0
        } else {
            V16Core::source_credit_state_realizable_support_for_claim_num_at_rate(
                source_credit,
                full_num,
                rate,
            )?
            .min(full)
        };
        if cp_take == 0 {
            return Ok(Some((0, 0, 0)));
        }
        let (face_num, backing_num) =
            V16Core::source_credit_lien_amounts_for_effective(cp_take, rate)?;
        let bucket = self.backing_bucket_for_domain(d)?;
        if face_num > full_num
            || bucket.status != BackingBucketStatusV16::Fresh
            || bucket.expiry_slot <= self.header.current_slot.get()
            || bucket.fresh_unliened_backing_num < backing_num
        {
            return Ok(None);
        }
        Ok(Some((cp_take, face_num, backing_num)))
    }

    /// Decide, without mutating, whether (and how much of) this account's positive PnL is
    /// realized with a front. `None` = nothing fronted (conversion: run the plain rated
    /// conversion; settle: leave the claim pending, Toly branch 4).
    fn front_plan_for_account(
        &self,
        account: &PortfolioV16View<'_>,
        policy: FrontPolicyV16,
        when: FrontWhenV16,
    ) -> V16Result<Option<FrontPlanV16>> {
        if policy.max_front_bps == 0 {
            return Ok(None);
        }
        if decode_market_mode(self.header.mode)? != MarketModeV16::Live
            || decode_bool(self.header.payout_snapshot_captured)?
            || self.header.recovery_reason.try_to_runtime()?.is_some()
            || bankruptcy_hlock_is_active(self.header.bankruptcy_hlock_active)
        {
            return Ok(None);
        }
        let pos = account.header.pnl.get().max(0) as u128;
        let released = pos.saturating_sub(account.header.reserved_pnl.get());
        if released == 0
            || !Self::account_has_source_claims(account)?
            || Self::account_has_source_liens(account)
        {
            return Ok(None);
        }
        match when {
            // Round 1/2 conversion rule (owner-requested closed winners): unchanged.
            FrontWhenV16::Conversion => {
                if self.account_has_active_source_claim_exposure(account)? {
                    return Ok(None);
                }
            }
            // Every settle: the open position is allowed (Toly). The conversion preflight's
            // favorable-action gates that do not need a current certificate (the settle is about
            // to certify) still apply; a recorded lien sum means a lien is in flight: skip.
            // `h_lock_lane`'s HMax conditions EXCEPT the loss-stale leg: an asset is loss-stale
            // while any of its accounts has not settled since the last move, i.e. exactly while
            // a loser has not paid yet — the state Toly fronts in. The unsettled losers' hidden
            // K/F loss stays reserved first (`free(W)` excludes it, precedence 1).
            FrontWhenV16::Settle => {
                if Self::recorded_source_lien_effective_reserved_sum(account)? != 0
                    || decode_bool(account.header.liquidation_lock)?
                    || decode_bool(account.header.stale_state)?
                    || decode_bool(account.header.b_stale_state)?
                    || account
                        .header
                        .close_progress
                        .try_to_runtime()?
                        .has_pending_residual()
                    || self.account_touches_pending_domain_loss_barrier(account)?
                    || decode_bool(self.header.threshold_stress_active)?
                    || self.account_has_target_effective_lag(account)?
                {
                    return Ok(None);
                }
            }
        }
        // Per asset (= Toly market): gate + all-or-nothing + origination cap. An asset that fails
        // is skipped (its claims stay pending); the others are still fronted.
        let mut admitted = [usize::MAX; PORTFOLIO_SOURCE_DOMAIN_CAP];
        let mut refused = [usize::MAX; PORTFOLIO_SOURCE_DOMAIN_CAP];
        let (mut n_adm, mut n_ref) = (0usize, 0usize);
        let mut slot_mask = 0u32;
        let mut face_atoms = 0u128;
        let mut slot = 0usize;
        while slot < PORTFOLIO_SOURCE_DOMAIN_CAP {
            let source = account.source_domains()[slot];
            if source.has_default_sparse_tag() && !source.is_occupied() {
                break;
            }
            if !source.is_occupied() {
                slot += 1;
                continue;
            }
            let face = source.source_claim_bound_num.get() / BOUND_SCALE;
            // Liened face is never fronted (it keeps today's path); impaired face neither.
            if source.source_claim_liened_num.get() != 0
                || source.source_claim_impaired_num.get() != 0
            {
                if when == FrontWhenV16::Conversion {
                    return Ok(None);
                }
                slot += 1;
                continue;
            }
            if face == 0 {
                slot += 1;
                continue;
            }
            let d = source.domain.get() as usize;
            let (asset_index, _) = self.domain_asset_side(d)?;
            let ok = if admitted[..n_adm].contains(&asset_index) {
                true
            } else if refused[..n_ref].contains(&asset_index) {
                false
            } else {
                let ok = self.front_asset_admissible(asset_index, policy)?;
                if ok {
                    admitted[n_adm] = asset_index;
                    n_adm += 1;
                } else {
                    refused[n_ref] = asset_index;
                    n_ref += 1;
                }
                ok
            };
            if !ok && when == FrontWhenV16::Conversion {
                // Round 1/2 conversion rule: all claimed assets or none (else the plain
                // rated conversion runs).
                return Ok(None);
            }
            if ok {
                slot_mask |= 1u32 << slot;
                face_atoms = face_atoms
                    .checked_add(face)
                    .ok_or(V16Error::ArithmeticOverflow)?;
            }
            slot += 1;
        }
        let converted = released.min(face_atoms);
        if converted == 0 {
            return Ok(None);
        }
        // Exact draw check: walk the slots in the apply order with the apply's split and require
        // each winners' insurance domain to lend what this account really draws, and each asset's
        // room to hold it (rounding can make one account's draw exceed its share of the gap).
        let mut draw_w = [0u128; PORTFOLIO_SOURCE_DOMAIN_CAP];
        let mut draw_w_dom = [usize::MAX; PORTFOLIO_SOURCE_DOMAIN_CAP];
        let mut n_w = 0usize;
        let mut remaining = converted;
        let mut slot = 0usize;
        while slot < PORTFOLIO_SOURCE_DOMAIN_CAP && remaining != 0 {
            if slot_mask & (1u32 << slot) == 0 {
                slot += 1;
                continue;
            }
            let source = account.source_domains()[slot];
            let d = source.domain.get() as usize;
            let full = remaining.min(source.source_claim_bound_num.get() / BOUND_SCALE);
            let Some((cp_take, _, _)) = self.front_domain_split(d, full)? else {
                return Ok(None);
            };
            let ins = full - cp_take;
            if ins != 0 {
                let w = d ^ 1;
                let mut k = 0usize;
                while k < n_w && draw_w_dom[k] != w {
                    k += 1;
                }
                if k == n_w {
                    draw_w_dom[k] = w;
                    n_w += 1;
                }
                draw_w[k] = draw_w[k]
                    .checked_add(ins)
                    .ok_or(V16Error::ArithmeticOverflow)?;
            }
            remaining -= full;
            slot += 1;
        }
        let mut k = 0usize;
        while k < n_w {
            let w = draw_w_dom[k];
            let (asset_index, _) = self.domain_asset_side(w)?;
            let asset_draw = {
                let mut t = 0u128;
                let mut j = 0usize;
                while j < n_w {
                    if self.domain_asset_side(draw_w_dom[j])?.0 == asset_index {
                        t = t
                            .checked_add(draw_w[j])
                            .ok_or(V16Error::ArithmeticOverflow)?;
                    }
                    j += 1;
                }
                t
            };
            if draw_w[k] > self.domain_insurance_withdraw_capacity(w)?
                || asset_draw > self.front_asset_room_atoms(asset_index, policy)?
                || asset_draw > self.header.insurance.get()
            {
                return Ok(None);
            }
            k += 1;
        }
        Ok(Some(FrontPlanV16 {
            converted,
            slot_mask,
        }))
    }

    /// The origination room of one asset (T4 + the shared G9 receivable on asset 0).
    fn front_asset_room_atoms(
        &self,
        asset_index: usize,
        policy: FrontPolicyV16,
    ) -> V16Result<u128> {
        V16Core::kernel_front_room_atoms(
            self.asset_insurance_gross_atoms(asset_index)?,
            self.asset_fronted_insurance_atoms(asset_index)?,
            if asset_index == 0 {
                policy.external_receivable_atoms
            } else {
                0
            },
            policy.max_front_bps,
        )
    }

    /// Gate + all-or-nothing (Toly `R + availIns >= P+`, both side-domains of the asset) +
    /// bad-debt reserve precedence (`gap(D) <= free(D ^ 1)`) + origination room.
    fn front_asset_admissible(
        &self,
        asset_index: usize,
        policy: FrontPolicyV16,
    ) -> V16Result<bool> {
        if !self.front_gate_open_for_asset(asset_index)? {
            return Ok(false);
        }
        let d0 = asset_index * 2;
        let gap0 = V16Core::kernel_front_domain_gap_atoms(self.source_credit_for_domain(d0)?)?;
        let gap1 = V16Core::kernel_front_domain_gap_atoms(self.source_credit_for_domain(d0 + 1)?)?;
        V16Core::kernel_front_admissible(
            gap0,
            gap1,
            self.domain_insurance_withdraw_capacity(d0)?,
            self.domain_insurance_withdraw_capacity(d0 + 1)?,
            self.front_asset_room_atoms(asset_index, policy)?,
        )
    }

    /// Draws `ins_atoms` of insurance for the claims of source `domain`, burning `burn_num` of
    /// claim face: `I -= ins`, `spent(W) += ins`, `fronted(D) += ins`. Toly `fromIns`
    /// (Program.lean:523-527).
    fn front_insurance_for_domain_not_atomic(
        &mut self,
        domain: usize,
        ins_atoms: u128,
        burn_num: u128,
    ) -> V16Result<()> {
        let w = domain ^ 1;
        let insurance_before = self.header.insurance.get();
        let next_insurance = insurance_before
            .checked_sub(ins_atoms)
            .ok_or(V16Error::CounterUnderflow)?;
        let (_, spent) = self.domain_insurance_budget_spent(w)?;
        // Remaining budget falls first (checked against the current insurance), then the cash.
        self.set_domain_insurance_spent_core(
            w,
            spent
                .checked_add(ins_atoms)
                .ok_or(V16Error::ArithmeticOverflow)?,
        )?;
        self.header.insurance = V16PodU128::new(next_insurance);
        let source = V16Core::prepare_source_positive_claim_burn_delta(
            self.source_credit_for_domain(domain)?,
            burn_num,
        )?;
        let (source, next_risk_epoch) =
            V16Core::prepare_source_credit_domain_recompute_for_epoch_steps(
                source,
                self.header.risk_epoch.get(),
                1 + u64::from(burn_num != 0),
            )?;
        let mut reservation = self.insurance_reservation_for_domain(domain)?;
        reservation.consumed_insurance_num = reservation
            .consumed_insurance_num
            .checked_add(V16Core::bound_num_from_amount(ins_atoms)?)
            .ok_or(V16Error::CounterOverflow)?;
        self.reservation_encumbrance_proof_for_domain_parts(
            domain,
            source,
            self.backing_bucket_for_domain(domain)?,
            reservation,
        )?
        .validate()?;
        TokenValueFlowProofV16::validate_insurance_to_close_insurance_spent(
            ins_atoms,
            self.header.vault.get(),
            self.header.vault.get(),
        )?;
        self.set_insurance_reservation_for_domain(domain, reservation)?;
        self.set_source_credit_for_domain(domain, source)?;
        self.header.risk_epoch = V16PodU64::new(next_risk_epoch);
        Ok(())
    }

    /// Fronted realization: every admitted unliened claim of the account is paid at the FULL
    /// rate. The part the domain's backing covers at its current rate is consumed from backing
    /// exactly as the plain conversion would (so the rate the domain's other claimants see is
    /// not lowered; it can only rise); the haircut part comes from insurance (Toly `fromIns`).
    fn apply_front_conversion_not_atomic(
        &mut self,
        account: &mut PortfolioV16ViewMut<'_>,
        plan: FrontPlanV16,
    ) -> V16Result<u128> {
        let pos = account.header.pnl.get().max(0) as u128;
        let mut remaining = plan.converted;
        let mut face_burn_num = 0u128;
        let mut counterparty_credit_consumed = 0u128;
        let mut insurance_credit_consumed = 0u128;
        let mut slot = 0usize;
        while slot < PORTFOLIO_SOURCE_DOMAIN_CAP && remaining != 0 {
            if plan.slot_mask & (1u32 << slot) == 0 {
                slot += 1;
                continue;
            }
            let source = account.header.source_domains[slot];
            if !source.is_occupied() {
                return Err(V16Error::InvalidConfig);
            }
            let d = source.domain.get() as usize;
            let (asset_index, _) = self.domain_asset_side(d)?;
            let market_id = self.markets[asset_index].engine.asset.market_id.get();
            let source_credit = self.source_credit_for_domain_shape(d)?;
            let bucket = self.backing_bucket_for_domain(d)?;
            let reservation = self.insurance_reservation_for_domain(d)?;
            V16Core::validate_source_domain_ledger_parts(
                market_id,
                source_credit,
                bucket,
                reservation,
            )?;
            let claim_num = source.source_claim_bound_num.get();
            let full = remaining.min(claim_num / BOUND_SCALE);
            if full == 0 {
                slot += 1;
                continue;
            }
            let full_num = V16Core::bound_num_from_amount(full)?;
            let (cp_take, cp_face_num, backing_num) = self
                .front_domain_split(d, full)?
                .ok_or(V16Error::InvalidConfig)?;
            if cp_take != 0 {
                self.create_and_consume_source_credit_from_counterparty_parts_not_atomic(
                    d,
                    bucket,
                    source_credit,
                    reservation,
                    backing_num,
                    cp_face_num,
                )?;
            }
            let ins_atoms = full - cp_take;
            if ins_atoms != 0 {
                self.front_insurance_for_domain_not_atomic(d, ins_atoms, full_num - cp_face_num)?;
            }
            account.header.source_domains[slot].source_claim_bound_num = V16PodU128::new(
                claim_num
                    .checked_sub(full_num)
                    .ok_or(V16Error::CounterUnderflow)?,
            );
            self.clamp_kf_pending_credit_to_claims(d)?;
            face_burn_num = face_burn_num
                .checked_add(full_num)
                .ok_or(V16Error::ArithmeticOverflow)?;
            counterparty_credit_consumed = counterparty_credit_consumed
                .checked_add(cp_take)
                .ok_or(V16Error::ArithmeticOverflow)?;
            insurance_credit_consumed = insurance_credit_consumed
                .checked_add(ins_atoms)
                .ok_or(V16Error::ArithmeticOverflow)?;
            remaining -= full;
            slot += 1;
        }
        if remaining != 0 {
            return Err(V16Error::InvalidConfig);
        }
        account.compact_source_domains();
        self.apply_released_pnl_conversion_with_consumption_core_not_atomic(
            account,
            pos,
            plan.converted,
            SourceCreditConsumptionV16 {
                face_burn: V16Core::amount_from_bound_num(face_burn_num)?,
                counterparty_credit_consumed,
                insurance_credit_consumed,
            },
            face_burn_num,
            ReleasedPnlConversionDispositionV16::ConsumeHaircutFace,
        )
    }

    /// EVERY-SETTLE FRONTING (Toly `settleAndRefreshLeg` -> `realizeWinnerPnl` branches 2/3,
    /// Program.lean:577-607 @06b4f17; owner decision 2026-12-07 "stick as close to Toly as
    /// possible"). Called by every certifying settle (`refresh_account_and_certify_not_atomic`:
    /// refresh, crank, trade, liquidation, ADL wind-down, recovery refresh) after K/F, B and
    /// principal settlement and BEFORE the certificate is computed, so the certificate the same
    /// instruction writes already counts the front. Open positions included. Realizes the
    /// account's released, unliened positive claim face into capital at the full rate whenever
    /// its asset passes the gate, the all-or-nothing test and the cap: backed part from loser
    /// backing at the current rate (Toly `fromR`), haircut part from insurance (Toly `fromIns`).
    /// Otherwise the claim stays pending (Toly branch 4). A default market (bps 0) returns after
    /// one 8-byte read. Never errors for a policy reason: every apply precondition is planned.
    #[inline(never)]
    pub(super) fn front_at_settle_not_atomic(
        &mut self,
        account: &mut PortfolioV16ViewMut<'_>,
    ) -> V16Result<u128> {
        if self.stored_front_bps_is_zero() {
            return Ok(0);
        }
        let policy = self.stored_front_policy();
        let plan =
            match self.front_plan_for_account(&account.as_view(), policy, FrontWhenV16::Settle)? {
                Some(plan) => plan,
                None => return Ok(0),
            };
        self.apply_front_conversion_not_atomic(account, plan)
    }

    /// Conversion of released PnL with optional bounded insurance fronting (Toly `realizeWinnerPnl`
    /// branch 3). With `policy.max_front_bps == 0`, or whenever the gate, the all-or-nothing test
    /// or the cap does not hold, this is exactly [`Self::convert_released_pnl_to_capital_not_atomic`].
    pub fn convert_released_pnl_to_capital_with_front_not_atomic(
        &mut self,
        account: &mut PortfolioV16ViewMut<'_>,
        policy: FrontPolicyV16,
    ) -> V16Result<u128> {
        if u128::from(policy.max_front_bps) > FRONT_BPS_DEN {
            return Err(V16Error::InvalidConfig);
        }
        if policy.max_front_bps == 0 {
            return self.convert_released_pnl_to_capital_not_atomic(account);
        }
        if Self::recorded_source_lien_effective_reserved_sum(&account.as_view())? != 0 {
            self.release_account_source_credit_liens_if_unneeded_not_atomic(account)?;
        }
        self.preflight_convert_released_pnl_to_capital(&account.as_view())?;
        let plan = match self.front_plan_for_account(
            &account.as_view(),
            policy,
            FrontWhenV16::Conversion,
        )? {
            Some(plan) => plan,
            None => return self.convert_released_pnl_to_capital_not_atomic(account),
        };
        let converted = self.apply_front_conversion_not_atomic(account, plan)?;
        self.try_clear_bankruptcy_hlock_if_healthy()?;
        self.validate_shape()?;
        account.validate_with_market(&self.as_view())?;
        Ok(converted)
    }

    /// Senior repay (Toly `creditMarketFromLoser`, Program.lean:498-512): `paid` atoms of loser
    /// money bound for source `domain` first repay the outstanding insurance front of the WHOLE
    /// asset (Toly's market): `domain`'s own front first, then its twin's (the other side's
    /// losers' domain) — a loser on either side of the asset repays (round 2, council finding 2).
    /// Returns the atoms left to book as backing. No repay once the payout snapshot is captured
    /// (every front is written off then).
    pub(super) fn repay_fronted_insurance_from_loss_not_atomic(
        &mut self,
        domain: usize,
        paid: u128,
    ) -> V16Result<u128> {
        if paid == 0 || decode_bool(self.header.payout_snapshot_captured)? {
            return Ok(paid);
        }
        let rest = self.repay_fronted_insurance_for_domain_core_not_atomic(domain, paid)?;
        self.repay_fronted_insurance_for_domain_core_not_atomic(domain ^ 1, rest)
    }

    /// Senior repay from a principal settlement (`settle_negative_pnl_from_principal_core_not_atomic`):
    /// the account's capital paid `paid` atoms of its negative PnL into the junior pool (vault
    /// beyond every senior claim). That is loser money: it repays outstanding fronts FIRST (Toly
    /// `creditMarketFromLoser` on every `capDeb`). Our negative PnL is account-level, so the
    /// assets are visited in attribution order: the open close ledger's asset, then the assets of
    /// the account's legs (each starting at the leg's own loss domain `2*asset + side`), then
    /// every configured asset. Returns the atoms repaid. Insurance rises by exactly that and the
    /// junior pool falls by it (vault unchanged).
    pub(super) fn repay_fronted_insurance_from_principal_settlement_not_atomic(
        &mut self,
        account: &PortfolioV16View<'_>,
        paid: u128,
    ) -> V16Result<u128> {
        if paid == 0
            || decode_bool(self.header.payout_snapshot_captured)?
            || self.market_fronted_insurance_total_atoms()? == 0
        {
            return Ok(0);
        }
        let mut rest = paid;
        let ledger = account.header.close_progress.try_to_runtime()?;
        if ledger.active && !ledger.finalized && !ledger.canceled {
            let d = (ledger.asset_index as usize)
                .checked_mul(2)
                .ok_or(V16Error::ArithmeticOverflow)?;
            if d < self.configured_domain_count()? {
                let side_off = usize::from(ledger.domain_side == SideV16::Short);
                rest = self.repay_fronted_insurance_from_loss_not_atomic(d + side_off, rest)?;
            }
        }
        let bitmap = account.header.active_bitmap.map(V16PodU64::get);
        let mut slot = 0usize;
        while slot < V16_MAX_PORTFOLIO_ASSETS_N && rest != 0 {
            if active_bitmap_get(bitmap, slot) {
                let leg = account.header.legs[slot].try_to_runtime()?;
                let d = (leg.asset_index as usize)
                    .checked_mul(2)
                    .ok_or(V16Error::ArithmeticOverflow)?;
                if leg.active && d < self.configured_domain_count()? {
                    let side_off = usize::from(leg.side == SideV16::Short);
                    rest = self.repay_fronted_insurance_from_loss_not_atomic(d + side_off, rest)?;
                }
            }
            slot += 1;
        }
        let n = (self.header.config.max_market_slots.get() as usize).min(self.markets.len());
        let mut asset = 0usize;
        while asset < n && rest != 0 {
            rest = self.repay_fronted_insurance_from_loss_not_atomic(asset * 2, rest)?;
            asset += 1;
        }
        Ok(paid - rest)
    }

    /// One domain's share of the senior repay: `r = min(paid, fronted(front_domain))` goes back
    /// to insurance (`I += r`, `F -= r`, the winners' insurance domain `W = front_domain ^ 1`
    /// regains exactly `r` of remaining budget). Returns `paid - r`.
    fn repay_fronted_insurance_for_domain_core_not_atomic(
        &mut self,
        front_domain: usize,
        paid: u128,
    ) -> V16Result<u128> {
        if paid == 0 {
            return Ok(0);
        }
        let fronted_num = self
            .insurance_reservation_for_domain(front_domain)?
            .consumed_insurance_num;
        let (repay, rest) = V16Core::kernel_fronted_repay_split(paid, fronted_num / BOUND_SCALE);
        if repay == 0 {
            return Ok(paid);
        }
        let vault = self.header.vault.get();
        self.set_fronted_insurance_num(
            front_domain,
            fronted_num - V16Core::bound_num_from_amount(repay)?,
        )?;
        let next_insurance = self
            .header
            .insurance
            .get()
            .checked_add(repay)
            .ok_or(V16Error::ArithmeticOverflow)?;
        self.header.insurance = V16PodU128::new(next_insurance);
        // Restore the winners' insurance domain by exactly `repay` of remaining budget.
        let w = front_domain ^ 1;
        let (budget, spent) = self.domain_insurance_budget_spent(w)?;
        let dec = repay.min(spent);
        if dec != 0 {
            self.set_domain_insurance_spent_core(w, spent - dec)?;
        }
        if repay > dec {
            self.set_domain_insurance_budget_core(
                w,
                budget
                    .checked_add(repay - dec)
                    .ok_or(V16Error::ArithmeticOverflow)?,
                next_insurance,
            )?;
        }
        TokenValueFlowProofV16::realized_loss_to_insurance_capital(repay, vault, vault)?
            .validate()?;
        Ok(rest)
    }

    /// Terminal write-off (Toly `sweepResolvedDust`, Program.lean:145-146: `insFronted := 0` once
    /// RESOLVED with no positive PnL left). Ours fires at the terminal claim-free state
    /// (`require_terminal_claim_free_state`: Resolved, no portfolio, `c_tot == 0`, no positive or
    /// negative PnL, no claim bound, no blocker) — the point where no loser is left who could
    /// still repay, so every reachable terminal state carries `F == 0` (round 2, council veto 1).
    /// Idempotent; a no-op outside that state. Returns the atoms written off.
    pub fn sweep_terminal_fronted_insurance_not_atomic(&mut self) -> V16Result<u128> {
        if self.require_terminal_claim_free_state().is_err() {
            return Ok(0);
        }
        let total = self.market_fronted_insurance_total_atoms()?;
        if total != 0 {
            self.write_off_all_fronted_insurance()?;
        }
        Ok(total)
    }

    /// Kani/fuzz hook: the production senior repay of `paid` atoms of loser money bound for
    /// `domain` (the exact function every loser-payment site calls).
    #[cfg(any(kani, feature = "fuzz"))]
    pub fn kani_v22_repay_fronted_insurance_from_loss(
        &mut self,
        domain: usize,
        paid: u128,
    ) -> V16Result<u128> {
        self.repay_fronted_insurance_from_loss_not_atomic(domain, paid)
    }

    /// Kani hook: the production payout-snapshot capture (`initialize_resolved_payout_ledger_if_needed`),
    /// where an unrepaid front is written off (round 4, A1-06).
    #[cfg(kani)]
    pub fn kani_v22_capture_payout_snapshot(&mut self) -> V16Result<()> {
        self.initialize_resolved_payout_ledger_if_needed()
    }

    /// Bad debt of `D`'s losers that insurance would cover is first netted against `D`'s
    /// outstanding front: the winners it was owed to were already paid by insurance, so the front
    /// is written off by that amount instead of insurance paying twice (DESIGN F-D9). Returns the
    /// atoms absorbed.
    pub(super) fn absorb_bad_debt_into_front(
        &mut self,
        domain: usize,
        neg: u128,
    ) -> V16Result<u128> {
        let fronted_num = self
            .insurance_reservation_for_domain(domain)?
            .consumed_insurance_num;
        let absorb = neg.min(fronted_num / BOUND_SCALE);
        if absorb != 0 {
            self.set_fronted_insurance_num(
                domain,
                fronted_num - V16Core::bound_num_from_amount(absorb)?,
            )?;
        }
        Ok(absorb)
    }

    /// Write-off (Toly `sweepResolvedDust`, Program.lean:146): the counter is zeroed; the cash
    /// already left insurance when it was fronted.
    pub(super) fn write_off_fronted_insurance_for_asset(
        &mut self,
        asset_index: usize,
    ) -> V16Result<()> {
        let d = asset_index
            .checked_mul(2)
            .ok_or(V16Error::ArithmeticOverflow)?;
        for domain in [d, d + 1] {
            if self
                .insurance_reservation_for_domain(domain)?
                .consumed_insurance_num
                != 0
            {
                self.set_fronted_insurance_num(domain, 0)?;
            }
        }
        Ok(())
    }

    pub(super) fn write_off_all_fronted_insurance(&mut self) -> V16Result<()> {
        let n = (self.header.config.max_market_slots.get() as usize).min(self.markets.len());
        let mut asset = 0usize;
        while asset < n {
            self.write_off_fronted_insurance_for_asset(asset)?;
            asset += 1;
        }
        Ok(())
    }
}
