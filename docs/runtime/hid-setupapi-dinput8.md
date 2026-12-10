# Synthetic guest HID, SetupAPI and DirectInput 8

Xenora exposes a bounded, session-owned input profile to original Win64 guest
programs. The USB Human Interface Device (HID) report parser is pure safe Rust
and has no external dependencies. SetupAPI discovers synthetic device
interfaces, the file services transfer reports, and the HID parser services
interpret them. DirectInput 8 provides a COM-shaped higher-level interface
over the same existing GameInput host snapshots.

The host publishes controller state through the existing XInput bridge and
keyboard and mouse snapshots through the GameInput host model. This stack
does not enumerate macOS hardware. It uses the same already-published data
as other guest input services. In this synthetic profile the gamepad
identifier describes one connection episode. A newly connected instance has
a fresh identifier.

## HID descriptors and reports

The parser admits the documented HID short items, bounded complete long
items, global push/pop, scoped local usages, designator/string indices and collections. It handles
numbered and unnumbered reports separately. Offset zero refers to the least
significant bit of the first payload byte. Unaligned fields may span byte
boundaries. Signed values use the logical minimum to determine signedness.
Physical scaling uses the effective physical range. USB wire reports omit
the report ID when no report IDs are declared, while Windows-facing report
buffers reserve a leading zero byte in that case.

| Original synthetic descriptor | Report | Windows buffer bytes |
| --- | --- | --- |
| Gamepad | Input ID 1 | 14 |
| Gamepad | Output ID 2 | 5 |
| Gamepad | Feature ID 3 | 2 |
| Mouse | Input, unnumbered | 7 |
| Boot keyboard | Input, unnumbered | 9 |
| Boot keyboard | LED output, unnumbered | 2 |
| NKRO keyboard | Input, unnumbered | 16 |
| NKRO keyboard | LED output, unnumbered | 2 |

The gamepad report contains four signed 16-bit axes X, Y, Z and Rz, two
unsigned 8-bit trigger values Rx and Ry, a four-bit hat switch with a null
state, padding and sixteen button slots. Existing GameInput button evidence
populates ten buttons and the four directional inputs form the hat; the
remaining six button slots are neutral. The output and feature reports use a
small Physical Interface Device (PID) usage subset. The gamepad magnitude
and gain produce equal low- and high-frequency synthetic XInput motor values.
The phase field is retained in the report. This is a synthetic report
contract and does not establish a complete USB PID command protocol.

The mouse descriptor provides five buttons, three signed relative values
including wheel, and a boot keyboard descriptor provides modifiers and six
key slots with rollover signaling. The standalone N-key rollover (NKRO)
descriptor supports a bitmap. The runtime selects the boot keyboard profile.
Keyboard translation is bounded to known virtual-key positions, and mouse
reports are derived from the existing published session snapshots.

Report descriptors are bounded to 16 KiB, 32,768 bits per report, 2,048
fields, 4,096 local usages and 32 nested stack/collection levels. Invalid
sizes, mixed numbering, malformed ranges, unbalanced stacks or collections
and truncated items produce typed errors. Reserved and unsupported items,
including buffered-byte fields and vendor-defined collection types, are explicitly refused. The synthetic
descriptors and independent bit-packing oracle are original.

## Discovery and device I/O

SetupAPI provides A and W class-device enumeration, interface and device
enumeration, detail probes, registry properties and list destruction. The
supported class-device query uses `GUID_DEVINTERFACE_HID` with
`DIGCF_PRESENT | DIGCF_DEVICEINTERFACE`. It snapshots connected synthetic
devices. The Win64 interface and device records occupy 32 bytes. Detail
records use `cbSize = 8` and start their inline path at offset 4. A null
detail pointer with zero capacity returns false, `ERROR_INSUFFICIENT_BUFFER`
and the required byte count including the terminator. The bounded ANSI
profile uses ASCII device paths and names; the W form writes UTF-16LE.

Device paths have the form

```text
\\?\hid#vid_045e&pid_0b12#xenora_<connection-id>#{4d1e55b2-f16f-11cf-88cb-001111000030}
```

The normal Win32 file handle table stores these as typed synthetic HID
objects. `CreateFileA/W` accepts plain existing-device opens with read or
write access and read/write sharing. Conflicting shares fail before handle
allocation. ReadFile follows the retained input history, with a per-open
cursor and bounded input-buffer tail. A scheduled synchronous read can
cooperatively wait for an unread report. An immediate overlapped transfer
completes the provided OVERLAPPED record and can signal a valid guest event.
There is no general asynchronous request submission, pending I/O completion
port or background host-device polling. WriteFile validates the selected
output report's identifier and exact length before accepting it. Closing the
file invalidates its handle. These paths never enter the synthetic disk
namespace or open a macOS file descriptor.

DeviceIoControl admits collection information/descriptor, feature get/set,
and selected report and buffer operations. Collection information reports
the synthetic identity. The collection descriptor is a Xenora-internal
opaque preparsed marker with strict process/address validation, rather than
the binary layout of a Windows HID class driver's internal data. The guest HID parser services can use this marker. HidD_GetPreparsedData allocates and
owns an opaque guest block until HidD_FreePreparsedData succeeds; closed,
foreign and stale handles or preparsed addresses are rejected.

HidD also provides attributes, UTF-16 strings, current input report, feature
and output reports and buffer configuration. HidP exposes report and
capability counts, button and value capabilities, usage lists, signed scaled
and raw unsigned values, report initialization and usage updates. The
registry stores each device's output/feature state only for its current
connection episode. Guest spans and report lengths are checked before
writing or consuming data.

## DirectInput 8

The factory creates the documented ANSI and wide interfaces. The synthetic
system keyboard, system mouse and connected gamepads can be enumerated with
guest callbacks. EnumDevices and EnumObjects enter the supplied guest code
through the shared callback-task machinery on both CPU engines. A callback
return of zero terminates enumeration. Device creation is by instance GUID;
the system devices have their standard GUIDs. FindDevice accepts the synthetic HID interface path or a matching friendly name.

The bounded device interface exposes capabilities, device and object
information, data format, properties, cooperative level, acquire/unacquire,
poll, state and buffered data. Data formats validate the declared length,
object count, object GUID/type/instance, DWORD alignment, overlap and guest
pointer spans. Supported objects can be packed at arbitrary valid offsets.
Standard-sized keyboard, mouse and DIJOYSTATE2 layouts can describe optional
absent controls. The guest receives a zero byte or 0x80 for button values,
configured axis values after scaling, a friendly instance/product name override, and a centidegree POV direction
(0xffffffff for neutral). Unsupported optional controls have neutral fields. Friendly name changes are process-local to the matching connection identifier, accept bounded printable ASCII through the Unicode property structure, and remain visible to enumeration and other open device objects.

Input buffer capacity is bounded to 4,096 events. Changed controls write
offset, data, session reading timestamp in milliseconds, and the sequence
number. Peek preserves pending data. The count query is non-destructive.
Overflow retains the newest bounded events and is reported to the guest.
The same instance becomes lost when disconnected. A reconnect creates a new
instance that can be discovered, opened and acquired.

The synthetic effect interface admits constant, ramp and sine magnitudes,
with bounded parameters, envelope attack/fade, duration and a session
clock. Force feedback capability is reported for mirrored controller slots
with vibration support. Start, Stop, parameter/status reads and device
polling update the observable synthetic motor state. Effect advancement is
service-driven, so advancing the clock by itself does not submit a
background haptic pulse. The model does not simulate a physical actuator or
full DirectInput action mapping, configuration panels, native window focus,
hardware output drivers or full COM marshalling.

## Tests and evidence

The original freestanding x86-64 PE is built by native ARM64 Clang and LLD
using generated import libraries from the documented DLL/API names. It uses
synthetic host publications in the normal XInput/GameInput boundary. The
guest returns distinct numbered assertion failures. The host test runs the
same bytes through the ARM64 dynamic binary translator and the x86-64
interpreter.

```sh
fixtures/pe/hid-dinput8/build.sh --check
python3 crates/hid/tests/oracle.py --check
cargo test --locked -p xenora-hid
cargo test --locked -p xenora-loader --test guest_hid_dinput8
cargo test --locked -p xenora-loader --lib -- services::hid::tests services::setupapi::tests services::dinput8
```

Local verification on Apple M1 Max, macOS 27.2.1, Rust 1.100.0
(`aarch64-apple-darwin`) passed all nine HID crate tests and the three
PE witness runs (interpreter, DBT quantum 1, DBT quantum 64). The guest
source has 163 distinct numbered assertion sites. `file` identifies the
guest as an x86-64 PE32+ executable and the host compiler and linker as
ARM64 Mach-O executables. The evidence is recorded as
CLAIM-LOCAL-HID-DIRECTINPUT8 (Class A).

The independent Python oracle uses integer masks and shifts to pack expected
bits and covers 768 vectors. It is separate from Rust's bit-level
implementation. Malformed descriptor tests and direct service unit tests
complement the PE witness.

All evidence is limited to authored local software, on Apple Silicon. There
is no Windows runtime comparison, hardware HID or haptic verification, Xbox
hardware access, protected-content loading or game execution. Independent
source reviews are distinct from independent runtime acceptance.

## Sources

- [USB HID 1.11](https://www.usb.org/sites/default/files/hid1_11.pdf),
  sections 6.2.2 and 8.3; [HID Usage Tables 1.7](https://usb.org/sites/default/files/hut1_7.pdf).
- [Microsoft Learn SetupAPI header reference](https://learn.microsoft.com/en-us/windows/win32/api/setupapi/)
  and [device interface detail](https://learn.microsoft.com/en-us/windows/win32/api/setupapi/nf-setupapi-setupdigetdeviceinterfacedetailw).
- [Microsoft Learn HID support routines](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/hidsdi/),
  [HID parser routines](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/hidpi/),
  [HID class I/O controls](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/hidclass/)
  and [interpreting HID reports](https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/interpreting-hid-reports).
- [Microsoft Learn DirectInput reference](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee416842(v=vs.85)),
  [DIDATAFORMAT](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee416606(v=vs.85)),
  [DIOBJECTDATAFORMAT](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee416633(v=vs.85)),
  and [EnumDevices](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee417804(v=vs.85)).
- Published Win32 numeric constants and record facts were cross-checked
  against the installed public mingw-w64 14.0.0 headers
  [hidclass.h](https://github.com/mingw-w64/mingw-w64/blob/v14.0.0/mingw-w64-headers/include/hidclass.h),
  [hidpi.h](https://github.com/mingw-w64/mingw-w64/blob/v14.0.0/mingw-w64-headers/include/hidpi.h),
  [setupapi.h](https://github.com/mingw-w64/mingw-w64/blob/v14.0.0/mingw-w64-headers/include/setupapi.h),
  and [dinput.h](https://github.com/mingw-w64/mingw-w64/blob/v14.0.0/mingw-w64-headers/include/dinput.h).
  No upstream implementation source was copied.
