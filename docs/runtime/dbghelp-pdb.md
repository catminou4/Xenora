<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# DbgHelp PDB symbol and line resolution

The `dbghelp.dll` services resolve symbols from MSF 7.0 program databases in
addition to the export tables of the module catalog. Everything described
here derives from the public Microsoft and LLVM documentation of the PDB
format; no implementation of another parser was consulted.

## The `xenora-pdb` crate

`crates/pdb` is a bounded, panic-free parser (`#![forbid(unsafe_code)]`) of
the documented container and debugging streams:

- the MSF 7.0 super block, with the magic, the four permitted block sizes
  and the block map validated before any use, so no block list can cycle or
  escape the file;
- the stream directory, reconstructed with strict bounds on stream counts,
  stream sizes and block numbers;
- the PDB information stream (index 1): version, signature, age, the RSDS
  guid and the named-stream string table;
- the DBI stream (index 3): the header, the module list with each module's
  symbol stream, and the optional debug header that indexes the section
  header stream converting `(section, offset)` pairs into image RVAs;
- the CodeView symbol records `S_PUB32`, `S_GPROC32`, `S_LPROC32`,
  `S_GDATA32` and `S_LDATA32`;
- the C13 line information subsections `DEBUG_S_LINES` and
  `DEBUG_S_FILECHKSMS`, resolving every machine-code extent to its source
  file, line and column.

`fixtures/pdb/generate.py` produces the synthetic fixture databases from the
same public documentation. The fixture roundtrip and the corruption fuzzing
live in `crates/pdb/tests/parse.rs`: truncations, bit flips and zeroed block
maps never panic.

## Discovery and authentication

When a module is queried, the services read its `IMAGE_DEBUG_DIRECTORY` for
a CodeView entry: the `RSDS` signature, the guid, the age and the database
file name the compiler embedded. The database is then probed in the
documented order — the module's own directory, the embedded path and every
entry of the session search path — always through the synthetic drives, so
no host path is ever consulted. A database authenticates only when its guid
and age match the `RSDS` pair exactly; a foreign or corrupt database keeps
the module export-only. Resolutions are cached per module base and search
path, and `SymLoadModule64` invalidates the cache of its module.

## Resolved services

With an authenticated database, `SymFromAddr`/`W` and `SymFromName`/`W`
resolve the internal procedures and data the export table never carries,
`SymGetModuleInfo64`/`W64` report `SymPdb` with the loaded database path,
`SymGetLineFromAddr64`/`W64` and `SymGetLineFromName64`/`W64` answer the
source file and line of an address or symbol, `SymEnumSymbols`/`W`
enumerate the merged symbol set filtered by the documented `*` mask form,
and `SymSetSearchPath`/`W` plus `SymGetSearchPath`/`W` scope the search path
to the calling process session. `ImageNtHeader` validates and returns the
NT headers of a mapped image, and `ImageRvaToVa` translates an RVA into the
image. `SYMOPT_CASE_INSENSITIVE`, `SYMOPT_UNDNAME` and
`SYMOPT_EXACT_SYMBOLS` keep their documented effect; modules without a
database resolve exactly as before through their export table.

## Witness

`fixtures/pe/dbghelp-pdb` builds an original PE32+ executable whose own
debug directory names the database it embeds; the post-link patcher
generates the database from the linker map so the symbol offsets match the
final image exactly. The guest plants matched, guid-mismatched and
truncated databases into the synthetic drives and proves every resolution
path, resolves every frame of a `StackWalk64` walk by symbol and
source line, and `crates/loader/tests/guest_dbghelp_pdb.rs` runs it on the
x86-64 interpreter and the ARM64 dynamic binary translator at quanta 1 and
64.

## Honest limitations

- The line displacement is reported as the offset inside the line's first
  extent rather than the exact documented byte distance for multi-extent
  lines.
- The type streams (TPI/IPI) are not parsed: no type information, no public
  symbol stream demangling beyond what the export path already offered.
- The legacy FileInfo substream of DBI is validated for bounds but the
  checksum-based names table is the source of file names, matching the
  modern format the generator produces.
- `SymEnumSymbols` supports the exact and trailing-`*` mask forms only.
