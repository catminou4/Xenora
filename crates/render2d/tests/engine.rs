// SPDX-License-Identifier: GPL-3.0-or-later

//! Engine semantics tests: layout, hit testing, canvas composition,
//! strokes, clipping, transforms, bitmaps — plus the bounded-input
//! fuzzing contract. Expectations are derived from the public semantics
//! and the known geometry of the synthetic test font.

use xenora_render2d::canvas::{
    Bitmap, BitmapFormat, Brush, Canvas2D, Color, GradientStop, Interpolation,
};
use xenora_render2d::geom::{Matrix3x2, Point, Rect};
use xenora_render2d::raster::FillRule;
use xenora_render2d::stroke::{LineCap, LineJoin, StrokeStyle, stroke_polyline};
use xenora_render2d::text::{ParagraphAlignment, TextAlignment, TextLayout};
use xenora_render2d::ttf::Font;

fn font() -> Font {
    let data = std::fs::read("../../fixtures/fonts/xenora-synth.ttf")
        .or_else(|_| std::fs::read("fixtures/fonts/xenora-synth.ttf"))
        .expect("font readable");
    Font::parse(&data).expect("font parses")
}

fn pixel(canvas: &Canvas2D, x: u32, y: u32) -> [u8; 4] {
    let base = ((y * canvas.size().0 + x) * 4) as usize;
    canvas.pixels()[base..base + 4].try_into().unwrap()
}

#[test]
fn layout_metrics_and_kerning() {
    let font = font();
    // "AV" at 20px em: A advance 700, kern -60, V advance 700 in font
    // units -> (700 - 60 + 700) * 20 / 1000 = 26.8 device units.
    let mut layout = TextLayout::new(&font, "AV", 20.0);
    layout.word_wrapping = false;
    let m = layout.metrics();
    assert!((m.width - 26.8).abs() < 1e-9, "width {}", m.width);
    // Line height: (800 + 200 + 200) * 20 / 1000 = 24.
    assert!((m.height - 24.0).abs() < 1e-9, "height {}", m.height);
    assert_eq!(m.line_count, 1);
    // Unkerned pair is exactly two advances.
    let mut layout = TextLayout::new(&font, "AA", 20.0);
    layout.word_wrapping = false;
    assert!((layout.metrics().width - 28.0).abs() < 1e-9);
}

#[test]
fn word_wrapping_breaks_lines() {
    let font = font();
    // "AA AA" at 10px em, max width 30: each "AA" word is 14 wide, the
    // space 4. Line one fits "AA " (18) but not the second word start.
    let mut layout = TextLayout::new(&font, "AA AA", 10.0);
    layout.max_width = 30.0;
    layout.word_wrapping = true;
    let m = layout.metrics();
    assert_eq!(m.line_count, 2, "expected a wrap: {m:?}");
    assert!((m.height - 24.0).abs() < 1e-9);
}

#[test]
fn no_wrapping_when_disabled() {
    let font = font();
    let mut layout = TextLayout::new(&font, "AA AA", 10.0);
    layout.max_width = 30.0;
    layout.word_wrapping = false;
    assert_eq!(layout.metrics().line_count, 1);
}

#[test]
fn centered_alignment_offsets_glyphs() {
    let font = font();
    let mut layout = TextLayout::new(&font, "AA", 10.0);
    layout.word_wrapping = false;
    layout.max_width = 100.0;
    layout.h_align = TextAlignment::Center;
    let glyphs = layout.placed_glyphs();
    // Line width 14: offset (100 - 14) / 2 = 43.
    assert!((glyphs[0].x - 43.0).abs() < 1e-9, "x {}", glyphs[0].x);
    layout.h_align = TextAlignment::Trailing;
    let glyphs = layout.placed_glyphs();
    assert!((glyphs[0].x - 86.0).abs() < 1e-9);
}

#[test]
fn vertical_centering_moves_baseline() {
    let font = font();
    let mut layout = TextLayout::new(&font, "A", 10.0);
    layout.word_wrapping = false;
    layout.max_width = 100.0;
    layout.max_height = 100.0;
    layout.v_align = ParagraphAlignment::Center;
    let glyphs = layout.placed_glyphs();
    // Line height 12 in a 100 box: top 44, baseline = 44 + ascent 8 = 52.
    assert!(
        (glyphs[0].baseline - 52.0).abs() < 1e-9,
        "baseline {}",
        glyphs[0].baseline
    );
}

#[test]
fn hit_testing_positions() {
    let font = font();
    let mut layout = TextLayout::new(&font, "AA", 10.0);
    layout.word_wrapping = false;
    // First glyph spans [0, 7), second [7, 14).
    let hit = layout.hit_test_point(3.0, 6.0);
    assert_eq!(hit.text_position, 0);
    assert!(!hit.is_trailing);
    assert!(hit.inside);
    let hit = layout.hit_test_point(6.5, 6.0);
    assert_eq!(hit.text_position, 0);
    assert!(hit.is_trailing, "near the trailing edge of glyph 0");
    // Caret positions round-trip.
    let (x, _y) = layout.hit_test_text_position(1, false);
    assert!((x - 7.0).abs() < 1e-9, "caret x {x}");
}

#[test]
fn solid_fill_exact_interior_pixels() {
    let mut canvas = Canvas2D::new(16, 16).unwrap();
    canvas.clear(Color::TRANSPARENT);
    // Axis-aligned rectangle on integer boundaries: interior pixels are
    // exactly the brush color, exterior exactly transparent.
    canvas.fill_rectangle(
        Rect::new(2.0, 2.0, 14.0, 14.0),
        &Brush::Solid(Color::new(1.0, 0.0, 0.0, 1.0)),
    );
    assert_eq!(pixel(&canvas, 8, 8), [255, 0, 0, 255]);
    assert_eq!(pixel(&canvas, 0, 0), [0, 0, 0, 0]);
    assert_eq!(pixel(&canvas, 15, 15), [0, 0, 0, 0]);
    // Boundary columns are interior here because the rect edge is exact.
    assert_eq!(pixel(&canvas, 2, 2), [255, 0, 0, 255]);
    assert_eq!(pixel(&canvas, 13, 13), [255, 0, 0, 255]);
}

#[test]
fn source_over_composites_opaque_over_translucent() {
    let mut canvas = Canvas2D::new(8, 8).unwrap();
    canvas.clear(Color::new(0.0, 0.0, 1.0, 1.0));
    // Half-alpha red over opaque blue: out alpha 1, red channel 0.5.
    canvas.fill_rectangle(
        Rect::new(0.0, 0.0, 8.0, 8.0),
        &Brush::Solid(Color::new(1.0, 0.0, 0.0, 0.5)),
    );
    let px = pixel(&canvas, 4, 4);
    assert_eq!(px[3], 255);
    assert!((px[0] as i32 - 128).abs() <= 1, "red {}", px[0]);
    assert!((px[2] as i32 - 127).abs() <= 1, "blue {}", px[2]);
}

#[test]
fn linear_gradient_direction() {
    let mut canvas = Canvas2D::new(16, 4).unwrap();
    canvas.clear(Color::TRANSPARENT);
    let brush = Brush::LinearGradient {
        start: Point::new(0.0, 0.0),
        end: Point::new(16.0, 0.0),
        stops: vec![
            GradientStop {
                position: 0.0,
                color: Color::new(0.0, 0.0, 0.0, 1.0),
            },
            GradientStop {
                position: 1.0,
                color: Color::new(1.0, 1.0, 1.0, 1.0),
            },
        ],
    };
    canvas.fill_rectangle(Rect::new(0.0, 0.0, 16.0, 4.0), &brush);
    let left = pixel(&canvas, 0, 2)[0];
    let mid = pixel(&canvas, 8, 2)[0];
    let right = pixel(&canvas, 15, 2)[0];
    assert!(left < 40, "left dark {left}");
    assert!((mid as i32 - 128).abs() < 40, "mid gray {mid}");
    assert!(right > 200, "right light {right}");
    assert!(left < mid && mid < right, "monotonic");
}

#[test]
fn axis_aligned_clip_restricts_drawing() {
    let mut canvas = Canvas2D::new(16, 16).unwrap();
    canvas.clear(Color::TRANSPARENT);
    canvas
        .push_axis_aligned_clip(Rect::new(4.0, 4.0, 12.0, 12.0))
        .unwrap();
    canvas.fill_rectangle(Rect::new(0.0, 0.0, 16.0, 16.0), &Brush::Solid(Color::WHITE));
    canvas.pop_axis_aligned_clip().unwrap();
    assert_eq!(pixel(&canvas, 8, 8), [255, 255, 255, 255]);
    assert_eq!(pixel(&canvas, 0, 0), [0, 0, 0, 0]);
    assert_eq!(pixel(&canvas, 15, 15), [0, 0, 0, 0]);
    // Clip boundary: pixel centers inside [4,12) drawn.
    assert_eq!(pixel(&canvas, 4, 4), [255, 255, 255, 255]);
    assert_eq!(pixel(&canvas, 12, 12)[3], 0);
}

#[test]
fn transform_rotation_moves_geometry() {
    let mut canvas = Canvas2D::new(32, 32).unwrap();
    canvas.clear(Color::TRANSPARENT);
    // Rotate a horizontal bar 90 degrees about the origin, then translate
    // into view: the bar becomes vertical.
    canvas.set_transform(Matrix3x2::translation(16.0, 16.0).multiply(Matrix3x2::rotation(90.0)));
    canvas.fill_rectangle(Rect::new(-8.0, -2.0, 8.0, 2.0), &Brush::Solid(Color::WHITE));
    // The rotated bar is vertical: x in [14, 18], y in [8, 24].
    assert_eq!(pixel(&canvas, 16, 12)[3], 255, "vertical extent near");
    assert_eq!(pixel(&canvas, 16, 20)[3], 255, "vertical extent far");
    assert_eq!(pixel(&canvas, 16, 4)[3], 0, "outside above");
    assert_eq!(pixel(&canvas, 16, 28)[3], 0, "outside below");
    assert_eq!(pixel(&canvas, 4, 16)[3], 0, "no horizontal extent");
    assert_eq!(pixel(&canvas, 28, 16)[3], 0);
    assert_eq!(pixel(&canvas, 14, 16)[3], 255, "bar thickness");
}

#[test]
fn stroke_rectangle_outline() {
    let pieces = stroke_polyline(
        &[
            Point::new(2.0, 2.0),
            Point::new(14.0, 2.0),
            Point::new(14.0, 14.0),
            Point::new(2.0, 14.0),
        ],
        2.0,
        true,
        &StrokeStyle::default(),
    );
    assert!(!pieces.is_empty());
    let mut canvas = Canvas2D::new(16, 16).unwrap();
    canvas.clear(Color::TRANSPARENT);
    canvas.fill_contours(&pieces, FillRule::Winding, &Brush::Solid(Color::WHITE));
    // Top edge midpoint is painted; center is not.
    assert_eq!(pixel(&canvas, 8, 2)[3], 255, "edge painted");
    assert_eq!(pixel(&canvas, 8, 8)[3], 0, "hollow center");
    assert_eq!(pixel(&canvas, 2, 8)[3], 255, "left edge");
}

#[test]
fn stroke_caps_and_joins_exist() {
    for cap in [
        LineCap::Flat,
        LineCap::Square,
        LineCap::Round,
        LineCap::Triangle,
    ] {
        let style = StrokeStyle {
            cap,
            ..StrokeStyle::default()
        };
        let pieces = stroke_polyline(
            &[Point::new(0.0, 0.0), Point::new(10.0, 0.0)],
            2.0,
            false,
            &style,
        );
        assert!(!pieces.is_empty(), "cap {cap:?} yields geometry");
    }
    for join in [LineJoin::Miter, LineJoin::Bevel, LineJoin::Round] {
        let style = StrokeStyle {
            join,
            ..StrokeStyle::default()
        };
        let pieces = stroke_polyline(
            &[
                Point::new(0.0, 0.0),
                Point::new(10.0, 0.0),
                Point::new(10.0, 10.0),
            ],
            2.0,
            false,
            &style,
        );
        assert!(!pieces.is_empty(), "join {join:?} yields geometry");
    }
}

#[test]
fn bitmap_blit_nearest() {
    let mut canvas = Canvas2D::new(8, 8).unwrap();
    canvas.clear(Color::TRANSPARENT);
    // 2x2 bitmap: red, green, blue, white.
    let pixels = vec![
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 255, 255,
    ];
    let bitmap = Bitmap::new(2, 2, BitmapFormat::Rgba8, pixels).unwrap();
    canvas.draw_bitmap(
        &bitmap,
        Rect::new(0.0, 0.0, 8.0, 8.0),
        1.0,
        Interpolation::Nearest,
    );
    assert_eq!(pixel(&canvas, 1, 1), [255, 0, 0, 255]);
    assert_eq!(pixel(&canvas, 6, 1), [0, 255, 0, 255]);
    assert_eq!(pixel(&canvas, 1, 6), [0, 0, 255, 255]);
    assert_eq!(pixel(&canvas, 6, 6), [255, 255, 255, 255]);
}

#[test]
fn text_rendering_has_coverage_inside_glyphs() {
    let font = font();
    let mut canvas = Canvas2D::new(64, 32).unwrap();
    canvas.clear(Color::TRANSPARENT);
    let mut layout = TextLayout::new(&font, "HI", 20.0);
    layout.word_wrapping = false;
    canvas.draw_text_layout(&layout, Point::new(2.0, 2.0), &Brush::Solid(Color::WHITE));
    let covered = canvas
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] > 0)
        .count();
    assert!(covered > 40, "glyphs cover pixels: {covered}");
}

#[test]
fn composite_glyph_eacute_renders_accent() {
    let font = font();
    // é is the composite: its outline must strictly contain more contours
    // than e alone (base + accent piece).
    let e = font.glyph_outline(font.glyph_index('e' as u32));
    let eacute = font.glyph_outline(font.glyph_index(0xE9));
    assert!(
        eacute.len() > e.len(),
        "composite adds contours: {} vs {}",
        eacute.len(),
        e.len()
    );
    // The accent must sit above the x-height: some contour point of é is
    // higher (larger font-y) than any point of e.
    let max_y = |outline: &Vec<Vec<Point>>| {
        outline
            .iter()
            .flat_map(|c| c.iter().map(|p| p.y))
            .fold(f64::NEG_INFINITY, f64::max)
    };
    assert!(max_y(&eacute) > max_y(&e), "accent above base");
}

#[test]
fn quadratic_circle_glyph_is_round() {
    let font = font();
    // 'O' is drawn with quadratic arcs: its outline is a single contour
    // with no long straight runs — verify it approximates an ellipse by
    // checking the vertical symmetry of its bounds.
    let outline = font.glyph_outline(font.glyph_index('O' as u32));
    assert_eq!(outline.len(), 1);
    let ys: Vec<f64> = outline[0].iter().map(|p| p.y).collect();
    let xs: Vec<f64> = outline[0].iter().map(|p| p.x).collect();
    let min_y = ys.iter().copied().fold(f64::INFINITY, f64::min);
    let max_y = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    // Ellipse centered at (350, 350) radius 250/350: bounds within 30
    // font units of the design.
    assert!((min_x - 100.0).abs() < 30.0, "min_x {min_x}");
    assert!((max_x - 600.0).abs() < 30.0, "max_x {max_x}");
    assert!((min_y - 0.0).abs() < 30.0, "min_y {min_y}");
    assert!((max_y - 700.0).abs() < 30.0, "max_y {max_y}");
}

#[test]
fn corrupt_fonts_never_panic() {
    let data = std::fs::read("../../fixtures/fonts/xenora-synth.ttf")
        .or_else(|_| std::fs::read("fixtures/fonts/xenora-synth.ttf"))
        .expect("font readable");
    // Deterministic fuzz: truncations at every 97 bytes stride, byte
    // corruption at stride, and random-ish mutations from a fixed seed.
    for len in (0..data.len()).step_by(97) {
        let _ = Font::parse(&data[..len]);
    }
    let mut seed = 0x243f6a8885a308d3u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    for round in 0..256 {
        let mut mutated = data.clone();
        for _ in 0..(round % 7) + 1 {
            let at = next() % mutated.len();
            mutated[at] = (next() % 256) as u8;
        }
        if let Ok(font) = Font::parse(&mutated) {
            // Parsed corrupt fonts must still behave: glyph extraction and
            // metrics queries bounded and panic-free.
            for glyph in 0..font.glyph_count().min(64) {
                let outline = font.glyph_outline(glyph);
                assert!(outline.len() <= 1024);
                let _ = font.glyph_metrics(glyph);
            }
            for cp in [0u32, 65, 0xE9, 0xFFFF, 0x10FFFF] {
                let _ = font.glyph_index(cp);
            }
        }
    }
}

#[test]
fn degenerate_geometries_never_panic() {
    let mut canvas = Canvas2D::new(16, 16).unwrap();
    // Empty, single-point and self-intersecting degenerate contours.
    canvas.fill_contours(&[], FillRule::Winding, &Brush::Solid(Color::WHITE));
    canvas.fill_contours(
        &[vec![Point::new(5.0, 5.0)]],
        FillRule::Winding,
        &Brush::Solid(Color::WHITE),
    );
    canvas.fill_contours(
        &[vec![
            Point::new(0.0, 0.0),
            Point::new(16.0, 16.0),
            Point::new(0.0, 16.0),
            Point::new(16.0, 0.0),
        ]],
        FillRule::Winding,
        &Brush::Solid(Color::WHITE),
    );
    // Singular transform: nothing drawn, no panic.
    canvas.set_transform(Matrix3x2 {
        m11: 0.0,
        m12: 0.0,
        m21: 0.0,
        m22: 0.0,
        dx: 0.0,
        dy: 0.0,
    });
    canvas.fill_rectangle(Rect::new(0.0, 0.0, 8.0, 8.0), &Brush::Solid(Color::WHITE));
    // Clip underflow is an error, not a panic.
    assert!(canvas.pop_axis_aligned_clip().is_err());
}
