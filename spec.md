# Risk Engine Spec (Source of Truth) — v16.8.3 Realizable Full Shared Cross-Margin

**Design:** protected principal + junior profit claims + lazy A/K/F side indices, native 128-bit persistent state.
**Status:** implementation source of truth. Normative terms are **MUST**, **MUST NOT**, **SHOULD**, **MAY**.
**Scope:** one perpetual DEX risk engine for one quote-token vault.

This revision supersedes v16.8.2 for the product goal of Hyperliquid-like cross-margin UX in permissionless accounts while containing oracle/market failure by limiting usable PnL to realizable source-domain backing.

```text
RiskNotional_i = ceil(abs(effective_pos_q(i)) * oracle_price / POS_SCALE)
```

This ceiling is load-bearing. A nonzero fractional quote-notional position has nonzero risk notional and cannot evade maintenance by floor rounding. Floor oracle notional MAY be displayed or used by wrapper policy, but MUST NOT be used for margin.

- Trade fees use executed floor notional:

```text
trade_notional = floor(size_q * exec_price / POS_SCALE)
```

### 1.3 A/K/F scales

```text
ADL_ONE    = 1_000_000_000_000_000
FUNDING_DEN = 1_000_000_000
```

`A_side` is dimensionless and scaled by `ADL_ONE`. `K_side` has units `ADL scale * quote/base`. `F_side_num` has units `ADL scale * quote/base * FUNDING_DEN`.

### 1.4 Hard bounds

```text
MAX_VAULT_TVL                 = 10_000_000_000_000_000
MAX_ORACLE_PRICE              = 1_000_000_000_000
MAX_POSITION_ABS_Q            = 100_000_000_000_000
MAX_TRADE_SIZE_Q              = MAX_POSITION_ABS_Q
MAX_OI_SIDE_Q                 = 100_000_000_000_000
MAX_ACCOUNT_NOTIONAL          = 100_000_000_000_000_000_000
MAX_PROTOCOL_FEE_ABS          = 1_000_000_000_000_000_000_000_000_000_000_000_000
GLOBAL_MAX_ABS_FUNDING_E9_PER_SLOT = 10_000
MAX_TRADING_FEE_BPS           = 10_000
MAX_INITIAL_BPS               = 10_000
MAX_MAINTENANCE_BPS           = 10_000
MAX_LIQUIDATION_FEE_BPS       = 10_000
MAX_MATERIALIZED_ACCOUNTS     = 1_000_000
MIN_A_SIDE                    = 100_000_000_000_000
MAX_WARMUP_SLOTS              = 18_446_744_073_709_551_615
MAX_RESOLVE_PRICE_DEVIATION_BPS = 10_000
PRICE_MOVE_CONSUMPTION_SCALE  = 1_000_000_000
```

`MAX_ACTIVE_POSITIONS_PER_SIDE` MUST be finite and MUST NOT exceed `MAX_MATERIALIZED_ACCOUNTS`.

### 1.5 Immutable per-market configuration

The market stores immutable:

```text
cfg_h_min, cfg_h_max
cfg_maintenance_bps, cfg_initial_bps
cfg_trading_fee_bps
cfg_liquidation_fee_bps, cfg_liquidation_fee_cap, cfg_min_liquidation_abs
cfg_min_nonzero_mm_req, cfg_min_nonzero_im_req
cfg_resolve_price_deviation_bps
cfg_max_active_positions_per_side
cfg_max_accrual_dt_slots
cfg_max_abs_funding_e9_per_slot
cfg_max_price_move_bps_per_slot
cfg_min_funding_lifetime_slots
cfg_account_index_capacity
```

Initialization MUST require:

```text
0 < cfg_min_nonzero_mm_req < cfg_min_nonzero_im_req
0 <= cfg_maintenance_bps <= MAX_MAINTENANCE_BPS
cfg_maintenance_bps <= cfg_initial_bps <= MAX_INITIAL_BPS
0 <= cfg_trading_fee_bps <= MAX_TRADING_FEE_BPS
0 <= cfg_liquidation_fee_bps <= MAX_LIQUIDATION_FEE_BPS
0 <= cfg_min_liquidation_abs <= cfg_liquidation_fee_cap <= MAX_PROTOCOL_FEE_ABS
0 <= cfg_h_min <= cfg_h_max <= MAX_WARMUP_SLOTS
cfg_h_max > 0
0 <= cfg_resolve_price_deviation_bps <= MAX_RESOLVE_PRICE_DEVIATION_BPS
0 < cfg_account_index_capacity <= MAX_MATERIALIZED_ACCOUNTS
0 < cfg_max_active_positions_per_side <= MAX_ACTIVE_POSITIONS_PER_SIDE
cfg_max_active_positions_per_side <= cfg_account_index_capacity
0 < cfg_max_accrual_dt_slots <= MAX_WARMUP_SLOTS
0 <= cfg_max_abs_funding_e9_per_slot <= GLOBAL_MAX_ABS_FUNDING_E9_PER_SLOT
0 < cfg_max_price_move_bps_per_slot
```

Live admission pairs MUST satisfy:

```text
cfg_margin_mode == RealizableFullSharedCrossMargin
cfg_asset_support_weight(asset) == FULL_SUPPORT_WEIGHT for every Active asset
cfg_source_credit_mode == CounterpartyRealizableBackingCapped
cfg_credit_lien_mode == RequiredForRiskAndSettlementUse
cfg_claim_bound_mode == ExactScaledDecomposedReplaceable
cfg_backing_mode == ReservedFreshCounterpartyBacking
cfg_bankruptcy_mode == LegAttributedMarketSideB
cfg_insurance_mode in {DomainBudgeted, GlobalProtocolFirstLossWithCaps}
cfg_asset_set_lifecycle == MutableWithActivationProofs
cfg_instance_isolation == true
cfg_public_liveness_profile == CrankForward
cfg_permissionless_recovery_enabled == true
cfg_recovery_fallback_price_enabled == true
cfg_max_recovery_fallback_deviation_bps <= MAX_RECOVERY_FALLBACK_DEVIATION_BPS
cfg_recovery_fallback_envelope_enabled == true
cfg_owner_dead_leg_forfeit_enabled == true
cfg_full_refresh_required_for_favorable_actions == true
cfg_stale_certificate_penalty_enabled == true
cfg_deterministic_portfolio_liquidation_enabled == true
cfg_close_state_scope == AccountLocalWithPreemptibleDomainLocks
cfg_close_conflict_policy == DeterministicPreemptivePriority
cfg_no_global_B_index == true
cfg_no_cross_instance_socialization == true
cfg_asset_activation_cooldown_slots >= cfg_min_public_refresh_grace_slots
PUBLIC_B_CHUNK_ATOMS == MAX_VAULT_TVL             # a constant, not a market setting (until 2026-11-22 it was cfg_public_b_chunk_atoms)
cfg_max_account_b_settlement_chunks > 0
cfg_max_bankrupt_close_chunks > 0
cfg_max_bankrupt_close_lifetime_slots > 0
cfg_credit_lien_revalidation_required == true
cfg_backing_freshness_buckets == 1
cfg_pending_obligation_settlement_chunks > 0
cfg_close_drift_reserve_enabled == true
cfg_close_drift_anchor_mode == ImmutableReferenceSlot
```

For public or permissionless wrappers with untrusted live oracle or execution-price PnL, wrapper policy MUST additionally enforce `admit_h_min > 0`.

### 1.6 Funding and solvency-envelope validation

Initialization MUST validate, in exact wide arithmetic:

```text
ADL_ONE * MAX_ORACLE_PRICE * cfg_max_abs_funding_e9_per_slot * cfg_max_accrual_dt_slots <= i128::MAX
cfg_min_funding_lifetime_slots >= cfg_max_accrual_dt_slots
ADL_ONE * MAX_ORACLE_PRICE * cfg_max_abs_funding_e9_per_slot * cfg_min_funding_lifetime_slots <= i128::MAX
```

Initialization MUST also validate the exact per-risk-notional envelope below for every integer risk notional `N` with `1 <= N <= MAX_ACCOUNT_NOTIONAL`, by an exact bounded breakpoint/interval proof or by a stronger conservative sufficient proof. Unbounded runtime loops over all `N` are forbidden on constrained runtimes.

Let:

```text
price_budget_bps  = cfg_max_price_move_bps_per_slot * cfg_max_accrual_dt_slots
funding_budget_num = cfg_max_abs_funding_e9_per_slot * cfg_max_accrual_dt_slots * 10_000
loss_budget_num   = price_budget_bps * FUNDING_DEN + funding_budget_num
```

For each `N`:

```text
price_funding_loss_N = ceil(N * loss_budget_num / (10_000 * FUNDING_DEN))
worst_liq_notional_N = ceil(N * (10_000 + price_budget_bps) / 10_000)
liq_fee_raw_N        = ceil(worst_liq_notional_N * cfg_liquidation_fee_bps / 10_000)
liq_fee_N            = min(max(liq_fee_raw_N, cfg_min_liquidation_abs), cfg_liquidation_fee_cap)
mm_req_N             = max(ceil(N * cfg_maintenance_bps / 10_000), cfg_min_nonzero_mm_req)
require price_funding_loss_N + liq_fee_N <= mm_req_N
```

This law is the construction-level self-neutral-siphon boundary. It accounts for fractional funding, integer rounding, worst adverse post-move liquidation notional, bps fees, fee floors, and fee caps. Implementations MUST NOT substitute floor-funded bps budgeting, pre-move liquidation notional, floor risk notional, or a two-point small-notional shortcut unless accompanied by an exact proof covering every intervening and larger notional.

If a deployment defines `permissionless_resolve_stale_slots`, initialization MUST require:

```text
permissionless_resolve_stale_slots <= cfg_max_accrual_dt_slots
```

### 1.7 Wrapper-fed effective price and raw oracle target

Oracle normalization, source selection, target storage, and rate limiting are wrapper-owned. The engine only validates and accrues the effective `oracle_price` passed to it.

A compliant public wrapper SHOULD maintain distinct fields equivalent to:

```text
oracle_target_price      // latest validated normalized external target
oracle_target_publish_ts // target source timestamp or publish slot
last_effective_price     // last price actually fed into engine accrual, equal to engine P_last when synchronized
```

The wrapper MUST NOT overload `last_effective_price` as the raw target. If the external target jumps beyond the engine cap, the wrapper keeps the raw target and feeds a capped staircase of effective prices until caught up.

For an exposed live market (`OI_eff_long != 0 || OI_eff_short != 0`), the wrapper-fed next effective price SHOULD be computed by the deterministic clamp law:

```text
dt = now_slot - slot_last
if target == P_last or dt == 0:
    next_price = P_last
else:
    max_delta = floor(P_last * cfg_max_price_move_bps_per_slot * dt / 10_000)
    next_price = clamp_toward(P_last, target, max_delta)
```

The multiplication MUST use exact wide arithmetic; `max_delta` MAY be capped to the price type maximum after the exact quotient. `clamp_toward` moves toward `target` by at most `max_delta` and never overshoots. The result MUST satisfy the engine cap in §5.3.

Normative consequences:

- Same-slot exposed cranks (`dt == 0`) MUST pass `P_last`; price catch-up requires elapsed slots. They MAY still do Phase 1 liquidation checks and Phase 2 round-robin touches at the unchanged effective price.
- If exposed `target != P_last`, `dt > 0`, and the computed `max_delta == 0`, ordinary live catch-up cannot make progress at the deployed price scale/cap. The wrapper MUST treat this as `CatchupRequired` / recovery territory and MUST NOT advance `slot_last` by feeding the unchanged price merely to bypass the lag.
- If exposed `dt > cfg_max_accrual_dt_slots` and the target differs from `P_last`, ordinary one-step live catch-up is unavailable. The wrapper MUST use an explicit recovery path, privileged degenerate resolution, or a separately specified atomic multi-accrual procedure that preserves all §5.3 mutation-order and cap invariants.
- If both OI sides are zero, no live position can lose equity, so the wrapper MAY feed the raw target directly subject to ordinary price validity.
- Feeding a cap-violating raw target into exposed live accrual is non-compliant and should fail before engine state mutation.

While `oracle_target_price != P_last`, the market is intentionally using a lagged effective engine price. For public wrappers, keeper progress, liquidation attempts, settlement, and structural sweep MAY continue at the effective price, but user operations that are risk-increasing or extraction-sensitive MUST either be rejected or pass a conservative wrapper shadow policy using both the effective engine price and the raw target. At minimum, public wrappers MUST reject risk-increasing user trades during target/effective-price divergence unless they are priced and margin-checked under a stricter dual-price policy that removes the known-lag free option.

---

## 2. State

### 2.1 Account state

Each materialized account stores:

```text
C_i: u128                      protected principal
PNL_i: i128                    realized PnL claim
R_i: u128                      reserved positive PnL, 0 <= R_i <= max(PNL_i,0)
basis_pos_q_i: i128
a_basis_i: u128
k_snap_i: i128
f_snap_i: i128
epoch_snap_i: u64
fee_credits_i: i128            <= 0, never i128::MIN
last_fee_slot_i: u64
```

Live accounts additionally store at most one scheduled bucket and one pending bucket.

Scheduled bucket:

```text
sched_present_i: bool
sched_remaining_q_i: u128
sched_anchor_q_i: u128
sched_start_slot_i: u64
sched_horizon_i: u64
sched_release_q_i: u128
```

Pending bucket:

```text
pending_present_i: bool
pending_remaining_q_i: u128
pending_horizon_i: u64
```

For long-profit claims, use long-side best-case price/basis; for short-profit claims, use short-side best-case price/basis. B loss is nonnegative and excluded from positive upper bounds. Bucket members must remain inside stored basis/K/F ranges; otherwise the bucket is recomputed, split, hard-maxed, or the market fails closed. The claim bound MUST never understate true positive claims owed by the source domain.

### 2.2 Counterparty backing and insurance-credit reservations

A full account refresh computes, for every domain where the account currently owes loss, a deterministic `BackingReservationPlan`.

The plan MUST be built from every active leg before any newly observed K/F delta is applied. Its canonical order is `(negative phase first, source_domain ascending, canonical leg_slot ascending)`. A plan entry MAY cache the arithmetic delta computed while building that plan because the canonical account representation has at most one leg per asset and applying an earlier entry cannot mutate another asset's K/F target. Immediately before application, the implementation MUST reload the leg and asset, recompute the inexpensive live K/F target, and reject unless it matches the cached target; it MUST also recompute and match the phase and source domain encoded in the key. This is ordering, not netting: each negative delta reserves available capital in its own source domain, and a same-refresh positive delta cannot erase that loss before reservation. Positive face that existed before the refresh remains subject to the ordinary source-support and face-burn rules when a new loss is applied.

**Resolved-mode settlement over source claims is bounded per call.** A Resolved close MUST NOT settle, in one call, the final K/F of more than `RESOLVED_KF_SETTLEMENT_LEGS_PER_CALL` (2) legs of an account that holds source claims and has a loss among more than that many unsettled legs. Such a call settles that many of the unsettled legs, commits, and returns progress without detaching a leg or paying out; later calls settle the rest, and the last chunk is settled by the ordinary settlement, which then continues with B, fees, negative PnL and detach as before. An account that holds no source claim, or has no loss left to settle, or has at most that many unsettled legs, settles every leg in one call as before. The chunk plan is built from the unsettled legs only and taken in the canonical order above. A settled leg's entry in the full plan has zero net and moves no value, so the chunks followed by the ordinary settlement apply exactly the sequence of settlements one call would apply: an account whose close is not interleaved with another account's ends in the same state, and negative PnL a chunk leaves is settled from principal only after the account's last leg, as in one call. Rationale: with losses over source claims, one call that settles every leg costs work for each losing leg and for each claim its loss burns through. At the largest portfolio shape that does not fit in a transaction, and an account that cannot settle its legs keeps the market's payout blockers set, so no positive PnL anywhere in the market is paid. Resolved mode has no health certificate that needs an account's legs settled together. Live refresh is unchanged: there the plan is built from every active leg and applied in full.

**Resolved-mode placement of stranded loser payments is bounded per call.** A Resolved close MUST NOT make more than `RESOLVED_STRANDED_PLACEMENTS_PER_CALL` (4) placements of stranded loser payments (§2.2, "Stranded loser payments (Resolved)") in one call. A placement belongs after the K/F settlement of the leg whose asset holds the payment. When the call has made that many and comes to a leg whose asset may need another, that placement waits for the next call, which passes over every settled leg again. "May" is decided from stored values alone: a side of the asset has no stored leg left unsettled, its twin domain holds at least one whole atom of loser-paid backing beyond its claim bound and its provider's principal, and either the other side has no unsettled stored leg as well or that side's domain is still owed at least one whole atom by losers. The same test, when it fails, is how a call knows without further work that an asset has nothing to place. If the next leg in the canonical order is a loss, the K/F settlement stops before it: a loss can burn face at a rate the waiting placement would change. Otherwise the remaining legs, which are gains or already settled and read no rate, are settled in the same call, so that a waiting placement does not keep the account's other legs unsettled. Either way a call with a placement waiting commits and returns progress without settling B, charging fees, detaching a leg or paying out, so no leg leaves its asset with a placement waiting on it. Placements therefore happen before everything whose outcome they can change, and an account whose close is not interleaved with another account's ends in the same state as with no bound. A call that leaves a placement waiting has made the bound's worth, and a placement only takes stranded backing out of its domain, so the calls end. Rationale: a placement rewrites the ledgers of both domains of an asset, and an account can hold a leg on every asset of its portfolio with a payment stranded on each. Unbounded, that work is added to the settlement of every leg in the same call. The bound is at least twice the number of legs that the smallest multi-asset accounts hold, so that a two-leg account never waits.

The two Resolved-mode rules below are ported from upstream 78d180f2 (upstream §5.1.1 text, placed here in §2.2).

Netting of a loss first settled in Resolved mode. A K/F loss that is first
settled after resolution is netted by the same rules, with these differences.
Every payment to `L` is booked by the resolved booking rule of the next
paragraph instead of being added to `L` as it stands, so `L`'s bucket need not
be able to take it and what `L` cannot take stays junior residual; only whole
atoms move. The twin's face is cancelled without a move: whether the twin's
loser-paid backing answers for the cancelled face depends on whether its losers
paid before or after the reversal, which a pooled share cannot tell, and the
settlement of stranded backing below places it once that is known. Partially
backed face is kept, and the loss paid from free capital, only where the face
sits in `L` itself at a rate strictly between 0 and 1: there the rate is below
par because `L`'s losers, this account among them, have not all paid yet, and
burning the face would spend `x / rate` of it for `x` of loss, so that what the
holder was paid would depend on which permissionless close ran first. Face in
any other domain below rate 1, and face with nothing behind it (credit rate 0),
is not kept: it is left to the support-and-burn path as before, which prices it
at its domain's rate (a rate that an insolvent payer left below 1 is what that
face is worth) or, at rate 0, cancels it against the loss one for one.
Nothing here runs in Recovery mode. While a domain-loss barrier is pending on
either side of the asset no payment is made; the cancellations, which move
nothing, still apply.

Stranded loser payments (Resolved). A Resolved close settles K/F leg by leg
and passes over the legs it finds settled. After each leg it settles or passes
over, for each side `s` of that leg's asset that has no stored leg left
unsettled: the
losers of `s` have paid all they will pay into `D_s = (asset, s)` and the
winners of `s` have registered every claim they will hold on the twin
`D_t = (asset, opposite(s))`. Loser-paid backing of `D_t` beyond its claim bound
and beyond its provider's principal, `max(0, fresh reserved - provider principal
- claim bound)` capped by the bucket's unliened principal and rounded down to
whole atoms, is then stranded: it paid for a gain that reversed before its
winners were settled, or for face that was cancelled against its holder's own
loss. It MUST move to `D_s`, where the other side's regain is claimed and nobody
else will fund it, up to what `D_s` is still owed by losers,
`max(0, claim bound + provider principal - fresh reserved)`; it joins `D_s` as
loser-paid principal (refilling the provider receivable first) at `D_s`'s expiry
if its bucket is Fresh and unlapsed, at the lifetime the engine gives the backing
it creates (never past the resolved backing horizon) if it is Empty or Expired,
and not at all if it is Impaired, lapsed, or that expiry has already passed.
Once the other side has no unsettled stored leg either, no claim can still
appear on either domain, and whatever stranded backing was not moved MUST join
the junior pool at once instead of when the bucket lapses. Provider principal
and backing that a claim on `D_t` owns never move; `V`, `C_tot` and `I` are
flat; the bucket of `D_t` must be Fresh and unlapsed; nothing moves while a
domain-loss barrier is pending on either side of the asset or once the payout
snapshot is captured. Without this rule the regain is paid at the junior rate,
or by a provider in `D_s` that is never repaid, while the stranded payment
lapses into the junior pool; and while a junior claim is outstanding every
provider bucket of the market group holds back a reserve for it. One close call
makes a bounded number of these placements (§2.2).

A backing reservation may be funded only by:
- senior capital `C_i`;
- already realized nonjunior quote gains;
- released cancel/deposit escrow;
- settled pending-obligation rebate;
- settlement-quality source credit from another domain whose backing is consumed or liened atomically.

Open positive PnL that is not converted into a source-credit lien is not backing. Circular backing is forbidden: a reservation chain MUST strictly consume or lien already available backing and MUST NOT return to a previously visited source domain without external senior capital.

Backing freshness is maintained with bounded buckets. The v16.8 public profile uses exactly one freshness bucket per source domain. Any future multi-bucket profile MUST either refill the bucket holding the consumed receivable or recompute the source aggregate before admitting new backing; it MUST NOT compare a source-wide receivable against an unrelated empty bucket.

Provider withdrawals of counterparty backing keep the domain at the full credit rate, which counts registered claims only, and a gain becomes a claim only when its account is refreshed. In Live mode, while any stored position on the domain's asset has not settled the asset's latest K/F change (`stale_account_count_long` or `stale_account_count_short` nonzero), a withdrawal of counterparty backing MUST NOT exceed the domain's provider principal (deposits less earlier withdrawals). Fresh backing beyond that principal was paid in by the domain's losers and may be owed to a gain the watermark cannot see yet. Once every position is settled the watermark alone governs again. (upstream 827a125f)

**Resolved surplus withdrawal** (upstream c3988149). After resolution, forfeited Fresh principal raises the common payout rate of haircut receipts, so external withdrawal must not take backing that a claim could still receive. `withdraw_resolved_counterparty_backing_surplus_not_atomic` allows a domain's provider to withdraw, at any time before expiry and regardless of open portfolios, at most `floor((fresh_unliened − reserve) / BOUND_SCALE)` atoms, where `reserve = positive_claim_bound_num(domain) + need`. Here `need = BOUND_SCALE · max(0, ceil(B / BOUND_SCALE) − R)`, with `R` the ledger's `snapshot_residual` and `B = terminal_claim_exact_receipts_num + terminal_claim_bound_unreceipted_num`. Before snapshot capture, it uses `(residual(), pnl_pos_bound_tot_num)`, only on a payout-ready market with no source claims. Otherwise the call is rejected. The ordinary withdrawal checks still apply. Because `R` never falls and `B` never rises after capture, `need` never grows. Expiry of the kept reserve alone sets the rate to full, so every claimant receives exactly what expiry of the whole bucket would have paid, and the surplus would only have reached insurance recredit or unallocated surplus. Each bucket keeps the whole `need` independently of other buckets, so the rule does not depend on provider exit order. The kept reserve stays pledged until it expires or the need falls to zero.

In Resolved mode a loss booked into a terminal domain (no claim and no creditor leg left) funds the junior pool, except that a domain that is not Impaired first takes, until the payout snapshot is captured, what repays its provider: min(provider receivable, provider principal - fresh reserved backing). The provider that fronted a winner's gain is owed the loser's payment whichever account closes first. (upstream 5e3af071)

**Provider-protection floor.** (upstream e18a3b98, percolator-prog#382) Provider protection of a source domain is the provider principal that neither a claim on the domain nor an unrepaid consumption has taken:

```text
provider_protection_num = min(provider_principal_num,
                              max(0, fresh_reserved_backing_num - exact_positive_claim_num))
```

Claims are paid from the domain's fresh reserved backing, and the part of it the domain's losers paid in (`fresh reserved - provider principal`) goes first. The provider is therefore exposed to the exact claims beyond that part, and to principal that was consumed and has not been refilled (`provider principal > fresh reserved`). A realization, in which the same amount leaves the backing and the claims, does not move protection. A gain registered as a claim before its loser has paid lowers it, and the loser's payment restores it, up to the principal.

For each source domain and each generation of its asset (`market_id`) the engine MUST keep a provider-protection floor: the lowest provider protection the domain has had in any state a mutable market view was opened on, moved only by what the provider itself did.

- A provider deposit of `x` raises the floor by `x`.
- A provider withdrawal of `y` lowers the floor by `y`, to no less than zero, and is not a loss.
- Nothing else raises the floor. A loser payment that refills protection does not, so a loss the provider fronted stays recorded after it was refilled, and a later claim that spends the refill down to the floor records nothing.
- Principal forfeited by expiry or impairment is a loss: the floor falls with the protection.
- Activation, restart and retirement of an asset slot start both of its floors at zero.

The floor is accounting only. It gates nothing, selects no recipient and no amount, and moves no value. It exists so that a program which keeps per-depositor shares over one provider position can charge every provider loss exactly once, whenever it looks: the current source-credit state cannot tell a loss that was refilled and spent again from one that never happened, and no other counter moves when a loss is represented by claim encumbrance alone (`spent_backing_num`, `provider_receivable_num` and the bucket's consumed and impaired amounts stay where they were).

The stored floor MUST be brought up to date when a mutable view first changes what the domain's protection is computed from (its fresh reserved backing, its exact claims or its provider principal), and from the stored state, which is the complete state earlier views left. Later changes of the same view MUST NOT record anything, because a step can be half done between them: a trade that closes a winner against its loser registers the gain and then receives the loss that pays it, and lien face is consumed before its claim is burned. Either would read as a loss that the next write takes back. After a view's last change the stored value can therefore be above the current protection, and a reader MUST take `min(stored floor, provider_protection_num)`. `provider_protection_floor_num` and `EngineAssetSlotV16Account::provider_protection_and_floor_num` do. What a reader sees is therefore exactly the running minimum of provider protection over the states between mutable views, shifted by the provider's deposits and withdrawals. Every instruction boundary is such a state. A wrapper that opens more than one mutable view inside an instruction (around a matcher call, for example) adds the states between them, each of which is a complete engine state that a sequence of separate instructions could also have reached.

Which domains a view has already brought up to date is kept in the view and MUST NOT be stored: no counter, epoch or flag in the market may depend on how many views or instructions a history took. A write that changes neither the backing nor the claims of a domain, and a principal adjustment of zero, is not a change and brings nothing up to date. Two histories that differ only in how the same settlements are split over views therefore leave the same market bytes unless a provider's protection was lower between two of the views, and then they differ in that domain's floor and in nothing else. A view remembers the domains of up to `PROVIDER_PROTECTION_OBSERVED_ASSET_CAP` assets that have a floor above zero: twice `PORTFOLIO_SOURCE_DOMAIN_CAP`, the number of source domains one portfolio's roster can name. A transition that settles a portfolio changes source credit only in the assets of that portfolio's legs and of the domains its roster names, admission keeps the two together within the roster capacity (a leg's favorable domain has a roster place reserved, and the domain its losses are paid into is the other side of the same asset), and no public transition settles more than two portfolios. Every asset such a transition can change is therefore remembered. The terminal slab scan passes more assets under one view (`TERMINAL_SLAB_SCAN_ASSETS_PER_CALL`) and changes them only by expiring lapsed buckets; an expired bucket holds no fresh backing, so the domain's protection is zero between the writes of the expiry as it is after them, and observing it again records nothing more. Past the cap, and for an asset index above `PROVIDER_PROTECTION_OBSERVED_MAX_ASSET_INDEX`, a view forgets a domain and may observe it again in the middle of a step, which can only lower the floor. A wrapper that settles more than two portfolios under one mutable view, or holds one view across unrelated transitions, is outside this bound and MUST NOT treat the floors of the domains it changes as exact.

v2.2 notes. `provider_principal_num` is the S10 provider-principal mirror (`provider_principal_{long,short}`). Its wholly-empty reset in `set_backing_bucket_for_domain` changes principal and therefore brings the floor up to date first, like any other principal change. Because that reset zeroes principal in the middle of a view, a full drain followed by a refill under one view reads as a loss here, which upstream (which keeps principal after a drain) would not record. An S10 rebalance that moves loser cash out of a domain with exact claims can lower that domain's protection (the provider then covers those claims), and the next view records it in the floor. The wrapper writes the mirror directly through `adjust_slot_provider_principal` for vault-pot funding and draws, outside any view; those writes neither bring the floor up to date nor shift it, so a program that reads the floor of a vault-pot domain MUST account for its own pot flows.

```text
R_i = scheduled_remaining + pending_remaining
if sched_present: 0 < sched_remaining <= sched_anchor, cfg_h_min <= sched_horizon <= cfg_h_max, sched_release <= sched_anchor
if pending_present: 0 < pending_remaining, cfg_h_min <= pending_horizon <= cfg_h_max
if R_i == 0: both buckets absent
pending never matures while pending
```

If `basis_pos_q_i != 0`, then `a_basis_i > 0`. Any helper dividing by `a_basis_i` or `a_basis_i * POS_SCALE` MUST fail conservatively if the denominator is zero.

On resolved markets, reserve storage is inert and MUST be cleared by `prepare_account_for_resolved_touch` before mutating resolved PnL.

Wrapper-owned annotation fields MAY exist, but the engine MUST never read them to decide margin, liquidation, fee routing, admission, accrual, resolution, reset, reclamation, conservation, or authorization. They MUST be canonicalized on materialization and cleared on free-slot reset.

### 2.2 Global state

The engine stores:

```text
create_lien_from_counterparty_backing(bucket, amount):
    require bucket.status == Fresh
    require bucket.fresh_unliened_backing_num >= amount
    bucket.fresh_unliened_backing_num -= amount
    bucket.valid_liened_backing_num   += amount
    SourceCreditState.valid_liened_backing_num += amount
    // fresh_reserved_backing_num unchanged

consume_lien_backing(bucket, amount):
    require bucket.valid_liened_backing_num >= amount
    require amount % BOUND_SCALE == 0 when consumed for quote-atom residual cure
    cure_atoms = amount / BOUND_SCALE
    bucket.valid_liened_backing_num     -= amount
    bucket.consumed_liened_backing_num  += amount
    SourceCreditState.valid_liened_backing_num -= amount
    SourceCreditState.fresh_reserved_backing_num -= amount
    SourceCreditState.spent_backing_num += amount
    SourceCreditState.provider_receivable_num += amount
    reduce or finalize the locked source-domain claim in the same atomic step
    record only cure_atoms, never amount, in quote-atom close/support ledgers

add_fresh_counterparty_backing(bucket, amount):
    require amount > 0 and bucket accepts the target freshness epoch
    refill = min(amount, SourceCreditState.provider_receivable_num)
    require refill <= bucket.consumed_liened_backing_num
    bucket.consumed_liened_backing_num -= refill
    SourceCreditState.provider_receivable_num -= refill
    bucket.fresh_unliened_backing_num += amount
    SourceCreditState.fresh_reserved_backing_num += amount
    // spent_backing_num unchanged: it remains cumulative audit state

release_lien_backing(bucket, amount):
    require bucket.valid_liened_backing_num >= amount
    bucket.valid_liened_backing_num   -= amount
    bucket.fresh_unliened_backing_num += amount
    SourceCreditState.valid_liened_backing_num -= amount
    // fresh_reserved_backing_num unchanged

impair_lien_backing(bucket, amount):
    require bucket.valid_liened_backing_num >= amount
    bucket.valid_liened_backing_num    -= amount
    bucket.impaired_liened_backing_num += amount
    SourceCreditState.valid_liened_backing_num -= amount
    SourceCreditState.fresh_reserved_backing_num -= amount
    SourceCreditState.impaired_liened_backing_num += amount
```

A consumed lien MUST NOT remain in `bucket.valid_liened_backing_num`. A released lien MUST NOT remain in `SourceCreditState.valid_liened_backing_num`. An impaired lien MUST NOT remain in fresh backing. These equalities are load-bearing invariants, not implementation suggestions.

Consumed counterparty backing is recoverable principal, not a fee. Refill MUST be deterministic and source-domain local: a future inflow for domain `D` refills `D`'s outstanding consumed backing before it can be interpreted as excess new backing for another domain or another instance. Refill does not resurrect a consumed claim, does not reduce cumulative `spent_backing_num`, and does not create token value; it only moves independently locked backing back into the Fresh bucket while lowering the outstanding receivable.

Backing fee schedules are wrapper/product policy: the wrapper may choose a fee rate from time, utilization, market profile, or provider terms. Any fee that changes account capital, provider accounting, insurance, vault stock, source credit, or backing availability MUST be charged through an engine transition with a balanced `TokenValueFlowProof` and the same source-domain freshness/lien checks. The wrapper MUST NOT hand-edit backing-fee ledger state outside the engine.

Unliened backing in an expired bucket contributes zero. Liened backing in an expiring bucket MUST NOT cause `available_backing_num` underflow or inflation. On expiry, the engine MUST do one of the following before any credit-rate read:
1. refresh and roll the bucket forward with a full account proof;
2. atomically expire the bucket:
   ```text
   expired_unliened = bucket.fresh_unliened_backing_num
   expired_liened   = bucket.valid_liened_backing_num
   expired_total    = expired_unliened + expired_liened

   SourceCreditState.fresh_reserved_backing_num -= expired_total
   SourceCreditState.valid_liened_backing_num   -= expired_liened
   SourceCreditState.impaired_liened_backing_num += expired_liened

   bucket.fresh_unliened_backing_num = 0
   bucket.valid_liened_backing_num = 0
   bucket.impaired_liened_backing_num += expired_liened
   bucket.status = Impaired if expired_liened > 0 else Expired

   // consumed_liened_backing_num is unchanged audit state and MUST already have
   // been removed from source fresh/valid aggregates at consumption time.
   ```
3. route the source domain to recovery.

The expiry/impairment transition is aggregate and bounded by bucket id. Individual liens referencing an impaired bucket become impaired by bucket status and settle later through bounded cranks. Impaired lien backing is not available for new credit and does not count toward `available_backing_num`.

The credit-rate reads of a full account refresh are not limited to the source domains the account already holds claims in. A favorable K/F delta on an active leg is credited to that leg's source domain `(asset, opposing_side)`, and the same refresh then reads that domain's rate although the account did not reference the domain before. In Live, the permissionless refresh MUST therefore treat the source domain of every active leg, together with every domain the account holds claims in, as a domain it reads. If the bucket of any of them is still Fresh at or past its expiry slot, the refresh MUST apply rule 2 to it before settlement instead of failing on it, and the account MUST classify as refresh work while such a bucket exists, whether or not its certificate is otherwise current. The discovery is bounded by `N` plus the account's bounded claim set (the reference implementation expires one bucket per call and returns before valuation). It MUST NOT expire a bucket before its expiry slot and MUST NOT select a bucket outside those domains. Owner-initiated operations MAY keep failing closed on such a bucket, because one permissionless crank on the same account removes it. Without this rule an account about to receive its first claim in a lapsed domain can be neither refreshed nor liquidated through any permissionless route.

The instruction MUST prove after expiry by independent recomputation from bucket state:
```text
fresh_reserved_backing_num_after = sum_FreshBuckets(fresh_unliened + valid_liened)
valid_liened_backing_num_after   = sum_FreshBuckets(valid_liened)
available_backing_num_after      = recomputed_fresh_unliened + available_insurance_credit
available_backing_num_after <= available_backing_num_before
credit_rate_num_after <= credit_rate_num_before unless positive_claim_bound_num also decreased by an independently valid bounded recomputation
```
A pure expiry transition that increases available backing or credit rate is invalid and MUST revert or recover. A before/after inequality alone is insufficient unless the recomputed aggregate equalities also hold.

Credit rate (upstream c7ae2256, #250). `credit_rate_num` is the rate at which UN-LIENED claim face is credited, so it is the unliened backing over the claim bound that this backing is still owed to:

```text
available_backing_num =
    (fresh_reserved_backing_num - valid_liened_backing_num)
  + (insurance_credit_reserved_num - valid_liened_insurance_num - impaired_liened_insurance_num)

unliened_claim_bound_num =
    max(0, positive_claim_bound_num - valid_liened_backing_num - valid_liened_insurance_num)

if positive_claim_bound_num == 0:                       credit_rate_num = CREDIT_RATE_SCALE
else if available_backing_num == 0:                     credit_rate_num = 0
else if available_backing_num >= unliened_claim_bound_num: credit_rate_num = CREDIT_RATE_SCALE
else: credit_rate_num = floor(available_backing_num * CREDIT_RATE_SCALE / unliened_claim_bound_num)
```

A valid lien locks at least as much face as the backing it pledges and locked face draws no soft credit, so a lien's pledged backing and the same amount of claim bound leave the rate together; leaving lien-covered face in the denominator would count a claim its own lien already covers against the remaining backing a second time. The haircut part of a lien created below the full rate (`face_claim_locked - backing_reserved`) stays in `unliened_claim_bound_num`, and impaired liens are not deducted; both only lower the rate. With `total_backing_num = fresh_reserved_backing_num + insurance_credit_reserved_num - impaired_liened_insurance_num`, every state MUST satisfy: liens plus all soft credit on unliened face fit in `total_backing_num`; `total_backing_num >= positive_claim_bound_num` and `available_backing_num > 0` imply `credit_rate_num == CREDIT_RATE_SCALE`; `credit_rate_num <= min(CREDIT_RATE_SCALE, floor(total_backing_num * CREDIT_RATE_SCALE / positive_claim_bound_num))`. Creating a lien MUST NOT raise `credit_rate_num`. Limit: in a domain that is under-backed when a lien is created, only the lien's backing leaves the denominator (no per-domain liened-face aggregate is stored), so other claimants are credited below the lien-free rate while that lien is outstanding: never an over-credit.

Migration from the pre-#250 rate. Before #250 the stored rate was `available_backing_num` over the whole `positive_claim_bound_num` (liened face included), and percolator-prog's own rate helper still computes it so. A stored `credit_rate_num` equal to that value for the same state MUST still decode; any other value that differs from the rule above MUST be rejected. The pre-#250 value is never above the rule above, so until the domain is next written its unliened face is credited at that lower rate, which never credits more than the backing holds (the `credit_rate_num == CREDIT_RATE_SCALE` implication above is the one invariant such a domain does not yet meet). Every engine write of a domain recomputes `credit_rate_num` by the rule above, so the domain moves to it the first time the engine writes it.

The provider exit gate does not follow the lien-aware rate (upstream 596b3d98). A withdrawal of unliened counterparty backing MUST leave `available_backing_num >= positive_claim_bound_num`: the unliened backing left behind covers the whole claim bound, lien-covered face included. With no lien outstanding this is exactly "the rate stays full". With liens it is stricter (the rate is already full once total backing covers the claims), so a provider's surplus stays in place by the pledged amount until the liens are released. The gate has always had this watermark; the rate change alters how claims are credited, not what a provider may take out.

Insurance may contribute to source credit only through a canonical live insurance-credit reservation recorded in `InsuranceLedger.source_credit_reserved_num[D]`. `SourceCreditState[D].insurance_credit_reserved_num` is a derived view of that canonical ledger entry, not a second writer.

```text
amount_from_bound_num_up(x_num) = ceil(x_num / BOUND_SCALE)

InsuranceCreditReservation[D] {
    insurance_credit_reserved_num       // canonical live reservation, scaled
    valid_liened_insurance_num          // valid liens funded from this reservation
    impaired_liened_insurance_num       // impaired liens still encumbering this reservation
    consumed_insurance_num              // cumulative audit, no longer live
    source_credit_epoch
}
```

Granting or increasing `insurance_credit_reserved_num[D]` MUST atomically reserve from the domain's unspent current insurance capacity. Source-credit insurance reservations MUST NOT be drawn from global protocol first-loss capacity unless the reservation is explicitly recorded in a separate global reservation field and included in the same live-encumbrance invariant. The same insurance atom cannot simultaneously be:
- a source-credit insurance reservation;
- staged residual insurance;
- spent residual insurance;
- available global protocol first-loss budget; or
- available domain insurance budget.

`insurance_ledger.total_available` is current unspent insurance capital in the vault. Cumulative spent insurance is reflected by a lower `I`/`total_available`; it MUST NOT also be counted as a live encumbrance.

Live insurance encumbrance:

```text
live_source_credit_insurance =
    sum_D amount_from_bound_num_up(source_credit_reserved_num[D])

live_domain_staged =
    sum_D staged_domain_insurance_debits[D]

live_global_staged =
    global_protocol_staged_debits

live_source_credit_insurance + live_domain_staged + live_global_staged
    <= insurance_ledger.total_available
```

Per-domain cap:

```text
domain_spent[D]
  + staged_domain_insurance_debits[D]
  + amount_from_bound_num_up(source_credit_reserved_num[D])
  <= domain_budget[D]
```

Insurance-backed lien lifecycle arithmetic mirrors counterparty-backed lien arithmetic. All amounts below are scaled insurance reservation numerators.

```text
create_lien_from_insurance(reservation, amount):
    require reservation.insurance_credit_reserved_num
        >= reservation.valid_liened_insurance_num
         + reservation.impaired_liened_insurance_num
         + amount
    reservation.valid_liened_insurance_num += amount
    SourceCreditState.valid_liened_insurance_num += amount
    // insurance_credit_reserved_num unchanged; available insurance credit decreases by amount

consume_lien_from_insurance(reservation, amount):
    require reservation.valid_liened_insurance_num >= amount
    spend_atoms = amount_from_bound_num_up(amount)

    reservation.valid_liened_insurance_num -= amount
    reservation.insurance_credit_reserved_num -= amount
    reservation.consumed_insurance_num += amount

    InsuranceLedger.source_credit_reserved_num[D] -= amount
    SourceCreditState.valid_liened_insurance_num -= amount
    // SourceCreditState.insurance_credit_reserved_num view decreases with the canonical ledger

    InsuranceLedger.domain_spent[D] += spend_atoms
    InsuranceLedger.total_available -= spend_atoms
    I -= spend_atoms
    if the consume instruction pays external quote tokens:
        V -= spend_atoms
        record external_insurance_payout in the TokenValueFlowProof
    else:
        record exactly one internal quote-value credit in the TokenValueFlowProof and close/payout state:
            - CloseProgressLedger.insurance_spent for residual cure; or
            - staged_domain_insurance_debit for staged close insurance; or
            - ResolvedPayoutLedger.paid_effective for resolved/recovery payout.
        The same consume MUST NOT increment consumed_counterparty_credit_lien_backing,
        support_consumed, or any generic source-credit-support term.

    reduce or finalize the locked source-domain claim in the same atomic step
    require all senior and quote-value and reservation-conservation invariants hold after the debit

release_lien_from_insurance(reservation, amount):
    require reservation.valid_liened_insurance_num >= amount
    reservation.valid_liened_insurance_num -= amount
    SourceCreditState.valid_liened_insurance_num -= amount
    // insurance_credit_reserved_num unchanged; available insurance credit increases by amount

impair_lien_from_insurance(reservation, amount):
    require reservation.valid_liened_insurance_num >= amount
    reservation.valid_liened_insurance_num -= amount
    reservation.impaired_liened_insurance_num += amount
    SourceCreditState.valid_liened_insurance_num -= amount
    SourceCreditState.impaired_liened_insurance_num += amount
    // insurance_credit_reserved_num unchanged; impaired amount remains encumbered and unavailable

recover_or_reconcile_impaired_insurance_lien(reservation, amount, outcome):
    require reservation.impaired_liened_insurance_num >= amount
    if outcome == Released:
        reservation.impaired_liened_insurance_num -= amount
        reservation.insurance_credit_reserved_num -= amount
        InsuranceLedger.source_credit_reserved_num[D] -= amount
        SourceCreditState.impaired_liened_insurance_num -= amount
    if outcome == Consumed:
        reservation.impaired_liened_insurance_num -= amount
        reservation.insurance_credit_reserved_num -= amount
        InsuranceLedger.source_credit_reserved_num[D] -= amount
        SourceCreditState.impaired_liened_insurance_num -= amount
        spend_atoms = amount_from_bound_num_up(amount)
        InsuranceLedger.domain_spent[D] += spend_atoms
        InsuranceLedger.total_available -= spend_atoms
        I -= spend_atoms
        if the recovery/settlement transfer pays external quote tokens:
            V -= spend_atoms
            record external_insurance_payout in the TokenValueFlowProof
        else:
            record exactly one internal recovery/close quote-value credit in the TokenValueFlowProof
        preserve senior and quote-value and reservation-conservation invariants
```

At all times:

```text
insurance_credit_reserved_num
    >= valid_liened_insurance_num + impaired_liened_insurance_num

InsuranceLedger.source_credit_reserved_num[D]
    == InsuranceCreditReservation[D].insurance_credit_reserved_num
    == SourceCreditState[D].insurance_credit_reserved_num
```

`impaired_liened_insurance_num` is a live encumbrance and MUST be subtracted from available insurance credit. It is unavailable for new liens until explicitly released or consumed by recovery. A transition that moves an insurance-backed lien between valid, impaired, consumed, and released states MUST independently recompute:

```text
available_insurance_credit_num =
    insurance_credit_reserved_num
  - valid_liened_insurance_num
  - impaired_liened_insurance_num
```

and MUST NOT increase available insurance credit or credit rate unless the transition is a genuine release or a new insurance reservation is added.

`SourceCreditLien` records the backing source:

```text
SourceCreditLien {
    account_id
    source_domain
    face_claim_locked
    effective_credit_reserved
    backing_reserved
    backing_source in {CounterpartyBucket, InsuranceReservation}
    backing_bucket_id optional
    insurance_reservation_id optional
    credit_rate_num_at_creation
    credit_epoch
    status in {Valid, Impaired, Consumed, Released}
    purpose in {Risk, Withdrawal, Conversion, Fee, ResidualCure, Payout}
}
```

Creating a lien atomically:
1. verifies the account has un-liened positive claim face in that source domain;
2. computes required face and backing;
3. requires `credit_rate_num > 0`;
4. requires `required_backing <= available_backing_num`;
5. locks face claim so it cannot be reused for soft credit, another lien, or another instance;
6. chooses a deterministic backing source:
   - if `CounterpartyBucket`, call `create_lien_from_counterparty_backing` and record `backing_bucket_id`;
   - if `InsuranceReservation`, call `create_lien_from_insurance` and record `insurance_reservation_id`;
7. records credit epoch and purpose.

For effective credit `E` measured in quote atoms:

```text
required_face_num = ceil(E * BOUND_SCALE * CREDIT_RATE_SCALE / credit_rate_num)
required_backing_num = E * BOUND_SCALE
```

A lien can be released only by reversing the dependent risk, consuming it into settlement, or recovery reconciliation. If a counterparty backing bucket expires or insurance backing becomes impaired, the lien becomes `Impaired`. Insurance backing has no time-expiry bucket; it becomes impaired only by deterministic events: source-domain Recovery, market-group Recovery, insurance-reservation invariant failure, domain/global insurance cap exhaustion affecting the reservation, or governance-declared insurance impairment routed through recovery. Recovery MUST call `impair_lien_from_insurance` or `recover_or_reconcile_impaired_insurance_lien` for affected insurance-backed liens before any favorable action can use that source domain. An impaired lien cannot support new risk or payout and adds an impaired-lien penalty to the owning account until it deleverages, liquidates, ADLs, refreshes with new backing, or recovers.

Locked face claim MUST be excluded from soft maintenance credit and from any further lien calculation. This prevents the same positive PnL from being counted once as soft equity and again as liened equity.

Close/support classification for source-credit liens:

```text
if backing_source == CounterpartyBucket and purpose == ResidualCure:
    consumed scaled backing amount is converted to cure_atoms = amount / BOUND_SCALE
    cure_atoms is recorded as consumed_counterparty_credit_lien_backing
    and MUST NOT be recorded as insurance_spent.

if backing_source == InsuranceReservation and purpose == ResidualCure:
    consumed value is recorded as insurance_spent
    and MUST NOT be recorded as consumed_counterparty_credit_lien_backing,
    support_consumed, or generic source-credit support.

if backing_source == InsuranceReservation and purpose in {Withdrawal, Conversion, Fee, Payout}:
    consumed value is recorded as external insurance-backed payout/spend
    with the matching V/I/insurance-ledger debit.
```

Every consumed lien MUST be classified by `backing_source` before it mutates any close ledger. A lien consumption that would increment two residual-cure categories, or none, is an invariant failure and MUST revert or route to recovery.

Insurance-backed lien impairment triggers:
- source domain enters `Recovery` or `DrainOnly` with the reservation not proven usable;
- the insurance reservation is invalidated, suspended, or no longer within domain/global caps;
- market group enters `Recovery` and the reservation is not explicitly preserved;
- recovery marks the backing unavailable.

Insurance does not expire by time unless an explicit configured expiry policy exists. If such a policy exists, expiry MUST call `impair_lien_from_insurance` or release/consume the lien in the same bounded step.

### 2.4 Soft maintenance credit

Maintenance may use soft source credit without reserving a lien:

```text
soft_leg_credit =
    floor(leg_local_positive_value * credit_rate_num[source_domain]
          / CREDIT_RATE_SCALE)
```

Soft credit is recomputed on every full refresh and every favorable action. It creates no payout right and no durable support. If the source rate falls, health falls immediately.

Trade approval that increases risk MUST create liens for any positive credit beyond no-positive-credit equity. Purely risk-reducing trades may use soft credit only for validation.

-------------------------------------------------------------------------------
3. Asset lifecycle
-------------------------------------------------------------------------------

Asset slots are bounded by `N`:

```text
Disabled -> PendingActivation -> Active -> DrainOnly -> Retired
                                      \-> Recovery -> Retired
```

Activation requires:
- slot Disabled or Retired;
- no remaining OI, weights, B, K/F, claims, backing, liens, pending barriers, pending obligations, close ledgers, or stale accounts in the slot;
- oracle, price, funding, B-headroom, claim-bound, backing, close-progress, and portfolio-envelope proofs pass for the whole instance;
- support weight exactly `FULL_SUPPORT_WEIGHT`;
- activation cooldown satisfied;
- `config_hash`, `risk_epoch`, and `asset_set_epoch` incremented;
- certificates fail closed unless their schema explicitly excludes the new asset.

DrainOnly blocks risk increase and new attaches. Retired requires zero OI, zero stored positions, no pending barriers, no obligations, no liens, all close ledgers finalized/canceled, and all prior-epoch stale accounts settled/migrated/recovered. A `ResetPending` side cannot reset again until all prior-epoch stale accounts are settled, migrated, or recovered.
Successful side-reset finalization clears that side's prior-epoch K/F/B settlement baselines after
proving there are no remaining stored or stale legs, pending obligations, or domain barriers that
can reference them. These inert historical baselines cannot block an otherwise empty asset from
entering DrainOnly or Retired.

-------------------------------------------------------------------------------
4. State
-------------------------------------------------------------------------------

```text
MarketGroup {
    instance_id
    V, I, C_tot
    materialized_portfolio_count_unbounded_counter

    risk_epoch
    oracle_epoch
    funding_epoch
    asset_set_epoch
    current_slot

    assets[0..N)
    source_credit_ledger[(asset, side)]
    source_credit_liens
    domain_locks[(asset, side)]
    insurance_ledger
    close_progress_ledger
    pending_domain_loss_barriers[(asset, side)]
    pending_obligation_aggregates[(barrier_id)]
    pending_obligation_ledger
    resolved_payout_ledger optional
    global_stale_penalty_params
    mode in {Live, Resolved, Recovery}
}
```


```text
InsuranceLedger {
    total_available                         // current unspent insurance capital in the vault
    domain_budget[(asset, side)]            // per-domain cap
    domain_spent[(asset, side)]             // cumulative spent for cap/audit only
    domain_global_cap[(asset, side)]
    domain_global_spent[(asset, side)]      // cumulative global first-loss spend by domain
    staged_domain_insurance_debits[(asset, side)]
    global_protocol_budget
    global_protocol_spent                   // cumulative spent for cap/audit only
    global_protocol_staged_debits
    source_credit_reserved_num[(asset, side)]   // canonical live source-credit insurance reservation
}
```

Insurance-credit invariants:

```text
live_source_credit_insurance =
    sum_D amount_from_bound_num_up(source_credit_reserved_num[D])

live_domain_staged =
    sum_D staged_domain_insurance_debits[D]

live_source_credit_insurance + live_domain_staged + global_protocol_staged_debits
    <= total_available

for every D:
    domain_spent[D]
  + staged_domain_insurance_debits[D]
  + amount_from_bound_num_up(source_credit_reserved_num[D])
  <= domain_budget[D]

global_protocol_spent + global_protocol_staged_debits
    <= global_protocol_budget
```

`InsuranceLedger.source_credit_reserved_num[D]` is canonical. `SourceCreditState[D].insurance_credit_reserved_num` MUST be read as a derived view or updated only by the same helper that mutates the insurance ledger. A desynchronized duplicate value is an invariant failure.


```text
Asset {
    lifecycle
    raw_oracle_target_price
    effective_price
    fund_px_last
    slot_last

    A_long, A_short
    K_long, K_short
    F_long_num, F_short_num

    B_long_num, B_short_num
    B_epoch_start_long_num, B_epoch_start_short_num
    K_epoch_start_long, K_epoch_start_short
    F_epoch_start_long_num, F_epoch_start_short_num
    A_epoch_start_long, A_epoch_start_short

    OI_eff_long, OI_eff_short
    raw_basis_sum_long, raw_basis_sum_short
    stored_pos_count_long, stored_pos_count_short
    stale_account_count_long, stale_account_count_short

    loss_weight_sum_long, loss_weight_sum_short
    social_loss_remainder_long_num, social_loss_remainder_short_num
    social_loss_dust_long_num, social_loss_dust_short_num
    explicit_unallocated_loss_long, explicit_unallocated_loss_short

    support_weight = FULL_SUPPORT_WEIGHT when Active
    recovery_reference_price
    fallback_recovery_price
    recovery_fallback_deviation_bps
    epoch_long, epoch_short
    mode_long, mode_short in {Normal, DrainOnly, ResetPending}
}
```

```text
PortfolioAccount {
    owner
    instance_id
    market_group_id
    config_hash_at_open

    C_i
    PNL_i
    R_i                         // live released positive PnL face
    fee_credits_i <= 0 and != i128::MIN

    active_bitmap
    legs[0..N)
    account_claim_bound_contributions
    source_credit_lien_keys[0..bounded]

    health_cert
    stale_state
    positive_credit_lock
    rebalance_lock
    liquidation_lock
    cancel_deposit_escrow
    portfolio_close_state optional
}
```

Each account has at most one canonical signed net leg per asset. Same-asset opposite exposure MUST net into that leg.

-------------------------------------------------------------------------------
5. Global invariants
-------------------------------------------------------------------------------

```text
C_tot <= V <= MAX_VAULT_TVL
I <= V
V >= C_tot + I
0 <= neg_pnl_account_count <= materialized_account_count <= cfg_account_index_capacity <= MAX_MATERIALIZED_ACCOUNTS
0 <= rr_cursor_position < cfg_account_index_capacity
slot_last <= current_slot
F_long_num and F_short_num fit i128
if Live: PNL_matured_pos_tot <= PNL_pos_tot <= MAX_PNL_POS_TOT_LIVE and resolved fields are zero
if Resolved: resolved_price > 0, resolved_live_price > 0, PNL_matured_pos_tot <= PNL_pos_tot
if snapshot not ready: resolved_payout_h_num = resolved_payout_h_den = 0
if snapshot ready: resolved_payout_h_num <= resolved_payout_h_den
```

### 2.3 Account materialization and freeing

Every external index MUST satisfy `i < cfg_account_index_capacity`. Missing/materialized status MUST come from authenticated engine state; omitted account data is not proof of missingness.

Only `deposit(i, amount > 0, now_slot)` may materialize a missing account. `materialize_account(i, materialize_slot)` initializes all fields to zero/canonical defaults, sets `last_fee_slot_i = materialize_slot`, and increments `materialized_account_count`.

`free_empty_account_slot(i)` is the only canonical free path. Preconditions:

```text
account materialized
C_i = 0, PNL_i = 0, R_i = 0
both buckets absent
basis_pos_q_i = 0
fee_credits_i <= 0
```

Effects: forgive fee debt by setting `fee_credits_i = 0`, reset local fields to canonical zero-position defaults, clear reserves and wrapper annotations, set `last_fee_slot_i = 0`, mark the slot missing/reusable in authenticated state, and decrement `materialized_account_count`. `neg_pnl_account_count` is unchanged.

### 2.4 Side reset lifecycle

For every materialized account with nonzero basis on side `s`, exactly one holds:

```text
epoch_snap_i == epoch_s
or mode_s == ResetPending and epoch_snap_i + 1 == epoch_s
```

`begin_full_drain_reset(side)` requires `OI_eff_side == 0` and then snapshots `K_side`/`F_side_num` to epoch-start fields, zeros live `K_side`/`F_side_num`, increments `epoch_side`, sets `A_side = ADL_ONE`, sets `stale_account_count_side = stored_pos_count_side`, clears phantom dust for that side, and enters `ResetPending`.

Each leg's `effective_pos_q` is rounded up while `A_side` is rounded down, so
the effective quantities of one side's legs can sum to more than `OI_eff_side`.
A dead-leg exit (Recovery forfeit or resolved close) therefore removes
`min(abs(effective_pos_q), OI_eff_side)`, the leg's remaining share of the
aggregate, and MUST NOT fail because the side carries less. Once `OI_eff_side`
is zero, a side without pending obligations resets and its remaining legs
detach as prior-reset obligations. A side that still carries pending
obligations cannot reset (§9); its remaining current-epoch legs then detach, or
convert to pending obligations, with a zero effective-OI change. Their loss
weight is removed or retained exactly as for any other leg. No other
transition may clear or retain a current-epoch nonzero-basis leg without
removing at least one effective-OI atom.

When a side reset or leg clear combines two valid sub-atom social-loss carries,
the sum is normalized modulo `SOCIAL_LOSS_DEN`. Crossing the denominator adds
one to the side-local `explicit_unallocated_loss` audit counter; that counter
saturates and never creates payout capacity. Remainder, dust, and explicit-loss
audit fields remain durable while the asset has any live economic obligation.
An otherwise empty asset may clear only those inert fields inside the single
retirement transition so historical rounding cannot permanently block terminal
progress; callers do not need a preparatory cleanup transition.
After every source claim, provider receivable, backing amount, lien, and insurance
reservation is zero, cumulative `spent_backing_num` is likewise audit-only and is
cleared atomically with retirement. A nonzero provider receivable or consumed backing
remains a hard retirement blocker.
After every position, effective-OI atom, pending obligation, and social-loss weight is
also zero, historical K/F indices and their prior-epoch baselines have no remaining
claimant and are audit-only. Retirement clears them atomically. Restart performs the
same terminal normalization, including spent-only domain budgets and source/social
audit, before assigning the fresh market generation; any live obligation or nonzero
remaining insurance budget rejects the complete restart transition.

`finalize_side_reset(side)` requires `ResetPending`, zero OI, zero stale count, and zero stored position count, then sets mode to `Normal`.

Before any OI-increasing operation rejects on `ResetPending`, it MUST call `maybe_finalize_ready_reset_sides_before_oi_increase`.

---

## 3. Claims, haircuts, and equity

Let:

```text
Residual = V - (C_tot + I + E + F)   // SATURATING: floors at 0, it does not error
                                     // E = backing_provider_earnings_total
                                     // F = source_fresh_backing_total (BOUND_SCALE-normalised)
PosPNL_i = max(PNL_i, 0)
ReleasedPos_i = PosPNL_i - R_i on Live
ReleasedPos_i = PosPNL_i on Resolved
PendingWarmupTot = PNL_pos_tot - PNL_matured_pos_tot = sum R_i on Live
```

`E` and `F` are senior and MUST be excluded from `Residual`. The subtraction
and every addition inside it saturate (`saturating_sub` / `saturating_add` in `residual()`), so a
senior stack exceeding `V` yields `Residual = 0` silently rather than a checked error — the floor is
what guarantees nonnegativity, not an invariant that would otherwise be caught. `E` is utilization
fees already owed to backing providers; `F` is backing earmarked to a specific
source-backed claim, withdrawable by its provider whenever the domain is fully
backed. Counting either in the junior pool promises the same vault atoms to two
parties, and whichever moves second is robbed or stranded.

Junior claims are paid by one of two disjoint routes:

- an account **with** source claims is paid from that claim's backing, limited by
  the backing rather than by `Residual`;
- an account **without** source claims is paid from `Residual`, pro-rata via `h`.

In Live mode the second route pays nothing: `convert_released_pnl_to_capital` converts released
profit of an account without source claims only after resolution (Live conversion is 0 and the call
is refused, `src/v16.rs` `convert_released_pnl_to_capital_core_not_atomic`). See §11, departure K3.

The exclusion of `F` from `Residual` is what makes those two routes disjoint: an
atom earmarked to a backed claim is not also offered to unsecured claimants. A
reader who applies `h` to a source-backed claim, or who computes `Residual`
without `E` and `F`, will derive a haircut the engine does not apply.

Canonical haircut pairs:

```text
if PNL_matured_pos_tot == 0: h = (1, 1)
else h = (min(Residual, PNL_matured_pos_tot), PNL_matured_pos_tot)

if PNL_pos_tot == 0: g = (1, 1)
else g = (min(Residual, PNL_pos_tot), PNL_pos_tot)
```

Then:

```text
PNL_eff_matured_i = floor(ReleasedPos_i * h.num / h.den)
PNL_eff_trade_i   = floor(PosPNL_i     * g.num / g.den)
```

Equity lanes, all exact wide signed:

```text
Eq_withdraw_raw_i = C_i + min(PNL_i,0) + PNL_eff_matured_i - FeeDebt_i
Eq_trade_raw_i    = C_i + min(PNL_i,0) + PNL_eff_trade_i   - FeeDebt_i
Eq_maint_raw_i    = C_i + PNL_i                            - FeeDebt_i
Eq_net_i          = max(0, Eq_maint_raw_i)
```

Candidate trade approval MUST neutralize that trade’s own positive slippage:

```text
TradeGain_i_candidate = max(candidate_trade_pnl_i, 0)
PNL_trade_open_i      = PNL_i - TradeGain_i_candidate
PosPNL_trade_open_i   = max(PNL_trade_open_i, 0)
PNL_pos_tot_trade_open_i = PNL_pos_tot - PosPNL_i + PosPNL_trade_open_i
compute g_open from PNL_pos_tot_trade_open_i and Residual
Eq_trade_open_raw_i = C_i + min(PNL_trade_open_i,0) + floor(PosPNL_trade_open_i*g_open.num/g_open.den) - FeeDebt_i
```

`Eq_trade_open_raw_i` is the only compliant risk-increasing trade approval metric.

---

## 4. Reserve, PnL, fee, and insurance helpers

### 4.1 Capital and position setters

`set_capital(i, new_C)` updates `C_tot` by the exact signed delta, then writes `C_i`.

`set_position_basis_q(i, new_basis)` updates long/short stored position counts exactly once according to old/new sign flags, enforcing `cfg_max_active_positions_per_side` on any increment, then writes `basis_pos_q_i`. All position-zeroing settlement branches MUST use this helper or an exactly equivalent path.

### 4.2 Reserve bucket operations

`promote_pending_to_scheduled(i)` does nothing if scheduled exists or pending absent. Otherwise it creates a scheduled bucket from pending with `sched_start_slot = current_slot`, `sched_anchor_q = sched_remaining_q = pending_remaining_q`, `sched_horizon = pending_horizon`, `sched_release_q = 0`, and clears pending. It MUST NOT change `R_i`.

`append_new_reserve(i, reserve_add, admitted_h_eff)` requires positive amount and positive horizon. If no scheduled bucket exists but pending exists, first promote pending. Then:

1. if scheduled absent, create scheduled at `current_slot`;
2. else if pending absent and `sched_start_slot == current_slot`, `sched_horizon == admitted_h_eff`, and `sched_release_q == 0`, merge into scheduled;
3. else if pending absent, create pending;
4. else merge into pending and set `pending_horizon = max(pending_horizon, admitted_h_eff)`.

Finally increase `R_i` by `reserve_add`.

`apply_reserve_loss_newest_first(i, reserve_loss)` consumes pending before scheduled, decrements `R_i`, and clears empty buckets.

`advance_profit_warmup(i)` promotes pending if needed, computes:

```text
elapsed = current_slot - sched_start_slot
effective_elapsed = min(elapsed, sched_horizon)
sched_total = floor(sched_anchor_q * effective_elapsed / sched_horizon)
sched_increment = sched_total - sched_release_q
release = min(sched_remaining_q, sched_increment)
```

It releases `release` to `PNL_matured_pos_tot`. If the scheduled bucket empties, it is cleared completely including `sched_release_q = 0`, and pending is promoted if present. A non-empty bucket MUST NOT persist with an over-advanced release cursor.

### 4.3 Admission

`admit_fresh_reserve_h_lock(i, fresh_positive_pnl_i, ctx, admit_h_min, admit_h_max) -> admitted_h_eff` requires a live materialized account and valid admission pair. Let:

```text
Residual_now = V - (C_tot + I + E + F)   // same four senior terms as §3
matured_plus_fresh = PNL_matured_pos_tot + fresh_positive_pnl_i
threshold_opt = ctx.admit_h_max_consumption_threshold_bps_opt_shared
```

Law:

1. if `i` is in `ctx.h_max_sticky_accounts`, return `admit_h_max`;
2. if `threshold_opt = Some(threshold_bps)`, compute `threshold_e9 = threshold_bps * PRICE_MOVE_CONSUMPTION_SCALE`; if `price_move_consumed_bps_e9_this_generation >= threshold_e9`, choose `admit_h_max`;
3. otherwise choose `admit_h_min` iff `matured_plus_fresh <= Residual_now`, else `admit_h_max`;
4. if `admit_h_max` was chosen, insert `i` into the sticky set.

`None` disables the stress gate. `Some(0)` is invalid. The engine enforces only the supplied policy; public-wrapper nonzero-warmup requirements are wrapper obligations.

`admit_outstanding_reserve_on_touch(i, ctx)` accelerates all outstanding reserve only when all hold:

```text
reserve_total > 0
ctx.admit_h_min_shared == 0
stress threshold is absent or inactive
PNL_matured_pos_tot + reserve_total <= Residual_now
```

If so it moves the entire reserve into `PNL_matured_pos_tot`, clears both buckets, and sets `R_i = 0`. Otherwise it leaves reserve unchanged. It never extends or resets a horizon.

### 4.4 PnL mutation

Every persistent `PNL_i` mutation after materialization MUST use `set_pnl`, except `consume_released_pnl`.

`set_pnl(i, new_PNL, reserve_mode[, ctx])` where reserve mode is:

```text
UseAdmissionPair(admit_h_min, admit_h_max)
ImmediateReleaseResolvedOnly
NoPositiveIncreaseAllowed
```

It updates `PNL_pos_tot`, `PNL_matured_pos_tot`, `R_i`, reserve buckets, and `neg_pnl_account_count` atomically.

For positive increases:

- `NoPositiveIncreaseAllowed` fails;
- `ImmediateReleaseResolvedOnly` requires `Resolved`, increases `PNL_matured_pos_tot`, and does not reserve;
- `UseAdmissionPair` requires `Live`, obtains `admitted_h_eff`, immediately matures iff `admitted_h_eff == 0`, otherwise appends reserve.

For non-increases it consumes reserve loss newest-first, then matured loss, updates aggregates and sign count, and requires no reserve remains when live positive PnL becomes zero.

`consume_released_pnl(i, x)` requires live `0 < x <= ReleasedPos_i`, decreases `PNL_i`, `PNL_pos_tot`, and `PNL_matured_pos_tot` by `x`, and leaves reserve unchanged.

### 4.5 Fees

Trading fee:

```text
fee = 0 if cfg_trading_fee_bps == 0 or trade_notional == 0
else ceil(trade_notional * cfg_trading_fee_bps / 10_000)
```

Liquidation fee for `q_close_q`:

```text
if q_close_q == 0: liq_fee = 0
else:
  closed_notional = floor(q_close_q * oracle_price / POS_SCALE)
  liq_fee_raw = ceil(closed_notional * cfg_liquidation_fee_bps / 10_000)
  liq_fee = min(max(liq_fee_raw, cfg_min_liquidation_abs), cfg_liquidation_fee_cap)
```

`charge_fee_to_insurance(i, fee_abs)` requires `fee_abs <= MAX_PROTOCOL_FEE_ABS`. It computes collectible headroom from capital plus fee-credit headroom, pays as much as possible from `C_i` into `I`, records any collectible shortfall as negative `fee_credits_i`, and drops the uncollectible tail. It MUST NOT mutate PnL, reserves, positive-PnL aggregates, or K/F indices.

`sync_account_fee_to_slot(i, anchor, rate)` charges recurring wrapper-owned fees exactly once over `[last_fee_slot_i, anchor]`, caps `rate * dt` at `MAX_PROTOCOL_FEE_ABS` without failing on raw-product overflow, routes the capped amount through `charge_fee_to_insurance`, and advances `last_fee_slot_i = anchor`. Live anchors must be `<= current_slot`; resolved anchors must be `<= resolved_slot`.

`fee_debt_sweep(i)` pays fee debt from available `C_i` into `I`. This preserves `Residual` because it is a pure `C -> I` reclassification.

### 4.6 Insurance loss

`use_insurance_buffer(loss_abs)` MUST spend exactly `pay = min(loss_abs, I)`, set `I -= pay`, and return `loss_abs - pay`. It MUST NOT drain the full insurance fund when the loss is smaller.

`record_uninsured_protocol_loss(loss_abs)` may record telemetry but MUST NOT inflate `D`, `C_tot`, `PNL_pos_tot`, `PNL_matured_pos_tot`, `V`, or `I`. The loss remains represented by junior haircuts.

`absorb_protocol_loss(loss_abs)` calls `use_insurance_buffer` and records only the returned nonzero remainder.

---

## 5. A/K/F, accrual, ADL, and resets

### 5.1 Effective position

For account `i` with nonzero basis on side `s`:

```text
if epoch_snap_i != epoch_s: effective_pos_q(i) = 0
else effective_abs_pos_q = ceil(abs(basis_pos_q_i) * A_s / a_basis_i)
effective_pos_q = sign(basis_pos_q_i) * effective_abs_pos_q
```

The effective quantity rounds UP, not down. `kernel_adl_effective_quantity_ceil` computes it with
`mul_div_ceil_u128_or_wide` — the function is named for the rounding it performs. Rounding down would
understate the quantity an ADL'd leg still economically carries, and every consumer of it (health,
OI aggregation, liquidation sizing, full-close detection) would then size against a position smaller
than the one that exists. Up is the conservative direction here.

```text
```

The exact bilateral trade OI after-values are:

```text
OI_long_after  = OI_eff_long  - old_long_a  - old_long_b  + new_long_a  + new_long_b
OI_short_after = OI_eff_short - old_short_a - old_short_b + new_short_a + new_short_b
```

They MUST be used for both gating and writeback.

### 5.1a Side A index

(Ported from upstream c030aa40, percolator-prog#449.)

A position opens or grows only while `A_long == A_short == ADL_ONE`, so every
stored leg has `a_basis == ADL_ONE` and a side's exact exposure is
`raw_basis_sum_side * A_side / ADL_ONE`, where `raw_basis_sum_side` is the sum of
`abs(basis_pos_q)` over the side's current-epoch legs. `A_side` is not an
independent state variable: every transition that changes `OI_eff_side` or
`raw_basis_sum_side` MUST then set

```text
A_side = ADL_ONE                                                   if OI_eff_side == raw_basis_sum_side > 0
A_side = max(1, floor(ADL_ONE * OI_eff_side / raw_basis_sum_side))   if raw_basis_sum_side > OI_eff_side
A_side unchanged                                                   if raw_basis_sum_side == 0
```

and MUST fail if `OI_eff_side > raw_basis_sum_side > 0`. A side left with
effective OI at `A_side < MIN_A_SIDE` becomes DrainOnly. A side with no
current-epoch basis keeps its index, so a haircut side still shows
`A_side != ADL_ONE` until it resets. The index MUST NOT be obtained by scaling
its previous value: the rounding of each scaling would accumulate.

For a side with `R = raw_basis_sum_side <= MAX_OI_SIDE_Q` and
`OI = OI_eff_side > 0` this gives, after every transition and whatever the
history:

```text
OI - R / ADL_ONE < R * A_side / ADL_ONE <= OI          exact exposure; R / ADL_ONE <= 1/10 raw unit
OI <= sum(abs(effective_pos_q)) < OI + legs            legs = current-epoch legs with basis
abs(effective_pos_q) <= OI for every leg, with equality for a side's only leg
A_side >= 10
```

A same-side reduction of a leg from effective quantity `e` to `e'`
(`1 <= e' < e`) removes `d = e - e'` from `OI_eff_side`. With `r` the leg's raw
basis, `S = R - r` the other legs' raw basis and `OI' = OI - d`, the leg keeps

```text
c1 = r - ceil(d * R / OI)
c2 = floor(e' * S / (OI' - e'))   if OI' > e', else r
r' = max(min(c1, c2), OI' - S, 1)
```

then `raw_basis_sum_side = S + r'` and `A_side` is re-derived. `r'` is the largest
raw basis for which the reducing leg's share of the side (`raw * OI / R`) falls by
at least `d` and its new share is at most `e'`, but not less than the side needs to
carry `OI'` at `A_side <= ADL_ONE`, and not less than one unit; `r' = e'` at
`A_side == ADL_ONE`. The rounding of a reduction is taken from the reducing leg,
whose effective quantity afterwards is at most `e'` and can be lower by rounding.
A full close, or a conversion to a pending obligation, removes the leg's
`abs(effective_pos_q)` from the side's effective OI (this fork clamps it to
`OI_eff_side` only for a side's last stored leg, GH#290) and the leg's whole raw
basis from `raw_basis_sum_side`. `begin_full_drain_reset` zeroes
`raw_basis_sum_side` and sets `A_side = ADL_ONE`.

Upstream bounds `R` through a trade side-OI cap; this fork checks
`MAX_OI_SIDE_Q` only in the audit scan, so the bounds above assume it.
A side whose raw basis exceeds `ADL_ONE * OI_eff_side` is held at `A_side = 1`.

Because `A_side` is re-derived on same-side transitions, a leg's
`effective_pos_q` can change by one unit through another leg's reduction or
close. A haircut side whose effective OI again equals its raw basis is at
`A_side == ADL_ONE` without a reset and accepts new positions. Whenever a
transition changes `A_side`, in either direction, while the side holds raw basis
beyond the leg that changed, `risk_epoch` MUST advance in the same transition: a
higher `A_side` can raise other legs' effective quantities by a unit, and a lower
one leaves an earlier certificate conservative on the requirement but no longer a
description of the account. Every bankrupt-residual chunk that raises a side's `B`
index MUST also advance `risk_epoch`, because every holder of that side then carries
an unsettled loss its certificate does not show (sync 1ec11db F2, percolator#412;
upstream re-validates each leg against the market instead, `verifyLegFreshAgainstMkt`).
Upstream d5d3ee75 keeps that re-validation, and its single-leg wind-down close (`Op 13`,
`closeSingleLegSide`) re-derives A with `deriveAdlU64`. The single-leg Recovery close
(§11 K3'', `close_recovery_leg_at_mark_not_atomic`) changes `A_side` the same way; it goes through
`sync_side_adl_index` (clear or retain) and advances `risk_epoch` under this rule.
The incremental certificate after a single fill
MUST be computed from the leg's `effective_pos_q` as stored after the fill.

### 5.2 Settlement of side effects

Live touch settlement:

1. if basis is zero, return;
2. require `a_basis_i > 0` and compute `den = a_basis_i * POS_SCALE` exactly;
3. if current epoch, compute effective quantity and `pnl_delta` with `wide_signed_mul_div_floor_from_kf_pair(abs_basis, k_snap, K_s, f_snap, F_s_num, den)`;
4. apply `set_pnl(..., UseAdmissionPair(ctx...))`;
5. if effective quantity floors to zero, increment the side phantom-dust bound by exactly one q-unit, clear basis through `set_position_basis_q(i,0)`, and reset snapshots; otherwise update snapshots.

Epoch-mismatch settlement requires `mode_s == ResetPending`, `epoch_snap_i + 1 == epoch_s`, and positive stale count. It settles against `K_epoch_start_s` / `F_epoch_start_s_num`, applies PnL through admission, clears basis through `set_position_basis_q(i,0)`, decrements stale count, and resets snapshots.

Resolved settlement first calls `prepare_account_for_resolved_touch`, then settles stale one-epoch-lag basis against:

```text
k_terminal_s_exact = K_epoch_start_s + resolved_k_terminal_delta_s
f_terminal_s_exact = F_epoch_start_s_num
```

using `ImmediateReleaseResolvedOnly`, then clears basis through `set_position_basis_q` and decrements stale count.

### 5.3 Accrual

`accrue_market_to(now_slot, oracle_price, funding_rate_e9_per_slot)` requires live mode, trusted `now_slot >= slot_last`, valid oracle price, and funding-rate magnitude within config.

Let:

```text
dt = now_slot - slot_last
funding_active = funding_rate != 0 && OI_eff_long != 0 && OI_eff_short != 0 && fund_px_last > 0
price_move_active = P_last > 0 && oracle_price != P_last && (OI_eff_long != 0 || OI_eff_short != 0)
```

If either active branch is true, require `dt <= cfg_max_accrual_dt_slots`.

If `price_move_active`, before mutating any K/F/price/slot/consumption state, require exactly:

```text
abs(oracle_price - P_last) * 10_000 <= cfg_max_price_move_bps_per_slot * dt * P_last
```

Same-leg reversal netting (Live). Before the support-and-burn rule above, a
newly observed negative K/F delta on a leg whose loss books into domain
`L = (asset, side)` MUST first cancel, one for one, the account's unliened
positive face in the twin domain `T = (asset, opposite(side))` -- the unrealized
gain of that same leg, which was never paid out. The netted amount is
`n = min(loss, positive face, unliened T claim)`; the account's T claim, T's
claim bound and `PNL` all fall by exactly `n`, and only `loss - n` continues
through support-and-burn and capital reservation. Pricing this give-back at
T's stored credit rate would make the outcome depend on whether T's losers
were settled before the reversal. Together with the cancelled face, T's
counterparty backing that supported it moves to `L`:
`n * available_T / claims_T`, computed in one step and rounded UP to a whole
atom toward `L` (never more than `n`; capped by T's unliened bucket principal),
so `L` is never left a fractional atom short while the remainder strands in T. T books it exactly as ordinary
support consumption (spent / provider-receivable / consumed lockstep, so
provider attribution is unchanged) and it re-enters as fresh principal of `L`
rather than the junior pool (`V`, `C_tot`, `I` flat). A Fresh `L` bucket keeps
its expiry; an Empty/Expired one inherits T's bucket expiry, so the moved
principal never outlives its source commitment and a provider top-up at that
expiry still merges. The
transfer is skipped (netting still applies) when either side of the asset has
a pending domain-loss barrier, T's bucket is stale, or L's bucket cannot accept
fresh principal; skipping only raises T's rate. Because the transfer is at or
below T's rate, no remaining T claimant's rate falls, no account is credited
more than its position's PnL, and liened or impaired T face is never netted.
After that netting, still before support-and-burn: (a) unliened face in any
other source domain whose credit rate is exactly 1 is realized one for one, its
counterparty backing (booked as ordinary support consumption) moving to `L`.
Unliened face the account holds in `L` itself at credit rate exactly 1 is the
same case with nothing to move: the claim on `L` and the new debt to `L` are
the same money, so `min(remaining loss, positive face, whole unliened L claim)`
of the two cancel one for one (the account's `L` claim, `L`'s claim bound and
`PNL` fall together) while `L`'s backing is left exactly where it is, where it
backs the gain this loss pays for. Nothing is consumed (no spent,
provider-receivable or consumed-lien entry) and nothing reaches the junior
pool; `L`'s remaining claimants keep rate 1 because claims fall and backing
does not. No principal moves, so this cancellation does not depend on a
domain-loss barrier or on `L`'s bucket accepting fresh principal; it is skipped
only while `L`'s bucket has lapsed without being expired (its stored rate no
longer holds). Face in `L` below rate 1 is partially backed face under (b);
(b) if the account holds unliened face in a domain with credit rate below 1,
the whole remaining loss is paid from free capital directly into `L` backing
(`C_tot -= x`, `L` principal `+= x`, `V` flat) and that face is kept -- it is
never burned afterwards by the same loss. Burning it instead
would spend `x / rate` face for `x` of loss and strand the difference in the
source domain once its losers book. Health is unchanged either way (`C - x +
P*r` equals `C + (P - x/r)*r`). Only a loss beyond free capital, or one met by
liened face, takes the support-and-burn path.

Loss-domain booking of consumed support. A K/F loss is owed to `L` whether the
account pays it from capital or by giving up claims. Counterparty backing that
the support-and-burn path consumes from the account's own source claims toward
a K/F loss -- whatever the netting (in Live, and in Resolved mode by §2.2 "Netting of a
loss first settled in Resolved mode") left to that path -- and, in
Resolved mode, the backing that netting itself realizes at par, MUST NOT be left
in the junior pool while `L` can take it. The source
domain books it exactly as ordinary support consumption (spent /
provider-receivable / consumed lockstep), and the consumed atoms are booked
for `L` by the same rule that books the capital-paid part of the same loss:
in Live all of it joins `L` as loser-paid principal (refilling `L`'s provider
receivable first) unless `L`'s bucket is Impaired; in Resolved mode nothing is
booked for a terminal domain (Impaired, or no claim and no creditor leg left),
otherwise `L` takes what the resolved loss-backing capacity allows (the whole
amount while `L`'s bucket is Fresh, unlapsed and funded; otherwise its support
gap plus the provider receivable already advanced; v2.2: that cap applies
only once `L`'s creditor claims are final, before that `L` takes the whole
amount). v2.2 also does not expire a lapsed but still Fresh `L` bucket here
(F-LIVE-2): while it is lapsed and unexpired, the consumed atoms stay junior
residual. Whatever that rule does
not book stays junior residual, where consumption already put it; `V`,
`C_tot` and `I` are flat throughout. Insurance-funded support and junior-pool
(haircut) support are not counterparty backing and are not moved, and nothing
is taken back out of the junior pool once the resolved payout snapshot is
captured. Without this a provider in `L` pays the opposite side's gain from
its principal and is never repaid, and the consumed backing is retired at
terminal. The face burned by that path, and the rate it is burned at, are
unchanged.

Liened face that a Live K/F loss burns (upstream 1683b11d). The support-and-burn path burns liened
face after unliened face. The counterparty backing behind burned liened face is
reserved for the account alone and is what the account pays that part of its
loss with, so it MUST leave with the loss: instead of being un-pledged into its
bucket it is consumed from the lien (valid liened to consumed, with spent /
provider-receivable / consumed in lockstep as above) and booked for `L` by the
same rule as the paragraph above. The account-side effect is unchanged: the same
face is burned and the lien shrinks by the same amounts. Only whole atoms are
consumed; a fraction of an atom is un-pledged in place. The exceptions are those
of upstream's netting (the unliened twin netting above has the same loser-paid cap, upstream
S1 d5485eab). Face held in `L` itself moves nothing: its backing already
sits where the loss is owed. For face in the twin domain `T` only the share its
losers paid in follows, `burned face * loser_paid_T / claims_T`, rounded up to a
whole atom and never more than the lien's backing or `T`'s loser-paid backing,
so what a provider fronted stays with the provider (v2.2: `loser_paid_T` is `T`'s
fresh reserved backing beyond the S10 provider-principal mirror, which falls on expiry
or impairment as upstream's principal does). Nothing is consumed while
either side of either asset has a pending domain-loss barrier, while the face's
bucket is not Fresh and unlapsed, or while `L`'s bucket cannot accept fresh
principal; the lien is then un-pledged in place (or retired, for an impaired
lien) as before. Insurance-backed liens are released as before. In Resolved mode
and on every other path that burns liened face (forfeit, conversion, close) the
lien is un-pledged in place. Without this rule the backing stays in a domain
that no longer has a claim on it while the opposite side's gain is unbacked, or
is paid by a provider in `L` that is never repaid. Under the lien-aware credit
rate (section 2) a partial lien does not lower its domain's rate, so rule (b)
does not shield a partly liened account: every loss beyond its unliened face
reaches liened face.

Then update stress consumption:

```text
consumed = floor(abs_delta_price * 10_000 * PRICE_MOVE_CONSUMPTION_SCALE / P_last)
price_move_consumed_bps_e9_this_generation = saturating_add(price_move_consumed_bps_e9_this_generation, consumed)
```

The accumulator is a stress signal, not a conservation quantity; overflow MUST saturate at `u128::MAX` and force slow-lane admission for finite thresholds until generation reset.

Mark-to-market once:

```text
ΔP = oracle_price - P_last
if OI_long_0  > 0: K_long  += A_long  * ΔP
if OI_short_0 > 0: K_short -= A_short * ΔP
```

Funding, if active, uses one exact total:

```text
fund_num_total = fund_px_last * funding_rate_e9_per_slot * dt
F_long_num  -= A_long  * fund_num_total
F_short_num += A_short * fund_num_total
```

Persistent K/F overflow fails conservatively. Finally set `slot_last = now_slot`, `P_last = oracle_price`, and `fund_px_last = oracle_price`.

Price-cap anchor (INV-045, upstream 71076137): the path accrual moves the effective price toward its target by at most `fund_px_last * max_price_move_bps_per_slot / MAX_MARGIN_BPS` per slot (plus the carried remainder), where `fund_px_last` is the mark when the current target took effect. A target takes effect either when the path accrual is given a target different from the stored one, or when `set_asset_raw_oracle_targets_not_atomic` stages a changed target; both restart the anchor at the current effective price. Re-staging the target already in force keeps the anchor. Kani: `proof_v16_changed_raw_target_restarts_the_cap_anchor`. Tests: `tests/v16_staged_target_cap_anchor.rs`.

### 5.4 ADL / bankrupt liquidation socialization

`enqueue_adl(ctx, liq_side, q_close_q, D)`:

1. decrements liquidated-side OI by `q_close_q`;
2. spends insurance exactly with `use_insurance_buffer(D)`;
3. if opposing OI is zero, records any remainder as uninsured and schedules reset if both sides zero;
4. if opposing stored position count is zero, reduces opposing OI by `q_close_q`, records remainder, and schedules reset if both sides zero;
5. otherwise computes opposing quantity decay and optional K loss.

For `D_rem > 0`, compute:

```text
delta_K_abs = ceil(D_rem * A_old * POS_SCALE / OI_before)
delta_K_exact = -delta_K_abs
```

If representability, `K_opp + delta_K_exact`, or future mark headroom `|K_candidate| + A_old * MAX_ORACLE_PRICE <= i128::MAX` fails, route `D_rem` to uninsured loss while still continuing quantity socialization.

Then:

```text
OI_post = OI_before - q_close_q
OI_eff_opp = OI_post
A_opp re-derived from OI_eff_opp and raw_basis_sum_opp (§5.1a)
```

If `OI_post == 0`, schedule the opposing side's reset. Otherwise the derived index is at least 10 while any effective OI remains, and the side enters `DrainOnly` if `A_opp < MIN_A_SIDE`. The index is never scaled from `A_old` (upstream c030aa40, percolator-prog#449): the rounding of each scaling would accumulate.

### 5.5 End-of-instruction reset scheduling

At the end of every top-level instruction that can touch accounts, mutate side state, liquidate, or resolved-close, call `schedule_end_of_instruction_resets(ctx)` exactly once, except for the additional explicit pre-open dust/reset flush inside `execute_trade`.

If both stored side counts are zero, compute `clear_bound = checked_add(phantom_dust_bound_long_q, phantom_dust_bound_short_q)`. If residual OI or dust exists, require OI symmetry and clear both OI sides only if both are within `clear_bound`; otherwise fail conservatively.

If exactly one stored side is zero, require OI symmetry and clear both sides only if the empty side’s OI is within that side’s phantom-dust bound; otherwise fail conservatively.

If a side is `DrainOnly` and its OI is zero, set that side’s pending reset flag.

`finalize_end_of_instruction_resets(ctx)` begins pending resets and finalizes any ready `ResetPending` side.

---

## 6. Live local touch and finalization

`touch_account_live_local(i, ctx)`:

1. requires live materialized account;
2. adds `i` to `ctx.touched_accounts` or fails on capacity;
3. calls `admit_outstanding_reserve_on_touch(i, ctx)`;
4. advances warmup;
5. settles A/K/F side effects;
6. settles negative PnL from principal;
7. if now authoritative flat and still negative, calls `absorb_protocol_loss` and sets PnL to zero;
8. MUST NOT auto-convert or sweep fee debt.

`finalize_touched_accounts_post_live(ctx)` computes one shared whole-haircut snapshot after all live local work. It then iterates touched accounts in ascending storage-index order. If an account is flat, has released positive PnL, and the snapshot has `h = 1`, it uses `consume_released_pnl` followed by `set_capital(C_i + released)`. It then calls `fee_debt_sweep`.

---

## 7. Margin and liquidation

After authoritative live touch:

```text
RiskNotional_i = 0 if effective_pos_q(i) == 0
else ceil(abs(effective_pos_q(i)) * oracle_price / POS_SCALE)

MM_req_i = 0 if flat else max(ceil(RiskNotional_i * cfg_maintenance_bps / 10_000), cfg_min_nonzero_mm_req)
IM_req_i = 0 if flat else max(ceil(RiskNotional_i * cfg_initial_bps / 10_000), cfg_min_nonzero_im_req)
```

Both requirements round UP. Rounding down let one notional be split across two portfolios for a strictly lower aggregate requirement, which is fractional-atom collateral credit; `margin_requirement` therefore uses `mul_div_ceil_u128_or_wide` for the initial and the maintenance leg alike.

Maintenance healthy iff `Eq_net_i >= MM_req_i` (equity exactly at maintenance is healthy). Withdrawal healthy iff `Eq_withdraw_raw_i >= IM_req_i`. Risk-increasing trade approval healthy iff `Eq_trade_open_raw_i >= IM_req_post_i`.

A trade is risk-increasing if it increases absolute effective position, flips sign, or opens from flat. It is strictly risk-reducing if same sign, nonzero before/after, and absolute position decreases.

An account is liquidatable iff after full authoritative live touch it has nonzero effective position and `Eq_net_i < MM_req_i` (equity exactly at maintenance is NOT liquidatable; this matches `certified_equity_maint < certified_maintenance_req` in section 10 and the engine's `maintenance_req.saturating_sub(equity)` deficit). If recurring fees are enabled, the account MUST be fee-current first.

Partial liquidation requires `0 < q_close_q < abs(old_eff_pos_q_i)`. It closes synthetically at oracle price, attaches the remaining position, settles losses from principal, charges liquidation fee, invokes `enqueue_adl(ctx, liq_side, q_close_q, 0)`, and requires the remaining nonzero position to be maintenance healthy after the step.

Full-close liquidation closes the whole effective position at oracle price, attaches flat, settles losses from principal, charges liquidation fee, sets `D = max(-PNL_i, 0)`, invokes `enqueue_adl` if `q_close_q > 0 || D > 0`, then sets negative PnL to zero with `NoPositiveIncreaseAllowed` if `D > 0`.

---

## 8. External operations

### 8.1 Standard live lifecycle

Live instructions that depend on current market state execute:

1. validate slots, effective oracle price, funding-rate bound, admission pair, optional threshold (`None` disables; `Some(t)` requires `0 < t <= floor(u128::MAX / PRICE_MOVE_CONSUMPTION_SCALE)`), and endpoint inputs;
2. initialize fresh `ctx`;
3. call `accrue_market_to` exactly once;
4. set `current_slot = now_slot`;
5. sync recurring fees for touched accounts before health-sensitive checks;
6. run endpoint logic;
7. call `finalize_touched_accounts_post_live(ctx)` exactly once if live local touches were used;
8. schedule and finalize resets exactly once;
9. assert OI symmetry for side-mutating/live-exposure instructions;
10. require `V >= C_tot + I`.

Any early no-op return after state mutation or fee sync MUST still perform the final applicable invariant checks.

### 8.2 No-accrual public path guard

Pure public live paths that advance `current_slot` without calling `accrue_market_to` MUST call:

```text
require_no_accrual_public_path_within_envelope(now_slot):
  require market_mode == Live
  require now_slot >= current_slot
  require slot_last <= current_slot
  if OI_eff_long == 0 && OI_eff_short == 0: return
  dt = now_slot - slot_last    // checked subtraction
  require dt <= cfg_max_accrual_dt_slots
```

This avoids overflow-prone `slot_last + cfg_max_accrual_dt_slots` arithmetic and permits zero-OI idle fast-forward.

### 8.3 Pure capital / fee operations

`deposit(i, amount, now_slot)` is live-only, no-accrual, and may materialize missing `i` only if `amount > 0`. It increases `V`, increases `C_i`, settles realized losses from principal, MUST NOT absorb flat negative loss through insurance, and sweeps fee debt only if the account is flat and nonnegative.

`deposit_fee_credits(i, amount, now_slot)` pays `min(amount, FeeDebt_i)` into `V` and `I`, increases `fee_credits_i` by that amount, and never makes fee credits positive.

`top_up_insurance_fund(amount, now_slot)` increases `V` and `I` by `amount`.

`charge_account_fee(i, fee_abs, now_slot)` routes `fee_abs` through `charge_fee_to_insurance` and performs no margin check by itself.

`settle_flat_negative_pnl(i, now_slot[, fee_rate])` is live-only, no-accrual, requires flat account with no reserve, syncs fee if enabled, settles losses from principal, then absorbs any remaining negative PnL through insurance/uninsured loss and sets PnL to zero.

`reclaim_empty_account(i, now_slot[, fee_rate])` is live-only, no-accrual, syncs fees if enabled, then requires the §2.3 free-slot preconditions and calls `free_empty_account_slot`.

### 8.4 User value-moving current-state operations

`settle_account` runs the standard live lifecycle, touches one account, and finalizes.

`withdraw` touches and finalizes first. It then requires `amount <= C_i`; if the account is nonflat, it requires withdrawal health under the hypothetical state where both `V` and `C_tot` decrease by `amount`; then it pays out by decreasing `C_i` and `V`.

`convert_released_pnl` touches first, requires `0 < x_req <= ReleasedPos_i`, computes current `h`, and for flat accounts requires `x_req <= max_safe_flat_conversion_released`. It consumes released PnL, adds `floor(x_req * h.num / h.den)` to capital, sweeps fee debt, and if still nonflat requires maintenance health.

`close_account` touches and finalizes first. It requires flat, zero PnL, no reserve, and no fee debt, pays out all capital by decreasing `C_i` and `V`, then calls `free_empty_account_slot`.

### 8.5 Trade

`execute_trade(a,b, ..., size_q, exec_price)` requires distinct materialized accounts, valid execution price, positive size, computed `trade_notional <= MAX_ACCOUNT_NOTIONAL`, and standard live lifecycle.

It syncs fees if enabled, touches both accounts in deterministic ascending storage-index order, then runs a pre-open dust/reset flush using a separate reset-only context. It captures pre-trade positions and maintenance state, finalizes ready reset sides, computes candidate positions and exact bilateral OI after-values, enforces position/OI bounds and side-mode gating, applies execution-slippage PnL before fees, attaches positions, writes OI after-values, settles losses, charges trade fees, computes post-trade risk notional and approval metrics, and approves each account independently:

- flat result: fee-neutral negative-shortfall comparison must not worsen;
- risk-increasing: require `Eq_trade_open_raw_i >= IM_req_post_i`;
- already maintenance healthy: allow;
- strictly risk-reducing while unhealthy: allow only if fee-neutral maintenance shortfall strictly improves and fee-neutral negative equity does not worsen;
- otherwise reject.

### 8.6 Liquidate

`liquidate(i, ..., policy)` runs standard live lifecycle, syncs fees if enabled, touches the account, requires liquidation eligibility, executes `FullClose` or `ExactPartial(q_close_q)`, finalizes, schedules/finalizes resets, and checks conservation.

### 8.7 Keeper crank

`keeper_crank(now_slot, oracle_price, funding_rate, admit_h_min, admit_h_max, threshold_opt, ordered_candidates[], max_revalidations, rr_window_size[, fee_fn])` is live-only and accrues exactly once before both phases.

Phase 1 processes keeper-supplied candidates in supplied order until `max_revalidations` is exhausted or a pending reset is scheduled. Authenticated missing-account skips do not count. If a candidate slot is materialized, its account state MUST be available; omission/unreadability fails conservatively. Liquidation is Phase 1 only.

Phase 2 always runs, even if Phase 1 stopped on pending reset. It does not count against `max_revalidations`, does not liquidate, and does not stop on pending reset. Let:

```text
sweep_limit = cfg_account_index_capacity
remaining = sweep_limit - rr_cursor_position
rr_advance = min(rr_window_size, remaining)
sweep_end = rr_cursor_position + rr_advance
```

For each index in `[rr_cursor_position, sweep_end)`, skip only if authenticated engine state proves missing; otherwise require account data and call `touch_account_live_local`. Then set `rr_cursor_position = sweep_end`. If it reaches `sweep_limit`, wrap to `0`, increment `sweep_generation`, and reset `price_move_consumed_bps_e9_this_generation = 0` atomically.

### 8.8 Resolution and resolved close

`resolve_market(resolve_mode, resolved_price, live_oracle_price, now_slot, funding_rate)` is privileged. Branch selection is explicit; value-detected branch selection is forbidden.

Ordinary branch calls `accrue_market_to(now_slot, live_oracle_price, funding_rate)`, sets `current_slot`, and requires the resolved price to be inside the configured deviation band around the trusted live-sync price. On this branch, `live_oracle_price` is the effective live-sync price supplied to the engine; if the raw external target is beyond the live cap, feeding it directly will fail and the wrapper must first catch up through valid capped accruals or choose an explicit recovery path.

Degenerate branch requires `live_oracle_price == P_last` and `funding_rate == 0`, sets `current_slot = slot_last = now_slot`, uses `P_last` as the resolved live price, and skips the ordinary band. It is a privileged recovery path only.

Both branches compute terminal K deltas exactly, store them separately from live K, enter `Resolved`, set `resolved_slot`, clear payout snapshot state, set `PNL_matured_pos_tot = PNL_pos_tot`, zero both OI sides, begin/finalize side resets as applicable, and require conservation.

`force_close_resolved(i)` is permissionless and takes no caller slot. It requires `current_slot == resolved_slot`, prepares the account for resolved touch, settles resolved side effects, settles/absorbs losses, finalizes ready reset sides, then:

- if `PNL_i == 0`, fee-sweeps, forgives remaining fee debt, pays out capital, and frees the slot;
- if `PNL_i > 0` and the market is not positive-payout ready, returns `ProgressOnly`;
- if positive-payout ready, captures the shared payout snapshot if needed, pays `floor(PNL_i * snapshot_num / snapshot_den)`, fee-sweeps, pays out capital, and frees the slot.

A zero payout MUST NOT be the only encoding of progress-only.

---

## 9. Wrapper obligations

1. Public wrappers MUST NOT expose arbitrary caller-controlled `admit_h_min`, `admit_h_max`, threshold, or funding-rate inputs.
2. Public or permissionless wrappers with untrusted live oracle or execution-price PnL MUST use `admit_h_min > 0` for instructions that can create or accelerate live positive PnL. `admit_h_min = 0` is reserved for trusted/private immediate-release deployments.
3. Stress threshold gating is optional engine machinery. It is a reconciliation/UX stress signal, not a substitute for warmup.
4. Resolution is privileged. Wrappers MUST source trusted live and settlement prices, funding rate, and explicit `resolve_mode`.
5. Wrappers MUST monitor accrual envelopes and K/F headroom, and crank or resolve before exposed markets exceed live envelopes.
6. Public wrappers MUST separate raw oracle target state from effective engine price state and MUST feed capped staircase prices, not cap-violating raw jumps, into exposed live accrual. Same-slot exposed cranks MUST pass the unchanged engine price. If exposed catch-up would have `target != P_last`, `dt > 0`, and `max_delta == 0`, the wrapper MUST enter recovery or wait for enough elapsed slots; it MUST NOT advance `slot_last` with the unchanged price as a silent bypass.
7. While raw target and effective engine price differ, public wrappers MUST reject or conservatively shadow-check extraction-sensitive user actions (`withdraw`, `convert_released_pnl`, user-triggered settlement/finalization that can release or convert positive PnL, and any close path whose payout depends on lagged PnL) and MUST reject risk-increasing user trades unless a stricter dual-price policy prices and margin-checks the trade against the lag.
8. Public wrappers using the sweep-generation stress gate MUST pass nonzero `rr_window_size` on normal keeper cranks and ensure `max_revalidations + rr_window_size` fits touched-account capacity and compute budget. `rr_window_size = 0` is reserved for trusted/private compatibility or explicit recovery flows.
9. Public wrappers SHOULD enforce execution-price admissibility, e.g. bounded deviation from effective engine price and, during oracle catch-up lag, from the raw target as well.
10. User value-moving operations must be account-authorized. Intended permissionless paths are settlement, liquidation, reclaim, flat-negative cleanup, resolved close, and keeper crank.
11. If recurring fees are enabled, wrappers MUST sync fee-current state before health-sensitive checks, reclaim checks, and resolved terminal close, and MUST use `resolved_slot` on resolved markets.
12. Wrappers own account-materialization anti-spam economics: minimum deposit, recurring fees, and reclaim incentives.
13. Runtime configuration MUST bound `max_revalidations + rr_window_size` to fit actual context capacity and compute budget.
---

## 10. Required test coverage

Implementations and public wrappers MUST test at least:

1. conservation `V >= C_tot + I` across all paths;
2. PnL aggregate and `neg_pnl_account_count` consistency;
3. reserve admission, sticky `admit_h_max`, pending/scheduled behavior, reserve loss ordering, and no stale release cursor;
4. public-wrapper policy tests that `admit_h_min = 0` is not used for untrusted public live PnL;
5. outstanding reserve acceleration blocked by nonzero `admit_h_min` or active threshold;
6. exact candidate-trade positive-slippage neutralization;
7. fee-debt sweep residual neutrality and actual-fee-impact comparisons;
8. `RiskNotional` ceil margin including fractional-notional dust;
9. exact per-risk-notional init envelope including funding fractions, post-move liquidation notional, fee floor, fee cap, and rounded notionals;
10. price-move cap rejection before any K/F/price/slot/consumption mutation;
11. wrapper oracle catch-up clamp: raw target is stored separately, next effective price moves toward target by at most `floor(P_last * cap * dt / 10_000)`, and same-slot exposed cranks pass `P_last`;
12. target/effective-price divergence policy: public risk-increasing trades and extraction-sensitive actions are rejected or pass a stricter dual-price shadow check;
13. zero-OI no-accrual fast-forward and exposed-market no-accrual envelope rejection using checked subtraction near `u64::MAX`;
14. exact insurance spending `min(loss_abs, I)`;
15. stress accumulator floor-at-scaled-bps precision, saturating addition, threshold activation, and reset only on generation advance;
16. deterministic Phase 2 cursor arithmetic over `cfg_account_index_capacity`, authenticated missing-slot skips, and failure on omitted materialized account data;
17. public keeper wrappers using the stress gate pass nonzero `rr_window_size` on normal cranks and enforce touched-account budget;
18. deterministic ascending trade touch order and pre-open dust/reset flush;
19. all position zeroing through `set_position_basis_q` and all frees through `free_empty_account_slot`;
20. resolved payout readiness, shared snapshot stability, and explicit progress-vs-close outcome;
21. degenerate resolution requires explicit mode and exact degenerate inputs; ordinary resolution never value-detects into degenerate mode;
22. ADL exact K deficit computation, overflow fallback to uninsured loss while quantity socialization continues, and phantom-dust clearance bounds;
23. self-neutral insurance/oracle-siphon scenarios across multiple valid accrual envelopes;
24. exposed `target != P_last`, `dt > 0`, `max_delta == 0` cannot advance `slot_last` by feeding `P_last`; it must wait, reject as catch-up-required, or enter explicit recovery;
25. raw target jumps beyond the cap are never fed directly to exposed live engine accrual except in an explicit recovery/resolution test that confirms conservative failure or privileged recovery semantics.

---

## 11. Flagged departures from upstream (percolator-lean 08abab6; entries below first written against d5d3ee75)

These are the places where this engine knowingly differs from Toly's spec. The v2.2 launch line
tracks percolator-lean `08abab6` (decision 8 Dec 2026); §11.1 at the end re-checks every entry
against it and adds the new departures D10-D15. The entries themselves were written against
`d5d3ee75` (README.md, INVARIANTS.md, `Percolator/Verify/Spec.lean`, `Percolator/Program.lean`).
First written against `1ec11db1`, then re-checked against `a29033cb` and `d5d3ee75`. The `d5d3ee75`
delta deletes the wind-down pair close (`Op 15 ForceClosePair`), lets `Op 13 ClearDeadLeg` close any
single open leg after the exit window, and adds a plain-English waterfall to the README. It changes no
layout or ABI on our side. Against it, K3'' is restated, D8 now contradicts a README sentence directly,
and D9 is new. Each departure is listed with its spec-compliant alternative. Only K3'' is a behaviour
change (the single-leg close, sync d5d3ee7 Khubair decision 4); the rest only records departures. The D/K labels are the sync plan's IDs. D2-D6 were never
departures (the plan used those numbers for downstream work items), so the gap is not a missing entry.

**D1. Winner fronting is provider-funded; insurance fronting is off.** Upstream (4fcb8ac0) lets
insurance pay a winner before losers have paid, capped at `maxFrontBps` of `I + F`, with losers
repaying insurance first. Here a winner's gain is fronted by counterparty backing that a provider
(or the LP vault) deposits into the source domain (§2.2). Insurance never fronts a winner. This is
upstream's behaviour at `maxFrontBps = 0`, its default, plus a provider-funded front that upstream does
not have. Spec-compliant alternative: move the insurance-credit reservation (D7) into the production
build, add a senior refill of consumed insurance from losers' K/F losses, and add a per-market front cap
(default 0) as a config field. That is a header layout change and a migration.

**D7. The insurance-credit reservation is Kani/fuzz-only.** `reserve_insurance_credit_not_atomic`,
`create_source_credit_lien_from_insurance_not_atomic`, `consume_source_credit_lien_from_insurance_not_atomic`
and `impair_source_credit_lien_from_insurance_not_atomic` (with its `_core`) are compiled only under
`cfg(any(kani, feature = "fuzz"))`. The insurance-credit text in §2.2 describes machinery that a production
build cannot reach. `release_source_credit_lien_from_insurance_not_atomic` is not cfg-gated. It is inert in
production: it only releases an insurance lien, and no production path can create one. Spec-compliant
alternative: as D1 (production reservation + senior refill + cap). Short of that, gate the release path the
same way, so the production build has no insurance-lien entry point at all.

**D8. Insurance is first-loss for ADL bad debt and can be lent to the LP vault.** The upstream README
waterfall (d5d3ee75, "How a bankruptcy is handled", step 4) now says this outright: insurance is
fronting-only, "**never** directly drained to pay bad debt", and its worst-case loss is an unpaid front
when the market closes in deficit. This engine contradicts that sentence. A bankrupt account's loss left
after its principal is charged to the opposing side's domain insurance first
(`consume_domain_insurance_for_negative_pnl`; §4.6). Only the remainder
(`liquidation_residual_after_principal_and_insurance`) is socialized through `B`/ADL. The wrapper can
also lend insurance to the LP vault (G9, wrapper tag 111) against a receivable. So one pool carries two
claims upstream does not have. This is our product design and is kept. The LP risk is that a run of
bankruptcies (or an unpaid G9 receivable) can empty insurance before any winner is haircut.
Spec-compliant alternative: insurance takes no bad debt (every residual goes to `B`/ADL and, past that,
to the Recovery/resolution haircut) and G9 is off.

**D9. Principal settlement draws on the whole account, not on one market's locked margin (new at
d5d3ee75).** The upstream README waterfall takes a settling loss from (1) the position's own unpaid profit
on that market, (2) the trader's free collateral, (3) that position's own locked maintenance margin. It
states that "maintenance margin locked on the trader's *other* markets is never touched, so one market's
loss never creates bad debt in another market" (README Promise 7, with a $10,000 example). Here an
account has one `capital` balance for all its legs, with no per-leg or per-asset locked-margin partition.
`kernel_settle_principal` pays a loss from the whole `capital`, and the bankrupt residual is
`|pnl| - capital - domain insurance` (`liquidation_residual_after_principal_and_insurance`). Steps 1 and 2
are the same in effect: K/F net per leg, then the B chunk, then capital. Step 3 is the difference. A loss on
one asset can consume capital that was backing maintenance on the account's other assets. Those legs
are then under-margined and can be liquidated. A hostile or broken price on one asset can therefore reach
the account's positions on other assets. Upstream rules this out. This is the cross-margin product we
chose, and it is kept. It is the same rule for every settle path (crank, liquidation, tag 64, owner
close). Spec-compliant alternative: a per-asset margin firewall. Keep a locked-MM amount per leg (upstream
`syncLegMargins`). When settling a loss on asset X, cap the principal draw at free collateral plus X's
own locked MM, and send the rest down the bankruptcy path of X (B/ADL, or Recovery). That changes the
account layout, health and the liquidation residual. It also makes losses socialize while the trader
still holds capital on other assets, which is upstream's intended trade.

**K3. Unbacked winner profit is not cashable while Live; resolve under a live oracle is admin-only.**
Upstream S8 (1ec11db1, unchanged at d5d3ee75: `handleStartWindDown` requires `age > maxStale ||
deficitMode != 0`; README Promise 10) lets anyone start wind-down once a market has a deficit, even with a
live oracle, so that frozen winner profit can be paid. Here there is no market-wide deficit latch. An
account's gates on converting profit are its own (§8, `h_lock_lane`), and each releases by permissionless
refresh, crank or the bounded bankrupt-close lifetime. But released profit of an account without source
claims converts to 0 in Live (§3, the `Residual` route) and is paid through `h` only after resolution, and
the wrapper allows resolution under a live oracle only to the market authority (a stale oracle allows
permissionless resolution). Upstream's own Rust engine has the same Live rule. Spec-compliant alternative:
a market-wide deficit flag, set when a bankruptcy leaves uncovered loss, that lets anyone start wind-down or
resolve under a live oracle. Upstream's version can be griefed (anyone can freeze a live market after one
bankruptcy), so it would need a bound such as a minimum deficit or a delay.

**K3''. One-sided Recovery residue — FIXED by copying Toly's single-leg close (sync d5d3ee7,
Khubair decision 4, 6 Dec 2026).** Before: a Recovery pair close (`force_close_recovery_pair_not_atomic`,
wrapper tag 64) needs one live leg on each side, so when one side was left only with a pending obligation
and the remaining leg's owner was absent nothing permissionless made progress while another asset kept the
oracle fresh (percolator-prog #815). Toly percolator-lean d5d3ee75 deleted his pair close (Op 15) and made
Op 13 close ANY single open leg in wind-down after the exit window, at the frozen mark, with no counterparty
and no owner signature (`handleClearDeadLeg` Program.lean:1918-1960; README Promise 10).
Now: `close_recovery_leg_at_mark_not_atomic` (wrapper tag 130, gated on `max(force_close_delay_slots, 10)`
slots after the asset's last good oracle slot: tag 64's gate plus Toly's 10-slot exit-window floor). The leg's K/F is settled the ordinary way: a gain is
credited as a source-attributed claim and **kept** (Toly `creditSatGain` :679; his leg keeps `posPnl` until
`ClaimResolved` :2001-2033 pays it pro rata), never forfeited. A loss is the holder's own and takes the tag-43
waterfall (B chunk at `PUBLIC_B_CHUNK_ATOMS`, principal, domain insurance, booked residual or CommitRecovery).
Only the leg's side loses OI (`min(eff, oi_side)`, Toly `closeSingleLegSide` :1899-1916); A is re-derived
through `sync_side_adl_index` (risk-epoch bump, F2). While the opposite side still holds real legs the closed
leg stays attached as a zero-basis pending obligation (it keeps its Recovery loss weight) and a crank clears it
once that side empties. Tag 64 is kept (same economics as two single-leg closes).
**C-W-02 reversed.** We used to refuse any permissionless path that spends an owner's principal (C-W-02).
Toly's Op 13 does exactly that for the leg's own loss at the frozen mark, and Khubair chose his rule.
Trade-off: after the exit window a stranger can crystallise an absent owner's mark-to-market loss (the owner
cannot wait it out), but the mark is frozen, the caller chooses no price, size or budget and is paid nothing,
and a gain is kept. Still NOT copied from Toly's Rust wrapper (`percolator-prog upstream/main:9771-9811`): its
forfeit (positive PnL dropped) and its caller-sized B budget.

Departures that remain on this path (council 2026-12-07 round 1, finding 10), each with the spec-compliant
alternative:

| # | Toly d5d3ee75 | Ours | Spec-compliant alternative |
|---|---|---|---|
| D9 | a loss burns the leg's own `posPnl`, free capital, then only THIS leg's `lockedMm` (`settleFirewallLoss` :634-660) | the whole portfolio's capital (cross-margin) | a per-leg MM firewall |
| D8 | bad debt is written off (`writeOffShortfall` :602-606, `deficitMode`); Op 13 settles ONLY the closed leg (`settleAndRefreshLeg`) and books nothing else; since 08abab6 it refuses a shortfall clear unless every other leg is same-slot fresh (#25.2) | a deficit that is THIS leg's own (unlocked single-leg account, or locked with this leg's loss domain on `loss_provenance`) draws the opposing domain's insurance first, then booked residual / CommitRecovery. Council r2 veto fix: any other deficit (realized on another asset, by several loss domains, or with no record) is NEVER charged to this asset's insurance or B index: the leg closes reduce-only and the deficit stays on the account; the exit that leaves the account flat resolves it as liquidation's `ResolveFlat` (the recorded live domain as far as it absorbs, the rest written off account-locally). WHO is charged follows liquidation's attribution rule (`recovery_leg_exit_residual_charge` = `liquidation_residual_charge` at a full close, #299 / req 5 + 27), for tag 130 and tag 43 alike; HOW MUCH does not: for a locked account whose record is this leg's own domain, liquidation charges that domain only up to one step of its capacity, never declares Recovery and leaves the rest on the account (`v16.rs` liquidation body, "never declares Recovery"), while this exit runs the full waterfall (principal, insurance, booked residual, else CommitRecovery). Accepted #299 crank timing (as in liquidation): a refresh (or, since R2, the close's own all-legs settlement) that realizes this leg's own loss together with another domain's records it `Unattributable`, and that deficit is then written off account-locally on the flat exit, not charged to this asset (`k3_unattributable_*`). A deficit left on a retained zero-basis obligation is not cleared by `full_account_refresh_not_atomic`; the permissionless auto-crank's released-obligation step clears it (`k3_retained_obligation_deficit_cleared_by_auto_crank_not_by_refresh`) | skip insurance and B booking here and write the leg's own shortfall off as Toly does |
| scope | whole market in WINDDOWN | one Recovery asset of a Live market | none needed (market-wide Recovery/Resolved has its own close) |
| window | `exitWindow >= MIN_EXIT_WINDOW = 10` (Layout.lean:24, :911) | tag 130 waits `max(force_close_delay_slots, 10)` slots after the asset's last good oracle slot (`MIN_EXIT_WINDOW_SLOTS`, wrapper); the CONFIG floor stays 1 (tag 64, CloseResolved and SHUTDOWN still use the configured value) | floor `ConfigurePermissionlessResolve.force_close_delay_slots` itself at 10 |
| steps | one call | may take several bounded calls (B chunk, source expiry) | none (same liveness, more transactions) |
| (i) after the last leg | anyone `ResolveMarket` (:1979-1999) | the emptied asset stays Recovery; every account withdraws, both sides reset/finalize permissionlessly; RETIRE of the empty slot is market-authority housekeeping and moves no funds | a permissionless retire of an empty Recovery asset |
| (ii) leg slot | flattened and freed in the same call (`freeLegIfEmpty` :387-398, kept only while `posPnl > 0`) | while the opposite side still holds real legs or a loss barrier, the closed leg stays attached as a zero-basis pending obligation (keeps its Recovery loss weight), cleared by a later crank; OI and raw basis leave the side at once | detach immediately and move the loss weight to a side-level record |
| (iii) gain payout | `realizeWinnerPnl` (:544-591) pays the gain into free capital at once when the pool fully backs all winners (`rPool >= totPnl`), else it waits for `ClaimResolved` | the gain stays a source-attributed pnl claim; it becomes capital by the normal Live conversion rules or at resolution | run the backing conversion inside the close when backing covers it |
| (iv) fee | Op 13 charges nothing | the call itself charges nothing and pays the caller nothing, but the wrapper first crystallises the account's ACCRUED maintenance fee (owed anyway; same as tag 64, `collect_maintenance_fee_before_value_debit_view`) | skip the fee crystallisation in tag 130 |

Pinned by `tests/k3_recovery_single_leg_close.rs` (incl. the bankrupt waterfall at insurance 0 / partial /
full, zero equity, one atom short, two-asset D9, proptest), the wired Kani harnesses in
`tests/proofs_k3_single_leg_close_wired.rs` (production close) and the kernel-only bounded checks in
`tests/proofs_k3_single_leg_close.rs`; `tests/recovery_pair_zero_close_nonprogress.rs` still pins tag 64's
refusal on the same state.
**R2 (08abab6 fix #25.2 / issue #34, 8 Dec 2026): the close settles every leg of the account first.**
Toly 08abab6 makes `Op 13` refuse (`stalePortfolioLeg`) when the cleared leg leaves a shortfall unless every
other open leg was refreshed in the same slot and its market was passed (`handleClearDeadLeg`
Program.lean:1875-1887, `checkAllLegsFreshLoop` :341-357; boring_57), because an unsettled gain on another
market could otherwise sit out the bad-debt waterfall ("selective bankruptcy"). Our close had that gap: it
settled only the closed leg, so a stale gain on another asset let the dead leg's shortfall be charged to this
asset's insurance / B index while the owner kept the gain. Now `recovery_leg_exit_not_atomic` (CloseAtMark)
runs the refresh crank's own all-legs K/F settlement (`settle_account_kf_effects_not_atomic`) before the
waterfall, so a stale order charges exactly what refresh-then-close charges. All our assets live in this
market account, so the close needs no other account, no same-slot refresh and no fresh oracle: the liveness
gap percolator-lean #34 reports against upstream's check does not arise. Departure (D14): we settle in place
instead of requiring freshness. Pinned by `tests/r2_cross_margin_dead_leg_clear.rs`
(`r2a_*` red on e0f4a026, `r2b_*` liveness: a dead bankrupt leg next to a winning, losing or long-unrefreshed
leg, and two dead legs in either order, always clear in one call, with or without the counterparties current).
The owner's tag 43 forfeit settles every other leg the same way before it forfeits the dead leg (D14 item 4;
`r2d_*` red on 16529944).
Lapsed backing (fix421, 8 Dec): settling another leg's gain reads its counterparty backing bucket, and a bucket
past its expiry slot that nobody has expired refuses `Stale`. The close first commits the expiry of every
lapsed bucket the account's settlement reads (the refresh crank and wrapper tag 89 `ExpireBackingBucket` do the
same, permissionlessly), so it still clears in one call and charges exactly what the honest keeper order
(expire, refresh, tag 130) charges (`r2c_lapsed_backing_on_other_leg_does_not_block_the_clear`; RED on the
first #421 head bdc7a472).

Loss provenance on this path (council r2 veto): `k3_cross_asset_deficit_not_charged_to_recovery_asset`,
`k3_beneficiary_cannot_move_its_haircut_to_the_recovery_asset`,
`k3_owner_forfeit_cross_asset_deficit_not_charged_to_recovery_asset` (tag 43),
`k3_unattributable_deficit_not_charged_to_recovery_asset` and the positive control
`k3_own_domain_deficit_still_charged_to_recovery_asset`; the pure rule by
`proof_k3_recovery_exit_charges_only_its_own_recorded_loss` (`tests/proofs_e299_loss_provenance.rs`).

Follow-ups (not in this change):
- SDK: no v22 SDK instruction builder for tag 130 (`CloseRecoveryLegAtMark`) exists yet; the wrapper parity
  fixture covers the wire tag only. Add the builder (and keeper wiring) in the SDK repo.
- (done, fffu) Mutant M1 (the engine's `lifecycle == Recovery` gate in `close_recovery_leg_at_mark_not_atomic`
  dropped) is killed by `k3_m1_close_refuses_non_recovery_wind_down_leg_at_the_lifecycle_gate` (a DrainOnly
  asset with both OI 0 and a ResetPending short side holding basis, real calls only; the owner's tag 43 lands on
  the same state; the mutant answers InvalidLeg instead of LockActive) and
  `k3_m1_close_refuses_current_epoch_drain_only_leg_at_the_lifecycle_gate` (the same wind-down with the short
  reset not begun, written directly: every later check admits the leg and the mutant runs the whole exit, Ok).
  The wrapper's RECOVERY check stays.
- Tag 64 (`ForceCloseAbandonedAsset`) still waits the raw configured `force_close_delay_slots` (floor 1), not
  the tag-130 floor of 10.

**Not a departure: keeping the pair close (tag 64, PLAN K8).** Upstream deleted `Op 15 ForceClosePair`
(data `[15]` now returns Custom 123). Our tag 64 closes a pair at the frozen mark with fee 0, which pays
out the same as two single-leg closes. Keeping it is one extra instruction (about one transaction per
pair instead of two for a keeper) and breaks no upstream promise. The departure is the *missing*
single-leg path (K3''), not the extra pair path. The K3'' single-leg close has shipped (tag 130); spec-compliant alternative if wanted: retire tag 64
(`InvalidInstruction`).

**Not a departure (noted for readers of upstream S10).** Upstream a29033cb fixed a wind-down deadlock
where a leg's floor-rounded size was 0 while its side still had open interest. In d5d3ee75 the pair close
it fixed is gone and `closeSingleLegSide` removes `floor(rawB * oi / r)` per leg, snapping the side's last
leg to all of the OI. That deadlock cannot happen here either: a current-epoch leg's effective quantity
rounds up and `A_side` is re-derived from the side totals (§5.1a), so `1 <= eff <= oi_side` and the side's
last leg equals `oi_side` (`proof_s10_analogue_no_zero_effective_leg_while_side_oi_positive`,
`tests/s10_analogue_*`). A leg with effective quantity >= 1 also carries at least `min_nonzero_mm_req`
of maintenance (`proof_v16_nonzero_effective_leg_has_mm_ge_floor_bounded`), so upstream's #17-1
zero-margin dust leg has no counterpart. In ACTIVE, upstream's `Op 13` clears a leg whose side's OI was
taken to 0 by ADL. Here that leg becomes a prior-epoch reset obligation settled by the crank and
`FinalizeResetSide`.

### 11.1 Re-check against percolator-lean 08abab6 (v2.2 launch rebase, 8 Dec 2026)

Upstream range `d5d3ee75..08abab6` is six commits: `a603814` (Change 2: per-market bad-debt
buffer, Ops 24/25, `deficitMode` and the ramp cooldown deleted), `d6d9c11` (`K_SCALE = 10_000`,
keeper assumption, Proofs A-D, open spread cap decoupled), `dcf6996` (`openCapBps` to matchers,
reduce-only OracleAmm exits unbanded), `06b4f17` (slim core: 21 ops, external funding hook, #24
`insFronted` zeroed at resolve), `3b01d8a` (proof-only) and `08abab6` (#25 OracleAdapter funding
gate/clamp and Op 13 cross-margin freshness, #30 OracleAmm `lpPfl` pin). Line refs below are
`08abab6` `Percolator/Program.lean` unless another file is named. The full mapping is
`v22launch-1208/out/port-plan-08abab6.md` (ops ledger).

**Entries above, restated at 08abab6.**
- **D1 / D7 (insurance fronting).** Upstream fronting is now live and insurance is fronting-only
  (`maxFrontBps` up to 5000 on the funded markets; the ramp cooldown and the ADL==ONE gate are
  deleted). Our optional bounded insurance fronting is percolator#419 / percolator-prog#820 (it drops
  the ramp cooldown, writes unrepaid front off at resolve as #24 does, and keeps the ADL==ONE gate).
  Until they land, D1 and D7 stand as written.
- **D8 (insurance is first-loss).** Upstream now has a separate per-market bad-debt buffer that pays
  bad debt first (`writeOffShortfall` charges `min(sf, buffer)`, :618-628), with its own frozen
  authority (Ops 24/25). Insurance never pays bad debt. Ours: the per-domain insurance budget does the
  buffer's job, so we have one pot where upstream has two. Whether to port the separate pot is open
  (Khubair Q1). The sentence "written off ... `deficitMode`" in K3'' and D8 now refers to deleted
  upstream code: upstream writes off through the buffer and, when the buffer is empty, D10.
- **D9 (cross-margin principal draw).** Unchanged upstream; stands.
- **K3 (no deficit latch).** Upstream deleted `deficitMode`. See D10 for what replaced it.
- **K3'' window row.** Upstream deleted the Op 13 exit window (`06b4f17`, U6): `MIN_EXIT_WINDOW` is
  no longer read and Op 13 needs no wait. Our tag 130 keeps `max(force_close_delay_slots, 10)`. Our
  Recovery is one asset inside a Live market, so a grace period after the last good price still
  protects absent owners. The 10-slot floor no longer has an upstream source. It stays as our own
  choice.
- **K3'' D8 row ("Op 13 settles ONLY the closed leg").** At 08abab6 Op 13 also refuses a
  shortfall-producing clear unless every other open leg was refreshed in the same slot and its market
  passed (#25.2). Our answer is D14.
- **Not a departure (tag 64 kept).** Unchanged.

**New departures.**

**D10. No automatic wind-down when the first-loss pot is empty.** Upstream flips an ACTIVE market to
WINDDOWN in the same instruction when a bad-debt charge leaves `buffer == 0` (:704-710); a just-wound-down
market closes the bankrupt leg single-leg instead of running ADL (:1806-1812). Here an uncovered
residual is socialised through the B index in bounded chunks and the market keeps trading. Recovery is
declared only when no one can absorb the loss. Spec-compliant alternative: on an uncovered residual
with the asset's insurance domain empty, move the asset to Recovery at once (Khubair Q2).

**D11. Funding is computed on-chain, not supplied by the oracle authority.** Upstream deleted
built-in funding (06b4f17). Op 4 accepts an external `(fundSign, fundE6)` only with `fundingCfg != 0`,
bounded by `maxFund8hBps·dt` and the remaining move budget (:894-950). 08abab6 #25.1 fixes the
adapter's inverted gate and adds the `dt` clamp (`OracleAdapter.lean:606-637`). Ours is the
premium/skew rate computed by the wrapper, with `|rate| <= max_abs_funding_e9_per_slot` per accrual
step (`v16.rs` funding checks in `accrue_asset_to_not_atomic`) and the price and funding budgets
validated together by the solvency envelope (`validate_exact_solvency_envelope`). A zero cap means no
funding. Spec-compliant alternative: take the rate as an oracle-authority input with upstream's cap
(Khubair Q3; it makes the keeper a trusted rate source).

**D12. The matcher execution band is not tied to `imBps - mmBps`, and reduce-only fills are banded.**
Upstream caps the open spread at `openCapBps = imBps - mmBps` (:1218-1227, passed to matchers) and
exempts reduce-only OracleAmm fills from the band (`dcf6996`). Ours bands every matcher fill at the
per-asset `exec_band_bps` (default 500, max 10,000; wrapper tag 93). The band has a different job
here: the engine uses `exec_price` only for trade notional and fee, and a position opens at the mark
through K. A fill 5% above or below the mark leaves both accounts' capital and PnL exactly as a fill
at the mark does (measured 8 Dec 2026 on e0f4a026). So a matcher's spread cannot cost a trader
margin at entry, which is what upstream's `imBps - mmBps` cap guards. A matcher can charge a trader
only through the fee channel, bounded by the engine's `max_trading_fee_bps` and the wrapper's
per-asset `max_requested_fee_bps`. Spec-compliant alternative: refuse `exec_band_bps > im - mm`
for opens and unband reduce-only fills (wrapper). Not needed for value safety; the reduce-only
exemption stays a product question (rebase plan R10).

**D13. The liquidation fee is a clamp, charged only out of capital.** Upstream charges
`min(notional·liqFeeBps, freeCap + lockedMm)` (`handleLiquidate`). Ours is
`clamp(ceil(N·bps/1e4), min_liquidation_abs, liquidation_fee_cap)` (`liquidation_fee_for_close`),
charged as `min(fee, capital)` and not at all on negative PnL (`kernel_charge_account_fee`), after
principal settlement. The config envelope also refuses fee settings that do not fit inside maintenance.
The property upstream wants (a fee never becomes bad debt) holds: the fee never creates or grows a
shortfall (`tests/r4_liquidation_fee_never_grows_shortfall.rs`, percolator#422). Spec-compliant
alternative: none needed.

**D14. Both Recovery-leg exits (tag 130 and the owner's tag 43) settle every other leg in place; upstream
requires same-slot freshness.** Upstream 08abab6 (#25.2, :1875-1887 with `checkAllLegsFreshLoop` :341-357)
refuses a shortfall-producing Op 13 unless every other open leg was refreshed in the same slot and its
market passed. Public issue percolator-lean #34 shows that check can block clearing a cross-margin
account's dead leg. Our tag 130 (since percolator#421) runs the refresh crank's own all-legs K/F
settlement before charging the shortfall; all assets live in one market account, so this needs no other
account and no fresh oracle. Departures, each deliberate:
1. Settle in place instead of refusing (no #34 liveness gap). Spec-compliant alternative: copy upstream's
   freshness refusal.
2. The settle is unconditional (whenever another leg is open). Lean runs its check only when the cleared
   leg leaves a shortfall (`sf > 0`). Settling a leg's K/F is what any crank may do at any time, so in
   market Live the result equals the honest order (refresh, then exit); the unconditional form only
   removes a branch.
3. Lapsed backing buckets the settle reads are expired in the same call, all of them (bounded by the
   account's source-domain cap). Upstream's engine expires one bucket per call (c09d4575) to bound CU; here
   one call is needed for the exit to stay one call. Measured (item 5): 3 lapsed buckets expired in the
   exit, with pending B on 3 legs, is 350,347 CU (tag 130).
4. Tag 43 (owner forfeit, `RecoveryLegExitV16::Forfeit`) with another open leg settles the account first
   (council percolator421 HIGH: before, the owner could forfeit first and keep a stale other-asset gain
   while asset 0's insurance / B paid the dead leg's shortfall, 64,909 in `r2d`). If the dead leg's own
   K/F net is a loss, every leg is settled the ordinary way, this one included (any crank may do that, so
   the result equals refresh-then-forfeit bucket for bucket, `r2p`). If it is a gain, every OTHER leg is
   settled and the dead leg's gain is then forfeited (`r2f`), except the part the account needs (item 6).
   Lean has no separate owner
   forfeit (its only dead-leg exit, Op 13, covers every leg); Toly's Rust `forfeit_recovery_leg_not_atomic`
   (av/master) settles only the dead leg and has the gap. A single-leg forfeit is unchanged. Tag 43 does
   this in market Live and market-wide Recovery (RC20-1, council rc-eng421-f). It used to be Live-only on
   the grounds that Resolve settles every leg next; that was wrong, because the forfeit spends insurance
   before Resolve: with the owner's other-asset gain unsettled, asset 0's insurance paid 1,663 in market
   Recovery vs 0 in Live. In market Recovery a refresh crank settles K/F the same way, so for K/F the
   result equals the honest order; with pending B there the crank returns LockActive and refresh BStale,
   so no honest order exists to compare, and the result equals Live
   (`rc20_market_recovery_tag43_settles_other_legs_like_live`, each of its 3 shapes red on e2f1035b;
   `rc23_chunked_tag43_*`, caller B budgets 1..10,000, Live and market Recovery). In market RESOLVED
   (RC25-1, council rc-eng421-fc; replaces RC23-1) tag 43 is REFUSED for an account with any other active
   leg, before any state change: the engine returns `V16_RESOLVED_FORFEIT_OTHER_LEGS_OPEN`
   (= `V16Error::InvalidLeg`, an existing variant so exhaustive wrapper matches keep building) and the
   wrapper checks the same case first and returns Custom 164 `ResolvedForfeitOtherLegsOpen`. Resolved
   legs settle only through CloseResolved (`settle_resolved_account_kf_not_atomic`), which settles every
   leg of the account together, so CloseResolved is the exit there and the refusal removes none. RC23-1
   instead skipped the settle and forfeited only the dead leg; with a dead-leg loss beyond capital and an
   unsettled gain on another asset, the shortfall was charged to the dead asset's insurance (1,663 /
   101,663) or, with no insurance, to the opposite side through B, while CloseResolved then paid the
   owner's other-asset gain in full. Tag 43 + CloseResolved is therefore NOT equal to CloseResolved alone
   when tag 43 runs; it is refused instead (`rc25_dead_loss_other_gain_all_modes`, funded and zero
   insurance in Live, market Recovery and Resolved; `rc25_att_*` / `rc25_risk_*`, the council PoCs; all
   red on ad9db769). A single-leg tag 43 in Resolved is unchanged. Tag 130 stays Live-only.
5. Residual (not closed by this rule): each other leg is settled at that asset's last ACCRUED K/F, not at
   a same-slot price. A move on another asset since its last accrual is not seen by the exit; it is
   counted at that asset's next accrual. If such a move is a gain for the owner, the exit can charge
   asset 0 up to that unaccrued gain more than an exit after accrual would (council percolator421
   finding 2: boring_57's own shape, 64,909 vs 0 / 14,909). The bound is the per-slot price-move cap times
   the slots since that asset's last accrual times the leg's size. The engine does not require
   accrual, because requiring it is the #34 gap (a dead or slow oracle on one asset would block another
   asset's exit). The wrapper closes most of it (RC7 + RC15-3, percolator-prog#828): before tag 43 and
   tag 130 it accrues every other asset the portfolio holds a leg in to the current slot, as crank
   observations do, up to 4 capped passes per asset, and it never refuses (an accrual error restores
   that asset's bytes and moves on). Per oracle mode: EWMA_MARK / AUTH_MARK (keeper-pushed) and a
   Hybrid feed past soft-stale accrue from the stored target; a Hybrid feed before soft-stale accrues
   from its oracle accounts when the caller appends them (trailing accounts, found by the first feed
   key) and is skipped otherwise; a plain external feed is skipped (a crank without its oracle would
   only re-stamp the stored price). On tag 43 the skip is caller-selectable: the owner
   chooses whether to append a pre-soft-stale Hybrid feed's oracle accounts (tag 130 likewise for its
   caller). Still open: a skipped asset, and a gap longer than 4 x `max_accrual_dt_slots`. Worst-case CU
   at 4 held assets (the wrapper's cap, `WRAPPER_MAX_PORTFOLIO_ASSETS`) is printed by #828 CI
   (`[r4-cu]`, local LiteSVM at this head): 3 other assets 4 slots behind: tag 130 238,940 / tag 43
   234,721; plus pending B on all 3 other legs (a bankrupt short liquidated on each): 336,867 / 331,338;
   plus 3 lapsed backing buckets that the exit itself expires (RC23-4): 350,347 / 344,818. One call each,
   about 4x under 1.4M. Spec-compliant alternative: refuse unless every other asset was accrued in this
   slot.
6. Fork departure for safety (RC7, council rc-eng421-r2 finding 1): when the dead leg's K/F net is a gain,
   tag 43 forfeits only the part the account does not need. The part covering its own deficit (negative
   PnL principal cannot pay, plus the leg's pending B loss) is credited the ordinary way
   (`forfeit_gain_needed_for_own_deficit`). Before, a bankrupt owner's forfeit dropped the whole gain and
   the deficit it would have covered went to other users (case 2d': 64,909 on asset 1's B_short vs 0 in
   the honest order); the forfeit cost the owner nothing. A solvent account still forfeits the whole
   gain. Applies to every forfeit (single-leg too: the same hole through the leg's own B loss). Toly's
   Rust `forfeit_recovery_leg_not_atomic` (av/master afdadeca src/v16.rs:25326) forfeits the whole gain;
   a user-story issue is drafted for Khubair, not filed. Spec-compliant alternative: none that keeps
   other users whole.
7. Every other leg is settled FULLY before the exit, pending B included (RC15-1, council rc-eng421-r3c,
   two vetoes). With K/F only, another leg's pending B loss (social loss from a bankrupt counterparty)
   sat outside the account's PnL, so item 6 kept nothing and that B later landed on other users (risk
   k=14: 35,456 booked on others vs 0 in the honest order; attacker B-only: L -11,309..-49,998). Tag 43
   and tag 130 now run the SettleB crank's own step on every other leg (one chunk of the caller's B
   budget per leg); an unfinished chunk returns progress with the dead leg untouched and the next call
   continues. Matches Toly 08abab6 (every leg current before the clear). Pinned by
   `r3c_risk_other_leg_pending_b_loss`, `att_r3c_b_only_bankrupt` and `r2q_*` (red on b96750f7), and `r2p_*`
   now draws a bankrupt short on a LIVE leg. The prelude's exhausted-side normalization (a legacy residue on
   another leg is moved into the reset epoch first, as the refresh crank does) is pinned by `r4_m4_*`
   (kills mutant M4).
   Owner-only residual (attacker note 6, A1-38): a gain credited onto negative PnL is cut at the deficit
   (the A1-38 gain wipe, fixed by percolator#429, not here). A stale tag 43 can therefore lose a different
   gain of the owner's than the honest order; nobody else is charged (`att_r3c_note6_*`). With #429 merged
   the strict comparison passes (`att_r3c_other_leg_pending_b_not_counted_as_own_deficit`, ignored here).
8. Interaction with S1(a) (percolator#431, Lean 74d0e1b; spec 11.2 S1a-1..8), round 8. S1(a) gates the
   liquidation unilateral close, the only path that removes the OPPOSITE side's effective OI
   (`reduce_matching_open_interest_for_unilateral_close`) and so moves `A`. Neither exit takes that path:
   the dead leg leaves through `clear_forfeited_leg` or `retain_leg_as_pending_obligation`, which remove
   only the leg's own-side effective OI (`remaining_effective_oi_for_leg`), and a residual goes to
   insurance, then the opposite side's B index, never `A`. The other-leg settle (items 4 and 7) is the
   refresh crank's settlement and moves no OI. So:
   - a dead leg at unit `A`: the exit leaves every `A` at `ADL_ONE` and the opposite side's effective OI
     unchanged; S1(a) has nothing to admit or refuse (the exit is not a solvent close at unit `A`);
   - bankrupt cuts: a residual the exit cannot book is CommitRecovery / close-ledger debt (B), not a
     mode-0 cut, so it never takes an asset below unit `A`; another leg already below unit `A` (an
     S1(a)-admitted bankrupt cut) is settled at its effective quantity and every `A` and OI stays where
     the cut put it;
   - D24 arming (S1a-7) reads `A < ADL_ONE`, so an exit never arms or advances an episode.
   Pinned by `tests/r8_s1a_x_r2_exit_cross.rs`: `r8_i1_*` (dead leg at unit `A`; tag 43 Live, tag 43
   market Recovery, tag 130 Live; funded and zero insurance; 18 runs) and `r8_i2_*` (asset 1 cut to
   `A_long` = 0.5 by a bankrupt liquidation first; 42 runs). Both are red under a mutant that makes the two
   detach helpers cut the opposite side by half the leg (`cross-mutant-red.txt`). The S1(a) refused-plan
   fingerprint and the crank's leg selector touch liquidation plans only; the exits do not read them.
Pinned by `tests/r2_cross_margin_dead_leg_clear.rs` (r2a-r2f), `tests/r2_dead_leg_exit_multi.rs` (r2g two
lapsed buckets for both exits; r2p proptest: a stale exit charges every asset's insurance budgets and B
indices, and every other account, exactly what the honest order expire / refresh / exit charges, for tag 43
and tag 130; a tag-43 gain forfeit never leaves L a larger deficit) and `tests/r2_forfeit_own_deficit.rs`
(r2o: the council's 2-/3-asset cases incl. 2d', red on 68286c06).

**D15. No `K_SCALE`.** Upstream divides settlement by `POS_SCALE·K_SCALE` to stop post-ADL rounding
bleed (`d6d9c11`, boring_52). Our K is exact (`price_delta·A`, `ADL_ONE = 1e15`) and each settlement
carries its remainder (`k_rem_num` / `f_rem_num`). Measured bleed is 0 atoms over 2,000 +-step cycles
after a non-exact haircut (`tests/r5_post_adl_reduced_side_bleed.rs`, percolator#423).
Spec-compliant alternative: none needed.

**D16. A flat, zero-capital deficit is written off whether or not the account is locked (audit3 R1,
10 Dec 2026).** Section 6 step 7 runs inside the principal-settlement core (`flat_zero_capital_deficit_is_writable_off`,
`resolve_flat_unattributed_deficit_locally`): a Live account that is flat, has capital 0, PnL < 0 and no
open close ledger has its recorded live loss domain charged first (insurance, then B, D8), and the rest
is set to zero with no value moved. Before R1 this needed the unattributed-loss lock, so unlocked
shapes reached by a tag-104 side reset (C4), a B settlement that detaches a prior-epoch leg (C5) or a
matched close (C2) kept `negative_pnl_account_count` at 1 and latched the h-lock in Live. Departure:
step 7 calls `absorb_protocol_loss` (the global insurance fund). Here insurance is budgeted per
domain, so a deficit with no chargeable domain charges none and the winners carry it through the
haircut, as at resolution (upstream 228d9b3f) and as D8 already does for the locked shape. Upstream's
write-off (D8 row) has no lock condition either, so the lock condition was the outlier. Proofs
restated to this behaviour: `proof_v16_negative_pnl_settlement_consumes_principal_before_residual`,
`proof_v16_inductive_settle_negative_pnl_preserves_senior_solvency`,
`proof_v16_loss_senior_fee_ordering_consumes_kf_loss_before_fee`, `proof_gh292_*`. A partial
principal payment leaves capital 0 and the next touch writes the rest off. Spec-compliant
alternative: charge the global insurance balance first (needs a domain-free insurance draw).
Restated proofs (round 3): the three settlement harnesses keep capital > 0 (two stub the write-off
with an assert, unreachable there) and the capital == 0 point is `proof_a3_r1_*`.
Divergence from upstream: upstream's h-lock is set-only in Live; this fork already clears it through
`try_clear_bankruptcy_hlock_if_healthy` (P2b L1), so here the write-off can release it in Live once
the other conjuncts hold, where upstream releases it only at resolution. Known limitation: a Domain(d)
record that survives a side reset or epoch detach (the C5 shape) charges d's current winners, who
may be new-epoch holders; value is conserved, only the absorber can be the wrong cohort. Follow-up.

**Upstream changes with no counterpart here.**
- The bad-debt buffer's orphan sweep at resolve (U8) and Ops 24/25: only with D8's alternative.
- The Op 18 tombstone deleted: tag 13 `CloseSlab` already closes a drained Resolved market in one step.
- OracleAmm `lpPfl` pin (#30): our matcher pins its LP (`percolator-match` `vamm.rs`, `lp_pda` checked on
  every call) and the wrapper binds the matcher triple to the LP's signed config and sequence.
- Lean opcode numbers, `EvtTag`s and Lean account layouts: no v2.2 program, SDK, keeper or indexer reads
  them. Always write "Lean Op N" vs "tag N".
- `MainnetFacts` removal and the proof-only commit `3b01d8a`: proofs only.

### 11.2 A1-04: S1(a) bankruptcy-only ADL (port of percolator-lean 74d0e1b, 8 Dec 2026)

Upstream `handleLiquidate` (74d0e1b, unchanged at 08abab6 :1737) requires `mode == 1 || shortfall > 0`:
the proportional OI cut that derives `adl < ADL_ONE` (mode 0) runs only on a bankruptcy, and a solvent
liquidation must be the mode-1 takeover, which leaves `oi`, raw basis and `adl` unchanged. Lean has no
unilateral solvent close; owner exits are bilateral trades. `Promises.adl_only_on_own_market_bankruptcy_and_
value_bounded` proves `adlTriggered -> shortfall > 0` on every step. Here a unilateral close
(`reduce_position`) lowers the opposite side's `A`, and `require_asset_risk_change_allowed` then refuses every
open until a side is flat (findings-vs-v22 A1-04: one unit of tag 44 was enough).

**Rule (this engine).** A solvent unilateral close may not take an asset out of unit `A`
(`kernel_s1a_unilateral_close_admitted`, `require_s1a_unilateral_close_admitted`). It is checked before the
two production closes that can start from unit `A`: the owner's tag 44 (`rebalance_reduce_position_not_atomic`,
never a bankruptcy close) and a liquidation close the counterparty does not take. A refused close returns
`NonProgress`. The matched close against the bound counterparty (`try_reduce_position_matched`, bigtest
finding 2) is the mode-1 analogue. Tests: `tests/a104_s1a_bankruptcy_only_adl.rs` (RED on fe3927ec),
`tests/a104_s1a_rc1_atomic_per_leg.rs` (RED on 3c6a5a2c), `tests/bigtest_f2_liquidation_adl_latch.rs` (updated).

**Per leg, as Lean (RC1, council port74d r1 HIGH 2).** Lean's `shortfall` is the closed leg's own loss beyond
its own pnl, the free capital and that leg's `lockedMm` (`settleAndRefreshLeg` / `settleFirewallLoss`); another
leg's loss never makes it bankrupt. Here realized losses sit in the account-global `pnl` with the loss domain on
record, so a liquidation close is "bankrupt" for S1(a) exactly when the account is short after principal
(`pnl < 0`, `|pnl| > capital`, measured before the fee, as Lean measures `shortfall` before its fee) AND the loss
on record is the closed leg's own domain (`kernel_s1a_closed_leg_own_shortfall`). An UNLOCKED account's deficit
was realized while it held one leg (a loss beside a second leg sets the lock) and liquidation charges it to the
closed leg's domain, so for an unlocked account an untagged record also counts as the closed leg's own; a record
naming another domain never does. Departure S1a-8 (below): Lean's firewall is per leg (`lockedMm`); here the
capital that absorbs the loss first is the account's whole capital. Being locked is not enough: a
locked multi-asset account's close of a leg whose market had no loss of its own is refused at unit `A` (or taken
by the bound counterparty, Lean mode 1); it never cuts that market's `A`. A deficit on record as
`Unattributable` on a LOCKED account (more than one domain) is no leg's own shortfall, so its unilateral closes are refused at unit
`A` the same way (they still run inside an episode or as a full drain, S1a-2/3). Cost: such an account is
closed through the bound counterparty (the tag-5 crank with the vault LP); without one, its legs, its deficit
and the bankruptcy h-lock it holds wait for an episode or a counterparty
(`gh292_att_bprime::att_writeoff_hlock_pinned_by_honest_open_winner` closes it through the counterparty). Lean has
no such account: its per-leg firewall writes a leg's shortfall off at that leg's own settlement. *Cost (RC9 5).* While
such an account keeps open legs at unit `A` with no counterparty able to take them, its deficit can keep growing
with the mark, it is never charged to any domain, and the group-wide bankruptcy h-lock it holds keeps LP and
insurance withdrawals blocked for the whole group until the legs close (counterparty, an episode, or a drain) and
the flat GH#292 write-off runs. Production-entry test (no exempt entry): `gh292_att_bprime::
rc9_unattributable_locked_deficit_production_path` (both unilateral closes refused and byte-identical, deficit and
h-lock kept, both legs taken by the counterparty, flat write-off, no `A` move). Keeper alert: open gate (3) below.
The crank prefers the leg S1(a) admits (`kernel_auto_crank_liquidation_slot_s1a`), so a locked account's own-loss
leg is liquidated first instead of the crank picking a riskier leg it would refuse on every call. RC9 4: when the
crank carries the bound counterparty, it prefers a leg that counterparty can take whole (same read-only
predicates as the close: `counterparty_eligible_for_matched_close`, `matched_close_possible`) over every other
leg, so on a multi-asset group a solvent account whose riskiest leg is on another asset is liquidated on the LP's
asset instead of being refused on every crank (`a104_s1a_rc1_atomic_per_leg::
rc9_crank_prefers_the_leg_the_bound_counterparty_can_take`, RED on f65c93df). RC14 6: a leg counts as one the
counterparty can take only if the counterparty is also usable (`matched_close_counterparty_usable`, audit3 C2: equity
>= 0 at the mark, read on committed state); the close drops an underwater counterparty and falls back to the
unilateral close, so without this an underwater bound LP pinned the crank on a leg S1(a) refuses and starved an
admissible bankrupt leg on another asset (`rc14_crank_skips_an_underwater_bound_counterparty`, RED on 8122d571).
RC24 1 (council rc-port74d-f finding 1): both preferences are read at the size the close will actually take
(`liquidation_close_size`, the close path's own sizing, on committed state), not the whole leg, and the matched
one also applies the close path's gate (a clean unlocked close, or a locked close of a leg whose own domain is not
short). A whole-leg reading marked a leg admitted whose partial close S1(a) refuses (a full drain at full size)
and missed a counterparty whose leg covers the partial close but not the whole leg, so the crank kept choosing a
refused plan (`rc24_crank_sizes_the_matched_preference_at_the_close_size`, `rc24_crank_never_refuses_while_a_close_is_admitted`,
both RED on 9460c40b; `v16_spec_tests::issue176_*` now expects the admitted smaller leg). When no close is admitted
anywhere (solvent at unit `A`, no counterparty able to take it), the crank still refuses: that is S1(a). RC24 2
(finding 2): when the crank's plan is a liquidation and the bound counterparty's cert is not current, the crank
refreshes it (`refresh_bound_counterparty_not_atomic`) and classifies again, so the usable test reads the state the
liquidation sees; an unsettled counterparty loss no longer makes the crank choose a leg the close then refuses
(`rc24_crank_refreshes_the_bound_counterparty_before_it_classifies`, RED on 9460c40b). Other plans never touch it.
The wrapper calls the same refresh before it snapshots the counterparty for its tag-5 guard (S1a-6).

**A refusal moves nothing (RC1, council port74d r1 HIGH 1).** Admission is decided read-only before the first
value mutation of the close (locked pre-charge, fee, principal, insurance, B, position), from the same inputs
(`matched_close_possible` is the exact predicate `try_reduce_position_matched` applies). As in Lean, the account
is first refreshed (Lean settles the leg before its `require`); a refused liquidation leaves exactly that refresh
(and, when a counterparty was offered and eligible, the counterparty's refresh), which any keeper may run, and nothing else: no fee, principal, insurance, B, position, `A` or OI (tests compare
the whole state with a copy taken before the call, refreshed on the copy, never restored). The tag-5 crank plans
`Liquidate` on a certified account; the wrapper (percolator-prog#837) COMMITS the refresh a refused plan leaves
(departure S1a-6 below). The late check stays as a hard check on the same predicate (defence in depth) and, with
the preflight/close agreement checks, fails in release builds with `InvalidLeg`, never `NonProgress` (RC9 2): it
runs after the fee, so no caller may ever commit it as a refusal.
Tag 44 decides S1(a) on the committed leg before its settlement writes the account (settlement moves no `A` or
OI); the late check stays. Its refusal is also an instruction error, so the wrapper reverts that transaction.

**S1a-1. Error name.** Refused with the existing `NonProgress`; upstream uses `invalidParams`. A new variant would
break the wrapper's exhaustive error map. ABI unchanged.

**S1a-2. Inside an ADL episode the unilateral close still runs.** With either `A` already below `ADL_ONE` (after
this port only a bankruptcy gets there), tag 44, an unmatched liquidation and tag 104 still close
unilaterally. Matcher closes revert in that state (the LP's leg would grow) and the app routes exits to tag 44,
so refusing would trap holders. The close drains an episode a bankruptcy started; it never starts one.
Spec-compliant alternative: a takeover / matched exit that works inside the episode (Lean's mode 1 does).

**S1a-3. A close that drains the opposite side to zero is admitted.** That is the full-drain side reset (both
sides reach zero and reset), not a lingering haircut; opens resume once the reset finalises (keeper refresh +
`finalize_side_reset`). Lean returns to unit the same way (`r' = 0 -> ADL_ONE`).

**S1a-4. A solvent liquidation needs the bound counterparty (decided strict, lead 9 Dec 05:33 under the owner's
delegation; rc1210 RC1).** Upstream's mode 1 is a
takeover by any liquidator that signs and posts IM. We have no takeover; the only mode-1 path is the matched
close against the market's bound vault LP, which only the crank passes and which needs an opposite LP leg at least
the size of the close. When it cannot take the close, the solvent liquidation is refused (upstream's rule)
instead of haircutting the other side, so on a market with no bound vault LP, or with the LP on the victim's
side, a below-maintenance account waits until it is bankrupt (then mode 0 runs as before). Spec-compliant
alternative: port Lean mode 1 (a liquidator-takeover instruction). The refusal cannot stall the crank: the
crank plans `Liquidate` only on a current certificate and the Refresh crank still certifies a liquidatable
account (`a104_refused_solvent_liquidation_leaves_the_market_live`, asserted).

*Cost.* With no usable bound vault LP (no LP, LP flat or on the victim's side, LP leg smaller than the close,
LP stale or locked, or the keeper flag off) a solvent account below maintenance waits until it is bankrupt.
The bound vault LP holds ONE net leg per asset, so every account on the LP's own side, and every account on an
asset the LP is not bound to, is in this case: it has no solvent liquidation at all. The maintenance buffer then
protects nothing. Its bankrupt close is the Lean-admitted mode-0 cut (own shortfall > 0) and puts the asset in
ADL reduce-only (opens `AdlReduceOnly`) until a side is flat. A large bankruptcy makes that deeper (Risk PoC
below); a small one (a minimum-size leg) costs its owner only that leg's margin. Since RC9 1 (council
rc-port74d-r2 finding 1) EVERY bankrupt cut below unit `A` arms the wrapper's D24 episode (tag 104; the 99 %
arming threshold `ADL_WIND_DOWN_A_THRESHOLD_BPS` is now 10 000 bps, i.e. any `A < ADL_ONE`), so the open freeze
is bounded by the episode bound (default `ADL_WIND_DOWN_DEFAULT_MAX_EPISODE_SLOTS` = 9 000 slots, about one
hour, tag 105 can only shorten it) plus the keeper's tag-104 wind-down of the remaining legs at the mark; then a
side is flat, it resets and opens resume (wrapper PoC `v22_fill_events::
rc9_min_leg_on_the_lp_side_bankrupt_close_arms_the_episode_and_opens_resume`). The price of the bound: the
#554 shape is back at the cost of a bankruptcy. Anyone who lets a small leg go bankrupt arms an episode, and after
the bound every remaining leg on that asset may be force-closed at the mark by anyone (no fee, at the mark, the
engine still refuses a deficit account). Before RC9 1 a shallow cut never armed, so a dust bankruptcy left the
asset reduce-only with no bound. Council port74d
Risk PoC (`seats/risk/risk_seat_port74d.rs`): a clean 0.14-unit partial close with `A_short` 0.976 (old
behaviour) becomes, five 1% steps later, a full 3-unit bankrupt close booking 2631 of loss with `A_short` 0.5,
opens `AdlReduceOnly`, and the bankruptcy h-lock blocking insurance withdrawals until it clears. The LP, Trader
and Attacker seats reproduced the same shape. The vault LP's own portfolio is never solvent-liquidatable
(it cannot be its own counterparty). Lean avoids this with a mode-1 takeover by any liquidator; porting that
is post-RC.

*Cost to the vault LP's depositors (RC14 4).* The bound vault LP is the only solvent-liquidation counterparty.
It takes a liquidated leg at the mark with no discount and no share of the liquidation fee (the fee goes to
insurance), so it is not paid for the adverse selection of taking positions exactly when they are failing; the
matched close only ever shrinks the LP's own net leg (it needs an opposite LP leg at least the size of the close),
so it never loads the LP up. Its leg is haircut by `A` like every other holder's on a bankrupt cut on its side, and
after an episode bound (S1a-7) anyone may force-close its remaining leg at the mark, ending its spread income on
that asset until it re-quotes. Depositors carry these through NAV; the vault docs state them
(percolator-prog `docs/v22-vault-lp-depositor-costs.md`).

*Deploy gates (devnet RC and any later cluster; also in the wrapper's v2.2 release checklist and
percolator-ops deployments.md).* (1) The keeper runs with `KEEPER_V22_LIQUIDATE_MATCH_VAULT_LP=ON` wherever this
engine runs, so every liquidation crank passes the bound vault LP. (2) Every RC market has a bound vault LP. This
is a gate; "liquidity on both sides" is NOT something we claim: the LP holds one net leg per asset, so accounts on
its side (and on unbound assets) carry the cost above. The keeper keeps cranking tag 104 so an armed episode
winds down at its bound. (3) OPEN, not implemented: the keeper alerts on an account that stays liquidatable while
its crank returns `EngineNonProgress` (an S1(a) refusal; since #837 the crank commits that account's refresh, so
nothing needs skipping), and on an account holding the bankruptcy h-lock with an Unattributable deficit.

**S1a-5. Tag 44 at unit A is refused (decided strict, lead 9 Dec 05:33; rc1210 RC1).** The owner's matcher-free
exit works only inside an episode (S1a-2) and for a full drain (S1a-3); otherwise owners close through the
matcher, as in Lean. Not in Lean, so no spec-compliant alternative beyond this; an optional follow-up is tag 44
matched against the bound vault LP. Error mapping: the engine returns `NonProgress`, the wrapper maps it to
`EngineNonProgress` (Custom 22). RC14 5: the wrapper's error table names Custom 22 on a tag-44 close at unit `A`
"close via the market maker" (percolator-prog `docs/errors.md`, `PercolatorError::EngineNonProgress` doc); the
SDK/app copy and the matcher routing are a follow-up (not in this PR); until they ship the app shows the generic
error.

**S1a-6. A refused Liquidate plan's refresh is committed (wrapper tag 5, percolator-prog#837; recorded lead
decision RC9 3).** In Lean a failed `require` aborts the whole step, refresh included. Here the tag-5 crank of a
liquidatable account is the keeper's only refresh of it (the Liquidate plan outranks Refresh), and the engine
refreshes the account (and an offered counterparty) before it decides S1(a). Reverting that refresh would leave
the account K/F-stale and the asset loss-stale, so every open would fail with `EngineLossStale` (121): A1-04 again.
So tag 5 commits it, guarded twice (RC9 2, RC14 7):
- Engine (exact): `liquidate_account_inner_not_atomic` fingerprints, right after the refreshes, the group header
  (vault, insurance, `c_tot`, rent and h-lock counters), the account's and the used counterparty's capital, pnl,
  fee credits, lock, loss record, close progress and active legs, and every asset the account holds a leg on (`A`,
  OI, B, epochs, side modes, booked loss). A `NonProgress` from the close that finds any of it moved is returned as
  `InvalidLeg`. This is the layer that covers pnl: only the engine knows where the refresh ends.
- Wrapper (from outside the engine, which cannot separate the refresh's K/F settlement from other pnl moves): the
  crank reverts (`EngineInvalidLeg`) unless the positions of the target and the counterparty, every asset's `A`,
  OI, B, epochs, side modes and booked-loss fields, the market vault, and the fee credits of the target and the
  counterparty are unchanged, and insurance, `c_tot` and the two capitals moved only by the rent the refreshes
  settled (target capital drop + counterparty capital drop = insurance gain = unrouted rent gain = `c_tot` drop).
  RC24 2: the wrapper first refreshes the bound counterparty (`refresh_bound_counterparty_not_atomic`) and only
  then snapshots it, so an unsettled counterparty loss realized by that refresh is not read as a refused plan
  moving money (it reverted every crank until someone refreshed the LP).
Each layer is driven alone with test-only fault switches (`s1a_fault_injection`, feature
`s1a-exempt-test-support`): engine `a104_s1a_rc1_atomic_per_leg::rc14_*` (late check, both agreement checks, the
fingerprint; red under the council's mutant M1 and under a fingerprint-off mutant), wrapper
`v16_wrapper::rc14_tag5_*` (the engine falsified to the r1 bug shape: a fee-moving `NonProgress`; the wrapper
reverts it). Wrapper test on the real path: `p3_vault_lp::f2_tag5_without_the_vault_lp_is_refused_and_the_asset_stays_open`
with a nonzero liquidation fee.

**S1a-7. Any bankrupt cut below unit `A` arms a bounded wind-down episode (wrapper, percolator-prog#837 RC9 1;
lead RC14 1; Needs Khubair, recommendation: accept).** `ADL_WIND_DOWN_A_THRESHOLD_BPS` is 10 000 (was 9 900),
so any bankrupt cut that leaves `A < ADL_ONE` arms the D24 episode. The episode is armed (its clock starts) at
the first tag-104 crank of the asset after the cut, not by the cut itself. The trigger is `A` below unit, not an
uncovered loss: a bankrupt close whose residual insurance covers in full still cuts `A` (the unilateral close
removes opposite effective OI) and arms the episode too. Lean: `writeOffShortfall` latches
`deficitMode` on any bankrupt shortfall (d5d3ee7 Program.lean:602-606; 74d0e1b :544); at 74d0e1b opens are then
refused with no bound; at d5d3ee7 anyone may `StartWindDown` while `deficitMode != 0` (:1968-1974), after the exit
window every leg is cleared at the mark and the market resolves terminally. Here: opens are refused
(`AdlReduceOnly`) for at most the episode bound (default 9 000 slots, tag 105 can only shorten it), then anyone may
force-close the asset's remaining non-deficit legs at the mark with no fee (lag and barrier guards; a deficit
account is refused), a side goes flat, it resets and the market reopens. Same trigger as Lean, milder outcome (the
market lives on). Cost: one small bankruptcy (about one minimum leg's margin) force-closes the whole asset book
once per episode; griefing, no value extracted beyond the mark (council rc-port74d-r3 owner check). Upgrade note:
assets already at `0.99 <= A < 1` when this threshold lands arm at once (release checklist).
Lean's exit condition (74d0e1b `Program.lean:1879`): `deficitMode` clears only when both raw bases are zero and
`totalPosPnl` is zero, i.e. the market is flat and every winner is paid. Here the exit is a side going flat,
the side reset, and `A` back at `ADL_ONE` with both sides `Normal`; opens then resume. Owner decision, 13 Dec 2026:
accepted for this RC. Open risk, stated plainly: the cost to trigger an episode on a busy market has not been
measured (the "about one minimum leg's margin" above is a design estimate, not a measurement). User cost: a
force-close at the mark can close a trader who would have topped up, at the loss then marked. User text:
percolator-prog `docs/v22-adl-wind-down.md`.

**S1a-8. Loss absorption is account-global, not per leg (RC1; numbered RC24 3).** Lean's firewall burns a leg's
loss against that leg's own pnl, the free capital and only that leg's `lockedMm` (`settleFirewallLoss`, D9 in the
table above). Here every realized loss lands in the account-global `pnl` with its loss domain on record and is
absorbed by the account's whole capital (cross-margin). S1(a)'s per-leg `shortfall` is therefore emulated from the
record (`kernel_s1a_closed_leg_own_shortfall`: short after principal AND the record names the closed leg's own
domain). Effects: a leg can be "short" only once the whole capital is gone (later than Lean, where only its
`lockedMm` stands behind it), and a locked account whose deficit was realized on another domain, or on more than
one, has no own-short leg (its unilateral closes wait for a counterparty, an episode or a drain; cost stated above).
With S1a-1 to S1a-8 the departures of this port from Lean 74d0e1b S1(a) are complete.

**Test support.** Suites that need an ADL state only as a fixture call `*_s1a_exempt_not_atomic` (feature
`s1a-exempt-test-support`, enabled only by this crate's self dev-dependency; `compile_error!` on
`target_os = "solana"`). Same close code minus the admission check.

**Fronting stays off in the 16 Dec RC (Khubair 8 Dec 04:14).** D1 / D7 stand: insurance never fronts a winner
here (upstream's `maxFrontBps` up to 5000). percolator#419 / percolator-prog#820 (bounded insurance fronting) are
not merged into the RC; the RC ships `max_front_bps = 0`, and the creator-cannot-enable rule is in the wrapper's
launch path (percolator-prog#832). This is a temporary departure from upstream's live fronting.
