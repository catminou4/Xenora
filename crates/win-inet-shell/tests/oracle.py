#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent oracle for xenora-win-inet-shell.

This file is written from RFC 3986, RFC 6265 and [MS-SHLLINK] only. It shares
no code with the Rust crate. The Rust test runs it and compares both answers,
and it parses records the Rust writer produced, so a faulty assumption in one
implementation cannot silently define both values.

Usage:
    oracle.py                 print URL, cookie, MIME and LNK expectations
    oracle.py lnk-build       print one complete LNK record as hex
    oracle.py lnk-parse HEX   parse a LNK record and print FIELD lines
"""

import base64
import binascii
import struct
import sys

MIME_OCTET = "application/octet-stream"
MIME_TEXT = "text/plain"


def b64(text):
    return base64.b64encode(text.encode("utf-8")).decode("ascii")


def hx(data):
    return binascii.hexlify(data).decode("ascii")


# ---------------------------------------------------------------- RFC 3986

def remove_dot_segments(path):
    inp = path
    out = ""
    while inp:
        if inp.startswith("../"):
            inp = inp[3:]
        elif inp.startswith("./"):
            inp = inp[2:]
        elif inp.startswith("/./"):
            inp = "/" + inp[3:]
        elif inp == "/.":
            inp = "/"
        elif inp.startswith("/../"):
            inp = "/" + inp[4:]
            out = out[: out.rfind("/")] if "/" in out else ""
        elif inp == "/..":
            inp = "/"
            out = out[: out.rfind("/")] if "/" in out else ""
        elif inp in (".", ".."):
            inp = ""
        else:
            start = 1 if inp.startswith("/") else 0
            slash = inp.find("/", start)
            if slash < 0:
                out += inp
                inp = ""
            else:
                out += inp[:slash]
                inp = inp[slash:]
    return out


def normalize_percent(text):
    out = []
    i = 0
    while i < len(text):
        ch = text[i]
        if ch == "%":
            pair = text[i + 1 : i + 3]
            if len(pair) != 2:
                raise ValueError("bad escape")
            value = int(pair, 16)
            decoded = chr(value)
            if decoded.isalnum() or decoded in "-._~":
                out.append(decoded)
            else:
                out.append("%" + pair.upper())
            i += 3
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def split_url(text):
    fragment = None
    if "#" in text:
        text, fragment = text.split("#", 1)
    query = None
    if "?" in text:
        text, query = text.split("?", 1)
    scheme = None
    rest = text
    if ":" in text:
        head, tail = text.split(":", 1)
        if head and (head[0].isalpha()) and all(c.isalnum() or c in "+-." for c in head):
            scheme = head.lower()
            rest = tail
    authority = None
    path = rest
    if rest.startswith("//"):
        rest = rest[2:]
        if "/" in rest:
            authority, path = rest.split("/", 1)
            path = "/" + path
        else:
            authority, path = rest, ""
    return scheme, authority, path, query, fragment


def canonical(text):
    scheme, authority, path, query, fragment = split_url(text)
    if scheme is None:
        raise ValueError("relative")
    out = scheme + ":"
    if authority is not None:
        userinfo = None
        hostport = authority
        if "@" in authority:
            userinfo, hostport = authority.rsplit("@", 1)
        host = hostport
        port = None
        if hostport.startswith("["):
            close = hostport.index("]")
            host = hostport[: close + 1]
            suffix = hostport[close + 1 :]
            if suffix:
                port = suffix[1:]
        elif ":" in hostport:
            host, port = hostport.rsplit(":", 1)
        if authority == "" and scheme == "file":
            out += "//"
        else:
            out += "//"
            if userinfo is not None:
                out += normalize_percent(userinfo) + "@"
            out += host.lower()
            default = {"http": 80, "https": 443, "ftp": 21}.get(scheme, 0)
            if port is not None and port != "" and int(port) != default:
                out += ":" + str(int(port))
    path = remove_dot_segments(normalize_percent(path))
    if authority is not None and path == "":
        path = "/"
    out += path
    if query is not None:
        out += "?" + normalize_percent(query)
    if fragment is not None:
        out += "#" + normalize_percent(fragment)
    return out


def resolve(base, reference):
    b_scheme, b_auth, b_path, b_query, _ = split_url(base)
    r_scheme, r_auth, r_path, r_query, r_frag = split_url(reference)
    if r_scheme is not None:
        scheme, authority, path, query = r_scheme, r_auth, remove_dot_segments(r_path), r_query
    else:
        scheme = b_scheme
        if r_auth is not None:
            authority, path, query = r_auth, remove_dot_segments(r_path), r_query
        else:
            authority = b_auth
            if r_path == "":
                path = b_path
                query = r_query if r_query is not None else b_query
            elif r_path.startswith("/"):
                path = remove_dot_segments(r_path)
                query = r_query
            else:
                if b_auth is not None and b_path == "":
                    merged = "/" + r_path
                elif "/" in b_path:
                    merged = b_path[: b_path.rfind("/") + 1] + r_path
                else:
                    merged = r_path
                path, query = remove_dot_segments(merged), r_query
    text = scheme + ":"
    if authority is not None:
        text += "//" + authority
    text += path
    if query is not None:
        text += "?" + query
    if r_frag is not None:
        text += "#" + r_frag
    return canonical(text)


URL_CASES = [
    "http://example.com",
    "HTTP://Example.COM:80/a/./b/../c",
    "https://user:pw@example.com:443/%7e?q=%41#F",
    "http://[::1]:8080/x",
    "ftp://ftp.example.com/pub/file.txt",
    "file:///C:/temp/a.txt",
    "http://example.com/a%2fb",
    "http://example.com:81/",
]

RESOLVE_CASES = [
    ("http://a/b/c/d;p?q", "g"),
    ("http://a/b/c/d;p?q", "../g"),
    ("http://a/b/c/d;p?q", "//g/x"),
    ("http://a/b/c/d;p?q", "?y"),
    ("http://a/b/c/d;p?q", "#s"),
    ("https://example.com/dir/page", "image.png"),
    ("https://example.com/dir/page", "/root"),
]

# --------------------------------------------------------------- RFC 6265

MONTHS = {
    "jan": 1, "feb": 2, "mar": 3, "apr": 4, "may": 5, "jun": 6,
    "jul": 7, "aug": 8, "sep": 9, "oct": 10, "nov": 11, "dec": 12,
}


def days_from_civil(year, month, day):
    year -= month <= 2
    era = (year if year >= 0 else year - 399) // 400
    yoe = year - era * 400
    doy = (153 * (month + (-3 if month > 2 else 9)) + 2) // 5 + day - 1
    doe = yoe * 365 + yoe // 4 - yoe // 100 + doy
    return era * 146097 + doe - 719468


def cookie_date(text):
    tokens = text.replace(",", " ").split()
    try:
        if len(tokens) == 6 and tokens[5].upper() == "GMT":
            day, month, year, clock = tokens[1], tokens[2], tokens[3], tokens[4]
        elif len(tokens) == 4 and tokens[3].upper() == "GMT":
            day, month, year = tokens[1].split("-")
            clock = tokens[2]
        elif len(tokens) == 5:
            month, day, clock, year = tokens[1], tokens[2], tokens[3], tokens[4]
        else:
            return None
        month = MONTHS[month.lower()]
        year = int(year)
        if len(tokens[3] if len(tokens) == 4 else "") == 2:
            pass
        if year < 100:
            year += 2000 if year < 70 else 1900
        day = int(day)
        hour, minute, second = (int(part) for part in clock.split(":"))
        if not (1 <= day <= 31 and 0 <= hour < 24 and 0 <= minute < 60 and 0 <= second < 60):
            return None
        return days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second
    except (ValueError, KeyError, IndexError):
        return None


def split_path(url):
    return split_url(url)[2] or "/"


def default_path(path):
    if not path.startswith("/"):
        return "/"
    at = path.rfind("/")
    return "/" if at <= 0 else path[:at]


def domain_match(host, domain):
    host = host.lower()
    domain = domain.lower()
    return host == domain or (
        host.endswith("." + domain) and host.count(".") >= 1
    )


def path_match(request, cookie):
    return request == cookie or (
        request.startswith(cookie)
        and (cookie.endswith("/") or request[len(cookie):].startswith("/"))
    )


class Jar:
    def __init__(self):
        self.cookies = []
        self.seq = 0

    def set(self, request, header, now):
        parts = header.split(";")
        if "=" not in parts[0]:
            return
        name, value = (part.strip() for part in parts[0].split("=", 1))
        if not name:
            return
        host = split_url(request)[1].split(":")[0].lower()
        domain = None
        exp = None
        max_age = None
        path = None
        secure = False
        for attribute in parts[1:]:
            key, _, raw = attribute.strip().partition("=")
            key = key.lower()
            if key == "domain":
                domain = raw.strip().lstrip(".").lower()
            elif key == "expires":
                exp = cookie_date(raw.strip())
            elif key == "max-age":
                try:
                    max_age = int(raw.strip())
                except ValueError:
                    max_age = None
            elif key == "path" and raw.strip().startswith("/"):
                path = raw.strip()
            elif key == "secure":
                secure = True
        host_only = domain is None
        if domain is None:
            domain = host
        if domain.count(".") < 1 or domain in ("co.uk", "com.au"):
            return
        if not domain_match(host, domain):
            return
        path = path or default_path(split_path(request))
        deadline = None
        if max_age is not None:
            deadline = now + max_age
        elif exp is not None:
            deadline = exp
        existing = next(
            (c for c in self.cookies if c["name"] == name and c["domain"] == domain and c["path"] == path),
            None,
        )
        if deadline is not None and deadline <= now:
            if existing:
                self.cookies.remove(existing)
            return
        record = {
            "name": name, "value": value, "domain": domain, "path": path,
            "deadline": deadline, "secure": secure, "host_only": host_only,
            "creation": existing["creation"] if existing else self.seq,
        }
        if existing is None:
            self.seq += 1
        else:
            self.cookies.remove(existing)
        self.cookies.append(record)

    def header(self, request, now):
        _, authority, path, _, _ = split_url(request)
        host = authority.split(":")[0].lower()
        secure = request.lower().startswith("https:")
        chosen = [
            c for c in self.cookies
            if (c["deadline"] is None or c["deadline"] > now)
            and (host == c["domain"] if c["host_only"] else domain_match(host, c["domain"]))
            and path_match(path or "/", c["path"])
            and (not c["secure"] or secure)
        ]
        chosen.sort(key=lambda c: (-len(c["path"]), c["creation"]))
        return "; ".join(c["name"] + "=" + c["value"] for c in chosen)


COOKIE_CASES = [
    ("hostonly", [
        ("http://www.example.com/dir/page", "a=1; Path=/"),
        ("http://www.example.com/dir/page", "b=2; Domain=example.com; Path=/"),
        ("http://api.example.com/x", None),
    ]),
    ("ordering", [
        ("http://example.com/a/b", "deep=1; Path=/a/b"),
        ("http://example.com/a/b", "root=1; Path=/"),
        ("http://example.com/a/b", "mid=1; Path=/a"),
        ("http://example.com/a/b", None),
    ]),
    ("maxage", [
        ("http://example.com/", "k=v; Expires=Wed, 09 Jun 2100 10:18:14 GMT; Max-Age=60"),
        ("http://example.com/", None),
        ("http://example.com/", "k=gone; Max-Age=0"),
        ("http://example.com/", None),
    ]),
    ("secure", [
        ("http://example.com/", "s=1; Secure; Path=/"),
        ("http://example.com/", None),
        ("https://example.com/", None),
    ]),
]

# --------------------------------------------------------------- MIME

MIME_CASES = [
    (b"\x89PNG\r\n\x1a\nrest", "", "image/png"),
    (b"\xff\xd8\xff\xe0", "", "image/jpeg"),
    (b"GIF89a\x01", "", "image/gif"),
    (b"PK\x03\x04\x14", "", "application/zip"),
    (b"%PDF-1.7", "", "application/pdf"),
    (b"MZ\x90\x00", "", "application/x-msdownload"),
    (b"RIFF\x00\x00\x00\x00WAVEfmt ", "", "audio/wav"),
    (b"BM" + b"\x00" * 12, "", "image/bmp"),
    (b"  <!DOCTYPE html><p>x", "", "text/html"),
    (b"<?xml version=\"1.0\"?>", "", "text/xml"),
    (b' {"a":1} ', "", "application/json"),
    (b"plain words\n", "", "text/plain"),
    (b"\x01\x02\x03\xff", "", MIME_OCTET),
    (b"\x01\x02\x03\xff", "text/html", "text/html"),
]

# --------------------------------------------------------------- [MS-SHLLINK]

LINK_CLSID = bytes.fromhex("0114020000000000c000000000000046")
HEADER_SIZE = 0x4C

HAS_IDLIST = 0x1
HAS_LINKINFO = 0x2
HAS_NAME = 0x4
HAS_PATH = 0x8
HAS_WORKDIR = 0x10
HAS_ARGS = 0x20
HAS_ICON = 0x40
IS_UNICODE = 0x80


def u16(value):
    return struct.pack("<H", value)


def u32(value):
    return struct.pack("<I", value)


def utf16z(text):
    return text.encode("utf-16-le") + b"\x00\x00"


def string_data(text):
    units = text.encode("utf-16-le") + b"\x00\x00"
    return u16(len(units) // 2) + units


def build_lnk():
    flags = HAS_IDLIST | HAS_LINKINFO | HAS_NAME | HAS_PATH | HAS_WORKDIR | HAS_ARGS | HAS_ICON | IS_UNICODE
    header = (
        u32(HEADER_SIZE)
        + LINK_CLSID
        + u32(flags)
        + u32(0x20)
        + struct.pack("<Q", 0)
        + struct.pack("<Q", 0)
        + struct.pack("<Q", 0)
        + u32(1234)
        + struct.pack("<i", 0)
        + u32(1)
        + u16(0)
        + u16(0)
        + u32(0)
        + u32(0)
    )
    assert len(header) == 76
    idlist = bytes.fromhex("040001020000")
    target = "C:\\Oracle\\guest.exe"
    suffix = ""
    volume = u32(0) + u32(3) + u32(0xDEADBEEF) + u32(0x10) + b"Oracle\x00"
    volume = u32(len(volume)) + volume[4:]
    local_ansi = target.encode("ascii") + b"\x00"
    local_wide = utf16z(target)
    suffix_ansi = suffix.encode("ascii") + b"\x00"
    suffix_wide = utf16z(suffix)
    body = volume + local_ansi + local_wide + suffix_ansi + suffix_wide
    linkinfo = u32(0x24 + len(body)) + u32(0x24) + u32(1)
    linkinfo += u32(0x24)
    linkinfo += u32(0x24 + len(volume))
    linkinfo += u32(0)
    linkinfo += u32(0x24 + len(volume) + len(local_ansi) + len(local_wide))
    linkinfo += u32(0x24 + len(volume) + len(local_ansi))
    linkinfo += u32(0x24 + len(volume) + len(local_ansi) + len(local_wide) + len(suffix_ansi))
    linkinfo += body
    strings = (
        string_data("Oracle link")
        + string_data(".\\guest.exe")
        + string_data("C:\\Oracle")
        + string_data("--oracle")
        + string_data("C:\\Oracle\\guest.exe,1")
    )
    env = b"%TEMP%\\guest.exe".ljust(260, b"\x00")
    env += "%TEMP%\\guest.exe".encode("utf-16-le").ljust(520, b"\x00")
    env_block = u32(8 + len(env)) + u32(0xA0000001) + env
    console = (
        u32(0xCC)
        + u32(0xA0000002)
        + u16(7) + u16(0x0F)
        + struct.pack("<6h", 120, 9001, 120, 30, 0, 0)
        + u32(0) + u32(0)
        + u32(16) + u32(0x36) + u32(400)
        + b"Lucida Console".ljust(64, b"\x00")
        + u32(25) + u32(0) + u32(1) + u32(1) + u32(1) + u32(50) + u32(4) + u32(0)
        + b"".join(u32(value) for value in range(16))
    )
    known = u32(0x1C) + u32(0xA000000B) + bytes.fromhex("b76f8df34b4bd111941200aa00342f42") + u32(42)
    prop = u32(8 + 4) + u32(0xA0000009) + b"\x5A\x00\x00\x00"
    extra = env_block + console + known + prop + u32(0)
    return header + u16(len(idlist)) + idlist + linkinfo + strings + extra


def parse_lnk(data):
    fields = {}
    if len(data) < 76 or data[0:4] != struct.pack("<I", 0x4C) or data[4:20] != LINK_CLSID:
        raise ValueError("bad header")
    flags = struct.unpack_from("<I", data, 20)[0]
    at = 76
    if flags & HAS_IDLIST:
        size = struct.unpack_from("<H", data, at)[0]
        at += 2 + size
    if flags & HAS_LINKINFO and not flags & 0x100:
        size = struct.unpack_from("<I", data, at)[0]
        record = data[at : at + size]
        header_size = struct.unpack_from("<I", record, 4)[0]
        link_flags = struct.unpack_from("<I", record, 8)[0]
        local = struct.unpack_from("<I", record, 16)[0]
        suffix = struct.unpack_from("<I", record, 24)[0]
        local_u = struct.unpack_from("<I", record, 28)[0] if header_size >= 0x24 else 0
        suffix_u = struct.unpack_from("<I", record, 32)[0] if header_size >= 0x24 else 0
        if link_flags & 1 and local:
            if local_u:
                end = record.index(b"\x00\x00", local_u)
                while (end - local_u) % 2:
                    end = record.index(b"\x00\x00", end + 1)
                fields["target"] = record[local_u:end].decode("utf-16-le") if (end - local_u) % 2 == 0 else ""
            else:
                fields["target"] = record[local:record.index(b"\x00", local)].decode("ascii")
        if suffix:
            if suffix_u:
                end = record.index(b"\x00\x00", suffix_u)
                if (end - suffix_u) % 2 == 0:
                    fields["suffix"] = record[suffix_u:end].decode("utf-16-le")
            else:
                fields["suffix"] = record[suffix:record.index(b"\x00", suffix)].decode("ascii")
        at += size
    for name, bit in (
        ("name", HAS_NAME), ("relative", HAS_PATH), ("workdir", HAS_WORKDIR),
        ("arguments", HAS_ARGS), ("icon", HAS_ICON),
    ):
        if flags & bit:
            count = struct.unpack_from("<H", data, at)[0]
            fields[name] = data[at + 2 : at + 2 + (count - 1) * 2].decode("utf-16-le")
            at += 2 + count * 2
    blocks = 0
    while at + 4 <= len(data):
        size = struct.unpack_from("<I", data, at)[0]
        if size == 0:
            at += 4
            break
        if size < 8 or at + size > len(data):
            raise ValueError("bad block")
        signature = struct.unpack_from("<I", data, at + 4)[0]
        body = data[at + 8 : at + size]
        blocks += 1
        if signature == 0xA0000001:
            fields["env"] = body[260:].decode("utf-16-le").split("\x00")[0]
        elif signature == 0xA0000002:
            fields["console_face"] = body[36:100].split(b"\x00")[0].decode("ascii")
        elif signature == 0xA000000B:
            fields["known_folder"] = struct.unpack_from("<I", body, 16)[0]
        at += size
    fields["blocks"] = blocks
    return fields


def emit_model():
    lines = []
    for text in URL_CASES:
        lines.append("URL\t%s\t%s" % (hx(text.encode()), hx(canonical(text).encode())))
    for base, reference in RESOLVE_CASES:
        lines.append(
            "RESOLVE\t%s\t%s\t%s"
            % (hx(base.encode()), hx(reference.encode()), hx(resolve(base, reference).encode()))
        )
    for name, steps in COOKIE_CASES:
        now = 1700000000
        jar = Jar()
        lines.append("COOKIECASE\t%s" % name)
        for url, header in steps:
            if header is not None:
                jar.set(url, header, now)
                lines.append("COOKIESET\t%s\t%s" % (hx(url.encode()), hx(header.encode())))
            else:
                lines.append("COOKIEEXPECT\t%s\t%s" % (hx(url.encode()), hx(jar.header(url, now).encode())))
        lines.append("COOKIEEND")
    for data, proposed, expected in MIME_CASES:
        lines.append("MIME\t%s\t%s\t%s" % (hx(data), hx(proposed.encode()), hx(expected.encode())))
    return "\n".join(lines) + "\n"


def main():
    if len(sys.argv) == 1:
        sys.stdout.write(emit_model())
        return 0
    if sys.argv[1] == "lnk-build":
        sys.stdout.write(hx(build_lnk()) + "\n")
        return 0
    if sys.argv[1] == "lnk-parse" and len(sys.argv) == 3:
        fields = parse_lnk(bytes.fromhex(sys.argv[2]))
        for name, value in fields.items():
            if isinstance(value, int):
                print("FIELD\t%s\t%d" % (name, value))
            else:
                print("FIELD\t%s\t%s" % (name, b64(value)))
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
