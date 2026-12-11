// SPDX-License-Identifier: GPL-3.0-or-later

//! Antialiased 2D vector canvas over an RGBA8 framebuffer: premultiplied
//! Source-Over composition, solid and linear-gradient brushes, affine
//! transforms, an axis-aligned clip stack, bitmap blits and text stamping.
//!
//! Composition contract: brushes produce straight-alpha colors in [0, 1];
//! the effective source alpha is multiplied by the geometry coverage
//! (0-255 scaled to [0, 1]). Composition is exact premultiplied Source-Over
//! computed in `f64` — `out = src + dst * (1 - src_a)` per channel — and
//! written back with `f64::round` (half away from zero) after clamping.
//! The framebuffer stores straight-alpha RGBA8; destination pixels are
//! converted through the premultiplied form on every operation, which is
//! exact for the opaque destinations this engine targets.

use crate::geom::{Matrix3x2, Point, Rect};
use crate::raster::{self, CoverageMask, FillRule};
use crate::stroke::{self, StrokeStyle};
use crate::text::TextLayout;
use std::ops::Sub;

pub const MAX_CANVAS_DIMENSION: u32 = 512;
const MAX_CLIP_DEPTH: usize = 32;
const MAX_GRADIENT_STOPS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Color {
    pub const fn new(r: f64, g: f64, b: f64, a: f64) -> Self {
        Self { r, g, b, a }
    }

    pub const WHITE: Self = Self::new(1.0, 1.0, 1.0, 1.0);
    pub const BLACK: Self = Self::new(0.0, 0.0, 0.0, 1.0);
    pub const TRANSPARENT: Self = Self::new(0.0, 0.0, 0.0, 0.0);

    fn clamped(self) -> Self {
        Self {
            r: self.r.clamp(0.0, 1.0),
            g: self.g.clamp(0.0, 1.0),
            b: self.b.clamp(0.0, 1.0),
            a: self.a.clamp(0.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    /// Interpolation position in [0, 1]; clamped.
    pub position: f64,
    pub color: Color,
}

#[derive(Clone, Debug)]
pub enum Brush {
    Solid(Color),
    /// Linear gradient from `start` to `end` in local space, pad-clamped
    /// at both ends, stops interpolated in premultiplied space.
    LinearGradient {
        start: Point,
        end: Point,
        stops: Vec<GradientStop>,
    },
    RadialGradient {
        center: Point,
        origin_offset: Point,
        radius: Point,
        stops: Vec<GradientStop>,
        extend: ExtendMode,
        transform: Matrix3x2,
        opacity: f64,
    },
    Bitmap {
        bitmap: Bitmap,
        extend_x: ExtendMode,
        extend_y: ExtendMode,
        interpolation: Interpolation,
        transform: Matrix3x2,
        opacity: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtendMode {
    Clamp,
    Wrap,
    Mirror,
}

impl ExtendMode {
    fn extend(self, t: f64) -> f64 {
        match self {
            Self::Clamp => t.clamp(0., 1.),
            Self::Wrap => t.rem_euclid(1.),
            Self::Mirror => 1. - (t.rem_euclid(2.) - 1.).abs(),
        }
    }
    fn index(self, t: f64, n: u32) -> u32 {
        let n = n as f64;
        match self {
            Self::Clamp => t.clamp(0., n - 1.) as u32,
            Self::Wrap => t.rem_euclid(n) as u32,
            Self::Mirror => {
                let i = t.rem_euclid(2. * n);
                if i >= n {
                    (2. * n - 1. - i) as u32
                } else {
                    i as u32
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitmapFormat {
    Rgba8,
    Bgra8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Nearest,
    Bilinear,
}

#[derive(Clone, Debug)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub format: BitmapFormat,
    /// Tightly packed pixels in row-major order.
    pub pixels: Vec<u8>,
}

impl Bitmap {
    pub fn new(width: u32, height: u32, format: BitmapFormat, pixels: Vec<u8>) -> Option<Self> {
        if width == 0
            || height == 0
            || width > MAX_CANVAS_DIMENSION
            || height > MAX_CANVAS_DIMENSION
            || pixels.len() != (width * height * 4) as usize
        {
            return None;
        }
        Some(Self {
            width,
            height,
            format,
            pixels,
        })
    }

    fn texel(&self, x: u32, y: u32) -> Color {
        let base = ((y * self.width + x) * 4) as usize;
        let (c0, c1, c2, a) = (
            self.pixels[base],
            self.pixels[base + 1],
            self.pixels[base + 2],
            self.pixels[base + 3],
        );
        let (r, g, b) = match self.format {
            BitmapFormat::Rgba8 => (c0, c1, c2),
            BitmapFormat::Bgra8 => (c2, c1, c0),
        };
        Color {
            r: f64::from(r) / 255.0,
            g: f64::from(g) / 255.0,
            b: f64::from(b) / 255.0,
            a: f64::from(a) / 255.0,
        }
    }
    fn sample(&self, p: Point, x: ExtendMode, y: ExtendMode, mode: Interpolation) -> Color {
        if !p.x.is_finite()
            || !p.y.is_finite()
            || self.width == 0
            || self.height == 0
            || (self.width as usize)
                .checked_mul(self.height as usize)
                .and_then(|n| n.checked_mul(4))
                != Some(self.pixels.len())
        {
            return Color::TRANSPARENT;
        }
        let texel = |a: f64, b: f64| self.texel(x.index(a, self.width), y.index(b, self.height));
        if mode == Interpolation::Nearest {
            return texel(p.x.floor(), p.y.floor());
        }
        let fx = p.x - 0.5;
        let fy = p.y - 0.5;
        let u = fx - fx.floor();
        let v = fy - fy.floor();
        let mut rgba = [0.; 4];
        for (a, b, w) in [
            (0., 0., (1. - u) * (1. - v)),
            (1., 0., u * (1. - v)),
            (0., 1., (1. - u) * v),
            (1., 1., u * v),
        ] {
            let c = texel(fx.floor() + a, fy.floor() + b);
            rgba[0] += c.r * c.a * w;
            rgba[1] += c.g * c.a * w;
            rgba[2] += c.b * c.a * w;
            rgba[3] += c.a * w;
        }
        if rgba[3] <= 0. {
            return Color::TRANSPARENT;
        }
        Color::new(
            rgba[0] / rgba[3],
            rgba[1] / rgba[3],
            rgba[2] / rgba[3],
            rgba[3],
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanvasError {
    /// Width or height exceeds the engine bound or is zero.
    InvalidSize,
    /// Clip stack underflow/overflow or unbalanced begin/end usage.
    ClipStack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositeMode {
    SourceOver,
    SourceCopy,
}

pub struct Layer {
    pub mask: Option<CoverageMask>,
    pub opacity_mask: Option<Brush>,
    pub opacity: f64,
    pub composite: CompositeMode,
    pub blur_sigma: f64,
}

struct LayerFrame {
    parent: Vec<u8>,
    layer: Layer,
    inverse: Matrix3x2,
}

/// RGBA8 straight-alpha framebuffer canvas.
pub struct Canvas2D {
    width: u32,
    height: u32,
    /// Straight-alpha RGBA8, row-major.
    pixels: Vec<u8>,
    transform: Matrix3x2,
    /// Integer device-space clip rectangles, innermost last.
    clips: Vec<[i32; 4]>,
    layers: Vec<LayerFrame>,
}

impl Canvas2D {
    pub fn new(width: u32, height: u32) -> Result<Self, CanvasError> {
        if width == 0
            || height == 0
            || width > MAX_CANVAS_DIMENSION
            || height > MAX_CANVAS_DIMENSION
        {
            return Err(CanvasError::InvalidSize);
        }
        Ok(Self {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
            transform: Matrix3x2::IDENTITY,
            clips: Vec::new(),
            layers: Vec::new(),
        })
    }

    pub fn layer_depth(&self) -> usize {
        self.layers.len()
    }

    pub fn discard_layers(&mut self) {
        if let Some(frame) = self.layers.drain(..).next() {
            self.pixels = frame.parent;
        }
    }

    pub fn push_layer(&mut self, layer: Layer) -> Result<(), CanvasError> {
        if self.layers.len() >= 8
            || !layer.opacity.is_finite()
            || !layer.blur_sigma.is_finite()
            || !(0. ..=16.).contains(&layer.blur_sigma)
            || layer.mask.as_ref().is_some_and(|m| {
                m.width != self.width
                    || m.height != self.height
                    || m.alpha.len() != self.pixels.len() / 4
            })
        {
            return Err(CanvasError::ClipStack);
        }
        let inverse = self.transform.invert().ok_or(CanvasError::ClipStack)?;
        let parent = std::mem::replace(
            &mut self.pixels,
            vec![0; (self.width * self.height * 4) as usize],
        );
        self.layers.push(LayerFrame {
            parent,
            layer,
            inverse,
        });
        Ok(())
    }

    pub fn pop_layer(&mut self) -> Result<(), CanvasError> {
        let frame = self.layers.pop().ok_or(CanvasError::ClipStack)?;
        let src = std::mem::replace(&mut self.pixels, frame.parent);
        let mut premul: Vec<[f64; 4]> = src
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let a = p[3] as f64 / 255.;
                [
                    p[0] as f64 / 255. * a,
                    p[1] as f64 / 255. * a,
                    p[2] as f64 / 255. * a,
                    a,
                ]
            })
            .collect();
        if frame.layer.blur_sigma > 0. {
            gaussian(
                &mut premul,
                self.width as usize,
                self.height as usize,
                frame.layer.blur_sigma,
            );
        }
        let clip = self.effective_clip();
        for y in clip[1].max(0)..clip[3].min(self.height as i32) {
            for x in clip[0].max(0)..clip[2].min(self.width as i32) {
                let index = y as usize * self.width as usize + x as usize;
                let mut opacity = frame.layer.opacity.clamp(0., 1.);
                if let Some(mask) = &frame.layer.mask {
                    opacity *= mask.alpha[index] as f64 / 255.;
                }
                if let Some(brush) = &frame.layer.opacity_mask {
                    let p = frame
                        .inverse
                        .transform_point(Point::new(x as f64 + 0.5, y as f64 + 0.5));
                    opacity *= Self::eval_brush(brush, p, 1.).3;
                }
                let [r, g, b, a] = premul[index];
                if frame.layer.composite == CompositeMode::SourceCopy {
                    let d = &mut self.pixels[index * 4..index * 4 + 4];
                    let da = d[3] as f64 / 255.;
                    let out = a * opacity + da * (1. - opacity);
                    for (channel, value) in [r, g, b].into_iter().enumerate() {
                        d[channel] = if out > 0. {
                            ((value * opacity + d[channel] as f64 / 255. * da * (1. - opacity))
                                / out
                                * 255.)
                                .round() as u8
                        } else {
                            0
                        };
                    }
                    d[3] = (out * 255.).round() as u8;
                } else {
                    self.composite_pixel(
                        index * 4,
                        r * opacity,
                        g * opacity,
                        b * opacity,
                        a * opacity,
                    );
                }
            }
        }
        Ok(())
    }

    pub fn replace_pixels(&mut self, pixels: Vec<u8>) -> Result<(), CanvasError> {
        if pixels.len() != self.pixels.len() || !self.layers.is_empty() {
            return Err(CanvasError::InvalidSize);
        }
        self.pixels = pixels;
        Ok(())
    }
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Read-only view of the framebuffer, straight-alpha RGBA8 row-major.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn transform(&self) -> Matrix3x2 {
        self.transform
    }

    pub fn set_transform(&mut self, transform: Matrix3x2) {
        self.transform = transform;
    }

    /// Push an axis-aligned clip rectangle in local space. The rectangle is
    /// transformed by the current transform and its device-space bounding
    /// box is intersected with the current clip.
    pub fn push_axis_aligned_clip(&mut self, rect: Rect) -> Result<(), CanvasError> {
        if self.clips.len() >= MAX_CLIP_DEPTH {
            return Err(CanvasError::ClipStack);
        }
        let corners = [
            Point::new(rect.left, rect.top),
            Point::new(rect.right, rect.top),
            Point::new(rect.right, rect.bottom),
            Point::new(rect.left, rect.bottom),
        ];
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for corner in corners {
            let p = self.transform.transform_point(corner);
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        let parent = self.effective_clip();
        let clip = [
            (min_x.ceil() as i32).max(parent[0]),
            (min_y.ceil() as i32).max(parent[1]),
            (max_x.floor() as i32).min(parent[2]),
            (max_y.floor() as i32).min(parent[3]),
        ];
        self.clips.push(clip);
        Ok(())
    }

    pub fn pop_axis_aligned_clip(&mut self) -> Result<(), CanvasError> {
        self.clips.pop().ok_or(CanvasError::ClipStack)?;
        Ok(())
    }

    fn effective_clip(&self) -> [i32; 4] {
        self.clips
            .last()
            .copied()
            .unwrap_or([0, 0, self.width as i32, self.height as i32])
    }

    /// Fill the whole canvas with `color` ignoring transform and clips,
    /// replacing rather than compositing (Direct2D `Clear` semantics).
    pub fn clear(&mut self, color: Color) {
        let c = color.clamped();
        let px = [
            (c.r * 255.0).round() as u8,
            (c.g * 255.0).round() as u8,
            (c.b * 255.0).round() as u8,
            (c.a * 255.0).round() as u8,
        ];
        for chunk in self.pixels.as_chunks_mut::<4>().0.iter_mut() {
            chunk.copy_from_slice(&px);
        }
    }

    fn eval_brush(brush: &Brush, local: Point, opacity: f64) -> (f64, f64, f64, f64) {
        let color = match brush {
            Brush::Solid(color) => color.clamped(),
            Brush::Bitmap {
                bitmap,
                extend_x,
                extend_y,
                interpolation,
                transform,
                opacity: brush_opacity,
            } => {
                let Some(inv) = transform.invert() else {
                    return (0., 0., 0., 0.);
                };
                let mut color = bitmap.sample(
                    inv.transform_point(local),
                    *extend_x,
                    *extend_y,
                    *interpolation,
                );
                color.a *= brush_opacity.clamp(0., 1.);
                color
            }
            Brush::RadialGradient {
                center,
                origin_offset,
                radius,
                stops,
                extend,
                transform,
                opacity: brush_opacity,
            } => {
                let Some(inv) = transform.invert() else {
                    return (0., 0., 0., 0.);
                };
                let p = inv.transform_point(local) - *center;
                if radius.x <= 0. || radius.y <= 0. {
                    return (0., 0., 0., 0.);
                }
                let f = Point::new(origin_offset.x / radius.x, origin_offset.y / radius.y);
                let q = Point::new(p.x / radius.x, p.y / radius.y) - f;
                let a = q.x * q.x + q.y * q.y;
                let b = 2. * (f.x * q.x + f.y * q.y);
                let c = f.x * f.x + f.y * f.y - 1.;
                let discriminant = b * b - 4. * a * c;
                let t = if a == 0. {
                    0.
                } else if discriminant < 0. {
                    1.
                } else {
                    let intersection = (-b + discriminant.sqrt()) / (2. * a);
                    if intersection > 0. {
                        1. / intersection
                    } else {
                        1.
                    }
                };
                let mut stops: Vec<_> = stops.iter().take(MAX_GRADIENT_STOPS).copied().collect();
                stops.sort_by(|a, b| a.position.total_cmp(&b.position));
                let mut color = if stops.is_empty() {
                    Color::TRANSPARENT
                } else {
                    gradient_color(&stops, extend.extend(t))
                };
                color.a *= brush_opacity.clamp(0., 1.);
                color
            }
            Brush::LinearGradient { start, end, stops } => {
                let mut stops: Vec<GradientStop> = stops
                    .iter()
                    .take(MAX_GRADIENT_STOPS)
                    .map(|s| GradientStop {
                        position: s.position.clamp(0.0, 1.0),
                        color: s.color.clamped(),
                    })
                    .collect();
                stops.sort_by(|a, b| a.position.total_cmp(&b.position));
                stops.dedup_by(|a, b| {
                    if (a.position - b.position).abs() < 1e-12 {
                        b.position = a.position;
                        true
                    } else {
                        false
                    }
                });
                if stops.is_empty() {
                    Color::TRANSPARENT
                } else {
                    let direction = end.sub(*start);
                    let len2 = direction.x * direction.x + direction.y * direction.y;
                    let t = if len2 < 1e-12 {
                        0.0
                    } else {
                        let rel = local.sub(*start);
                        ((rel.x * direction.x + rel.y * direction.y) / len2).clamp(0.0, 1.0)
                    };
                    gradient_color(&stops, t)
                }
            }
        };
        // Premultiplied channels with coverage opacity applied.
        let a = color.a * opacity;
        (
            color.r * color.a * opacity,
            color.g * color.a * opacity,
            color.b * color.a * opacity,
            a,
        )
    }

    /// Composite one coverage mask with a brush. `local_to_device` maps
    /// brush-space coordinates; `mask_offset` positions the mask in the
    /// device framebuffer.
    fn stamp_mask(
        &mut self,
        mask: &CoverageMask,
        mask_origin: [i32; 2],
        brush: &Brush,
        device_to_local: &Matrix3x2,
    ) {
        let clip = self.effective_clip();
        for my in 0..mask.height as i32 {
            let dy = mask_origin[1] + my;
            if dy < clip[1] || dy >= clip[3] || dy < 0 || dy >= self.height as i32 {
                continue;
            }
            for mx in 0..mask.width as i32 {
                let coverage = mask.at(mx as u32, my as u32);
                if coverage == 0 {
                    continue;
                }
                let dx = mask_origin[0] + mx;
                if dx < clip[0] || dx >= clip[2] || dx < 0 || dx >= self.width as i32 {
                    continue;
                }
                let local = device_to_local
                    .transform_point(Point::new(f64::from(dx) + 0.5, f64::from(dy) + 0.5));
                let (sr, sg, sb, sa) = Self::eval_brush(brush, local, f64::from(coverage) / 255.0);
                if sa <= 0.0 {
                    continue;
                }
                let base = ((dy as u32 * self.width + dx as u32) * 4) as usize;
                self.composite_pixel(base, sr, sg, sb, sa);
            }
        }
    }

    fn composite_pixel(&mut self, base: usize, sr: f64, sg: f64, sb: f64, sa: f64) {
        let dr = f64::from(self.pixels[base]) / 255.0;
        let dg = f64::from(self.pixels[base + 1]) / 255.0;
        let db = f64::from(self.pixels[base + 2]) / 255.0;
        let da = f64::from(self.pixels[base + 3]) / 255.0;
        // Convert the straight-alpha destination into premultiplied form.
        let pr = dr * da;
        let pg = dg * da;
        let pb = db * da;
        let out_a = sa + da * (1.0 - sa);
        let out_r = sr + pr * (1.0 - sa);
        let out_g = sg + pg * (1.0 - sa);
        let out_b = sb + pb * (1.0 - sa);
        // Back to straight alpha.
        let (r, g, b) = if out_a > 1e-12 {
            (out_r / out_a, out_g / out_a, out_b / out_a)
        } else {
            (0.0, 0.0, 0.0)
        };
        self.pixels[base] = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.pixels[base + 1] = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.pixels[base + 2] = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.pixels[base + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
    }

    /// Rasterize local-space closed `contours` and composite them with
    /// `brush`. The current transform maps local space to device space.
    pub fn fill_contours(&mut self, contours: &[Vec<Point>], rule: FillRule, brush: &Brush) {
        if contours.is_empty() {
            return;
        }
        let transformed: Vec<Vec<Point>> = contours
            .iter()
            .map(|c| {
                c.iter()
                    .map(|&p| self.transform.transform_point(p))
                    .collect()
            })
            .collect();
        let inverse = match self.transform.invert() {
            Some(inv) => inv,
            None => return,
        };
        let mask = raster::fill_coverage(&transformed, rule, self.width, self.height);
        self.stamp_mask(&mask, [0, 0], brush, &inverse);
    }

    /// Stroke local-space contours (open or closed) and composite with
    /// `brush`. `closed_flags` marks which contours are rings.
    pub fn stroke_contours(
        &mut self,
        contours: &[Vec<Point>],
        closed_flags: &[bool],
        width: f64,
        style: &StrokeStyle,
        brush: &Brush,
    ) {
        // Stroke expansion happens in device space so widths are device
        // units, matching the public Direct2D semantics under the uniform
        // scales this engine targets.
        let inverse = match self.transform.invert() {
            Some(inv) => inv,
            None => return,
        };
        let mut pieces: Vec<Vec<Point>> = Vec::new();
        for (index, contour) in contours.iter().enumerate() {
            let closed = closed_flags.get(index).copied().unwrap_or(false);
            let device: Vec<Point> = contour
                .iter()
                .map(|&p| self.transform.transform_point(p))
                .collect();
            pieces.extend(stroke::stroke_polyline(&device, width, closed, style));
        }
        if pieces.is_empty() {
            return;
        }
        // Identity transform for stamping: pieces are already in device
        // space, but the brush is evaluated in the original local space
        // through the same inverse.
        let mask = raster::fill_coverage(&pieces, FillRule::Winding, self.width, self.height);
        self.stamp_mask(&mask, [0, 0], brush, &inverse);
    }

    /// Convenience: fill an axis-aligned rectangle in local space.
    pub fn fill_rectangle(&mut self, rect: Rect, brush: &Brush) {
        let contour = vec![
            Point::new(rect.left, rect.top),
            Point::new(rect.right, rect.top),
            Point::new(rect.right, rect.bottom),
            Point::new(rect.left, rect.bottom),
        ];
        self.fill_contours(&[contour], FillRule::Alternate, brush);
    }

    /// Blit `bitmap` into `dest` (local space) with Source-Over composition
    /// and uniform `opacity`.
    pub fn draw_bitmap(
        &mut self,
        bitmap: &Bitmap,
        dest: Rect,
        opacity: f64,
        interpolation: Interpolation,
    ) {
        let inverse = match self.transform.invert() {
            Some(inv) => inv,
            None => return,
        };
        let clip = self.effective_clip();
        // Device-space bounding box of the destination rectangle.
        let corners = [
            Point::new(dest.left, dest.top),
            Point::new(dest.right, dest.top),
            Point::new(dest.right, dest.bottom),
            Point::new(dest.left, dest.bottom),
        ];
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for corner in corners {
            let p = self.transform.transform_point(corner);
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        let x0 = (min_x.ceil() as i32).max(clip[0]).max(0);
        let y0 = (min_y.ceil() as i32).max(clip[1]).max(0);
        let x1 = (max_x.floor() as i32).min(clip[2]).min(self.width as i32);
        let y1 = (max_y.floor() as i32).min(clip[3]).min(self.height as i32);
        let opacity = opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return;
        }
        for dy in y0..y1 {
            for dx in x0..x1 {
                // Inverse-map the device pixel center into local space,
                // then into bitmap texel coordinates.
                let local =
                    inverse.transform_point(Point::new(f64::from(dx) + 0.5, f64::from(dy) + 0.5));
                if !dest.contains(local) {
                    continue;
                }
                let u = (local.x - dest.left) / dest.width();
                let v = (local.y - dest.top) / dest.height();
                let color = match interpolation {
                    Interpolation::Nearest => {
                        let tx = ((u * bitmap.width as f64).floor() as u32).min(bitmap.width - 1);
                        let ty = ((v * bitmap.height as f64).floor() as u32).min(bitmap.height - 1);
                        bitmap.texel(tx, ty)
                    }
                    Interpolation::Bilinear => {
                        let fx = u * bitmap.width as f64 - 0.5;
                        let fy = v * bitmap.height as f64 - 0.5;
                        let x0t = fx.floor();
                        let y0t = fy.floor();
                        let wx = fx - x0t;
                        let wy = fy - y0t;
                        let sample = |ox: f64, oy: f64| {
                            let tx = (x0t + ox).clamp(0.0, bitmap.width as f64 - 1.0) as u32;
                            let ty = (y0t + oy).clamp(0.0, bitmap.height as f64 - 1.0) as u32;
                            bitmap.texel(tx, ty)
                        };
                        let c00 = sample(0.0, 0.0);
                        let c10 = sample(1.0, 0.0);
                        let c01 = sample(0.0, 1.0);
                        let c11 = sample(1.0, 1.0);
                        let mix = |a: f64, b: f64, c: f64, d: f64| {
                            a * (1.0 - wx) * (1.0 - wy)
                                + b * wx * (1.0 - wy)
                                + c * (1.0 - wx) * wy
                                + d * wx * wy
                        };
                        Color {
                            r: mix(c00.r, c10.r, c01.r, c11.r),
                            g: mix(c00.g, c10.g, c01.g, c11.g),
                            b: mix(c00.b, c10.b, c01.b, c11.b),
                            a: mix(c00.a, c10.a, c01.a, c11.a),
                        }
                    }
                };
                let sa = color.a * opacity;
                if sa <= 0.0 {
                    continue;
                }
                let base = ((dy as u32 * self.width + dx as u32) * 4) as usize;
                self.composite_pixel(base, color.r * sa, color.g * sa, color.b * sa, sa);
            }
        }
    }

    /// Stamp a laid-out text run with `brush` at layout-box origin
    /// `origin` in local space. Glyph outlines come from the clean-room
    /// parser and are filled with the winding rule.
    pub fn draw_text_layout(&mut self, layout: &TextLayout<'_>, origin: Point, brush: &Brush) {
        for glyph in layout.placed_glyphs() {
            let font = layout.font_at(glyph.font_index);
            let scale = layout.font_size / f64::from(font.metrics().units_per_em);
            let contours = font.glyph_outline(glyph.glyph);
            if contours.is_empty() {
                continue;
            }
            // Font design space is y-up; the device is y-down. The pen
            // position anchors the glyph origin at the baseline.
            let pen_x = origin.x + glyph.x + glyph.offset_x;
            let baseline = origin.y + glyph.baseline - glyph.offset_y;
            let local: Vec<Vec<Point>> = contours
                .iter()
                .map(|contour| {
                    contour
                        .iter()
                        .map(|p| Point::new(pen_x + p.x * scale, baseline - p.y * scale))
                        .collect()
                })
                .collect();
            self.fill_contours(&local, FillRule::Winding, brush);
        }
    }
}

fn gradient_color(stops: &[GradientStop], t: f64) -> Color {
    if stops.len() == 1 {
        return stops[0].color;
    }
    if t <= stops[0].position {
        return stops[0].color;
    }
    if t >= stops[stops.len() - 1].position {
        return stops[stops.len() - 1].color;
    }
    for pair in stops.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if t >= a.position && t <= b.position {
            let span = b.position - a.position;
            let f = if span < 1e-12 {
                1.0
            } else {
                (t - a.position) / span
            };
            // Interpolate in premultiplied space, then un-premultiply.
            let pa = a.color;
            let pb = b.color;
            let alpha = pa.a + (pb.a - pa.a) * f;
            let premul = |ca: f64, cb: f64| (ca * pa.a) + (cb * pb.a - ca * pa.a) * f;
            if alpha <= 1e-12 {
                return Color::new(0.0, 0.0, 0.0, 0.0);
            }
            return Color::new(
                premul(pa.r, pb.r) / alpha,
                premul(pa.g, pb.g) / alpha,
                premul(pa.b, pb.b) / alpha,
                alpha,
            );
        }
    }
    stops[stops.len() - 1].color
}

fn gaussian(pixels: &mut [[f64; 4]], width: usize, height: usize, sigma: f64) {
    let radius = (3. * sigma).ceil() as i32;
    let mut weights: Vec<_> = (-radius..=radius)
        .map(|i| (-0.5 * (i as f64 / sigma).powi(2)).exp())
        .collect();
    let sum = weights.iter().sum::<f64>();
    for w in &mut weights {
        *w /= sum;
    }
    let mut temporary = vec![[0.; 4]; pixels.len()];
    for horizontal in [true, false] {
        let (src, dst): (&[[f64; 4]], &mut [[f64; 4]]) = if horizontal {
            (&*pixels, &mut temporary)
        } else {
            (&temporary, &mut *pixels)
        };
        for y in 0..height {
            for x in 0..width {
                let mut out = [0.; 4];
                for (i, &w) in (-radius..=radius).zip(&weights) {
                    let (sx, sy) = if horizontal {
                        (x as i32 + i, y as i32)
                    } else {
                        (x as i32, y as i32 + i)
                    };
                    if sx >= 0 && sy >= 0 && sx < width as i32 && sy < height as i32 {
                        for (value, channel) in
                            out.iter_mut().zip(src[sy as usize * width + sx as usize])
                        {
                            *value += channel * w;
                        }
                    }
                }
                dst[y * width + x] = out;
            }
        }
    }
}
