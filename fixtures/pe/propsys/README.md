# propsys witness

An original freestanding PE32+ x86-64 console program that exercises the
`propsys.dll` surface Xenora implements: `PROPERTYKEY` text, the in-memory
property store and its four COM interfaces, the serialized property storage
buffer, and the `PROPVARIANT` and `VARIANT` helpers. Its design and the
documented limits are in [`docs/runtime/propsys.md`](../../../docs/runtime/propsys.md).

`entry.c` has no CRT and includes no SDK header. It declares the structures,
function prototypes and interface identifiers itself, from the public
`propsys.h`, `propidl.h` and `propvarutil.h` declarations and the Microsoft
Learn pages. Every expected value is a literal worked out by hand; none is
computed by Xenora. The exit code is the source line of the first failed check,
or 0.

## Build

```sh
sh fixtures/pe/propsys/build.sh           # rebuild and install propsys.exe
sh fixtures/pe/propsys/build.sh --check   # rebuild and compare byte for byte
```

The script needs only a native ARM64 `clang` and `lld-link` (it refuses any
other architecture). Import libraries are generated from the export lists in
the script, so no Windows SDK, Wine or Rosetta is involved. The committed
`propsys.exe` is the output of this script.

## Run

`crates/loader/tests/guest_propsys.rs` runs the image on the x86-64
interpreter, on the ARM64 dynamic binary translator, and on the scheduled
translator at quanta 1 and 64:

```sh
cargo test --locked -p xenora-loader --test guest_propsys
```

A pass shows that the same guest bytes get the same answers from both engines
and from the runtime services. It is not a comparison with Windows or Xbox
hardware.
