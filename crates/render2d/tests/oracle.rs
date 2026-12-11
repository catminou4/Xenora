// SPDX-License-Identifier: GPL-3.0-or-later

//! Parity tests against the independent Python oracle vectors in
//! `fixtures/fonts/oracle-vectors.txt`. The oracle reimplements the
//! documented determinism contract from the public specifications without
//! reading this crate; agreement is verification, not self-reference.

use std::collections::BTreeMap;
use xenora_render2d::geom::{Point, flatten_quadratic};
use xenora_render2d::raster::{FillRule, fill_coverage};

fn vectors() -> BTreeMap<String, String> {
    let text = std::fs::read_to_string("../../fixtures/fonts/oracle-vectors.txt")
        .or_else(|_| std::fs::read_to_string("fixtures/fonts/oracle-vectors.txt"))
        .expect("oracle vectors readable");
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            Some((key.to_string(), value.to_string()))
        })
        .collect()
}

fn rows(value: &str) -> Vec<Vec<u8>> {
    value
        .split(';')
        .map(|row| row.split(',').map(|v| v.parse().unwrap()).collect())
        .collect()
}

#[test]
fn quadratic_flattening_matches_oracle() {
    let v = vectors();
    let cases = [
        (
            Point::new(0.0, 0.0),
            Point::new(50.0, 100.0),
            Point::new(100.0, 0.0),
        ),
        (
            Point::new(0.0, 0.0),
            Point::new(0.0, 0.0),
            Point::new(0.0, 0.0),
        ),
        (
            Point::new(10.0, 10.0),
            Point::new(20.0, 10.0),
            Point::new(30.0, 10.0),
        ),
    ];
    for (index, (p0, c, p1)) in cases.into_iter().enumerate() {
        let flat = flatten_quadratic(p0, c, p1);
        let expected: usize = v[&format!("quad{index}.count")].parse().unwrap();
        assert_eq!(flat.len(), expected, "case {index} count");
        for (j, point) in flat.iter().enumerate() {
            let expected: Vec<f64> = v[&format!("quad{index}.pt{j}")]
                .split(',')
                .map(|x| x.parse().unwrap())
                .collect();
            assert!(
                (point.x - expected[0]).abs() < 1e-6 && (point.y - expected[1]).abs() < 1e-6,
                "case {index} point {j}: got {point:?} expected {expected:?}"
            );
        }
    }
}

#[test]
fn triangle_coverage_matches_oracle() {
    let v = vectors();
    let expected = rows(&v["tri.rows"]);
    let tri = vec![vec![
        Point::new(1.0, 1.0),
        Point::new(7.0, 1.0),
        Point::new(1.0, 7.0),
    ]];
    let mask = fill_coverage(&tri, FillRule::Alternate, 8, 8);
    for (y, row) in expected.iter().enumerate() {
        for (x, &alpha) in row.iter().enumerate() {
            assert_eq!(mask.at(x as u32, y as u32), alpha, "pixel {x},{y}");
        }
    }
}

fn star_points(v: &BTreeMap<String, String>) -> Vec<Point> {
    // Exact decimal literals emitted by the oracle: bit-identical inputs
    // keep the parity contract inside deterministic IEEE arithmetic.
    (0..5)
        .map(|i| {
            let parts: Vec<f64> = v[&format!("star.pt{i}")]
                .split(',')
                .map(|x| x.parse().unwrap())
                .collect();
            Point::new(parts[0], parts[1])
        })
        .collect()
}

#[test]
fn pentagram_fill_rules_match_oracle() {
    let v = vectors();
    let star = vec![star_points(&v)];
    let alternate = fill_coverage(&star, FillRule::Alternate, 16, 16);
    let winding = fill_coverage(&star, FillRule::Winding, 16, 16);
    let expected_alt = rows(&v["star.alternate"]);
    let expected_wind = rows(&v["star.winding"]);
    for y in 0..16u32 {
        for x in 0..16u32 {
            assert_eq!(
                alternate.at(x, y),
                expected_alt[y as usize][x as usize],
                "alternate {x},{y}"
            );
            assert_eq!(
                winding.at(x, y),
                expected_wind[y as usize][x as usize],
                "winding {x},{y}"
            );
        }
    }
    // Semantic content of the rule difference: the center pentagon is
    // inside under winding and outside under even-odd.
    assert_eq!(alternate.at(8, 8), 0, "center outside even-odd");
    assert!(winding.at(8, 8) > 200, "center inside winding");
}

#[test]
fn synthetic_font_metrics_match_oracle() {
    let v = vectors();
    let data = std::fs::read("../../fixtures/fonts/xenora-synth.ttf")
        .or_else(|_| std::fs::read("fixtures/fonts/xenora-synth.ttf"))
        .expect("font readable");
    let font = xenora_render2d::ttf::Font::parse(&data).expect("font parses");
    let m = font.metrics();
    assert_eq!(m.units_per_em, v["font.upem"].parse().unwrap());
    assert_eq!(m.ascent, v["font.ascent"].parse().unwrap());
    assert_eq!(m.descent, v["font.descent"].parse().unwrap());
    assert_eq!(m.line_gap, v["font.linegap"].parse().unwrap());
    assert_eq!(font.glyph_count(), v["font.glyphs"].parse().unwrap());
    let a = font.glyph_metrics(font.glyph_index('A' as u32));
    assert_eq!(a.advance_width, v["font.adv34"].parse().unwrap());
    let left: u16 = v["font.kernleft"].parse().unwrap();
    let right: u16 = v["font.kernright"].parse().unwrap();
    let value: i16 = v["font.kernval"].parse().unwrap();
    assert_eq!(font.kern_pair(left, right), value);
    // The oracle's kern pair is ('A','V') per the generator design.
    assert_eq!(left, font.glyph_index('A' as u32));
    assert_eq!(right, font.glyph_index('V' as u32));
}
