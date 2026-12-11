// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit-LOD reference sampling for tightly packed RGBA8 UNORM textures.
//!
//! Coordinate, filtering and mip selection rules follow the public D3D11.3
//! functional specification, sections 5.3.5–8 and 7.18.7–12:
//! https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm
//! Cube face orientation follows the diagrams at
//! https://learn.microsoft.com/en-us/windows/win32/direct3d9/cubic-environment-mapping
//! Linear cube filtering remaps edge taps to adjacent faces and distributes
//! a missing corner tap over the three relevant texels. Filtering uses full precision CPU arithmetic.

use crate::{
    DxbcError,
    color_format::ColorFormat,
    interp::{AddressMode, Filter},
};

const MAX_AXIS: usize = 4096;
const MAX_LAYERS: usize = 2048;
const MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureDimension {
    One,
    Two,
    TwoArray,
    Cube,
    Three,
}

/// Tightly packed rows, ordered from the first layer/face/depth slice.
/// Cube face order is positive X, negative X, positive Y, negative Y,
/// positive Z, negative Z. Array faces/layers do not shrink across mip levels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextureLevel {
    pub width: usize,
    pub height: usize,
    pub depth: usize,
    pub rgba8: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimensionalTexture {
    pub dimension: TextureDimension,
    pub levels: Vec<TextureLevel>,
}

impl DimensionalTexture {
    pub fn validate(&self) -> Result<(), DxbcError> {
        let base = self
            .levels
            .first()
            .ok_or_else(|| DxbcError::new(0, "dimensional texture has no levels"))?;
        let valid_dimensions = match self.dimension {
            TextureDimension::One => base.height == 1 && base.depth == 1,
            TextureDimension::Two => base.depth == 1,
            TextureDimension::TwoArray => (1..=MAX_LAYERS).contains(&base.depth),
            TextureDimension::Cube => base.width == base.height && base.depth == 6,
            TextureDimension::Three => (1..=2048).contains(&base.depth),
        };
        let axis_limit = if self.dimension == TextureDimension::Three {
            2048
        } else {
            MAX_AXIS
        };
        if !valid_dimensions
            || !(1..=axis_limit).contains(&base.width)
            || !(1..=axis_limit).contains(&base.height)
        {
            return Err(DxbcError::new(0, "invalid dimensional texture extent"));
        }

        let mut expected = [base.width, base.height, base.depth];
        let mut total = 0usize;
        for (index, level) in self.levels.iter().enumerate() {
            if [level.width, level.height, level.depth] != expected {
                return Err(DxbcError::new(0, "invalid dimensional mip extent"));
            }
            let byte_count = expected
                .into_iter()
                .try_fold(4usize, usize::checked_mul)
                .ok_or_else(|| DxbcError::new(0, "dimensional texture size overflow"))?;
            total = total
                .checked_add(byte_count)
                .filter(|&count| count <= MAX_BYTES)
                .ok_or_else(|| DxbcError::new(0, "dimensional texture exceeds byte budget"))?;
            if level.rgba8.len() != byte_count {
                return Err(DxbcError::new(0, "invalid dimensional texture byte count"));
            }
            let last = expected[0] == 1
                && expected[1] == 1
                && (self.dimension != TextureDimension::Three || expected[2] == 1);
            if last && index + 1 < self.levels.len() {
                return Err(DxbcError::new(0, "dimensional mip chain exceeds extent"));
            }
            expected[0] = (expected[0] / 2).max(1);
            expected[1] = (expected[1] / 2).max(1);
            if self.dimension == TextureDimension::Three {
                expected[2] = (expected[2] / 2).max(1);
            }
        }
        Ok(())
    }

    /// Sample with an explicit LOD. This profile uses one spatial filter
    /// for both minification and magnification. Sampler LOD bias/clamps are
    /// applied by the caller before this method; the remaining LOD is
    /// clamped to the logical view's mip range.
    pub fn sample(
        &self,
        coordinate: [f32; 3],
        lod: f32,
        min_mag: Filter,
        mip_filter: Filter,
        address: [AddressMode; 3],
    ) -> Result<[f32; 4], DxbcError> {
        self.validate()?;
        let coordinate_count = match self.dimension {
            TextureDimension::One => 1,
            TextureDimension::Two => 2,
            _ => 3,
        };
        if !lod.is_finite()
            || coordinate[..coordinate_count]
                .iter()
                .any(|v| !v.is_finite())
        {
            return Err(DxbcError::new(0, "nonfinite dimensional sample"));
        }
        let coordinates = coordinate.map(f64::from);
        let lod = f64::from(lod).clamp(0.0, (self.levels.len() - 1) as f64);
        let sample_level =
            |index: usize| self.sample_level(&self.levels[index], coordinates, min_mag, address);
        let result = match mip_filter {
            Filter::Point => sample_level((lod + 0.5).floor() as usize)?,
            Filter::Linear => {
                let lower = lod.floor() as usize;
                let weight = lod - lower as f64;
                let first = sample_level(lower)?;
                if weight == 0.0 {
                    first
                } else {
                    let second = sample_level(lower + 1)?;
                    std::array::from_fn(|c| first[c] * (1.0 - weight) + second[c] * weight)
                }
            }
        };
        Ok(result.map(|value| value as f32))
    }

    fn sample_level(
        &self,
        level: &TextureLevel,
        coordinates: [f64; 3],
        filter: Filter,
        address: [AddressMode; 3],
    ) -> Result<[f64; 4], DxbcError> {
        let [u, v, w] = coordinates;
        let (x, y, z) = match self.dimension {
            TextureDimension::One => (
                axis_taps(u, level.width, filter, address[0]),
                fixed(0),
                fixed(0),
            ),
            TextureDimension::Two => (
                axis_taps(u, level.width, filter, address[0]),
                axis_taps(v, level.height, filter, address[1]),
                fixed(0),
            ),
            TextureDimension::TwoArray => {
                // D3D11 array coordinates are unnormalized, rounded
                // nearest-even then clamped. They are never filtered.
                let layer = w.round_ties_even().clamp(0.0, (level.depth - 1) as f64) as usize;
                (
                    axis_taps(u, level.width, filter, address[0]),
                    axis_taps(v, level.height, filter, address[1]),
                    fixed(layer),
                )
            }
            TextureDimension::Three => (
                axis_taps(u, level.width, filter, address[0]),
                axis_taps(v, level.height, filter, address[1]),
                axis_taps(w, level.depth, filter, address[2]),
            ),
            TextureDimension::Cube => return sample_cube(level, coordinates, filter),
        };
        let mut result = [0.0; 4];
        for (iz, wz) in z {
            for (iy, wy) in y {
                for (ix, wx) in x {
                    let weight = wx * wy * wz;
                    if weight != 0.0 {
                        let value = match ix.zip(iy).zip(iz) {
                            Some(((ix, iy), iz)) => {
                                let start = ((iz * level.height + iy) * level.width + ix) * 4;
                                std::array::from_fn(|c| f64::from(level.rgba8[start + c]) / 255.0)
                            }
                            None => crate::interp::border_color(&address),
                        };
                        for (sum, value) in result.iter_mut().zip(value) {
                            *sum += value * weight;
                        }
                    }
                }
            }
        }
        Ok(result)
    }
}

/// Tightly packed typed 2D mip chain. Missing channels follow the codec's
/// defaults and HDR components retain their floating-point range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedTextureLevel {
    pub width: usize,
    pub height: usize,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedTexture {
    pub format: ColorFormat,
    pub levels: Vec<FormattedTextureLevel>,
}

impl FormattedTexture {
    pub fn validate(&self) -> Result<(), DxbcError> {
        let first = self
            .levels
            .first()
            .ok_or_else(|| DxbcError::new(0, "formatted texture has no levels"))?;
        let mut width = first.width;
        let mut height = first.height;
        if !(1..=MAX_AXIS).contains(&width) || !(1..=MAX_AXIS).contains(&height) {
            return Err(DxbcError::new(0, "invalid formatted texture extent"));
        }
        let mut total = 0usize;
        for (index, level) in self.levels.iter().enumerate() {
            let size = width * height * self.format.bytes_per_pixel();
            total = total
                .checked_add(size)
                .filter(|&size| size <= MAX_BYTES)
                .ok_or_else(|| DxbcError::new(0, "formatted texture exceeds byte budget"))?;
            if level.width != width
                || level.height != height
                || level.bytes.len() != size
                || (width == 1 && height == 1 && index + 1 < self.levels.len())
            {
                return Err(DxbcError::new(0, "invalid formatted texture mip layout"));
            }
            width = (width / 2).max(1);
            height = (height / 2).max(1);
        }
        Ok(())
    }

    pub fn sample(
        &self,
        coordinate: [f32; 3],
        lod: f32,
        min_mag: Filter,
        mip_filter: Filter,
        address: [AddressMode; 3],
    ) -> Result<[f32; 4], DxbcError> {
        self.validate()?;
        let [u, v, _] = coordinate.map(f64::from);
        if !u.is_finite() || !v.is_finite() || !lod.is_finite() {
            return Err(DxbcError::new(0, "nonfinite formatted texture coordinate"));
        }
        let lod = f64::from(lod).clamp(0.0, (self.levels.len() - 1) as f64);
        let sample_level = |index: usize| -> Result<[f64; 4], DxbcError> {
            let level = &self.levels[index];
            let size = self.format.bytes_per_pixel();
            let mut result = [0.0f64; 4];
            for (y, wy) in axis_taps(v, level.height, min_mag, address[1]) {
                for (x, wx) in axis_taps(u, level.width, min_mag, address[0]) {
                    let weight = wy * wx;
                    if weight == 0.0 {
                        continue;
                    }
                    let color = match x.zip(y) {
                        Some((x, y)) => {
                            let offset = (y * level.width + x) * size;
                            self.format.decode(&level.bytes[offset..offset + size])?
                        }
                        None => crate::interp::border_color(&address).map(|v| v as f32),
                    };
                    if weight == 1.0 {
                        return Ok(color.map(f64::from));
                    }
                    for (sum, component) in result.iter_mut().zip(color) {
                        *sum += f64::from(component) * weight;
                    }
                }
            }
            Ok(result)
        };
        let result = match mip_filter {
            Filter::Point => sample_level((lod + 0.5).floor() as usize)?,
            Filter::Linear => {
                let lower = lod.floor() as usize;
                let weight = lod - lower as f64;
                let first = sample_level(lower)?;
                if weight == 0.0 {
                    first
                } else {
                    let second = sample_level(lower + 1)?;
                    std::array::from_fn(|channel| {
                        first[channel] * (1.0 - weight) + second[channel] * weight
                    })
                }
            }
        };
        Ok(result.map(|value| value as f32))
    }
}

type Taps = [(Option<usize>, f64); 2];

fn fixed(index: usize) -> Taps {
    [(Some(index), 1.0), (Some(index), 0.0)]
}

fn axis_taps(coord: f64, size: usize, filter: Filter, mode: AddressMode) -> Taps {
    let coordinate = crate::interp::coordinate(coord, size, mode);
    let index = |value| crate::interp::texel(value, size, mode);
    match filter {
        Filter::Point => [(index(coordinate.floor() as i64), 1.0), (None, 0.0)],
        Filter::Linear => {
            let coordinate = coordinate - 0.5;
            let floor = coordinate.floor() as i64;
            let fraction = coordinate - floor as f64;
            [(index(floor), 1.0 - fraction), (index(floor + 1), fraction)]
        }
    }
}

fn project_cube(direction: [f64; 3]) -> Result<(usize, f64, f64), DxbcError> {
    let [x, y, z] = direction;
    let [ax, ay, az] = direction.map(f64::abs);
    if ax.max(ay).max(az) == 0.0 {
        return Err(DxbcError::new(0, "zero cube direction"));
    }
    // D3D11.3 section 7.18.7 uses Z, Y, X priority for equal magnitudes.
    let (face, major, s, t) = if az >= ax && az >= ay {
        if z > 0.0 {
            (4, az, x, -y)
        } else {
            (5, az, -x, -y)
        }
    } else if ay >= ax {
        if y > 0.0 {
            (2, ay, x, z)
        } else {
            (3, ay, x, -z)
        }
    } else if x > 0.0 {
        (0, ax, -z, -y)
    } else {
        (1, ax, z, -y)
    };
    Ok((face, (s / major + 1.0) * 0.5, (t / major + 1.0) * 0.5))
}

/// Inverse of the face projection for an extended texel center.
fn cube_direction(face: usize, u: f64, v: f64) -> [f64; 3] {
    let s = 2.0 * u - 1.0;
    let t = 2.0 * v - 1.0;
    match face {
        0 => [1.0, -t, -s],
        1 => [-1.0, -t, s],
        2 => [s, 1.0, t],
        3 => [s, -1.0, -t],
        4 => [s, -t, 1.0],
        5 => [-s, -t, -1.0],
        _ => unreachable!(),
    }
}

fn sample_cube(
    level: &TextureLevel,
    direction: [f64; 3],
    filter: Filter,
) -> Result<[f64; 4], DxbcError> {
    let (face, u, v) = project_cube(direction)?;
    let size = level.width as i64;
    let clamp = |index: i64| index.clamp(0, size - 1);
    let read = |face: usize, x: i64, y: i64| {
        let offset =
            ((face * level.height + clamp(y) as usize) * level.width + clamp(x) as usize) * 4;
        std::array::from_fn::<_, 4, _>(|c| f64::from(level.rgba8[offset + c]) / 255.0)
    };
    let x = u * size as f64;
    let y = v * size as f64;
    if filter == Filter::Point {
        return Ok(read(face, x.floor() as i64, y.floor() as i64));
    }
    // A tap beyond a face edge is projected onto the adjacent face. Each
    // extended texel center is at most one texel outside the primary face.
    let adjacent = |x: i64, y: i64| -> Result<[f64; 4], DxbcError> {
        let u = (x as f64 + 0.5) / size as f64;
        let v = (y as f64 + 0.5) / size as f64;
        let (other, u, v) = project_cube(cube_direction(face, u, v))?;
        Ok(read(
            other,
            (u * size as f64).floor() as i64,
            (v * size as f64).floor() as i64,
        ))
    };
    let tap = |x: i64, y: i64| -> Result<[f64; 4], DxbcError> {
        match (x == clamp(x), y == clamp(y)) {
            (true, true) => Ok(read(face, x, y)),
            (true, false) | (false, true) => adjacent(x, y),
            (false, false) => {
                // Section 7.18.12's three-way reference corner sample.
                let center = read(face, x, y);
                let horizontal = adjacent(x, clamp(y))?;
                let vertical = adjacent(clamp(x), y)?;
                Ok(std::array::from_fn(|c| {
                    (center[c] + horizontal[c] + vertical[c]) / 3.0
                }))
            }
        }
    };
    let x = x - 0.5;
    let y = y - 0.5;
    let x0 = x.floor() as i64;
    let y0 = y.floor() as i64;
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;
    let mut result = [0.0; 4];
    for (x, wx) in [(x0, 1.0 - fx), (x0 + 1, fx)] {
        for (y, wy) in [(y0, 1.0 - fy), (y0 + 1, fy)] {
            for (value, sample) in result.iter_mut().zip(tap(x, y)?) {
                *value += wx * wy * sample;
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAMP: [AddressMode; 3] = [AddressMode::Clamp; 3];
    const POINT: Filter = Filter::Point;
    const LINEAR: Filter = Filter::Linear;

    fn level(width: usize, height: usize, depth: usize, bytes: Vec<u8>) -> TextureLevel {
        TextureLevel {
            width,
            height,
            depth,
            rgba8: bytes,
        }
    }

    #[test]
    fn one_dimensional_spatial_and_mip_filters() {
        let texture = DimensionalTexture {
            dimension: TextureDimension::One,
            levels: vec![
                level(2, 1, 1, vec![0, 0, 0, 255, 255, 255, 255, 255]),
                level(1, 1, 1, vec![255, 0, 0, 255]),
            ],
        };
        assert_eq!(
            texture
                .sample([0.25, 0.0, 0.0], 0.0, POINT, POINT, CLAMP)
                .unwrap(),
            [0., 0., 0., 1.]
        );
        assert_eq!(
            texture
                .sample([0.5, 0.0, 0.0], 0.0, LINEAR, POINT, CLAMP)
                .unwrap(),
            [0.5, 0.5, 0.5, 1.]
        );
        assert_eq!(
            texture
                .sample([0.25, 0.0, 0.0], 0.5, POINT, LINEAR, CLAMP)
                .unwrap(),
            [0.5, 0., 0., 1.]
        );
        assert_eq!(
            texture
                .sample([0.25, 0.0, 0.0], 0.5, POINT, POINT, CLAMP)
                .unwrap(),
            [1., 0., 0., 1.]
        );
        assert_eq!(
            texture
                .sample(
                    [-0.25, 0.0, 0.0],
                    -2.0,
                    POINT,
                    POINT,
                    [AddressMode::Wrap, AddressMode::Clamp, AddressMode::Clamp]
                )
                .unwrap(),
            [1.; 4]
        );
    }

    #[test]
    fn array_nearest_even_selects_without_spatial_layer_blending() {
        let texture = DimensionalTexture {
            dimension: TextureDimension::TwoArray,
            levels: vec![level(
                2,
                2,
                3,
                [
                    [255, 0, 0, 255].repeat(4),
                    [0, 255, 0, 255].repeat(4),
                    [0, 0, 255, 255].repeat(4),
                ]
                .concat(),
            )],
        };
        for (layer, expected) in [
            (-10.0, [1., 0., 0., 1.]),
            (0.5, [1., 0., 0., 1.]),
            (1.0, [0., 1., 0., 1.]),
            (1.5, [0., 0., 1., 1.]),
            (100.0, [0., 0., 1., 1.]),
        ] {
            assert_eq!(
                texture
                    .sample([0.5, 0.5, layer], 0.0, LINEAR, POINT, CLAMP)
                    .unwrap(),
                expected
            );
        }
    }

    #[test]
    fn volume_interpolation_filters_eight_distinct_voxels() {
        let mut bytes = Vec::new();
        for z in 0..2 {
            for y in 0..2 {
                for x in 0..2 {
                    bytes.extend([x * 255, y * 255, z * 255, 255]);
                }
            }
        }
        let texture = DimensionalTexture {
            dimension: TextureDimension::Three,
            levels: vec![level(2, 2, 2, bytes), level(1, 1, 1, vec![0, 0, 0, 255])],
        };
        assert_eq!(
            texture.sample([0.5; 3], 0.0, LINEAR, POINT, CLAMP).unwrap(),
            [0.5, 0.5, 0.5, 1.]
        );
        assert_eq!(
            texture
                .sample(
                    [0.25, 0.75, -0.25],
                    0.0,
                    POINT,
                    POINT,
                    [AddressMode::Clamp, AddressMode::Clamp, AddressMode::Wrap]
                )
                .unwrap(),
            [0., 1., 1., 1.]
        );
        assert_eq!(
            texture
                .sample([0.5; 3], 0.5, LINEAR, LINEAR, CLAMP)
                .unwrap(),
            [0.25, 0.25, 0.25, 1.]
        );
    }

    #[test]
    fn cube_face_order_orientation_and_edge_filtering() {
        let mut bytes = Vec::new();
        for face in 0..6 {
            for y in 0..2 {
                for x in 0..2 {
                    bytes.extend([face * 40, x * 255, y * 255, 255]);
                }
            }
        }
        let texture = DimensionalTexture {
            dimension: TextureDimension::Cube,
            levels: vec![level(2, 2, 6, bytes)],
        };
        // Directions project to the top-left texel center of each face.
        let directions = [
            [1., 0.5, 0.5],
            [-1., 0.5, -0.5],
            [-0.5, 1., -0.5],
            [-0.5, -1., 0.5],
            [-0.5, 0.5, 1.],
            [0.5, 0.5, -1.],
        ];
        for (face, direction) in directions.into_iter().enumerate() {
            let expected = [(face * 40) as f32 / 255.0, 0., 0., 1.];
            assert_eq!(
                texture.sample(direction, 0.0, POINT, POINT, CLAMP).unwrap(),
                expected
            );
        }
        assert_eq!(
            texture
                .sample([1., 0., 0.], 0.0, LINEAR, POINT, CLAMP)
                .unwrap(),
            [0., 0.5, 0.5, 1.]
        );
        // +X left edge blends its x=0 texels with +Z's x=1 texels.
        assert_eq!(
            texture
                .sample([1., 0., 0.875], 0.0, LINEAR, POINT, CLAMP)
                .unwrap(),
            [60. / 255., 0.375, 0.5, 1.]
        );
        // Equal major magnitudes select +Y before +X.
        assert_eq!(
            texture
                .sample([1., 1., 0.], 0.0, POINT, POINT, CLAMP)
                .unwrap(),
            [80. / 255., 1., 1., 1.]
        );
        assert!(texture.sample([0.; 3], 0.0, POINT, POINT, CLAMP).is_err());
    }

    #[test]
    fn malformed_extents_and_nonfinite_samples_refused() {
        let mut texture = DimensionalTexture {
            dimension: TextureDimension::TwoArray,
            levels: vec![level(2, 2, 2, vec![0; 32]), level(1, 1, 2, vec![0; 8])],
        };
        assert!(texture.validate().is_ok());
        assert!(
            texture
                .sample([0., 0., f32::NAN], 0.0, POINT, POINT, CLAMP)
                .is_err()
        );
        texture.levels[1].depth = 1;
        assert!(texture.validate().is_err());
        texture.levels[1].depth = 2;
        texture.levels[1].rgba8.pop();
        assert!(texture.validate().is_err());
    }

    #[test]
    fn formatted_float_mips_retain_range_and_default_components() {
        let texture = FormattedTexture {
            format: ColorFormat::R32Float,
            levels: vec![
                FormattedTextureLevel {
                    width: 2,
                    height: 2,
                    bytes: [-4.0f32, 8.0, 12.0, 16.0]
                        .into_iter()
                        .flat_map(f32::to_le_bytes)
                        .collect(),
                },
                FormattedTextureLevel {
                    width: 1,
                    height: 1,
                    bytes: 20.0f32.to_le_bytes().to_vec(),
                },
            ],
        };
        assert_eq!(
            texture
                .sample([0.25, 0.25, 0.0], 0.0, POINT, POINT, CLAMP)
                .unwrap(),
            [-4.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(
            texture
                .sample([0.5, 0.5, 0.0], 0.0, LINEAR, POINT, CLAMP)
                .unwrap(),
            [8.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(
            texture
                .sample([0.5, 0.5, 0.0], 0.5, LINEAR, LINEAR, CLAMP)
                .unwrap(),
            [14.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(
            texture
                .sample(
                    [-0.25, 0.25, 0.0],
                    0.0,
                    POINT,
                    POINT,
                    [AddressMode::Wrap; 3]
                )
                .unwrap(),
            [8.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(
            texture
                .sample([0.0; 3], 100.0, POINT, POINT, CLAMP)
                .unwrap(),
            [20.0, 0.0, 0.0, 1.0]
        );
    }
}
