# HYPERDRIVE handoff checkpoint

Status: draft PR open, not ready for review.

Draft PR: https://github.com/ranveersoni98/Xenora/pull/3113 — base `fix/wave101-109-recovery`, head `catminou4:feat/hyperdrive-native-efficiency`, verified open and draft with both campaign commits (`93b35ade9`, `6a7e94aaa`).

## Scope completed locally

- Established isolated worktree `Xenora-hyperdrive` at upstream wave SHA `02bda27dce0fdb2810fbefd6066c3c2d885ff2ea`.
- Verified native Apple M1 Max host, macOS 27.2.1, SDK 27.2 and Rust 1.100.0.
- Checked active overlap: presentation files in PR #2827 and recent DirectStorage/save/Hyperion claims are not touched.
- Continued the live catminou4 performance claim on issue #3012 with a comment narrowing work to native-compute memory movement and synchronization.
- Implemented two small local Metal-compute experiments:
  - repeated-byte output initialization is written directly into idle shared Metal storage instead of first writing a repeated-byte initialization source vector and copying it;
  - batch submission requests a concurrent compute encoder, letting independent dispatches overlap where supported, and encodes barriers only before reuse of a previously written output slot rather than at every independent dispatch boundary.
  - the reserved-vector readback experiment was reverted after noisy measurement showed no benefit; final output vectors remain ordinarily initialized.
- Completed a prioritized, non-exhaustive LARP public issue/PR pass and recorded provenance in `docs/research/hyperdrive/larp-matrix.csv`. No external implementation code was copied.

## Ownership and overlap notes

Touched implementation files are limited to `crates/metal/src/compute.rs`, `crates/metal/src/compute_parts/core_dispatch.rs`, `crates/metal/src/compute_parts/submit_batch.rs` and `crates/metal/tests/native_compute.rs`, plus changelog and HYPERDRIVE documentation. Presentation files owned by PR #2827 are untouched. CPU/DBT and DirectStorage/save paths are untouched.

Issue #2434 already carries a broad catminou4 hazard-tracker claim. This campaign implements only the narrower compute-batch output-slot dependency case and does not claim the general buffer/texture range tracker, render-pass integration or issue closure. No competing contributor claim was found for that narrower experiment; the December 8 coordination question remains part of the record.

## Internal census results

- Pipeline/library memoization, singleflight compilation, binary archives, bounded in-flight submissions and the shared buffer pool already exist; they are not duplicated.
- GPU BC detiling already exists in `crates/metal/src/texture_detile.rs`; the superficially similar external LARP lead is marked duplicate.
- Texture staging already bounds and reuses staging within each call. Per-call staging allocation reuse is a deferred candidate because memory retention and ownership need measurement.
- Render/present binding, pacing and submission reductions remain deferred because native render profiles are absent and presentation ownership overlaps PR #2827.

## Validation recorded

- `cargo check --locked -p xenora-metal`: passed.
- Focused batch tests after the concurrent-encoder change: 8 passed, 0 failed.
- Final-diff broad `native_compute` validation excluding only the inherited flaky fence test: 169 passed, 0 failed, 4 ignored, 1 filtered out. The excluded `render_fence::queue_waits_only_see_enqueued_values` intermittently aborts in Metal with `Completed handler provided after commit call`; the same intermittent abort was reproduced on the untouched baseline, so it is classified as inherited rather than a regression. It is not counted as passed.
- Benchmark harness correctness: every timed fixture reported `benchmarked`.
- `git diff --check`: clean.
- `scripts/test-gpu.sh`: blocked at its first stage by the inherited render-fence flake. Every test before `render_fence::queue_waits_only_see_enqueued_values` passed, including all presentation and compute-batch tests; the script then aborted with the Metal completion-handler assertion already reproduced on the untouched baseline, so remaining stages never ran (`artifacts/hyperdrive/test-gpu-final.log`).

## Evidence limitation

The host was heavily loaded and therefore did not satisfy the idle-machine benchmark rule. Allocation-stage and batch-GPU improvements are directional but not protocol-clean because the host was loaded. The concurrent batch result was consistent and large (batch GPU ratios 0.143/0.142/0.145), yet idle-machine confirmation is still required. No whole-dispatch, frame-rate, thermal or commercial-workload improvement is claimed.

## Gate status

- G00 ownership/base: partial — issue comment posted, draft PR blocked pending explicit commit/push permission.
- G01 sync ledger: partial — repeated fetches recorded; upstream did not move.
- G02 Apple research: completed for the current compute scope, with SDK availability notes.
- G03 LARP research: completed as prioritized/non-exhaustive coverage; limitations recorded.
- G04 baseline correctness/performance: partial — correctness passed, performance contaminated by load.
- G06 memory lifetime controls: targeted native-compute controls passed locally; broader full-target evidence is interrupted by an inherited flaky render-fence abort.
- G07 native GPU exact output: partial — final-diff broad `native_compute` passed 169 tests with one inherited flaky fence test excluded and 4 ignored; `scripts/test-gpu.sh` is blocked at its first stage by that same inherited flake.
- G14 format/lint/check: partial — workspace check passed; rustfmt and clippy are baseline-red in files outside this diff (evidence in `artifacts/hyperdrive/rustfmt-baseline-core.log` and `clippy-workspace.log`); no new diagnostics in touched hunks.
- G15 native ARM64 release: passed on the final diff.
- G16 independent reviews: not completed — requires the two independent reviewers after the draft PR opens.
- G17 final sync/diff audit/handoff: partial — this document plus ledgers; final sync recorded below.
- G05/G08/G09/G10/G13: not applicable to this diff (no CPU/DBT, pipeline-cache, streaming or presentation semantics touched) or not run (10-minute stability) — recorded honestly rather than claimed.

## Gate checkpoint at final local sync

- `cargo check --locked --workspace --all-targets`: passed.
- `scripts/assemble-fixture.sh --check`: passed.
- `python3 scripts/audit/status.py --check`: passed.
- `cargo test --locked -p xenora-semantic-review`: failed in `review::compares_and_runtime_branches_reject_outside_the_contract` (`unwrap_err` saw `Ok([3, 3])`). The identical failure was reproduced on the untouched baseline (`artifacts/hyperdrive/semantic-baseline-targeted.log`), so it is inherited and unrelated to this patch, but it still means the repository gate is red.
- `python3 scripts/audit/runtime_inventory.py --check`: failed because existing Bink service registrations are not reflected in the committed generated inventory; the campaign does not touch loader services. The same stale inventory was reproduced on the untouched baseline (`artifacts/hyperdrive/runtime-inventory-baseline.log`), so it is inherited, but the repository gate remains red.
- `scripts/audit/claims.sh` and `scripts/audit/dependencies.sh`: passed.
- Final-diff ARM64 release build: passed (`artifacts/hyperdrive/release-final-concurrent.log`); `file`/`lipo` report arm64 only and `otool -L` lists Apple system frameworks/libraries only (`artifacts/hyperdrive/release-architecture-final.txt`).

## Next actions

1. ~~Obtain explicit permission before any commit or push~~ — permission granted; draft PR #3113 opened and verified.
2. Rebenchmark the final two-part diff on an idle machine and isolate the concurrent-batch experiment from memory movement.
3. Triage the inherited intermittent render-fence completion-handler abort independently of this campaign diff; `addCompletedHandler` after commit is invalid per Metal and the fence implementation needs its own owner-driven fix.
4. Keep the readback-vector experiment reverted unless a future idle measurement proves a separate benefit that justifies its unsafe surface.
5. Obtain the two independent reviews required by the repository before marking the PR ready.

## Final sync before draft PR

Upstream remained `02bda27dce0fdb2810fbefd6066c3c2d885ff2ea` at every fetch, including the final pre-push check; `git rev-list --left-right --count` reported `0 0`. The campaign diff is therefore exactly comparable to the recorded baseline.
