#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Generate public, synthetic test keys and certificates. Never trust these keys."""
import argparse
import functools
import hashlib
import hmac
import ipaddress
from pathlib import Path
import struct

FIXTURES = Path(__file__).resolve().parent
SHA256 = "2.16.840.1.101.3.4.2.1"
SHA256_RSA = "1.2.840.113549.1.1.11"
SHA256_ECDSA = "1.2.840.10045.4.3.2"
DATA = "1.2.840.113549.1.7.1"
SIGNED_DATA = "1.2.840.113549.1.7.2"
SPC_INDIRECT_DATA = "1.3.6.1.4.1.311.2.1.4"
SPC_PE_IMAGE = "1.3.6.1.4.1.311.2.1.15"

# SEC 2, secp256r1 (also NIST P-256).
P = 0xFFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFF
N = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
G = (
    0x6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296,
    0x4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5,
)


def digest(data):
    return hashlib.sha256(data).digest()


def der(tag, value):
    length = len(value)
    if length < 128:
        return bytes([tag, length]) + value
    encoded = length.to_bytes((length.bit_length() + 7) // 8, "big")
    return bytes([tag, 0x80 | len(encoded)]) + encoded + value


def seq(*items):
    return der(0x30, b"".join(items))


def ordered_set(*items):
    return der(0x31, b"".join(sorted(items)))


def integer(value):
    raw = value.to_bytes(max(1, (value.bit_length() + 7) // 8), "big")
    if raw[0] & 128:
        raw = b"\0" + raw
    return der(2, raw)


def oid(text):
    values = [int(arc) for arc in text.split(".")]
    values = [40 * values[0] + values[1]] + values[2:]
    output = bytearray()
    for value in values:
        encoded = [value & 127]
        value >>= 7
        while value:
            encoded.append(128 | (value & 127))
            value >>= 7
        output.extend(reversed(encoded))
    return der(6, bytes(output))


NULL = der(5, b"")


def algorithm(name, with_null=True):
    return seq(oid(name), *([NULL] if with_null else []))


def name(cn):
    return seq(ordered_set(seq(oid("2.5.4.3"), der(12, cn.encode()))))


def bits(value, unused=0):
    return der(3, bytes([unused]) + value)


def extension(identifier, content, critical=False):
    return seq(oid(identifier), *([der(1, b"\xff")] if critical else []), der(4, content))


def point_add(left, right):
    if left is None:
        return right
    if right is None:
        return left
    x1, y1 = left
    x2, y2 = right
    if x1 == x2:
        if (y1 + y2) % P == 0:
            return None
        slope = (3 * x1 * x1 - 3) * pow(2 * y1, -1, P)
    else:
        slope = (y2 - y1) * pow((x2 - x1) % P, -1, P)
    slope %= P
    x3 = (slope * slope - x1 - x2) % P
    y3 = (slope * (x1 - x3) - y1) % P
    return x3, y3


def point_mul(scalar):
    result = None
    current = G
    while scalar:
        if scalar & 1:
            result = point_add(result, current)
        current = point_add(current, current)
        scalar >>= 1
    return result


def u256(value):
    return value.to_bytes(32, "big")


class EcKey:
    def __init__(self, label):
        self.secret = 1 + int.from_bytes(digest(("Xenora fixture key " + label).encode()), "big") % (N - 1)

    def spki(self):
        x, y = point_mul(self.secret)
        public = b"\x04" + u256(x) + u256(y)
        return seq(seq(oid("1.2.840.10045.2.1"), oid("1.2.840.10045.3.1.7")), bits(public))

    def signature_algorithm(self):
        return algorithm(SHA256_ECDSA, False)

    def sign(self, message):
        # RFC 6979 deterministic nonce generation.
        hashed = int.from_bytes(digest(message), "big")
        v = b"\x01" * 32
        k = b"\x00" * 32
        seed = u256(self.secret) + u256(hashed % N)
        k = hmac.digest(k, v + b"\x00" + seed, "sha256")
        v = hmac.digest(k, v, "sha256")
        k = hmac.digest(k, v + b"\x01" + seed, "sha256")
        v = hmac.digest(k, v, "sha256")
        while True:
            v = hmac.digest(k, v, "sha256")
            nonce = int.from_bytes(v, "big")
            if 0 < nonce < N:
                r = point_mul(nonce)[0] % N
                s = ((hashed + r * self.secret) * pow(nonce, -1, N)) % N
                if r and s:
                    return seq(integer(r), integer(s))
            k = hmac.digest(k, v + b"\x00", "sha256")
            v = hmac.digest(k, v, "sha256")

    def encoded(self):
        return u256(self.secret)


# Independent, deterministic RSA test prime construction. Miller-Rabin bases
# are derived from SHA-256, and all material is public and test-only.
def probable_prime(n):
    for p in (3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71, 73, 79, 83, 89, 97):
        if n % p == 0:
            return False
    d = n - 1
    s = 0
    while d % 2 == 0:
        d //= 2
        s += 1
    for i in range(32):
        a = 2 + int.from_bytes(hashlib.shake_256(n.to_bytes(128, "big") + bytes([i])).digest(128), "big") % (n - 3)
        x = pow(a, d, n)
        if x in (1, n - 1):
            continue
        for _ in range(s - 1):
            x = x * x % n
            if x == n - 1:
                break
        else:
            return False
    return True


def prime(label):
    seed = ("Xenora fixture prime " + label).encode()
    candidate = int.from_bytes(hashlib.shake_256(seed).digest(128), "big") | (3 << 1022) | 1
    while not probable_prime(candidate) or (candidate - 1) % 65537 == 0:
        candidate += 2
    return candidate


class RsaKey:
    def __init__(self, p, q):
        self.p = p
        self.q = q
        self.modulus = p * q
        self.e = 65537
        self.d = pow(self.e, -1, (p - 1) * (q - 1))

    def signature_algorithm(self):
        return algorithm(SHA256_RSA)

    def spki(self):
        public = seq(integer(self.modulus), integer(self.e))
        return seq(algorithm("1.2.840.113549.1.1.1"), bits(public))

    def sign(self, message):
        encoded = seq(algorithm(SHA256), der(4, digest(message)))
        encoded = b"\x00\x01" + b"\xff" * (256 - 3 - len(encoded)) + b"\x00" + encoded
        return pow(int.from_bytes(encoded, "big"), self.d, self.modulus).to_bytes(256, "big")

    def encoded(self):
        p, q, d = self.p, self.q, self.d
        return seq(*(integer(value) for value in (
            0, self.modulus, self.e, d, p, q, d % (p - 1), d % (q - 1), pow(q, -1, p)
        )))


@functools.lru_cache(maxsize=None)
def rsa_key(label):
    return RsaKey(prime(label + " p"), prime(label + " q"))


def certificate(subject, issuer, serial, key, issuer_key, ca=False, path=None, usage=None,
                sans=(), expired=False):
    if ca:
        constraints = seq(der(1, b"\xff"), *([] if path is None else [integer(path)]))
        key_usage = bits(b"\x06", 1)  # keyCertSign, cRLSign
    else:
        constraints = seq()
        key_usage = bits(b"\x80", 7)  # digitalSignature
    extensions = [
        extension("2.5.29.19", constraints, True),
        extension("2.5.29.15", key_usage, True),
    ]
    if usage:
        extensions.append(extension("2.5.29.37", seq(oid("1.3.6.1.5.5.7.3." + usage))))
    if sans:
        general_names = []
        for san in sans:
            try:
                address = ipaddress.ip_address(san)
            except ValueError:
                general_names.append(der(0x82, san.encode()))
            else:
                general_names.append(der(0x87, address.packed))
        extensions.append(extension("2.5.29.17", seq(*general_names)))
    validity = seq(der(23, b"200101000000Z" if expired else b"240101000000Z"),
                   der(23, b"210101000000Z" if expired else b"350101000000Z"))
    alg = issuer_key.signature_algorithm()
    tbs = seq(der(0xa0, integer(2)), integer(serial), alg, name(issuer), validity,
              name(subject), key.spki(), der(0xa3, seq(*extensions)))
    return seq(tbs, alg, bits(issuer_key.sign(tbs)))


def signer_data(content_oid, content, signed_bytes, signer_cert, intermediate, key):
    attrs = sorted([
        seq(oid("1.2.840.113549.1.9.3"), ordered_set(oid(content_oid))),
        seq(oid("1.2.840.113549.1.9.4"), ordered_set(der(4, digest(signed_bytes)))),
    ])
    signature = key.sign(ordered_set(*attrs))
    signer = seq(integer(1), seq(name("Xenora test intermediate"), integer(5)),
                 algorithm(SHA256), der(0xa0, b"".join(attrs)),
                 key.signature_algorithm(), der(4, signature))
    content_info = seq(oid(content_oid), *([] if content is None else [der(0xa0, content)]))
    signed = seq(integer(1), ordered_set(algorithm(SHA256)), content_info,
                 der(0xa0, b"".join(sorted([signer_cert, intermediate]))),
                 ordered_set(signer))
    return seq(oid(SIGNED_DATA), der(0xa0, signed))


@functools.lru_cache(maxsize=1)
def fixture_material():
    root = rsa_key("root")
    intermediate = EcKey("intermediate")
    server = EcKey("server")
    server_rsa = rsa_key("server")
    code = EcKey("code-signing")
    bad_ca = EcKey("bad-ca")
    untrusted = EcKey("untrusted-root")
    root_name = "Xenora test root"
    intermediate_name = "Xenora test intermediate"
    server_name = "Xenora test TLS server"
    code_name = "Xenora test code signing"
    bad_ca_name = "Xenora test invalid CA"
    untrusted_name = "Xenora test untrusted root"
    names = ("xenora.local", "localhost", "*.example.local", "127.0.0.1", "::1")
    files = {
        "root.der": certificate(root_name, root_name, 1, root, root, ca=True, path=1),
        "intermediate.der": certificate(intermediate_name, root_name, 2, intermediate, root, ca=True, path=0),
        "server.der": certificate(server_name, intermediate_name, 3, server, intermediate, usage="1", sans=names),
        "server-p256.key": server.encoded(),
        "server-rsa.der": certificate("Xenora test RSA server", intermediate_name, 4, server_rsa, intermediate, usage="1", sans=names),
        "server-rsa.key": server_rsa.encoded(),
        "code-signing.der": certificate(code_name, intermediate_name, 5, code, intermediate, usage="3"),
        "expired.der": certificate(server_name, intermediate_name, 6, server, intermediate, usage="1", sans=names, expired=True),
        "wrong-san.der": certificate(server_name, intermediate_name, 7, server, intermediate, usage="1", sans=("wrong.local",)),
        "bad-ca.der": certificate(bad_ca_name, root_name, 8, bad_ca, root),
        "bad-ca-leaf.der": certificate(server_name, bad_ca_name, 9, server, bad_ca, usage="1", sans=names),
        "untrusted-root.der": certificate(untrusted_name, untrusted_name, 10, untrusted, untrusted, ca=True, path=0),
        "untrusted-leaf.der": certificate(server_name, untrusted_name, 11, server, untrusted, usage="1", sans=names),
    }
    message = b"Xenora synthetic signed message\n"
    for filename, content in (("encapsulated.p7", der(4, message)), ("detached.p7", None)):
        files[filename] = signer_data(DATA, content, message, files["code-signing.der"], files["intermediate.der"], code)
    files["message.bin"] = message
    return files, code


def generate(check):
    for filename, data in fixture_material()[0].items():
        path = FIXTURES / filename
        if check:
            if not path.exists() or path.read_bytes() != data:
                raise SystemExit(f"fixture differs: {filename}")
        else:
            path.write_bytes(data)


def pe_layout(data):
    def u16(offset):
        return struct.unpack_from("<H", data, offset)[0]

    def u32(offset):
        return struct.unpack_from("<I", data, offset)[0]

    if data[:2] != b"MZ":
        raise ValueError("missing DOS signature")
    coff = u32(0x3c) + 4
    if data[coff - 4:coff] != b"PE\0\0":
        raise ValueError("missing PE signature")
    optional = coff + 20
    sections = optional + u16(coff + 16)
    header_len = u32(optional + 60)
    security = optional + 144
    checksum = optional + 64
    if u16(optional) != 0x20b or security + 8 > sections or u32(optional + 108) < 5:
        raise ValueError("expected PE32+ with security directory")
    if not sections + 40 * u16(coff + 2) <= header_len <= len(data):
        raise ValueError("invalid section table")
    if u32(security) or u32(security + 4):
        raise ValueError("expected unsigned PE")
    raw = []
    for index in range(u16(coff + 2)):
        section = sections + 40 * index
        size = u32(section + 16)
        pointer = u32(section + 20)
        if size:
            raw.append((pointer, size))
    raw.sort()
    end = header_len
    for pointer, size in raw:
        if pointer != end or size > len(data) - pointer:
            raise ValueError("unsupported non-contiguous or invalid sections")
        end += size
    return checksum, security, header_len, raw, end


def sign_pe(source, output):
    source = source.read_bytes()
    padded = source + b"\0" * (-len(source) % 8)
    checksum, security, header_len, sections, end = pe_layout(padded)
    hashed = hashlib.sha256()
    hashed.update(padded[:checksum])
    hashed.update(padded[checksum + 4:security])
    hashed.update(padded[security + 8:header_len])
    for pointer, size in sections:
        hashed.update(padded[pointer:pointer + size])
    hashed.update(padded[end:])
    indirect_body = seq(oid(SPC_PE_IMAGE)) + seq(algorithm(SHA256), der(4, hashed.digest()))
    files, key = fixture_material()
    signed = signer_data(SPC_INDIRECT_DATA, der(0x30, indirect_body), indirect_body,
                         files["code-signing.der"], files["intermediate.der"], key)
    entry = struct.pack("<IHH", 8 + len(signed), 0x0200, 2) + signed
    entry += b"\0" * (-len(entry) % 8)
    result = bytearray(padded)
    struct.pack_into("<II", result, security, len(result), len(entry))
    result.extend(entry)
    output.write_bytes(result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--sign", nargs=2, type=Path, metavar=("INPUT_PE", "OUTPUT_PE"))
    args = parser.parse_args()
    if args.sign:
        if args.check:
            parser.error("--sign and --check are mutually exclusive")
        if args.sign[0].resolve() == args.sign[1].resolve():
            parser.error("signing requires distinct input and output paths")
        sign_pe(*args.sign)
    else:
        generate(args.check)


if __name__ == "__main__":
    main()
