#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Original LLVM 3.7 bitcode/DXIL synthetic witnesses.

Format references:
https://releases.llvm.org/3.7.0/docs/BitCodeFormat.html
https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst
https://llvm.org/docs/DirectX/DXContainer.html
RFC 1321 (MD5 compression). No compiler or external packages are required.
"""
import argparse
import math
from pathlib import Path
import struct

HERE = Path(__file__).resolve().parent

# Public DXIL specification, Shader Flags in Entry Point Metadata:
# Double-precision (bits 2 and 6), raw/structured (bit 4), and wave (bit 19).
DOUBLE_PRECISION_FLAG = 1 << 2
RAW_STRUCTURED_FLAG = 1 << 4
DOUBLE_EXTENSIONS_FLAG = 1 << 6
WAVE_OPS_FLAG = 1 << 19


def words(*values):
    return struct.pack("<" + "I" * len(values), *values)


def rotated(value):
    return 2 * abs(value) + (value < 0)


def float_bits(value):
    return struct.unpack("<I", struct.pack("<f", value))[0]


class Bits:
    """LSB-first writer; each nested block has its own abbreviation width."""

    def __init__(self, width=2):
        self.width = width
        self.data = bytearray()
        self.position = 0

    def fixed(self, value, width):
        assert 0 <= value < 1 << width
        for i in range(width):
            if self.position % 8 == 0:
                self.data.append(0)
            self.data[-1] |= ((value >> i) & 1) << (self.position % 8)
            self.position += 1

    def vbr(self, value, width):
        assert value >= 0 and width >= 2
        payload = (1 << (width - 1)) - 1
        while value > payload:
            self.fixed((value & payload) | (payload + 1), width)
            value >>= width - 1
        self.fixed(value, width)

    def align(self):
        self.fixed(0, (-self.position) % 32)

    def record(self, code, *values):
        self.fixed(3, self.width)
        self.vbr(code, 6)
        self.vbr(len(values), 6)
        for value in values:
            self.vbr(value, 6)

    def abbreviation(self, operands):
        self.fixed(2, self.width)
        self.vbr(len(operands), 5)
        for kind, value in operands:
            self.fixed(kind == "literal", 1)
            if kind == "literal":
                self.vbr(value, 8)
            else:
                self.fixed({"fixed": 1, "vbr": 2, "array": 3, "char6": 4,
                            "blob": 5}[kind], 3)
                if kind in ("fixed", "vbr"):
                    self.vbr(value, 5)

    def block(self, block_id, child):
        child.fixed(0, child.width)
        child.align()
        self.fixed(1, self.width)
        self.vbr(block_id, 8)
        self.vbr(child.width, 4)
        self.align()
        self.fixed(len(child.data) // 4, 32)
        for byte in child.data:
            self.fixed(byte, 8)


class Module:
    """Minimal original LLVM module encoder with separate type and value IDs."""

    def __init__(self, stage, minor=0):
        self.stage = stage
        self.minor = minor
        self.types = []
        self.type_ids = {}
        self.values = {}
        self.declarations = []
        self.constants = []
        self.symbols = []
        self.md = Bits(3)
        self.md_count = 0
        self.named = []
        self.void = self.ty("void", 2)
        self.f32 = self.ty("float", 3)
        self.i1 = self.ty("i1", 7, 1)
        self.i8 = self.ty("i8", 7, 8)
        self.i32 = self.ty("i32", 7, 32)
        self.metadata = self.ty("metadata", 16)
        self.i8ptr = self.pointer(self.i8)
        self.handle = self.struct("dx.types.Handle", self.i8ptr)
        self.handleptr = self.pointer(self.handle)
        self.resret = self.struct("dx.types.ResRet.i32", *([self.i32] * 5))
        self.cbret = self.struct("dx.types.CBufRet.i32", *([self.i32] * 4))
        self.cbret_float = self.struct("dx.types.CBufRet.f32", *([self.f32] * 4))

    def ty(self, name, code, *operands):
        if name in self.type_ids:
            return self.type_ids[name]
        number = len(self.types)
        self.type_ids[name] = number
        self.types.append((name, code, operands))
        return number

    def struct(self, name, *members):
        return self.ty(name, 20, 0, *members)

    def pointer(self, element, space=0):
        return self.ty(("ptr", element, space), 8, element, space)

    def function(self, name, result, params=(), defined=False):
        signature = self.ty(("fn", result, *params), 21, 0, result, *params)
        pointer = self.pointer(signature)
        number = self.define(name)
        self.symbols.append((number, name))
        # LLVM 3.7 FUNCTION: type, calling convention, prototype, linkage,
        # attributes, alignment, section, visibility, GC, unnamed address.
        self.declarations.append((8, pointer, 0, int(not defined), 0, 0, 0, 0, 0, 0, 0))
        return signature

    def define(self, name):
        assert name not in self.values
        index = len(self.values)
        self.values[name] = index
        return index

    def constant(self, type_id, value, code=4):
        name = ("const", type_id, value, code)
        if name not in self.values:
            self.define(name)
            self.constants.append((type_id, code, value))
        return name

    def ci(self, value):
        return self.constant(self.i32, value)

    def cb(self, value):
        return self.constant(self.i1, value)

    def byte(self, value):
        return self.constant(self.i8, value)

    def cf(self, value):
        return self.constant(self.f32, float_bits(value), 6)

    def aggregate(self, type_id, fields):
        name = ("aggregate", type_id, tuple(fields))
        if name not in self.values:
            self.define(name)
            self.constants.append((type_id, 7, tuple(self.values[field] for field in fields)))
        return name

    def undef(self, type_id):
        return self.constant(type_id, None, 3)

    def md_record(self, code, *values):
        self.md.record(code, *values)
        self.md_count += 1
        return self.md_count

    def node(self, *values):
        return self.md_record(3, *values)

    def string(self, value):
        return self.md_record(1, *value.encode("ascii"))

    def md_value(self, type_id, value):
        return self.md_record(2, type_id, self.values[value])

    def integer(self, value, type_id=None):
        type_id = self.i32 if type_id is None else type_id
        return self.md_value(type_id, self.constant(type_id, value))

    def named_node(self, name, *nodes):
        self.named.append((name, nodes))

    def signature_element(self, ident, name, kind, cols=4):
        indices = self.node(self.integer(0))
        return self.node(self.integer(ident), self.string(name),
                         self.integer(9, self.i8), self.integer(kind, self.i8), indices,
                         self.integer(2, self.i8), self.integer(1), self.integer(cols, self.i8),
                         self.integer(ident), self.integer(0, self.i8), 0)

    def metadata_nodes(self, entry_type, inputs=(), outputs=(), resources=0, threads=None, flags=0,
                       primitive_outputs=(), mesh_state=None, amplification_state=None):
        version = self.node(self.integer(1), self.integer(self.minor))
        shader = self.node(self.string(self.stage), self.integer(6), self.integer(self.minor))
        self.named_node("dx.version", version)
        self.named_node("dx.shaderModel", shader)
        self.named_node("dx.valver", version)
        sig = self.node(self.node(*inputs) if inputs else 0,
                        self.node(*outputs) if outputs else 0,
                        self.node(*primitive_outputs) if primitive_outputs else 0)
        # Public Entry Point Metadata tags: 0 is ShaderFlags (i64),
        # 4 is NumThreads (node containing three i32 values).
        properties = []
        if flags:
            i64 = self.ty("i64", 7, 64)
            properties.extend([self.integer(0), self.integer(flags, i64)])
        if threads and mesh_state is None and amplification_state is None:
            properties.extend([self.integer(4), self.node(*(self.integer(x) for x in threads))])
        if mesh_state is not None:
            max_vertices, max_primitives, topology, payload_bytes = mesh_state
            state = self.node(self.node(*(self.integer(x) for x in threads)),
                              self.integer(max_vertices), self.integer(max_primitives),
                              self.integer(topology), self.integer(payload_bytes))
            properties.extend([self.integer(9), state])
        if amplification_state is not None:
            state = self.node(self.node(*(self.integer(x) for x in threads)),
                              self.integer(amplification_state))
            properties.extend([self.integer(10), state])
        properties_node = self.node(*properties) if properties else 0
        self.named_node("dx.entryPoints", self.node(
            self.md_value(self.pointer(entry_type), "main"), self.string("main"),
            sig, resources, properties_node))
        if resources:
            self.named_node("dx.resources", resources)

    def resource(self, name, kind, shape=11):
        if kind == "sampler":
            type_name, members = "struct.SamplerState", [self.i32]
        elif kind == "cbv":
            type_name, members = "cb", [self.i32] * 4
        elif shape == 12:
            type_name = "struct.StructuredBuffer" if kind == "srv" else "struct.RWStructuredBuffer"
            members = [self.i32] * 4
        elif shape == 2:
            type_name, members = "struct.Texture2D", [self.f32] * 4
        elif shape == 16:
            type_name, members = "struct.RaytracingAccelerationStructure", [self.i32]
        else:
            type_name = "struct.ByteAddressBuffer" if kind == "srv" else "struct.RWByteAddressBuffer"
            members = [self.i32]
        resource_type = self.struct(type_name, *members)
        pointer = self.pointer(resource_type)
        placeholder = self.md_value(pointer, self.undef(pointer))
        base = [self.integer(0), placeholder, self.string(name),
                self.integer(0), self.integer(0), self.integer(1)]
        if kind == "cbv":
            return self.node(*base, self.integer(16), 0)
        if kind == "sampler":
            return self.node(*base, self.integer(0), 0)
        tags = 0
        if shape == 12:
            tags = self.node(self.integer(1), self.integer(16))
        elif shape == 2:
            tags = self.node(self.integer(0), self.integer(9))
        if kind == "srv":
            return self.node(*base, self.integer(shape), self.integer(0), tags)
        return self.node(*base, self.integer(shape), self.integer(0, self.i1),
                         self.integer(0, self.i1), self.integer(0, self.i1), tags)

    def encode(self, body, broken_abbrev=False):
        module = Bits(3)
        module.record(1, 1)
        module.record(2, *b"dxil-ms-dx")
        module.record(3, *b"e-m:e-p:32:32-i64:64-n8:16:32:64")
        if broken_abbrev:
            module.fixed(7, module.width)
        type_block = Bits(3)
        type_block.record(1, len(self.types))
        for name, code, operands in self.types:
            if code == 20:
                type_block.record(19, *name.encode("ascii"))
            type_block.record(code, *operands)
        module.block(17, type_block)
        for code, *operands in self.declarations:
            module.record(code, *operands)
        constants = Bits(3)
        for type_id, code, value in self.constants:
            constants.record(1, type_id)
            if value is None:
                constants.record(code)
            else:
                if isinstance(value, tuple):
                    constants.record(code, *value)
                else:
                    constants.record(code, rotated(value) if code == 4 else value)
        module.block(11, constants)
        for name, nodes in self.named:
            self.md.record(4, *name.encode("ascii"))
            self.md.record(10, *(n - 1 for n in nodes))
        module.block(15, self.md)
        module.block(12, body)
        symbols = Bits(3)
        symbols.abbreviation([("literal", 1), ("vbr", 8), ("array", None), ("char6", None)])
        alphabet = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._"
        for index, name in self.symbols:
            symbols.fixed(4, symbols.width)
            symbols.vbr(index, 8)
            symbols.vbr(len(name), 6)
            for char in name:
                symbols.fixed(alphabet.index(char), 6)
        module.block(14, symbols)
        stream = Bits()
        stream.block(8, module)
        return b"BC\xc0\xde" + stream.data


class Function:
    """Build an SSA stream from symbolic names, then encode relative references."""

    def __init__(self, module, blocks):
        self.module = module
        self.blocks = blocks
        self.instructions = []

    def inst(self, code, operands, result=None):
        self.instructions.append((code, operands, result))
        return result

    def call(self, name, opcode, *args, result=None):
        signature = self.module.functions[name]
        return self.inst(34, [0, 1 << 15, signature, ("rel", name),
                              ("rel", self.module.ci(opcode)),
                              *(("rel", x) for x in args)], result)

    def ret(self):
        self.inst(10, [])

    def extract(self, name, aggregate, index):
        return self.inst(26, [("rel", aggregate), index], name)

    def binary(self, name, left, right, opcode=0):
        return self.inst(2, [("rel", left), ("rel", right), opcode], name)

    def encode(self):
        values = dict(self.module.values)
        for _, _, result in self.instructions:
            if result is not None:
                assert result not in values
                values[result] = len(values)
        number = len(self.module.values)
        body = Bits(3)
        body.record(1, self.blocks)
        for code, operands, result in self.instructions:
            encoded = []
            for operand in operands:
                if isinstance(operand, tuple):
                    mode, name = operand
                    difference = number - values[name]
                    if mode == "phi":
                        encoded.append(rotated(difference))
                    else:
                        assert difference >= 0
                        encoded.append(difference)
                else:
                    encoded.append(operand)
            body.record(code, *encoded)
            number += result is not None
        return body


def declare(module, declarations):
    module.functions = {}
    for name, result, params in declarations:
        module.functions[name] = module.function(name, result, params)
    return module.function("main", module.void, defined=True)


def compute(negative=None):
    m = Module("cs")
    i, b, c, h = m.i32, m.i1, m.i8, m.handle
    array = m.ty(("array", i, 32), 11, 32, i)
    ptr = m.pointer(array, 3)
    m.pointer(i, 3)
    shared = m.define("shared")
    m.symbols.append((shared, "shared"))
    m.declarations.append((7, ptr, 0, 0, 3, 3, 0, 0, 0, 0, 0))
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.threadIdInGroup.i32", i, (i, i)),
        ("dx.op.waveGetLaneIndex", i, (i,)),
        ("dx.op.waveActiveOp.i32", i, (i, i, c, c)),
        ("dx.op.waveReadLaneAt.i32", i, (i, i, i)),
        ("dx.op.barrier", m.void, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.cbufferLoadLegacy.i32", m.cbret, (i, h, i)),
        ("dx.op.bufferLoad.i32", m.resret, (i, h, i, i)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
    ])
    # Give the TGSM array an undef initializer (module-global value ID + 1).
    init = m.undef(array)
    declaration = list(m.declarations[0])
    declaration[3] = m.values[init] + 1
    m.declarations[0] = tuple(declaration)
    resources = m.node(m.node(m.resource("src", "srv")),
                       m.node(m.resource("dst", "uav")),
                       m.node(m.resource("cb", "cbv")), 0)
    # DXIL.rst Type Annotations: the structure record starts with tag 0
    # and a typed undef, followed by the byte size and one field node per
    # member. Field tags 6, 3 and 7 carry the name, byte offset and component
    # type, respectively (component 4 is signed i32).
    cb_type = m.struct("cb", i, i, i, i)
    fields = [m.node(m.integer(6), m.string(name), m.integer(3),
                     m.integer(offset), m.integer(7), m.integer(4))
              for name, offset in zip(("bias", "padding0", "padding1", "padding2"),
                                      (0, 4, 8, 12))]
    annotation = m.node(m.integer(16), *fields)
    m.named_node("dx.typeAnnotations", m.node(
        m.integer(0), m.md_value(cb_type, m.undef(cb_type)), annotation))
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG | WAVE_OPS_FLAG)
    f = Function(m, 3)
    z, one, two, four = (m.ci(x) for x in (0, 1, 2, 4))
    undef = m.undef(i)
    scalar_mask = m.byte(1)
    # One 32-lane wave. Store each lane index, sync, then load the mirrored lane.
    tid = f.call("dx.op.threadId.i32", 93 if negative != "opcode" else 999, z, result="tid")
    local = f.call("dx.op.threadIdInGroup.i32", 95, z, result="local")
    lane = f.call("dx.op.waveGetLaneIndex", 111, result="lane")
    address = f.inst(43, [1, array, ("rel", "shared"), ("rel", z),
                          ("rel", local)], "address")
    f.inst(44, [("rel", address), ("rel", lane), 3, 0])
    f.call("dx.op.barrier", 80, m.ci(9))
    mirror = f.binary("mirror", m.ci(31), local, 1)
    other_address = f.inst(43, [1, array, ("rel", "shared"), ("rel", z),
                                ("rel", mirror)], "other_address")
    shared_value = f.inst(20, [("rel", other_address), i, 3, 0], "shared_value")
    sum_value = f.call("dx.op.waveActiveOp.i32", 119, shared_value, m.byte(0), m.byte(0), result="sum")
    first = f.call("dx.op.waveReadLaneAt.i32", 117, shared_value, z, result="first")
    src = f.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="src")
    dst = f.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    cb = f.call("dx.op.createHandle", 57, m.byte(2), z, z, m.cb(0), result="cb")
    raw_offset = f.binary("raw_offset", tid, four, 2)
    source = f.call("dx.op.bufferLoad.i32", 68, src, raw_offset, undef, result="source")
    constant = f.call("dx.op.cbufferLoadLegacy.i32", 59, cb, z, result="constant")
    base = f.binary("base", f.extract("word", source, 0), f.extract("bias", constant, 0))
    base = f.binary("with_sum", base, sum_value)
    base = f.binary("with_first", base, first)
    f.inst(11, [1])
    # Two iterations; PHI operands are sign-rotated relative value IDs.
    value = f.inst(16, [i, ("phi", base), 0, ("phi", "next_value"),
                        0 if negative == "phi" else 1], "value")
    counter = f.inst(16, [i, ("phi", z), 0, ("phi", "next_count"), 1], "counter")
    final = f.binary("next_value", value, one)
    count = f.binary("next_count", counter, one)
    condition = f.inst(28, [("rel", count), ("rel", two), 32], "done")
    if negative == "loop":
        condition = m.cb(0)
    f.inst(11, [2, 1, ("rel", condition)])
    f.call("dx.op.bufferStore.i32", 69, dst, raw_offset, undef,
           final, undef, undef, undef, scalar_mask)
    f.ret()
    return m.encode(f.encode(), broken_abbrev=negative == "abbrev")


def graphics(stage):
    m = Module(stage)
    i, f32, b, c, h = m.i32, m.f32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.loadInput.f32", f32, (i, i, i, c, i)),
        ("dx.op.storeOutput.f32", m.void, (i, i, i, c, f32)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.cbufferLoadLegacy.f32", m.cbret_float, (i, h, i)),
        ("dx.op.dot3.f32", f32, (i, *([f32] * 6))),
        ("dx.op.discard", m.void, (i, b)),
    ])
    resources = m.node(0, 0, m.node(m.resource("cb", "cbv")), 0) if stage == "vs" else 0
    position = m.signature_element(0, "POSITION" if stage == "vs" else "SV_Position",
                                   0 if stage == "vs" else 3)
    color_element = m.signature_element(1, "COLOR", 0)
    output = m.signature_element(0, "SV_Position" if stage == "vs" else "SV_Target",
                                 3 if stage == "vs" else 16)
    m.metadata_nodes(entry,
                     [position] if stage == "vs" else [position, color_element],
                     [output, color_element] if stage == "vs" else [output], resources)
    fn = Function(m, 1)
    z, one = m.ci(0), m.ci(1)
    if stage == "vs":
        handle = fn.call("dx.op.createHandle", 57, m.byte(2), z, z, m.cb(0), result="cb")
        cb = fn.call("dx.op.cbufferLoadLegacy.f32", 59, handle, z, result="constant")
        for component in range(4):
            value = fn.call("dx.op.loadInput.f32", 4, z, z, m.byte(component), m.undef(i),
                            result=f"position{component}")
            fn.call("dx.op.storeOutput.f32", 5, z, z, m.byte(component), value)
            color = fn.extract(f"color{component}", cb, component)
            fn.call("dx.op.storeOutput.f32", 5, one, z, m.byte(component), color)
    else:
        values = [fn.call("dx.op.loadInput.f32", 4, one, z, m.byte(component), m.undef(i),
                          result=f"color{component}") for component in range(4)]
        color = fn.call("dx.op.dot3.f32", 55, *values[:3], m.cf(0.0), m.cf(1.0), m.cf(0.0), result="dot")
        # Discard the right half of an 8x8 target based on pixel position.
        x = fn.call("dx.op.loadInput.f32", 4, z, z, m.byte(0), m.undef(i), result="pixel_x")
        should_discard = fn.inst(28, [("rel", x), ("rel", m.cf(4.0)), 2], "discard")
        fn.call("dx.op.discard", 82, should_discard)
        for component, value in enumerate([color, *values[1:]]):
            fn.call("dx.op.storeOutput.f32", 5, z, z, m.byte(component), value)
    fn.ret()
    return m.encode(fn.encode())


def structured_compute():
    """SM 6.2 structured buffers with masked, word-aligned raw operations."""
    m = Module("cs", minor=2)
    i, b, c, h = m.i32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.rawBufferLoad.i32", m.resret, (i, h, i, i, c, i)),
        ("dx.op.rawBufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c, i)),
    ])
    resources = m.node(m.node(m.resource("src", "srv", shape=12)),
                       m.node(m.resource("dst", "uav", shape=12)), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG)
    fn = Function(m, 1)
    z, four = m.ci(0), m.ci(4)
    mask, undef = m.byte(3), m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    src = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="src")
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    loaded = fn.call("dx.op.rawBufferLoad.i32", 139, src, tid, four, mask, four, result="loaded")
    a = fn.extract("a", loaded, 0)
    b = fn.extract("b", loaded, 1)
    result = fn.binary("total", a, b)
    fn.call("dx.op.rawBufferStore.i32", 140, dst, tid, four,
            result, a, undef, undef, mask, four)
    fn.ret()
    return m.encode(fn.encode())


def structured_legacy_compute():
    """SM 6.0 legacy structured load/store with a 16-byte element stride."""
    m = Module("cs")
    i, b, c, h = m.i32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.bufferLoad.i32", m.resret, (i, h, i, i)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
    ])
    resources = m.node(m.node(m.resource("src", "srv", shape=12)),
                       m.node(m.resource("dst", "uav", shape=12)), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG)
    fn = Function(m, 1)
    z, undef = m.ci(0), m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    src = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="src")
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    loaded = fn.call("dx.op.bufferLoad.i32", 68, src, tid, z, result="loaded")
    words_in = [fn.extract(f"word{n}", loaded, n) for n in range(4)]
    total = words_in[0]
    for n, word in enumerate(words_in[1:], 1):
        total = fn.binary(f"sum{n}", total, word)
    fn.call("dx.op.bufferStore.i32", 69, dst, tid, z, total, words_in[3],
            undef, undef, m.byte(3))
    fn.ret()
    return m.encode(fn.encode())


def sampled_pixel():
    """One mip, nearest clamp; each texture opcode contributes a color channel."""
    m = Module("ps")
    i, f32, b, c, h = m.i32, m.f32, m.i1, m.i8, m.handle
    resret = m.struct("dx.types.ResRet.f32", f32, f32, f32, f32, i)
    sample_params = (i, h, h, f32, f32, f32, f32, i, i, i, f32)
    entry = declare(m, [
        ("dx.op.loadInput.f32", f32, (i, i, i, c, i)),
        ("dx.op.storeOutput.f32", m.void, (i, i, i, c, f32)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.sample.f32", resret, sample_params),
        ("dx.op.sampleLevel.f32", resret, sample_params),
        ("dx.op.textureLoad.f32", resret, (i, h, i, i, i, i, i, i, i)),
    ])
    resources = m.node(m.node(m.resource("tex", "srv", shape=2)),
                       0, 0, m.node(m.resource("sampler", "sampler")))
    position = m.signature_element(0, "SV_Position", 3)
    color = m.signature_element(1, "COLOR", 0)
    output = m.signature_element(0, "SV_Target", 16)
    m.metadata_nodes(entry, [position, color], [output], resources)
    fn = Function(m, 1)
    z, undef_i, undef_f = m.ci(0), m.undef(i), m.undef(f32)
    tex = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="tex")
    sampler = fn.call("dx.op.createHandle", 57, m.byte(3), z, z, m.cb(0), result="sampler")
    x = fn.call("dx.op.loadInput.f32", 4, z, z, m.byte(0), undef_i, result="x")
    y = fn.call("dx.op.loadInput.f32", 4, z, z, m.byte(1), undef_i, result="y")
    u = fn.binary("u", x, m.cf(0.125), 2)
    v = fn.binary("v", y, m.cf(0.125), 2)
    sample = fn.call("dx.op.sample.f32", 60, tex, sampler,
                     u, v, undef_f, undef_f, z, z, undef_i, undef_f, result="sample")
    level = fn.call("dx.op.sampleLevel.f32", 62, tex, sampler,
                    m.cf(0.75), m.cf(0.25), undef_f, undef_f,
                    z, z, undef_i, m.cf(0.0), result="level")
    loaded = fn.call("dx.op.textureLoad.f32", 66, tex, z,
                     z, m.ci(1), undef_i, z, z, undef_i, result="loaded")
    components = [fn.extract("red", sample, 0),
                  fn.extract("green", level, 1),
                  fn.extract("blue", loaded, 2),
                  m.cf(1.0)]
    for component, value in enumerate(components):
        fn.call("dx.op.storeOutput.f32", 5, z, z, m.byte(component), value)
    fn.ret()
    return m.encode(fn.encode())



def bindless_pixel(negative=None):
    """SM 6.6 dynamically indexed texture/sampler descriptor heaps."""
    m = Module("ps", minor=6)
    i, f32, b, c, h = m.i32, m.f32, m.i1, m.i8, m.handle
    props_type = m.struct("dx.types.ResourceProperties", i, i)
    resret = m.struct("dx.types.ResRet.f32", f32, f32, f32, f32, i)
    sample_params = (i, h, h, f32, f32, f32, f32, i, i, i, f32)
    entry = declare(m, [
        ("dx.op.loadInput.f32", f32, (i, i, i, c, i)),
        ("dx.op.storeOutput.f32", m.void, (i, i, i, c, f32)),
        ("dx.op.createHandleFromHeap", h, (i, i, b, b)),
        ("dx.op.annotateHandle", h, (i, h, props_type)),
        ("dx.op.sample.f32", resret, sample_params),
    ])
    position = m.signature_element(0, "SV_Position", 3)
    color = m.signature_element(1, "COLOR", 0)
    output = m.signature_element(0, "SV_Target", 16)
    m.metadata_nodes(entry, [position, color], [output], flags=(1 << 30) | (1 << 31))
    texture_props = m.aggregate(props_type, [m.ci(2), m.ci(9)])
    sampler_props = m.aggregate(props_type, [m.ci(14), m.ci(0)])
    fn = Function(m, 1)
    z, undef_i, undef_f = m.ci(0), m.undef(i), m.undef(f32)
    x = fn.call("dx.op.loadInput.f32", 4, z, z, m.byte(0), undef_i, result="x")
    xint = fn.inst(3, [("rel", x), i, 4], "xint")
    if negative == "heap-index":
        index = m.ci(2)
    else:
        index = fn.binary("heap_index", xint, m.ci(4), 4)
    texture_nonuniform = m.cb(0 if negative == "nonuniform" else 1)
    raw_texture = fn.call("dx.op.createHandleFromHeap", 218, index, m.cb(0), texture_nonuniform, result="raw_texture")
    texture = fn.call("dx.op.annotateHandle", 216, raw_texture, texture_props, result="texture")
    raw_sampler = fn.call("dx.op.createHandleFromHeap", 218, z, m.cb(1), m.cb(0), result="raw_sampler")
    sampler = fn.call("dx.op.annotateHandle", 216, raw_sampler, sampler_props, result="sampler")
    u = fn.binary("u", x, m.cf(0.125), 2)
    y = fn.call("dx.op.loadInput.f32", 4, z, z, m.byte(1), undef_i, result="y")
    v = fn.binary("v", y, m.cf(0.125), 2)
    sample = fn.call("dx.op.sample.f32", 60, texture, sampler,
                     u, v, undef_f, undef_f, z, z, undef_i, undef_f, result="sample")
    for component in range(4):
        value = fn.extract(f"component{component}", sample, component)
        fn.call("dx.op.storeOutput.f32", 5, z, z, m.byte(component), value)
    fn.ret()
    return m.encode(fn.encode())


def rayquery_compute():
    """SM 6.5 inline opaque ray query writing committed state to a raw UAV."""
    m = Module("cs", minor=5)
    i, f32, b, c, h = m.i32, m.f32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.allocateRayQuery", i, (i, i)),
        ("dx.op.rayQuery_TraceRayInline", m.void,
         (i, i, h, i, i, f32, f32, f32, f32, f32, f32, f32, f32)),
        ("dx.op.rayQuery_Proceed", b, (i, i)),
        ("dx.op.rayQuery_CommittedStatus", i, (i, i)),
        ("dx.op.rayQuery_CommittedRayT", f32, (i, i)),
        ("dx.op.rayQuery_CommittedTriangleBarycentrics", f32, (i, i, c)),
        ("dx.op.rayQuery_CommittedPrimitiveIndex", i, (i, i)),
        ("dx.op.rayQuery_CommittedInstanceIndex", i, (i, i)),
        ("dx.op.rayQuery_RayFlags", i, (i, i)),
        ("dx.op.rayQuery_WorldRayOrigin", f32, (i, i, c)),
        ("dx.op.rayQuery_WorldRayDirection", f32, (i, i, c)),
        ("dx.op.rayQuery_RayTMin", f32, (i, i)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
    ])
    resources = m.node(m.node(m.resource("scene", "srv", shape=16)),
                       m.node(m.resource("dst", "uav")), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG)
    fn = Function(m, 1)
    z, undef = m.ci(0), m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    scene = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="scene")
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    query = fn.call("dx.op.allocateRayQuery", 178, m.ci(1), result="query")
    fn.call("dx.op.rayQuery_TraceRayInline", 179, query, scene,
            m.ci(1), m.ci(255),
            m.cf(0.0), m.cf(0.0), m.cf(1.0), m.cf(0.0),
            m.cf(0.0), m.cf(0.0), m.cf(-1.0), m.cf(10.0))
    proceeding = fn.call("dx.op.rayQuery_Proceed", 180, query, result="proceeding")
    proceed_word = fn.inst(3, [("rel", proceeding), i, 1], "proceed_word")

    def bits(name, value):
        return fn.inst(3, [("rel", value), i, 11], name)

    status = fn.call("dx.op.rayQuery_CommittedStatus", 184, query, result="status")
    distance = fn.call("dx.op.rayQuery_CommittedRayT", 200, query, result="distance")
    bary_u = fn.call("dx.op.rayQuery_CommittedTriangleBarycentrics", 194, query,
                     m.byte(0), result="bary_u")
    bary_v = fn.call("dx.op.rayQuery_CommittedTriangleBarycentrics", 194, query,
                     m.byte(1), result="bary_v")
    primitive = fn.call("dx.op.rayQuery_CommittedPrimitiveIndex", 210, query,
                        result="primitive")
    instance = fn.call("dx.op.rayQuery_CommittedInstanceIndex", 207, query,
                       result="instance")
    flags = fn.call("dx.op.rayQuery_RayFlags", 195, query, result="ray_flags")
    origins = [fn.call("dx.op.rayQuery_WorldRayOrigin", 196, query, m.byte(component),
                       result=f"origin{component}") for component in range(3)]
    directions = [fn.call("dx.op.rayQuery_WorldRayDirection", 197, query, m.byte(component),
                          result=f"direction{component}") for component in range(3)]
    tmin = fn.call("dx.op.rayQuery_RayTMin", 198, query, result="tmin")
    results = [proceed_word, status, bits("distance_bits", distance),
               bits("bary_u_bits", bary_u), bits("bary_v_bits", bary_v),
               primitive, instance, flags]
    results.extend(bits(f"origin_bits{component}", value)
                   for component, value in enumerate(origins))
    results.extend(bits(f"direction_bits{component}", value)
                   for component, value in enumerate(directions))
    results.append(bits("tmin_bits", tmin))
    results.append(m.ci(0x5150))
    output = fn.binary("output", tid, m.ci(64), 2)
    for group in range(4):
        address = output if group == 0 else fn.binary(
            f"output{group}", output, m.ci(16 * group), 0)
        fn.call("dx.op.bufferStore.i32", 69, dst, address, undef,
                *results[4 * group:4 * (group + 1)], m.byte(15))
    fn.ret()
    return m.encode(fn.encode())


def rayquery_nonopaque_compute():
    """SM 6.5 non-opaque triangle candidate RayQuery witness."""
    m = Module("cs", minor=5)
    i, f32, b, c, h = m.i32, m.f32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.allocateRayQuery", i, (i, i)),
        ("dx.op.rayQuery_TraceRayInline", m.void,
         (i, i, h, i, i, f32, f32, f32, f32, f32, f32, f32, f32)),
        ("dx.op.rayQuery_Proceed", b, (i, i)),
        ("dx.op.rayQuery_CommitNonOpaqueTriangleHit", m.void, (i, i)),
        ("dx.op.rayQuery_CandidateType", i, (i, i)),
        ("dx.op.rayQuery_CommittedStatus", i, (i, i)),
        ("dx.op.rayQuery_CommittedRayT", f32, (i, i)),
        ("dx.op.rayQuery_CommittedInstanceIndex", i, (i, i)),
        ("dx.op.rayQuery_CommittedPrimitiveIndex", i, (i, i)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
    ])
    resources = m.node(m.node(m.resource("scene", "srv", shape=16)),
                       m.node(m.resource("output", "uav")), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG)
    fn = Function(m, 4)
    z = m.ci(0)
    undef = m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    scene = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="scene")
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    query = fn.call("dx.op.allocateRayQuery", 178, z, result="query")
    fn.call("dx.op.rayQuery_TraceRayInline", 179, query, scene,
            z, m.ci(255),
            m.cf(0.0), m.cf(0.0), m.cf(1.0), m.cf(0.0),
            m.cf(0.0), m.cf(0.0), m.cf(-1.0), m.cf(10.0))
    first = fn.call("dx.op.rayQuery_Proceed", 180, query, result="first")
    first_word = fn.inst(3, [("rel", first), i, 1], "first_word")
    candidate_type = fn.call("dx.op.rayQuery_CandidateType", 185, query, result="candidate_type")
    lane_bit = fn.binary("lane_bit", tid, m.ci(1), 10)
    even_lane = fn.inst(28, [("rel", lane_bit), ("rel", z), 32], "even_lane")
    fn.inst(11, [1, 2, ("rel", even_lane)])
    fn.call("dx.op.rayQuery_CommitNonOpaqueTriangleHit", 182, query)
    fn.inst(11, [3])
    fn.inst(11, [3])
    second = fn.call("dx.op.rayQuery_Proceed", 180, query, result="second")
    second_word = fn.inst(3, [("rel", second), i, 1], "second_word")
    status = fn.call("dx.op.rayQuery_CommittedStatus", 184, query, result="status")
    distance = fn.call("dx.op.rayQuery_CommittedRayT", 200, query, result="distance")
    distance_bits = fn.inst(3, [("rel", distance), i, 11], "distance_bits")
    primitive = fn.call("dx.op.rayQuery_CommittedPrimitiveIndex", 210, query, result="primitive")
    instance = fn.call("dx.op.rayQuery_CommittedInstanceIndex", 207, query, result="instance")
    results = [first_word, candidate_type, second_word, status,
               distance_bits, primitive, instance, m.ci(0x5250)]
    output = fn.binary("output", tid, m.ci(32), 2)
    for group in range(2):
        address = output if group == 0 else fn.binary(
            f"output{group}", output, m.ci(16 * group), 0)
        fn.call("dx.op.bufferStore.i32", 69, dst, address, undef,
                *results[4 * group:4 * (group + 1)], m.byte(15))
    fn.ret()
    return m.encode(fn.encode())


def rayquery_multihit_compute():
    """SM 6.5 non-opaque RayQuery witness traversing two triangle candidates."""
    m = Module("cs", minor=5)
    i, f32, b, c, h = m.i32, m.f32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.allocateRayQuery", i, (i, i)),
        ("dx.op.rayQuery_TraceRayInline", m.void,
         (i, i, h, i, i, f32, f32, f32, f32, f32, f32, f32, f32)),
        ("dx.op.rayQuery_Proceed", b, (i, i)),
        ("dx.op.rayQuery_CommitNonOpaqueTriangleHit", m.void, (i, i)),
        ("dx.op.rayQuery_CandidateType", i, (i, i)),
        ("dx.op.rayQuery_CommittedStatus", i, (i, i)),
        ("dx.op.rayQuery_CommittedRayT", f32, (i, i)),
        ("dx.op.rayQuery_CommittedInstanceIndex", i, (i, i)),
        ("dx.op.rayQuery_CommittedPrimitiveIndex", i, (i, i)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
    ])
    resources = m.node(m.node(m.resource("scene", "srv", shape=16)),
                       m.node(m.resource("output", "uav")), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG)
    fn = Function(m, 1)
    z = m.ci(0)
    undef = m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    scene = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="scene")
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    query = fn.call("dx.op.allocateRayQuery", 178, z, result="query")
    fn.call("dx.op.rayQuery_TraceRayInline", 179, query, scene,
            z, m.ci(255),
            m.cf(0.0), m.cf(0.0), m.cf(1.0), m.cf(0.0),
            m.cf(0.0), m.cf(0.0), m.cf(-1.0), m.cf(10.0))
    first = fn.call("dx.op.rayQuery_Proceed", 180, query, result="first")
    first_word = fn.inst(3, [("rel", first), i, 1], "first_word")
    first_type = fn.call("dx.op.rayQuery_CandidateType", 185, query, result="first_type")
    second = fn.call("dx.op.rayQuery_Proceed", 180, query, result="second")
    second_word = fn.inst(3, [("rel", second), i, 1], "second_word")
    second_type = fn.call("dx.op.rayQuery_CandidateType", 185, query, result="second_type")
    fn.call("dx.op.rayQuery_CommitNonOpaqueTriangleHit", 182, query)
    third = fn.call("dx.op.rayQuery_Proceed", 180, query, result="third")
    third_word = fn.inst(3, [("rel", third), i, 1], "third_word")
    status = fn.call("dx.op.rayQuery_CommittedStatus", 184, query, result="status")
    distance = fn.call("dx.op.rayQuery_CommittedRayT", 200, query, result="distance")
    distance_bits = fn.inst(3, [("rel", distance), i, 11], "distance_bits")
    primitive = fn.call("dx.op.rayQuery_CommittedPrimitiveIndex", 210, query, result="primitive")
    instance = fn.call("dx.op.rayQuery_CommittedInstanceIndex", 207, query, result="instance")
    results = [first_word, first_type, second_word, second_type,
               third_word, status, distance_bits, primitive,
               instance, m.ci(0x5251), m.ci(0), m.ci(0)]
    output = fn.binary("output", tid, m.ci(48), 2)
    for group in range(3):
        address = output if group == 0 else fn.binary(
            f"output{group}", output, m.ci(16 * group), 0)
        fn.call("dx.op.bufferStore.i32", 69, dst, address, undef,
                *results[4 * group:4 * (group + 1)], m.byte(15))
    fn.ret()
    return m.encode(fn.encode())


def indirect_args_compute(mesh_x=1):
    """SM 6.6 compute shader writing a count word and DispatchMesh arguments."""
    m = Module("cs", minor=6)
    i, b, c, h = m.i32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.waveIsFirstLane", b, (i,)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
    ])
    resources = m.node(0, m.node(m.resource("args", "uav")), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1))
    fn = Function(m, 1)
    z = m.ci(0)
    undef = m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    first = fn.call("dx.op.waveIsFirstLane", 110, result="first")
    first_word = fn.inst(3, [("rel", first), i, 1], "first_word")
    args = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="args")
    count_offset = fn.binary("count_offset", tid, m.ci(4), 2)
    fn.call("dx.op.bufferStore.i32", 69, args, count_offset, undef,
            first_word, undef, undef, undef, m.byte(1))
    lane_offset = fn.binary("lane_offset", tid, m.ci(12), 2)
    arg_base = fn.binary("arg_base", lane_offset, m.ci(256), 0)
    mesh_x_word = first_word
    if mesh_x != 1:
        mesh_x_word = fn.binary("mesh_x_word", first_word, m.ci(mesh_x), 2)
    component_words = [mesh_x_word, first_word, first_word]
    for component in range(3):
        offset = arg_base if component == 0 else fn.binary(
            f"arg_offset{component}", arg_base, m.ci(4 * component), 0)
        fn.call("dx.op.bufferStore.i32", 69, args, offset, undef,
                component_words[component], undef, undef, undef, m.byte(1))
    fn.ret()
    return m.encode(fn.encode())


def image_store_compute():
    """One group writes the first four rows of an 8x8 RGBA8 UAV."""
    m = Module("cs")
    i, f32, b, c, h = m.i32, m.f32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.textureStore.f32", m.void,
         (i, h, i, i, i, f32, f32, f32, f32, c)),
    ])
    resources = m.node(0, m.node(m.resource("image", "uav", shape=2)), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1))
    fn = Function(m, 1)
    z = m.ci(0)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    image = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="image")
    x = fn.binary("x", tid, m.ci(7), 10)
    y = fn.binary("y", tid, m.ci(3), 8)
    fn.call("dx.op.textureStore.f32", 67, image, x, y, m.undef(i),
            m.cf(0.0), m.cf(1.0), m.cf(1.0), m.cf(1.0), m.byte(15))
    fn.ret()
    return m.encode(fn.encode())



def amplification_shader(negative=None, select=False):
    """SM 6.5 amplification shader writing a bounded groupshared payload."""
    m = Module("as", minor=5)
    i, b, c = m.i32, m.i1, m.i8
    payload = m.struct("struct.Payload", i, i, i) if select else m.struct("struct.Payload", i, i)
    payload_ptr = m.pointer(payload, 3)
    m.pointer(i, 3)
    shared = m.define("payload")
    m.symbols.append((shared, "payload"))
    m.declarations.append((7, payload_ptr, 0, 0, 3, 3, 0, 0, 0, 0, 0))
    entry = declare(m, [
        ("dx.op.groupId.i32", i, (i, i)),
        ("dx.op.flattenedThreadIdInGroup.i32", i, (i,)),
        ("dx.op.barrier", m.void, (i, i)),
        ("dx.op.dispatchMesh.struct.Payload", m.void, (i, i, i, i, payload_ptr)),
    ])
    init = m.undef(payload)
    declaration = list(m.declarations[0])
    declaration[3] = m.values[init] + 1
    m.declarations[0] = tuple(declaration)
    m.metadata_nodes(entry, threads=(1, 1, 1), amplification_state=12 if select else 8)
    fn = Function(m, 1)
    z, one = m.ci(0), m.ci(1)
    group = fn.call("dx.op.groupId.i32", 94, z, result="group")
    first = fn.binary("payload_first", group, one)
    address0 = fn.inst(43, [1, payload, ("rel", "payload"), ("rel", z), ("rel", z)], "payload0")
    fn.inst(44, [("rel", address0), ("rel", first), 4, 0])
    address1 = fn.inst(43, [1, payload, ("rel", "payload"), ("rel", z), ("rel", one)], "payload1")
    if select:
        # Surviving candidate groups zero and one use meshlet slots zero/one;
        # the final candidate is rejected below. Compare/select keeps dispatch
        # count generation scalar and branch-free in the bounded SSA profile.
        fn.inst(44, [("rel", address1), ("rel", group), 4, 0])
        address2 = fn.inst(43, [1, payload, ("rel", "payload"), ("rel", z), ("rel", m.ci(2))], "payload2")
        fn.inst(44, [("rel", address2), ("rel", z), 4, 0])
    else:
        cull_flag = one if negative == "cull" else z
        fn.inst(44, [("rel", address1), ("rel", cull_flag), 4, 0])
    fn.call("dx.op.barrier", 80, m.ci(9))
    if negative != "no-dispatch":
        count_x = m.ci(2)
        if select:
            rejected = fn.inst(28, [("rel", group), ("rel", m.ci(2)), 32], "rejected")
            count_x = fn.inst(29, [("rel", z), ("rel", one), ("rel", rejected)], "count_x")
        fn.call("dx.op.dispatchMesh.struct.Payload", 173, count_x, one, one, "payload")
    fn.ret()
    return m.encode(fn.encode())


def mesh_shader(negative=None, multi=False, payload_select=False):
    """SM 6.5 mesh shader consuming the payload and emitting one or two triangles."""
    m = Module("ms", minor=5)
    i, f32, b, c = m.i32, m.f32, m.i1, m.i8
    payload = m.struct("struct.Payload", i, i, i) if payload_select else m.struct("struct.Payload", i, i)
    payload_ptr = m.pointer(payload, 3)
    m.pointer(i, 3)
    entry = declare(m, [
        ("dx.op.setMeshOutputCounts", m.void, (i, i, i)),
        ("dx.op.emitIndices", m.void, (i, i, i, i, i)),
        ("dx.op.getMeshPayload.struct.Payload", payload_ptr, (i,)),
        ("dx.op.groupId.i32", i, (i, i)),
        ("dx.op.storeVertexOutput.f32", m.void, (i, i, i, c, f32, i)),
        ("dx.op.storePrimitiveOutput.i32", m.void, (i, i, i, c, i, i)),
    ])
    position = m.signature_element(0, "SV_Position", 3)
    color = m.signature_element(1, "COLOR", 0)
    primitive_id = m.signature_element(0, "SV_PrimitiveID", 10)
    # The signature helper defaults to float; rewrite the primitive signature to u32
    # by constructing it directly with the same public metadata layout.
    indices = m.node(m.integer(0))
    primitive_id = m.node(m.integer(0), m.string("SV_PrimitiveID"),
                          m.integer(5, m.i8), m.integer(10, m.i8), indices,
                          m.integer(1, m.i8), m.integer(1), m.integer(1, m.i8),
                          m.integer(0), m.integer(0, m.i8), 0)
    cull = m.node(m.integer(1), m.string("SV_CullPrimitive"),
                  m.integer(5, m.i8), m.integer(27, m.i8), indices,
                  m.integer(1, m.i8), m.integer(1), m.integer(1, m.i8),
                  m.integer(1), m.integer(0, m.i8), 0)
    max_vertices = 6 if multi else 3
    primitive_count = 2 if multi else 1
    m.metadata_nodes(entry, outputs=[position, color], primitive_outputs=[primitive_id, cull],
                     threads=(1, 1, 1),
                     mesh_state=((257 if negative == "max-vertices" else max_vertices), primitive_count,
                                 (3 if negative == "bad-topology" else 2), 12 if payload_select else 8))
    fn = Function(m, 1)
    z, one, two, three, four, five, six = (m.ci(x) for x in range(7))
    payload_pointer = fn.call("dx.op.getMeshPayload.struct.Payload", 170, result="payload_pointer")
    if negative == "early-output":
        fn.call("dx.op.storeVertexOutput.f32", 171, z, z, m.byte(0), m.cf(0.0), z)
    if negative != "missing-counts":
        fn.call("dx.op.setMeshOutputCounts", 168, six if multi else three, two if multi else one)
    if negative == "duplicate-counts":
        fn.call("dx.op.setMeshOutputCounts", 168, three, one)
    # Use the payload's first word as the primitive ID. The second word selects
    # culling in negative witnesses; the positive witness leaves it zero.
    address0 = fn.inst(43, [1, payload, ("rel", payload_pointer), ("rel", z), ("rel", z)], "payload0")
    primitive_value = fn.inst(20, [("rel", address0), i, 4, 0], "primitive_value")
    address1 = fn.inst(43, [1, payload, ("rel", payload_pointer), ("rel", z), ("rel", one)], "payload1")
    cull_value = fn.inst(20, [("rel", address1), i, 4, 0], "cull_value")
    if payload_select:
        address2 = fn.inst(43, [1, payload, ("rel", payload_pointer), ("rel", z), ("rel", two)], "payload2")
        zero_cull = fn.inst(20, [("rel", address2), i, 4, 0], "zero_cull")
        # word1 is the surviving meshlet slot; word2 remains zero in this
        # positive witness. XOR-like arithmetic is unnecessary because the
        # culling helper below only tests bit zero of the slot.
        meshlet_slot = cull_value
        cull_value = zero_cull
    positions = [
        (m.cf(-0.75), m.cf(-0.75)),
        (m.cf(0.0), m.cf(0.75)),
        (m.cf(0.75), m.cf(-0.75)),
    ]
    shades = [0.25, 0.5, 0.75]
    if multi:
        positions = [
            (m.cf(-0.9), m.cf(-0.7)),
            (m.cf(-0.55), m.cf(0.7)),
            (m.cf(-0.2), m.cf(-0.7)),
            (m.cf(0.2), m.cf(-0.7)),
            (m.cf(0.55), m.cf(0.7)),
            (m.cf(0.9), m.cf(-0.7)),
        ]
        shades = [0.25, 0.5, 0.75, 0.75, 0.5, 0.25]
    for vertex, (x, y) in enumerate(positions):
        for column, value in enumerate((x, y, m.cf(0.5), m.cf(1.0))):
            fn.call("dx.op.storeVertexOutput.f32", 171, z, z, m.byte(column), value, m.ci(vertex))
        shade = m.cf(shades[vertex])
        for column, value in enumerate((shade, shade, shade, m.cf(1.0))):
            fn.call("dx.op.storeVertexOutput.f32", 171, one, z, m.byte(column), value, m.ci(vertex))
    first_index = three if negative == "vertex-index" else z
    fn.call("dx.op.emitIndices", 169, z, first_index, one, two)
    fn.call("dx.op.storePrimitiveOutput.i32", 172, z, z, m.byte(0), primitive_value, z)
    if not multi:
        fn.call("dx.op.storePrimitiveOutput.i32", 172, one, z, m.byte(0), cull_value, z)
    if multi:
        fn.call("dx.op.emitIndices", 169, one, three, four, five)
        second_primitive = fn.binary("second_primitive", primitive_value, one)
        mesh_group = fn.call("dx.op.groupId.i32", 94, z, result="mesh_group")
        selector = meshlet_slot if payload_select else mesh_group
        inverse_group = fn.binary("inverse_group", one, selector, 1)
        first_cull = fn.binary("first_cull", cull_value, selector, 11)
        second_cull = fn.binary("second_cull", cull_value, inverse_group, 11)
        # Mesh group zero keeps primitive zero, while group one keeps
        # primitive one.
        fn.call("dx.op.storePrimitiveOutput.i32", 172, one, z, m.byte(0), first_cull, z)
        fn.call("dx.op.storePrimitiveOutput.i32", 172, z, z, m.byte(0), second_primitive, one)
        fn.call("dx.op.storePrimitiveOutput.i32", 172, one, z, m.byte(0), second_cull, one)
    fn.ret()
    return m.encode(fn.encode())


def wave_ops_compute():
    """SM 6.3 wave reductions and simultaneous PHI swap."""
    m = Module("cs", minor=3)
    i, b, c, h = m.i32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.waveIsFirstLane", b, (i,)),
        ("dx.op.waveGetLaneIndex", i, (i,)),
        ("dx.op.waveGetLaneCount", i, (i,)),
        ("dx.op.waveAnyTrue", b, (i, b)),
        ("dx.op.waveAllTrue", b, (i, b)),
        ("dx.op.waveActiveOp.i32", i, (i, i, c, c)),
        ("dx.op.waveActiveBit.i32", i, (i, i, c)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
    ])
    resources = m.node(0, m.node(m.resource("dst", "uav")), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(64, 1, 1),
                     flags=RAW_STRUCTURED_FLAG | WAVE_OPS_FLAG)
    fn = Function(m, 3)
    z, one, two, three = (m.ci(x) for x in range(4))
    seven = m.ci(7)
    thirty_two = m.ci(32)
    undef = m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    lane = fn.call("dx.op.waveGetLaneIndex", 111, result="lane")
    first = fn.call("dx.op.waveIsFirstLane", 110, result="first")
    count = fn.call("dx.op.waveGetLaneCount", 112, result="count")
    all_pred = fn.inst(28, [("rel", lane), ("rel", thirty_two), 36], "all_pred")
    any_pred = fn.inst(28, [("rel", lane), ("rel", m.ci(31)), 32], "any_pred")
    all_true = fn.call("dx.op.waveAllTrue", 114, all_pred, result="all_true")
    any_true = fn.call("dx.op.waveAnyTrue", 113, any_pred, result="any_true")
    all_false = fn.call("dx.op.waveAllTrue", 114, any_pred, result="all_false")
    impossible = fn.inst(28, [("rel", lane), ("rel", thirty_two), 32], "impossible")
    any_false = fn.call("dx.op.waveAnyTrue", 113, impossible, result="any_false")

    def as_word(name, value):
        return fn.inst(3, [("rel", value), i, 1], name)

    def packed(name, parts):
        total = parts[0]
        for n, part in enumerate(parts[1:], 1):
            shifted = fn.binary(f"{name}_shift{n}", part, m.ci(8 * n), 7)
            total = fn.binary(f"{name}_part{n}", total, shifted, 0)
        return total

    first_word = as_word("first_word", first)
    all_word = fn.binary("all_word", as_word("all_true_word", all_true),
                         fn.binary("all_false_bit", as_word("all_false_word", all_false), one, 7))
    any_word = fn.binary("any_word", as_word("any_true_word", any_true),
                         fn.binary("any_false_bit", as_word("any_false_word", any_false), one, 7))
    predicates = packed("predicates", [first_word, count, all_word, any_word])
    bit_input = fn.binary("bit_input", lane, thirty_two)
    band = fn.call("dx.op.waveActiveBit.i32", 120, bit_input, m.byte(0), result="band")
    bor = fn.call("dx.op.waveActiveBit.i32", 120, bit_input, m.byte(1), result="bor")
    bxor = fn.call("dx.op.waveActiveBit.i32", 120, first_word, m.byte(2), result="bxor")
    bits = packed("bits", [band, bor, bxor])
    product_value = fn.binary("product_value", first_word, one)
    product = fn.call("dx.op.waveActiveOp.i32", 119, product_value, m.byte(1), m.byte(1),
                      result="product")
    minimum = fn.call("dx.op.waveActiveOp.i32", 119, bit_input, m.byte(2), m.byte(1),
                      result="minimum")
    maximum = fn.call("dx.op.waveActiveOp.i32", 119, bit_input, m.byte(3), m.byte(1),
                      result="maximum")
    arithmetic = packed("arithmetic", [product, minimum, maximum])

    # Two visits to the loop header. On the backedge a and b are swapped
    # simultaneously. Sequential PHI assignment would produce 77 or 33,
    # whereas the correct swap produces 73.
    fn.inst(11, [1])
    a = fn.inst(16, [i, ("phi", three), 0, ("phi", "b"), 1], "a")
    b_value = fn.inst(16, [i, ("phi", seven), 0, ("phi", "a"), 1], "b")
    visits = fn.inst(16, [i, ("phi", z), 0, ("phi", "next_visit"), 1], "visits")
    next_visit = fn.binary("next_visit", visits, one)
    done = fn.inst(28, [("rel", next_visit), ("rel", two), 32], "done")
    fn.inst(11, [2, 1, ("rel", done)])
    encoded_a = fn.binary("encoded_a", a, m.ci(10), 2)
    swapped = fn.binary("swapped", encoded_a, b_value)
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    offset = fn.binary("offset", tid, m.ci(16), 2)
    fn.call("dx.op.bufferStore.i32", 69, dst, offset, undef,
            predicates, bits, arithmetic, swapped, m.byte(15))
    fn.ret()
    return m.encode(fn.encode())



def mesh_pixel():
    """SM 6.5 pass-through pixel shader for mesh-pipeline witnesses."""
    m = Module("ps", minor=5)
    i, f32, b, c = m.i32, m.f32, m.i1, m.i8
    entry = declare(m, [
        ("dx.op.loadInput.f32", f32, (i, i, i, c, i)),
        ("dx.op.storeOutput.f32", m.void, (i, i, i, c, f32)),
    ])
    position = m.signature_element(0, "SV_Position", 3)
    color = m.signature_element(1, "COLOR", 0)
    target = m.signature_element(0, "SV_Target", 16)
    m.metadata_nodes(entry, inputs=[position, color], outputs=[target])
    fn = Function(m, 1)
    z = m.ci(0)
    for column in range(4):
        value = fn.call("dx.op.loadInput.f32", 4, m.ci(1), z, m.byte(column), m.undef(i), result=f"c{column}")
        fn.call("dx.op.storeOutput.f32", 5, z, z, m.byte(column), value)
    fn.ret()
    return m.encode(fn.encode())



def mesh_primitive_pixel():
    """SM 6.5 pixel shader consuming flat SV_PrimitiveID and vertex COLOR."""
    m = Module("ps", minor=5)
    i, f32, b, c = m.i32, m.f32, m.i1, m.i8
    entry = declare(m, [
        ("dx.op.loadInput.f32", f32, (i, i, i, c, i)),
        ("dx.op.storeOutput.f32", m.void, (i, i, i, c, f32)),
    ])
    position = m.signature_element(0, "SV_Position", 3)
    color = m.signature_element(1, "COLOR", 0)
    indices = m.node(m.integer(0))
    primitive_input = m.node(m.integer(2), m.string("SV_PrimitiveID"),
                             m.integer(5, m.i8), m.integer(10, m.i8), indices,
                             m.integer(1, m.i8), m.integer(1), m.integer(1, m.i8),
                             m.integer(2), m.integer(0, m.i8), 0)
    target = m.signature_element(0, "SV_Target", 16)
    m.metadata_nodes(entry, inputs=[position, color, primitive_input], outputs=[target])
    fn = Function(m, 1)
    z, undef_i = m.ci(0), m.undef(i)
    raw_id = fn.call("dx.op.loadInput.f32", 4, m.ci(2), z, m.byte(0), undef_i,
                     result="raw_primitive_id")
    id_bits = fn.inst(3, [("rel", raw_id), i, 11], "primitive_id_bits")
    primitive = fn.inst(3, [("rel", id_bits), f32, 5], "primitive_id_float")
    scaled_primitive = fn.binary("scaled_primitive", primitive, m.cf(0.25), 2)
    shade = fn.call("dx.op.loadInput.f32", 4, m.ci(1), z, m.byte(0), undef_i, result="shade")
    for column, value in enumerate((scaled_primitive, shade, shade, m.cf(1.0))):
        fn.call("dx.op.storeOutput.f32", 5, z, z, m.byte(column), value)
    fn.ret()
    return m.encode(fn.encode())



def sm66_ops_compute():
    """SM 6.6 packed dot products, 32/64-bit atomics and SM 6.5 wave ops."""
    m = Module("cs", minor=6)
    i, b, c, h = m.i32, m.i1, m.i8, m.handle
    i64 = m.ty("i64", 7, 64)
    vec4 = m.ty(("vec4", i), 12, 4, i)
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.bufferLoad.i32", m.resret, (i, h, i, i)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
        ("dx.op.atomicBinOp.i32", i, (i, h, i, i, i, i, i)),
        ("dx.op.atomicBinOp.i64", i64, (i, h, i, i, i, i, i64)),
        ("dx.op.dot4AddI8Packed.i32", i, (i, i, i, i)),
        ("dx.op.dot4AddU8Packed.i32", i, (i, i, i, i)),
        ("dx.op.waveMatch.i32", vec4, (i, i)),
        ("dx.op.waveMultiPrefixOp.i32", i, (i, i, i, i, i, i, c, c)),
    ])
    resources = m.node(m.node(m.resource("src", "srv")),
                       m.node(m.resource("dst", "uav")), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG | WAVE_OPS_FLAG | (1 << 20))
    fn = Function(m, 1)
    z, undef = m.ci(0), m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    src = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="src")
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    input_offset = fn.binary("input_offset", tid, m.ci(16), 2)
    loaded = fn.call("dx.op.bufferLoad.i32", 68, src, input_offset, undef, result="loaded")
    x = fn.extract("x", loaded, 0)
    packed_a = fn.extract("packed_a", loaded, 1)
    packed_b = fn.extract("packed_b", loaded, 2)
    acc = fn.extract("acc", loaded, 3)
    dot_i = fn.call("dx.op.dot4AddI8Packed.i32", 163, packed_a, packed_b, acc, result="dot_i")
    dot_u = fn.call("dx.op.dot4AddU8Packed.i32", 164, packed_a, packed_b, acc, result="dot_u")
    match = fn.call("dx.op.waveMatch.i32", 165, x, result="match")
    match0 = fn.inst(6, [("rel", match), ("rel", z)], "match0")
    prefix = fn.call("dx.op.waveMultiPrefixOp.i32", 166, x,
                     m.ci(0xffffffff), z, z, z, m.byte(0), m.byte(0), result="prefix")
    old32 = fn.call("dx.op.atomicBinOp.i32", 78, dst, z, m.ci(4096), undef, undef,
                    m.ci(1), result="old32")
    old64 = fn.call("dx.op.atomicBinOp.i64", 78, dst, z, m.ci(4104), undef, undef,
                    m.constant(i64, 1), result="old64")
    old64_low = fn.inst(3, [("rel", old64), i, 0], "old64_low")
    output = fn.binary("output", tid, m.ci(32), 2)
    first = [dot_i, dot_u, match0, prefix]
    second = [old32, old64_low, z, x]
    for group, values in enumerate((first, second)):
        address = output if group == 0 else fn.binary("output1", output, m.ci(16))
        fn.call("dx.op.bufferStore.i32", 69, dst, address, undef, *values, m.byte(15))
    fn.ret()
    return m.encode(fn.encode())


def scalar_cast_compute():
    """SM 6.1 numeric conversion and signed division with dynamic operands."""
    m = Module("cs", minor=1)
    i, f32, b, c, h = m.i32, m.f32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.bufferLoad.i32", m.resret, (i, h, i, i)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
    ])
    resources = m.node(m.node(m.resource("src", "srv")),
                       m.node(m.resource("dst", "uav")), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG)
    fn = Function(m, 1)
    z, undef = m.ci(0), m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    src = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="src")
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    offset = fn.binary("offset", tid, m.ci(16), 2)
    loaded = fn.call("dx.op.bufferLoad.i32", 68, src, offset, undef, result="loaded")
    bits = fn.extract("bits", loaded, 0)
    value = fn.inst(3, [("rel", bits), f32, 11], "float_value")
    unsigned = fn.inst(3, [("rel", value), i, 3], "unsigned")
    signed = fn.inst(3, [("rel", value), i, 4], "signed")
    numerator = fn.extract("numerator", loaded, 1)
    denominator = fn.extract("denominator", loaded, 2)
    quotient = fn.binary("quotient", numerator, denominator, 4)
    fn.call("dx.op.bufferStore.i32", 69, dst, offset, undef,
            unsigned, signed, quotient, undef, m.byte(7))
    fn.ret()
    return m.encode(fn.encode())


def fma_compute():
    """SM 6.0 double-precision fused multiply-add with dynamic bit patterns."""
    m = Module("cs")
    i, b, c, h = m.i32, m.i1, m.i8, m.handle
    double = m.ty("double", 4)
    split = m.struct("dx.types.splitdouble", i, i)
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.bufferLoad.i32", m.resret, (i, h, i, i)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
        ("dx.op.makeDouble.f64", double, (i, i, i)),
        ("dx.op.tertiary.f64", double, (i, double, double, double)),
        ("dx.op.splitDouble.f64", split, (i, double)),
    ])
    resources = m.node(m.node(m.resource("src", "srv")),
                       m.node(m.resource("dst", "uav")), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG | DOUBLE_PRECISION_FLAG | DOUBLE_EXTENSIONS_FLAG)
    fn = Function(m, 1)
    z, undef = m.ci(0), m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    src = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="src")
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    offset = fn.binary("offset", tid, m.ci(32), 2)
    # Each lane owns 32 input bytes (three double bit patterns followed by
    # two padding words for legacy BufferLoad), and writes eight output bytes.
    operands = []
    for index, name in enumerate(("a", "b", "c")):
        address = fn.binary(f"{name}_offset", offset, m.ci(index * 8))
        loaded = fn.call("dx.op.bufferLoad.i32", 68, src, address, undef,
                         result=f"{name}_words")
        low = fn.extract(f"{name}_low", loaded, 0)
        high = fn.extract(f"{name}_high", loaded, 1)
        operands.append(fn.call("dx.op.makeDouble.f64", 101, low, high, result=name))
    result = fn.call("dx.op.tertiary.f64", 47, *operands, result="result")
    halves = fn.call("dx.op.splitDouble.f64", 102, result, result="halves")
    low = fn.extract("result_low", halves, 0)
    high = fn.extract("result_high", halves, 1)
    output = fn.binary("output", tid, m.ci(8), 2)
    fn.call("dx.op.bufferStore.i32", 69, dst, output, undef,
            low, high, undef, undef, m.byte(3))
    fn.ret()
    return m.encode(fn.encode())


def scalar_ops_compute():
    """SM 6.0 scalar arithmetic/bit operations with dynamically loaded inputs."""
    m = Module("cs")
    i, f32, b, c, h = m.i32, m.f32, m.i1, m.i8, m.handle
    entry = declare(m, [
        ("dx.op.threadId.i32", i, (i, i)),
        ("dx.op.createHandle", h, (i, c, i, i, b)),
        ("dx.op.bufferLoad.i32", m.resret, (i, h, i, i)),
        ("dx.op.bufferStore.i32", m.void, (i, h, i, i, i, i, i, i, c)),
        ("dx.op.unary.i32", i, (i, i)),
        ("dx.op.unaryBits.i32", i, (i, i)),
        ("dx.op.unary.f32", f32, (i, f32)),
        ("dx.op.tertiary.f32", f32, (i, f32, f32, f32)),
        ("dx.op.tertiary.i32", i, (i, i, i, i)),
        ("dx.op.dot2.f32", f32, (i, *([f32] * 4))),
        ("dx.op.dot4.f32", f32, (i, *([f32] * 8))),
    ])
    resources = m.node(m.node(m.resource("src", "srv")),
                       m.node(m.resource("dst", "uav")), 0, 0)
    m.metadata_nodes(entry, resources=resources, threads=(32, 1, 1),
                     flags=RAW_STRUCTURED_FLAG)
    fn = Function(m, 1)
    z, undef = m.ci(0), m.undef(i)
    tid = fn.call("dx.op.threadId.i32", 93, z, result="tid")
    src = fn.call("dx.op.createHandle", 57, m.byte(0), z, z, m.cb(0), result="src")
    dst = fn.call("dx.op.createHandle", 57, m.byte(1), z, z, m.cb(0), result="dst")
    offset = fn.binary("offset", tid, m.ci(16), 2)
    loaded = fn.call("dx.op.bufferLoad.i32", 68, src, offset, undef, result="loaded")
    x = fn.extract("x", loaded, 0)

    def input_float(name, component):
        bits = fn.extract(f"{name}_bits", loaded, component)
        return fn.inst(3, [("rel", bits), f32, 11], name)

    sat_input = input_float("sat_input", 1)
    frc_input = input_float("frc_input", 2)
    f = input_float("f", 3)

    def output_float(name, value):
        return fn.inst(3, [("rel", value), i, 11], name)

    reverse = fn.call("dx.op.unary.i32", 30, x, result="reverse")
    bitops = [fn.call("dx.op.unaryBits.i32", opcode, x, result=name)
              for opcode, name in ((31, "count"), (32, "low"), (33, "high"),
                                   (34, "signed_high"))]
    saturation = output_float("sat_word", fn.call(
        "dx.op.unary.f32", 7, sat_input, result="sat"))
    fraction = output_float("frc_word", fn.call(
        "dx.op.unary.f32", 22, frc_input, result="frc"))
    fmad = output_float("fmad_word", fn.call(
        "dx.op.tertiary.f32", 46, f, m.cf(2), m.cf(3), result="fmad"))
    imad = fn.call("dx.op.tertiary.i32", 48, x, m.ci(3), m.ci(7), result="imad")
    umad = fn.call("dx.op.tertiary.i32", 49, x, m.ci(3), m.ci(7), result="umad")
    dot2 = output_float("dot2_word", fn.call(
        "dx.op.dot2.f32", 54, f, m.cf(3), m.cf(2), m.cf(4), result="dot2"))
    dot4 = output_float("dot4_word", fn.call(
        "dx.op.dot4.f32", 56, f, m.cf(2), m.cf(3), m.cf(4),
        m.cf(5), m.cf(6), m.cf(7), m.cf(8), result="dot4"))

    # Each lane owns four input words and twelve output words.
    output = fn.binary("output", tid, m.ci(48), 2)
    results = [reverse, *bitops, saturation, fraction, fmad, imad, umad, dot2, dot4]
    for index in range(3):
        address = fn.binary(f"output{index}", output, m.ci(16 * index))
        fn.call("dx.op.bufferStore.i32", 69, dst, address, undef,
                *results[4 * index:4 * (index + 1)], m.byte(15))
    fn.ret()
    return m.encode(fn.encode())


def retail_digest(data):
    """RFC 1321 rounds with the DXBC retail length-word padding."""
    mask = 0xffffffff
    k = [int(2**32 * abs(math.sin(i + 1))) for i in range(64)]
    state = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476]
    whole = len(data) // 64 * 64
    tail = data[whole:] + b"\x80"
    if len(tail) > 56:
        final = tail.ljust(64, b"\0") + words(len(data) * 8) + bytes(56)
    else:
        final = (words(len(data) * 8) + tail).ljust(60, b"\0")
    padded = data[:whole] + final + words((len(data) * 2) | 1)
    for offset in range(0, len(padded), 64):
        block = struct.unpack_from("<16I", padded, offset)
        a, b, c, d = state
        for n in range(64):
            if n < 16:
                f, index, rotations = (b & c) | (~b & d), n, (7, 12, 17, 22)
            elif n < 32:
                f, index, rotations = (d & b) | (~d & c), (5*n + 1) % 16, (5, 9, 14, 20)
            elif n < 48:
                f, index, rotations = b ^ c ^ d, (3*n + 5) % 16, (4, 11, 16, 23)
            else:
                f, index, rotations = c ^ (b | ~d), (7*n) % 16, (6, 10, 15, 21)
            shift = rotations[n % 4]
            value = (a + f + block[index] + k[n]) & mask
            a, b, c, d = d, (b + ((value << shift) | (value >> (32 - shift)))) & mask, b, c
        state = [(old + new) & mask for old, new in zip(state, [a, b, c, d])]
    return words(*state)


def container(stage, bitcode, minor=0):
    payload = words((stage << 16) | 0x60 | minor, (24 + len(bitcode)) // 4)
    payload += b"DXIL" + words(0x100 | minor, 16, len(bitcode)) + bitcode
    data = words(1, 36 + 8 + len(payload), 1, 36) + b"DXIL" + words(len(payload)) + payload
    return b"DXBC" + retail_digest(data) + data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="check committed fixture bytes")
    args = parser.parse_args()
    outputs = {
        "compute.dxil": container(5, compute()),
        "vertex.dxil": container(1, graphics("vs")),
        "pixel.dxil": container(0, graphics("ps")),
        "structured.dxil": container(5, structured_compute(), minor=2),
        "structured-legacy.dxil": container(5, structured_legacy_compute()),
        "sampled-pixel.dxil": container(0, sampled_pixel()),
        "image-store.dxil": container(5, image_store_compute()),
        "wave-ops.dxil": container(5, wave_ops_compute(), minor=3),
        "scalar-cast.dxil": container(5, scalar_cast_compute(), minor=1),
        "fma.dxil": container(5, fma_compute()),
        "scalar-ops.dxil": container(5, scalar_ops_compute()),
        "amplification.dxil": container(14, amplification_shader(), minor=5),
        "amplification-cull.dxil": container(14, amplification_shader("cull"), minor=5),
        "mesh.dxil": container(13, mesh_shader(), minor=5),
        "mesh-pixel.dxil": container(0, mesh_pixel(), minor=5),
        "mesh-primitive-pixel.dxil": container(0, mesh_primitive_pixel(), minor=5),
        "mesh-multi.dxil": container(13, mesh_shader(multi=True), minor=5),
        "amplification-select.dxil": container(14, amplification_shader(select=True), minor=5),
        "mesh-payload-select.dxil": container(13, mesh_shader(multi=True, payload_select=True), minor=5),
        "bindless-pixel.dxil": container(0, bindless_pixel(), minor=6),
        "bad-bindless-nonuniform.dxil": container(0, bindless_pixel("nonuniform"), minor=6),
        "bad-bindless-heap-index.dxil": container(0, bindless_pixel("heap-index"), minor=6),
        "rayquery-compute.dxil": container(5, rayquery_compute(), minor=5),
        "rayquery-nonopaque-compute.dxil": container(5, rayquery_nonopaque_compute(), minor=5),
        "rayquery-multihit-compute.dxil": container(5, rayquery_multihit_compute(), minor=5),
        "indirect-args-compute.dxil": container(5, indirect_args_compute(), minor=6),
        "indirect-args-select-compute.dxil": container(5, indirect_args_compute(3), minor=6),
        "sm66-ops.dxil": container(5, sm66_ops_compute(), minor=6),
        "bad-mesh-max-vertices.dxil": container(13, mesh_shader("max-vertices"), minor=5),
        "bad-mesh-topology.dxil": container(13, mesh_shader("bad-topology"), minor=5),
        "bad-mesh-missing-counts.dxil": container(13, mesh_shader("missing-counts"), minor=5),
        "bad-mesh-duplicate-counts.dxil": container(13, mesh_shader("duplicate-counts"), minor=5),
        "bad-mesh-early-output.dxil": container(13, mesh_shader("early-output"), minor=5),
        "bad-mesh-vertex-index.dxil": container(13, mesh_shader("vertex-index"), minor=5),
        "bad-as-no-dispatch.dxil": container(14, amplification_shader("no-dispatch"), minor=5),
    }
    for error in ("abbrev", "phi", "loop", "opcode"):
        outputs[f"bad-{error}.dxil"] = container(5, compute(error))
    corrupted = bytearray(outputs["compute.dxil"])
    corrupted[4] ^= 1
    outputs["bad-digest.dxil"] = corrupted
    for name, content in outputs.items():
        path = HERE / name
        if args.check:
            if not path.is_file() or path.read_bytes() != content:
                raise SystemExit(f"{name} differs: regenerate fixtures")
        else:
            path.write_bytes(content)
    print(f"{len(outputs)} deterministic DXIL fixtures {'checked' if args.check else 'written'}")


if __name__ == "__main__":
    main()
