#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent read-only MS-CFB oracle used by xenora-cfb tests."""
import functools
import hashlib
import json
import struct
import sys

FREE = 0xFFFFFFFF
END = 0xFFFFFFFE
NOSTREAM = 0xFFFFFFFF


def u16(b, o): return struct.unpack_from('<H', b, o)[0]
def u32(b, o): return struct.unpack_from('<I', b, o)[0]
def u64(b, o): return struct.unpack_from('<Q', b, o)[0]


class Cfb:
    def __init__(self, data):
        self.data = data
        if len(data) < 512 or data[:8] != bytes.fromhex('d0cf11e0a1b11ae1'):
            raise ValueError('signature')
        if u16(data, 28) != 0xFFFE:
            raise ValueError('byte order')
        major = u16(data, 26)
        self.sector_size = 1 << u16(data, 30)
        self.mini_size = 1 << u16(data, 32)
        if self.mini_size != 64 or self.sector_size not in (512, 4096):
            raise ValueError('sector sizes')
        self.major = major
        self.fat_count = u32(data, 44)
        self.dir_start = u32(data, 48)
        self.mini_cutoff = u32(data, 56)
        self.minifat_start = u32(data, 60)
        self.minifat_count = u32(data, 64)
        self.difat_start = u32(data, 68)
        self.difat_count = u32(data, 72)
        self.physical = len(data) // self.sector_size - 1
        self.difat = self.read_difat()
        self.fat = []
        for sid in self.difat[:self.fat_count]:
            sec = self.sector(sid)
            self.fat.extend(struct.unpack('<%dI' % (self.sector_size // 4), sec))
        self.minifat_bytes = self.chain(self.minifat_start) if self.minifat_count else b''
        self.minifat = list(struct.unpack('<%dI' % (len(self.minifat_bytes) // 4), self.minifat_bytes)) if self.minifat_bytes else []
        self.entries = self.read_directory()
        root = self.entries[0]
        self.mini_stream = self.chain(root['start'])[:root['size']]

    def sector(self, sid):
        if sid >= self.physical:
            raise ValueError('sector bounds')
        off = (sid + 1) * self.sector_size
        return self.data[off:off + self.sector_size]

    def read_difat(self):
        out = [x for x in struct.unpack_from('<109I', self.data, 76) if x != FREE]
        sid = self.difat_start
        seen = set()
        for _ in range(self.difat_count):
            if sid in seen or sid >= self.physical:
                raise ValueError('difat chain')
            seen.add(sid)
            sec = self.sector(sid)
            n = self.sector_size // 4 - 1
            vals = struct.unpack_from('<%dI' % n, sec, 0)
            out.extend(x for x in vals if x != FREE)
            sid = u32(sec, n * 4)
        return out

    def chain(self, start):
        if start == END:
            return b''
        out = bytearray()
        sid = start
        seen = set()
        while sid != END:
            if sid in seen or sid >= self.physical:
                raise ValueError('fat chain')
            seen.add(sid)
            out.extend(self.sector(sid))
            sid = self.fat[sid]
        return bytes(out)

    def mini_chain(self, start, size):
        if size == 0:
            return b''
        out = bytearray()
        sid = start
        seen = set()
        while sid != END and len(out) < size:
            if sid in seen:
                raise ValueError('minifat cycle')
            seen.add(sid)
            off = sid * self.mini_size
            out.extend(self.mini_stream[off:off + self.mini_size])
            sid = self.minifat[sid]
        if len(out) < size:
            raise ValueError('minifat truncation')
        return bytes(out[:size])

    def read_directory(self):
        raw = self.chain(self.dir_start)
        entries = []
        for off in range(0, len(raw), 128):
            e = raw[off:off + 128]
            if len(e) < 128:
                break
            kind = e[66]
            if kind == 0:
                entries.append(None)
                continue
            nlen = u16(e, 64)
            name = e[:nlen - 2].decode('utf-16le') if nlen >= 2 else ''
            entries.append({
                'name': name, 'kind': kind, 'left': u32(e, 68), 'right': u32(e, 72),
                'child': u32(e, 76), 'clsid': e[80:96].hex(), 'bits': u32(e, 96),
                'ctime': u64(e, 100), 'mtime': u64(e, 108), 'start': u32(e, 116),
                'size': u64(e, 120) if self.major == 4 else u32(e, 120),
            })
        if not entries or entries[0] is None or entries[0]['name'] != 'Root Entry':
            raise ValueError('root')
        return entries

    def tree_order(self, root):
        if root == NOSTREAM:
            return []
        e = self.entries[root]
        if e is None:
            raise ValueError('tree entry')
        return self.tree_order(e['left']) + [root] + self.tree_order(e['right'])

    def walk_storage(self, entry_id, prefix, out):
        entry = self.entries[entry_id]
        for child_id in self.tree_order(entry['child']):
            child = self.entries[child_id]
            path = prefix + '/' + child['name'] if prefix else child['name']
            if child['kind'] == 2:
                data = (self.chain(child['start'])[:child['size']] if child['size'] >= self.mini_cutoff
                        else self.mini_chain(child['start'], child['size']))
                out.append({'path': path, 'type': 'stream', 'size': child['size'],
                            'sha256': hashlib.sha256(data).hexdigest(), 'clsid': child['clsid'],
                            'ctime': child['ctime'], 'mtime': child['mtime']})
            elif child['kind'] == 1:
                out.append({'path': path, 'type': 'storage', 'size': 0,
                            'sha256': hashlib.sha256(b'').hexdigest(), 'clsid': child['clsid'],
                            'ctime': child['ctime'], 'mtime': child['mtime']})
                self.walk_storage(child_id, path, out)


# The write side below is intentionally independent of xenora-cfb. It builds a
# compact, deterministic compound image directly from the public MS-CFB layout.
class WNode:
    def __init__(self, name, kind, data=b'', children=None):
        self.name = name
        self.kind = kind
        self.data = data
        self.children = children or []
        self.clsid = bytes(16)
        self.bits = 0
        self.ctime = 0
        self.mtime = 0


def spec_node(obj):
    kind = 1 if obj.get('type') == 'storage' else 2
    data = bytes.fromhex(obj.get('data_hex', '')) if kind == 2 else b''
    children = [spec_node(x) for x in obj.get('children', [])] if kind == 1 else []
    node = WNode(obj['name'], kind, data, children)
    if 'clsid' in obj:
        node.clsid = bytes.fromhex(obj['clsid'])
    node.bits = obj.get('bits', 0)
    node.ctime = obj.get('ctime', 0)
    node.mtime = obj.get('mtime', 0)
    return node


def utf16_units(text):
    raw = text.encode('utf-16le')
    return list(struct.unpack('<%dH' % (len(raw) // 2), raw))


def cmp_units(a, b):
    # MS-CFB compares length first, then case-folded UTF-16 code units.
    if len(a) != len(b):
        return -1 if len(a) < len(b) else 1
    au = utf16_units(a.upper())
    bu = utf16_units(b.upper())
    return (au > bu) - (au < bu)


class RBInfo:
    def __init__(self, key, external):
        self.key = key
        self.external = external
        self.left = None
        self.right = None
        self.parent = None
        self.red = True


def rotate_left(nodes, x):
    y = nodes[x].right
    nodes[x].right = nodes[y].left
    if nodes[y].left is not None:
        nodes[nodes[y].left].parent = x
    nodes[y].parent = nodes[x].parent
    if nodes[x].parent is None:
        pass
    elif nodes[nodes[x].parent].left == x:
        nodes[nodes[x].parent].left = y
    else:
        nodes[nodes[x].parent].right = y
    nodes[y].left = x
    nodes[x].parent = y


def rotate_right(nodes, x):
    y = nodes[x].left
    nodes[x].left = nodes[y].right
    if nodes[y].right is not None:
        nodes[nodes[y].right].parent = x
    nodes[y].parent = nodes[x].parent
    if nodes[x].parent is None:
        pass
    elif nodes[nodes[x].parent].right == x:
        nodes[nodes[x].parent].right = y
    else:
        nodes[nodes[x].parent].left = y
    nodes[y].right = x
    nodes[x].parent = y


def rb_insert(nodes, root, key, external):
    parent = None
    cursor = root
    while cursor is not None:
        parent = cursor
        cursor = nodes[cursor].left if cmp_units(key, nodes[cursor].key) < 0 else nodes[cursor].right
    new = len(nodes)
    info = RBInfo(key, external)
    info.parent = parent
    nodes.append(info)
    if parent is None:
        root = new
    elif cmp_units(key, nodes[parent].key) < 0:
        nodes[parent].left = new
    else:
        nodes[parent].right = new

    z = new
    while nodes[z].parent is not None and nodes[nodes[z].parent].red:
        parent = nodes[z].parent
        grand = nodes[parent].parent
        if grand is None:
            break
        if nodes[grand].left == parent:
            uncle = nodes[grand].right
            if uncle is not None and nodes[uncle].red:
                nodes[parent].red = False
                nodes[uncle].red = False
                nodes[grand].red = True
                z = grand
            else:
                if nodes[parent].right == z:
                    z = parent
                    rotate_left(nodes, z)
                parent = nodes[z].parent
                grand = nodes[parent].parent
                nodes[parent].red = False
                nodes[grand].red = True
                rotate_right(nodes, grand)
        else:
            uncle = nodes[grand].left
            if uncle is not None and nodes[uncle].red:
                nodes[parent].red = False
                nodes[uncle].red = False
                nodes[grand].red = True
                z = grand
            else:
                if nodes[parent].left == z:
                    z = parent
                    rotate_right(nodes, z)
                parent = nodes[z].parent
                grand = nodes[parent].parent
                nodes[parent].red = False
                nodes[grand].red = True
                rotate_left(nodes, grand)
    root_node = new
    while nodes[root_node].parent is not None:
        root_node = nodes[root_node].parent
    nodes[root_node].red = False
    return root_node


def rb_tree(children, nodes, id_map):
    if not children:
        return NOSTREAM, {}
    infos = []
    root = None
    ordered_children = sorted(
        children,
        key=functools.cmp_to_key(lambda a, b: cmp_units(nodes[a].name, nodes[b].name)),
    )
    for child in ordered_children:
        root = rb_insert(infos, root, nodes[child].name, id_map[child])
    links = {}
    for info in infos:
        links[info.external] = (
            infos[info.left].external if info.left is not None else NOSTREAM,
            infos[info.right].external if info.right is not None else NOSTREAM,
            info.red,
        )
    return infos[root].external, links


def put_chain(sectors, chains, payload, sector_size):
    if not payload:
        return END, 0
    first = len(sectors)
    chain = []
    for off in range(0, len(payload), sector_size):
        sid = len(sectors)
        chain.append(sid)
        chunk = payload[off:off + sector_size]
        sectors.append(chunk + bytes(sector_size - len(chunk)))
    chains.append(chain)
    return first, len(payload)


def dirent(node, kind_override, left, right, child, red, start, size):
    out = bytearray(128)
    units = utf16_units(node.name)[:31]
    for i, unit in enumerate(units):
        struct.pack_into('<H', out, i * 2, unit)
    struct.pack_into('<H', out, len(units) * 2, 0)
    struct.pack_into('<H', out, 64, (len(units) + 1) * 2)
    out[66] = kind_override
    out[67] = 0 if red else 1
    struct.pack_into('<III', out, 68, left, right, child)
    out[80:96] = node.clsid
    struct.pack_into('<IQQIQ', out, 96, node.bits, node.ctime, node.mtime, start, size)
    return bytes(out)


def write_cfb(spec):
    major = spec.get('version', 3)
    sector_size = 512 if major == 3 else 4096
    root_node = WNode('Root Entry', 1, children=[spec_node(x) for x in spec.get('children', [])])
    nodes = [root_node]
    ordered = [0]
    children_by_index = {}

    def preorder(node):
        index = len(nodes)
        nodes.append(node)
        ordered.append(index)
        children = [preorder(child) for child in node.children]
        children_by_index[index] = children
        return index

    children_by_index[0] = [preorder(child) for child in root_node.children]
    id_map = {old: new for new, old in enumerate(ordered)}

    entries_per_sector = sector_size // 128
    directory_sectors = (len(ordered) + entries_per_sector - 1) // entries_per_sector
    sectors = [bytes(sector_size) for _ in range(directory_sectors)]
    chains = []
    starts = {}

    mini_stream = bytearray()
    minifat_entries = []
    for old in ordered:
        node = nodes[old]
        if node.kind != 2 or len(node.data) >= 4096:
            continue
        if not node.data:
            starts[old] = (END, 0)
            continue
        first_mini = len(mini_stream) // 64
        count = (len(node.data) + 63) // 64
        for i in range(count):
            minifat_entries.append(END if i + 1 == count else first_mini + i + 1)
        start = len(mini_stream)
        mini_stream.extend(bytes(count * 64))
        mini_stream[start:start + len(node.data)] = node.data
        starts[old] = (first_mini, len(node.data))

    mini_start, mini_size = put_chain(sectors, chains, bytes(mini_stream), sector_size)
    for old in ordered:
        node = nodes[old]
        if node.kind == 2 and len(node.data) >= 4096:
            starts[old] = put_chain(sectors, chains, node.data, sector_size)

    minifat_bytes = b''.join(struct.pack('<I', x) for x in minifat_entries)
    first_minifat, _ = put_chain(sectors, chains, minifat_bytes, sector_size)
    minifat_sector_count = 0 if not minifat_bytes else (len(minifat_bytes) + sector_size - 1) // sector_size

    data_sector_count = len(sectors)
    entries_per_fat = sector_size // 4
    entries_per_difat = entries_per_fat - 1
    fat_count = 1
    while True:
        difat_count = 0 if fat_count <= 109 else (fat_count - 109 + entries_per_difat - 1) // entries_per_difat
        required = (data_sector_count + fat_count + difat_count + entries_per_fat - 1) // entries_per_fat
        if required == fat_count:
            break
        fat_count = required
    difat_count = 0 if fat_count <= 109 else (fat_count - 109 + entries_per_difat - 1) // entries_per_difat
    first_fat = len(sectors)
    fat_ids = [first_fat + i for i in range(fat_count)]
    first_difat = END if difat_count == 0 else first_fat + fat_count
    total_sectors = data_sector_count + fat_count + difat_count
    fat = [FREE] * total_sectors
    for chain in chains:
        for i, sid in enumerate(chain):
            fat[sid] = END if i + 1 == len(chain) else chain[i + 1]
    for sid in range(directory_sectors):
        fat[sid] = END if sid + 1 == directory_sectors else sid + 1
    for sid in fat_ids:
        fat[sid] = 0xFFFFFFFD
    for i in range(difat_count):
        fat[first_difat + i] = 0xFFFFFFFC

    directory = bytearray(directory_sectors * sector_size)
    all_links = {}
    child_roots = {}
    for index in ordered:
        if nodes[index].kind != 1:
            continue
        root, links = rb_tree(children_by_index.get(index, []), nodes, id_map)
        child_roots[index] = root
        all_links.update(links)
    for position, old in enumerate(ordered):
        node = nodes[old]
        left, right, red = all_links.get(id_map[old], (NOSTREAM, NOSTREAM, False))
        if node.kind == 2:
            start, size = starts.get(old, (END, 0))
            kind = 2
        elif old == 0:
            start, size = mini_start, mini_size
            kind = 5
        else:
            start, size = END, 0
            kind = 1
        entry = dirent(node, kind, left, right, child_roots.get(old, NOSTREAM), red, start, size)
        directory[position * 128:(position + 1) * 128] = entry
    for i in range(directory_sectors):
        sectors[i] = bytes(directory[i * sector_size:(i + 1) * sector_size])

    fat_bytes = b''.join(struct.pack('<I', x) for x in fat)
    fat_bytes += b'\xff' * (fat_count * sector_size - len(fat_bytes))
    for off in range(0, len(fat_bytes), sector_size):
        sectors.append(fat_bytes[off:off + sector_size])
    extra = fat_ids[109:]
    for i in range(difat_count):
        block = bytearray(b'\xff' * sector_size)
        base = i * entries_per_difat
        for slot in range(entries_per_difat):
            if base + slot < len(extra):
                struct.pack_into('<I', block, slot * 4, extra[base + slot])
        struct.pack_into('<I', block, entries_per_difat * 4,
                         END if i + 1 == difat_count else first_difat + i + 1)
        sectors.append(bytes(block))

    out = bytearray(sector_size)
    out[:8] = bytes.fromhex('d0cf11e0a1b11ae1')
    struct.pack_into('<HHHHH', out, 24, 0x003e, major, 0xfffe, 12 if major == 4 else 9, 6)
    struct.pack_into('<I', out, 40, directory_sectors if major == 4 else 0)
    struct.pack_into('<I', out, 44, fat_count)
    struct.pack_into('<II', out, 48, 0, 0)
    struct.pack_into('<I', out, 56, 4096)
    struct.pack_into('<I', out, 60, first_minifat)
    struct.pack_into('<I', out, 64, minifat_sector_count)
    struct.pack_into('<I', out, 68, first_difat)
    struct.pack_into('<I', out, 72, difat_count)
    for i in range(109):
        struct.pack_into('<I', out, 76 + i * 4, fat_ids[i] if i < len(fat_ids) else FREE)
    return bytes(out) + b''.join(sectors)


def main():
    if sys.argv[1] == 'write':
        spec = json.loads(open(sys.argv[2], 'r', encoding='utf-8').read())
        open(sys.argv[3], 'wb').write(write_cfb(spec))
        return
    data = open(sys.argv[1], 'rb').read()
    cfb = Cfb(data)
    out = []
    cfb.walk_storage(0, '', out)
    print(json.dumps({'version': cfb.major, 'entries': out}, sort_keys=True, separators=(',', ':')))


if __name__ == '__main__':
    main()
