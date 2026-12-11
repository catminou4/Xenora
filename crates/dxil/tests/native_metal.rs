// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(feature = "gpu-tests")]

mod common;
use common::*;
use xenora_dxil::interp::{dispatch, render_triangle};
use xenora_dxil::msl::{compile, compile_image_store, compile_raster};
use xenora_metal::{
    MetalSampler, NativeCompute,
    texture_pipeline::{MetalRgba8Texture, Rgba8MipLevel, Rgba8TextureDesc},
};
use xenora_ref::guest_compute::Dispatch;
use xenora_texture::SamplerDesc;

#[test]
fn native_wave_compute_matches_cpu_and_analytic_words() {
    let compute = module(COMPUTE);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = compute_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_words());
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: GROUPS,
        group_width: WAVE_SIZE,
        cbv: vec![BIAS, 0, 0, 0],
        srv: [input_words(), Vec::new(), Vec::new(), Vec::new()],
        uav: [vec![0; WORDS as usize], Vec::new(), Vec::new(), Vec::new()],
    };
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected_words());
    eprintln!("DXIL compute: {}", device.device_name());
}

#[test]
fn native_raster_matches_cpu_and_analytic_pixels() {
    let vs = module(VERTEX);
    let ps = module(PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = graphics_bindings();
    let cpu = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    assert_eq!(cpu, expected_pixels());
    let source = compile_raster(&vs, &ps).unwrap();
    let gpu = device
        .render_rgba8(
            &source,
            ["dxil_vertex", "dxil_fragment"],
            &POSITIONS,
            &[COLOR; 3],
            EXTENT,
            CLEAR,
        )
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu, cpu);
    assert_eq!(gpu, expected_pixels());
    eprintln!("DXIL raster: {}", device.device_name());
}

#[test]
fn native_sm62_structured_buffer_matches_cpu_and_analytic_words() {
    let compute = module(STRUCTURED);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = structured_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_structured_words());
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: GROUPS,
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: [structured_input(), Vec::new(), Vec::new(), Vec::new()],
        uav: [
            vec![STRUCTURED_SENTINEL; WORDS as usize * 4],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
    };
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected_structured_words());
}

#[test]
fn native_sampled_raster_matches_cpu_and_analytic_pixels() {
    let vs = module(VERTEX);
    let ps = module(SAMPLED_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let texture = sample_texture();
    let desc = Rgba8TextureDesc::new(texture.width as usize, texture.height as usize, 1).unwrap();
    let mip = Rgba8MipLevel::new_packed(
        0,
        texture.width as usize,
        texture.height as usize,
        &texture.rgba8,
    );
    let gpu_texture = MetalRgba8Texture::upload(device.device(), desc, &[mip]).unwrap();
    let sampler = MetalSampler::new(device.device(), SamplerDesc::nearest_clamp()).unwrap();
    let mut bindings = graphics_bindings();
    bindings.texture = Some(texture);
    let cpu = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    assert_eq!(cpu, expected_sampled_pixels());
    let source = compile_raster(&vs, &ps).unwrap();
    let gpu = device
        .render_rgba8_sampled(
            &source,
            ["dxil_vertex", "dxil_fragment"],
            &POSITIONS,
            &[COLOR; 3],
            EXTENT,
            CLEAR,
            Some((&gpu_texture, &sampler)),
        )
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu, cpu);
    assert_eq!(gpu, expected_sampled_pixels());
}

#[test]
fn native_image_store_matches_cpu_and_analytic_texels() {
    let compute = module(IMAGE_STORE);
    let device = NativeCompute::new().expect("native Metal device");
    let initial = store_texture();
    let desc = Rgba8TextureDesc::new(8, 8, 1).unwrap();
    let mip = Rgba8MipLevel::new_packed(0, 8, 8, &initial.rgba8);
    let texture = MetalRgba8Texture::upload(device.device(), desc, &[mip]).unwrap();
    let mut bindings = image_store_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = bindings.texture.unwrap().rgba8;
    assert_eq!(cpu, expected_image_store());
    // NativeCompute's existing typed image ABI takes the 8-dword public
    // resource descriptor at the head of input; remaining lanes are padding.
    let mut input = vec![1, 0xc380_0000, 0x8001_c001, 0x9000_0fac, 0, 0, 0, 0];
    input.resize(WAVE_SIZE as usize, 0);
    let source = compile_image_store(&compute).unwrap();
    device
        .run_words_typed_image_store(&source, "dxil_image_store", &input, &texture)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    let gpu = texture
        .read_back(device.device(), device.queue(), 0)
        .unwrap();
    assert_eq!(gpu, cpu);
    assert_eq!(gpu, expected_image_store());
}

#[test]
fn native_sm63_wave_reductions_and_parallel_phi_match_cpu_and_analytic_words() {
    let compute = module(WAVE_OPS);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = wave_ops_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_wave_ops());
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: 64,
        cbv: Vec::new(),
        srv: std::array::from_fn(|_| Vec::new()),
        uav: [
            vec![0; WORDS as usize * 4],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
    };
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected_wave_ops());
}

#[test]
fn native_sm60_legacy_structured_load_store_matches_cpu_and_analytic_words() {
    let compute = module(STRUCTURED_LEGACY);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = structured_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_legacy_structured_words());
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: GROUPS,
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: [structured_input(), Vec::new(), Vec::new(), Vec::new()],
        uav: [
            vec![STRUCTURED_SENTINEL; WORDS as usize * 4],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
    };
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected_legacy_structured_words());
}

#[test]
fn native_sm61_fractional_conversion_matches_cpu_and_analytic_words() {
    let compute = module(SCALAR_CAST);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = cast_bindings(-0.5, -7, 2);
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|index| bindings.srv.get(index).cloned().unwrap_or_default()),
        uav: std::array::from_fn(|index| bindings.uav.get(index).cloned().unwrap_or_default()),
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let expected = [0, 0, (-3i32) as u32, STRUCTURED_SENTINEL].repeat(WAVE_SIZE as usize);
    assert_eq!(bindings.uav[0], expected);
    let source = compile(&compute).unwrap();
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected);
}

#[test]
fn native_sm60_double_fma_matches_cpu_and_independent_known_answers() {
    let compute = module(FMA);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = fma_bindings();
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|index| bindings.srv.get(index).cloned().unwrap_or_default()),
        uav: std::array::from_fn(|index| bindings.uav.get(index).cloned().unwrap_or_default()),
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let expected = expected_fma_words();
    assert_eq!(bindings.uav[0], expected);
    let source = compile(&compute).unwrap();
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected);
}

#[test]
fn native_sm60_double_fma_seeded_bit_patterns_match_cpu() {
    let compute = module(FMA);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = fma_stress_bindings();
    let groups = [FMA_STRESS_GROUPS, 1, 1];
    let config = Dispatch {
        thread_group_count: groups,
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|index| bindings.srv.get(index).cloned().unwrap_or_default()),
        uav: std::array::from_fn(|index| bindings.uav.get(index).cloned().unwrap_or_default()),
    };
    dispatch(&compute, &mut bindings, groups, WAVE_SIZE).unwrap();
    let source = compile(&compute).unwrap();
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0].len(), bindings.uav[0].len());
    let (actual, actual_remainder) = gpu[0].as_chunks::<2>();
    let (expected, expected_remainder) = bindings.uav[0].as_chunks::<2>();
    assert!(actual_remainder.is_empty() && expected_remainder.is_empty());
    for (lane, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(actual, expected, "Fma lane {lane}");
    }
}

#[test]
fn native_sm60_scalar_ops_match_cpu_and_independent_known_answers() {
    let compute = module(SCALAR_OPS);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = scalar_ops_bindings();
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|index| bindings.srv.get(index).cloned().unwrap_or_default()),
        uav: std::array::from_fn(|index| bindings.uav.get(index).cloned().unwrap_or_default()),
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let expected = expected_scalar_ops_words();
    assert_eq!(bindings.uav[0], expected);
    let source = compile(&compute).unwrap();
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected);
}
