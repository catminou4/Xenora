# Guest WinRT system classes

The standard guest runtime exposes a bounded desktop Windows Runtime
(WinRT) class provider through `RoInitialize`, `RoGetActivationFactory` and
`RoActivateInstance`. The provider uses the existing HSTRING and COM task
allocator, and its own process-local object table. Unregistered class names
return `REGDB_E_CLASSNOTREG`. The older
`Windows.Storage.Streams.Buffer` factory and its `IBufferByteAccess` view
retain backing-memory ownership. Public SDK IBufferFactory and IBuffer
IIDs are used for the new WinRT profile and stream-created buffers. The
earlier synthetic fixture's pinned factory/Buffer IIDs remain accepted
in its explicit legacy profile. Direct public factory activation uses the
SDK profile from creation. A legacy activation retains both stable factory
views, with legacy GetIids output preserved for the historical fixture.
New stream and FileIO methods can read
and fill the same guest-accessible Buffer bytes.

## Pure Rust primitives

`xenora-winrt` has no crate dependencies and forbids unsafe code.

- The RFC 8259 JSON parser accepts nulls, booleans, finite numbers, strings
  with surrogate pairs, arrays and objects. Object keys are ordered
  deterministically; duplicate keys keep the last value. It rejects invalid
  UTF-8, malformed escapes, comments, trailing commas, non-finite numbers
  and excess depth. JSON byte inputs and serialization are capped at 16 MiB
  and nesting at 128.
- The RFC 3986 URI parser admits valid ASCII URI components, normalizes
  dot segments and percent encodings, combines absolute and relative
  references, and provides default HTTP/HTTPS ports. Form decoding
  interprets `+` and percent-encoded UTF-8, preserving pair order and
  duplicates. URI inputs are capped at 1 MiB. The URI class uses this RFC
  profile; Windows-specific internationalized URI spelling and canonicalization
  have not been compared.
- Binary readers and writers bound their buffers to 16 MiB. Numeric
  fields, GUIDs, date-time values and UTF-8 or UTF-16 strings use explicit
  byte order and encoding. Reads that exceed the available bytes fail
  without advancing the cursor. The pure-crate tests independently
  compare JSON and URI results against Python's standard library and
  exercise deterministic malformed-input sequences.

## Object identity and asynchronous operations

New system objects use genuine guest-readable Win64 vtables; each class
returns the documented interface identifier and slots. QueryInterface
returns stable views sharing one strong reference count. GetIids uses
COM task memory, GetRuntimeClassName returns an owned HSTRING, and trust
level is base trust. Anonymous collection and operation wrappers have
no public runtime-class name. IWeakReferenceSource and IWeakReference
use the three IUnknown base slots, as defined by Microsoft; their weak
targets carry a generation that prevents resurrection after final release.
The public Buffer profile also exposes generation-stamped weak references.
The historical Buffer profile retains its original identity semantics.

IAsyncAction, IAsyncOperation<T>, and supported progress-operation result
interfaces have separate IAsyncInfo QueryInterface views, matching the
public ABI. Most bounded VFS and memory operations complete when called.
DataReader.LoadAsync executes when completion is published cooperatively
through put_Completed, GetResults or a second status poll. The first
status poll exposes Started. Cancellation before this publication
does not load bytes or advance the source and reports Canceled/E_ABORT;
completed operations are already terminal. Close releases owned results
and delegates. A registered Completed handler is retained by invoking its
guest AddRef, and its Invoke runs through the existing reentrant callback
task with the operation and status. Temporary callback references remain
alive during guest re-entry. No native worker or cross-apartment proxy
is created. Progress-handler registration is unsupported.

The supported generic interface identities are calculated using the
public WinRT parameterized-interface signature algorithm and UUID v5.
Typed vector and map views hold strong snapshots of element references.
Iterators expose First, Current, HasCurrent, MoveNext and GetMany.
PropertySet implements its marker interface, map, observable map and
iterable views. Insert, Remove and Clear deliver MapChanged via an
actual guest delegate with the change kind and key; event tokens
manage registrations. Foreign guest IInspectable map entries are retained
and released through their guest vtable rather than fabricated identities.
The object table is capped at 4,096 live objects; collection and JSON
container counts are bounded to 4,096 items.

## Foundation and JSON classes

`Windows.Foundation.PropertyValue` creates typed scalar boxes and
arrays through IPropertyValueStatics. IPropertyValue exposes the exact
public type tags and matching typed getters, including floating-point,
GUID and DateTime fields. Integers and strings in returned arrays
are allocated using the COM task allocator; returned HSTRINGs remain
individually owned. Cross-type coercion and arbitrary inspectable boxed
values are outside the typed profile. PropertySet provides persistent
in-memory settings and observable string-to-inspectable maps.

`Windows.Foundation.Uri` implements the two URI factory constructors,
accessors, relative CombineUri, and QueryParsed. WwwFormUrlDecoder
supports GetFirstValueByName, typed vector views and iteration of
IWwwFormUrlDecoderEntry. Domain/display spelling follows the RFC profile
and the Windows-specific Suspicious policy is unsupported.

`Windows.Data.Json.JsonValue`, JsonArray and JsonObject provide Parse,
TryParse, Stringify, typed getters, named accessors, SetNamedValue, and
mutable vector/map views. The JSON class wrappers share mutable value
nodes with stable surviving object identity. Cycles are rejected and
expanded trees are bounded to 16,384 nodes. Parse errors are HRESULTs,
TryParse clears its output and returns false, and mutations validate
the resulting bounded graph before committing.

## Storage and streams

ApplicationData.Current retains a process-local singleton. LocalFolder,
TemporaryFolder and RoamingFolder are fixed directories on the synthetic
C: volume. LocalSettings owns an ApplicationDataContainer with a
PropertySet. The settings are process-local and are not written to an
arbitrary macOS path.

StorageFolder and StorageFile expose their item names, paths and supported
folder/file creation, lookup, file enumeration, open and delete operations.
Creation collision options are checked; replacement of a synthetic C:
folder preflights the existing subtree and refuses held, read-only or
reparse entries. Replacement of an existing P: folder is unsupported.
FileIO reads and writes text and buffers, including BOM-aware UTF-8 and
UTF-16 text and explicit encoding overloads, along with WriteBytesAsync.
The public IFileIOStatics has ReadBufferAsync, not a ReadBytesAsync slot;
byte reads use that Buffer and IBufferByteAccess.

Storage paths are resolved only within the existing C: synthetic drive
or the authorized mounted P: package drive. Dot traversal, alternate
drives, reserved device paths and reparse components are refused. Live
path components are checked under the object-state lock again for
storage and stream accesses, so a later namespace change cannot bypass
the path rule. P: accesses use the existing bounded package layer,
including its authorized read-only package sources and isolated writable
overlay. Flush/close use that layer's commit operation and propagate
failure. The WinRT provider adds no general host filesystem API.

InMemoryRandomAccessStream and file-backed stream views use bounded
shared bytes and independent cursors. The supported interfaces include
IRandomAccessStream, IInputStream, IOutputStream, IClosable, cloned stream
and read/write/flush results. DataWriter and DataReader use the binary
engine described above, allow explicit byte order and Unicode encoding
and support stores, loads, detached Buffer/stream views, and bounded
synchronous accessor calls. Read past available bytes returns E_BOUNDS.

## Gamepad

GamepadStatics enumerates the actual synthetic controller slots supplied
through ServicesState's existing host-facing XInput interface. Each
connection has a generation, so removal and reconnection distinguish
the old and new gamepad identities. GetCurrentReading writes the 64-byte
Win64 GamepadReading structure with a monotonic microsecond timestamp,
documented buttons, normalized triggers and signed thumb axes. Added
and Removed registrations retain real guest delegates. Host connection
transitions are queued with the subscribed tokens and are delivered
cooperatively during get_Gamepads; repeated state changes do not
invent additional connect/disconnect events. The queue is bounded to
256 events and 64 subscriptions. No physical controller detection,
host vibration mapping, always-running event thread or desktop WinRT
scheduler equivalence is included.

## Reproduction

The original freestanding C++ PE32+ fixture in
`fixtures/pe/winrt-system` builds with native ARM64 Clang/LLD. The harness
ran the same guest successfully using the x86-64 interpreter and ARM64
dynamic binary translator at quanta 1 and 64. It checks ABI identities, weak references,
callbacks, storage JSON write/read, binary byte order, Buffer interop,
PropertySet, URI/form entries, gamepad transitions and negative cases.

```sh
fixtures/pe/winrt-system/build.sh --check
cargo test --locked -p xenora-winrt
cargo test --locked -p xenora-loader --test guest_winrt_system
```

The class provider is synthetic desktop WinRT research. Windows and Xbox
runtime comparison, commercial applications, game execution, arbitrary
WinRT class activation and generalized cross-apartment marshaling remain
unverified or unsupported. Independent acceptance is pending.

## Public sources

- [RFC 8259 (JSON)](https://www.rfc-editor.org/rfc/rfc8259),
  [RFC 3986 (URI)](https://www.rfc-editor.org/rfc/rfc3986).
- [WinRT IInspectable](https://learn.microsoft.com/en-us/windows/win32/api/inspectable/nn-inspectable-iinspectable),
  [IWeakReference](https://learn.microsoft.com/en-us/windows/win32/api/weakreference/nn-weakreference-iweakreference),
  [IAsyncInfo](https://learn.microsoft.com/en-us/uwp/api/windows.foundation.iasyncinfo),
  [WinRT type system and parameterized interfaces](https://learn.microsoft.com/en-us/uwp/winrt-cref/winrt-type-system).
- [PropertyValue](https://learn.microsoft.com/en-us/uwp/api/windows.foundation.propertyvalue),
  [PropertySet](https://learn.microsoft.com/en-us/uwp/api/windows.foundation.collections.propertyset),
  [Uri](https://learn.microsoft.com/en-us/uwp/api/windows.foundation.uri),
  [WwwFormUrlDecoder](https://learn.microsoft.com/en-us/uwp/api/windows.foundation.wwwformurldecoder).
- [ApplicationData](https://learn.microsoft.com/en-us/uwp/api/windows.storage.applicationdata),
  [StorageFolder](https://learn.microsoft.com/en-us/uwp/api/windows.storage.storagefolder),
  [StorageFile](https://learn.microsoft.com/en-us/uwp/api/windows.storage.storagefile),
  [FileIO](https://learn.microsoft.com/en-us/uwp/api/windows.storage.fileio),
  [DataReader](https://learn.microsoft.com/en-us/uwp/api/windows.storage.streams.datareader),
  [DataWriter](https://learn.microsoft.com/en-us/uwp/api/windows.storage.streams.datawriter).
- [Windows.Data.Json](https://learn.microsoft.com/en-us/uwp/api/windows.data.json),
  [Gamepad](https://learn.microsoft.com/en-us/uwp/api/windows.gaming.input.gamepad),
  [GamepadReading](https://learn.microsoft.com/en-us/uwp/api/windows.gaming.input.gamepadreading).
- Interface GUIDs and vtable order were independently cross-checked
  with the public Microsoft [Win32 metadata SDK declarations](https://github.com/microsoft/win32metadata/tree/main/generation/WinSDK/RecompiledIdlHeaders/winrt)
  and public [Windows-rs metadata projections](https://github.com/microsoft/windows-rs/tree/master/crates/libs/windows/src/Windows).
