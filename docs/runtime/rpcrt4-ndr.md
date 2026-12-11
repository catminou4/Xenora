# Guest DCE/RPC and NDR serialization

Issue #2990 introduces a bounded Distributed Computing Environment
Remote Procedure Call (DCE/RPC) surface for original Win64 guests. The host remains native ARM64 macOS.
The guest services run within one synthetic process and use the existing
guest-memory, import dispatch and exception machinery. The typed
`rpcrt4.dll` catalog contains 74 exports, including the existing
`UuidCreate` entry and 73 new services.

## UUIDs and string bindings

The dependency-free `xenora-rpc` crate implements UUID parsing and
formatting, field-wise comparison, nil values, version and variant fields,
and deterministic hashing. The `rpcrt4.dll` UUID services share the existing
eventing generator. Sequential generation uses a process-local identity
sequence and returns `RPC_S_UUID_LOCAL_ONLY`. The hash is an implementation
choice, since Microsoft documents the algorithm as implementation-dependent.

String bindings parse optional object UUIDs, protocol, network address,
endpoint and ordered options with escaped delimiters. The admitted
protocol sequences are `ncalrpc` and `ncacn_ip_tcp`. ANSI and Unicode API
variants allocate tracked guest strings, with explicit ownership checks
on `RpcStringFreeA/W`. Binding records, vectors, endpoint registrations
and server registrations are process-local and bounded to 1,024 entries
per table. The endpoint registry uses interface UUID, compatible version,
object UUID and endpoint. Binding copies have separate identities.
Resolution and listening support the local synthetic endpoint only.

The server registration subset supports the default manager and
local/autolisten registration flags. Security callbacks, custom manager
entry-point vectors, security descriptors and unmodelled flags are
explicitly refused. Blocking listen and management waits use the
cooperative guest scheduler and resume after stop and the active
normal-call leases drain. Auto-listen interfaces use separate bounded
call counts. Interface unregistration with a wait request removes the
registration and drains its call leases, independently of subsequent
registration. Extended unregistration with context rundown is refused.
The process-wide and auto-listen call hints act as bounded concurrency
limits in this synthetic model. MaxRpcSize has no effect on ncalrpc as
documented. Remote network connections, SSPI authentication, wire PDUs
between machines and ORPC/DCOM are outside this profile. The existing
Unix-stream transport in `com_rpc.rs` is a separate subsystem.

Public sources include [string binding syntax](https://learn.microsoft.com/en-us/windows/win32/rpc/string-binding),
[endpoint resolution](https://learn.microsoft.com/en-us/windows/win32/api/rpcdce/nf-rpcdce-rpcepresolvebinding),
[interface registration flags](https://learn.microsoft.com/en-us/windows/win32/rpc/interface-registration-flags),
[interface unregistration](https://learn.microsoft.com/en-us/windows/win32/api/rpcdce/nf-rpcdce-rpcserverunregisterif),
[extended unregistration](https://learn.microsoft.com/en-us/windows/win32/api/rpcdce/nf-rpcdce-rpcserverunregisterifex)
and [UUID hashing](https://learn.microsoft.com/en-us/windows/win32/api/rpcdce/nf-rpcdce-uuidhash).

## Network Data Representation

The safe-Rust crate models a neutral typed value and referent graph.
Its NDR20 and NDR64 readers operate over checked public format
descriptors. Wire cursors enforce natural alignments, checked offsets,
16-MiB maximum buffers, 65,536 value nodes and a recursion depth
of 64. NDR20 accepts little- and big-endian integer and IEEE floating
representations with the documented DREP labels. NDR64 accepts
little-endian only, as required by [MS-RPCE](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rpce/b1af93c7-f988-4a1a-ac74-063179942f32).

The codecs admit byte, character, signed and unsigned integer,
floating-point, enum, error-status and platform-width integer scalars.
They support reference, unique, object and full pointers with deferred
referent processing and full-pointer alias tracking within each
parameter graph. Fixed and variable NDR20 repeated pointer layouts
are validated against flat typed array and structure members, including
conformant structure tails. Fixed, conformant, varying and conformant-varying
arrays, narrow/wide strings and admitted ordinary, pointer-containing,
heterogeneous and conformant structures and unions have checked
layouts. Correlation descriptors support normal, pointer, top-level
and constant bases and the documented unary operations. Bounded prefix
expressions from `FC_EXPR` in NDR20 and the NDR64 expression descriptors
support integral constants, scalar variable reads and declared scalar
indirection, checked arithmetic, shifts, comparisons, bitwise operators
and short-circuit logical operators. Arithmetic uses a constrained
checked signed 64-bit model. Expression parsing and evaluation
are capped at 32 levels and 256 nodes. The guest marshaller reads native
Win64 layouts and checks conformance and discriminants before publishing
decoded objects.

NDR64 uses eight-byte counts and pointer identifiers. NDR20 uses
four-byte counts and identifiers while native pointers in the guest
remain eight bytes. Arguments in a procedure stream share one wire
alignment origin. The guest-runtime marshaller has narrower bounds of
1 MiB, 16,384 value nodes and 32 recursive levels, and the decoder
stages guest allocation plans before writing.

The supported format repertoire is finite. Arbitrarily recursive
type graphs, cyclic native pointer traversal, ambiguous repeated layouts
(including reference-pointer special cases and dynamic nested element
representations), general multidimensional correlations, undocumented
expression padding, arbitrary address expressions and guest expression
evaluation callbacks remain outside the admitted profile. Full-pointer
aliases spanning multiple procedure parameters are not represented.
Malformed, unbounded or unrecognised descriptions are refused.
These format variants remain research topics for extending the readers. The public wire rules in [C706 chapter 14](https://pubs.opengroup.org/onlinepubs/9629399/chap14.htm) and Microsoft format-character documentation are distinct from implementation-specific MIDL metadata.

See [NDR format strings](https://learn.microsoft.com/en-us/windows/win32/rpc/rpc-ndr-format-strings),
[correlation descriptors](https://learn.microsoft.com/en-us/windows/win32/rpc/correlation-descriptors-tfs),
[pointer layouts](https://learn.microsoft.com/en-us/windows/win32/rpc/pointer-layout-tfs),
[MS-RPCE strict consistency checks](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rpce/660da71c-c6cc-4c87-baab-a08bee62e052)
and [NDR64 structure representation](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rpce/b81149a3-8131-4104-a22c-c034a9fd95e4).

## Type serialization

The MIDL Encoding Services (MES, `midles.h`) expose fixed, dynamic and incremental
encoding and decoding handles, reset and explicit handle release.
Type-pickling operations use the public Win64 MIDL type metadata and
guest allocation routines. Incremental encoding calls the guest
allocator and writer, and incremental decoding calls the guest reader.
Dynamic encoding uses the descriptor's guest allocation function.
Re-entering the same busy handle is refused.

A version-1 NDR20 stream has one eight-byte common header and
an eight-byte private header for a constructed object. A primitive
object has no private header. A version-2 NDR64 stream has a 64-byte
common header and a 16-byte private header, with 16-byte object
alignment. The type serializer checks declared object lengths and
uses neutral NDR object graphs. Type operations through the *2 and *3
entry points use the admitted type format descriptions. The
serialization formats are based on the public specification
[MS-RPCE Type Serialization Version 1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rpce/6d75d40e-e2d2-4420-b9e9-8508a726a9ae)
and [Version 2](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rpce/9b206d3c-ac94-4bb3-8819-1ebf37b06900).

The process-local handle cap is 128 and the admitted serialized
stream cap is 1 MiB. An incremental operation permits at most 1,024
read callback attempts. Type-only streams have no procedure encoding
identity, so `MesInqProcEncodingId` reports `RPC_S_UNKNOWN_IF`.

## Procedure serialization

`NdrMesProcEncodeDecode2/3` implement a local DCE Encoding Services
(ES) v1 profile for the admitted MIDL procedure descriptors. The
56-byte procedure envelope contains the header integer representation,
transfer syntax UUID and version, interface UUID and version, procedure
number and body data representation. The NDR parameter stream follows
at offset 56, and records end at the next eight-byte boundary. The
NDR64 transfer syntax in that envelope is a Xenora extension. The
procedure identity can be queried on the last encoded or decoded
procedure or the next unread record. Fixed, dynamic and incremental
handles use the same bounded guest callback machinery as the type
serializer. The procedure metadata determines which parameters are
encoded or decoded and the body length. The guest procedure profile
admits explicit primitive and implicit/no-handle forms, with context
serialization and automatic or callback binding outside its scope.
Incremental reads request the minimum known missing bytes rounded to
an eight-byte boundary, including preflight of scalar array and string
spans. Inquiry reads only the header and leaves the logical cursor at
the next record.

Windows binary equivalence of this procedure envelope remains unknown.
Microsoft's public [procedure serialization documentation](https://learn.microsoft.com/en-us/windows/win32/rpc/procedure-serialization)
and [C311 IDL/NDR Pickle](https://pubs.opengroup.org/onlinepubs/9696989899/toc.pdf)
provide the API and standards context. The DCE ES layout follows
public Apple DCE source facts, described under Source provenance.

## Local procedure invocation and exceptions

`NdrClientCall2` uses admitted NDR20 Oif/Oicf procedure format
descriptors. `NdrClientCall3` selects a common NDR64 or NDR20
syntax from the MIDL proxy and server metadata. The legacy Oi mode
is documented as unsupported on Win64.
The interpreted profile admits default local RPC server routines and
explicit primitive/context binding handles and implicit/automatic
binding storage. It reads the bounded procedure argument layout
from guest memory, including Win64 stack arguments, and encodes
input values into a neutral NDR parameter stream. The server
receives an independent native guest-memory representation.
The existing callback dispatcher executes the selected server routine
on the same translated guest thread, using the four integer-register
arguments and up to 32 additional stack slots.

Output and return parameters are encoded and decoded into client
storage. New client referents use the client descriptor's guest
allocation callback; the runtime checks the planned writes. The
direct `NdrServerCall2` and `NdrServerCallNdr64` services use the
documented `RPC_MESSAGE` fields and return a serialized response
buffer. Floating-register procedure arguments, DCOM object calls,
pipes, asynchronous procedures, generic binding callbacks and
unadmitted metadata flags are explicitly refused. By-value scalar
and integer-return behavior is bounded to the admitted Win64 forms.

Context handles associate the client binding with a twenty-byte
wire token and a process-local server value. Native server context
pointers are separate from the opaque client identities. Context
marshal/unmarshal, binding inquiry, client-handle destruction and
null context closure are bounded. Context handles do not establish
an authenticated network association. The general server rundown
and security-context protocols are outside the model.

`RpcRaiseException` uses Xenora's existing Structured Exception
Handling (SEH) search and unwind. `RpcExceptionFilter` uses the public
fatal-code list. An exception leaving a server callback discards its
task frame and releases runtime-owned temporary allocations. Guest
allocations obtained from application callbacks cannot in general be
freed by executing additional guest code during an exception unwind.
`I_RpcMapWin32Status` maps the admitted public Win32 RPC and NTSTATUS
values.

Sources include the Microsoft [procedure header](https://learn.microsoft.com/en-us/windows/win32/rpc/the-header),
[parameter descriptors](https://learn.microsoft.com/en-us/windows/win32/rpc/parameter-descriptors),
[binding handles](https://learn.microsoft.com/en-us/windows/win32/rpc/handles),
[Win64 calling convention](https://learn.microsoft.com/en-us/cpp/build/x64-calling-convention),
[context handles](https://learn.microsoft.com/en-us/windows/win32/midl/context-handle)
and [RpcExceptionFilter](https://learn.microsoft.com/en-us/windows/win32/api/rpcdce/nf-rpcdce-rpcexceptionfilter).

## Source provenance

The original Rust implementation uses the public wire specifications
and API documentation linked above. Expression token numbers and record
layouts are factual metadata from [RpcView, `RpcDecompiler/internalRpcDecompTypeDefs.h`](https://github.com/BoB13-MSRC-GS/RpcView/blob/9f60360b5daf9e9b446e45d12a52daa57eeed9d3/RpcDecompiler/internalRpcDecompTypeDefs.h)
at commit `9f60360b5daf9e9b446e45d12a52daa57eeed9d3`. The file has no
individual license notice and the repository declares GPL-3.0. RpcView
attributes its operator enumeration to public Windows 8 PDB metadata.
The [Microsoft FRS2 protocol test-suite generated stub](https://github.com/microsoft/WindowsProtocolTestSuites/blob/29ddb4238a5443b7499e82934c90cc898861c5e7/TestSuites/ADFamily/src/MS-FRS2/FRS2Stubs/ms-frs2_s.c)
at commit `29ddb4238a5443b7499e82934c90cc898861c5e7` supplies an
additional public example of prefix indirection and scalar type metadata.
The official [NDR64 SDK definitions](https://github.com/microsoft/win32metadata/blob/b07213e28bcc48221c155024f9c5e0e1a92c6497/generation/WinSDK/RecompiledIdlHeaders/um/ndr64types.h)
corroborate the NDR64 token and descriptor layouts.

The DCE ES v1 procedure envelope uses wire layout facts from Apple’s
public DCE distribution at commit `bd29d09d098b8076d6653c877ca44cda3702d58f`:
[`dcerpc/include/dce/idlddefs.h`](https://github.com/apple-oss-distributions/dcerpc/blob/bd29d09d098b8076d6653c877ca44cda3702d58f/dcerpc/include/dce/idlddefs.h)
and [`dcerpc/idl_lib/pickling.c`](https://github.com/apple-oss-distributions/dcerpc/blob/bd29d09d098b8076d6653c877ca44cda3702d58f/dcerpc/idl_lib/pickling.c).
Both files carry Apple Inc. (2010) and Novell, Inc. (2007) BSD-3-Clause
notices and permissive notices for Open Software Foundation, Inc.,
Hewlett-Packard Company and Digital Equipment Corporation (1989–1993).
These references supply factual numeric values and layouts. Xenora
incorporates no upstream source code from these references.

## Reproduction and evidence

The original Python oracle and native crate tests are in
`crates/rpc/tests`. The freestanding original PE32+ witness and its
public-format MIDL metadata are in `fixtures/pe/rpcrt4-ndr`. The guest
test drives the production service registry on the interpreter and the
ARM64 dynamic binary translator at scheduler quanta 1 and 64.
The witness exercises complex type and procedure pickles, full-pointer
aliases, fixed and dynamic storage, incremental callbacks, local
endpoints, multi-argument invocation, output allocation, context handles,
direct RPC messages and exception filters.

The 27 native RPC crate tests include byte-for-byte comparisons with
an independently written Python oracle, every truncated prefix of the
original object and procedure records, and 16,384 deterministic corrupted
wire/metadata inputs. The six registry integration tests and the two
original PE witness tests passed locally. Each guest test ran at scheduler
quanta 1 and 64, with the interpreter and native ARM64 dynamic binary
translator tested separately. The witness includes an incremental
12,000-byte procedure array read with exact callback demand. Two
independent static reviews identified issues subsequently corrected in
the parser, framing, context lifetime, allocator cleanup and listener
bookkeeping. Independent runtime acceptance remains pending.
No Windows MIDL or runtime comparison, Xbox hardware comparison, remote
RPC compatibility or commercial game execution is established.

```sh
cargo test --locked -p xenora-rpc
fixtures/pe/rpcrt4-ndr/build.sh --check
cargo test --locked -p xenora-loader --test runtime_rpcrt4_ndr --test guest_rpcrt4_ndr --test runtime_eventing_ole --test runtime_seh_filter_exe --test runtime_services -- --skip inspection_and_binding_agree_on_damaged_tables
```
