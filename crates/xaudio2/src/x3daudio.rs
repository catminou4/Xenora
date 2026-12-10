// SPDX-License-Identifier: GPL-3.0-or-later

//! A bounded model of the X3DAudio spatialization calculations (#2948).
//!
//! The structure layouts, coordinate system, curve semantics and flag meanings
//! follow the public Microsoft Learn x3daudio.h documentation. The panning
//! design is original: Microsoft never published the matrix algorithm, so
//! this module implements the documented properties (an emitter is audible in
//! the two speakers adjacent to its direction, exclusively in one when exactly
//! aligned) with energy-conserving angular panning across canonical ITU-R
//! BS.775 speaker positions. It does not reproduce the output of any other
//! implementation.
//!
//! Coordinates are left-handed as documented: x grows left to right, y bottom
//! to top, z near to far. Azimuths are measured clockwise from the front
//! direction seen from above, so positive azimuths lie toward the right.

use crate::hresult::Error;

/// Speaker configuration bits of the public documentation.
pub mod speaker {
    /// Front left.
    pub const FRONT_LEFT: u32 = 0x1;
    /// Front right.
    pub const FRONT_RIGHT: u32 = 0x2;
    /// Front center.
    pub const FRONT_CENTER: u32 = 0x4;
    /// Low frequency effects.
    pub const LOW_FREQUENCY: u32 = 0x8;
    /// Back left.
    pub const BACK_LEFT: u32 = 0x10;
    /// Back right.
    pub const BACK_RIGHT: u32 = 0x20;
    /// Front left of center.
    pub const FRONT_LEFT_OF_CENTER: u32 = 0x40;
    /// Front right of center.
    pub const FRONT_RIGHT_OF_CENTER: u32 = 0x80;
    /// Back center.
    pub const BACK_CENTER: u32 = 0x100;
    /// Side left.
    pub const SIDE_LEFT: u32 = 0x200;
    /// Side right.
    pub const SIDE_RIGHT: u32 = 0x400;
    /// Mono configuration.
    pub const MONO: u32 = FRONT_CENTER;
    /// Stereo configuration.
    pub const STEREO: u32 = FRONT_LEFT | FRONT_RIGHT;
    /// Quad configuration.
    pub const QUAD: u32 = FRONT_LEFT | FRONT_RIGHT | BACK_LEFT | BACK_RIGHT;
    /// Surround configuration.
    pub const SURROUND: u32 = FRONT_LEFT | FRONT_RIGHT | FRONT_CENTER | BACK_CENTER;
    /// 5.1 configuration with back speakers.
    pub const SURROUND_5POINT1: u32 =
        FRONT_LEFT | FRONT_RIGHT | FRONT_CENTER | LOW_FREQUENCY | BACK_LEFT | BACK_RIGHT;
    /// 5.1 configuration with side speakers.
    pub const SURROUND_5POINT1_SURROUND: u32 =
        FRONT_LEFT | FRONT_RIGHT | FRONT_CENTER | LOW_FREQUENCY | SIDE_LEFT | SIDE_RIGHT;
    /// 7.1 configuration with back speakers.
    pub const SURROUND_7POINT1: u32 =
        SURROUND_5POINT1 | FRONT_LEFT_OF_CENTER | FRONT_RIGHT_OF_CENTER;
    /// 7.1 configuration with side speakers.
    pub const SURROUND_7POINT1_SURROUND: u32 = FRONT_LEFT
        | FRONT_RIGHT
        | FRONT_CENTER
        | LOW_FREQUENCY
        | BACK_LEFT
        | BACK_RIGHT
        | SIDE_LEFT
        | SIDE_RIGHT;
}

/// Calculation flags of the public documentation.
pub mod calculate_flags {
    /// Matrix coefficient table.
    pub const MATRIX: u32 = 0x1;
    /// Delay time array, stereo destinations only.
    pub const DELAY: u32 = 0x2;
    /// Low pass filter direct-path coefficient.
    pub const LPF_DIRECT: u32 = 0x4;
    /// Low pass filter reverb-path coefficient.
    pub const LPF_REVERB: u32 = 0x8;
    /// Reverb send level.
    pub const REVERB: u32 = 0x10;
    /// Doppler shift factor.
    pub const DOPPLER: u32 = 0x20;
    /// Emitter-to-listener interior angle.
    pub const EMITTER_ANGLE: u32 = 0x40;
    /// Fill the center channel with silence.
    pub const ZEROCENTER: u32 = 0x1_0000;
    /// Mix all source channels equally into the LFE destination.
    pub const REDIRECT_TO_LFE: u32 = 0x2_0000;
    /// Every flag this model knows.
    pub const ALL: u32 = MATRIX
        | DELAY
        | LPF_DIRECT
        | LPF_REVERB
        | REVERB
        | DOPPLER
        | EMITTER_ANGLE
        | ZEROCENTER
        | REDIRECT_TO_LFE;
}

/// The documented speed of sound in meters per second.
pub const X3DAUDIO_SPEED_OF_SOUND: f32 = 343.5;

/// The size of the opaque instance handle in bytes.
pub const HANDLE_BYTESIZE: usize = 20;

const TWO_PI: f32 = 2.0 * std::f32::consts::PI;

/// A three-dimensional vector of the public layout.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vector {
    /// Left to right.
    pub x: f32,
    /// Bottom to top.
    pub y: f32,
    /// Near to far.
    pub z: f32,
}

impl Vector {
    fn finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }

    fn normalized(self) -> Option<Vector> {
        let length = self.length();
        if length > 1e-20 && length.is_finite() {
            Some(Vector {
                x: self.x / length,
                y: self.y / length,
                z: self.z / length,
            })
        } else {
            None
        }
    }

    fn dot(self, other: Vector) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    fn cross(self, other: Vector) -> Vector {
        Vector {
            x: self.y * other.z - self.z * other.y,
            y: self.z * other.x - self.x * other.z,
            z: self.x * other.y - self.y * other.x,
        }
    }

    fn sub(self, other: Vector) -> Vector {
        Vector {
            x: self.x - other.x,
            y: self.y - other.y,
            z: self.z - other.z,
        }
    }

    fn scale(self, factor: f32) -> Vector {
        Vector {
            x: self.x * factor,
            y: self.y * factor,
            z: self.z * factor,
        }
    }
}

/// A sound cone of the public layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cone {
    /// Angle inside which the inner values apply, in radians.
    pub inner_angle: f32,
    /// Angle outside which the outer values apply, in radians.
    pub outer_angle: f32,
    /// Volume inside the inner angle.
    pub inner_volume: f32,
    /// Volume outside the outer angle.
    pub outer_volume: f32,
    /// LPF coefficient inside the inner angle.
    pub inner_lpf: f32,
    /// LPF coefficient outside the outer angle.
    pub outer_lpf: f32,
    /// Reverb level inside the inner angle.
    pub inner_reverb: f32,
    /// Reverb level outside the outer angle.
    pub outer_reverb: f32,
}

impl Cone {
    fn validate(&self) -> Result<(), Error> {
        let values = [
            self.inner_angle,
            self.outer_angle,
            self.inner_volume,
            self.outer_volume,
            self.inner_lpf,
            self.outer_lpf,
            self.inner_reverb,
            self.outer_reverb,
        ];
        if values.iter().any(|value| !value.is_finite()) {
            return Err(Error::InvalidArg("cone values must be finite"));
        }
        if !(0.0..=TWO_PI).contains(&self.inner_angle)
            || !(0.0..=TWO_PI).contains(&self.outer_angle)
            || self.inner_angle > self.outer_angle
        {
            return Err(Error::InvalidArg("the cone angles are out of range"));
        }
        Ok(())
    }

    /// Cosine interpolation between the inner and outer angles, as documented.
    fn interpolate(&self, angle: f32, inner: f32, outer: f32) -> f32 {
        if angle <= self.inner_angle {
            return inner;
        }
        if angle >= self.outer_angle {
            return outer;
        }
        let span = self.outer_angle - self.inner_angle;
        if span <= 0.0 {
            return outer;
        }
        let position = (angle - self.inner_angle) / span;
        let weight = 0.5 - 0.5 * (position * std::f32::consts::PI).cos();
        inner + (outer - inner) * weight
    }
}

/// One point of a piecewise linear distance curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurvePoint {
    /// Normalized distance, 0.0 at the first point and 1.0 at the last.
    pub distance: f32,
    /// The value the curve takes at this distance.
    pub setting: f32,
}

/// The listener of one calculation.
#[derive(Debug, Clone, Copy)]
pub struct Listener {
    /// Orientation of the front direction, orthonormal with the top.
    pub orient_front: Vector,
    /// Orientation of the top direction.
    pub orient_top: Vector,
    /// Position in world units.
    pub position: Vector,
    /// Velocity in world units per second, used for Doppler only.
    pub velocity: Vector,
    /// Optional reception cone.
    pub cone: Option<Cone>,
}

/// One emitter of one calculation.
#[derive(Debug, Clone)]
pub struct Emitter {
    /// Optional sound cone, single-channel emitters only.
    pub cone: Option<Cone>,
    /// Orientation of the front direction.
    pub orient_front: Vector,
    /// Orientation of the top direction.
    pub orient_top: Vector,
    /// Base position in world units.
    pub position: Vector,
    /// Velocity in world units per second, used for Doppler only.
    pub velocity: Vector,
    /// Radius of the smooth transition area around the listener.
    pub inner_radius: f32,
    /// Elevation angle of the inner radius transition.
    pub inner_radius_angle: f32,
    /// Number of channels, at least one.
    pub channel_count: u32,
    /// Distance from the base position multi-channel emitters place channels at.
    pub channel_radius: f32,
    /// Azimuths of the channels in radians, clockwise from the emitter front.
    /// An azimuth of 2 pi marks a low-frequency effects channel. Absent for a
    /// single channel emitter; required otherwise.
    pub channel_azimuths: Option<Vec<f32>>,
    /// Volume-level distance curve, or the documented inverse default.
    pub volume_curve: Option<Vec<CurvePoint>>,
    /// LFE roll-off distance curve, or the documented inverse default.
    pub lfe_curve: Option<Vec<CurvePoint>>,
    /// LPF direct-path distance curve, or the documented default.
    pub lpf_direct_curve: Option<Vec<CurvePoint>>,
    /// LPF reverb-path distance curve, or the documented default.
    pub lpf_reverb_curve: Option<Vec<CurvePoint>>,
    /// Reverb send level distance curve, or the documented default.
    pub reverb_curve: Option<Vec<CurvePoint>>,
    /// Scales normalized curve distances to world units, greater than zero.
    pub curve_distance_scaler: f32,
    /// Scales the Doppler shift effect, zero or greater.
    pub doppler_scaler: f32,
}

/// The results of one calculation. Vector slices are caller-provided output.
pub struct DspSettings<'a> {
    /// Output matrix of `dst_channels * src_channels` coefficients, the
    /// destination channel indexing the row.
    pub matrix: Option<&'a mut [f32]>,
    /// Per destination channel delay times in milliseconds.
    pub delays: Option<&'a mut [f32]>,
    /// Number of source channels, matching the emitter.
    pub src_channel_count: u32,
    /// Number of destination channels, matching the instance speaker count.
    pub dst_channel_count: u32,
    /// LPF direct-path coefficient.
    pub lpf_direct_coefficient: f32,
    /// LPF reverb-path coefficient.
    pub lpf_reverb_coefficient: f32,
    /// Reverb send level.
    pub reverb_level: f32,
    /// Doppler shift factor multiplying the original frequency.
    pub doppler_factor: f32,
    /// Interior angle in radians with respect to the emitter front.
    pub emitter_to_listener_angle: f32,
    /// Distance from the listener to the emitter base position.
    pub emitter_to_listener_distance: f32,
    /// Emitter velocity projected on the emitter-to-listener vector.
    pub emitter_velocity_component: f32,
    /// Listener velocity projected on the emitter-to-listener vector.
    pub listener_velocity_component: f32,
}

/// One destination speaker of an instance: canonical order and position.
#[derive(Debug, Clone, Copy)]
struct Speaker {
    bit: u32,
    /// Clockwise azimuth in radians, positive toward the right.
    azimuth: f32,
    is_lfe: bool,
}

/// The canonical speaker positions of this model, informed by the public
/// ITU-R BS.775 placement recommendations: front speakers at plus or minus
/// thirty degrees, side speakers at plus or minus ninety, back speakers of a
/// 5.1 layout at plus or minus one hundred ten, back speakers of a quad at
/// plus or minus one hundred thirty five, front-of-center at plus or minus
/// fifteen. Azimuths are positive clockwise, so the right side is positive.
fn speaker_position(bit: u32, mask: u32) -> Option<(f32, bool)> {
    let degree = std::f32::consts::PI / 180.0;
    let back = if mask & speaker::SIDE_LEFT != 0 {
        150.0
    } else if mask == speaker::QUAD {
        135.0
    } else {
        110.0
    };
    // Positive azimuth is clockwise, toward the right side.
    Some(match bit {
        speaker::FRONT_LEFT => (-30.0 * degree, false),
        speaker::FRONT_RIGHT => (30.0 * degree, false),
        speaker::FRONT_CENTER => (0.0, false),
        speaker::LOW_FREQUENCY => (0.0, true),
        speaker::BACK_LEFT => (-back * degree, false),
        speaker::BACK_RIGHT => (back * degree, false),
        speaker::FRONT_LEFT_OF_CENTER => (-15.0 * degree, false),
        speaker::FRONT_RIGHT_OF_CENTER => (15.0 * degree, false),
        speaker::BACK_CENTER => (180.0 * degree, false),
        speaker::SIDE_LEFT => (-90.0 * degree, false),
        speaker::SIDE_RIGHT => (90.0 * degree, false),
        _ => return None,
    })
}

/// The canonical channel order of a mask: ascending bit order, matching the
/// documented Windows channel ordering.
fn speakers_of(mask: u32) -> Vec<Speaker> {
    let mut speakers = Vec::new();
    for bit_index in 0..10 {
        let bit = 1u32 << bit_index;
        if mask & bit == 0 {
            continue;
        }
        if let Some((azimuth, is_lfe)) = speaker_position(bit, mask) {
            speakers.push(Speaker {
                bit,
                azimuth,
                is_lfe,
            });
        }
    }
    speakers
}

/// A validated X3DAudio instance: a speaker configuration and a speed of sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Instance {
    /// The speaker channel mask.
    pub channel_mask: u32,
    /// The speed of sound in world units per second.
    pub speed_of_sound: f32,
}

impl Instance {
    /// Validates a speaker mask and a speed of sound as documented.
    pub fn new(channel_mask: u32, speed_of_sound: f32) -> Result<Self, Error> {
        let supported = matches!(
            channel_mask,
            speaker::MONO
                | speaker::STEREO
                | speaker::QUAD
                | speaker::SURROUND
                | speaker::SURROUND_5POINT1
                | speaker::SURROUND_5POINT1_SURROUND
                | speaker::SURROUND_7POINT1
                | speaker::SURROUND_7POINT1_SURROUND
        );
        if !supported {
            return Err(Error::InvalidArg(
                "the speaker channel mask is not supported",
            ));
        }
        if !speed_of_sound.is_finite() || speed_of_sound <= 0.0 {
            return Err(Error::InvalidArg("the speed of sound must be positive"));
        }
        Ok(Self {
            channel_mask,
            speed_of_sound,
        })
    }

    /// Encodes the deterministic twenty byte handle of the public ABI: the
    /// channel mask and the speed of sound in little-endian order, then zeros.
    pub fn encode(&self) -> [u8; HANDLE_BYTESIZE] {
        let mut bytes = [0u8; HANDLE_BYTESIZE];
        bytes[..4].copy_from_slice(&self.channel_mask.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.speed_of_sound.to_le_bytes());
        bytes
    }

    /// Decodes a handle produced by `encode`.
    pub fn decode(bytes: &[u8; HANDLE_BYTESIZE]) -> Result<Self, Error> {
        let mask = u32::from_le_bytes(bytes[..4].try_into().expect("four bytes"));
        let speed = f32::from_le_bytes(bytes[4..8].try_into().expect("four bytes"));
        if bytes[8..].iter().any(|byte| *byte != 0) {
            return Err(Error::InvalidArg("the instance handle is not canonical"));
        }
        Self::new(mask, speed)
    }

    /// The destination speakers of this instance in canonical order.
    fn speakers(&self) -> Vec<Speaker> {
        speakers_of(self.channel_mask)
    }
}

/// Validates one distance curve as documented: finite settings inside
/// `[0.0, 1.0]`, non-decreasing distances, the first point at 0.0 and the
/// last at 1.0.
fn validate_curve(points: &[CurvePoint]) -> Result<(), Error> {
    if points.len() < 2 || points.len() > 64 {
        return Err(Error::InvalidArg("a distance curve needs two to 64 points"));
    }
    if points[0].distance != 0.0 || points[points.len() - 1].distance != 1.0 {
        return Err(Error::InvalidArg("curve distances must span 0.0 to 1.0"));
    }
    for window in points.windows(2) {
        if window[1].distance < window[0].distance {
            return Err(Error::InvalidArg("curve distances must not decrease"));
        }
    }
    for point in points {
        if !point.distance.is_finite()
            || !(0.0..=1.0).contains(&point.distance)
            || !point.setting.is_finite()
            || !(0.0..=1.0).contains(&point.setting)
        {
            return Err(Error::InvalidArg(
                "curve points must lie within zero to one",
            ));
        }
    }
    Ok(())
}

/// Evaluates a piecewise linear curve at a normalized distance.
fn evaluate_curve(points: &[CurvePoint], distance: f32) -> f32 {
    if distance <= 0.0 {
        return points[0].setting;
    }
    for window in points.windows(2) {
        if distance <= window[1].distance {
            let span = window[1].distance - window[0].distance;
            if span <= 0.0 {
                return window[1].setting;
            }
            let position = (distance - window[0].distance) / span;
            return window[0].setting + (window[1].setting - window[0].setting) * position;
        }
    }
    points[points.len() - 1].setting
}

/// The documented default curves: inverse distance for volume and LFE,
/// one to three quarters for direct LPF, constant three quarters for reverb
/// LPF, linear falloff for the reverb send.
fn default_volume(distance: f32) -> f32 {
    if distance <= 1.0 { 1.0 } else { 1.0 / distance }
}

fn evaluate(curve: &Option<Vec<CurvePoint>>, default: impl Fn(f32) -> f32, distance: f32) -> f32 {
    match curve {
        Some(points) => evaluate_curve(points, distance),
        None => default(distance),
    }
}

fn validate_vectors(listener: &Listener, emitter: &Emitter) -> Result<(), Error> {
    for vector in [
        listener.orient_front,
        listener.orient_top,
        listener.position,
        listener.velocity,
        emitter.orient_front,
        emitter.orient_top,
        emitter.position,
        emitter.velocity,
    ] {
        if !vector.finite() {
            return Err(Error::InvalidArg(
                "positions, orientations and velocities must be finite",
            ));
        }
    }
    if listener.orient_front.normalized().is_none()
        || listener.orient_top.normalized().is_none()
        || emitter.orient_front.normalized().is_none()
        || emitter.orient_top.normalized().is_none()
    {
        return Err(Error::InvalidArg(
            "orientation vectors must be normalizable",
        ));
    }
    // The vectors must not be collinear: the horizontal plane is undefined.
    if listener
        .orient_front
        .cross(listener.orient_top)
        .normalized()
        .is_none()
        || emitter
            .orient_front
            .cross(emitter.orient_top)
            .normalized()
            .is_none()
    {
        return Err(Error::InvalidArg(
            "front and top orientations must not be collinear",
        ));
    }
    if let Some(cone) = &listener.cone {
        cone.validate()?;
    }
    if let Some(cone) = &emitter.cone {
        cone.validate()?;
    }
    if emitter.channel_count == 0 || emitter.channel_count > 64 {
        return Err(Error::InvalidArg(
            "the emitter channel count is out of range",
        ));
    }
    if !emitter.curve_distance_scaler.is_finite() || emitter.curve_distance_scaler <= 0.0 {
        return Err(Error::InvalidArg(
            "the curve distance scaler must be positive",
        ));
    }
    if !emitter.doppler_scaler.is_finite() || emitter.doppler_scaler < 0.0 {
        return Err(Error::InvalidArg("the doppler scaler must not be negative"));
    }
    if !emitter.inner_radius.is_finite()
        || emitter.inner_radius < 0.0
        || !emitter.inner_radius_angle.is_finite()
        || !(0.0..=std::f32::consts::FRAC_PI_4).contains(&emitter.inner_radius_angle)
        || !emitter.channel_radius.is_finite()
        || emitter.channel_radius < 0.0
    {
        return Err(Error::InvalidArg("the emitter radii are out of range"));
    }
    if emitter.channel_count > 1 {
        let Some(azimuths) = &emitter.channel_azimuths else {
            return Err(Error::InvalidArg(
                "a multi-channel emitter needs channel azimuths",
            ));
        };
        if azimuths.len() != emitter.channel_count as usize
            || azimuths
                .iter()
                .any(|azimuth| !azimuth.is_finite() || !(0.0..=TWO_PI).contains(azimuth))
        {
            return Err(Error::InvalidArg("the channel azimuths are out of range"));
        }
    }
    for points in [
        &emitter.volume_curve,
        &emitter.lfe_curve,
        &emitter.lpf_direct_curve,
        &emitter.lpf_reverb_curve,
        &emitter.reverb_curve,
    ]
    .into_iter()
    .flatten()
    {
        validate_curve(points)?;
    }
    Ok(())
}

/// The azimuth and elevation of a direction in the horizontal plane of a
/// listener or emitter orientation basis. Positive azimuth is clockwise,
/// toward the right. The right vector of a left-handed basis is
/// front cross top negated: with front +z and top +y, right is +x.
fn horizontal_angle(direction: Vector, front: Vector, top: Vector) -> Option<(f32, f32)> {
    let front = front.normalized()?;
    let top = top.normalized()?;
    let right = top.cross(front).normalized()?;
    let flat = Vector {
        x: direction.dot(right),
        y: 0.0,
        z: direction.dot(front),
    };
    let horizontal = (flat.x * flat.x + flat.z * flat.z).sqrt();
    // atan2 of the right component against the front component: positive
    // clockwise matches positive x toward the right.
    let azimuth = flat.x.atan2(flat.z);
    let elevation = direction.y.atan2(horizontal);
    Some((azimuth, elevation))
}

/// Wraps a signed angle into the inclusive zero to two pi range of azimuths.
fn wrap_positive(angle: f32) -> f32 {
    let wrapped = angle.rem_euclid(TWO_PI);
    if (wrapped - TWO_PI).abs() < 1e-6 {
        0.0
    } else {
        wrapped
    }
}

/// Performs one spatialization calculation. Invalid input is an explicit
/// error rather than a NaN propagation; nothing is written on error.
pub fn calculate(
    instance: &Instance,
    listener: &Listener,
    emitter: &Emitter,
    flags: u32,
    settings: &mut DspSettings,
) -> Result<(), Error> {
    use calculate_flags as flag;
    if flags & !flag::ALL != 0 {
        return Err(Error::InvalidArg("unknown calculation flags"));
    }
    validate_vectors(listener, emitter)?;
    if settings.src_channel_count != emitter.channel_count {
        return Err(Error::InvalidArg(
            "the source channel count must match the emitter",
        ));
    }
    let speakers = instance.speakers();
    if settings.dst_channel_count as usize != speakers.len() {
        return Err(Error::InvalidArg(
            "the destination channel count must match the instance",
        ));
    }
    if let Some(matrix) = &settings.matrix {
        let needed = settings.src_channel_count as usize * settings.dst_channel_count as usize;
        if matrix.len() < needed {
            return Err(Error::InvalidArg(
                "the matrix coefficient array is too small",
            ));
        }
    }
    if flags & flag::MATRIX == 0 && settings.matrix.is_some() {
        // The matrix may still be provided but is only written when requested.
    }
    if let Some(delays) = &settings.delays
        && delays.len() < settings.dst_channel_count as usize
    {
        return Err(Error::InvalidArg("the delay time array is too small"));
    }

    let offset = emitter.position.sub(listener.position);
    let distance = offset.length();
    let scaler = emitter.curve_distance_scaler;
    let normalized_distance = distance / scaler;

    // The direction unit vector points from the emitter base to the listener.
    let toward_listener = if distance > 1e-20 {
        Vector {
            x: -offset.x / distance,
            y: -offset.y / distance,
            z: -offset.z / distance,
        }
    } else {
        Vector {
            x: 0.0,
            y: 0.0,
            z: 1.0,
        }
    };

    settings.emitter_to_listener_distance = distance;

    if flags & flag::EMITTER_ANGLE != 0 {
        let front = emitter.orient_front.normalized().expect("validated");
        settings.emitter_to_listener_angle = front.dot(toward_listener).clamp(-1.0, 1.0).acos();
    }

    if flags & flag::DOPPLER != 0 {
        // Positive along the emitter-to-listener vector means receding from
        // the other party. Factor = (c - v_listener) / (c - v_emitter), with
        // velocities scaled and clamped below the speed of sound.
        let limit = 0.9 * instance.speed_of_sound;
        let emitter_velocity = emitter.velocity.dot(toward_listener).clamp(-limit, limit);
        let listener_velocity = listener.velocity.dot(toward_listener).clamp(-limit, limit);
        settings.emitter_velocity_component = emitter_velocity;
        settings.listener_velocity_component = listener_velocity;
        let scaled = |v: f32| v * emitter.doppler_scaler;
        let c = instance.speed_of_sound;
        let denominator = (c - scaled(emitter_velocity)).max(c * 0.05);
        settings.doppler_factor = ((c - scaled(listener_velocity)) / denominator).clamp(0.05, 20.0);
    }

    // Curve-driven scalar results, modulated by the emitter cone when present.
    let emitter_direction = if distance > 1e-20 {
        Vector {
            x: offset.x / distance,
            y: offset.y / distance,
            z: offset.z / distance,
        }
    } else {
        Vector {
            x: 0.0,
            y: 0.0,
            z: -1.0,
        }
    };
    // Angle at the emitter between its front orientation and the direction
    // toward the listener; the cone opens around the front orientation.
    let cone_angle = emitter
        .orient_front
        .normalized()
        .expect("validated")
        .dot(toward_listener)
        .clamp(-1.0, 1.0)
        .acos();
    let (cone_volume, cone_lpf, cone_reverb) = match &emitter.cone {
        Some(cone) if emitter.channel_count == 1 => (
            cone.interpolate(cone_angle, cone.inner_volume, cone.outer_volume),
            cone.interpolate(cone_angle, cone.inner_lpf, cone.outer_lpf),
            cone.interpolate(cone_angle, cone.inner_reverb, cone.outer_reverb),
        ),
        _ => (1.0, 0.0, 1.0),
    };
    // Reception cone of the listener: angle between its front and the
    // direction toward the emitter.
    let listener_angle = listener
        .orient_front
        .normalized()
        .expect("validated")
        .dot(emitter_direction)
        .clamp(-1.0, 1.0)
        .acos();
    let listener_volume = match &listener.cone {
        Some(cone) => cone.interpolate(listener_angle, cone.inner_volume, cone.outer_volume),
        None => 1.0,
    };

    if flags & flag::LPF_DIRECT != 0 {
        let base = evaluate(
            &emitter.lpf_direct_curve,
            |d| {
                if d <= 0.0 {
                    1.0
                } else if d >= 1.0 {
                    0.75
                } else {
                    1.0 - 0.25 * d
                }
            },
            normalized_distance,
        );
        settings.lpf_direct_coefficient = (base + cone_lpf * (1.0 - base)).clamp(0.0, 1.0);
    }
    if flags & flag::LPF_REVERB != 0 {
        let base = evaluate(&emitter.lpf_reverb_curve, |_| 0.75, normalized_distance);
        settings.lpf_reverb_coefficient = (base + cone_lpf * (1.0 - base)).clamp(0.0, 1.0);
    }
    if flags & flag::REVERB != 0 {
        let base = evaluate(
            &emitter.reverb_curve,
            |d| (1.0 - d).max(0.0),
            normalized_distance,
        );
        settings.reverb_level = (base * cone_reverb).clamp(0.0, 1.0);
    }

    if flags & flag::DELAY != 0
        && let Some(delays) = &mut settings.delays
    {
        // Propagation delay in milliseconds for every destination.
        let delay = distance / instance.speed_of_sound * 1000.0;
        for value in delays.iter_mut().take(settings.dst_channel_count as usize) {
            *value = delay;
        }
    }

    if flags & flag::MATRIX != 0
        && let Some(matrix) = &mut settings.matrix
    {
        compute_matrix(
            &speakers,
            listener,
            emitter,
            flags,
            cone_volume * listener_volume,
            matrix,
        )?;
    }
    Ok(())
}

/// Computes the source times destination coefficient matrix. Each source
/// channel pans into the two speakers adjacent to its horizontal direction
/// with energy-conserving weights; LFE source channels map straight into the
/// LFE destination when one exists.
#[allow(clippy::too_many_arguments)]
fn compute_matrix(
    speakers: &[Speaker],
    listener: &Listener,
    emitter: &Emitter,
    flags: u32,
    volume_modulation: f32,
    matrix: &mut [f32],
) -> Result<(), Error> {
    let src = emitter.channel_count as usize;
    let dst = speakers.len();
    for value in matrix.iter_mut().take(src * dst) {
        *value = 0.0;
    }
    let emitter_front = emitter.orient_front.normalized().expect("validated");
    let emitter_top = emitter.orient_top.normalized().expect("validated");
    let emitter_right = emitter_top
        .cross(emitter_front)
        .normalized()
        .expect("validated");
    for channel in 0..src {
        let azimuth = if emitter.channel_count == 1 {
            0.0
        } else {
            emitter.channel_azimuths.as_ref().expect("validated")[channel]
        };
        let is_lfe = (azimuth - TWO_PI).abs() < 1e-4;
        // The channel position: base for mono, or offset along the channel
        // radius in the emitter horizontal plane.
        let channel_position = if emitter.channel_count == 1 || is_lfe {
            emitter.position
        } else {
            let (sin, cos) = azimuth.sin_cos();
            let offset = emitter_right
                .scale(sin)
                .sub(emitter_front.scale(-cos))
                .scale(emitter.channel_radius);
            Vector {
                x: emitter.position.x + offset.x,
                y: emitter.position.y + offset.y,
                z: emitter.position.z + offset.z,
            }
        };
        let to_channel = channel_position.sub(listener.position);
        let channel_distance = to_channel.length();
        let channel_normalized = channel_distance / emitter.curve_distance_scaler;
        let attenuation = if is_lfe {
            evaluate(&emitter.lfe_curve, default_volume, channel_normalized)
        } else {
            evaluate(&emitter.volume_curve, default_volume, channel_normalized)
        } * volume_modulation;
        if attenuation == 0.0 {
            continue;
        }
        if is_lfe {
            for (index, speaker) in speakers.iter().enumerate() {
                if speaker.is_lfe {
                    matrix[index * src + channel] = attenuation;
                }
            }
            continue;
        }
        let Some((mut azimuth_world, elevation)) =
            horizontal_angle(to_channel, listener.orient_front, listener.orient_top)
        else {
            continue;
        };
        azimuth_world = wrap_positive(azimuth_world);

        // Inner radius: a source crossing the listener position bleeds into
        // every speaker, equally at the center.
        let inner_blend = if emitter.inner_radius > 0.0 && channel_distance < emitter.inner_radius {
            let span = (emitter.inner_radius - channel_distance) / emitter.inner_radius;
            let elevation_relief = if emitter.inner_radius_angle > 0.0 {
                1.0 - (elevation.abs() / emitter.inner_radius_angle).min(1.0)
            } else {
                1.0
            };
            (span * elevation_relief).clamp(0.0, 1.0)
        } else {
            0.0
        };

        // Pan between the two circularly adjacent non-LFE speakers
        // bracketing the azimuth, including the wraparound arc. Weights are
        // linear in angular proximity and power-normalized.
        let mut positional: Vec<(usize, f32)> = speakers
            .iter()
            .enumerate()
            .filter(|(_, speaker)| !speaker.is_lfe)
            .map(|(index, speaker)| (index, wrap_positive(speaker.azimuth)))
            .collect();
        positional.sort_by(|a, b| a.1.partial_cmp(&b.1).expect("finite"));
        let mut weights = vec![0.0f32; dst];
        if positional.len() == 1 {
            weights[positional[0].0] = 1.0;
        } else {
            let mut bracket: Option<((usize, f32), (usize, f32))> = None;
            for window in positional.windows(2) {
                if azimuth_world >= window[0].1 && azimuth_world <= window[1].1 {
                    bracket = Some((window[0], window[1]));
                    break;
                }
            }
            if bracket.is_none() {
                // The wraparound arc: from the last speaker to the first.
                let last = *positional.last().expect("positional speakers");
                let first = positional[0];
                bracket = Some((last, (first.0, first.1 + TWO_PI)));
            }
            let ((index_a, az_a), (index_b, az_b)) = bracket.expect("bracketing pair");
            // On the wraparound arc an azimuth below the first speaker is
            // measured one turn forward.
            let target = if azimuth_world < az_a {
                azimuth_world + TWO_PI
            } else {
                azimuth_world
            };
            let span = az_b - az_a;
            let toward_a = target - az_a;
            let toward_b = az_b - target;
            if span < 1e-6 || toward_a < 1e-6 {
                weights[index_a] = 1.0;
            } else if toward_b < 1e-6 {
                weights[index_b] = 1.0;
            } else {
                let wa = 1.0 - toward_a / span;
                let wb = 1.0 - toward_b / span;
                let norm = (wa * wa + wb * wb).sqrt();
                weights[index_a] = wa / norm;
                weights[index_b] = wb / norm;
            }
        }

        for index in 0..dst {
            if weights[index] == 0.0 {
                continue;
            }
            let mut value = attenuation * weights[index];
            // Blend toward equal distribution inside the inner radius.
            if inner_blend > 0.0 {
                let uniform = attenuation / (positional.len() as f32).sqrt();
                value = value * (1.0 - inner_blend) + uniform * inner_blend;
            }
            if flags & calculate_flags::ZEROCENTER != 0
                && speakers[index].bit == speaker::FRONT_CENTER
            {
                value = 0.0;
            }
            matrix[index * src + channel] = value;
        }
    }

    // Redirect to LFE: sources without an LFE channel mix equally into the
    // LFE destination of layouts that have one.
    if flags & calculate_flags::REDIRECT_TO_LFE != 0 {
        let source_has_lfe = emitter.channel_count > 1
            && emitter
                .channel_azimuths
                .as_ref()
                .is_some_and(|azimuths| azimuths.iter().any(|a| (*a - TWO_PI).abs() < 1e-4));
        if !source_has_lfe
            && let Some(lfe_index) = speakers.iter().position(|speaker| speaker.is_lfe)
        {
            let share = 1.0 / (src as f32).sqrt();
            for channel in 0..src {
                matrix[lfe_index * src + channel] = share;
            }
        }
    }
    Ok(())
}
