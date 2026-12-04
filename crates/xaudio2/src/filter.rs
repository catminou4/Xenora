// SPDX-License-Identifier: GPL-3.0-or-later

//! Public voice-filter parameters and their committed DSP state.
//!
//! The numeric ranges and type values come from the public XAudio2
//! `XAUDIO2_FILTER_PARAMETERS`, `XAUDIO2_FILTER_TYPE` and boundary-value
//! documentation. The four state-variable filter types are modelled. The two
//! one-pole types added by XAudio2 2.9 are recognized but remain explicitly
//! unimplemented because the public documentation does not state their exact
//! recurrence.

use xenora_audio_dsp::{StateVariableFilter, StateVariableFilterType};

use crate::hresult::Error;

/// The public XAudio2 filter type values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum FilterType {
    /// State-variable low-pass output.
    LowPass = 0,
    /// State-variable band-pass output.
    BandPass = 1,
    /// State-variable high-pass output.
    HighPass = 2,
    /// State-variable notch output.
    Notch = 3,
    /// One-pole low-pass output, recognized but not yet modelled.
    LowPassOnePole = 4,
    /// One-pole high-pass output, recognized but not yet modelled.
    HighPassOnePole = 5,
}

impl FilterType {
    /// Converts the public integer enumeration value.
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::LowPass),
            1 => Some(Self::BandPass),
            2 => Some(Self::HighPass),
            3 => Some(Self::Notch),
            4 => Some(Self::LowPassOnePole),
            5 => Some(Self::HighPassOnePole),
            _ => None,
        }
    }

    fn state_variable(self) -> Result<StateVariableFilterType, Error> {
        match self {
            Self::LowPass => Ok(StateVariableFilterType::LowPass),
            Self::BandPass => Ok(StateVariableFilterType::BandPass),
            Self::HighPass => Ok(StateVariableFilterType::HighPass),
            Self::Notch => Ok(StateVariableFilterType::Notch),
            Self::LowPassOnePole | Self::HighPassOnePole => Err(Error::NotImplemented(
                "one-pole voice filters are not implemented",
            )),
        }
    }
}

/// The public voice-filter parameter triple.
///
/// `frequency` is the already-normalized coefficient documented for
/// `XAUDIO2_FILTER_PARAMETERS.Frequency`, not a cutoff in hertz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterParameters {
    /// Selected filter output.
    pub filter_type: FilterType,
    /// Normalized frequency coefficient in `0..=1`.
    pub frequency: f32,
    /// Reciprocal quality factor in `(0, 1.5]`.
    pub one_over_q: f32,
}

impl Default for FilterParameters {
    fn default() -> Self {
        Self {
            filter_type: FilterType::LowPass,
            frequency: 1.0,
            one_over_q: 1.0,
        }
    }
}

impl FilterParameters {
    /// Validates the public parameter domain. One-pole types are well formed
    /// but report the explicit unsupported-feature error.
    pub fn validate(self) -> Result<(), Error> {
        self.filter_type.state_variable()?;
        if !self.frequency.is_finite() || !(0.0..=1.0).contains(&self.frequency) {
            return Err(Error::InvalidArg("the filter frequency is out of range"));
        }
        if !self.one_over_q.is_finite() || self.one_over_q <= 0.0 || self.one_over_q > 1.5 {
            return Err(Error::InvalidArg("the filter quality is out of range"));
        }
        Ok(())
    }
}

/// Requested and committed parameters plus the causal filter memory of one
/// voice. The committed state advances only after a render succeeds.
#[derive(Clone)]
pub(crate) struct VoiceFilter {
    requested: FilterParameters,
    current: FilterParameters,
    dsp: StateVariableFilter,
}

impl VoiceFilter {
    pub(crate) fn new(channels: usize) -> Self {
        let parameters = FilterParameters::default();
        Self {
            requested: parameters,
            current: parameters,
            dsp: StateVariableFilter::new(StateVariableFilterType::LowPass, 1.0, 1.0, channels)
                .expect("the default voice filter is valid"),
        }
    }

    pub(crate) fn requested(&self) -> FilterParameters {
        self.requested
    }

    pub(crate) fn current(&self) -> FilterParameters {
        self.current
    }

    pub(crate) fn request(&mut self, parameters: FilterParameters) {
        self.requested = parameters;
    }

    pub(crate) fn apply(&mut self) {
        self.current = self.requested;
        self.dsp
            .set_parameters(
                self.current
                    .filter_type
                    .state_variable()
                    .expect("validated filter type"),
                f64::from(self.current.frequency),
                f64::from(self.current.one_over_q),
            )
            .expect("validated filter parameters");
    }

    pub(crate) fn process_f32(&mut self, samples: &mut [f32]) -> Result<(), Error> {
        self.dsp
            .process_in_place(samples)
            .map_err(|_| Error::InvalidArg("the voice filter input is invalid"))
    }

    pub(crate) fn process_f64(&mut self, samples: &mut [f64]) -> Result<(), Error> {
        self.dsp
            .process_in_place_f64(samples)
            .map_err(|_| Error::InvalidArg("the voice filter input is invalid"))
    }
}
