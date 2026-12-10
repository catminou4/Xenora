// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_render2d::bool_geom::{self, CombineMode, Geometry};
use xenora_render2d::canvas::{
    Bitmap, BitmapFormat, CompositeMode, ExtendMode, Interpolation, Layer,
};
use xenora_render2d::geom;
use xenora_render2d::raster::{self, FillRule};
use xenora_render2d::stroke::{LineCap, StrokeStyle};
use xenora_render2d::{Brush, Canvas2D, Color, GradientStop, Matrix3x2, Point, Rect};

fn p(x: f64, y: f64) -> Point {
    Point::new(x, y)
}
fn rect(x: f64, y: f64, r: f64, b: f64) -> Vec<Point> {
    vec![p(x, y), p(r, y), p(r, b), p(x, b)]
}
fn g(c: &[Vec<Point>]) -> Geometry<'_> {
    Geometry {
        contours: c,
        rule: FillRule::Alternate,
    }
}
fn winding(c: &[Vec<Point>]) -> Geometry<'_> {
    Geometry {
        contours: c,
        rule: FillRule::Winding,
    }
}
fn oracle(name: &str) -> Vec<f64> {
    include_str!("render2d_oracle.txt")
        .lines()
        .find_map(|line| {
            let (key, values) = line.split_once('=')?;
            (key == name).then(|| values.split(',').map(|x| x.parse().unwrap()).collect())
        })
        .unwrap()
}

#[test]
fn polygon_boolean_and_tessellation() {
    let l = vec![vec![
        p(0., 0.),
        p(2., 0.),
        p(2., 4.),
        p(6., 4.),
        p(6., 6.),
        p(0., 6.),
    ]];
    let square = vec![rect(1., 1., 5., 5.)];
    let expected = oracle("areas");
    assert_eq!(bool_geom::area(g(&l)).unwrap(), expected[0]);
    assert_eq!(bool_geom::area(g(&square)).unwrap(), expected[1]);
    for (i, mode) in [
        CombineMode::Union,
        CombineMode::Intersect,
        CombineMode::Xor,
        CombineMode::Exclude,
    ]
    .into_iter()
    .enumerate()
    {
        let output = bool_geom::combine(g(&l), g(&square), mode).unwrap();
        assert_eq!(
            bool_geom::area(winding(&output)).unwrap(),
            expected[i + 2],
            "{mode:?}"
        );
        let mesh = bool_geom::tessellate(winding(&output)).unwrap();
        let triangle_area = mesh
            .iter()
            .map(|[a, b, c]| ((b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)).abs() / 2.)
            .sum::<f64>();
        assert_eq!(triangle_area, expected[i + 2]);
    }
    let ring = vec![rect(0., 0., 6., 6.), rect(2., 2., 4., 4.)];
    assert_eq!(bool_geom::area(g(&ring)).unwrap(), oracle("ring")[0]);
    assert!(!bool_geom::contains(g(&ring), p(3., 3.)).unwrap());
    assert!(bool_geom::contains(g(&ring), p(1., 1.)).unwrap());
    let outline = bool_geom::outline(g(&ring)).unwrap();
    assert_eq!(outline.len(), 2);
    assert_eq!(
        bool_geom::length(winding(&outline), &[true, true]).unwrap(),
        32.
    );
}

#[test]
fn arcs_and_widen() {
    let mut ellipse = vec![p(4., 0.)];
    ellipse.extend(geom::flatten_arc(
        p(4., 0.),
        p(-4., 0.),
        p(4., 3.),
        0.,
        false,
        true,
    ));
    ellipse.extend(geom::flatten_arc(
        p(-4., 0.),
        p(4., 0.),
        p(4., 3.),
        0.,
        false,
        true,
    ));
    assert_eq!(ellipse.last(), Some(&p(4., 0.)));
    for q in &ellipse {
        assert!((q.x * q.x / 16. + q.y * q.y / 9. - 1.).abs() < 0.001);
    }
    let area = bool_geom::area(g(&[ellipse])).unwrap();
    assert!((area - oracle("ellipse_area")[0]).abs() < 2.);
    let line = vec![vec![p(2., 2.), p(8., 2.)]];
    let widened = bool_geom::widen(
        g(&line),
        &[false],
        2.,
        &StrokeStyle {
            cap: LineCap::Square,
            ..StrokeStyle::default()
        },
    )
    .unwrap();
    assert_eq!(bool_geom::area(winding(&widened)).unwrap(), 16.);
    assert!(bool_geom::contains(winding(&widened), p(1.5, 2.)).unwrap());
    assert!(!bool_geom::contains(winding(&widened), p(0.5, 2.)).unwrap());
}

#[test]
fn radial_bitmap_and_layers() {
    let mut canvas = Canvas2D::new(9, 9).unwrap();
    let brush = Brush::RadialGradient {
        center: p(4.5, 4.5),
        origin_offset: p(2., 0.),
        radius: p(4., 3.),
        stops: vec![
            GradientStop {
                position: 0.,
                color: Color::BLACK,
            },
            GradientStop {
                position: 1.,
                color: Color::WHITE,
            },
        ],
        extend: ExtendMode::Clamp,
        transform: Matrix3x2::IDENTITY,
        opacity: 1.,
    };
    canvas.fill_rectangle(Rect::new(0., 0., 9., 9.), &brush);
    for (i, x) in [6, 5, 3, 0].into_iter().enumerate() {
        assert_eq!(canvas.pixels()[(4 * 9 + x) * 4], oracle("radial")[i] as u8);
    }
    let bitmap = Bitmap::new(
        2,
        1,
        BitmapFormat::Rgba8,
        vec![255, 0, 0, 255, 0, 255, 0, 255],
    )
    .unwrap();
    let brush = Brush::Bitmap {
        bitmap,
        extend_x: ExtendMode::Wrap,
        extend_y: ExtendMode::Clamp,
        interpolation: Interpolation::Nearest,
        transform: Matrix3x2::translation(1., 0.),
        opacity: 1.,
    };
    canvas.clear(Color::BLACK);
    let mask = raster::fill_coverage(&[rect(1., 1., 5., 5.)], FillRule::Alternate, 9, 9);
    canvas
        .push_layer(Layer {
            mask: Some(mask),
            opacity_mask: None,
            opacity: 0.5,
            composite: CompositeMode::SourceOver,
            blur_sigma: 0.,
        })
        .unwrap();
    canvas.fill_rectangle(Rect::new(0., 0., 9., 9.), &brush);
    canvas.pop_layer().unwrap();
    let at = |x: usize, y: usize| &canvas.pixels()[(y * 9 + x) * 4..(y * 9 + x) * 4 + 4];
    assert_eq!(at(1, 1), &[128, 0, 0, 255]);
    assert_eq!(at(2, 1), &[0, 128, 0, 255]);
    assert_eq!(at(0, 1), &[0, 0, 0, 255]);
    assert!(canvas.pop_layer().is_err());
}

#[test]
fn bounded_deterministic_geometry_inputs() {
    let mut state = 0x91ac763du32;
    let mut rng = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        ((state >> 24) % 15) as f64
    };
    for _ in 0..8192 {
        let c = vec![(0..6).map(|_| p(rng(), rng())).collect()];
        let d = vec![(0..4).map(|_| p(rng(), rng())).collect()];
        let _ = bool_geom::area(g(&c)).unwrap();
        let _ = bool_geom::combine(g(&c), g(&d), CombineMode::Xor);
        let _ = bool_geom::contains(g(&c), p(rng(), rng())).unwrap();
    }
    let too_large = vec![vec![p(0., 0.); bool_geom::MAX_EDGES + 1]];
    assert_eq!(
        bool_geom::area(g(&too_large)),
        Err(bool_geom::GeometryError::Budget)
    );
}

#[test]
fn transformed_widen_and_custom_dashes() {
    use xenora_render2d::stroke::DashStyle;
    let line = vec![vec![p(2., 2.), p(8., 2.)]];
    let style = StrokeStyle {
        cap: LineCap::Flat,
        end_cap: Some(LineCap::Square),
        ..StrokeStyle::default()
    };
    let result =
        bool_geom::widen_transformed(g(&line), &[false], 2., &style, Matrix3x2::scale(2., 3.))
            .unwrap();
    assert_eq!(bool_geom::area(winding(&result)).unwrap(), 84.);
    assert!(bool_geom::contains(winding(&result), p(8., 8.5)).unwrap());
    assert!(!bool_geom::contains(winding(&result), p(8., 9.5)).unwrap());

    let mut values = [0.; 16];
    values[..2].copy_from_slice(&[1., 1.]);
    let style = StrokeStyle {
        cap: LineCap::Flat,
        dash_cap: Some(LineCap::Flat),
        dash: DashStyle::Custom { values, len: 2 },
        ..StrokeStyle::default()
    };
    let line = vec![vec![p(0., 0.), p(6., 0.)]];
    let result = bool_geom::widen(g(&line), &[false], 1., &style).unwrap();
    assert_eq!(bool_geom::area(winding(&result)).unwrap(), 3.);
    assert!(bool_geom::contains(winding(&result), p(0.5, 0.)).unwrap());
    assert!(!bool_geom::contains(winding(&result), p(1.5, 0.)).unwrap());
    assert_eq!(
        bool_geom::widen(g(&line), &[false], 1e-9, &style),
        Err(bool_geom::GeometryError::Budget)
    );
}

#[test]
fn degenerate_and_coincident_edges() {
    let a = vec![rect(0., 0., 4., 4.)];
    let b = vec![rect(4., 0., 8., 4.)];
    let united = bool_geom::combine(g(&a), g(&b), CombineMode::Union).unwrap();
    assert_eq!(united.len(), 1);
    assert_eq!(bool_geom::length(winding(&united), &[true]).unwrap(), 24.);
    assert!(
        bool_geom::combine(g(&a), g(&a), CombineMode::Xor)
            .unwrap()
            .is_empty()
    );
    assert!(
        bool_geom::combine(g(&a), g(&b), CombineMode::Intersect)
            .unwrap()
            .is_empty()
    );
    let degenerate = vec![vec![p(0., 0.), p(5., 0.)]];
    assert!(!bool_geom::contains(g(&degenerate), p(2., 0.)).unwrap());
}

#[test]
fn source_copy_and_gaussian_layers() {
    let mut canvas = Canvas2D::new(9, 9).unwrap();
    canvas.clear(Color::WHITE);
    canvas
        .push_layer(Layer {
            mask: None,
            opacity_mask: None,
            opacity: 0.5,
            composite: CompositeMode::SourceCopy,
            blur_sigma: 0.,
        })
        .unwrap();
    canvas.fill_rectangle(
        Rect::new(4., 4., 5., 5.),
        &Brush::Solid(Color::new(1., 0., 0., 1.)),
    );
    canvas.pop_layer().unwrap();
    let at = |x: usize, y: usize| {
        let offset = (y * 9 + x) * 4;
        <[u8; 4]>::try_from(&canvas.pixels()[offset..offset + 4]).unwrap()
    };
    assert_eq!(at(0, 0), [255, 255, 255, 128]);
    assert_eq!(at(4, 4), [255, 128, 128, 255]);

    canvas.clear(Color::TRANSPARENT);
    canvas
        .push_layer(Layer {
            mask: None,
            opacity_mask: None,
            opacity: 1.,
            composite: CompositeMode::SourceOver,
            blur_sigma: 1.,
        })
        .unwrap();
    canvas.fill_rectangle(
        Rect::new(4., 4., 5., 5.),
        &Brush::Solid(Color::new(1., 0., 0., 1.)),
    );
    canvas.pop_layer().unwrap();
    let alpha = |x: usize, y: usize| canvas.pixels()[(y * 9 + x) * 4 + 3];
    // Independent normalized Gaussian values for sigma=1 and radius=3:
    // center tap = 1/(sum exp(-k*k/2) for k=-3..3)^2.
    assert_eq!(alpha(4, 4), 41);
    assert_eq!(alpha(3, 4), 25);
    assert_eq!(alpha(5, 4), 25);
    assert_eq!(alpha(4, 3), 25);
    assert_eq!(alpha(0, 0), 0);
}
