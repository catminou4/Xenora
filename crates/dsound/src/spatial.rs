// SPDX-License-Identifier: GPL-3.0-or-later

use crate::Error;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub front: [f32; 3],
    pub top: [f32; 3],
    pub distance_factor: f32,
    pub rolloff_factor: f32,
    pub doppler_factor: f32,
}
impl Default for Listener {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            velocity: [0.0; 3],
            front: [0.0, 0.0, 1.0],
            top: [0.0, 1.0, 0.0],
            distance_factor: 1.0,
            rolloff_factor: 1.0,
            doppler_factor: 1.0,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spatial {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub min_distance: f32,
    pub max_distance: f32,
    pub cone_orientation: [f32; 3],
    pub inside_cone_angle: u32,
    pub outside_cone_angle: u32,
    pub cone_outside_volume: i32,
    pub mode: u32,
}
impl Default for Spatial {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            velocity: [0.0; 3],
            min_distance: 1.0,
            max_distance: 1e9,
            cone_orientation: [0.0, 0.0, 1.0],
            inside_cone_angle: 360,
            outside_cone_angle: 360,
            cone_outside_volume: 0,
            mode: 0,
        }
    }
}
fn finite(v: [f32; 3]) -> bool {
    v.iter().all(|x| x.is_finite())
}
fn wide(v: [f32; 3]) -> [f64; 3] {
    v.map(f64::from)
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.into_iter().zip(b).map(|(a, b)| a * b).sum()
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn normal(a: [f64; 3]) -> [f64; 3] {
    let length = dot(a, a).sqrt();
    if length == 0.0 {
        a
    } else {
        a.map(|x| x / length)
    }
}
impl Listener {
    pub fn validate(self) -> Result<(), Error> {
        if ![self.position, self.velocity, self.front, self.top]
            .into_iter()
            .all(finite)
            || dot(
                cross(wide(self.top), wide(self.front)),
                cross(wide(self.top), wide(self.front)),
            ) == 0.0
            || !self.distance_factor.is_finite()
            || self.distance_factor <= 0.0
            || !(0.0..=10.0).contains(&self.rolloff_factor)
            || !(0.0..=10.0).contains(&self.doppler_factor)
        {
            return Err(Error::InvalidArgument);
        }
        Ok(())
    }

    /// Normalize front and top to a right-handed orthonormal listener basis.
    pub fn orthonormalized(mut self) -> Result<Self, Error> {
        self.validate()?;
        let front = normal(wide(self.front));
        let right = normal(cross(wide(self.top), front));
        let top = normal(cross(front, right));
        self.front = front.map(|value| value as f32);
        self.top = top.map(|value| value as f32);
        Ok(self)
    }
}
impl Spatial {
    pub fn validate(self) -> Result<(), Error> {
        if ![self.position, self.velocity, self.cone_orientation]
            .into_iter()
            .all(finite)
            || !self.min_distance.is_finite()
            || self.min_distance <= 0.0
            || !self.max_distance.is_finite()
            || self.max_distance < self.min_distance
            || self.inside_cone_angle > self.outside_cone_angle
            || self.outside_cone_angle > 360
            || !(-10_000..=0).contains(&self.cone_outside_volume)
            || self.mode > 2
        {
            return Err(Error::InvalidArgument);
        }
        Ok(())
    }

    pub(crate) fn gains(self, listener: Listener) -> ([f32; 2], f64) {
        if self.mode == 2 {
            return ([1.0; 2], 1.0);
        }
        let (relative, right, listener_velocity) = if self.mode == 1 {
            (wide(self.position), [1.0, 0.0, 0.0], [0.0; 3])
        } else {
            (
                sub(wide(self.position), wide(listener.position)),
                normal(cross(wide(listener.top), wide(listener.front))),
                wide(listener.velocity),
            )
        };
        let direction = normal(relative);
        let distance = dot(relative, relative).sqrt();
        let distance = distance.clamp(self.min_distance.into(), self.max_distance.into());
        let gain = 1.0
            / (1.0
                + f64::from(listener.rolloff_factor)
                    * (distance / f64::from(self.min_distance) - 1.0));
        let angle = dot(normal(wide(self.cone_orientation)), direction.map(|x| -x))
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees();
        let inner = f64::from(self.inside_cone_angle) * 0.5;
        let outer = f64::from(self.outside_cone_angle) * 0.5;
        let cone = if angle <= inner {
            1.0
        } else if angle >= outer {
            if self.cone_outside_volume == -10_000 {
                0.0
            } else {
                10_f64.powf(f64::from(self.cone_outside_volume) / 2000.0)
            }
        } else {
            10_f64.powf(
                f64::from(self.cone_outside_volume) * (angle - inner) / (outer - inner) / 2000.0,
            )
        };
        let pan = dot(direction, right).clamp(-1.0, 1.0);
        let speed = 343.0 / f64::from(listener.distance_factor);
        let factor = f64::from(listener.doppler_factor);
        let source_radial =
            (dot(wide(self.velocity), direction) * factor).clamp(-speed * 0.9, speed * 0.9);
        let listener_radial =
            (dot(listener_velocity, direction) * factor).clamp(-speed * 0.9, speed * 0.9);
        let doppler = ((speed + listener_radial) / (speed + source_radial)).clamp(0.125, 8.0);
        (
            [
                (gain * cone * (1.0 - pan.max(0.0))) as f32,
                (gain * cone * (1.0 + pan.min(0.0))) as f32,
            ],
            doppler,
        )
    }
}
