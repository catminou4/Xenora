// SPDX-License-Identifier: GPL-3.0-or-later

//! Original bounded spatial-audio calculation utilities.
//!
//! This crate provides finite vector geometry, distance-curve evaluation,
//! horizontal constant-power speaker panning and bounded nonrelativistic
//! Doppler calculations. It is informed by publicly documented X3DAudio
//! concepts, including left-handed coordinates and inverse-distance default
//! volume behavior, but it is not an X3DAudio implementation and does not
//! claim exact proprietary matrix or DSP behavior.
//!
//! Public references:
//!
//! - Microsoft Learn, [X3DAudio Overview](https://learn.microsoft.com/en-us/windows/win32/xaudio2/x3daudio-overview)
//!   for listener/emitter concepts and the documented left-handed coordinate
//!   conversion rule.
//! - Microsoft Learn, [`X3DAUDIO_EMITTER`](https://learn.microsoft.com/en-us/windows/win32/api/x3daudio/ns-x3daudio-x3daudio_emitter)
//!   for the publicly documented default distance-curve shapes.
//! - Microsoft Learn, [`X3DAUDIO_DSP_SETTINGS`](https://learn.microsoft.com/en-us/windows/win32/api/x3daudio/ns-x3daudio-x3daudio_dsp_settings)
//!   for the public meaning and row-major destination/source ordering of a
//!   matrix coefficient table.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::f64::consts::{FRAC_PI_2, PI};
use std::fmt;

/// Nominal speed of sound in metres per second used by the bounded Doppler
/// utility. World units are caller-defined, so callers must use velocities in
/// metres per second when they expect physical units.
pub const SPEED_OF_SOUND_METRES_PER_SECOND: f64 = 343.0;
const MAX_CURVE_POINTS: usize = 16;
const ORIENTATION_TOLERANCE: f64 = 1.0e-3;
const MIN_DOPPLER_FACTOR: f64 = 0.125;
const MAX_DOPPLER_FACTOR: f64 = 8.0;

/// Error reported by spatial-input validation or matrix output validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpatialError {
    /// A position, velocity, orientation, curve coordinate or scalar parameter
    /// was NaN or infinite.
    NonFiniteInput,
    /// Front/top orientation vectors are not finite, normalized and mutually
    /// orthogonal within the crate's documented tolerance.
    InvalidOrientation,
    /// A matrix slice does not match the destination layout channel count.
    InvalidChannelCount,
    /// A distance curve has too few or too many points, unsorted normalized
    /// distances, missing zero/one endpoints or values outside `0..=1`.
    InvalidCurve,
    /// The curve distance scaler is not finite and positive.
    InvalidDistanceScaler,
    /// The Doppler scaler is not finite and non-negative.
    InvalidDopplerScaler,
}

impl fmt::Display for SpatialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteInput => f.write_str("spatial inputs must be finite"),
            Self::InvalidOrientation => {
                f.write_str("orientation vectors must be normalized and orthogonal")
            }
            Self::InvalidChannelCount => {
                f.write_str("matrix length must match the speaker-layout channel count")
            }
            Self::InvalidCurve => f.write_str("distance curve is outside the supported shape"),
            Self::InvalidDistanceScaler => {
                f.write_str("curve distance scaler must be finite and positive")
            }
            Self::InvalidDopplerScaler => {
                f.write_str("Doppler scaler must be finite and non-negative")
            }
        }
    }
}

impl std::error::Error for SpatialError {}

/// Result type used by this crate.
pub type Result<T> = std::result::Result<T, SpatialError>;

/// A double-precision three-dimensional vector.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector3 {
    /// Horizontal right component in the crate's left-handed reference basis.
    pub x: f64,
    /// Vertical up component in the crate's left-handed reference basis.
    pub y: f64,
    /// Horizontal forward component in the crate's left-handed reference basis.
    pub z: f64,
}

impl Vector3 {
    /// Constructs a vector from components.
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    /// Returns the zero vector.
    pub const fn zero() -> Self {
        Self::new(0.0, 0.0, 0.0)
    }

    /// Returns true when every component is finite.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    /// Multiplies every component by `scale`.
    pub fn scale(self, scale: f64) -> Self {
        Self::new(self.x * scale, self.y * scale, self.z * scale)
    }

    /// Returns the Euclidean dot product.
    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    /// Returns the algebraic cross product. In the crate's reference basis
    /// right cross up yields forward, matching the documented left-handed
    /// orientation convention.
    pub fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    /// Returns the Euclidean length. `hypot` is used to avoid unnecessary
    /// overflow for large but finite component magnitudes.
    pub fn length(self) -> f64 {
        self.x.hypot(self.y).hypot(self.z)
    }

    /// Returns a normalized vector, or `None` when the length is non-finite
    /// or too close to zero for stable directional use.
    pub fn normalized(self) -> Option<Self> {
        let length = self.length();
        if length.is_finite() && length > 1.0e-12 {
            Some(self.scale(1.0 / length))
        } else {
            None
        }
    }
}

impl std::ops::Add for Vector3 {
    type Output = Self;

    fn add(self, other: Self) -> Self::Output {
        Vector3::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }
}

impl std::ops::Sub for Vector3 {
    type Output = Self;

    fn sub(self, other: Self) -> Self::Output {
        Vector3::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }
}

/// Converts one position, velocity or orientation vector between the
/// left-handed X3DAudio-style convention and a right-handed convention by
/// negating the Z component. The operation is symmetric.
///
/// This implements only the coordinate conversion publicly documented by
/// Microsoft; it does not perform scene-graph or camera transforms.
pub fn convert_z_handedness(vector: Vector3) -> Vector3 {
    Vector3::new(vector.x, vector.y, -vector.z)
}

/// One point in a normalized piecewise-linear distance curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DistanceCurvePoint {
    /// Normalized distance in the inclusive range `0..=1`. World distance is
    /// divided by the emitter's curve distance scaler before evaluation.
    pub distance: f64,
    /// Output coefficient in the inclusive range `0..=1`.
    pub value: f64,
}

/// A bounded normalized piecewise-linear distance curve.
///
/// The first point must be at normalized distance zero and the last at one,
/// with strictly increasing distances. Evaluation clamps outside input to
/// the endpoint values.
#[derive(Clone, Debug, PartialEq)]
pub struct DistanceCurve {
    points: Vec<DistanceCurvePoint>,
}

impl DistanceCurve {
    /// Validates and constructs a curve from two to sixteen points.
    pub fn new(points: &[DistanceCurvePoint]) -> Result<Self> {
        if points.len() < 2 || points.len() > MAX_CURVE_POINTS {
            return Err(SpatialError::InvalidCurve);
        }
        if points.iter().any(|point| {
            !point.distance.is_finite()
                || !point.value.is_finite()
                || !(0.0..=1.0).contains(&point.distance)
                || !(0.0..=1.0).contains(&point.value)
        }) {
            return Err(SpatialError::InvalidCurve);
        }
        if points[0].distance != 0.0 || points[points.len() - 1].distance != 1.0 {
            return Err(SpatialError::InvalidCurve);
        }
        if points
            .windows(2)
            .any(|window| window[1].distance <= window[0].distance)
        {
            return Err(SpatialError::InvalidCurve);
        }
        Ok(Self {
            points: points.to_vec(),
        })
    }

    /// Returns the validated points.
    pub fn points(&self) -> &[DistanceCurvePoint] {
        &self.points
    }

    /// Evaluates the curve with linear interpolation and endpoint clamping.
    /// Non-finite distances cannot represent a curve position and conservatively
    /// select the zero-distance endpoint rather than panicking.
    pub fn evaluate(&self, normalized_distance: f64) -> f64 {
        if normalized_distance.is_nan() || normalized_distance <= 0.0 {
            return self.points[0].value;
        }
        if normalized_distance >= 1.0 || normalized_distance.is_infinite() {
            return self.points[self.points.len() - 1].value;
        }
        let index = self
            .points
            .windows(2)
            .position(|window| normalized_distance <= window[1].distance)
            .expect("normalized distance is within the final endpoint");
        let left = self.points[index];
        let right = self.points[index + 1];
        let fraction = (normalized_distance - left.distance) / (right.distance - left.distance);
        left.value + fraction * (right.value - left.value)
    }
}

/// A 3D audio listener in left-handed world coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    /// Normalized forward orientation.
    pub orient_front: Vector3,
    /// Normalized top orientation, orthogonal to `orient_front`.
    pub orient_top: Vector3,
    /// World position in caller-defined units.
    pub position: Vector3,
    /// World velocity in caller-defined units per second. It is used only for
    /// Doppler calculation and does not alter position.
    pub velocity: Vector3,
}

impl Listener {
    /// Validates and constructs a listener.
    pub fn new(
        orient_front: Vector3,
        orient_top: Vector3,
        position: Vector3,
        velocity: Vector3,
    ) -> Result<Self> {
        validate_orientation(orient_front, orient_top)?;
        validate_finite(position, velocity)?;
        Ok(Self {
            orient_front,
            orient_top,
            position,
            velocity,
        })
    }
}

/// A mono 3D audio emitter in left-handed world coordinates.
///
/// This initial utility intentionally models one point source. Multichannel
/// emitter channel radii/azimuths and emitter cones are not implied.
#[derive(Clone, Debug, PartialEq)]
pub struct Emitter {
    /// Normalized forward orientation.
    pub orient_front: Vector3,
    /// Normalized top orientation, orthogonal to `orient_front`. It is
    /// validated now to preserve the orientation invariant needed by future
    /// multichannel emitters; mono point-source panning does not use it.
    pub orient_top: Vector3,
    /// World position in caller-defined units.
    pub position: Vector3,
    /// World velocity in caller-defined units per second. It is used only for
    /// Doppler calculation and does not alter position.
    pub velocity: Vector3,
    /// Positive world-unit distance represented by normalized curve distance
    /// one.
    pub curve_distance_scaler: f64,
    /// Doppler effect scaler; zero disables Doppler and one uses the scaled
    /// velocity components directly.
    pub doppler_scaler: f64,
    /// Optional custom volume curve. Absence selects the documented inverse
    /// distance default with no attenuation inside one scaler unit.
    pub volume_curve: Option<DistanceCurve>,
    /// Optional direct-path low-pass coefficient curve. Absence selects the
    /// documented default `(0, 1)` to `(1, 0.75)` response.
    pub lpf_direct_curve: Option<DistanceCurve>,
    /// Optional reverb-path low-pass coefficient curve. Absence selects the
    /// documented constant `0.75` response.
    pub lpf_reverb_curve: Option<DistanceCurve>,
    /// Optional reverb-send curve. Absence selects the documented linear
    /// `(0, 1)` to `(1, 0)` response.
    pub reverb_curve: Option<DistanceCurve>,
}

impl Emitter {
    /// Validates and constructs a mono emitter.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        orient_front: Vector3,
        orient_top: Vector3,
        position: Vector3,
        velocity: Vector3,
        curve_distance_scaler: f64,
        doppler_scaler: f64,
        volume_curve: Option<DistanceCurve>,
        lpf_direct_curve: Option<DistanceCurve>,
        lpf_reverb_curve: Option<DistanceCurve>,
        reverb_curve: Option<DistanceCurve>,
    ) -> Result<Self> {
        validate_orientation(orient_front, orient_top)?;
        validate_finite(position, velocity)?;
        if !curve_distance_scaler.is_finite() || curve_distance_scaler <= 0.0 {
            return Err(SpatialError::InvalidDistanceScaler);
        }
        if !doppler_scaler.is_finite() || doppler_scaler < 0.0 {
            return Err(SpatialError::InvalidDopplerScaler);
        }
        Ok(Self {
            orient_front,
            orient_top,
            position,
            velocity,
            curve_distance_scaler,
            doppler_scaler,
            volume_curve,
            lpf_direct_curve,
            lpf_reverb_curve,
            reverb_curve,
        })
    }
}

/// Explicit destination speaker layout used by the original panning utility.
///
/// Azimuths use zero for front, positive angles toward the listener's right
/// and negative angles toward the listener's left. LFE channels are always
/// silent in this positional mono panner because they do not represent a
/// direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeakerLayout {
    /// Channel order: left, right. Positional azimuths are ±30 degrees.
    Stereo,
    /// Channel order: front-left, front-right, center, LFE, surround-left,
    /// surround-right. Positional azimuths are ±30, zero and ±120 degrees.
    Surround5Point1,
    /// Channel order: front-left, front-right, center, LFE, side-left,
    /// side-right, back-left, back-right. Positional azimuths are ±30, zero,
    /// ±90 and ±150 degrees.
    Surround7Point1,
}

impl SpeakerLayout {
    /// Returns the number of destination channels.
    pub fn channels(self) -> usize {
        match self {
            Self::Stereo => 2,
            Self::Surround5Point1 => 6,
            Self::Surround7Point1 => 8,
        }
    }

    fn speakers(self) -> &'static [(usize, f64)] {
        const STEREO: &[(usize, f64)] = &[(0, -PI / 6.0), (1, PI / 6.0)];
        const SURROUND51: &[(usize, f64)] = &[
            (0, -PI / 6.0),
            (1, PI / 6.0),
            (2, 0.0),
            (4, -2.0 * PI / 3.0),
            (5, 2.0 * PI / 3.0),
        ];
        const SURROUND71: &[(usize, f64)] = &[
            (0, -PI / 6.0),
            (1, PI / 6.0),
            (2, 0.0),
            (4, -FRAC_PI_2),
            (5, FRAC_PI_2),
            (6, -5.0 * PI / 6.0),
            (7, 5.0 * PI / 6.0),
        ];
        match self {
            Self::Stereo => STEREO,
            Self::Surround5Point1 => SURROUND51,
            Self::Surround7Point1 => SURROUND71,
        }
    }
}

/// Results calculated for one listener/mono-emitter pair. Matrix coefficients
/// are returned separately through the caller-provided output slice.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpatialCalculation {
    /// Distance from listener to emitter in caller-defined world units.
    pub emitter_to_listener_distance: f64,
    /// Horizontal emitter azimuth in radians relative to the listener. Zero
    /// is front and positive values are toward the listener's right.
    pub azimuth: f64,
    /// Emitter elevation in radians above the listener's horizontal plane.
    pub elevation: f64,
    /// Distance-dependent amplitude applied to every positional matrix entry.
    pub volume_gain: f64,
    /// Direct-path low-pass coefficient selected by the configured curve.
    pub lpf_direct_coefficient: f64,
    /// Reverb-path low-pass coefficient selected by the configured curve.
    pub lpf_reverb_coefficient: f64,
    /// Reverb send level selected by the configured curve.
    pub reverb_level: f64,
    /// Bounded nonrelativistic Doppler frequency multiplier.
    pub doppler_factor: f64,
    /// Interior angle in radians between the emitter's front orientation and
    /// the direction from the emitter toward the listener.
    pub emitter_to_listener_angle: f64,
    /// Emitter velocity projected onto the emitter-to-listener direction.
    /// Positive values move toward the listener when the listener is in that
    /// direction.
    pub emitter_velocity_component: f64,
    /// Listener velocity projected onto the emitter-to-listener direction.
    /// Positive values move away from the emitter when the listener is in
    /// that direction.
    pub listener_velocity_component: f64,
}

/// Calculates spatial coefficients for one mono emitter and writes one
/// positional amplitude for each destination channel in `matrix`.
///
/// The matrix uses the public X3DAudio ordering convention of destination row
/// then source column. Since this utility is mono, its length is exactly the
/// destination channel count. Positional entries are horizontal circular
/// constant-power pairwise panning gains multiplied by the volume curve. The
/// calculation does not allocate.
pub fn calculate_mono(
    listener: &Listener,
    emitter: &Emitter,
    layout: SpeakerLayout,
    matrix: &mut [f32],
) -> Result<SpatialCalculation> {
    if matrix.len() != layout.channels() {
        return Err(SpatialError::InvalidChannelCount);
    }
    // The public fields intentionally permit cheap pose/velocity mutation for
    // game-style use, so validation is repeated here rather than only in the
    // constructors.
    validate_orientation(listener.orient_front, listener.orient_top)?;
    validate_orientation(emitter.orient_front, emitter.orient_top)?;
    validate_finite(listener.position, listener.velocity)?;
    validate_finite(emitter.position, emitter.velocity)?;
    if !emitter.curve_distance_scaler.is_finite() || emitter.curve_distance_scaler <= 0.0 {
        return Err(SpatialError::InvalidDistanceScaler);
    }
    if !emitter.doppler_scaler.is_finite() || emitter.doppler_scaler < 0.0 {
        return Err(SpatialError::InvalidDopplerScaler);
    }
    // Validate and calculate before touching the caller-visible matrix so a
    // rejected pair leaves existing coefficients untouched.
    let relative = emitter.position - listener.position;
    let distance = relative.length();
    if !distance.is_finite() {
        return Err(SpatialError::NonFiniteInput);
    }
    let right = listener.orient_top.cross(listener.orient_front);
    let x = relative.dot(right);
    let y = relative.dot(listener.orient_top);
    let z = relative.dot(listener.orient_front);
    let horizontal = x.hypot(z);
    let (azimuth, elevation) = if horizontal > 1.0e-12 {
        (x.atan2(z), y.atan2(horizontal))
    } else {
        (0.0, y.signum() * FRAC_PI_2)
    };

    let normalized_distance = distance / emitter.curve_distance_scaler;
    let volume_gain = emitter.volume_curve.as_ref().map_or_else(
        || {
            if distance <= emitter.curve_distance_scaler || distance == 0.0 {
                1.0
            } else {
                emitter.curve_distance_scaler / distance
            }
        },
        |curve| curve.evaluate(normalized_distance),
    );
    let lpf_direct_coefficient = emitter.lpf_direct_curve.as_ref().map_or_else(
        || linear_response(normalized_distance, 1.0, 0.75),
        |curve| curve.evaluate(normalized_distance),
    );
    let lpf_reverb_coefficient = emitter
        .lpf_reverb_curve
        .as_ref()
        .map_or(0.75, |curve| curve.evaluate(normalized_distance));
    let reverb_level = emitter.reverb_curve.as_ref().map_or_else(
        || linear_response(normalized_distance, 1.0, 0.0),
        |curve| curve.evaluate(normalized_distance),
    );

    let mut coefficients = [0.0f32; 8];
    write_panning_matrix(layout, azimuth, volume_gain, &mut coefficients);

    let direction = if distance > 1.0e-12 {
        relative.scale(1.0 / distance)
    } else {
        Vector3::zero()
    };
    let emitter_component = emitter.velocity.dot(direction);
    let listener_component = listener.velocity.dot(direction);
    if !emitter_component.is_finite() || !listener_component.is_finite() {
        return Err(SpatialError::NonFiniteInput);
    }
    // Exaggerated velocities are saturated just below the nominal speed of
    // sound before evaluating the nonrelativistic ratio. This preserves the
    // sign of the effect without producing singularities or NaN; the final
    // frequency multiplier remains bounded for safe downstream resampling.
    let component_limit = SPEED_OF_SOUND_METRES_PER_SECOND * 0.999;
    let scaled_emitter =
        (emitter_component * emitter.doppler_scaler).clamp(-component_limit, component_limit);
    let scaled_listener =
        (listener_component * emitter.doppler_scaler).clamp(-component_limit, component_limit);
    let doppler_factor = if distance > 1.0e-12 {
        ((SPEED_OF_SOUND_METRES_PER_SECOND - scaled_listener)
            / (SPEED_OF_SOUND_METRES_PER_SECOND - scaled_emitter))
            .clamp(MIN_DOPPLER_FACTOR, MAX_DOPPLER_FACTOR)
    } else {
        1.0
    };

    matrix.copy_from_slice(&coefficients[..layout.channels()]);
    Ok(SpatialCalculation {
        emitter_to_listener_distance: distance,
        azimuth,
        elevation,
        volume_gain,
        lpf_direct_coefficient,
        lpf_reverb_coefficient,
        reverb_level,
        doppler_factor,
        emitter_to_listener_angle: if distance > 1.0e-12 {
            emitter.orient_front.dot(direction).clamp(-1.0, 1.0).acos()
        } else {
            0.0
        },
        emitter_velocity_component: emitter_component,
        listener_velocity_component: listener_component,
    })
}

fn validate_orientation(front: Vector3, top: Vector3) -> Result<()> {
    if !front.is_finite() || !top.is_finite() {
        return Err(SpatialError::NonFiniteInput);
    }
    let front_error = (front.length() - 1.0).abs();
    let top_error = (top.length() - 1.0).abs();
    if front_error > ORIENTATION_TOLERANCE
        || top_error > ORIENTATION_TOLERANCE
        || front.dot(top).abs() > ORIENTATION_TOLERANCE
    {
        return Err(SpatialError::InvalidOrientation);
    }
    Ok(())
}

fn validate_finite(position: Vector3, velocity: Vector3) -> Result<()> {
    if position.is_finite() && velocity.is_finite() {
        Ok(())
    } else {
        Err(SpatialError::NonFiniteInput)
    }
}

fn linear_response(normalized_distance: f64, at_zero: f64, at_one: f64) -> f64 {
    let clamped = normalized_distance.clamp(0.0, 1.0);
    at_zero + clamped * (at_one - at_zero)
}

fn write_panning_matrix(layout: SpeakerLayout, azimuth: f64, volume_gain: f64, matrix: &mut [f32]) {
    let speakers = layout.speakers();
    let mut ordered: [(usize, f64); 7] = [(0, 0.0); 7];
    for (index, (channel, speaker_azimuth)) in speakers.iter().enumerate() {
        ordered[index] = (*channel, normalize_angle(*speaker_azimuth));
    }
    let ordered = &mut ordered[..speakers.len()];
    ordered.sort_by(|left, right| left.1.total_cmp(&right.1));
    let target = normalize_angle(azimuth);

    for index in 0..ordered.len() {
        let (first_channel, first_angle) = ordered[index];
        let (second_channel, second_angle) = if index + 1 == ordered.len() {
            (ordered[0].0, ordered[0].1 + 2.0 * PI)
        } else {
            ordered[index + 1]
        };
        let adjusted_target = if target < first_angle {
            target + 2.0 * PI
        } else {
            target
        };
        if adjusted_target < first_angle || adjusted_target > second_angle {
            continue;
        }
        let width = second_angle - first_angle;
        let fraction = if width > 0.0 {
            (adjusted_target - first_angle) / width
        } else {
            0.0
        };
        let (first_gain, second_gain) = if fraction <= 1.0e-12 {
            (1.0, 0.0)
        } else if fraction >= 1.0 - 1.0e-12 {
            (0.0, 1.0)
        } else {
            ((fraction * FRAC_PI_2).cos(), (fraction * FRAC_PI_2).sin())
        };
        matrix[first_channel] = (first_gain * volume_gain) as f32;
        matrix[second_channel] = (second_gain * volume_gain) as f32;
        return;
    }
}

fn normalize_angle(angle: f64) -> f64 {
    angle.rem_euclid(2.0 * PI)
}
