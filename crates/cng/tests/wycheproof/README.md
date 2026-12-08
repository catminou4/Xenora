# Project Wycheproof vectors

These files are converted copies of public test vectors from
[C2SP/wycheproof](https://github.com/C2SP/wycheproof), licensed under the
Apache License 2.0 (`LICENSE-APACHE-2.0`, copied from the same commit). The
upstream repository has no `NOTICE` file at that commit.

- Upstream commit: `c0cfeee0654850a5f407628a00381e6e685227cd`
- Source files: `testvectors_v1/{chacha20_poly1305,xchacha20_poly1305,ed25519,ecdsa_secp384r1_sha384,x25519}_test.json`
- Modification: `convert.py` rewrites the JSON as tab-separated lines so the
  tests need no JSON dependency. Hexadecimal values, results and flags are
  unchanged; comments and JSON metadata are dropped. An empty value is `-`.

To check the conversion, download the five JSON files from that commit into an
empty directory and run:

```bash
python3 -I crates/cng/tests/wycheproof/convert.py SOURCE_DIRECTORY --check
```

`convert.py` refuses a source file whose SHA-256 differs from the pinned value.
