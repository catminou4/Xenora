# ole32 structured storage and MS-CFB

Xenora has a bounded structured-storage implementation split between the
clean-room pure-Rust `xenora-cfb` crate (`#![forbid(unsafe_code)]`) and typed
`ole32.dll` services. File-backed compound documents live only in the synthetic
guest drive; memory-backed documents live behind the process-local `ILockBytes`
object. No host path can be reached through these APIs.

## Compound-file engine

`xenora-cfb` reads and writes version 3 files with 512-byte sectors and version
4 files with 4096-byte sectors. It validates the signature, byte order, sector
shifts, FAT/DIFAT coverage, MiniFAT chains, directory names, object types,
red-black sibling ordering, red/black invariants, cycles, truncation and size
bounds. The directory comparator is the MS-CFB UTF-16 rule: length first and
then uppercased UTF-16 code units, not ASCII ordering.

Serialization compacts the owned logical image into a fresh valid compound
file. This avoids stale-sector reuse and makes direct persistence predictable;
it is not an in-place incremental sector allocator. Streams below 4096 bytes
use the MiniFAT mini stream rooted at `Root Entry`, while streams at or above
the threshold use regular FAT sectors. Resizing across that boundary therefore
migrates representation in both directions during serialization. The crate has
unit coverage for v3/v4 round trips, many siblings, mini/FAT migration, a FAT
large enough to require chained DIFAT sectors, transactional checkpoints and
deterministic truncation/bit-flip corruption inputs. An independent Python
oracle both parses and writes nested threshold-crossing v3/v4 files. Read-side
comparison validates canonical paths, sizes and SHA-256 stream digests; the
write-side comparison requires the complete deterministic image to agree byte
for byte and then reparses the Python image with `xenora-cfb`. The first such
comparison caught and fixed incorrect zero-valued root sibling links.

## Runtime services

The registered `ole32.dll` surface includes `StgCreateDocfile`, `StgOpenStorage`,
`StgCreateStorageEx`, `StgOpenStorageEx`, `StgIsStorageFile`,
`CreateILockBytesOnHGlobal`, `GetHGlobalFromILockBytes`,
`StgCreateDocfileOnILockBytes`, `StgOpenStorageOnILockBytes`,
`StgIsStorageILockBytes`, `WriteClassStg`, `ReadClassStg`, `StgSetTimes`,
`WriteFmtUserTypeStg` and `ReadFmtUserTypeStg`. The presentation-cache helpers
write and parse the documented `\x01CompObj` ANSI/Unicode length-prefixed form for
numeric clipboard formats; registered clipboard-format names in foreign images
are skipped conservatively rather than interpreted as numeric formats.

Process-local COM objects expose bounded vtables for `IStorage`, `IStream`,
`IEnumSTATSTG` and `ILockBytes`, with exact object-local reference counting and
`QueryInterface` limited to the interface family represented by the object.
`STATSTG` uses the Win64 layout; `pwcsName` is allocated from the COM task heap
so the caller can release it with `CoTaskMemFree`. Implemented storage behavior
includes nested storages, stream creation/opening, enumeration in canonical
MS-CFB order, rename, recursive destroy, move/copy within and across documents with explicit
self/descendant refusal, and recursive merging `CopyTo` with numeric IID exclusions and direct-name SNB
exclusions. Stream replacement and storage merging follow the public
`IStorage::CopyTo` rules. Implemented stream behavior includes read, write,
seek, set-size, copy within and across documents, commit and independent
clones. `ILockBytes` supports bounded read/write/flush/set-size/stat, mirrors
mutation into its backing HGlobal, honors `fDeleteOnRelease`, and tracks regions
so overlapping or mismatched locking requests fail explicitly.

Transacted documents keep a committed logical snapshot. Mutations and stream
commits do not reach the backing file or HGlobal until `IStorage::Commit`;
`Revert` restores the checkpoint and marks open elements beneath the reverted
storage `STG_E_REVERTED`; the storage object on which `Revert` was called remains
usable, as Microsoft Learn documents. Direct mode persists each successful mutation.
HGlobal-backed lock bytes load the initial allocation contents and mirror the
serialized image back into the guest allocation when capacity permits.

## Evidence and limits

The original freestanding PE32+ witness in `fixtures/pe/ole32-cfb-storage/`
passes locally under the ARM64 DBT at scheduler quanta 1 and 64 and under the
x86-64 interpreter. It creates and reopens a file-backed compound document,
writes and reads a stream crossing the MiniFAT threshold in both directions,
builds enough siblings to rotate the red-black directory tree, clones a stream,
checks task-memory enumeration names, class IDs, rename/destroy behavior,
transactional commit and revert, HGlobal-backed memory documents and reopening,
version-4 `STGOPTIONS`, `\x01CompObj` round trips, corrupt/missing-file errors,
duplicate creation, read-only denial and overlong names. Direct PE-bound runtime
tests add vtable lifecycle coverage, nested recursive copy across documents,
same/cross-document moves, merge/exclusion copy semantics, transaction
isolation before and after storage commit, red-black enumeration order and
HGlobal writeback.

This is process-local, synchronous structured storage. Distributed locking,
COM/RPC marshaling, multi-process sharing, anti-malware integration, OLE property
sets, stream region locking and asynchronous storage are outside the current
model. The allocator is compacting rather than incremental. No Windows or Xbox comparison,
commercial software, game execution or independent maintainer acceptance is
claimed.
