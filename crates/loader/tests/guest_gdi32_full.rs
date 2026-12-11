// SPDX-License-Identifier: GPL-3.0-or-later

//! Original two-window PE32+ paint and GDI rasterization witness.
//! Pixel expectations come from the original witness geometry, packed
//! colors, and the synthetic font generator's 5x7 artwork.
use std::sync::Arc;
use xenora_loader::services::gdi32::{register_session_font, window_frames};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/gdi32-full/gdi32-full.exe");
const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/xenora-synth.ttf");

fn star_contains(x: i32, y: i32) -> bool {
    let star = [
        (10, 2),
        (12, 8),
        (18, 8),
        (13, 12),
        (15, 18),
        (10, 14),
        (5, 18),
        (7, 12),
        (2, 8),
        (8, 8),
    ];
    let mut inside = false;
    let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
    for ((ax, ay), (bx, by)) in star
        .iter()
        .copied()
        .zip(star.iter().copied().cycle().skip(1))
    {
        let (ax, ay, bx, by) = (f64::from(ax), f64::from(ay), f64::from(bx), f64::from(by));
        if (ay > py) != (by > py) && px < ax + (py - ay) * (bx - ax) / (by - ay) {
            inside = !inside;
        }
    }
    inside
}

fn text_ink(x: i32, y: i32, left: i32, rows: &[&str; 7]) -> bool {
    (left..left + 5).contains(&x)
        && (22..29).contains(&y)
        && rows[(y - 22) as usize].as_bytes()[(x - left) as usize] == b'#'
}

fn first_pixel(x: i32, y: i32) -> [u8; 4] {
    if !(1..39).contains(&x) || !(1..31).contains(&y) {
        return [0, 0, 0, 255];
    }
    let mut pixel = [17, 34, 51, 255];
    let (dx, dy) = (2 * x + 1 - 20, 2 * y + 1 - 20);
    let circle = dx * dx + dy * dy <= 64;
    if (star_contains(x, y) ^ circle) && !((9..11).contains(&x) && (4..6).contains(&y)) {
        pixel = [200, 40, 80, 255];
    }
    if (22..26).contains(&x) && (2..6).contains(&y) {
        pixel = if (x - 22) / 2 == (y - 2) / 2 {
            [255, 255, 0, 255]
        } else {
            [0, 255, 255, 255]
        };
    }
    if (22..26).contains(&x) && (8..10).contains(&y) {
        pixel = if y == 8 {
            [0, 255, 255, 255]
        } else {
            [255, 255, 0, 255]
        };
    }
    if (22..24).contains(&x) && (12..14).contains(&y) {
        pixel = [136, 17, 25, 255];
    }
    if (22..24).contains(&x) && (16..18).contains(&y) {
        pixel = [17 ^ 0x55, 34 ^ 0x0f, 51 ^ 0xaa, 255];
    }
    let a = [
        ".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
    ];
    let b = [
        "####.", "#...#", "#...#", "####.", "#...#", "#...#", "####.",
    ];
    if text_ink(x, y, 3, &a) || text_ink(x, y, 13, &b) {
        pixel = [250, 240, 230, 255];
    }
    pixel
}

fn second_pixel(x: i32, y: i32) -> [u8; 4] {
    if (2..18).contains(&x) && (3..14).contains(&y) {
        [7, 140, 220, 255]
    } else {
        [0, 0, 0, 255]
    }
}

#[derive(Clone, Copy)]
enum Engine {
    Interpreter,
    Dbt,
}

fn verify(engine: Engine) {
    for quantum in [1, 64] {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        register_session_font(&state, FONT).expect("register original synthetic font");
        let mut imports = ImportRegistry::new();
        register_standard_services(&mut imports, Arc::clone(&state));
        let layout = StartupLayout {
            image_base: 0x1_4000_0000,
            stack_top: 0x2_0001_0000,
            tls_base: 0x3_0000_0000,
        };
        let outcome = match engine {
            Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
                GUEST,
                layout,
                imports,
                Arc::clone(&state),
                8_000_000,
                quantum,
                |_| {},
            ),
            Engine::Dbt => run_synthetic_startup_scheduled(
                GUEST,
                layout,
                imports,
                Arc::clone(&state),
                8_000_000,
                quantum,
                |_| {},
            ),
        }
        .expect("start original GDI guest");
        assert_eq!(
            outcome.execution.exit_reason,
            ExitReason::ProcessExit(0),
            "guest assertion exits with its witness.c line (quantum {quantum})"
        );
        assert_eq!(state.exit_status(), Some(0));
        let frames = window_frames(&state);
        assert_eq!(frames.len(), 2);
        for frame in frames.values() {
            let expected: fn(i32, i32) -> [u8; 4] = match (frame.width, frame.height) {
                (40, 32) => first_pixel,
                (20, 16) => second_pixel,
                extent => panic!("unexpected frame extent {extent:?}"),
            };
            assert_eq!(frame.pixels.len(), (frame.width * frame.height) as usize);
            for y in 0..frame.height {
                for x in 0..frame.width {
                    let actual = frame.pixels[(y * frame.width + x) as usize];
                    assert_eq!(
                        actual,
                        expected(x as i32, y as i32),
                        "window {}x{} pixel ({x},{y}) quantum {quantum}",
                        frame.width,
                        frame.height
                    );
                }
            }
        }
        let mut extents: Vec<_> = frames.values().map(|f| (f.width, f.height)).collect();
        extents.sort_unstable();
        assert_eq!(extents, [(20, 16), (40, 32)]);
    }
}

#[test]
fn gdi32_full_interpreter() {
    verify(Engine::Interpreter);
}

#[test]
fn gdi32_full_dbt() {
    verify(Engine::Dbt);
}
