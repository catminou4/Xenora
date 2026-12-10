# Engineering progress

Xenora is an experimental research project. Verified work is restricted to
independently authored synthetic programs and shaders; commercial game
execution and authentic Xbox startup are unsupported. Progress is measured by
reproducible tests, not by estimated game compatibility percentages.

## Reading the progress graphic

- **Decoded forms** counts rows marked decoded in the [status registry](status.toml), out of all rows in that reviewed gfx1030 instruction inventory.
- **Accepted Metal forms** counts rows with accepted native fixture readback, over the same inventory. See the [form-by-form results](shaders/instruction-coverage.md) and [implementation checkpoint](testing/phase-02-baseline.md#implementation-checkpoint) for class A evidence from Apple M5.

## Feature status

<!-- status:features:start -->
| Feature | Target | Implementation | Correctness | Hardware | Evidence | Limits |
| --- | --- | --- | --- | --- | --- | --- |
| native-compute | arm64 macOS | implemented | initial-native-suite-passed | verified on Apple M5 | A | Trusted MSL with bounded word buffers and an original native offscreen rendering test on Apple M5. |
| synthetic-gfx1030 | gfx1030 Wave32 | three-fixture-demo-implemented | three-way-output-passed | verified on Apple M5 | A, B | Synthetic memory contract, statically resolved forward control flow, exact positive normal FP32 only. |
| guest-graphics-path | arm64 macOS | implemented | guest-frame-readback-passed | verified on Apple M4 | A | One instance per textured or indexed draw (a flat non-indexed draw of any positive instance count draws the image of one instance; zero instances draw nothing), a float4 position per vertex at the bound stride plus an optional float4 texture coordinate for a textured draw, R8G8B8A8 render targets and textures of at most 64 by 64 pixels, a point sampler with clamp addressing, and synchronous draw execution and readback. Flat, textured and indexed draws are triangle lists. Constant buffers, upload and readback heaps, render target views and depth views are not yet exposed to the guest. |
| guest-cpp-path | arm64 macOS | implemented | guest-cpp-program-passed | not-applicable | A | The hosted program uses the Itanium C++ ABI guard services for thread-safe function-local statics. C++ exceptions and stack unwinding are not implemented and are not exercised; the program is built with -fno-exceptions and -fno-rtti. One worker thread, one guest at a time under the deterministic cooperative scheduler, and a bounded command-line and file environment. |
| guest-audio-path | arm64 macOS | implemented | native-guest-audio-suite-passed | verified on Apple M1 Max | A | Bounded Windows audio interfaces and codecs; no effects, capture, XMA decoding, physical waveform measurement or Xbox execution. Independent acceptance remains pending. |
| xbox-execution | Xbox Series X\|S | unsupported | untested | unverified | U | Game execution, proprietary guest containers and full guest execution-mask divergence are unsupported. The console launch ABI is unknown. |
<!-- status:features:end -->

## Audio codecs

The `xenora-audio-codecs` crate decodes linear PCM, ITU-T G.711, IMA and
Microsoft ADPCM, FLAC (RFC 9639) and Ogg Vorbis with floor types 0 and 1,
including chained logical streams with fresh per-link state and granule
trimming, and reads Standard MIDI Files with
metrical and SMPTE timing, and SoundFont 2.01 banks with 16- and 24-bit sample
pools for its reference synthesiser, which applies the ten default and the
explicit SoundFont modulators, the six-phase volume envelope, a two-pole
resonant low-pass filter and four-point interpolation. Each codec is checked against an independent Python oracle in the
crate's `tests` directory; floor 0 has no known encoder, so its curve and packet
checks use synthetic vectors derived from section 6.2.3. The loader calls the codecs for `msacm32`, `winmm`
and the wave resource path; it does not call the FLAC, Vorbis or SoundFont
synthesis code yet. This is local Apple Silicon evidence, not Windows or Xbox
comparison.

## Desktop UI

The headless Win32 desktop path now covers the documented dialog keyboard
manager, not only template creation. `IsDialogMessageA/W` handle
`WM_NEXTDLGCTL`, `WM_KEYDOWN`, `WM_CHAR` and `WM_SYSCHAR`; the Alt-held
`WM_CHAR` and `WM_SYSCHAR` forms select the first matching `&` mnemonic in
tab order. Candidates are enabled, visible tab stops from the first stop with
wrap, then controls outside the tab walk in creation order; disabled and
invisible stops are skipped. Each candidate is asked for its own
`WM_GETDLGCODE`, and a `DLGC_HASSETSEL` answer refuses it whatever its class.
A focused control can still keep a character through `DLGC_WANTCHARS`,
`DLGC_WANTALLKEYS` or `DLGC_HASSETSEL`. `WM_NEXTDLGCTL`
accepts an explicit direct child with a TRUE low word in `lParam`, or the next
and previous tab stops with a FALSE one, sends the documented focus
notifications, selects an edit target, and makes a focused push button the
current default until focus leaves it. The independent C guest checks both A and W dialogs, including
forward and backward tab wrapping, the explicit and anchor forms, plain-letter
and Alt-letter selection, the edit-box non-steal case, a guest-class
`DLGC_HASSETSEL` refusal with focus and anchor unchanged, the same guest class
without the flag selected, and duplicate mnemonics resolved by tab order in
both directions, at scheduler quanta 1, 64 and 1024.

The painted system classes now include `ListBox` and `ComboBox`. A list box
supports insert, delete, clear, read, find, top index, caret, single and
multiple selection through the class-gated dispatcher, with `LB_ERR` and
`LB_ERRSPACE` sentinels; it paints only the top-index window, bands every
selected row, clips text and reuses the scrollbar chrome for a vertical bar
whose thumb tracks top index, visible rows and item count. `LBS_MULTIPLESEL`
and `LBS_EXTENDEDSEL` select a set, `LBS_NOINTEGRALHEIGHT` counts a partial last
row and `LBS_DISABLENOSCROLL` keeps a disabled bar when the items fit;
extended selection has no anchor or range extension. A combo box paints its
sixteen-pixel arrow field and the selected item text and is populated and
selected through `CB_ADDSTRING`, `CB_GETCOUNT`, `CB_GETCURSEL`, `CB_GETLBTEXT`
and `CB_SETCURSEL`. Three independent Python paint scenes rebuild both
controls, a scrolled list and a multiple-selection list pixel by pixel; loader
tests create the children through the real creation path, populate, scroll and
select them through the control message dispatcher, compare whole surfaces and
re-read the JSON key pixels. The combo box never opens and list boxes have no
sorting, owner drawing, item data, tab stops, columns, horizontal scrolling or
variable row heights; both still need a Windows comparison.

The edit control now runs through a full model. `Edit` keeps the `ES_*`
properties, caret and selection in UTF-16 units, the insertion limit, the
surrogate rule, the `ES_UPPERCASE`/`ES_LOWERCASE`/`ES_NUMBER` filters, the
modified flag and the `EN_*` notices. A multiline control lays out `\n`
lines, moves vertically, scrolls by cells and lines and keeps the caret in
view; `EM_SETPASSWORDCHAR` sets the mask and `WM_SETTEXT` still works on a
read-only control, and the insertion limit does not cut `WM_SETTEXT`. The
loader applies `WM_SETTEXT`, `WM_CHAR`, `WM_KEYDOWN`, `WM_SETFOCUS`,
`WM_KILLFOCUS` and the `EM_*` messages through the model, posts each `EN_*`
code to the parent queue as `WM_COMMAND`, and answers Ctrl+A/C/X/V,
`WM_COPY`/`WM_CUT`/`WM_PASTE`/`WM_CLEAR` and Shift+arrow selection through
the desktop clipboard and key state. `SetFocus`, `SetActiveWindow`,
`SetWindowTextA`, `SetDlgItemTextA` and the `CreateWindowExA` title now reach
the same model. A focus move sends `WM_KILLFOCUS` to the old edit and
`WM_SETFOCUS` to the new one, so the parent sees `EN_KILLFOCUS` before
`EN_SETFOCUS`. A focused edit paints its caret even with a selection, and a
blur hides the selection unless `ES_NOHIDESEL` keeps it. Seven independent
Python scenes rebuild caret, focused selection, blur, `ES_NOHIDESEL`, scroll,
password and multiline controls pixel by pixel; loader tests create the child
through the real creation path and drive the message path end to end. Wrapping,
an undo stack and a Windows comparison remain missing.

The desktop still has no host window or input, no IME, no compositor and no
common-control classes; `comctl32`, `uxtheme`, `dwmapi` and `imm32` are bounded
documented stubs. `WM_NEXTDLGCTL` does not change the default identifier or
repaint its border. The repo-wide `cargo fmt --all -- --check` still fails only
in inherited files this work does not touch (`crates/cli/src/runner.rs` and
`crates/metal/src/hazards.rs`); the changed files pass
`rustfmt --check`. No Windows comparison was made. See
[Desktop UI](runtime/desktop-ui.md) for the exact rules, evidence and remaining
limits.

## Reproduce

Run on native Apple Silicon with Rust 1.100.0, Xcode 27.2, Python 3.11 or later and LLVM 23.1.6. The verified host was Apple M5 with macOS 27.3. Metal's safe and precise compile options must be available. Use up to four Cargo jobs total across at most two builds, one GPU workload and one fuzz or mutation campaign at a time. The final checkpoint used two Cargo jobs.

```sh
export CARGO_BUILD_JOBS=2
scripts/bootstrap.sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
scripts/assemble-fixture.sh --check
LLVM_BIN="$(brew --prefix llvm)/bin" cargo test --locked -p xenora-decoder --test gfx1030 -- --include-ignored --nocapture
scripts/test-gpu.sh
scripts/demo.sh
scripts/audit/native.sh
scripts/audit/claims.sh
scripts/audit/dependencies.sh
```

The independent CPU validation tests are part of the workspace. The native suite and optional LLVM oracle run separately so CPU-only CI can report them accurately. Final local logs are under ignored `artifacts/`. Keep the historical lab and candidate logs separate.

## Remaining work

See the [current limitations](../README.md#current-limitations) for the outstanding items. The active research steps are: finish the remaining RDNA2 wave execution and mesh stages, translated texture sampling, broader resource binding and synchronization. Close independent claims, status, history and review findings against the current candidates, and verify the [runtime redistribution blockers](licenses.md#runtime-redistribution-review) before closing the redistribution gate (G11).
