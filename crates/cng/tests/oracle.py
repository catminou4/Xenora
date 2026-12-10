#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent synthetic CNG / DER / PFX fixture generator.

All private keys are original public test-only keys. The expected CNG
headers are packed with struct, DER with the existing independent Python
PKI fixture helpers, and PBES2 ciphertext with native OpenSSL. No Xenora
Rust implementation is called.
"""
import argparse
import hashlib
import hmac
import importlib.util
import pathlib
import struct
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[3]
VECTORS = ROOT / "crates/cng/tests/vectors"
FIXTURES = ROOT / "fixtures/pe/cng-ncrypt-pfx"
PKI = ROOT / "fixtures/pki"
OPENSSL = pathlib.Path("/opt/homebrew/opt/openssl@3/bin/openssl")


def helper():
    spec = importlib.util.spec_from_file_location("original_pki", PKI / "generate.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def rsa_integers(data):
    """Read the original fixture's PKCS#1 INTEGER sequence."""
    def tlv(offset):
        tag = data[offset]
        first = data[offset + 1]
        offset += 2
        if first & 128:
            count = first & 127
            length = int.from_bytes(data[offset:offset + count], "big")
            offset += count
        else:
            length = first
        end = offset + length
        assert end <= len(data)
        return tag, data[offset:end], offset, end
    tag, _, offset, end = tlv(0)
    assert tag == 0x30 and end == len(data)
    values = []
    while offset < end:
        tag, value, _, offset = tlv(offset)
        assert tag == 2 and value and not (value[0] & 128)
        values.append(int.from_bytes(value, "big"))
    assert len(values) == 9 and values[0] == 0
    return values[1:]


def generate():
    pki = helper()
    der, seq, integer, oid, bits = pki.der, pki.seq, pki.integer, pki.oid, pki.bits
    null = der(5, b"")
    alg = lambda name, value: seq(oid(name), value)
    data_content = lambda value: seq(oid("1.2.840.113549.1.7.1"), der(0xa0, der(4, value)))

    if "arm64" not in subprocess.check_output(["lipo", "-archs", str(OPENSSL)], text=True).split():
        raise RuntimeError("OpenSSL must have a native ARM64 slice")

    fixture_key = pki.EcKey("cng-pfx")
    fixture_name = "Xenora original PFX code signing"
    certificate = pki.certificate(fixture_name, fixture_name, 100, fixture_key, fixture_key, usage="3")
    scalar = fixture_key.encoded()
    x, y = pki.point_mul(fixture_key.secret)
    q = b"\x04" + pki.u256(x) + pki.u256(y)
    ec_alg = seq(oid("1.2.840.10045.2.1"), oid("1.2.840.10045.3.1.7"))
    ec_inner = seq(integer(1), der(4, scalar), der(0xa1, bits(q)))
    ec_pk8 = seq(integer(0), ec_alg, der(4, ec_inner))
    ec_spki = seq(ec_alg, bits(q))
    ec_public = struct.pack("<4sI", b"ECS1", 32) + q[1:]
    ec_private = struct.pack("<4sI", b"ECS2", 32) + q[1:] + scalar

    rsa_der = (PKI / "server-rsa.key").read_bytes()
    n, e, d, p, q, dp, dq, iq = rsa_integers(rsa_der)
    rsa_alg = alg("1.2.840.113549.1.1.1", null)
    rsa_pk8 = seq(integer(0), rsa_alg, der(4, rsa_der))
    rsa_spki = seq(rsa_alg, bits(seq(integer(n), integer(e))))
    exponent = e.to_bytes((e.bit_length() + 7) // 8, "big")
    mod = n.to_bytes(256, "big")
    primes = p.to_bytes(128, "big") + q.to_bytes(128, "big")
    crt = dp.to_bytes(128, "big") + dq.to_bytes(128, "big") + iq.to_bytes(128, "big") + d.to_bytes(256, "big")
    def rsa_blob(magic, extra):
        prime_len = 0 if magic == b"RSA1" else 128
        return struct.pack("<4sIIIII", magic, 2048, len(exponent), len(mod), prime_len, prime_len) + exponent + mod + extra

    def pfx(pk8, cert, label, identifier):
        password = "xenora"
        rounds = 2048
        salt = bytes(range(1, 17))
        iv = bytes(range(17, 33))
        mac_salt = bytes(range(33, 49))
        key = hashlib.pbkdf2_hmac("sha256", password.encode(), salt, rounds, 32)
        encrypted = subprocess.check_output(
            [str(OPENSSL), "enc", "-aes-256-cbc", "-e", "-K", key.hex(), "-iv", iv.hex(), "-nosalt"],
            input=pk8,
        )
        pbkdf2 = seq(der(4, salt), integer(rounds), alg("1.2.840.113549.2.9", null))
        pbes2 = seq(alg("1.2.840.113549.1.5.12", pbkdf2), alg("2.16.840.1.101.3.4.1.42", der(4, iv)))
        shrouded = seq(alg("1.2.840.113549.1.5.13", pbes2), der(4, encrypted))
        attributes = pki.ordered_set(
            seq(oid("1.2.840.113549.1.9.20"), der(0x31, der(0x1e, label.encode("utf-16-be")))),
            seq(oid("1.2.840.113549.1.9.21"), der(0x31, der(4, identifier))),
        )
        cert_bag = seq(oid("1.2.840.113549.1.12.10.1.3"),
                       der(0xa0, seq(oid("1.2.840.113549.1.9.22.1"), der(0xa0, der(4, cert)))),
                       attributes)
        key_bag = seq(oid("1.2.840.113549.1.12.10.1.2"), der(0xa0, shrouded), attributes)
        authsafe = seq(data_content(seq(cert_bag, key_bag)))
        # RFC 7292 Appendix B, diversifier ID 3. Only one digest block
        # is required, so no subsequent I adjustment is needed.
        bmp = password.encode("utf-16-be") + b"\0\0"
        def repeat64(value):
            size = ((len(value) + 63) // 64) * 64
            return (value * ((size + len(value) - 1) // len(value)))[:size]
        mac_key = hashlib.sha256(b"\x03"*64 + repeat64(mac_salt) + repeat64(bmp)).digest()
        for _ in range(1, rounds):
            mac_key = hashlib.sha256(mac_key).digest()
        mac = hmac.digest(mac_key, authsafe, "sha256")
        mac_data = seq(seq(alg("2.16.840.1.101.3.4.2.1", null), der(4, mac)),
                       der(4, mac_salt), integer(rounds))
        return seq(integer(3), data_content(authsafe), mac_data)

    # Dedicated encryption recipient with keyEncipherment. Reuse the original
    # synthetic RSA key and the independent Python certificate signer.
    rsa_key = pki.RsaKey(p, q)
    rsa_name = pki.name("Xenora original RSA encryption")
    validity = seq(der(23, b"240101000000Z"), der(23, b"350101000000Z"))
    extensions = seq(
        pki.extension("2.5.29.19", seq(), True),
        pki.extension("2.5.29.15", bits(b"\xa0", 5), True),
    )
    sig_alg = rsa_key.signature_algorithm()
    tbs = seq(der(0xa0, integer(2)), integer(101), sig_alg, rsa_name, validity,
              rsa_name, rsa_spki, der(0xa3, extensions))
    rsa_cert = seq(tbs, sig_alg, bits(rsa_key.sign(tbs)))
    return {
        VECTORS / "p256.scalar": scalar,
        VECTORS / "p256-public.blob": ec_public,
        VECTORS / "p256-private.blob": ec_private,
        VECTORS / "p256.pk8": ec_pk8,
        VECTORS / "p256.spki": ec_spki,
        VECTORS / "rsa-public.blob": rsa_blob(b"RSA1", b""),
        VECTORS / "rsa-private.blob": rsa_blob(b"RSA2", primes),
        VECTORS / "rsa-full.blob": rsa_blob(b"RSA3", primes + crt),
        VECTORS / "rsa.pk8": rsa_pk8,
        VECTORS / "rsa.spki": rsa_spki,
        FIXTURES / "fixture-p256.der": certificate,
        FIXTURES / "fixture-p256.p12": pfx(ec_pk8, certificate, "Xenora original code signing", b"X"*20),
        FIXTURES / "fixture-rsa.p12": pfx(rsa_pk8, rsa_cert, "Xenora original RSA recipient", b"R"*20),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    for path, data in generate().items():
        if check:
            if not path.is_file() or path.read_bytes() != data:
                sys.exit(f"Fixture mismatch: {path}")
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
    print("13 original CNG/DER/PFX oracle files checked." if check else "13 original CNG/DER/PFX oracle files generated.")


if __name__ == "__main__":
    main()
