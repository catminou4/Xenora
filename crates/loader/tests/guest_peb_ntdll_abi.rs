// SPDX-License-Identifier: GPL-3.0-or-later

//! An original explicit EXE/DLL package loads a second provisioned DLL and
//! walks guest PEB lists, queries native services, and observes thread and
//! module lifetime on the reference interpreter and native ARM64 DBT.

use std::{fs, path::Path, process::Command, sync::Arc};
use xenora_loader::module_graph::PackageModule;
use xenora_loader::module_layout::ModuleLayoutArena;
use xenora_loader::module_store::ProvisionedModuleStore;
use xenora_loader::package::{run_package_startup, run_package_startup_interpreted};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, PackageStartupLayout, ServicesState,
    register_standard_services,
};

#[test]
fn original_package_exercises_peb_ntdll_and_thread_lifetime() {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("peb-ntdll-abi-{}", std::process::id()));
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/pe/peb-ntdll-abi/build.sh");
    let build = Command::new("sh").arg(&script).arg(&out).output().unwrap();
    assert!(
        build.status.success(),
        "{}{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = fs::read(out.join("peb-ntdll.exe")).unwrap();
    let static_dll = fs::read(out.join("xenora_peb_static.dll")).unwrap();
    let dynamic_dll: Arc<[u8]> = fs::read(out.join("xenora_peb_dynamic.dll")).unwrap().into();
    let package = [
        PackageModule {
            file_name: "peb-ntdll.exe",
            bytes: &exe,
        },
        PackageModule {
            file_name: "xenora_peb_static.dll",
            bytes: &static_dll,
        },
    ];
    for (interpreter, quantum, arena_base) in [
        (false, 1, 0x1_5000_0000),
        (false, 64, 0x1_8000_0000),
        (true, 1, 0x1_5000_0000),
        (true, 64, 0x1_8000_0000),
    ] {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        state
            .set_program_arguments(&[r"C:\probe\peb-ntdll.exe", "hello world"])
            .unwrap();
        state.set_environment_variable("PEB_INITIAL", Some("present"));
        let mut registry = ImportRegistry::new();
        register_standard_services(&mut registry, Arc::clone(&state));
        let mut store = ProvisionedModuleStore::new();
        store
            .insert(
                "xenora_peb_dynamic.dll",
                Arc::clone(&dynamic_dll),
                &registry,
            )
            .unwrap();
        state.set_provisioned_modules(store);
        let layout = PackageStartupLayout {
            arena: ModuleLayoutArena {
                base: arena_base,
                size: 0x0200_0000,
            },
            stack_top: 0x2_0001_0000,
            thread_tls_base: 0x3_0000_0000,
        };
        let run = if interpreter {
            run_package_startup_interpreted
        } else {
            run_package_startup
        };
        let result = run(
            &package,
            layout,
            0,
            registry,
            2_000_000,
            Some((Arc::clone(&state), quantum)),
        )
        .unwrap_or_else(|e| panic!("interpreter={interpreter} quantum={quantum}: {e:?}"));
        assert_eq!(
            result.execution.exit_reason,
            ExitReason::ProcessExit(0),
            "interpreter={interpreter} quantum={quantum}: {:?}",
            result.diagnostics.initialization
        );
        assert_eq!(result.diagnostics.unresolved_imports().count(), 0);
        assert_eq!(
            state
                .environment_variable_value("PEB_DYNAMIC_DETACH")
                .as_deref(),
            Some("ok")
        );
        assert_eq!(
            state
                .environment_variable_value("PEB_STATIC_DETACH")
                .as_deref(),
            Some("ok")
        );
        assert_eq!(state.open_handle_count(), 0);
    }
    let child = fs::read(out.join("peb-child.exe")).unwrap();
    check_child_isolation(&child);
    fs::remove_dir_all(out).unwrap();
}

fn check_child_isolation(image: &[u8]) {
    use xenora_loader::startup::{
        StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
    };
    for interpreted in [false, true] {
        for quantum in [1, 64] {
            let layout = StartupLayout {
                image_base: 0x1_5000_0000,
                stack_top: 0x2_0001_0000,
                tls_base: 0x3_0000_0000,
            };
            let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
            state
                .set_program_arguments(&["peb-child.exe", "parent"])
                .unwrap();
            state.set_spawn_image("peb-child.exe", image);
            let mut registry = ImportRegistry::new();
            register_standard_services(&mut registry, Arc::clone(&state));
            let result = if interpreted {
                run_synthetic_startup_interpreted_scheduled(
                    image,
                    layout,
                    registry,
                    Arc::clone(&state),
                    2_000_000,
                    quantum,
                    |_| {},
                )
            } else {
                run_synthetic_startup_scheduled(
                    image,
                    layout,
                    registry,
                    Arc::clone(&state),
                    2_000_000,
                    quantum,
                    |_| {},
                )
            }
            .unwrap();
            assert_eq!(
                result.execution.exit_reason,
                ExitReason::ProcessExit(0),
                "child isolation: interpreted={interpreted}, quantum={quantum}"
            );
            assert_eq!(
                state.environment_variable_value("PEB_ISOLATION").as_deref(),
                Some("parent")
            );
            assert_eq!(state.open_handle_count(), 0);
        }
    }
}
