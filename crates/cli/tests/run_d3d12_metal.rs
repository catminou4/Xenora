// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end CLI evidence for the explicit native D3D12 backend path.

use std::path::PathBuf;
use std::process::Command;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
fn metal_backend_executes_the_d3d12_mesh_indirect_witness() {
    let guest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/pe/d3d12-mesh-indirect/witness.exe");
    let output = Command::new(env!("CARGO_BIN_EXE_xenora"))
        .arg("run")
        .arg("--experimental")
        .arg("--max-steps")
        .arg("8000000")
        .arg("--wall-seconds")
        .arg("20")
        .arg("--pe")
        .arg(guest)
        .args(["--graphics-backend", "metal", "--trace"])
        .output()
        .expect("run the D3D12 mesh-indirect witness through the Xenora CLI");
    assert_eq!(
        output.status.code(),
        Some(66),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("trace d3d12 native compute=4 mesh=2 fallback_compute=0 fallback_mesh=0"),
        "stderr:\n{stderr}"
    );
}
