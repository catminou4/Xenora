// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_dxil::interp::{Bindings, Meshlet, dispatch, render_meshlets, run_mesh_pipeline};
use xenora_dxil::parse_dxbc;

const WAVE_SIZE: u32 = 32;
const EXTENT: [usize; 2] = [8, 8];
const CLEAR: [u8; 4] = [19, 37, 73, 255];

fn numbers<T: ToString>(values: &[T]) -> String {
    format!(
        "[{}]",
        values
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn rows4(rows: &[Vec<[u32; 4]>]) -> String {
    format!(
        "[{}]",
        rows.iter()
            .map(|row| format!(
                "[{}]",
                row.iter()
                    .map(|values| numbers(values))
                    .collect::<Vec<_>>()
                    .join(",")
            ))
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn meshlets_json(meshlets: &[Meshlet]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("[");
    for (index, meshlet) in meshlets.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        let indices = format!(
            "[{}]",
            meshlet
                .indices
                .iter()
                .map(|values| numbers(values))
                .collect::<Vec<_>>()
                .join(",")
        );
        write!(
            out,
            "{{\"group\":{},\"vertices\":{},\"primitives\":{},\"indices\":{},\"culled\":{}}}",
            numbers(&meshlet.group),
            rows4(&meshlet.vertices),
            rows4(&meshlet.primitives),
            indices,
            numbers(&meshlet.culled),
        )
        .expect("writing to a string cannot fail");
    }
    out.push(']');
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let amplification = parse_dxbc(include_bytes!("../../../fixtures/dxil/amplification.dxil"))?;
    let amplification_cull = parse_dxbc(include_bytes!(
        "../../../fixtures/dxil/amplification-cull.dxil"
    ))?;
    let mesh = parse_dxbc(include_bytes!("../../../fixtures/dxil/mesh.dxil"))?;
    let multi_mesh = parse_dxbc(include_bytes!("../../../fixtures/dxil/mesh-multi.dxil"))?;
    let select_amplification = parse_dxbc(include_bytes!(
        "../../../fixtures/dxil/amplification-select.dxil"
    ))?;
    let select_mesh = parse_dxbc(include_bytes!(
        "../../../fixtures/dxil/mesh-payload-select.dxil"
    ))?;
    let pixel = parse_dxbc(include_bytes!("../../../fixtures/dxil/mesh-pixel.dxil"))?;
    let primitive_pixel = parse_dxbc(include_bytes!(
        "../../../fixtures/dxil/mesh-primitive-pixel.dxil"
    ))?;
    let sm66 = parse_dxbc(include_bytes!("../../../fixtures/dxil/sm66-ops.dxil"))?;

    let mut bindings = Bindings::default();
    let meshlets = run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE)?;
    let image = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR)?;
    let primitive_image = render_meshlets(
        &mesh,
        &primitive_pixel,
        &mut bindings,
        &meshlets,
        EXTENT,
        CLEAR,
    )?;
    let multi_meshlets = run_mesh_pipeline(
        &amplification,
        &multi_mesh,
        &mut bindings,
        [1, 1, 1],
        WAVE_SIZE,
    )?;
    let multi_primitive_image = render_meshlets(
        &multi_mesh,
        &primitive_pixel,
        &mut bindings,
        &multi_meshlets,
        EXTENT,
        CLEAR,
    )?;

    let select_meshlets = run_mesh_pipeline(
        &select_amplification,
        &select_mesh,
        &mut bindings,
        [3, 1, 1],
        WAVE_SIZE,
    )?;
    let select_image = render_meshlets(
        &select_mesh,
        &primitive_pixel,
        &mut bindings,
        &select_meshlets,
        EXTENT,
        CLEAR,
    )?;

    let cull_meshlets = run_mesh_pipeline(
        &amplification_cull,
        &mesh,
        &mut bindings,
        [1, 1, 1],
        WAVE_SIZE,
    )?;
    let cull_image = render_meshlets(&mesh, &pixel, &mut bindings, &cull_meshlets, EXTENT, CLEAR)?;

    let packed_a = 0x80ff_017fu32;
    let packed_b = 0x7fff_8001u32;
    let input = (0..WAVE_SIZE)
        .flat_map(|lane| [lane, packed_a, packed_b, 100 + lane])
        .collect();
    let mut compute_bindings = Bindings {
        srv: vec![input],
        uav: vec![vec![0; 1030]],
        ..Default::default()
    };
    dispatch(&sm66, &mut compute_bindings, [1, 1, 1], WAVE_SIZE)?;

    println!(
        "{{\"meshlets\":{},\"image\":{},\"primitive_image\":{},\"multi_meshlets\":{},\"multi_primitive_image\":{},\"select_meshlets\":{},\"select_image\":{},\"cull_meshlets\":{},\"cull_image\":{},\"sm66_words\":{}}}",
        meshlets_json(&meshlets),
        numbers(&image),
        numbers(&primitive_image),
        meshlets_json(&multi_meshlets),
        numbers(&multi_primitive_image),
        meshlets_json(&select_meshlets),
        numbers(&select_image),
        meshlets_json(&cull_meshlets),
        numbers(&cull_image),
        numbers(&compute_bindings.uav[0]),
    );
    Ok(())
}
