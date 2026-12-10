// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Metal checks against the CPU interpreter and independent expectations.

mod common;
use common::*;
use xenora_dxbc::interp::{execute_compute, render_triangle};
use xenora_dxbc::msl::{compute_msl, graphics_msl};
use xenora_metal::{
    MetalSampler, NativeCompute,
    texture_pipeline::{MetalRgba8Texture, Rgba8MipLevel, Rgba8TextureDesc},
};
use xenora_texture::SamplerDesc;

#[test]
fn compute_real_metal_matches_cpu_and_hand_derived_words() {
    let gpu = NativeCompute::new().expect("native Metal device");
    let cs = shader(CS);
    let cpu = execute_compute(&cs, &INPUT).unwrap();
    assert_eq!(cpu, EXPECTED_WORDS);
    let msl = compute_msl(&cs, INPUT.len()).unwrap();
    let group_width = cs.thread_group_size().unwrap()[0] as usize;
    let actual = gpu
        .run_words_with_group_width(&msl, "dxbc_compute", &INPUT, group_width)
        .unwrap_or_else(|e| panic!("{e}\n{msl}"));
    assert_eq!(actual.output, cpu);
    assert_eq!(actual.output, EXPECTED_WORDS);
    eprintln!("DXBC compute: {}", gpu.device_name());
}

#[test]
fn graphics_real_metal_matches_cpu_and_hand_derived_pixels() {
    let gpu = NativeCompute::new().expect("native Metal device");
    let vs = shader(VS);
    let ps = shader(PS);
    let tex = texture();
    let desc = Rgba8TextureDesc::new(2, 2, 1).unwrap();
    let mip = Rgba8MipLevel::new_packed(0, 2, 2, &tex.rgba8);
    let texture = MetalRgba8Texture::upload(gpu.device(), desc, &[mip]).unwrap();
    let sampler = MetalSampler::new(gpu.device(), SamplerDesc::nearest_clamp()).unwrap();
    let msl = graphics_msl(&vs, &ps).unwrap();
    for (perspective, positions, constants) in [
        (false, POSITIONS, CONSTANTS),
        (true, PERSPECTIVE_POSITIONS, PERSPECTIVE_CONSTANTS),
    ] {
        let cpu =
            render_triangle(&vs, &ps, &positions, &constants, EXTENT, CLEAR, Some(&tex)).unwrap();
        assert_eq!(cpu, expected_pixels(perspective));
        let actual = gpu
            .render_rgba8_sampled(
                &msl,
                ["dxbc_vertex", "dxbc_fragment"],
                &positions,
                &constants,
                EXTENT,
                CLEAR,
                Some((&texture, &sampler)),
            )
            .unwrap_or_else(|e| panic!("{e}\n{msl}"));
        assert_eq!(actual, cpu, "perspective={perspective}");
        assert_eq!(actual, expected_pixels(perspective));
    }
    eprintln!("DXBC raster: {}", gpu.device_name());
}
