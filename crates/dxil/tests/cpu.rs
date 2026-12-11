// SPDX-License-Identifier: GPL-3.0-or-later
mod common;
use common::*;
use xenora_dxil::interp::{dispatch, render_triangle};
use xenora_dxil::parse_dxbc;

#[test]
fn wave_and_groupshared_compute_matches_analytic_words() {
    let compute = module(COMPUTE);
    let mut bindings = compute_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_words());
}

#[test]
fn bounded_loop_is_enforced() {
    let infinite = include_bytes!("../../../fixtures/dxil/bad-loop.dxil");
    if let Ok(compute) = parse_dxbc(infinite) {
        let mut bindings = compute_bindings();
        assert!(dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).is_err());
    }
}

#[test]
fn raster_matches_analytic_pixels() {
    let vs = module(VERTEX);
    let ps = module(PIXEL);
    let mut bindings = graphics_bindings();
    let actual = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    assert_eq!(actual, expected_pixels());
}

#[test]
fn sm62_masked_structured_buffer_matches_analytic_words() {
    let compute = module(STRUCTURED);
    let mut bindings = structured_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_structured_words());
}

#[test]
fn sampled_raster_matches_analytic_pixels() {
    let vs = module(VERTEX);
    let ps = module(SAMPLED_PIXEL);
    let mut bindings = graphics_bindings();
    bindings.texture = Some(sample_texture());
    let actual = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    assert_eq!(actual, expected_sampled_pixels());
}

#[test]
fn image_store_matches_analytic_texels() {
    let compute = module(IMAGE_STORE);
    let mut bindings = image_store_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.texture.unwrap().rgba8, expected_image_store());
}

#[test]
fn sm63_wave_reductions_and_parallel_phi_match_analytic_words() {
    let compute = module(WAVE_OPS);
    let mut bindings = wave_ops_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_wave_ops());
}

#[test]
fn sm61_fractional_conversion_truncates_toward_zero() {
    let compute = module(SCALAR_CAST);
    let mut bindings = cast_bindings(-0.5, -7, 2);
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    // Fractional unsigned inputs between -1 and 0 truncate to representable
    // zero, and signed division truncates toward zero. Fourth word untouched.
    assert_eq!(
        bindings.uav[0],
        [0, 0, (-3i32) as u32, STRUCTURED_SENTINEL].repeat(WAVE_SIZE as usize)
    );
}

#[test]
fn numeric_operations_refuse_out_of_range_conversion_and_signed_div_overflow() {
    use xenora_dxil::Error;
    let compute = module(SCALAR_CAST);
    let mut bad_cast = cast_bindings(-1.25, -7, 2);
    assert_eq!(
        dispatch(&compute, &mut bad_cast, [1, 1, 1], WAVE_SIZE),
        Err(Error::Execution("float to integer out of range"))
    );
    let mut bad_div = cast_bindings(0.5, i32::MIN, -1);
    assert_eq!(
        dispatch(&compute, &mut bad_div, [1, 1, 1], WAVE_SIZE),
        Err(Error::Execution("signed division overflow"))
    );
}

#[test]
fn sm60_legacy_structured_load_store_matches_analytic_words() {
    let compute = module(STRUCTURED_LEGACY);
    let mut bindings = structured_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_legacy_structured_words());
}

#[test]
fn sm60_double_fma_matches_independent_known_answers() {
    let compute = module(FMA);
    let mut bindings = fma_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_fma_words());
}

#[test]
fn sm60_scalar_ops_match_independent_known_answers() {
    let compute = module(SCALAR_OPS);
    let mut bindings = scalar_ops_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_scalar_ops_words());
}
