// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic WIC COM objects. ABI facts follow Microsoft's public WIC
//! interfaces, native pixel format GUIDs, container GUIDs and HRESULTs.
//! Only guest VFS files and bounded guest memory are consulted.

use super::ServicesState;
use crate::cpu::{CpuState, ExitReason};
use crate::imports::{ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
use std::collections::BTreeMap;
use std::sync::Arc;
use xenora_imaging::{Container, Image, PixelFormat, ScaleMode};

const S_OK: u64 = 0;
const S_FALSE: u64 = 1;
const E_NOTIMPL: u64 = 0x80004001;
const E_NOINTERFACE: u64 = 0x80004002;
const E_POINTER: u64 = 0x80004003;
const E_INVALIDARG: u64 = 0x80070057;
const E_OUTOFMEMORY: u64 = 0x8007000e;
const CLASS_E_NOAGGREGATION: u64 = 0x80040110;
const REGDB_E_CLASSNOTREG: u64 = 0x80040154;
const FILE_NOT_FOUND: u64 = 0x80070002;
const WRONG_STATE: u64 = 0x88982f04;
const NOT_INITIALIZED: u64 = 0x88982f0c;
const ALREADY_LOCKED: u64 = 0x88982f0d;
const FRAME_MISSING: u64 = 0x88982f62;
const BAD_IMAGE: u64 = 0x88982f60;
const BAD_HEADER: u64 = 0x88982f61;
const UNSUPPORTED_PIXEL_FORMAT: u64 = 0x88982f80;
const INSUFFICIENT_BUFFER: u64 = 0x88982f8c;
const MAX_INPUT: usize = xenora_imaging::MAX_INPUT_BYTES;
const MAX_PIXELS_BYTES: usize = xenora_imaging::MAX_IMAGE_BYTES;
const MAX_RESIDENT: usize = 256 * 1024 * 1024;
const MAX_OBJECTS: usize = 1024;
const MAX_DIMENSION: u32 = xenora_imaging::MAX_DIMENSION;

type Hr<T> = Result<T, u64>;
type Guid = [u8; 16];

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6],
        d[7],
    ]
}
const fn source_guid(a: u32) -> Guid {
    guid(
        a,
        0xa8f2,
        0x4877,
        [0xba, 0x0a, 0xfd, 0x2b, 0x66, 0x45, 0xfb, 0x94],
    )
}
const fn pixel_family(last: u8) -> Guid {
    guid(
        0x6fddc324,
        0x4e03,
        0x4bfe,
        [0xb1, 0x85, 0x3d, 0x77, 0x76, 0x8d, 0xc9, last],
    )
}
const FACTORY_CLASS: Guid = guid(
    0xcacaf262,
    0x9370,
    0x4615,
    [0xa1, 0x3b, 0x9f, 0x55, 0x39, 0xda, 0x4c, 0x0a],
);
const FACTORY2_CLASS: Guid = guid(
    0x317d06e8,
    0x5f24,
    0x433d,
    [0xbd, 0xf7, 0x79, 0xce, 0x68, 0xd8, 0xab, 0xc2],
);
const UNKNOWN: Guid = guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const FACTORY: Guid = guid(
    0xec5ec8a9,
    0xc395,
    0x4314,
    [0x9c, 0x77, 0x54, 0xd7, 0xa9, 0x35, 0xff, 0x70],
);
const FACTORY2: Guid = guid(
    0x7b816b45,
    0x1996,
    0x4476,
    [0xb1, 0x32, 0xde, 0x9e, 0x24, 0x7c, 0x8a, 0xf0],
);
const STREAM: Guid = guid(
    0x135ff860,
    0x22b7,
    0x4ddf,
    [0xb0, 0xf6, 0x21, 0x8f, 0x4f, 0x29, 0x9a, 0x43],
);
const ISTREAM: Guid = guid(0x0c, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const SEQUENTIAL_STREAM: Guid = guid(
    0x0c733a30,
    0x2a1c,
    0x11ce,
    [0xad, 0xe5, 0, 0xaa, 0, 0x44, 0x77, 0x3d],
);
const DECODER: Guid = guid(
    0x9edde9e7,
    0x8dee,
    0x47ea,
    [0x99, 0xdf, 0xe6, 0xfa, 0xf2, 0xed, 0x44, 0xbf],
);
const FRAME: Guid = guid(
    0x3b16811b,
    0x6a43,
    0x4ec9,
    [0xa8, 0x13, 0x3d, 0x93, 0x0c, 0x13, 0xb9, 0x40],
);
const SOURCE: Guid = source_guid(0x120);
const BITMAP: Guid = source_guid(0x121);
const LOCK: Guid = source_guid(0x123);
const CONVERTER: Guid = source_guid(0x301);
const SCALER: Guid = source_guid(0x302);
const CLIPPER: Guid = guid(
    0xe4fbcf03,
    0x223d,
    0x4e81,
    [0x93, 0x33, 0xd6, 0x35, 0x55, 0x6d, 0xd1, 0xb5],
);
const FLIP_ROTATOR: Guid = guid(
    0x5009834f,
    0x2d6a,
    0x41ce,
    [0x9e, 0x1b, 0x17, 0xc5, 0xaf, 0xf7, 0xa7, 0x82],
);
const ENCODER: Guid = guid(
    0x00000103,
    0xa8f2,
    0x4877,
    [0xba, 0x0a, 0xfd, 0x2b, 0x66, 0x45, 0xfb, 0x94],
);
const FRAME_ENCODE: Guid = guid(
    0x00000105,
    0xa8f2,
    0x4877,
    [0xba, 0x0a, 0xfd, 0x2b, 0x66, 0x45, 0xfb, 0x94],
);

fn format_guid(format: PixelFormat) -> Guid {
    match format {
        PixelFormat::Gray8 => pixel_family(8),
        PixelFormat::Bgr24 => pixel_family(12),
        PixelFormat::Rgb24 => pixel_family(13),
        PixelFormat::Bgr32 => pixel_family(14),
        PixelFormat::Bgra32 => pixel_family(15),
        PixelFormat::Pbgra32 => pixel_family(16),
        PixelFormat::Rgba32 => guid(
            0xf5c7ad2d,
            0x6a8d,
            0x43dd,
            [0xa7, 0xa8, 0xa2, 0x99, 0x35, 0x26, 0x1a, 0xe9],
        ),
    }
}

fn read_guid(memory: &GuestMemory, pointer: u64) -> Hr<Guid> {
    if pointer == 0 {
        return Err(E_POINTER);
    }
    let mut bytes = [0; 16];
    memory
        .read_bytes(pointer, &mut bytes)
        .map_err(|_| E_POINTER)?;
    Ok(bytes)
}

fn read_format(memory: &GuestMemory, pointer: u64) -> Hr<PixelFormat> {
    let id = read_guid(memory, pointer)?;
    [
        PixelFormat::Gray8,
        PixelFormat::Bgr24,
        PixelFormat::Rgb24,
        PixelFormat::Bgr32,
        PixelFormat::Bgra32,
        PixelFormat::Pbgra32,
        PixelFormat::Rgba32,
    ]
    .into_iter()
    .find(|format| format_guid(*format) == id)
    .ok_or(UNSUPPORTED_PIXEL_FORMAT)
}

fn container_guid(container: Container) -> Guid {
    match container {
        Container::Bmp => guid(
            0x0af1d87e,
            0xfcfe,
            0x4188,
            [0xbd, 0xeb, 0xa7, 0x90, 0x64, 0x71, 0xcb, 0xe3],
        ),
        Container::Png => guid(
            0x1b7cfaf4,
            0x713f,
            0x473c,
            [0xbb, 0xcd, 0x61, 0x37, 0x42, 0x5f, 0xae, 0xaf],
        ),
        Container::Jpeg => guid(
            0x19e4a5aa,
            0x5662,
            0x4fc5,
            [0xa0, 0xc0, 0x17, 0x58, 0x02, 0x8e, 0x10, 0x57],
        ),
        Container::Gif => guid(
            0x1f8a5601,
            0x7d4d,
            0x4cbd,
            [0x9c, 0x82, 0x1b, 0xc8, 0xd4, 0xee, 0xb9, 0xa5],
        ),
        Container::Tiff => guid(
            0x163bcc30,
            0xe2e9,
            0x4f0b,
            [0x96, 0x1d, 0xa3, 0xe9, 0xfd, 0xb7, 0x88, 0xa3],
        ),
        Container::Dds => guid(
            0x9967cb95,
            0x2e85,
            0x4ac8,
            [0x8c, 0xa2, 0x83, 0xd7, 0xcc, 0xd4, 0x25, 0xc9],
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Factory,
    Factory2,
    Stream,
    Decoder,
    Frame,
    Converter,
    Scaler,
    Clipper,
    FlipRotator,
    Encoder,
    FrameEncode,
    Bitmap,
    Lock,
}

struct Pixels {
    width: u32,
    height: u32,
    format: PixelFormat,
    bytes: Vec<u8>,
}

impl Pixels {
    fn layout(width: u32, height: u32, format: PixelFormat) -> Hr<(usize, usize)> {
        if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err(E_INVALIDARG);
        }
        let stride = width as usize * format.bytes_per_pixel();
        let size = stride
            .checked_mul(height as usize)
            .filter(|size| *size <= MAX_PIXELS_BYTES)
            .ok_or(E_INVALIDARG)?;
        if width as usize * height as usize * 4 > MAX_PIXELS_BYTES {
            return Err(E_INVALIDARG);
        }
        Ok((stride, size))
    }

    fn from_image(image: Image, format: PixelFormat) -> Hr<Self> {
        Self::layout(image.width, image.height, format)?;
        let bytes = image.pixels(format).map_err(|_| BAD_IMAGE)?;
        Ok(Self {
            width: image.width,
            height: image.height,
            format,
            bytes,
        })
    }

    fn image(&self) -> Hr<Image> {
        Image::from_pixels(
            self.width,
            self.height,
            self.format,
            self.stride(),
            &self.bytes,
        )
        .map_err(|_| BAD_IMAGE)
    }

    fn converted(&self, format: PixelFormat) -> Hr<Self> {
        if self.format == format {
            return Ok(Self {
                width: self.width,
                height: self.height,
                format,
                bytes: self.bytes.clone(),
            });
        }
        Self::from_image(self.image()?, format)
    }

    fn stride(&self) -> usize {
        self.width as usize * self.format.bytes_per_pixel()
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl Rect {
    fn read(memory: &GuestMemory, pointer: u64, pixels: &Pixels) -> Hr<Self> {
        if pointer == 0 {
            return Ok(Self {
                x: 0,
                y: 0,
                width: pixels.width as usize,
                height: pixels.height as usize,
            });
        }
        let mut bytes = [0; 16];
        memory
            .read_bytes(pointer, &mut bytes)
            .map_err(|_| E_POINTER)?;
        let [x, y, width, height] = std::array::from_fn(|i| {
            i32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().expect("rectangle field"))
        });
        if x < 0
            || y < 0
            || width <= 0
            || height <= 0
            || x as u64 + width as u64 > pixels.width as u64
            || y as u64 + height as u64 > pixels.height as u64
        {
            return Err(E_INVALIDARG);
        }
        Ok(Self {
            x: x as usize,
            y: y as usize,
            width: width as usize,
            height: height as usize,
        })
    }

    fn row_range(self, pixels: &Pixels, row: usize) -> std::ops::Range<usize> {
        let bpp = pixels.format.bytes_per_pixel();
        let start = (self.y + row) * pixels.stride() + self.x * bpp;
        start..start + self.width * bpp
    }
}

struct Stream {
    bytes: Arc<Vec<u8>>,
    position: usize,
    memory: Option<(u64, usize)>,
}
impl Stream {
    // Encoders replace the snapshot and shrink its logical extent at commit.
    // Embedded images at a nonzero stream offset are not supported.
    fn encoder_target(&self) -> Hr<(u64, usize)> {
        let target = self.memory.ok_or(E_NOTIMPL)?;
        if self.position != 0 {
            return Err(WRONG_STATE);
        }
        Ok(target)
    }
}
struct BitmapLock {
    parent: u64,
    rect: Rect,
    flags: u32,
    buffer: u64,
    stride: usize,
    format: PixelFormat,
}

struct Encoder {
    container: Container,
    stream: Option<u64>,
    frame: Option<u64>,
    encoded: Option<Vec<u8>>,
    committed: bool,
}
struct FrameEncode {
    parent: u64,
    initialized: bool,
    committed: bool,
    width: u32,
    height: u32,
    format: Option<PixelFormat>,
    pixels: Vec<u8>,
    rows: u32,
}
enum Data {
    Empty,
    Stream(Stream),
    Decoder(Container, Vec<Arc<Pixels>>),
    Encoder(Encoder),
    FrameEncode(FrameEncode),
    Pixels(Arc<Pixels>),
    Lock(BitmapLock),
}

struct Object {
    kind: Kind,
    refs: u32,
    data: Data,
}

impl Object {
    fn supports(&self, iid: Guid) -> bool {
        if iid == UNKNOWN {
            return true;
        }
        match self.kind {
            Kind::Factory => iid == FACTORY,
            Kind::Factory2 => matches!(iid, FACTORY | FACTORY2),
            Kind::Stream => matches!(iid, STREAM | ISTREAM | SEQUENTIAL_STREAM),
            Kind::Decoder => iid == DECODER,
            Kind::Frame => matches!(iid, FRAME | SOURCE),
            Kind::Converter => matches!(iid, CONVERTER | SOURCE),
            Kind::Scaler => matches!(iid, SCALER | SOURCE),
            Kind::Clipper => matches!(iid, CLIPPER | SOURCE),
            Kind::FlipRotator => matches!(iid, FLIP_ROTATOR | SOURCE),
            Kind::Encoder => iid == ENCODER,
            Kind::FrameEncode => iid == FRAME_ENCODE,
            Kind::Bitmap => matches!(iid, BITMAP | SOURCE),
            Kind::Lock => iid == LOCK,
        }
    }

    fn size(&self) -> usize {
        match &self.data {
            Data::Stream(stream) => stream
                .memory
                .map_or(stream.bytes.len(), |(_, capacity)| capacity),
            Data::Decoder(_, frames) => frames.iter().map(|image| image.bytes.len()).sum(),
            Data::Pixels(image) => image.bytes.len(),
            Data::Encoder(encoder) => encoder.encoded.as_ref().map_or(0, Vec::len),
            Data::FrameEncode(frame) => frame.pixels.len(),
            Data::Lock(lock) => lock.stride * lock.rect.height,
            Data::Empty => 0,
        }
    }
}

#[derive(Default)]
pub(crate) struct WicState {
    heap: Option<u64>,
    objects: BTreeMap<u64, Option<Object>>,
    vtables: BTreeMap<Kind, Vec<u64>>,
}

impl WicState {
    fn object(&self, address: u64) -> Hr<&Object> {
        self.objects
            .get(&address)
            .and_then(Option::as_ref)
            .ok_or(WRONG_STATE)
    }
    fn object_mut(&mut self, address: u64) -> Hr<&mut Object> {
        self.objects
            .get_mut(&address)
            .and_then(Option::as_mut)
            .ok_or(WRONG_STATE)
    }
    fn budget(&self, bytes: usize) -> Hr<()> {
        let resident: usize = self.objects.values().flatten().map(Object::size).sum();
        if resident
            .checked_add(bytes)
            .is_none_or(|size| size > MAX_RESIDENT)
        {
            return Err(E_OUTOFMEMORY);
        }
        Ok(())
    }
    fn heap(&mut self, memory: &mut GuestMemory) -> Hr<u64> {
        if let Some(heap) = self.heap {
            return Ok(heap);
        }
        let heap = memory.create_private_heap(0).ok_or(E_OUTOFMEMORY)?;
        self.heap = Some(heap);
        Ok(heap)
    }
    fn create(&mut self, memory: &mut GuestMemory, kind: Kind, data: Data, output: u64) -> Hr<u64> {
        clear_output(memory, output)?;
        if self.objects.len() >= MAX_OBJECTS {
            return Err(E_OUTOFMEMORY);
        }
        let object = Object {
            kind,
            refs: 1,
            data,
        };
        self.budget(object.size())?;
        let heap = self.heap(memory)?;
        let table = self.vtables.get(&kind).ok_or(E_NOTIMPL)?;
        let address = memory
            .map_heap_allocation(heap, (table.len() + 1) * 8)
            .map_err(|_| E_OUTOFMEMORY)?;
        let mut bytes = Vec::with_capacity((table.len() + 1) * 8);
        bytes.extend_from_slice(&(address + 8).to_le_bytes());
        for entry in table {
            bytes.extend_from_slice(&entry.to_le_bytes());
        }
        if memory.write_bytes(address, &bytes).is_err()
            || memory.write_u64(output, address).is_err()
        {
            memory.release_heap_allocation(heap, address);
            return Err(E_POINTER);
        }
        self.objects.insert(address, Some(object));
        Ok(S_OK)
    }
    fn add_ref(&mut self, address: u64) -> Hr<u64> {
        let object = self.object_mut(address)?;
        object.refs = object.refs.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        Ok(u64::from(object.refs))
    }
    fn locks(&self, address: u64) -> impl Iterator<Item = &BitmapLock> {
        self.objects
            .values()
            .flatten()
            .filter_map(move |object| match &object.data {
                Data::Lock(lock) if lock.parent == address => Some(lock),
                _ => None,
            })
    }
    pub(super) fn bitmap_source(&self, address: u64) -> Option<(u32, u32, Vec<u8>)> {
        let image = self.pixels(address).ok()?.image().ok()?;
        Some((image.width, image.height, image.rgba))
    }
    pub(super) fn retain_bitmap_target(&mut self, address: u64) -> Option<(u32, u32, Vec<u8>)> {
        if self.object(address).ok()?.kind != Kind::Bitmap || self.locks(address).next().is_some() {
            return None;
        }
        let snapshot = self.bitmap_source(address)?;
        self.add_ref(address).ok()?;
        Some(snapshot)
    }
    pub(super) fn release_bitmap_target(&mut self, memory: &mut GuestMemory, address: u64) {
        let _ = self.release(memory, address);
    }
    pub(super) fn replace_bitmap_pixels(
        &mut self,
        address: u64,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    ) -> bool {
        if self.locks(address).next().is_some() {
            return false;
        }
        let Ok(object) = self.object_mut(address) else {
            return false;
        };
        if object.kind != Kind::Bitmap {
            return false;
        }
        let Data::Pixels(existing) = &object.data else {
            return false;
        };
        if existing.width != width || existing.height != height {
            return false;
        }
        let Ok(updated) = Pixels::from_image(
            Image {
                width,
                height,
                rgba: pixels,
            },
            existing.format,
        ) else {
            return false;
        };
        object.data = Data::Pixels(Arc::new(updated));
        true
    }
    fn pixels(&self, address: u64) -> Hr<&Pixels> {
        if self.locks(address).any(|lock| lock.flags & 2 != 0) {
            return Err(ALREADY_LOCKED);
        }
        self.pixel_metadata(address)
    }
    fn pixel_metadata(&self, address: u64) -> Hr<&Pixels> {
        match &self.object(address)?.data {
            Data::Pixels(pixels) => Ok(pixels),
            Data::Empty => Err(NOT_INITIALIZED),
            _ => Err(E_INVALIDARG),
        }
    }
    fn initialize(&mut self, address: u64, data: Data) -> Hr<u64> {
        if !matches!(self.object(address)?.data, Data::Empty) {
            return Err(WRONG_STATE);
        }
        let candidate = Object {
            kind: self.object(address)?.kind,
            refs: 1,
            data,
        };
        self.budget(candidate.size())?;
        self.object_mut(address)?.data = candidate.data;
        Ok(S_OK)
    }
    fn release(&mut self, memory: &mut GuestMemory, address: u64) -> Hr<u64> {
        let object = self.object_mut(address)?;
        object.refs -= 1;
        if object.refs != 0 {
            return Ok(u64::from(object.refs));
        }
        let object = self
            .objects
            .get_mut(&address)
            .and_then(Option::take)
            .ok_or(WRONG_STATE)?;
        match &object.data {
            Data::Encoder(encoder) => {
                if let Some(stream) = encoder.stream {
                    self.release(memory, stream)?;
                }
            }
            Data::FrameEncode(frame) => {
                self.release(memory, frame.parent)?;
            }
            _ => {}
        }
        if let Data::Lock(lock) = object.data {
            let writeback = (|| {
                if lock.flags & 2 == 0 {
                    return Ok(());
                }
                let Data::Pixels(pixels) = &mut self.object_mut(lock.parent)?.data else {
                    return Err(WRONG_STATE);
                };
                let pixels = Arc::get_mut(pixels).ok_or(WRONG_STATE)?;
                let mut bytes = vec![0; lock.stride * lock.rect.height];
                memory
                    .read_bytes(lock.buffer, &mut bytes)
                    .map_err(|_| E_POINTER)?;
                for row in 0..lock.rect.height {
                    let range = lock.rect.row_range(pixels, row);
                    pixels.bytes[range]
                        .copy_from_slice(&bytes[row * lock.stride..(row + 1) * lock.stride]);
                }
                Ok(())
            })();
            if let Some(heap) = self.heap {
                memory.release_heap_allocation(heap, lock.buffer);
            }
            self.release(memory, lock.parent)?;
            if let Err(error) = writeback {
                // Release returns a reference count; a failed writeback must
                // still retire the lock and parent reference.
                eprintln!("WIC bitmap lock writeback failed (HRESULT {error:#x})");
            }
        }
        Ok(0)
    }
}

fn clear_output(memory: &mut GuestMemory, output: u64) -> Hr<()> {
    if output == 0 {
        return Err(E_POINTER);
    }
    memory.write_u64(output, 0).map_err(|_| E_POINTER)
}

fn write_bytes(memory: &mut GuestMemory, output: u64, value: &[u8]) -> Hr<u64> {
    if output == 0 {
        return Err(E_POINTER);
    }
    memory.write_bytes(output, value).map_err(|_| E_POINTER)?;
    Ok(S_OK)
}

fn output_u32(memory: &mut GuestMemory, output: u64, value: u32) -> Hr<u64> {
    write_bytes(memory, output, &value.to_le_bytes())
}

fn output_pair(memory: &mut GuestMemory, a: u64, b: u64, first: &[u8], second: &[u8]) -> Hr<u64> {
    if a == 0 || b == 0 {
        return Err(E_POINTER);
    }
    memory.check_write(a, first.len()).map_err(|_| E_POINTER)?;
    memory.check_write(b, second.len()).map_err(|_| E_POINTER)?;
    write_bytes(memory, a, first)?;
    write_bytes(memory, b, second)
}

fn guest_file(state: &ServicesState, memory: &GuestMemory, pointer: u64) -> Hr<Vec<u8>> {
    if pointer == 0 {
        return Err(E_POINTER);
    }
    let mut units = Vec::new();
    for offset in 0..260_u64 {
        let address = pointer.checked_add(offset * 2).ok_or(E_POINTER)?;
        let value = memory.read_u16(address).map_err(|_| E_POINTER)?;
        if value == 0 {
            let path = String::from_utf16(&units)
                .map_err(|_| E_INVALIDARG)?
                .replace('/', "\\")
                .to_lowercase();
            let suffix = path
                .strip_prefix("c:\\")
                .or_else(|| path.strip_prefix("p:\\"))
                .ok_or(E_INVALIDARG)?;
            if suffix.is_empty()
                || suffix.split('\\').any(|part| {
                    part.is_empty()
                        || part == "."
                        || part == ".."
                        || part.ends_with([' ', '.'])
                        || part.chars().any(|c| {
                            c.is_control() || matches!(c, ':' | '?' | '*' | '"' | '<' | '>' | '|')
                        })
                })
            {
                return Err(E_INVALIDARG);
            }
            let key = if path.starts_with("c:") {
                suffix
            } else {
                &path
            };
            let objects = state.objects.lock().expect("guest object state");
            let len = objects.drive_file_len(key).ok_or(FILE_NOT_FOUND)?;
            if len > MAX_INPUT as u64 {
                return Err(E_OUTOFMEMORY);
            }
            return objects.drive_file_bytes(key).ok_or(FILE_NOT_FOUND);
        }
        units.push(value);
    }
    Err(E_INVALIDARG)
}

fn guest_bytes(memory: &GuestMemory, pointer: u64, length: usize) -> Hr<Vec<u8>> {
    if length == 0 || length > MAX_INPUT {
        return Err(E_INVALIDARG);
    }
    if pointer == 0 || !memory.can_read(pointer, length) {
        return Err(E_POINTER);
    }
    let mut bytes = vec![0; length];
    memory
        .read_bytes(pointer, &mut bytes)
        .map_err(|_| E_POINTER)?;
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Hr<Data> {
    let (container, frames) =
        xenora_imaging::decode_frames(bytes).map_err(|error| match error {
            xenora_imaging::Error::Limit => E_OUTOFMEMORY,
            xenora_imaging::Error::Unsupported(_) => E_NOTIMPL,
            xenora_imaging::Error::Truncated => BAD_HEADER,
            xenora_imaging::Error::Invalid(_) => BAD_IMAGE,
        })?;
    let pixels = frames
        .into_iter()
        .map(|image| Pixels::from_image(image, PixelFormat::Rgba32).map(Arc::new))
        .collect::<Hr<Vec<_>>>()?;
    Ok(Data::Decoder(container, pixels))
}

fn copy_pixels(
    pixels: &Pixels,
    memory: &mut GuestMemory,
    rect: Rect,
    stride: usize,
    size: usize,
    output: u64,
) -> Hr<u64> {
    let row_bytes = rect.width * pixels.format.bytes_per_pixel();
    if stride < row_bytes {
        return Err(E_INVALIDARG);
    }
    let required = stride
        .checked_mul(rect.height - 1)
        .and_then(|v| v.checked_add(row_bytes))
        .ok_or(E_INVALIDARG)?;
    if required > size {
        return Err(INSUFFICIENT_BUFFER);
    }
    if output == 0 {
        return Err(E_POINTER);
    }
    memory
        .check_write(output, required)
        .map_err(|_| E_POINTER)?;
    for row in 0..rect.height {
        let address = output.checked_add((row * stride) as u64).ok_or(E_POINTER)?;
        memory
            .write_bytes(address, &pixels.bytes[rect.row_range(pixels, row)])
            .map_err(|_| E_POINTER)?;
    }
    Ok(S_OK)
}

fn bitmap_from_memory(memory: &GuestMemory, args: &Win64Args) -> Hr<Data> {
    let width = args.rdx as u32;
    let height = args.r8 as u32;
    let format = read_format(memory, args.r9)?;
    let stride = argument(args, memory, 4)? as u32 as usize;
    let buffer_size = argument(args, memory, 5)? as u32 as usize;
    let pointer = argument(args, memory, 6)?;
    let (row, total) = Pixels::layout(width, height, format)?;
    if stride < row {
        return Err(E_INVALIDARG);
    }
    let required = stride
        .checked_mul(height as usize - 1)
        .and_then(|v| v.checked_add(row))
        .ok_or(E_INVALIDARG)?;
    if required > buffer_size {
        return Err(INSUFFICIENT_BUFFER);
    }
    if required > MAX_INPUT {
        return Err(E_INVALIDARG);
    }
    if pointer == 0 || !memory.can_read(pointer, required) {
        return Err(E_POINTER);
    }
    let mut bytes = vec![0; total];
    for y in 0..height as usize {
        memory
            .read_bytes(
                pointer + (y * stride) as u64,
                &mut bytes[y * row..(y + 1) * row],
            )
            .map_err(|_| E_POINTER)?;
    }
    Ok(Data::Pixels(Arc::new(Pixels {
        width,
        height,
        format,
        bytes,
    })))
}

fn argument(args: &Win64Args, memory: &GuestMemory, n: usize) -> Hr<u64> {
    args.get(n, memory).map_err(|_| E_POINTER)
}

fn factory(
    wic: &mut WicState,
    state: &ServicesState,
    memory: &mut GuestMemory,
    args: &Win64Args,
    slot: usize,
) -> Hr<u64> {
    match slot {
        3 => {
            let output = argument(args, memory, 5)?;
            clear_output(memory, output)?;
            if args.r9 as u32 & !0x80000000 != 0 || argument(args, memory, 4)? as u32 > 1 {
                return Err(E_INVALIDARG);
            }
            if args.r8 != 0 {
                read_guid(memory, args.r8)?;
            }
            let data = decode(&guest_file(state, memory, args.rdx)?)?;
            wic.create(memory, Kind::Decoder, data, output)
        }
        4 => {
            let output = argument(args, memory, 4)?;
            clear_output(memory, output)?;
            if args.r9 as u32 > 1 {
                return Err(E_INVALIDARG);
            }
            if args.r8 != 0 {
                read_guid(memory, args.r8)?;
            }
            let data = match &wic.object(args.rdx)?.data {
                Data::Stream(stream) => decode(&stream.bytes)?,
                Data::Empty => return Err(NOT_INITIALIZED),
                _ => return Err(E_INVALIDARG),
            };
            wic.create(memory, Kind::Decoder, data, output)
        }
        8 => {
            clear_output(memory, args.r9)?;
            let guid = read_guid(memory, args.rdx)?;
            if args.r8 != 0 {
                read_guid(memory, args.r8)?;
            }
            let container = [
                Container::Png,
                Container::Bmp,
                Container::Jpeg,
                Container::Gif,
            ]
            .into_iter()
            .find(|&c| container_guid(c) == guid)
            .ok_or(E_NOTIMPL)?;
            wic.create(
                memory,
                Kind::Encoder,
                Data::Encoder(Encoder {
                    container,
                    stream: None,
                    frame: None,
                    encoded: None,
                    committed: false,
                }),
                args.r9,
            )
        }
        12 => wic.create(memory, Kind::Clipper, Data::Empty, args.rdx),
        13 => wic.create(memory, Kind::FlipRotator, Data::Empty, args.rdx),
        10 => wic.create(memory, Kind::Converter, Data::Empty, args.rdx),
        11 => wic.create(memory, Kind::Scaler, Data::Empty, args.rdx),
        14 => wic.create(memory, Kind::Stream, Data::Empty, args.rdx),
        17 => {
            let output = argument(args, memory, 5)?;
            clear_output(memory, output)?;
            if argument(args, memory, 4)? as u32 > 2 {
                return Err(E_INVALIDARG);
            }
            let format = read_format(memory, args.r9)?;
            let width = args.rdx as u32;
            let height = args.r8 as u32;
            let (_, size) = Pixels::layout(width, height, format)?;
            wic.budget(size)?;
            let pixels = Pixels {
                width,
                height,
                format,
                bytes: vec![0; size],
            };
            wic.create(memory, Kind::Bitmap, Data::Pixels(Arc::new(pixels)), output)
        }
        18 => {
            clear_output(memory, args.r9)?;
            if args.r8 as u32 > 2 {
                return Err(E_INVALIDARG);
            }
            let pixels = wic.pixels(args.rdx)?;
            wic.budget(pixels.bytes.len())?;
            let pixels = pixels.converted(pixels.format)?;
            wic.create(
                memory,
                Kind::Bitmap,
                Data::Pixels(Arc::new(pixels)),
                args.r9,
            )
        }
        20 => {
            let output = argument(args, memory, 7)?;
            clear_output(memory, output)?;
            let data = bitmap_from_memory(memory, args)?;
            wic.create(memory, Kind::Bitmap, data, output)
        }
        _ => Err(E_NOTIMPL),
    }
}

fn stream(
    wic: &mut WicState,
    state: &ServicesState,
    memory: &mut GuestMemory,
    args: &Win64Args,
    slot: usize,
) -> Hr<u64> {
    if matches!(slot, 14..=16) {
        if !matches!(wic.object(args.rcx)?.data, Data::Empty) {
            return Err(WRONG_STATE);
        }
        let stream = match slot {
            14 => match &wic.object(args.rdx)?.data {
                Data::Stream(stream) => Stream {
                    bytes: Arc::clone(&stream.bytes),
                    position: stream.position,
                    memory: None,
                },
                Data::Empty => return Err(NOT_INITIALIZED),
                _ => return Err(E_NOTIMPL),
            },
            15 => {
                if args.r8 as u32 != 0x80000000 {
                    return Err(E_INVALIDARG);
                }
                Stream {
                    bytes: Arc::new(guest_file(state, memory, args.rdx)?),
                    position: 0,
                    memory: None,
                }
            }
            16 => Stream {
                bytes: Arc::new(guest_bytes(memory, args.rdx, args.r8 as u32 as usize)?),
                position: 0,
                memory: Some((args.rdx, args.r8 as u32 as usize)),
            },
            _ => return Err(E_NOTIMPL),
        };
        return wic.initialize(args.rcx, Data::Stream(stream));
    }
    if !matches!(slot, 3..=6 | 8 | 12) {
        return Err(E_NOTIMPL);
    }
    let Data::Stream(stream) = &mut wic.object_mut(args.rcx)?.data else {
        return Err(NOT_INITIALIZED);
    };
    match slot {
        3 => {
            let requested = args.r8 as u32 as usize;
            let available = stream.bytes.len().saturating_sub(stream.position);
            let count = available.min(requested);
            if args.r9 != 0 {
                memory.check_write(args.r9, 4).map_err(|_| E_POINTER)?;
            }
            if count != 0 {
                write_bytes(
                    memory,
                    args.rdx,
                    &stream.bytes[stream.position..stream.position + count],
                )?;
            }
            if args.r9 != 0 {
                output_u32(memory, args.r9, count as u32)?;
            }
            stream.position += count;
            Ok(if count == requested { S_OK } else { S_FALSE })
        }
        4 => {
            let (address, capacity) = stream.memory.ok_or(E_NOTIMPL)?;
            let requested = args.r8 as u32 as usize;
            let end = stream
                .position
                .checked_add(requested)
                .filter(|&end| end <= capacity)
                .ok_or(INSUFFICIENT_BUFFER)?;
            if args.r9 != 0 {
                memory.check_write(args.r9, 4).map_err(|_| E_POINTER)?;
            }
            if requested != 0 {
                let bytes = guest_bytes(memory, args.rdx, requested)?;
                let destination = address
                    .checked_add(stream.position as u64)
                    .ok_or(E_POINTER)?;
                memory
                    .check_write(address, capacity)
                    .map_err(|_| E_POINTER)?;
                write_bytes(memory, destination, &bytes)?;
                let target = Arc::make_mut(&mut stream.bytes);
                target.resize(target.len().max(end), 0);
                target[stream.position..end].copy_from_slice(&bytes);
                stream.position = end;
            }
            if args.r9 != 0 {
                output_u32(memory, args.r9, requested as u32)?;
            }
            Ok(S_OK)
        }
        6 => {
            let (address, capacity) = stream.memory.ok_or(E_NOTIMPL)?;
            let size = usize::try_from(args.rdx).map_err(|_| E_INVALIDARG)?;
            if size > capacity {
                return Err(INSUFFICIENT_BUFFER);
            }
            memory
                .check_write(address, capacity)
                .map_err(|_| E_POINTER)?;
            let bytes = Arc::make_mut(&mut stream.bytes);
            if size > bytes.len() {
                write_bytes(
                    memory,
                    address + bytes.len() as u64,
                    &vec![0; size - bytes.len()],
                )?;
            }
            bytes.resize(size, 0);
            Ok(S_OK)
        }
        8 if stream.memory.is_some() => Ok(S_OK),
        5 => {
            let base = match args.r8 as u32 {
                0 => 0,
                1 => stream.position as i128,
                2 => stream.bytes.len() as i128,
                _ => return Err(E_INVALIDARG),
            };
            let position = base + i128::from(args.rdx as i64);
            if position < 0 || position > MAX_INPUT as i128 {
                return Err(E_INVALIDARG);
            }
            if args.r9 != 0 {
                write_bytes(memory, args.r9, &(position as u64).to_le_bytes())?;
            }
            stream.position = position as usize;
            Ok(S_OK)
        }
        12 => {
            if args.r8 as u32 != 1 {
                return Err(E_NOTIMPL);
            }
            // STATSTG Win64: name pointer, type, padded ULARGE_INTEGER size,
            // timestamps, mode, locks, CLSID, state bits and reserved.
            let mut stat = [0; 80];
            stat[8..12].copy_from_slice(&2_u32.to_le_bytes());
            stat[16..24].copy_from_slice(&(stream.bytes.len() as u64).to_le_bytes());
            write_bytes(memory, args.rdx, &stat)
        }
        _ => Err(E_NOTIMPL),
    }
}

fn decoder(wic: &mut WicState, memory: &mut GuestMemory, args: &Win64Args, slot: usize) -> Hr<u64> {
    let Data::Decoder(container, pixels) = &wic.object(args.rcx)?.data else {
        return Err(WRONG_STATE);
    };
    match slot {
        5 => write_bytes(memory, args.rdx, &container_guid(*container)),
        12 => output_u32(memory, args.rdx, pixels.len() as u32),
        13 => {
            clear_output(memory, args.r8)?;
            let pixels = Arc::clone(pixels.get(args.rdx as u32 as usize).ok_or(FRAME_MISSING)?);
            wic.create(memory, Kind::Frame, Data::Pixels(pixels), args.r8)
        }
        _ => Err(E_NOTIMPL),
    }
}

fn lock_bitmap(wic: &mut WicState, memory: &mut GuestMemory, args: &Win64Args) -> Hr<u64> {
    clear_output(memory, args.r9)?;
    let flags = args.r8 as u32;
    if flags == 0 || flags & !3 != 0 {
        return Err(E_INVALIDARG);
    }
    if wic
        .locks(args.rcx)
        .any(|lock| flags & 2 != 0 || lock.flags & 2 != 0)
    {
        return Err(ALREADY_LOCKED);
    }
    let pixels = wic.pixels(args.rcx)?;
    let rect = Rect::read(memory, args.rdx, pixels)?;
    let format = pixels.format;
    let stride = rect.width * format.bytes_per_pixel();
    let size = stride * rect.height;
    wic.budget(size)?;
    let mut bytes = Vec::with_capacity(size);
    for row in 0..rect.height {
        bytes.extend_from_slice(&pixels.bytes[rect.row_range(pixels, row)]);
    }
    if wic.object(args.rcx)?.refs == u32::MAX {
        return Err(E_OUTOFMEMORY);
    }
    let heap = wic.heap(memory)?;
    let buffer = memory
        .map_heap_allocation(heap, size)
        .map_err(|_| E_OUTOFMEMORY)?;
    let lock = BitmapLock {
        parent: args.rcx,
        rect,
        flags,
        buffer,
        stride,
        format,
    };
    let result = write_bytes(memory, buffer, &bytes)
        .and_then(|_| wic.create(memory, Kind::Lock, Data::Lock(lock), args.r9));
    if result.is_err() {
        memory.release_heap_allocation(heap, buffer);
    } else {
        wic.add_ref(args.rcx)?;
    }
    result
}

fn source(
    wic: &mut WicState,
    memory: &mut GuestMemory,
    args: &Win64Args,
    kind: Kind,
    slot: usize,
) -> Hr<u64> {
    if slot == 8 {
        match kind {
            Kind::Converter => {
                if !matches!(wic.object(args.rcx)?.data, Data::Empty) {
                    return Err(WRONG_STATE);
                }
                let format = read_format(memory, args.r8)?;
                let palette = argument(args, memory, 4)?;
                let alpha = f64::from_bits(argument(args, memory, 5)?);
                let translation = argument(args, memory, 6)? as u32;
                if args.r9 as u32 != 0
                    || palette != 0
                    || !alpha.is_finite()
                    || !(0.0..=100.0).contains(&alpha)
                    || translation > 12
                {
                    return Err(E_NOTIMPL);
                }
                let source = wic.pixels(args.rdx)?;
                let (_, size) = Pixels::layout(source.width, source.height, format)?;
                wic.budget(size)?;
                let pixels = source.converted(format)?;
                return wic.initialize(args.rcx, Data::Pixels(Arc::new(pixels)));
            }
            Kind::Scaler => {
                if !matches!(wic.object(args.rcx)?.data, Data::Empty) {
                    return Err(WRONG_STATE);
                }
                let mode = match argument(args, memory, 4)? as u32 {
                    0 => ScaleMode::Nearest,
                    1 => ScaleMode::Linear,
                    2 => ScaleMode::Cubic,
                    3 => ScaleMode::Fant,
                    _ => return Err(E_NOTIMPL),
                };
                let source = wic.pixels(args.rdx)?;
                let width = args.r8 as u32;
                let height = args.r9 as u32;
                let (_, size) = Pixels::layout(width, height, source.format)?;
                wic.budget(size)?;
                let image = source
                    .image()?
                    .scale(width, height, mode)
                    .map_err(|_| E_INVALIDARG)?;
                let pixels = Pixels::from_image(image, source.format)?;
                return wic.initialize(args.rcx, Data::Pixels(Arc::new(pixels)));
            }
            Kind::Clipper | Kind::FlipRotator => {
                if !matches!(wic.object(args.rcx)?.data, Data::Empty) {
                    return Err(WRONG_STATE);
                }
                let source = wic.pixels(args.rdx)?;
                let image = source.image()?;
                let image = if kind == Kind::Clipper {
                    if args.r8 == 0 {
                        return Err(E_POINTER);
                    }
                    let rect = Rect::read(memory, args.r8, source)?;
                    image.clip(
                        rect.x as u32,
                        rect.y as u32,
                        rect.width as u32,
                        rect.height as u32,
                    )
                } else {
                    image.flip_rotate(args.r8 as u32)
                }
                .map_err(|_| E_INVALIDARG)?;
                let pixels = Pixels::from_image(image, source.format)?;
                return wic.initialize(args.rcx, Data::Pixels(Arc::new(pixels)));
            }
            Kind::Bitmap => return lock_bitmap(wic, memory, args),
            _ => return Err(E_NOTIMPL),
        }
    }
    if kind == Kind::Converter && slot == 9 {
        let from = read_format(memory, args.rdx);
        let to = read_format(memory, args.r8);
        if matches!(from, Err(E_POINTER)) || matches!(to, Err(E_POINTER)) {
            return Err(E_POINTER);
        }
        return output_u32(memory, args.r9, u32::from(from.is_ok() && to.is_ok()));
    }
    if !matches!(slot, 3..=7) {
        return Err(E_NOTIMPL);
    }
    let pixels = if slot == 7 {
        wic.pixels(args.rcx)?
    } else {
        wic.pixel_metadata(args.rcx)?
    };
    match slot {
        3 => output_pair(
            memory,
            args.rdx,
            args.r8,
            &pixels.width.to_le_bytes(),
            &pixels.height.to_le_bytes(),
        ),
        4 => write_bytes(memory, args.rdx, &format_guid(pixels.format)),
        5 => output_pair(
            memory,
            args.rdx,
            args.r8,
            &96_f64.to_le_bytes(),
            &96_f64.to_le_bytes(),
        ),
        7 => {
            let rect = Rect::read(memory, args.rdx, pixels)?;
            let output = argument(args, memory, 4)?;
            copy_pixels(
                pixels,
                memory,
                rect,
                args.r8 as u32 as usize,
                args.r9 as u32 as usize,
                output,
            )
        }
        _ => Err(E_NOTIMPL),
    }
}

fn lock_method(
    wic: &WicState,
    memory: &mut GuestMemory,
    args: &Win64Args,
    slot: usize,
    mta: bool,
) -> Hr<u64> {
    let Data::Lock(lock) = &wic.object(args.rcx)?.data else {
        return Err(WRONG_STATE);
    };
    match slot {
        3 => output_pair(
            memory,
            args.rdx,
            args.r8,
            &(lock.rect.width as u32).to_le_bytes(),
            &(lock.rect.height as u32).to_le_bytes(),
        ),
        4 => output_u32(memory, args.rdx, lock.stride as u32),
        5 if mta => Err(E_NOTIMPL),
        5 => output_pair(
            memory,
            args.rdx,
            args.r8,
            &((lock.stride * lock.rect.height) as u32).to_le_bytes(),
            &lock.buffer.to_le_bytes(),
        ),
        6 => write_bytes(memory, args.rdx, &format_guid(lock.format)),
        _ => Err(E_NOTIMPL),
    }
}

fn method(
    wic: &mut WicState,
    state: &ServicesState,
    memory: &mut GuestMemory,
    args: &Win64Args,
    kind: Kind,
    slot: usize,
    mta: bool,
) -> Hr<u64> {
    if slot == 0 {
        clear_output(memory, args.r8)?;
    }
    if wic.object(args.rcx)?.kind != kind {
        return Err(E_INVALIDARG);
    }
    match slot {
        0 => {
            let iid = read_guid(memory, args.rdx)?;
            if !wic.object(args.rcx)?.supports(iid) {
                return Err(E_NOINTERFACE);
            }
            wic.add_ref(args.rcx)?;
            write_bytes(memory, args.r8, &args.rcx.to_le_bytes())
        }
        1 => wic.add_ref(args.rcx),
        2 => wic.release(memory, args.rcx),
        _ => match kind {
            Kind::Factory | Kind::Factory2 => factory(wic, state, memory, args, slot),
            Kind::Stream => stream(wic, state, memory, args, slot),
            Kind::Decoder => decoder(wic, memory, args, slot),
            Kind::Frame
            | Kind::Converter
            | Kind::Scaler
            | Kind::Clipper
            | Kind::FlipRotator
            | Kind::Bitmap => source(wic, memory, args, kind, slot),
            Kind::Encoder => encode_method(wic, memory, args, slot),
            Kind::FrameEncode => frame_encode_method(wic, memory, args, slot),
            Kind::Lock => lock_method(wic, memory, args, slot, mta),
        },
    }
}

pub(super) fn activate(
    context: &mut ServiceContext<'_>,
    class: &Guid,
    iid: &Guid,
    outer: u64,
    class_context: u32,
    output: u64,
) -> Option<i32> {
    let kind = match *class {
        FACTORY_CLASS => Kind::Factory,
        FACTORY2_CLASS => Kind::Factory2,
        _ => return None,
    };
    let result = if outer != 0 {
        Err(CLASS_E_NOAGGREGATION)
    } else if class_context & 1 == 0 {
        Err(REGDB_E_CLASSNOTREG)
    } else if !(matches!(*iid, FACTORY | UNKNOWN) || kind == Kind::Factory2 && *iid == FACTORY2) {
        Err(E_NOINTERFACE)
    } else {
        context.state.wic.lock().expect("WIC state").create(
            context.memory,
            kind,
            Data::Empty,
            output,
        )
    };
    Some(result.unwrap_or_else(|hr| hr) as i32)
}

pub(crate) fn wic_create_imaging_factory(
    context: &mut ServiceContext<'_>,
    sdk_version: u32,
    output: u64,
) -> Result<i32, ExitReason> {
    let mut wic = context.state.wic.lock().expect("WIC state");
    let result = clear_output(context.memory, output).and_then(|()| {
        let kind = match sdk_version {
            0x0236 => Kind::Factory,
            0x0237 => Kind::Factory2,
            _ => return Err(E_INVALIDARG),
        };
        wic.create(context.memory, kind, Data::Empty, output)
    });
    Ok(result.unwrap_or_else(|hr| hr) as i32)
}

pub(crate) fn wic_convert_bitmap_source(
    context: &mut ServiceContext<'_>,
    format: u64,
    input: u64,
    output: u64,
) -> Result<i32, ExitReason> {
    let mut wic = context.state.wic.lock().expect("WIC state");
    let result = (|| {
        clear_output(context.memory, output)?;
        let format = read_format(context.memory, format)?;
        let pixels = wic.pixels(input)?;
        if pixels.format == format {
            wic.add_ref(input)?;
            return write_bytes(context.memory, output, &input.to_le_bytes());
        }
        let (_, size) = Pixels::layout(pixels.width, pixels.height, format)?;
        wic.budget(size)?;
        let pixels = pixels.converted(format)?;
        wic.create(
            context.memory,
            Kind::Converter,
            Data::Pixels(Arc::new(pixels)),
            output,
        )
    })();
    Ok(result.unwrap_or_else(|hr| hr) as i32)
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    // Inherited slots precede each interface's own methods. Every slot has
    // an explicit dispatch entry, even when it returns E_NOTIMPL.
    for (kind, count) in [
        (Kind::Factory, 28),
        (Kind::Factory2, 29),
        (Kind::Stream, 18),
        (Kind::Decoder, 14),
        (Kind::Frame, 11),
        (Kind::Converter, 10),
        (Kind::Scaler, 9),
        (Kind::Clipper, 9),
        (Kind::FlipRotator, 9),
        (Kind::Encoder, 13),
        (Kind::FrameEncode, 14),
        (Kind::Bitmap, 11),
        (Kind::Lock, 7),
    ] {
        let mut table = Vec::with_capacity(count);
        for slot in 0..count {
            let shared = Arc::clone(state);
            let name = format!("{kind:?}_{slot}");
            registry.register_with_status(
                "xenora_wic_internal.dll",
                &name,
                ServiceStatus::Partial,
                move |args: &Win64Args, cpu: &mut CpuState, memory: &mut GuestMemory| {
                    let mta = shared.com().apartment_type(cpu.gs_base) == Some(1);
                    let mut wic = shared.wic.lock().expect("WIC state");
                    let result = method(&mut wic, &shared, memory, args, kind, slot, mta);
                    Ok::<u64, ExitReason>(
                        result.unwrap_or_else(|hr| if matches!(slot, 1 | 2) { 0 } else { hr }),
                    )
                },
            );
            let index = registry
                .service_index("xenora_wic_internal.dll", &name)
                .expect("WIC registration");
            table.push(registry.dynamic_trampolines().expose(index));
        }
        state
            .wic
            .lock()
            .expect("WIC state")
            .vtables
            .insert(kind, table);
    }
}

fn encode_method(
    wic: &mut WicState,
    memory: &mut GuestMemory,
    args: &Win64Args,
    slot: usize,
) -> Hr<u64> {
    let Data::Encoder(encoder) = &wic.object(args.rcx)?.data else {
        return Err(WRONG_STATE);
    };
    match slot {
        3 => {
            if encoder.stream.is_some() || args.r8 as u32 > 2 {
                return Err(WRONG_STATE);
            }
            let Data::Stream(stream) = &wic.object(args.rdx)?.data else {
                return Err(E_INVALIDARG);
            };
            stream.encoder_target()?;
            wic.add_ref(args.rdx)?;
            let Data::Encoder(encoder) = &mut wic.object_mut(args.rcx)?.data else {
                return Err(WRONG_STATE);
            };
            encoder.stream = Some(args.rdx);
            Ok(S_OK)
        }
        4 => write_bytes(memory, args.rdx, &container_guid(encoder.container)),
        10 => {
            clear_output(memory, args.rdx)?;
            if args.r8 != 0 {
                clear_output(memory, args.r8)?;
                // The documented optional IPropertyBag2 output is needed
                // only for nondefault encoding options.
                return Err(E_NOTIMPL);
            }
            if encoder.stream.is_none() || encoder.frame.is_some() || encoder.committed {
                return Err(WRONG_STATE);
            }
            if wic.object(args.rcx)?.refs == u32::MAX {
                return Err(E_OUTOFMEMORY);
            }
            if !memory.can_read(args.rdx, 8) {
                return Err(E_POINTER);
            }
            wic.create(
                memory,
                Kind::FrameEncode,
                Data::FrameEncode(FrameEncode {
                    parent: args.rcx,
                    initialized: false,
                    committed: false,
                    width: 0,
                    height: 0,
                    format: None,
                    pixels: Vec::new(),
                    rows: 0,
                }),
                args.rdx,
            )?;
            let frame = memory.read_u64(args.rdx).map_err(|_| E_POINTER)?;
            wic.add_ref(args.rcx)?;
            let Data::Encoder(encoder) = &mut wic.object_mut(args.rcx)?.data else {
                return Err(WRONG_STATE);
            };
            encoder.frame = Some(frame);
            Ok(S_OK)
        }
        11 => {
            if encoder.committed {
                return Err(WRONG_STATE);
            }
            let stream = encoder.stream.ok_or(WRONG_STATE)?;
            let encoded = encoder.encoded.as_ref().ok_or(WRONG_STATE)?;
            let Data::Stream(target) = &wic.object(stream)?.data else {
                return Err(WRONG_STATE);
            };
            let (address, capacity) = target.encoder_target()?;
            if encoded.len() > capacity {
                return Err(INSUFFICIENT_BUFFER);
            }
            write_bytes(memory, address, encoded)?;
            let bytes = Arc::new(encoded.clone());
            let length = bytes.len();
            let Data::Stream(target) = &mut wic.object_mut(stream)?.data else {
                return Err(WRONG_STATE);
            };
            target.bytes = bytes;
            target.position = length;
            let Data::Encoder(encoder) = &mut wic.object_mut(args.rcx)?.data else {
                return Err(WRONG_STATE);
            };
            encoder.committed = true;
            encoder.encoded = None;
            Ok(S_OK)
        }
        _ => Err(E_NOTIMPL),
    }
}

fn frame_encode_method(
    wic: &mut WicState,
    memory: &mut GuestMemory,
    args: &Win64Args,
    slot: usize,
) -> Hr<u64> {
    let Data::FrameEncode(frame) = &wic.object(args.rcx)?.data else {
        return Err(WRONG_STATE);
    };
    if frame.committed {
        return Err(WRONG_STATE);
    }
    if slot != 3 && !frame.initialized {
        return Err(NOT_INITIALIZED);
    }
    if slot == 12 {
        if frame.rows != frame.height || frame.height == 0 {
            return Err(WRONG_STATE);
        }
        let format = frame.format.ok_or(WRONG_STATE)?;
        let image = Image::from_pixels(
            frame.width,
            frame.height,
            format,
            frame.width as usize * format.bytes_per_pixel(),
            &frame.pixels,
        )
        .map_err(|_| BAD_IMAGE)?;
        let parent = frame.parent;
        let Data::Encoder(encoder) = &wic.object(parent)?.data else {
            return Err(WRONG_STATE);
        };
        let encoded = xenora_imaging::encode(encoder.container, &image).map_err(|_| BAD_IMAGE)?;
        wic.budget(encoded.len())?;
        let Data::Encoder(encoder) = &mut wic.object_mut(parent)?.data else {
            return Err(WRONG_STATE);
        };
        encoder.encoded = Some(encoded);
        let Data::FrameEncode(frame) = &mut wic.object_mut(args.rcx)?.data else {
            return Err(WRONG_STATE);
        };
        frame.committed = true;
        frame.pixels = Vec::new();
        return Ok(S_OK);
    }
    if slot == 11 {
        if frame.rows != 0 {
            return Err(WRONG_STATE);
        }
        let source = wic.pixels(args.rdx)?;
        let rect = Rect::read(memory, args.r8, source)?;
        let width = rect.width as u32;
        let height = rect.height as u32;
        if frame.width != 0 && (frame.width != width || frame.height != height) {
            return Err(E_INVALIDARG);
        }
        let format = frame.format.unwrap_or(source.format);
        let image = source
            .image()?
            .clip(rect.x as u32, rect.y as u32, width, height)
            .map_err(|_| E_INVALIDARG)?;
        let bytes = image.pixels(format).map_err(|_| BAD_IMAGE)?;
        wic.budget(bytes.len())?;
        let Data::FrameEncode(frame) = &mut wic.object_mut(args.rcx)?.data else {
            return Err(WRONG_STATE);
        };
        frame.width = width;
        frame.height = height;
        frame.format = Some(format);
        frame.pixels = bytes;
        frame.rows = height;
        return Ok(S_OK);
    }
    if slot == 10 {
        let format = frame.format.ok_or(WRONG_STATE)?;
        let rows = args.rdx as u32;
        let stride = args.r8 as u32 as usize;
        if rows == 0
            || frame
                .rows
                .checked_add(rows)
                .is_none_or(|r| r > frame.height)
            || frame.width == 0
        {
            return Err(E_INVALIDARG);
        }
        let row = frame.width as usize * format.bytes_per_pixel();
        let required = (rows as usize - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(row))
            .ok_or(E_INVALIDARG)?;
        if stride < row || required > args.r9 as u32 as usize {
            return Err(INSUFFICIENT_BUFFER);
        }
        let bytes = guest_bytes(memory, argument(args, memory, 4)?, required)?;
        wic.budget(row * rows as usize)?;
        let Data::FrameEncode(frame) = &mut wic.object_mut(args.rcx)?.data else {
            return Err(WRONG_STATE);
        };
        for y in 0..rows as usize {
            frame
                .pixels
                .extend_from_slice(&bytes[y * stride..y * stride + row]);
        }
        frame.rows += rows;
        return Ok(S_OK);
    }
    let Data::FrameEncode(frame) = &mut wic.object_mut(args.rcx)?.data else {
        return Err(WRONG_STATE);
    };
    match slot {
        3 => {
            if frame.initialized || args.rdx != 0 {
                return Err(WRONG_STATE);
            }
            frame.initialized = true;
            Ok(S_OK)
        }
        4 => {
            if frame.rows != 0 {
                return Err(WRONG_STATE);
            }
            let (w, h) = (args.rdx as u32, args.r8 as u32);
            Pixels::layout(w, h, PixelFormat::Rgba32)?;
            frame.width = w;
            frame.height = h;
            Ok(S_OK)
        }
        6 => {
            if frame.rows != 0 {
                return Err(WRONG_STATE);
            }
            let format = read_format(memory, args.rdx)?;
            frame.format = Some(format);
            Ok(S_OK)
        }
        _ => Err(E_NOTIMPL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_target_requires_memory_and_zero_position() {
        let mut stream = Stream {
            bytes: Arc::new(vec![0; 64]),
            position: 0,
            memory: Some((0x1000, 64)),
        };
        assert_eq!(stream.encoder_target(), Ok((0x1000, 64)));
        stream.position = 1;
        assert_eq!(stream.encoder_target(), Err(WRONG_STATE));
        stream.position = 0;
        assert_eq!(stream.encoder_target(), Ok((0x1000, 64)));
        stream.memory = None;
        assert_eq!(stream.encoder_target(), Err(E_NOTIMPL));
    }
}
