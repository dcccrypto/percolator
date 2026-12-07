//! v22(d5d3ee7) — optional bounded insurance fronting (Khubair decision 2).
//!
//! Toly percolator-lean d5d3ee75, `Percolator/Program.lean`:
//! - `realizeWinnerPnl` branch 3 (L:572-592) + `realizeFrontedPnl` (L:515-532): when the realized
//!   pool `R_m` cannot pay every winner, insurance `I_m` pays the difference into the winner's
//!   capital, up to `maxFrontBps` of `I_m + insFronted`, all-or-nothing over the market's winners,
//!   only while the market is healthy (no deficit, no ADL, ACTIVE, outside the ramp window).
//! - `creditMarketFromLoser` (L:498-512): every loser payment repays `insFronted` FIRST.
//! - `sweepResolvedDust` (L:146): the unpaid front is written off at resolve.
//!
//! Mapping (seat-front/DESIGN.md §2): the market is an asset slot; `R_m` is the backing of the
//! source domain `D = 2*asset + loser_side`; the outstanding front of `D` is stored in
//! `InsuranceCreditReservationV16::consumed_insurance_num` of `D` (BOUND_SCALE units, whole atoms;
//! no layout change); the insurance it is drawn from is the winners' insurance domain `W = D ^ 1`
//! (the same domain the bad debt of `D`'s losers is charged to). Fronting runs at conversion.
//!
//! This is a child module of `v16` so it can use the engine's private helpers without widening
//! their visibility.

use super::*;

/// Toly `RAMP_FRONT_COOLDOWN` (Layout.lean:27): slots after a saturated ramp / bankruptcy during
/// which no new front is made. Round 2 (F-D3): the engine stamps the asset's
/// `front_last_ramp_slot` itself at the event (saturated accrual step, bankruptcy mark) and the
/// gate reads it per asset; the wrapper supplies no timer.
pub const FRONT_RAMP_COOLDOWN_SLOTS: u64 = 150;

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

#[cfg(kani)]
pub fn kani_v22_front_domain_gap_atoms(state: SourceCreditStateV16) -> V16Result<u128> {
    V16Core::kernel_front_domain_gap_atoms(state)
}

/// What one fronted conversion of one account will do, decided before any mutation.
#[derive(Clone, Copy, Debug)]
struct FrontPlanV16 {
    /// Atoms converted (released, capped by the unliened claim face, all at the full rate).
    converted: u128,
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
        let d = asset_index.checked_mul(2).ok_or(V16Error::ArithmeticOverflow)?;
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
        let d = asset_index.checked_mul(2).ok_or(V16Error::ArithmeticOverflow)?;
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

    /// Toly's fronting gate (Program.lean:572-580), mapped: the market is Live and healthy, the
    /// asset is Active with no ADL (`A == ADL_ONE`, both sides Normal), no loss is being booked
    /// or socialised on it, the price is not mid-ramp (`effective == raw target`), and the asset's
    /// own engine-stamped cooldown has elapsed (Toly `notRamping`, Program.lean:575).
    fn front_gate_open_for_asset(&self, asset_index: usize) -> V16Result<bool> {
        let asset = self.asset_state(asset_index)?;
        Ok(asset.lifecycle == AssetLifecycleV16::Active
            && asset.a_long == ADL_ONE
            && asset.a_short == ADL_ONE
            && asset.mode_long == SideModeV16::Normal
            && asset.mode_short == SideModeV16::Normal
            && asset.explicit_unallocated_loss_long == 0
            && asset.explicit_unallocated_loss_short == 0
            && asset.effective_price == asset.raw_oracle_target_price
            && self.front_cooldown_clear_for_asset(asset_index)?
            && !self.has_pending_domain_loss_barrier(asset_index, SideV16::Long)?
            && !self.has_pending_domain_loss_barrier(asset_index, SideV16::Short)?)
    }

    /// Decide, without mutating, whether this account's conversion is fronted. `None` = run the
    /// plain rated conversion (exactly today's behaviour).
    fn front_plan_for_account(
        &self,
        account: &PortfolioV16View<'_>,
        policy: FrontPolicyV16,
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
            || self.account_has_active_source_claim_exposure(account)?
        {
            return Ok(None);
        }
        // Every claimed domain must be clean (no lien, no impairment) and in a frontable asset.
        let mut face_atoms = 0u128;
        let mut assets = [usize::MAX; PORTFOLIO_SOURCE_DOMAIN_CAP];
        let mut n_assets = 0usize;
        let mut slot = 0usize;
        while slot < PORTFOLIO_SOURCE_DOMAIN_CAP {
            let source = account.source_domains()[slot];
            if source.has_default_sparse_tag() && !source.is_occupied() {
                break;
            }
            if source.is_occupied() {
                if source.source_claim_liened_num.get() != 0
                    || source.source_claim_impaired_num.get() != 0
                {
                    return Ok(None);
                }
                let d = source.domain.get() as usize;
                let (asset_index, _) = self.domain_asset_side(d)?;
                let bucket = self.backing_bucket_for_domain(d)?;
                if bucket.status == BackingBucketStatusV16::Fresh
                    && bucket.expiry_slot <= self.header.current_slot.get()
                {
                    return Ok(None);
                }
                face_atoms = face_atoms
                    .checked_add(source.source_claim_bound_num.get() / BOUND_SCALE)
                    .ok_or(V16Error::ArithmeticOverflow)?;
                if !assets[..n_assets].contains(&asset_index) {
                    assets[n_assets] = asset_index;
                    n_assets += 1;
                }
            }
            slot += 1;
        }
        let converted = released.min(face_atoms);
        if converted == 0 {
            return Ok(None);
        }
        // Gate + all-or-nothing + origination cap, per asset (= Toly market).
        let mut i = 0usize;
        while i < n_assets {
            let asset_index = assets[i];
            if !self.front_gate_open_for_asset(asset_index)? {
                return Ok(None);
            }
            let d0 = asset_index * 2;
            let gap0 = V16Core::kernel_front_domain_gap_atoms(self.source_credit_for_domain(d0)?)?;
            let gap1 =
                V16Core::kernel_front_domain_gap_atoms(self.source_credit_for_domain(d0 + 1)?)?;
            // Bad-debt reserve first (DESIGN §3 precedence 1): a domain's gap is drawn from the
            // winners' insurance domain W = D ^ 1, and only from what it may lend.
            let room = V16Core::kernel_front_room_atoms(
                self.asset_insurance_gross_atoms(asset_index)?,
                self.asset_fronted_insurance_atoms(asset_index)?,
                if asset_index == 0 {
                    policy.external_receivable_atoms
                } else {
                    0
                },
                policy.max_front_bps,
            )?;
            if !V16Core::kernel_front_admissible(
                gap0,
                gap1,
                self.domain_insurance_withdraw_capacity(d0)?,
                self.domain_insurance_withdraw_capacity(d0 + 1)?,
                room,
            )? {
                return Ok(None);
            }
            i += 1;
        }
        Ok(Some(FrontPlanV16 { converted }))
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
            spent.checked_add(ins_atoms).ok_or(V16Error::ArithmeticOverflow)?,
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

    /// Fronted conversion: every unliened claim of the account is paid at the FULL rate. The part
    /// the domain's backing covers at its current rate is consumed from backing exactly as the
    /// plain conversion would (so the rate the domain's other claimants see does not move); the
    /// haircut part comes from insurance.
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
            let source = account.header.source_domains[slot];
            if source.has_default_sparse_tag() && !source.is_occupied() {
                break;
            }
            if !source.is_occupied() {
                slot += 1;
                continue;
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
            let mut cp_face_num = 0u128;
            if cp_take != 0 {
                let (face_num, backing_num) =
                    V16Core::source_credit_lien_amounts_for_effective(cp_take, rate)?;
                if face_num > full_num
                    || bucket.status != BackingBucketStatusV16::Fresh
                    || bucket.expiry_slot <= self.header.current_slot.get()
                    || bucket.fresh_unliened_backing_num < backing_num
                {
                    return Err(V16Error::InvalidConfig);
                }
                self.create_and_consume_source_credit_from_counterparty_parts_not_atomic(
                    d,
                    bucket,
                    source_credit,
                    reservation,
                    backing_num,
                    face_num,
                )?;
                cp_face_num = face_num;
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
        let plan = match self.front_plan_for_account(&account.as_view(), policy)? {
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

    /// Bad debt of `D`'s losers that insurance would cover is first netted against `D`'s
    /// outstanding front: the winners it was owed to were already paid by insurance, so the front
    /// is written off by that amount instead of insurance paying twice (DESIGN F-D9). Returns the
    /// atoms absorbed.
    pub(super) fn absorb_bad_debt_into_front(&mut self, domain: usize, neg: u128) -> V16Result<u128> {
        let fronted_num = self.insurance_reservation_for_domain(domain)?.consumed_insurance_num;
        let absorb = neg.min(fronted_num / BOUND_SCALE);
        if absorb != 0 {
            self.set_fronted_insurance_num(
                domain,
                fronted_num - V16Core::bound_num_from_amount(absorb)?,
            )?;
        }
        Ok(absorb)
    }

    /// The asset's engine-stamped ramp slot (Toly `lastRampSlot`); 0 = never stamped.
    pub fn asset_front_last_ramp_slot(&self, asset_index: usize) -> V16Result<u64> {
        if asset_index >= self.markets.len() {
            return Err(V16Error::InvalidLeg);
        }
        Ok(self.markets[asset_index]
            .engine
            .insurance_reservation_long
            .front_last_ramp_slot
            .get())
    }

    /// Toly `notRamping := lastRampSlot == 0 || cur < lastRampSlot || cur - lastRampSlot > 150`.
    fn front_cooldown_clear_for_asset(&self, asset_index: usize) -> V16Result<bool> {
        let last = self.asset_front_last_ramp_slot(asset_index)?;
        let cur = self.header.current_slot.get();
        Ok(last == 0 || cur < last || cur - last > FRONT_RAMP_COOLDOWN_SLOTS)
    }

    /// Stamp the asset's ramp slot at the engine's current slot (never 0, so a stamp is visible).
    pub(super) fn stamp_front_ramp_slot(&mut self, asset_index: usize) {
        if asset_index < self.markets.len() {
            let now = self.header.current_slot.get().max(1);
            self.markets[asset_index]
                .engine_slot_mut()
                .insurance_reservation_long
                .front_last_ramp_slot = V16PodU64::new(now);
        }
    }

    pub(super) fn stamp_front_ramp_slot_all_assets(&mut self) {
        let n = (self.header.config.max_market_slots.get() as usize).min(self.markets.len());
        let mut asset = 0usize;
        while asset < n {
            self.stamp_front_ramp_slot(asset);
            asset += 1;
        }
    }

    /// `(effective_price, slot_last)` of an asset before an accrual, for the saturation test.
    pub(super) fn front_ramp_probe(&self, asset_index: usize) -> Option<(u64, u64)> {
        let asset = self.markets.get(asset_index)?.engine.asset;
        Some((asset.effective_price.get(), asset.slot_last.get()))
    }

    /// Toly saturated tick (Program.lean:1044-1047, `diff >= maxAllowed / 2`), mapped onto our cap
    /// `|dP| * 1e4 <= maxBps * dt * P_old`: a move is saturated iff
    /// `2 * |dP| * 1e4 >= maxBps * dt * P_old` (and `dP != 0`). The single-segment accrual is one
    /// move over `dt` slots; a path accrual is checked step by step (one slot each).
    pub(super) fn stamp_front_ramp_if_saturated(
        &mut self,
        asset_index: usize,
        before: Option<(u64, u64)>,
        steps: Option<&[AccrualStepV16]>,
    ) -> V16Result<()> {
        let Some((old_price, old_slot)) = before else {
            return Ok(());
        };
        let max_bps = u128::from(self.header.config.max_price_move_bps_per_slot.get());
        let saturated = |from: u64, to: u64, dt: u64| -> bool {
            let diff = u128::from(from.abs_diff(to));
            diff != 0
                && dt != 0
                && diff.saturating_mul(2 * MAX_MARGIN_BPS as u128)
                    >= max_bps
                        .saturating_mul(u128::from(dt))
                        .saturating_mul(u128::from(from))
        };
        let hit = match steps {
            Some(steps) => {
                let mut prev = old_price;
                let mut any = false;
                for step in steps {
                    if saturated(prev, step.effective_price, 1) {
                        any = true;
                    }
                    prev = step.effective_price;
                }
                any
            }
            None => {
                let asset = self.markets[asset_index].engine.asset;
                let dt = asset.slot_last.get().saturating_sub(old_slot);
                saturated(old_price, asset.effective_price.get(), dt)
            }
        };
        if hit {
            let at = self.markets[asset_index].engine.asset.slot_last.get().max(1);
            self.markets[asset_index]
                .engine_slot_mut()
                .insurance_reservation_long
                .front_last_ramp_slot = V16PodU64::new(at);
        }
        Ok(())
    }

    /// Write-off (Toly `sweepResolvedDust`, Program.lean:146): the counter is zeroed; the cash
    /// already left insurance when it was fronted.
    pub(super) fn write_off_fronted_insurance_for_asset(&mut self, asset_index: usize) -> V16Result<()> {
        let d = asset_index.checked_mul(2).ok_or(V16Error::ArithmeticOverflow)?;
        for domain in [d, d + 1] {
            if self.insurance_reservation_for_domain(domain)?.consumed_insurance_num != 0 {
                self.set_fronted_insurance_num(domain, 0)?;
            }
        }
        // F-D3: no fronting after resolution / retirement; a retired slot starts clean.
        if asset_index < self.markets.len() {
            self.markets[asset_index]
                .engine_slot_mut()
                .insurance_reservation_long
                .front_last_ramp_slot = V16PodU64::new(0);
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
