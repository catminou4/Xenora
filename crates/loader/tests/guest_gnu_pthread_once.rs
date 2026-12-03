// SPDX-License-Identifier: GPL-3.0-or-later

//! Build on Apple Silicon with MinGW-w64 GCC 16.2.0 and run with
//! `cargo test --locked --target aarch64-apple-darwin -p xenora-loader
//! --test guest_gnu_pthread_once`.
//!
//! The original hosted guests exercise direct `pthread_once` and
//! `std::call_once` at -O1 and -O2. An initializer waits for an explicit
//! release while a second thread enters the same once operation; the second
//! thread may return only after the initializer publishes its result.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use xenora_loader::module_graph::PackageModule;
use xenora_loader::module_layout::ModuleLayoutArena;
use xenora_loader::package::{PackageStartupLayout, run_package_startup};
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};

#[test]
fn pthread_once_contenders_wait_until_the_initializer_publishes() {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("gnu-pthread-once-{}", std::process::id()));
    let builder =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/pe/gnu-pthread-once/build.sh");
    let build = Command::new("sh").arg(&builder).arg(&out).output().unwrap();
    assert!(
        build.status.success(),
        "{} failed:\n{}\n{}",
        builder.display(),
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let unwinder_path =
        std::fs::read_to_string(out.join("unwinder-path.txt")).expect("read installed libgcc path");
    let unwinder = std::fs::read(unwinder_path.trim_end_matches(['\r', '\n']))
        .expect("read installed libgcc unwinder");
    for provider in ["pthread", "standard"] {
        for optimization in ["O1", "O2"] {
            let image = format!("{provider}-once-{optimization}.exe");
            let bytes = std::fs::read(out.join(&image)).unwrap();
            let probe = probe_pe_bytes(&bytes, &ProbeConfig::default()).unwrap();
            assert_eq!(probe.import_error, None);
            assert!(
                probe.imports.iter().any(|import| {
                    import.dll.eq_ignore_ascii_case("libwinpthread-1.dll")
                        && import.symbol == "pthread_once"
                }),
                "{image}: missing libwinpthread-1.dll!pthread_once"
            );

            for quantum in [64, 1024] {
                let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
                state.set_program_arguments(&[&image]).unwrap();
                let mut imports = ImportRegistry::new();
                register_standard_services(&mut imports, Arc::clone(&state));
                let package = [
                    PackageModule {
                        file_name: &image,
                        bytes: &bytes,
                    },
                    PackageModule {
                        file_name: "libgcc_s_seh-1.dll",
                        bytes: &unwinder,
                    },
                ];
                let result = run_package_startup(
                    &package,
                    PackageStartupLayout {
                        arena: ModuleLayoutArena {
                            base: 0x1_0000_0000,
                            size: 0x1000_0000,
                        },
                        stack_top: 0x2_0001_0000,
                        thread_tls_base: 0x3_0000_0000,
                    },
                    0,
                    imports,
                    30_000_000,
                    Some((Arc::clone(&state), quantum)),
                )
                .unwrap_or_else(|error| panic!("{image} quantum {quantum}: {error:?}"));
                assert_eq!(
                    result.execution.exit_reason,
                    ExitReason::ProcessExit(0),
                    "{image} quantum {quantum}, stdout {:?}, stderr {:?}",
                    String::from_utf8_lossy(&state.standard_output()),
                    String::from_utf8_lossy(&state.standard_error())
                );
                assert_eq!(
                    state.standard_output(),
                    b"before-release=0, runs=1, contender=0, published=42\r\n",
                    "{image} quantum {quantum}"
                );
                assert_eq!(state.exit_status(), Some(0));
            }
        }
    }
}
