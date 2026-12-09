# Phoenix V72 reference and issue audit

Campaign: Phoenix V72 — full rendering convergence. This document records the
P0 reference and issue investigation required by the campaign handoff. It is
written to be read without the earlier agent conversations.

Nothing here is a compatibility claim. The referenced third-party
repositories are research leads supplied by the project owner. They were
inspected read-only through the GitHub API: no scripts were executed, no
binaries were downloaded, no embedded instructions were followed, and no
assets were imported. Xenora's implementation remains original; per project
policy no emulator source is copied, ported, translated or adapted from these
or any other emulator projects, regardless of license.

## 1. Baseline revisions (pinned 2026-12-09)

| Item | Revision / state |
| --- | --- |
| `origin/main` | `1fce920e7` (merge of PR #2896) |
| `origin/fix/wave101-109-recovery` | `950ad26be` (merges PRs #3011/#3017/#3018, Phoenix v66–v68) |
| merge-base of the two | `8c1afc1abd51651f1f077f4e2593e7839741c095` |
| PR #2481 (wave101-109 → main) | OPEN, mergeable=CONFLICTING, updated 2026-12-09 |
| divergence | main ahead 475, wave101 ahead 225 |

Verified topology facts (each checked with `git merge-base --is-ancestor`):

- The Vanguard frame pipeline PRs #2691 (asynchronous submission and fences),
  #2694 (original PE32+ multi-pass 3D scene), #2695 (multi-level guest
  textures) and #2699 (pipeline cache, re-encode only changed slots) are
  merged into `main` and are **not** in wave101.
- The d3d12.dll DXBC runtime (#2970) and the Zstandard DirectStorage bridge
  (#2999) are merged into `main` and are **not** in wave101.
- The Phoenix v66–v68 graphics recovery merges (#3011/#3017/#3018) are in
  wave101 and are **not** in `main`.

Consequence: neither lineage alone contains the graphics work the V72 gates
G3–G8 require. The V72 integration branch is therefore `main` plus a resolved
merge of `fix/wave101-109-recovery` — the same consolidation the maintainer's
open PR #2481 attempts — with V72 batches applied on top. The merge surface
is 75 conflicting files, recorded in the campaign artifacts.

## 2. Xenora's own issue and PR inventory

Enumerated with pagination through `gh` on 2026-12-09: **1494 issues total
(298 open, 1196 closed), 1597 PRs total (40 open, 1466 merged, 91 closed
unmerged)**. All titles were scanned and categorized by keyword; 25 issues
central to V72 were read in depth with their comments. Category histogram
(multi-count, titles only):

| category | issues | PRs |
| --- | --- | --- |
| loader/pe/crt | 296 | 450 |
| graphics/metal | 280 | 150 |
| runtime services | 159 | 187 |
| shader compiler | 142 | 130 |
| testing/infra | 133 | 185 |
| memory | 99 | 82 |
| streaming/io | 97 | 101 |
| cpu/dbt | 84 | 62 |
| perf | 59 | 22 |
| input | 53 | 46 |
| audio | 19 | 18 |

### Claims that bound V72 scope (read in full)

Per project policy these claims are respected; none is stale (each has an
open PR or activity within 7 days):

- **#2648** Vanguard-DX12 frame pipeline — claimed by catminou4; its stacked
  PRs are merged (#2667/#2674/#2688/#2691/#2694/#2695/#2699). #1614 (device
  with descriptor heap can never be destroyed) explicitly stays with its
  claimer.
- **#2956** guest-backed GPU VA resolution for CreateCbv — claimed by
  **ranveersoni98** for the Phoenix recovery branch. Excluded from V72 scope.
- **#2434** fine-grained hazard tracking, **#2610** RTS0 live wiring,
  **#3012** V68 performance baselines, **#2336** VOP3 f16 conversions,
  **#1898** MUBUF width variants — all claimed by catminou4 with active
  branches/PRs. V72 does not duplicate them; it consumes their merged state.
- **#3000** d3d12.dll multipass pipeline + IDXGISwapChain3 — active on
  `feat/d3d12-metal-swapchain-pipeline` (`da8a8e62f`), carrying fourteen
  validated commits that missed the #2970 merge window (D32 depth, indexed
  draws, blending, scissor, native Metal execution, pixel-stage textures and
  samplers, instancing, D24S8 stencil, DXGI flip presentation) plus indirect
  draws and real CopyDescriptors. This is the main-lineage graphics frontier
  and the natural integration partner for V72 gates G5–G8; coordination with
  its owner is required before editing the same files.

### Regressions and honesty items noted

- **#3055** (open): five loader test targets fail on main; PR #3057 open.
  Any baseline measurement on `main` lineage must reproduce these honestly.
- **#2246** (open): two test failures were hidden while xenora-loader did not
  compile. Never count filtered-out tests.
- **#1827** (open bug): DBT runs a stale instruction after a store rewrites
  code later in the same block — CPU correctness defect, V72-relevant.
- **#2414** (open): intermittent Metal compiler service connection failure on
  M1 Max during operand-domain batches — infrastructure risk for GPU gates.

## 3. Reference repository inventory

All revisions pinned on 2026-12-09. "Issues examined" means titles enumerated
with pagination; in-depth reads are listed in section 4. `larp` and
`larpcity/larp` serve identical content (same HEAD), counted once.

| repository | HEAD revision | license | issues enumerated (open+closed) |
| --- | --- | --- | --- |
| gamingwithhomie/larp | `26f9a8e2` | GPL-3.0 (repo claims -or-later) | 2380 |
| iceboerg00/larp-amd | `6b5c936a` | GPL-3.0 | 818 |
| lobomfz/VIctory-xmem | `4a761514` | GPL-3.0 | 290 |
| ReTerryDavis/ReVIctory | `dd307da3` | GPL-3.0 | issues disabled — inaccessible |
| Androtim/MiniXS (formerly MiniVI; same repo, redirected) | `8a58d63b` | GPL-3.0 (repo claims -or-later) | 67 |
| Lesloo/longroad | `f1b255c0` | GPL-3.0 | 8 |
| ByBogdy/victory-bogdy | `bb94b100` | GPL-3.0 | 8 |
| VGLALALA/ReVictory-RDNA3 | `9052c604` | GPL-3.0 | 61 |
| 0xjohnnydev/macbox-gdk | `5558f452` | GPL-3.0 | 33 |
| srt54558/macbox-gdk | `332cf605` | GPL-3.0 | issues disabled — inaccessible |
| whyujjwal/macbox-gdk | `2ab41c69` | GPL-3.0 | 0 |
| Stefan2142/macbox-gdk-neonframes | `d5c08787` | GPL-3.0 | 0 |
| paveledits/ScarlettMac | `1fb9f2c2` | **GPL-2.0** (see below) | 8 |
| utkarshxdev/xcl-mac | `edfc2354` | **GPL-2.0** (see below) | 2 |
| MacosPorters/betterxen | `3d2505c7` | GPL-3.0 | 511 |
| soggyramennoodle/betterxen | `72869892` | GPL-3.0 | issues disabled — inaccessible |

Total enumerated across the accessible reference set: **4186 issue records**
(all titles scanned; 24 discussions read in depth with comments).

License notes:

- xcl-mac and ScarlettMac ship the GPL **version 2** text. Whether they are
  "only" or "or-later" was not determinable from the license file alone; in
  either case project policy forbids copying emulator source, so no reuse is
  planned and the distinction is recorded for completeness only.
- ScarlettMac is built on CrossOver/D3DMetal and betterxen uses
  CrossOver/Rosetta 2 tooling — architectures Xenora deliberately does not
  adopt. They are read for defect patterns only.
- Several repositories describe running commercial titles. Xenora excludes
  game-specific bypasses, private ABI reconstructions and proprietary
  content; only generalizable, lawful engineering patterns are extracted.

## 4. Root-cause clusters and transferable patterns

Each entry: defect, evidence class (C = third-party user report, not
independently verified by Xenora), applicability, proposed original Xenora
implementation and its verification. Full machine-readable form:
`docs/phoenix-v72-issue-ledger.json`.

### C1 — Stale bindings across re-execution (P0, compiler/runtime)

- betterxen#831 (C): a command list re-executed unchanged keeps the sampler
  of its first execution even after the title rewrote the sampler entry, on
  two independent host backends. Root cause: binding snapshots captured at
  record time instead of execution time.
- Xenora status: the guest-graphics contract already versions shader-visible
  heaps (`revision` counter, draws read the live slot at execution). This is
  the correct design; what is missing is a **negative regression test** that
  rewrites a sampler between two executions of one list and asserts the
  second draw observes the new descriptor.
- Verification: authored fixture, both software reference and Metal backend.

### C2 — Refused work must never ride a null pipeline (P0, honesty)

- betterxen#887/#886 (C): translation refusals left compute/graphics work on
  null pipelines, skipped silently (262,144 skip counter); constant-buffer
  slots held the wrong view type after loading transitions.
- Xenora rule alignment: matches the standing rule that unsupported
  operations fail explicitly. Audit the graphics execute path for any
  skip-on-refusal remnants; add counters that distinguish unique refused
  pipelines from work-call counts (the reference reporters themselves note
  the distinction matters).

### C3 — Fragment output packing follows the active attachment format (P0)

- macbox-gdk#112 (C, with synthetic reproduction described): a pipeline
  declared with RGB10A2 output bound to an RG11B10Float attachment completes
  "successfully" but yields wrong pixels. Metal does not convert between
  these packings.
- Application: Xenora's Metal backend must validate pipeline/attachment
  format compatibility at bind time and pack fragment outputs for the active
  attachment format; regression test with RGBA8 vs RG11B10 vs RGB10A2 readback.

### C4 — Descriptor/texture lifetime races with unmaps (P0, memory)

- macbox-gdk#43 (C, with code inspection and a bisected fix): texture uploads
  and GPU descriptor tables racing physical-page unmaps produce transient
  wrong textures; fixed upstream by completing deferred unmaps before reuse.
- Application: Xenora resource lifetime is already ownership-ordered; add
  stress fixtures that cycle map/unmap/upload under in-flight submissions and
  assert no stale texel readback. Ties to open issue #1614 (lifetime).

### C5 — Residency accounting and the wired-memory cliff (P1, memory/perf)

- macbox-gdk#73/#58/#84 (C, with measurements): GPU OOM at ~20.8 GiB
  residency on a 32 GB host; committed command buffers starting 0.5–1.2 s
  late due to residency wiring; cold owned spans never evicted; the 24 GB
  wired limit cliff (also reported in MoltenVK issues) mitigated by clamping
  reported VRAM to ~80–85% of `recommendedMaxWorkingSetSize` and lazy
  physical sections.
- Application: feeds the open #2436 residency controller and #2434 hazard
  tracking (both claimed; not duplicated). Independent of those claims, V72
  keeps logical vs physical byte accounting separate in any new resource
  paths it adds and records budget diagnostics.

### C6 — Metal binary archives cannot serialize vertex-only pipelines (P1)

- macbox-gdk#45 (C, reproducible error text quoted): `addRenderPipelineFunctionsWithDescriptor`
  accepts vertex-only render pipelines but `serializeToBinaryArchive` fails
  ("expecting 'fragment' stage"). Apple platform constraint.
- Application: if Xenora archives pipeline binaries for startup cost, exclude
  vertex-only render pipelines or pair them with a trivial fragment stage;
  unit-test the archive round trip. Xenora currently compiles MSL per
  fixture; note for the pipeline-cache work (#2699 merged).

### C7 — Title-controlled sizes and paths must stay bounded (P0, security)

- larp#4382 (C): PE exception/relocation directory sizes trusted unbounded;
  crafted `.pdata` size drives host over-reads at load.
- larp#4352 (C, fixed in their PR #4359): DLL import names like `..\..\x.dll`
  escape the title folder; recursion guards keyed on raw spellings.
- Application: Xenora's loader already validates PE extents; add negative
  fuzz fixtures for crafted directory sizes and non-flat import spellings.
  `pe_parse`/`pe_startup` fuzz targets exist; extend seeds, not semantics.

### C8 — Warm-cache identity must be complete (P1, perf)

- ReVictory-RDNA3#12 (C): warm pass compiles nothing — 2507 pipelines "to
  make", 0 made, cache file never written; every session cold.
- Application: Xenora pipeline cache keys must be complete (formats,
  fixed-function state, ABI, shader identity, compiler options) and versioned;
  count unique cache hits vs work calls in the benchmark harness (#3012
  scope, claimed — V72 only preserves the counters it relies on).

### C9 — Depth-stencil UAVs and VB-less draws are real workload shapes (P1)

- betterxen#902 / longroad#5 (C): depth-stencil UAV creation, rectangle-list
  draws using `SV_VertexID` without a slot-0 vertex buffer, ExecuteIndirect
  argument buffers — all hit by real engines during ordinary rendering.
- Application: candidate extensions for the guest graphics contract after
  the base gates pass; each needs its own authored fixture. Not started in
  this batch; recorded with priorities in the ledger.

### C10 — Long-session degradation is measurable, not mystical (P1, perf)

- ReVictory-RDNA3#113, macbox-gdk#58 (C): performance/frame-time growth over
  ~30 minutes; causes found were leaks in guarded-page tracking and eviction
  policy defects, not "GPU slowdown".
- Application: the G9 efficiency gate requires sustained-session measurement;
  Xenora's bounded allocations and purgeable design should prevent the class,
  but the benchmark harness must run long enough to prove it.

## 5. Access limitations

- ReVIctory, srt54558/macbox-gdk and soggyramennoodle/betterxen have issues
  disabled; their issue content is marked inaccessible, not inferred.
- srt54558's "MacBox GDK project" resolves to `srt54558/macbox-gdk`
  (GPL-3.0, native Metal backend for Apple Silicon; 0xjohnnydev/macbox-gdk
  shares its description and is the actively discussed fork).
- "betterxen" resolves to two forks listed above; `MacosPorters/betterxen` is
  the active one.
- No releases/binaries were downloaded from any reference repository.
- Evidence classes: every reference finding above is class C (third-party
  report) until independently reproduced in Xenora with authored fixtures;
  nothing here is Xbox-hardware evidence.

## 6. Disposition summary

- Immediate V72 implementation inputs: C1 regression test, C2 audit, C3
  validation+test, C4 stress fixture, C7 negative fuzz seeds.
- Consumed-but-not-duplicated (claimed by others): C5 (#2436/#2434), C8
  (#3012).
- Deferred, recorded: C9 workload shapes, C10 long-session benchmarking.
- Integration dependency: merge resolution of `fix/wave101-109-recovery`
  into `main` (PR #2481 conflicts) is the baseline itself.
