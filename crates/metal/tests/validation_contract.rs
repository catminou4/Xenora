// SPDX-License-Identifier: GPL-3.0-or-later

//! CPU-only checks for the public validation contracts used by fuzz targets.
//!
//! These run without a Metal device: `validate_msl_source` and
//! `GraphicsPass::validate_contract` must reject malformed bounds before any
//! GPU object is created.

use xenora_metal::{
    ConstantBufferBinding, DepthCompare, DepthState, GraphicsColorFormat, GraphicsColorTarget,
    GraphicsPass, GraphicsPassDraw, validate_msl_source,
};

const SOURCE: &str = "vertex float4 v(){return float4(0);}fragment float4 f(){return float4(0);}";

fn valid_pass<'a>(
    targets: &'a [GraphicsColorTarget],
    draws: &'a [GraphicsPassDraw],
    clear_depth: Option<f32>,
) -> GraphicsPass<'a> {
    GraphicsPass {
        source: SOURCE,
        entries: ["v", "f"],
        width: 64,
        height: 64,
        color_targets: targets,
        clear_depth,
        draws,
        vertex_constants: &[],
        fragment_constants: &[],
    }
}

fn one_target() -> [GraphicsColorTarget; 1] {
    [GraphicsColorTarget {
        format: GraphicsColorFormat::Rgba8Unorm,
        clear: [0.0, 0.0, 0.0, 1.0],
    }]
}

fn one_draw(depth: DepthState) -> [GraphicsPassDraw; 1] {
    [GraphicsPassDraw {
        positions: [[0.0, 0.0, 0.0, 1.0]; 3],
        depth,
    }]
}

#[test]
fn msl_source_validation_accepts_bounded_input() {
    validate_msl_source(SOURCE, &["v", "f"]).expect("bounded source");
}

#[test]
fn msl_source_validation_rejects_empty_and_oversized_input() {
    assert_eq!(
        validate_msl_source("", &["main"])
            .expect_err("empty source")
            .operation,
        "source bounds"
    );
    let oversized = "a".repeat(64 * 1024 + 1);
    assert_eq!(
        validate_msl_source(&oversized, &["main"])
            .expect_err("oversized source")
            .operation,
        "source bounds"
    );
    assert_eq!(
        validate_msl_source(SOURCE, &[""])
            .expect_err("empty entry")
            .operation,
        "source bounds"
    );
}

#[test]
fn graphics_pass_contract_accepts_a_bounded_pass() {
    let targets = one_target();
    let draws = one_draw(DepthState::DISABLED);
    valid_pass(&targets, &draws, None)
        .validate_contract()
        .expect("bounded pass");
}

#[test]
fn graphics_pass_contract_rejects_invalid_bounds() {
    let targets = one_target();
    let draws = one_draw(DepthState::DISABLED);
    let mut pass = valid_pass(&targets, &draws, None);
    pass.width = 0;
    assert!(pass.validate_contract().is_err(), "zero width");

    let mut pass = valid_pass(&targets, &draws, None);
    pass.height = 16_385;
    assert!(pass.validate_contract().is_err(), "oversized height");

    let too_many = [targets[0]; 5];
    assert!(
        valid_pass(&too_many, &draws, None)
            .validate_contract()
            .is_err(),
        "too many color targets"
    );

    let mut target = targets;
    target[0].clear[2] = 2.0;
    assert!(
        valid_pass(&target, &draws, None)
            .validate_contract()
            .is_err(),
        "clear channel outside 0..=1"
    );
}

#[test]
fn graphics_pass_contract_rejects_non_finite_and_depth_mismatch() {
    let targets = one_target();
    let mut draws = one_draw(DepthState::DISABLED);
    draws[0].positions[1][0] = f32::NAN;
    assert!(
        valid_pass(&targets, &draws, None)
            .validate_contract()
            .is_err(),
        "non-finite position"
    );

    let draws = one_draw(DepthState {
        compare: DepthCompare::Less,
        write: true,
    });
    assert!(
        valid_pass(&targets, &draws, None)
            .validate_contract()
            .is_err(),
        "depth state without an attachment"
    );
    valid_pass(&targets, &draws, Some(0.5))
        .validate_contract()
        .expect("depth state with an attachment");
}

#[test]
fn graphics_pass_contract_rejects_bad_constant_slots() {
    let targets = one_target();
    let draws = one_draw(DepthState::DISABLED);
    let bytes = [0_u8; 16];
    let duplicate = [
        ConstantBufferBinding {
            slot: 0,
            bytes: &bytes,
        },
        ConstantBufferBinding {
            slot: 0,
            bytes: &bytes,
        },
    ];
    let mut pass = valid_pass(&targets, &draws, None);
    pass.vertex_constants = &duplicate;
    assert!(
        pass.validate_contract().is_err(),
        "duplicate constant slots"
    );
}
