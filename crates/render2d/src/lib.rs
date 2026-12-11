// SPDX-License-Identifier: GPL-3.0-or-later

//! Clean-room OpenType/TrueType parsing, glyph rasterization, text layout
//! and antialiased 2D vector rendering, written in pure safe Rust from the
//! public OpenType specification (ISO/IEC 14496-22) and the public Microsoft
//! Learn documentation of the DirectWrite/Direct2D object model.
//!
//! Determinism contract:
//! - Polygon coverage uses ordered 4x4 supersampling: every pixel is tested
//!   at sixteen fixed subsample positions in scanline order, and the alpha
//!   value is `covered * 255 / 16` with integer truncation. Scanline
//!   crossings use the half-open `[y0, y1)` edge rule so shared vertices
//!   are counted exactly once.
//! - Bezier flattening is recursive midpoint subdivision with a flatness
//!   tolerance of 0.25 device units and a maximum depth of 16.
//! - All floating point arithmetic uses `f64`; no host math library behavior
//!   beyond the IEEE-754 basic operations is observable.
//! - Composition is exact premultiplied Source-Over with integer rounding
//!   documented in `canvas`.
//!
//! Everything is bounded: fonts, geometries and canvases carry explicit
//! size limits so corrupt or hostile input cannot cause unbounded work.

#![forbid(unsafe_code)]

pub mod bool_geom;
pub mod canvas;
pub mod geom;
pub mod raster;
pub mod stroke;
pub mod text;
pub mod ttf;

pub use canvas::{Bitmap, Brush, Canvas2D, CanvasError, Color, GradientStop};
pub use geom::{Matrix3x2, Point, Rect};
pub use text::{HitTestResult, LayoutMetrics, TextLayout};
pub use ttf::{Font, FontError, FontMetrics, GlyphMetrics};
