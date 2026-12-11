# HYPERDRIVE benchmark checkpoint

Environment: Apple M1 Max, 32 GiB, AC power, macOS 27.2.1 (26B131), Xcode/SDK 27.2, Rust 1.100.0, native `arm64`. Base SHA `02bda27dce0fdb2810fbefd6066c3c2d885ff2ea`. Raw outputs are under `artifacts/hyperdrive/` and are not publishable evidence of final performance because the host was heavily loaded.

## Protocol caveat

The machine was not idle. Load averages were about 10.5 during the first baseline run and 18.1-20.9 during paired baseline/after runs, with an unrelated long-running `xenora-loader` process present. Per instructions that process was not terminated. Therefore all timing figures below are exploratory contamination-labeled evidence, not campaign acceptance evidence.

## Compute memory-movement checkpoint

Three alternating baseline/after process pairs, five measured repetitions per fixture size after warm-up, original translated-RDNA compute fixtures. Across the five fixtures and three pairs:

| Metric | Size | Median after/baseline ratio | Interpretation |
| --- | ---: | ---: | --- |
| allocation stage | 1024 words | 0.863 | exploratory reduction in the targeted stage |
| allocation stage | 4096 words | 0.866 | exploratory reduction in the targeted stage |
| whole synchronous dispatch host time | 1024 words | 1.093 | dominated by queue wait and contaminated by load; no host-time claim |
| whole synchronous dispatch host time | 4096 words | 1.096 | dominated by queue wait and contaminated by load; no host-time claim |
| readback stage | 1024/4096 words | 1.101/1.111 | inconsistent with the intended reduction under noise; requires idle remeasurement |

A separate five-pair whole-process `/usr/bin/time -lp` comparison had a median instruction-count ratio of 0.9982 (range 0.9903-1.0022). That is consistent with the targeted copies being a small fraction of the complete correctness-gated benchmark process; it is not a performance claim.

Correctness: every timed fixture reported `benchmarked`. Focused zero/poison buffer-reuse controls passed, and the complete `native_compute` GPU test target passed 170 tests with 0 failures and 4 ignored.

## Logical memory-movement accounting

These counts are derived from the implemented path and exact buffer sizes, not from wall-clock timing. For an output of `N` bytes, the baseline wrote `N` bytes into a temporary vector, then read those `N` bytes and wrote them again into shared Metal storage. The remaining implementation writes the repeated-byte pattern directly into idle shared storage once. Output initialization therefore avoids `2N` bytes of logical host memory traffic and one temporary allocation per output buffer, while the final readback copy is unchanged. At 1,024 words (`N=4,096`) the avoided traffic is 8,192 bytes per output; at 4,096 words (`N=16,384`) it is 32,768 bytes per output.

## Concurrent batch checkpoint

The `submission_batching_benchmark` release test was run three times on the untouched baseline and three times on the final local patch. The baseline encoded eight independent dispatches in encoder order with seven buffer-barrier commands. The final patch requests `MTLDispatchTypeConcurrent` and encodes no barriers for that independent shape. The benchmark verifies every output before using the sample.

| Metric | Baseline medians (µs) | Final medians (µs) | Pair ratios final/baseline |
| --- | --- | --- | --- |
| batch GPU time | 264.813 / 263.854 / 259.417 | 37.833 / 37.521 / 37.604 | 0.143 / 0.142 / 0.145 |
| batch host time | 482.854 / 488.938 / 472.708 | 243.209 / 249.374 / 263.041 | 0.504 / 0.510 / 0.556 |
| batch encode time | 6.458 / 6.500 / 6.875 | 5.917 / 5.500 / 5.708 | 0.916 / 0.846 / 0.830 |
| batch commit time | 4.021 / 4.125 / 4.167 | 3.397 / 3.542 / 3.770 | 0.845 / 0.859 / 0.905 |

This is a strong directional result even though the machine was loaded: batch GPU time was consistently about 14% of baseline in all three pairs. It is still not protocol-clean acceptance evidence because the idle-machine rule was violated. The GPU-time reduction is attributed to concurrent independent dispatch plus removal of independent-boundary barriers; direct output initialization does not execute on the GPU. Host-time reduction is combined evidence and cannot be attributed to one change. An intermediate serial-encoder experiment that only removed independent barriers was noisy and did not explain the large GPU-time reduction, so the concurrent encoder is the important batch change.

Correctness controls distinguish hazard shapes: independent slots report zero barriers, adjacent shared slots report one barrier, and a non-adjacent shared-slot test verifies that the later reader observes the earlier writer's value. Review caught and corrected the barrier placement so it is encoded before a reuse dispatch. All eight focused batch tests passed after the concurrent-encoder change. Final-diff broad `native_compute` validation passed 169 tests with 0 failures, 4 ignored and only the inherited intermittent render-fence test filtered out; that excluded test is not counted as passed.

## Required follow-up

Repeat both experiments on an idle machine with at least five process pairs, record per-run load and power/thermal state, and isolate the barrier change from the memory-movement change. The readback-vector experiment has been reverted: its noisy readback medians regressed, zeroed vector backing may already exploit zero-page/calloc behavior, and its additional unsafe surface was not justified without a measured benefit. Only direct output initialization and hazard-aware batch barriers remain in the implementation diff.
