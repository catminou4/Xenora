# Guest security descriptors, SDDL and tokens

The dependency-free safe Rust crate `xenora-security` models Windows security
data types and local guest access decisions. The Advapi32 loader adapters
translate between these values and checked Win64 guest memory. All identities,
handles and descriptors belong to the synthetic guest machine.

## Binary descriptors and SDDL

The codec follows the public Windows Data Types specification
([MS-DTYP](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-dtyp/)),
sections 2.4 and 2.5. It handles revision-one security identifiers (SIDs) with
up to 15 subauthorities, access control lists (ACLs) at revisions 2 and 4, and
bounded self-relative security descriptors. An absent discretionary ACL (DACL),
a present null DACL, and an empty DACL retain distinct meanings. The supported
access control entries (ACEs) include allow, deny, audit, mandatory integrity
label and their applicable object-specific GUID forms. The canonical encoder
uses owner, group, system ACL (SACL), DACL order and compacts unused ACL space.

Security Descriptor Definition Language (SDDL) supports numeric SIDs, the
published SID string aliases, inheritance flags, symbolic and hexadecimal
access masks, and the supported ACE forms. Context-dependent aliases use
explicit local, account or forest-root SID prefixes through `SddlContext`.
The guest runtime provides the authored local domain `S-1-5-21-0-0-1` for
`LA` (local Administrator) and `LG` (local Guest). Domain and forest aliases
without the relevant context fail. Numeric SIDs remain available. The public
Windows literal account and domain names describe the guest namespace only.
No account is acquired from the host.

The contextual inheritance helper maps creator owner and group placeholders
from explicit child descriptor fields, maps generic access rights and splits
effective entries from inherit-only entries for subsequent descendants.
Object-specific creation defaults and generation-aware NT inheritance remain
outside the model.

The guest adapters expose SID, ACL and descriptor construction and queries,
absolute and self-relative conversion, and narrow and wide SDDL conversion.
Fixed blocks published by the conversion APIs are allocated from the guest
LocalAlloc-compatible process heap and are released with LocalFree. The
[runtime catalog](services.md) lists the export names and support status.

## Tokens and access decisions

The process has a synthetic primary token with the established guest user SID
`S-1-5-1000`, a separate primary group, a default DACL, groups, local privilege
identifiers, and medium integrity. The SID preserves the earlier guest-only ABI identity. Token handles have
explicit rights and a bounded process-local lifetime. DuplicateHandle can
duplicate an existing local token handle while retaining shared token state.
DuplicateToken creates a distinct token. DuplicateTokenEx and
CreateRestrictedToken check the source handle's duplication rights.

A thread's impersonation slot is independent of its caller's open token
handles, and thread retirement clears the slot. The runtime supports
GetTokenInformation queries for the common modeled fields, including the
user, groups, privileges, owner, primary group, default DACL, source, type,
impersonation level, statistics, restrictions, session, elevation, integrity,
virtualization and app-container indicators. SetTokenInformation supports
validated changes to the owner, primary group, default DACL and downward
integrity. Read-only fields and unmodeled policy changes fail. The single
guest session cannot be reassigned. Privilege and group adjustments honor
handle rights and return previous state when requested.

The access-check engine evaluates the supported DACLs, mandatory integrity
labels, generic access mappings and the intersection of ordinary and
restricted token decisions. Its untyped guest AccessCheck entry requires
the desired access mask to be generic-mapped first and an impersonation
token of sufficient level. It returns both the API result and the access
decision. The pure crate also provides a bounded object-type hierarchy
helper for explicit-mask checks over matching ancestor GUIDs. Typed
maximum-access requests, privilege-bearing typed requests, scoped owner-rights
ACEs and ambiguous ancestor-rights cases are refused. The helper is exposed by the pure crate.

## Synthetic object descriptors

GetSecurityInfo and the named equivalents store and retrieve descriptor
metadata for existing regular synthetic virtual filesystem (VFS) files,
guest registry keys and supported waitable objects. Named files and handles
referencing the same backing file share metadata. Registry metadata is
removed when its key is deleted. Queries publish one descriptor allocation
with component pointers inside it. The machine registry hive
(HKEY_LOCAL_MACHINE) rejects updates.

Existing file and registry open services retain their established guest
rights model. Descriptor metadata does not impose general open-time ACL
enforcement, full standard object-security access rights, or new-object
defaulting. SAFER levels retain their bounded handle lifecycle and return
live guest token handles. Level-specific policy filtering remains unmodeled.

## Boundaries and research tasks

- Conditional and resource ACEs, unsupported descriptor control forms, full
  inherited ACL generation ordering, creator-server context and complete
  NT creation/inheritance semantics remain outside this codec.
- The public [CreateRestrictedToken contract](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-createrestrictedtoken)
  does not define the exact transformation for LUA_TOKEN. The implementation
  refuses that flag. Further public semantic evidence is needed.
- The public [TOKEN_ACCESS_INFORMATION layout](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-token_access_information)
  includes [SID hash tables](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-sid_and_attributes_hash)
  without specifying how their values are computed. Xenora refuses this query
  pending public evidence. Linked tokens and unmodeled policy objects are
  also unsupported. Some token information classes are read-only.
- Full Windows object-specific access evaluation, named kernel-object
  security, directories, reparse-point descriptors and host permission
  integration are outside this guest surface.
- Active Directory, Kerberos, network authentication and host accounts are
  outside the synthetic machine. Host security is outside its scope. Windows binary equivalence, Xbox execution and
  commercial game compatibility remain unverified.

The core semantics use public
[SID strings](https://learn.microsoft.com/en-us/windows/win32/secauthz/sid-strings),
[well-known SIDs](https://learn.microsoft.com/en-us/windows/win32/secauthz/well-known-sids),
[ACE strings](https://learn.microsoft.com/en-us/windows/win32/secauthz/ace-strings),
[ACE inheritance rules](https://learn.microsoft.com/en-us/windows/win32/secauthz/ace-inheritance-rules),
[AccessCheck](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-accesscheck),
and [AccessCheckByType](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-accesscheckbytype)
documentation. The context-specific alias and formatting conventions are
local choices. The [security API reference](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/)
and [ACL API reference](https://learn.microsoft.com/en-us/windows/win32/api/aclapi/)
describe the Win64 entry points.

## Evidence and reproduction

The local Rust crate suite passed 25 tests. A separately authored Python
standard-library oracle derives the wire bytes for 34 fixed SDDL vectors.
Rust assertions compare the binary encodings and round-trip the supported
representations. A deterministic robustness test performs 16,384 malformed
input checks and 16,384 truncation checks across the binary and text parser
families. These counts record execution of authored tests.

The independent rerun of the eight guest and loader integration targets
passed all 21 tests. The reproducible freestanding PE32+ witness ran on the
native ARM64 dynamic binary translator (DBT) at scheduler quanta 1 and 64
and on the x86-64 interpreter, exiting successfully in each case. Independent
static review re-derived selected codec and token expectations from public
specifications. Maintainer acceptance remains pending.

- `cargo test --locked -p xenora-security`
- `python3 crates/security/tests/dtyp_sddl_oracle.py --check`
- `./fixtures/pe/advapi-security-sddl/build.sh --check`
- `cargo test --locked -p xenora-loader --test guest_advapi_security_sddl --test runtime_advapi_security`
