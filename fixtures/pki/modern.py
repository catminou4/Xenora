#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent Ed25519 / P-384 / ChaCha20-Poly1305 oracle and fixture writer.

Everything here is a separate Python implementation of the public
specifications (RFC 8032, RFC 6979, RFC 8439, draft-irtf-cfrg-xchacha-03, and
the HKDF labels of RFC 8446 section 7.1).
No Xenora Rust code is called. All keys are public test-only values.

    python3 fixtures/pki/modern.py            rewrite the fixtures
    python3 fixtures/pki/modern.py --check    compare them byte for byte
    python3 fixtures/pki/modern.py --openssl  also verify them with OpenSSL 3
"""
import argparse
import base64
import hashlib
import hmac
import importlib.util
import pathlib
import struct
import subprocess
import sys
import tempfile

PKI = pathlib.Path(__file__).resolve().parent
VECTORS = PKI.parents[1] / "crates/cng/tests/vectors/modern.txt"
SCHEDULE = PKI.parents[1] / "crates/tls/tests/vectors/schedule.txt"
OPENSSL = "/opt/homebrew/opt/openssl@3/bin/openssl"


def base_generator():
    spec = importlib.util.spec_from_file_location("original_pki", PKI / "generate.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


pki = base_generator()

# ---- Ed25519 (RFC 8032 section 5.1) -------------------------------------

FIELD = 2**255 - 19
ORDER = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, -1, FIELD) % FIELD


def ed_add(left, right):
    (x1, y1), (x2, y2) = left, right
    term = D * x1 * x2 * y1 * y2
    x3 = (x1 * y2 + x2 * y1) * pow(1 + term, -1, FIELD)
    y3 = (y1 * y2 + x1 * x2) * pow(1 - term, -1, FIELD)
    return x3 % FIELD, y3 % FIELD


def ed_recover_x(y, sign):
    square = (y * y - 1) * pow(D * y * y + 1, -1, FIELD)
    x = pow(square, (FIELD + 3) // 8, FIELD)
    if (x * x - square) % FIELD:
        x = x * pow(2, (FIELD - 1) // 4, FIELD) % FIELD
    assert (x * x - square) % FIELD == 0
    return FIELD - x if x & 1 != sign else x


BASE_Y = 4 * pow(5, -1, FIELD) % FIELD
BASE = (ed_recover_x(BASE_Y, 0), BASE_Y)


def ed_multiply(scalar, point=BASE):
    result = (0, 1)
    while scalar:
        if scalar & 1:
            result = ed_add(result, point)
        point = ed_add(point, point)
        scalar >>= 1
    return result


def ed_encode(point):
    x, y = point
    return (y | (x & 1) << 255).to_bytes(32, "little")


def ed_expand(seed):
    digest = hashlib.sha512(seed).digest()
    scalar = int.from_bytes(digest[:32], "little")
    scalar &= (1 << 254) - 8
    scalar |= 1 << 254
    return scalar, digest[32:]


def ed_sign(seed, message):
    scalar, prefix = ed_expand(seed)
    public = ed_encode(ed_multiply(scalar))
    nonce = int.from_bytes(hashlib.sha512(prefix + message).digest(), "little") % ORDER
    r = ed_encode(ed_multiply(nonce))
    k = int.from_bytes(hashlib.sha512(r + public + message).digest(), "little")
    return r + ((nonce + k * scalar) % ORDER).to_bytes(32, "little")


class Ed25519Key:
    OID = "1.3.101.112"

    def __init__(self, label):
        self.seed = hashlib.sha256(("Xenora fixture Ed25519 " + label).encode()).digest()

    def public(self):
        return ed_encode(ed_multiply(ed_expand(self.seed)[0]))

    def spki(self):
        return pki.seq(pki.seq(pki.oid(self.OID)), pki.bits(self.public()))

    def signature_algorithm(self):
        return pki.seq(pki.oid(self.OID))

    def sign(self, message):
        return ed_sign(self.seed, message)

    def encoded(self):
        return self.seed

    def pkcs8(self):
        return pki.seq(pki.integer(0), pki.seq(pki.oid(self.OID)),
                       pki.der(4, pki.der(4, self.seed)))


# ---- NIST P-384 ECDSA with RFC 6979 -------------------------------------

P384 = 2**384 - 2**128 - 2**96 + 2**32 - 1
N384 = int("ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf"
           "581a0db248b0a77aecec196accc52973", 16)
G384 = (
    int("aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a38"
        "5502f25dbf55296c3a545e3872760ab7", 16),
    int("3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c0"
        "0a60b1ce1d7e819d7a431d7c90ea0e5f", 16),
)


def w_add(left, right):
    if left is None:
        return right
    if right is None:
        return left
    (x1, y1), (x2, y2) = left, right
    if x1 == x2:
        if (y1 + y2) % P384 == 0:
            return None
        slope = (3 * x1 * x1 - 3) * pow(2 * y1, -1, P384)
    else:
        slope = (y2 - y1) * pow(x2 - x1, -1, P384)
    x3 = (slope * slope - x1 - x2) % P384
    return x3, (slope * (x1 - x3) - y1) % P384


def w_multiply(scalar, point=G384):
    result = None
    while scalar:
        if scalar & 1:
            result = w_add(result, point)
        point = w_add(point, point)
        scalar >>= 1
    return result


class P384Key:
    def __init__(self, label):
        seed = hashlib.sha384(("Xenora fixture P-384 " + label).encode()).digest()
        self.secret = 1 + int.from_bytes(seed, "big") % (N384 - 1)

    def public(self):
        x, y = w_multiply(self.secret)
        return b"\x04" + x.to_bytes(48, "big") + y.to_bytes(48, "big")

    def spki(self):
        parameters = pki.seq(pki.oid("1.2.840.10045.2.1"), pki.oid("1.3.132.0.34"))
        return pki.seq(parameters, pki.bits(self.public()))

    def signature_algorithm(self):
        return pki.algorithm("1.2.840.10045.4.3.3", False)

    def sign(self, message):
        hashed = int.from_bytes(hashlib.sha384(message).digest(), "big")
        v, k = b"\x01" * 48, b"\x00" * 48
        seed = self.secret.to_bytes(48, "big") + (hashed % N384).to_bytes(48, "big")
        for step in (b"\x00", b"\x01"):
            k = hmac.digest(k, v + step + seed, "sha384")
            v = hmac.digest(k, v, "sha384")
        while True:
            v = hmac.digest(k, v, "sha384")
            nonce = int.from_bytes(v, "big")
            if 0 < nonce < N384:
                r = w_multiply(nonce)[0] % N384
                s = (hashed + r * self.secret) * pow(nonce, -1, N384) % N384
                if r and s:
                    return pki.seq(pki.integer(r), pki.integer(s))
            k = hmac.digest(k, v + b"\x00", "sha384")
            v = hmac.digest(k, v, "sha384")

    def encoded(self):
        return self.secret.to_bytes(48, "big")

    def pkcs8(self):
        algorithm = pki.seq(pki.oid("1.2.840.10045.2.1"), pki.oid("1.3.132.0.34"))
        inner = pki.seq(pki.integer(1), pki.der(4, self.encoded()))
        return pki.seq(pki.integer(0), algorithm, pki.der(4, inner))


# ---- ChaCha20-Poly1305 (RFC 8439) ---------------------------------------


def rotate(value, count):
    return ((value << count) | (value >> (32 - count))) & 0xFFFFFFFF


def quarter(state, a, b, c, d):
    for x, y, z, count in ((a, b, d, 16), (c, d, b, 12), (a, b, d, 8), (c, d, b, 7)):
        state[x] = (state[x] + state[y]) & 0xFFFFFFFF
        state[z] = rotate(state[z] ^ state[x], count)


def chacha_rounds(key, tail):
    state = list(struct.unpack("<16I", b"expand 32-byte k" + key + tail))
    mixed = state[:]
    for _ in range(10):
        for indices in ((0, 4, 8, 12), (1, 5, 9, 13), (2, 6, 10, 14), (3, 7, 11, 15),
                        (0, 5, 10, 15), (1, 6, 11, 12), (2, 7, 8, 13), (3, 4, 9, 14)):
            quarter(mixed, *indices)
    return state, mixed


def chacha_block(key, counter, nonce):
    state, mixed = chacha_rounds(key, struct.pack("<I", counter) + nonce)
    return struct.pack("<16I", *((a + b) & 0xFFFFFFFF for a, b in zip(state, mixed)))


def poly1305(key, message):
    r = int.from_bytes(key[:16], "little") & 0x0FFFFFFC0FFFFFFC0FFFFFFC0FFFFFFF
    s = int.from_bytes(key[16:], "little")
    total = 0
    for start in range(0, len(message), 16):
        total = (total + int.from_bytes(message[start:start + 16] + b"\x01", "little")) * r
        total %= 2**130 - 5
    return ((total + s) % 2**128).to_bytes(16, "little")


def seal(key, nonce, aad, plain):
    stream = b"".join(chacha_block(key, i + 1, nonce) for i in range((len(plain) + 63) // 64))
    cipher = bytes(a ^ b for a, b in zip(plain, stream))

    def pad(data):
        return data + bytes(-len(data) % 16)

    mac_data = pad(aad) + pad(cipher) + struct.pack("<QQ", len(aad), len(cipher))
    return cipher + poly1305(chacha_block(key, 0, nonce)[:32], mac_data)


def xseal(key, nonce, aad, plain):
    _, mixed = chacha_rounds(key, nonce[:16])
    subkey = struct.pack("<8I", *mixed[:4], *mixed[12:])
    return seal(subkey, bytes(4) + nonce[16:], aad, plain)


# ---- Fixtures -------------------------------------------------------------


def stream(label, length):
    return hashlib.shake_256(("Xenora oracle " + label).encode()).digest(length)


def certificates():
    files = {}
    names = ("xenora.local", "localhost", "127.0.0.1", "::1")
    for kind, factory, first_serial in (("ed25519", Ed25519Key, 20), ("p384", P384Key, 30)):
        root, server, client = (factory(role) for role in ("root", "server", "client"))
        root_name = f"Xenora test {kind} root"
        files[f"{kind}-root.der"] = pki.certificate(
            root_name, root_name, first_serial, root, root, ca=True, path=0)
        files[f"{kind}-server.der"] = pki.certificate(
            f"Xenora test {kind} server", root_name, first_serial + 1, server, root,
            usage="1", sans=names)
        files[f"{kind}-client.der"] = pki.certificate(
            f"Xenora test {kind} client", root_name, first_serial + 2, client, root, usage="2")
        files[f"{kind}-server.key"] = server.encoded()
        files[f"{kind}-client.key"] = client.encoded()
    return files


def vectors():
    lines = ["# Written by fixtures/pki/modern.py. Values are hexadecimal; '-' is empty."]

    def row(*values):
        lines.append("\t".join(v if isinstance(v, str) else (v.hex() or "-") for v in values))

    for index, length in enumerate((0, 1, 15, 16, 17, 63, 64, 65, 255, 256, 1024, 4097)):
        key = stream(f"aead key {index}", 32)
        nonce = stream(f"aead nonce {index}", 24)
        aad = stream(f"aead aad {index}", index * 3)
        plain = stream(f"aead plain {index}", length)
        row("chacha", key, nonce[:12], aad, plain, seal(key, nonce[:12], aad, plain))
        row("xchacha", key, nonce, aad, plain, xseal(key, nonce, aad, plain))
    for index, length in enumerate((0, 1, 32, 111, 112, 128, 1023)):
        key = Ed25519Key(f"vector {index}")
        message = stream(f"ed25519 message {index}", length)
        row("ed25519", key.seed, key.public(), message, key.sign(message))
    for index, length in enumerate((0, 48, 200)):
        key = P384Key(f"vector {index}")
        message = stream(f"p384 message {index}", length)
        row("p384", key.encoded(), key.public(), message, key.sign(message))
    return "\n".join(lines) + "\n"


# ---- TLS 1.3 labels (RFC 8446 section 7.1) ------------------------------

def expand_label(digest, secret, label, context, length):
    full = b"tls13 " + label
    info = struct.pack(">H", length) + bytes([len(full)]) + full
    info += bytes([len(context)]) + context
    block, output, counter = b"", b"", 1
    while len(output) < length:
        block = hmac.new(secret, block + info + bytes([counter]), digest).digest()
        output += block
        counter += 1
    return output[:length]


def schedule_cases():
    labels = ["derived", "c hs traffic", "s ap traffic", "res master", "traffic upd"]
    for digest, size in (("sha256", 32), ("sha384", 48)):
        for index, label in enumerate(labels):
            secret = stream(f"{digest} secret {index}", size)
            messages = stream(f"{digest} messages {index}", index * 61)
            context = hashlib.new(digest, messages).digest()
            yield ("derive", digest, secret, label, messages,
                   expand_label(digest, secret, label.encode(), context, size))
        for label, length in (("key", 32), ("iv", 12), ("finished", size), ("resumption", 100)):
            secret = stream(f"{digest} {label}", size)
            context = stream(f"{digest} {label} context", 0 if length < 40 else 8)
            yield ("expand", digest, secret, label, context,
                   expand_label(digest, secret, label.encode(), context, length))


def schedule_vectors():
    rows = ["# kind\thash\tsecret\tlabel\tmessages-or-context\toutput"]
    for kind, digest, secret, label, data, output in schedule_cases():
        rows.append("\t".join([kind, digest, secret.hex(), label, data.hex(), output.hex()]))
    return "\n".join(rows) + "\n"


def openssl_schedule():
    """Compare every label derivation with OpenSSL's TLS13-KDF."""
    for kind, digest, secret, label, data, output in schedule_cases():
        context = hashlib.new(digest, data).digest() if kind == "derive" else data
        command = [OPENSSL, "kdf", "-binary", "-keylen", str(len(output)),
                   "-kdfopt", f"digest:{digest.upper()}", "-kdfopt", "mode:EXPAND_ONLY",
                   "-kdfopt", f"hexkey:{secret.hex()}",
                   "-kdfopt", f"hexprefix:{b'tls13 '.hex()}",
                   "-kdfopt", f"hexlabel:{label.encode().hex()}"]
        if context:
            command += ["-kdfopt", f"hexdata:{context.hex()}"]
        actual = subprocess.run(command + ["TLS13-KDF"], check=True,
                                capture_output=True).stdout
        if actual != output:
            sys.exit(f"OpenSSL disagrees on {digest} {label}")


def pem(label, data):
    text = base64.encodebytes(data).decode()
    return f"-----BEGIN {label}-----\n{text}-----END {label}-----\n"


def openssl_verify(files):
    """Ask a second, unrelated implementation to accept the certificates."""
    binary = pathlib.Path(OPENSSL)
    if not binary.exists():
        sys.exit("OpenSSL 3 is required for --openssl")
    with tempfile.TemporaryDirectory() as directory:
        work = pathlib.Path(directory)
        for kind, factory in (("ed25519", Ed25519Key), ("p384", P384Key)):
            for role in ("root", "server", "client"):
                (work / f"{role}.pem").write_text(pem("CERTIFICATE", files[f"{kind}-{role}.der"]))
            for role, purpose in (("server", "sslserver"), ("client", "sslclient")):
                # Without -x509_strict: like the other fixtures, these omit
                # the key identifier extensions that mode requires.
                subprocess.run(
                    [binary, "verify", "-attime", "1796428800",
                     "-purpose", purpose, "-CAfile", work / "root.pem", work / f"{role}.pem"],
                    check=True, stdout=subprocess.DEVNULL)
                (work / "key.der").write_bytes(factory(role).pkcs8())
                derived = subprocess.run(
                    [binary, "pkey", "-inform", "DER", "-in", work / "key.der",
                     "-pubout", "-outform", "DER"],
                    check=True, capture_output=True).stdout
                if derived != factory(role).spki():
                    sys.exit(f"OpenSSL derives a different {kind} {role} public key")
    print("OpenSSL accepted both chains and derived the same public keys")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--openssl", action="store_true")
    arguments = parser.parse_args()
    files = certificates()
    outputs = {PKI / name: data for name, data in files.items()}
    outputs[VECTORS] = vectors().encode()
    outputs[SCHEDULE] = schedule_vectors().encode()
    for path, data in outputs.items():
        if arguments.check:
            if not path.exists() or path.read_bytes() != data:
                sys.exit(f"fixture differs: {path.name}")
        else:
            path.write_bytes(data)
    if arguments.openssl:
        openssl_verify(files)
        openssl_schedule()


if __name__ == "__main__":
    main()
