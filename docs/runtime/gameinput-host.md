# Host GameInput-style device and reading model

`xenora-gameinput` is an original host-only middleware model informed by
public Microsoft GameInput concepts. It provides deterministic synthetic
keyboard, mouse and gamepad devices plus immutable timestamped input snapshots.
The crate itself remains ABI-independent middleware: it does not implement
COM, vtables, XInput or physical macOS HID capture. The loader now uses this
host model as the deterministic backing store for the bounded guest GameInput
v0 nano-COM subset documented in
[GameInput v0 guest interface](../interfaces.md#gameinput-v0-guest-interface).
That guest bridge is synthetic input plumbing, not Windows or Xbox comparison
evidence, and it does not capture physical HID devices outside the host
application's existing input path.
It is not the Windows or Xbox GameInput ABI, does not implement COM or vtables,
does not register guest services, does not implement XInput and does not
capture physical macOS HID devices.

## Guest GameInput v0 gamepad polling

The loader's GameInput v0 service can poll gamepad snapshots already published
to the runtime's XInput slots. With no connected slot, it returns
`GAMEINPUT_E_READING_NOT_FOUND` and clears the output pointer. For a null device
filter and an input-kind mask containing `GameInputKindGamepad`, it copies the
most recently published snapshot among connected slots. A new connection or a
change in gamepad state updates the slot's publication time. Repeating the
same state or updating only battery or vibration metadata preserves its
timestamp and order. Publications with the same timestamp are ordered by
arrival at the slot publisher. A connected device filter selects its own slot,
regardless of which slot published last. A disconnected device filter returns
`GAMEINPUT_E_DEVICE_DISCONNECTED` and clears the output pointer.

Each successful poll owns an immutable `IGameInputReading` until its final
`Release`, including across disconnect or release of the factory interface.
It exposes COM identity, input kind, publication time in microseconds on the
same clock as `GetCurrentTimestamp`, and the public v0 gamepad state.
Looking up the same snapshot more than once can return distinct reading objects. Buttons are
remapped to the v0 enum, triggers are normalized to [0, 1], and each signed
axis maps both endpoints to [-1, 1]. The Guide bit has no v0 gamepad-state
counterpart. Each reading retains its device. `GetDevice` gives the caller a
reference to the same `IGameInputDevice` for one uninterrupted host-published
slot connection. The device supports `QueryInterface`, `AddRef`, `Release`, and
`GetDeviceStatus`. It reports connected and input-enabled while that
publication is live. After an explicit disconnect, retained references stay
valid and report zero status. A later connection of the same slot gets a new
identity. A physical replacement without a published disconnect is outside
this identity model.

`GetNextReading` and `GetPreviousReading` walk the published snapshots in
arrival order, including state changes between guest polls. The history covers
up to 500,000 microseconds and 128 publications per XInput slot. The same kind
and optional device filters apply to both directions. An explicit device
filter applies to one connection, so a reconnect cannot return its former
connection's history. Without a device filter, recent snapshots can still
identify a disconnected device. A valid reference outside the retained history yields
`GAMEINPUT_E_REFERENCE_READING_TOO_OLD`. Poll `GetCurrentReading` to resample.
A retained reference with no matching adjacent snapshot returns
`GAMEINPUT_E_READING_NOT_FOUND`. Current polling still returns the latest
connected state when its publication is older than the history window.

Up to 128 reading objects and 128 device objects can be live at once. The
history stores snapshots independently of those references. Device information,
timestamp-based lookup, sequence numbers, readings for other input kinds,
and host-generated callbacks remain unsupported in the guest service.

Public ABI references include Microsoft's [v0 header](https://github.com/microsoftconnect/GameInput/blob/4a3150cbe27d5fa7bad98dbacd79a40152e4b05e/include/v0/GameInput.h),
[GetCurrentReading](https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/input/gameinput/interfaces/igameinput/methods/igameinput_getcurrentreading),
[GetNextReading](https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/input/gameinput/interfaces/igameinput/methods/igameinput_getnextreading?view=gdk-2510),
[GetPreviousReading](https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/input/gameinput/interfaces/igameinput/methods/igameinput_getpreviousreading?view=gdk-2604),
[GetTimestamp](https://learn.microsoft.com/en-us/xbox/gdk/docs/reference/input/gameinput/interfaces/igameinputreading/methods/igameinputreading_gettimestamp),
[GetDevice](https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/input/gameinput/interfaces/igameinputreading/methods/igameinputreading_getdevice),
and [GameInputGamepadState](https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/input/gameinput/structs/gameinputgamepadstate).

## Devices and lifecycle

`GameInputHost` starts empty. A caller explicitly connects a synthetic
`DeviceDescriptor` with a keyboard, mouse or gamepad kind, printable ASCII
display name of at most 128 bytes, and public fixture vendor/product values.
At most 16 devices may be connected. Connection IDs are process-local,
monotonic and never reused. Disconnecting a device keeps its immutable metadata
and historical snapshots queryable but rejects new readings.

Closing the host expires subsequent device, reading, registration and dispatch
operations. Already returned snapshots remain ordinary immutable values owned
by their callers.

## Readings

Producers publish complete state snapshots with explicit nonzero microsecond
timestamps. A timestamp cannot regress for one connection episode. Payload kind
must match device kind:

- gamepad button bits, two 16-bit triggers and four signed 16-bit stick axes;
- keyboard bitmask lanes for virtual keys 0 through 255;
- mouse x/y/wheel values and independent button bits.

The exact semantics are Xenora host-model semantics, not a claim about the
numeric layout of Microsoft's ABI. At most 1,024 readings are retained across
all devices; oldest snapshots are evicted only after newer snapshots exist.
Queries support newest/current, sequence-next, sequence-previous and
latest-at-or-before-timestamp lookup across all devices, one device or one
device kind.

## Haptic output

Gamepad devices may declare immutable haptic capabilities at connection time:
low and high-frequency rumble motors and left/right trigger impulse motors.
`set_haptics` publishes one bounded output command per channel in the inclusive
range 0..=65535 with an explicit nonzero microsecond timestamp that cannot
regress during one connection episode. Validation is atomic before mutation:
keyboard and mouse devices reject output, channels outside the declared
capabilities must remain zero, and a device with no channels accepts only
silence. At most 512 commands are retained across all devices in global
sequence order, giving replay tests a deterministic output evidence stream
queryable by device, kind or sequence anchor. Disconnecting a device stops its
reported output because physical motors stop with the connection episode, but
historical commands remain queryable. These are Xenora host-model units, not
a claim about Microsoft ABI numeric layout, and not force-feedback effect
objects.

## Deadzone processing

`apply_stick_deadzone` and `apply_trigger_deadzone` are pure deterministic
functions sharing one normalized configuration: an inner fraction below which
input reads zero, an outer fraction above which it reads maximum, and linear
rescaling between. Configurations are validated fail-closed before use.
Stick processing is radial: the magnitude is normalized against full axis
deflection, diagonal input beyond the circular range is clamped onto the
circle rather than wrapped, and direction is preserved through rescaling.
Trigger processing is linear across the inclusive output range 0..=65535.
Arithmetic uses IEEE-754 double precision with round-to-nearest, which is
deterministic across supported hosts; evaluation never mutates host state.

## Callback dispatch

At most 64 device callbacks may be registered. Connect and disconnect events
are queued per callback, each bounded to 256 undispatched events. If any active
queue is full, the lifecycle operation fails before mutating device state, so
backpressure is explicit and atomic. `dispatch_device_callbacks` invokes queued
callbacks only when the input-state lock is not held. `stop_callback` prevents
future collection and dispatch; `unregister_callback` removes the callback and
discards pending events.

## Unsupported contracts

No physical controller capture outside the host application input path,
keyboard-layout translation, guide-button handling, aggregate-device emulation,
temporal interpolation beyond exact snapshot lookup, force-feedback effect
objects, haptic waveform playback, raw HID reports or commercial-title behavior
is implemented or claimed. Direct motor and trigger impulse commands are
host-model bookkeeping only; no actuator is driven. In the guest bridge, XInput gamepad snapshots and session keyboard /
mouse state are mirrored into this host model, and GameInput rumble floats are
translated back to the bounded XInput motor command path. COM object lifetimes,
manual dispatcher reentry and guest registration belong to the loader bridge
rather than this crate.

## Local verification

On Apple M1 Max with Rust debug tests, `cargo test --locked -p
xenora-gameinput` passed all 18 integration tests. Coverage includes exact
query ordering, malformed descriptors, wrong payload kinds, zero and regressed
timestamps, device/table lifecycle bounds, callback FIFO order, stop and
unregister behavior, atomic callback backpressure, retained-history eviction,
four-thread independent-device publication with all 25 readings per device
preserved, and 10,000 connect/publish/disconnect churn cycles. Haptic coverage
includes per-channel capability validation before mutation, independent
simultaneous state on four gamepads, hotplug silence semantics, bounded ordered
history with sequence/device filtering, timestamp rules, radial and linear
deadzone boundary exactness, malformed configuration rejection and repeated
deterministic evaluation. This is local synthetic host evidence only.
