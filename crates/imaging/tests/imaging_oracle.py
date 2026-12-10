#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Generate original GIF/TIFF vectors using Python's independent byte layouts.

With --encoded DIR, Pillow independently checks Rust-produced images, with a
30 dB RGB PSNR threshold for the smooth quality-90 JPEG sample.
"""
import argparse
import math
from pathlib import Path
import struct
import zlib

VECTORS = Path(__file__).with_name('vectors')


def gif():
    width, height = 4, 8
    colors = [(0, 0, 0), (255, 0, 0), (0, 255, 0), (0, 0, 255)]
    encoded = bytearray(b'GIF89a' + struct.pack('<HHBBB', width, height, 0x81, 0, 0))
    encoded.extend(bytes(c for color in colors for c in color))
    canvas = [(0, 0, 0, 255)] * (width * height)
    frames = []
    for x, y, w, h, disposal, transparent, indices in [
        (0, 0, 4, 8, 1, False, [1 + (i // 4) % 3 for i in range(32)]),
        (1, 1, 2, 4, 3, True, [0, 2, 3, 0, 3, 2, 0, 1]),
        (0, 2, 2, 4, 2, False, [2]*8),
        (3, 0, 1, 4, 1, True, [3, 0, 3, 0]),
    ]:
        before = canvas[:]
        encoded.extend(bytes([0x21, 0xf9, 4, disposal*4 + transparent, 0, 0, 0, 0]))
        encoded.extend(struct.pack('<BHHHHB', 0x2c, x, y, w, h, 0x40))
        # Clear before each literal. Codes always occupy three bits.
        rows = [r for start, step in [(0, 8), (4, 8), (2, 4), (1, 2)] for r in range(start, h, step)]
        codes = [c for r in rows for i in indices[r*w:(r+1)*w] for c in (4, i)] + [5]
        packed = sum(code << (3*k) for k, code in enumerate(codes)).to_bytes((3*len(codes)+7)//8, 'little')
        encoded.extend(bytes([2, len(packed)]) + packed + b'\0')
        for r in range(h):
            for c in range(w):
                idx = indices[r*w+c]
                if not (transparent and idx == 0):
                    canvas[(r+y)*width+x+c] = colors[idx] + (255,)
        frames.append(bytes(c for pixel in canvas for c in pixel))
        if disposal==3:
            canvas = before
        elif disposal==2:
            for r in range(h):
                canvas[(r+y)*width+x:(r+y)*width+x+w] = [(0,0,0,255)]*w
    encoded.append(0x3b)
    return bytes(encoded), b''.join(frames)


def tiff(endian, compression, tiled):
    # Repeated rows give exact PackBits counts. Edge tiles retain their padding.
    w, h = 3, 3
    rows = [bytes([value]*9) for value in (20, 90, 170)]
    expected = bytes(c for row in (20, 90, 170) for _ in range(w) for c in (row,row,row,255))
    if tiled:
        chunks = [bytes([20]*6+[90]*6), bytes([20]*6+[90]*6), bytes([170]*6+[0]*6), bytes([170]*6+[0]*6)]
    else:
        chunks = [rows[0]+rows[1], rows[2]]
    def packbits(chunk):
        return bytes([len(chunk)-1])+chunk
    chunks = [packbits(chunk) if compression == 32773 else zlib.compress(chunk) if compression == 8 else chunk for chunk in chunks]
    tags = {256:(4,[w]), 257:(4,[h]), 258:(3,[8,8,8]), 259:(3,[compression]), 262:(3,[2]), 277:(3,[3]), 284:(3,[1])}
    if tiled:
        tags.update({322:(4,[2]),323:(4,[2]),324:(4,[0]*len(chunks)),325:(4,list(map(len,chunks)))})
        offset_tag=324
    else:
        tags.update({273:(4,[0]*len(chunks)),278:(4,[2]),279:(4,list(map(len,chunks)))})
        offset_tag=273
    length = 8+2+len(tags)*12+4
    for ty, values in tags.values():
        byte_len=len(values)*(2 if ty==3 else 4)
        if byte_len > 4:
            length+=byte_len
    positions=[]
    for chunk in chunks:
        positions.append(length);length+=len(chunk)
    tags[offset_tag]=(4,positions)
    ifd = bytearray(struct.pack(endian+'H', len(tags)))
    extra=bytearray()
    base=8+2+12*len(tags)+4
    for tag,(ty,values) in sorted(tags.items()):
        raw=struct.pack(endian+('H' if ty==3 else 'I')*len(values),*values)
        ifd.extend(struct.pack(endian+'HHI',tag,ty,len(values)))
        if len(raw) <=4:
            ifd.extend(raw.ljust(4,b'\0'))
        else:
            ifd.extend(struct.pack(endian+'I',base+len(extra)));extra.extend(raw)
    ifd.extend(b'\0'*4)
    return (b'II' if endian=='<' else b'MM')+struct.pack(endian+'HI',42,8)+ifd+extra+b''.join(chunks), expected


def generate(check):
    g, pixels = gif()
    data={'animated.gif':g, 'animated.rgba':pixels}
    for name,endian,comp,tiled in [('strip-le','<',1,False),('strip-be','>',32773,False),('tiles-le','<',8,True)]:
        encoded, expected=tiff(endian,comp,tiled)
        data[name+'.tiff']=encoded; data[name+'.rgba']=expected
    for name, content in data.items():
        path=VECTORS/name
        if check:
            assert path.read_bytes()==content, name
        else:
            path.write_bytes(content)


def verify_encoded(path):
    from PIL import Image
    raw=(path/'input.rgba').read_bytes()
    image=Image.frombytes('RGBA',(16,16),raw)
    for name in ('png','bmp','gif'):
        decoded=Image.open(path/f'encoded.{name}').convert('RGBA')
        assert decoded.tobytes()==raw, name
    decoded=Image.open(path/'encoded.jpg').convert('RGB').tobytes()
    expected=image.convert('RGB').tobytes()
    mse=sum((a-b)**2 for a,b in zip(decoded,expected))/len(expected)
    psnr=math.inf if mse==0 else 10*math.log10(255**2/mse)
    assert psnr>30, psnr
    sampled=Image.open(path/'encoded420.jpg').convert('RGB').tobytes()
    sampled_mse=sum((a-b)**2 for a,b in zip(sampled,expected))/len(expected)
    sampled_psnr=math.inf if sampled_mse==0 else 10*math.log10(255**2/sampled_mse)
    assert sampled_psnr>30, sampled_psnr
    assert Image.open(path/'dictionary.gif').convert('RGBA').tobytes()==(path/'dictionary.rgba').read_bytes()
    print(f'Pillow 4:2:0 JPEG PSNR {sampled_psnr:.3f} dB; large GIF dictionary exact')
    print(f'Pillow decoded PNG/BMP/GIF bit-exact; JPEG PSNR {psnr:.3f} dB')


if __name__=='__main__':
    parser=argparse.ArgumentParser(); parser.add_argument('--check',action='store_true'); parser.add_argument('--encoded',type=Path); args=parser.parse_args()
    generate(args.check)
    if args.encoded:
        verify_encoded(args.encoded)
