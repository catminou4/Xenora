// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded host-only GameInput-style devices and timestamped readings.
//!
//! This original safe-Rust middleware model is informed by public Microsoft
//! GameInput concepts. It is not a COM implementation, does not reproduce a
//! guest ABI or vtable, does not capture physical HID devices, and does not
//! implement XInput. Synthetic devices and timestamps are supplied explicitly
//! so tests and future host adapters can replay deterministic input streams.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Maximum simultaneously connected synthetic devices.
pub const MAX_DEVICES: usize = 16;
/// Maximum retained readings across all devices.
pub const MAX_READINGS: usize = 1024;
/// Maximum registered callbacks.
pub const MAX_CALLBACKS: usize = 64;
/// Maximum undispatched events retained for one callback.
pub const MAX_EVENTS_PER_CALLBACK: usize = 256;
/// Maximum bytes in one display name.
pub const MAX_DEVICE_NAME_BYTES: usize = 128;
/// Maximum retained haptic output commands across all devices.
pub const MAX_HAPTIC_COMMANDS: usize = 512;

/// Errors reported by the host input model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InputError {
    /// The input system or callback operation occurred after close.
    Closed,
    /// A device descriptor or input state is malformed.
    InvalidDescriptor(&'static str),
    /// The device table is full.
    DeviceLimit,
    /// The device identifier is unknown or disconnected.
    DeviceNotFound,
    /// The input state kind does not match the device kind.
    StateKindMismatch,
    /// Timestamp zero is reserved.
    InvalidTimestamp,
    /// A device timestamp moved backwards.
    TimestampRegression,
    /// The callback table is full.
    CallbackLimit,
    /// A callback event queue reached its bounded capacity.
    CallbackQueueFull,
    /// A sequence number or token space was exhausted.
    SequenceExhausted,
    /// A lock was poisoned by another thread.
    PoisonedLock,
    /// The device kind or capabilities do not support the requested haptic channel.
    HapticsUnsupported(&'static str),
    /// A deadzone configuration is malformed.
    InvalidDeadzone(&'static str),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("host input system is closed"),
            Self::InvalidDescriptor(reason) => {
                write!(f, "invalid input device descriptor: {reason}")
            }
            Self::DeviceLimit => f.write_str("host input device limit reached"),
            Self::DeviceNotFound => f.write_str("host input device not found or disconnected"),
            Self::StateKindMismatch => f.write_str("input state kind does not match device kind"),
            Self::InvalidTimestamp => f.write_str("input timestamp zero is reserved"),
            Self::TimestampRegression => f.write_str("input timestamp moved backwards"),
            Self::CallbackLimit => f.write_str("host input callback limit reached"),
            Self::CallbackQueueFull => f.write_str("host input callback event queue is full"),
            Self::SequenceExhausted => f.write_str("host input sequence space exhausted"),
            Self::PoisonedLock => f.write_str("host input lock is poisoned"),
            Self::HapticsUnsupported(reason) => write!(f, "haptic output unsupported: {reason}"),
            Self::InvalidDeadzone(reason) => write!(f, "invalid deadzone configuration: {reason}"),
        }
    }
}
impl std::error::Error for InputError {}

/// Result type used by this crate.
pub type Result<T> = std::result::Result<T, InputError>;

/// Synthetic device category.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DeviceKind {
    /// Keyboard key bitmap readings.
    Keyboard,
    /// Mouse position/button readings.
    Mouse,
    /// Gamepad button, trigger and stick readings.
    Gamepad,
}

/// Process-unique synthetic device identifier.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DeviceId(pub u64);

/// Process-unique retained reading sequence.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ReadingSequence(pub u64);

/// Registered callback token.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CallbackToken(pub u64);

/// Synthetic device construction description.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceDescriptor {
    /// Device category.
    pub kind: DeviceKind,
    /// Public vendor fixture value; zero means unspecified.
    pub vendor_id: u16,
    /// Public product fixture value; zero means unspecified.
    pub product_id: u16,
    /// Printable ASCII display name.
    pub name: String,
    /// Immutable haptic output capabilities; none by default.
    pub haptics: HapticCapabilities,
}

impl DeviceDescriptor {
    /// Constructs a bounded descriptor without haptic output capability.
    pub fn new(kind: DeviceKind, vendor_id: u16, product_id: u16, name: impl Into<String>) -> Self {
        Self {
            kind,
            vendor_id,
            product_id,
            name: name.into(),
            haptics: HapticCapabilities::NONE,
        }
    }

    /// Returns a descriptor with explicit haptic output capabilities.
    pub fn with_haptics(mut self, haptics: HapticCapabilities) -> Self {
        self.haptics = haptics;
        self
    }
}

/// Haptic output channels a gamepad device supports. Capabilities are
/// immutable fixture metadata supplied when the synthetic device connects.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HapticCapabilities {
    /// Low-frequency left rumble motor.
    pub left_motor: bool,
    /// High-frequency right rumble motor.
    pub right_motor: bool,
    /// Left trigger impulse motor.
    pub left_trigger: bool,
    /// Right trigger impulse motor.
    pub right_trigger: bool,
}

impl HapticCapabilities {
    /// No haptic output channels.
    pub const NONE: Self = Self {
        left_motor: false,
        right_motor: false,
        left_trigger: false,
        right_trigger: false,
    };
    /// Both rumble motors without trigger impulse motors.
    pub const RUMBLE: Self = Self {
        left_motor: true,
        right_motor: true,
        left_trigger: false,
        right_trigger: false,
    };
    /// Both rumble motors and both trigger impulse motors.
    pub const FULL: Self = Self {
        left_motor: true,
        right_motor: true,
        left_trigger: true,
        right_trigger: true,
    };

    /// Returns whether at least one channel exists.
    pub fn any(self) -> bool {
        self.left_motor || self.right_motor || self.left_trigger || self.right_trigger
    }
}

/// One bounded haptic output command. Each intensity is in the inclusive
/// range 0..=65535, where zero means the channel is stopped. These are
/// Xenora host-model units, not a claim about Microsoft ABI numeric layout.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HapticState {
    /// Low-frequency left rumble motor intensity.
    pub left_motor: u16,
    /// High-frequency right rumble motor intensity.
    pub right_motor: u16,
    /// Left trigger impulse motor intensity.
    pub left_trigger: u16,
    /// Right trigger impulse motor intensity.
    pub right_trigger: u16,
}

impl HapticState {
    /// All channels stopped.
    pub const SILENT: Self = Self {
        left_motor: 0,
        right_motor: 0,
        left_trigger: 0,
        right_trigger: 0,
    };

    /// Returns whether all channels are stopped.
    pub fn is_silent(self) -> bool {
        self == Self::SILENT
    }

    fn uses_unsupported(self, capabilities: HapticCapabilities) -> Option<&'static str> {
        if self.left_motor != 0 && !capabilities.left_motor {
            return Some("left motor not present");
        }
        if self.right_motor != 0 && !capabilities.right_motor {
            return Some("right motor not present");
        }
        if self.left_trigger != 0 && !capabilities.left_trigger {
            return Some("left trigger motor not present");
        }
        if self.right_trigger != 0 && !capabilities.right_trigger {
            return Some("right trigger motor not present");
        }
        None
    }
}

/// Process-unique retained haptic command sequence.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct HapticSequence(pub u64);

/// Immutable timestamped haptic output command snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HapticCommand {
    /// Globally unique publication sequence in this input system.
    pub sequence: HapticSequence,
    /// Producer-supplied timestamp in microseconds.
    pub timestamp_us: u64,
    /// Device the command targets.
    pub device: DeviceId,
    /// Commanded output state.
    pub state: HapticState,
}

/// Immutable device metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceInfo {
    /// Stable ID for this connection episode.
    pub id: DeviceId,
    /// Device category.
    pub kind: DeviceKind,
    /// Vendor fixture value.
    pub vendor_id: u16,
    /// Product fixture value.
    pub product_id: u16,
    /// Display name.
    pub name: String,
    /// Whether the device is currently connected.
    pub connected: bool,
    /// Immutable haptic output capabilities.
    pub haptics: HapticCapabilities,
}

/// Gamepad button bit for the south face button.
pub const GAMEPAD_BUTTON_A: u32 = 1 << 0;
/// Gamepad button bit for the east face button.
pub const GAMEPAD_BUTTON_B: u32 = 1 << 1;
/// Gamepad button bit for the west face button.
pub const GAMEPAD_BUTTON_X: u32 = 1 << 2;
/// Gamepad button bit for the north face button.
pub const GAMEPAD_BUTTON_Y: u32 = 1 << 3;
/// Gamepad button bit for the left shoulder.
pub const GAMEPAD_BUTTON_LEFT_SHOULDER: u32 = 1 << 4;
/// Gamepad button bit for the right shoulder.
pub const GAMEPAD_BUTTON_RIGHT_SHOULDER: u32 = 1 << 5;
/// Gamepad button bit for menu/start.
pub const GAMEPAD_BUTTON_MENU: u32 = 1 << 6;
/// Gamepad button bit for view/back.
pub const GAMEPAD_BUTTON_VIEW: u32 = 1 << 7;
/// Gamepad button bit for the left stick click.
pub const GAMEPAD_BUTTON_LEFT_THUMB: u32 = 1 << 8;
/// Gamepad button bit for the right stick click.
pub const GAMEPAD_BUTTON_RIGHT_THUMB: u32 = 1 << 9;
/// Gamepad button bit for directional up.
pub const GAMEPAD_BUTTON_DPAD_UP: u32 = 1 << 10;
/// Gamepad button bit for directional down.
pub const GAMEPAD_BUTTON_DPAD_DOWN: u32 = 1 << 11;
/// Gamepad button bit for directional left.
pub const GAMEPAD_BUTTON_DPAD_LEFT: u32 = 1 << 12;
/// Gamepad button bit for directional right.
pub const GAMEPAD_BUTTON_DPAD_RIGHT: u32 = 1 << 13;

/// One bounded gamepad state snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GamepadState {
    /// Public-style independent button bits defined by this host model.
    pub buttons: u32,
    /// Left trigger in the inclusive range 0..=65535.
    pub left_trigger: u16,
    /// Right trigger in the inclusive range 0..=65535.
    pub right_trigger: u16,
    /// Left stick horizontal axis.
    pub left_thumb_x: i16,
    /// Left stick vertical axis.
    pub left_thumb_y: i16,
    /// Right stick horizontal axis.
    pub right_thumb_x: i16,
    /// Right stick vertical axis.
    pub right_thumb_y: i16,
}

/// Keyboard bitmap state for virtual keys 0 through 255.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct KeyboardState {
    /// Four 64-bit key lanes.
    pub keys: [u64; 4],
}

impl KeyboardState {
    /// Returns a state with one virtual key 0..=255 pressed.
    pub fn with_key(mut self, key: u8) -> Self {
        self.keys[usize::from(key / 64)] |= 1u64 << (key % 64);
        self
    }

    /// Returns whether one virtual key 0..=255 is pressed.
    pub fn key_down(&self, key: u8) -> bool {
        self.keys[usize::from(key / 64)] & (1u64 << (key % 64)) != 0
    }
}

/// Mouse button bit for the primary button.
pub const MOUSE_BUTTON_LEFT: u8 = 1;
/// Mouse button bit for the secondary button.
pub const MOUSE_BUTTON_RIGHT: u8 = 2;
/// Mouse button bit for the middle button.
pub const MOUSE_BUTTON_MIDDLE: u8 = 4;

/// One bounded mouse state snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MouseState {
    /// Host-defined x position or delta supplied by the producer.
    pub x: i32,
    /// Host-defined y position or delta supplied by the producer.
    pub y: i32,
    /// Wheel delta supplied by the producer.
    pub wheel: i32,
    /// Independent mouse button bits.
    pub buttons: u8,
}

/// Device-specific input state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputState {
    /// Keyboard state.
    Keyboard(KeyboardState),
    /// Mouse state.
    Mouse(MouseState),
    /// Gamepad state.
    Gamepad(GamepadState),
}

impl InputState {
    fn kind(self) -> DeviceKind {
        match self {
            Self::Keyboard(_) => DeviceKind::Keyboard,
            Self::Mouse(_) => DeviceKind::Mouse,
            Self::Gamepad(_) => DeviceKind::Gamepad,
        }
    }
}

/// Immutable timestamped reading snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InputReading {
    /// Globally unique publication sequence in this input system.
    pub sequence: ReadingSequence,
    /// Producer-supplied timestamp in microseconds.
    pub timestamp_us: u64,
    /// Device that produced the reading.
    pub device: DeviceId,
    /// Device state payload.
    pub state: InputState,
}

/// Filter used by reading queries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceFilter {
    /// Any device category.
    Any,
    /// One device ID.
    Device(DeviceId),
    /// Any device of one category.
    Kind(DeviceKind),
}

/// Device lifecycle event kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceEventKind {
    /// Device connected.
    Connected,
    /// Device disconnected.
    Disconnected,
}

/// Immutable callback event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceEvent {
    /// Monotonic event sequence in this input system.
    pub sequence: u64,
    /// Event kind.
    pub kind: DeviceEventKind,
    /// Device metadata captured when the event occurred.
    pub device: DeviceInfo,
}

#[derive(Clone)]
struct DeviceRecord {
    info: DeviceInfo,
    last_timestamp: Option<u64>,
    last_haptic_timestamp: Option<u64>,
    haptics: HapticState,
}

type BoxedCallback = Box<dyn FnMut(DeviceEvent) + Send>;

struct CallbackEntry {
    stopped: bool,
    events: VecDeque<DeviceEvent>,
    callback: Arc<Mutex<BoxedCallback>>,
}

#[derive(Default)]
struct State {
    devices: BTreeMap<DeviceId, DeviceRecord>,
    readings: VecDeque<InputReading>,
    haptic_commands: VecDeque<HapticCommand>,
    callbacks: BTreeMap<u64, CallbackEntry>,
    next_device: u64,
    next_reading: u64,
    next_haptic: u64,
    next_callback: u64,
    next_event: u64,
}

/// Deterministic host input system.
pub struct GameInputHost {
    active: AtomicBool,
    state: Mutex<State>,
}

impl Default for GameInputHost {
    fn default() -> Self {
        Self::new()
    }
}

impl GameInputHost {
    /// Creates an empty input system.
    pub fn new() -> Self {
        Self {
            active: AtomicBool::new(true),
            state: Mutex::new(State::default()),
        }
    }

    /// Closes the system. Existing snapshots remain owned by their callers.
    pub fn close(&self) {
        self.active.store(false, Ordering::SeqCst);
    }

    fn active(&self) -> Result<()> {
        self.active
            .load(Ordering::SeqCst)
            .then_some(())
            .ok_or(InputError::Closed)
    }

    fn state(&self) -> Result<std::sync::MutexGuard<'_, State>> {
        self.active()?;
        self.state.lock().map_err(|_| InputError::PoisonedLock)
    }

    fn validate_descriptor(descriptor: &DeviceDescriptor) -> Result<()> {
        if descriptor.name.is_empty() {
            return Err(InputError::InvalidDescriptor("display name is empty"));
        }
        if descriptor.name.len() > MAX_DEVICE_NAME_BYTES {
            return Err(InputError::InvalidDescriptor(
                "display name exceeds 128 bytes",
            ));
        }
        if !descriptor
            .name
            .bytes()
            .all(|byte| (0x20..=0x7e).contains(&byte))
        {
            return Err(InputError::InvalidDescriptor(
                "display name is not printable ASCII",
            ));
        }
        Ok(())
    }

    fn allocate(map_max: u64) -> Result<u64> {
        map_max.checked_add(1).ok_or(InputError::SequenceExhausted)
    }

    fn validate_callback_capacity(state: &State) -> Result<()> {
        if state
            .callbacks
            .values()
            .any(|entry| !entry.stopped && entry.events.len() >= MAX_EVENTS_PER_CALLBACK)
        {
            return Err(InputError::CallbackQueueFull);
        }
        Ok(())
    }

    fn push_event(state: &mut State, kind: DeviceEventKind, device: DeviceInfo) -> Result<()> {
        Self::validate_callback_capacity(state)?;
        let sequence = Self::allocate(state.next_event)?;
        let event = DeviceEvent {
            sequence,
            kind,
            device,
        };
        for entry in state.callbacks.values_mut() {
            if !entry.stopped {
                entry.events.push_back(event.clone());
            }
        }
        state.next_event = sequence;
        Ok(())
    }

    /// Connects a synthetic device. Callback backpressure is validated before
    /// any device state changes, making the operation atomic.
    pub fn connect_device(&self, descriptor: DeviceDescriptor) -> Result<DeviceId> {
        Self::validate_descriptor(&descriptor)?;
        let mut state = self.state()?;
        let connected = state
            .devices
            .values()
            .filter(|record| record.info.connected)
            .count();
        if connected >= MAX_DEVICES {
            return Err(InputError::DeviceLimit);
        }
        Self::validate_callback_capacity(&state)?;
        let raw = Self::allocate(state.next_device)?;
        let id = DeviceId(raw);
        let info = DeviceInfo {
            id,
            kind: descriptor.kind,
            vendor_id: descriptor.vendor_id,
            product_id: descriptor.product_id,
            name: descriptor.name,
            connected: true,
            haptics: descriptor.haptics,
        };
        Self::push_event(&mut state, DeviceEventKind::Connected, info.clone())?;
        state.devices.insert(
            id,
            DeviceRecord {
                info,
                last_timestamp: None,
                last_haptic_timestamp: None,
                haptics: HapticState::SILENT,
            },
        );
        state.next_device = raw;
        Ok(id)
    }

    /// Disconnects a live device. Historical readings remain queryable.
    pub fn disconnect_device(&self, id: DeviceId) -> Result<()> {
        let mut state = self.state()?;
        let mut info = {
            let Some(record) = state.devices.get(&id) else {
                return Err(InputError::DeviceNotFound);
            };
            if !record.info.connected {
                return Err(InputError::DeviceNotFound);
            }
            record.info.clone()
        };
        Self::validate_callback_capacity(&state)?;
        info.connected = false;
        state
            .devices
            .get_mut(&id)
            .expect("device checked above")
            .info
            .connected = false;
        Self::push_event(&mut state, DeviceEventKind::Disconnected, info)
    }

    /// Returns current device metadata in stable ID order.
    pub fn devices(&self) -> Result<Vec<DeviceInfo>> {
        Ok(self
            .state()?
            .devices
            .values()
            .map(|record| record.info.clone())
            .collect())
    }

    /// Looks up one connected or disconnected device ID.
    pub fn find_device(&self, id: DeviceId) -> Result<Option<DeviceInfo>> {
        Ok(self
            .state()?
            .devices
            .get(&id)
            .map(|record| record.info.clone()))
    }

    /// Publishes an immutable reading. Timestamps must be nonzero and cannot
    /// regress for the same connection episode.
    pub fn publish_reading(
        &self,
        device: DeviceId,
        timestamp_us: u64,
        input: InputState,
    ) -> Result<ReadingSequence> {
        if timestamp_us == 0 {
            return Err(InputError::InvalidTimestamp);
        }
        let mut state = self.state()?;
        let (kind, last_timestamp) = {
            let Some(record) = state.devices.get(&device) else {
                return Err(InputError::DeviceNotFound);
            };
            if !record.info.connected {
                return Err(InputError::DeviceNotFound);
            }
            (record.info.kind, record.last_timestamp)
        };
        if input.kind() != kind {
            return Err(InputError::StateKindMismatch);
        }
        if last_timestamp.is_some_and(|last| timestamp_us < last) {
            return Err(InputError::TimestampRegression);
        }
        let raw = Self::allocate(state.next_reading)?;
        let sequence = ReadingSequence(raw);
        state.readings.push_back(InputReading {
            sequence,
            timestamp_us,
            device,
            state: input,
        });
        while state.readings.len() > MAX_READINGS {
            state.readings.pop_front();
        }
        // Per-device retention is bounded independently of the global cap:
        // a busy slot evicts only its own oldest publications.
        const MAX_READINGS_PER_DEVICE: usize = 128;
        while state
            .readings
            .iter()
            .filter(|reading| reading.device == device)
            .count()
            > MAX_READINGS_PER_DEVICE
        {
            let Some(oldest) = state
                .readings
                .iter()
                .position(|reading| reading.device == device)
            else {
                break;
            };
            state.readings.remove(oldest);
        }
        state
            .devices
            .get_mut(&device)
            .expect("device checked above")
            .last_timestamp = Some(timestamp_us);
        state.next_reading = raw;
        Ok(sequence)
    }

    fn matches(filter: DeviceFilter, reading: &InputReading, state: &State) -> bool {
        match filter {
            DeviceFilter::Any => true,
            DeviceFilter::Device(device) => reading.device == device,
            DeviceFilter::Kind(kind) => state
                .devices
                .get(&reading.device)
                .is_some_and(|record| record.info.kind == kind),
        }
    }

    /// Returns the retained reading with this exact sequence, if aging and
    /// per-device eviction have not dropped it yet.
    pub fn retained_reading(&self, sequence: ReadingSequence) -> Result<Option<InputReading>> {
        Ok(self
            .state()?
            .readings
            .iter()
            .find(|reading| reading.sequence == sequence)
            .cloned())
    }

    /// Returns the newest retained matching reading, if one exists.
    pub fn current_reading(&self, filter: DeviceFilter) -> Result<Option<InputReading>> {
        let state = self.state()?;
        Ok(state
            .readings
            .iter()
            .rev()
            .find(|reading| Self::matches(filter, reading, &state))
            .cloned())
    }

    /// Returns the oldest retained matching reading after `anchor`.
    pub fn next_reading(
        &self,
        anchor: ReadingSequence,
        filter: DeviceFilter,
    ) -> Result<Option<InputReading>> {
        let state = self.state()?;
        Ok(state
            .readings
            .iter()
            .find(|reading| reading.sequence > anchor && Self::matches(filter, reading, &state))
            .cloned())
    }

    /// Returns the newest retained matching reading before `anchor`.
    pub fn previous_reading(
        &self,
        anchor: ReadingSequence,
        filter: DeviceFilter,
    ) -> Result<Option<InputReading>> {
        let state = self.state()?;
        Ok(state
            .readings
            .iter()
            .rev()
            .find(|reading| reading.sequence < anchor && Self::matches(filter, reading, &state))
            .cloned())
    }

    /// Returns the newest retained matching reading at or before a microsecond timestamp.
    pub fn temporal_reading(
        &self,
        timestamp_us: u64,
        filter: DeviceFilter,
    ) -> Result<Option<InputReading>> {
        let state = self.state()?;
        Ok(state
            .readings
            .iter()
            .rev()
            .find(|reading| {
                reading.timestamp_us <= timestamp_us && Self::matches(filter, reading, &state)
            })
            .cloned())
    }

    /// Publishes one haptic output command for a connected gamepad. The
    /// timestamp must be nonzero and cannot regress for the same connection
    /// episode. Channels outside the device capabilities must remain zero;
    /// validation completes before any state changes.
    pub fn set_haptics(
        &self,
        device: DeviceId,
        timestamp_us: u64,
        output: HapticState,
    ) -> Result<HapticSequence> {
        if timestamp_us == 0 {
            return Err(InputError::InvalidTimestamp);
        }
        let mut state = self.state()?;
        {
            let Some(record) = state.devices.get(&device) else {
                return Err(InputError::DeviceNotFound);
            };
            if !record.info.connected {
                return Err(InputError::DeviceNotFound);
            }
            if record.info.kind != DeviceKind::Gamepad {
                return Err(InputError::HapticsUnsupported(
                    "only gamepad devices accept haptic output",
                ));
            }
            if !record.info.haptics.any() && !output.is_silent() {
                return Err(InputError::HapticsUnsupported(
                    "device has no haptic output channels",
                ));
            }
            if let Some(reason) = output.uses_unsupported(record.info.haptics) {
                return Err(InputError::HapticsUnsupported(reason));
            }
            if record
                .last_haptic_timestamp
                .is_some_and(|last| timestamp_us < last)
            {
                return Err(InputError::TimestampRegression);
            }
        }
        let raw = Self::allocate(state.next_haptic)?;
        let sequence = HapticSequence(raw);
        state.haptic_commands.push_back(HapticCommand {
            sequence,
            timestamp_us,
            device,
            state: output,
        });
        while state.haptic_commands.len() > MAX_HAPTIC_COMMANDS {
            state.haptic_commands.pop_front();
        }
        let record = state
            .devices
            .get_mut(&device)
            .expect("device checked above");
        record.haptics = output;
        record.last_haptic_timestamp = Some(timestamp_us);
        state.next_haptic = raw;
        Ok(sequence)
    }

    /// Returns the most recently commanded haptic state for one device. A
    /// disconnected device reports silence because physical motors stop when
    /// the connection episode ends.
    pub fn current_haptics(&self, device: DeviceId) -> Result<HapticState> {
        let state = self.state()?;
        let Some(record) = state.devices.get(&device) else {
            return Err(InputError::DeviceNotFound);
        };
        if !record.info.connected {
            return Ok(HapticState::SILENT);
        }
        Ok(record.haptics)
    }

    /// Returns retained haptic commands after `anchor` in sequence order,
    /// optionally restricted to one device or kind. This is the deterministic
    /// output evidence stream used by replay tests.
    pub fn haptic_commands(
        &self,
        anchor: HapticSequence,
        filter: DeviceFilter,
    ) -> Result<Vec<HapticCommand>> {
        let state = self.state()?;
        Ok(state
            .haptic_commands
            .iter()
            .filter(|command| {
                command.sequence > anchor
                    && match filter {
                        DeviceFilter::Any => true,
                        DeviceFilter::Device(device) => command.device == device,
                        DeviceFilter::Kind(kind) => state
                            .devices
                            .get(&command.device)
                            .is_some_and(|record| record.info.kind == kind),
                    }
            })
            .cloned()
            .collect())
    }

    /// Registers a device lifecycle callback. Callbacks are invoked only by
    /// `dispatch_device_callbacks`, never inline while device state is locked.
    pub fn register_device_callback(
        &self,
        callback: impl FnMut(DeviceEvent) + Send + 'static,
    ) -> Result<CallbackToken> {
        let mut state = self.state()?;
        if state.callbacks.len() >= MAX_CALLBACKS {
            return Err(InputError::CallbackLimit);
        }
        let raw = Self::allocate(state.next_callback)?;
        let token = CallbackToken(raw);
        state.callbacks.insert(
            raw,
            CallbackEntry {
                stopped: false,
                events: VecDeque::new(),
                callback: Arc::new(Mutex::new(Box::new(callback))),
            },
        );
        state.next_callback = raw;
        Ok(token)
    }

    /// Stops future dispatch and event collection for a callback token.
    pub fn stop_callback(&self, token: CallbackToken) -> Result<bool> {
        let mut state = self.state()?;
        let Some(entry) = state.callbacks.get_mut(&token.0) else {
            return Ok(false);
        };
        entry.stopped = true;
        Ok(true)
    }

    /// Unregisters a callback and discards its undispatched events.
    pub fn unregister_callback(&self, token: CallbackToken) -> Result<bool> {
        Ok(self.state()?.callbacks.remove(&token.0).is_some())
    }

    /// Dispatches all currently queued device events in per-callback FIFO order.
    /// The system state lock is not held while user callbacks execute.
    pub fn dispatch_device_callbacks(&self) -> Result<usize> {
        let mut dispatched = 0usize;
        loop {
            let selected = {
                let mut state = self.state()?;
                let mut selected = None;
                for (&token, entry) in state.callbacks.iter_mut() {
                    if entry.stopped {
                        entry.events.clear();
                        continue;
                    }
                    if let Some(event) = entry.events.pop_front() {
                        selected = Some((Arc::clone(&entry.callback), event));
                        break;
                    }
                    let _ = token;
                }
                selected
            };
            let Some((callback, event)) = selected else {
                return Ok(dispatched);
            };
            let mut callback = callback.lock().map_err(|_| InputError::PoisonedLock)?;
            callback(event);
            dispatched += 1;
        }
    }
}

/// Radial deadzone configuration for one stick, normalized against full
/// deflection. `inner` is the magnitude fraction below which the stick reads
/// zero and `outer` is the fraction above which it reads maximum. Values
/// between are rescaled linearly. Both bounds are inclusive finite fractions
/// in the range 0..=1 with `inner` strictly below `outer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickDeadzone {
    /// Inner normalized radius in the inclusive range 0..1.
    pub inner: f64,
    /// Outer normalized radius in the exclusive range (inner, 1].
    pub outer: f64,
}

impl StickDeadzone {
    /// No deadzone processing; input passes through scaled only by clipping.
    pub const NONE: Self = Self {
        inner: 0.0,
        outer: 1.0,
    };

    /// Validates the configuration.
    pub fn validate(self) -> Result<()> {
        if !self.inner.is_finite() || !(0.0..1.0).contains(&self.inner) {
            return Err(InputError::InvalidDeadzone(
                "inner radius must be finite and in the range 0..1",
            ));
        }
        if !self.outer.is_finite() || self.outer > 1.0 || self.outer <= self.inner {
            return Err(InputError::InvalidDeadzone(
                "outer radius must be finite, at most 1 and greater than inner",
            ));
        }
        Ok(())
    }
}

/// Linear deadzone configuration for one trigger, normalized against the
/// full trigger range with the same rules as [`StickDeadzone`].
pub type TriggerDeadzone = StickDeadzone;

/// Applies a radial deadzone to one stick reading with deterministic IEEE
/// arithmetic. The magnitude is normalized against the maximum axis value,
/// so diagonal deflection beyond the circular range is clamped rather than
/// wrapped. Output axes remain signed 16-bit values.
pub fn apply_stick_deadzone(x: i16, y: i16, deadzone: StickDeadzone) -> Result<(i16, i16)> {
    deadzone.validate()?;
    if x == 0 && y == 0 {
        return Ok((0, 0));
    }
    const FULL: f64 = 32768.0;
    let fx = f64::from(x);
    let fy = f64::from(y);
    let magnitude = (fx * fx + fy * fy).sqrt() / FULL;
    if magnitude <= deadzone.inner {
        return Ok((0, 0));
    }
    let clipped = magnitude.min(1.0);
    if clipped >= deadzone.outer {
        let scale = FULL / (fx * fx + fy * fy).sqrt();
        let sx = (fx * scale).round().clamp(-32768.0, 32767.0);
        let sy = (fy * scale).round().clamp(-32768.0, 32767.0);
        return Ok((sx as i16, sy as i16));
    }
    let rescaled = (clipped - deadzone.inner) / (deadzone.outer - deadzone.inner);
    let raw_magnitude = (fx * fx + fy * fy).sqrt();
    let factor = rescaled * FULL / raw_magnitude;
    let sx = (fx * factor).round().clamp(-32768.0, 32767.0);
    let sy = (fy * factor).round().clamp(-32768.0, 32767.0);
    Ok((sx as i16, sy as i16))
}

/// Applies a linear deadzone to one trigger reading with deterministic
/// arithmetic. Values inside the inner threshold read zero, values beyond
/// the outer threshold read maximum and values between rescale linearly
/// across the inclusive output range 0..=65535.
pub fn apply_trigger_deadzone(value: u16, deadzone: TriggerDeadzone) -> Result<u16> {
    deadzone.validate()?;
    const FULL: f64 = 65535.0;
    let normalized = f64::from(value) / FULL;
    if normalized <= deadzone.inner {
        return Ok(0);
    }
    if normalized >= deadzone.outer {
        return Ok(65535);
    }
    let rescaled = (normalized - deadzone.inner) / (deadzone.outer - deadzone.inner);
    Ok((rescaled * FULL).round().min(FULL) as u16)
}
