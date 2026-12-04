# Open gaps after #402 (24 Nov)

Known, accepted for now, not fixed in this PR. Each needs its own change.

- G1. Insurance-backed same-leg reversal (`source_reclass_same_leg_reversal_insurance_backed`,
  tests/v16_spec_tests.rs). Under upstream 7d2e243d the reversal spends no insurance, so the
  short's regained 5,000 sits in the loss domain at credit rate 0 with no backing while insurance
  keeps its 100,000. The claim is not backed. The test pins this. Nothing upstream changes it
  yet (checked av/master a6c6e9ad).
- G2. Pre-#250 stored rate. `validate_source_credit_state_static` also accepts the pre-#250
  value (see `pre_250_source_credit_rate_num_for_state` for when that ends). percolator-prog
  still computes that value (`expected_source_credit_rate_num`) and should move to the current
  rule; then the acceptance is removed.
- G3. SBF frames. The engine rlib builds for SBF; stack frames are only checked when
  percolator-prog links it (its SBF stack-frame gate). Not run against this head here.
  Run 4 Dec (S1 sync seat, prog f00931f9, cargo-build-sbf 3.1.15 / platform-tools v1.52):
  `settle_resolved_account_kf_not_atomic` was 4,224 B (over 4,096) because the stranded
  placement inlined into it; fixed by `#[inline(never)]` on
  `place_stranded_loser_backing_after_leg_resolved_not_atomic` (now 2,944 B / 1,856 B).
  Closed for this head; re-run when prog re-pins.
- G4. The insurance twin of `v16_live_mark_reversal_unwinds_*` pins 5/3 epoch steps, the
  de-fused signature, so only the counterparty twin (8/4) guards the fused burn. Checked 24 Nov:
  with both call sites de-fused the counterparty twin reads 7 and fails.

Not a gap: percolator-prog depends on the engine with `fork-facade` only and never turns on
`fuzz`, so `pub mod v16` under `fuzz` is not exported to production builds.

- G5. Narrow vs master Resolved netting. #402 ports upstream 78d180f2, which is on
  `upstream/alt/resolved-kf-loss-netting-narrow`, not master. Master has 52659c02 (wider):
  in Resolved mode it keeps partially backed face at any rate strictly between 0 and 1 in
  any domain (`else if !resolved || rate != 0`); 78d180f2 keeps it only in the loss domain
  (`... || (rate != 0 && d == loss_domain)`), burning it elsewhere at its domain's rate.
  Upstream measured the wider form as fairer (close order changes a payout in 4 histories
  vs 101), but it changes two percolator-prog INV-039 mixed-role tests. Everything else in
  the netting/placement functions matches master up to fork adaptations (field names, rent
  epoch, no #458 f-remainder helper, per-leg booking instead of perf 427dc5fc's batch).
  tests/v16_resolved_kf_loss_netting.rs is byte-identical in 78d180f2, 52659c02 and here.
  Decision needed (Khubair): stay narrow, or move to master's rule together with the prog
  INV-039 test change.
