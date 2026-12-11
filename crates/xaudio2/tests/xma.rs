// SPDX-License-Identifier: GPL-3.0-or-later

//! XMA2 restructuring tests. The synthetic encoder below is an independent
//! construction of the same public packet format used to produce deterministic
//! spec-conformant streams; it is not shared code with the parser. Several
//! assertions use hand-computed literal bytes so a format mistake in the
//! encoder alone cannot make the tests pass.

use xenora_xaudio2::xma::{
    XMA_PACKET_BYTES, XMA_PACKET_PAYLOAD_BITS, Xma2Data, XmaError, XmaPacketHeader, XmaPacketReader,
};

/// Most-significant-bit-first bit writer used by the synthetic test encoder.
struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            bits: 0,
        }
    }

    fn write(&mut self, value: u32, count: usize) {
        for offset in (0..count).rev() {
            let bit = ((value >> offset) & 1) as u8;
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if bit != 0 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 1 << (7 - (self.bits % 8));
            }
            self.bits += 1;
        }
    }

    /// Writes `count` filler bits from a simple counter pattern so every frame
    /// carries distinct, reproducible content.
    fn write_pattern(&mut self, seed: u32, count: usize) {
        let mut state = seed.max(1);
        for _ in 0..count {
            // 8-bit linear feedback shift register, deterministic filler.
            state = (state >> 1) ^ if state & 1 != 0 { 0xb8 } else { 0 };
            self.write(state & 1, 1);
        }
    }
}

/// Builds one frame bitstream: 15-bit length prefix counting itself, followed
/// by deterministic filler content.
fn write_frame(writer: &mut BitWriter, bit_len: usize, seed: u32) {
    assert!(bit_len >= 15);
    writer.write(bit_len as u32, 15);
    writer.write_pattern(seed, bit_len - 15);
}

/// Chunks a continuous stream bitstream into packets and fills in correct
/// headers for a single-stream layout. Returns packet bytes without headers
/// finalized; caller assigns positions. This encoder emits whole packets only,
/// zero-padding after the terminator.
struct StreamBits {
    writer: BitWriter,
    frame_starts: Vec<usize>,
    frame_bits: Vec<usize>,
}

fn build_stream_bits(frame_lens: &[usize], terminator: bool) -> StreamBits {
    let mut writer = BitWriter::new();
    let mut frame_starts = Vec::new();
    for (index, &len) in frame_lens.iter().enumerate() {
        frame_starts.push(writer.bits);
        write_frame(&mut writer, len, (index as u32 + 1) * 913);
    }
    if terminator {
        writer.write(0, 15);
    }
    StreamBits {
        writer,
        frame_starts,
        frame_bits: frame_lens.to_vec(),
    }
}

/// Computes the correct header for the payload bit window
/// `[base, base + XMA_PACKET_PAYLOAD_BITS)` of one stream.
fn header_for_window(bits: &StreamBits, base: usize, skip: u8) -> XmaPacketHeader {
    let end = base + XMA_PACKET_PAYLOAD_BITS;
    let mut frames_beginning = 0u8;
    let mut prev_frame_bits = 0usize;
    for (index, &start) in bits.frame_starts.iter().enumerate() {
        let frame_end = start + bits.frame_bits[index];
        if start >= base && start < end {
            frames_beginning += 1;
        }
        if start < base && frame_end > base {
            prev_frame_bits = frame_end.min(end) - base;
        }
    }
    XmaPacketHeader {
        frames_beginning,
        prev_frame_bits: prev_frame_bits as u16,
        skip_packets: skip,
    }
}

/// Emits one packet into `out` at the file-order position, copying payload
/// bits from the stream window and zero-filling the rest.
fn emit_packet(out: &mut [u8], position: usize, bits: &StreamBits, base: usize, skip: u8) {
    let packet = &mut out[position * XMA_PACKET_BYTES..(position + 1) * XMA_PACKET_BYTES];
    for byte in packet.iter_mut() {
        *byte = 0;
    }
    packet[..4].copy_from_slice(&header_for_window(bits, base, skip).encode());
    for payload_bit in 0..XMA_PACKET_PAYLOAD_BITS {
        let stream_bit = base + payload_bit;
        if stream_bit < bits.writer.bits {
            let value = (bits.writer.bytes[stream_bit / 8] >> (7 - (stream_bit % 8))) & 1;
            if value != 0 {
                packet[4 + payload_bit / 8] |= 1 << (7 - (payload_bit % 8));
            }
        }
    }
}

/// Encodes a single-stream extent in consecutive packet order.
fn encode_single_stream(frame_lens: &[usize]) -> Vec<u8> {
    let bits = build_stream_bits(frame_lens, true);
    let packet_count = bits.writer.bits.div_ceil(XMA_PACKET_PAYLOAD_BITS).max(1);
    let mut out = vec![0u8; packet_count * XMA_PACKET_BYTES];
    for packet in 0..packet_count {
        emit_packet(&mut out, packet, &bits, packet * XMA_PACKET_PAYLOAD_BITS, 0);
    }
    out
}

/// Encodes multiple streams in round-robin interleave. All streams must
/// produce the same number of packets, which the test cases arrange by frame
/// sizing. Skip counts are `num_streams - 1` throughout.
fn encode_interleaved(stream_frame_lens: &[&[usize]]) -> Vec<u8> {
    let num_streams = stream_frame_lens.len();
    let built: Vec<StreamBits> = stream_frame_lens
        .iter()
        .map(|lens| build_stream_bits(lens, true))
        .collect();
    let packet_count = built[0]
        .writer
        .bits
        .div_ceil(XMA_PACKET_PAYLOAD_BITS)
        .max(1);
    for bits in &built {
        assert_eq!(
            bits.writer.bits.div_ceil(XMA_PACKET_PAYLOAD_BITS).max(1),
            packet_count,
            "round-robin test streams must have equal packet counts"
        );
    }
    let skip = (num_streams - 1) as u8;
    let mut out = vec![0u8; packet_count * num_streams * XMA_PACKET_BYTES];
    for round in 0..packet_count {
        for (stream, bits) in built.iter().enumerate() {
            let position = round * num_streams + stream;
            emit_packet(
                &mut out,
                position,
                bits,
                round * XMA_PACKET_PAYLOAD_BITS,
                skip,
            );
        }
    }
    out
}

#[test]
fn single_stream_frames_round_trip_bit_exact() {
    let lens = [100usize, 250, 80, 512];
    let data = encode_single_stream(&lens);
    let parsed = Xma2Data::parse(&data, 1).unwrap();
    let stream = &parsed.streams()[0];
    assert_eq!(stream.frames.len(), 4);
    for (index, frame) in stream.frames.iter().enumerate() {
        assert_eq!(frame.bit_len as usize, lens[index]);
        assert_eq!(frame.declared_bit_len() as usize, lens[index]);
        assert_eq!(frame.index as usize, index);
        assert_eq!(frame.bytes.len(), lens[index].div_ceil(8));
    }
}

#[test]
fn literal_packet_layout_matches_hand_computed_bytes() {
    // One 100-bit frame in one packet: prefix 0000000_01100100 (100 in 15
    // bits), then filler. Header: one frame begins, no continuation, no skip.
    let data = encode_single_stream(&[100]);
    assert_eq!(data.len(), XMA_PACKET_BYTES);
    // Header bits: frames_beginning 1 -> byte0 = 0b000001_00 plus zero
    // continuation bits: 0x04, then three zero bytes.
    assert_eq!(&data[..4], [0x04, 0x00, 0x00, 0x00]);
    // Frame length prefix 100 = 0b000000001100100, MSB first: first byte is
    // zero, second byte holds the low seven bits 1100100 followed by the
    // first filler bit.
    assert_eq!(data[4], 0x00);
    assert_eq!(data[5] >> 1, 0b1100100, "length prefix low bits");
    let parsed = Xma2Data::parse(&data, 1).unwrap();
    let frame = &parsed.streams()[0].frames[0];
    assert_eq!(frame.bit_len, 100);
    assert_eq!(frame.bytes[0], 0x00);
    assert_eq!(frame.bytes[1] >> 1, 0b1100100);
}

#[test]
fn frame_spanning_packets_reassembles_with_exact_continuation() {
    // 20,000 bits spans two packets: 16,352 payload bits in the first packet,
    // 3,648 continuation bits in the second.
    let lens = [20_000usize, 120];
    let data = encode_single_stream(&lens);
    assert_eq!(data.len(), 2 * XMA_PACKET_BYTES);
    let second = XmaPacketHeader::parse(&data[XMA_PACKET_BYTES..]).unwrap();
    assert_eq!(
        second.prev_frame_bits,
        20_000 - XMA_PACKET_PAYLOAD_BITS as u16
    );
    assert_eq!(second.frames_beginning, 1);

    let parsed = Xma2Data::parse(&data, 1).unwrap();
    let stream = &parsed.streams()[0];
    assert_eq!(stream.frames.len(), 2);
    assert_eq!(stream.frames[0].bit_len, 20_000);
    assert_eq!(stream.frames[1].bit_len, 120);
    // Bit-exact content: the first frame bytes must match the independent
    // re-derivation from the raw continuous bitstream.
    let bits = build_stream_bits(&lens, true);
    for (index, frame) in stream.frames.iter().enumerate() {
        let start = bits.frame_starts[index];
        for bit in 0..usize::from(frame.bit_len) {
            let expected = (bits.writer.bytes[(start + bit) / 8] >> (7 - ((start + bit) % 8))) & 1;
            let actual = (frame.bytes[bit / 8] >> (7 - (bit % 8))) & 1;
            assert_eq!(actual, expected, "frame {index} bit {bit}");
        }
    }
}

#[test]
fn header_count_mutations_are_detected() {
    for (byte, mask, name) in [
        (0usize, 0x04u8, "frame count bit"),
        (1, 0x20, "continuation bit"),
    ] {
        let mut data = encode_single_stream(&[100, 200]);
        data[byte] ^= mask;
        assert!(
            Xma2Data::parse(&data, 1).is_err(),
            "mutated {name} must be rejected"
        );
    }
    // Continuation count mutation in the spanning case.
    let mut spanning = encode_single_stream(&[20_000, 120]);
    spanning[XMA_PACKET_BYTES + 1] ^= 0x20;
    assert!(Xma2Data::parse(&spanning, 1).is_err());
}

#[test]
fn nonzero_padding_is_rejected() {
    let mut data = encode_single_stream(&[100]);
    let last = data.len() - 1;
    data[last] = 0x01;
    assert!(matches!(
        Xma2Data::parse(&data, 1),
        Err(XmaError::InvalidFrames(_))
    ));
}

#[test]
fn malformed_extents_fail_closed() {
    assert!(matches!(
        Xma2Data::parse(&[], 1),
        Err(XmaError::InvalidExtent(_))
    ));
    assert!(matches!(
        Xma2Data::parse(&[0u8; 2049], 1),
        Err(XmaError::InvalidExtent(_))
    ));
    assert!(matches!(
        Xma2Data::parse(&[0u8; 2048], 0),
        Err(XmaError::InvalidExtent(_))
    ));
    assert!(matches!(
        Xma2Data::parse(&[0u8; 2048], 9),
        Err(XmaError::InvalidExtent(_))
    ));
    // An all-zero packet has no frames at all.
    assert!(matches!(
        Xma2Data::parse(&[0u8; 2048], 1),
        Err(XmaError::InvalidFrames(_))
    ));
}

#[test]
fn frame_length_inconsistencies_are_rejected() {
    // A frame claiming more bits than the stream holds.
    let mut data = encode_single_stream(&[100]);
    // Rewrite the length prefix to 30,000 bits: the 15-bit value is
    // 0b111010100110000, so the first byte is 0b11101010 and the second
    // byte's top seven bits are 0b0110000.
    data[4] = 0b1110_1010;
    data[5] = (data[5] & 1) | 0b0110_0000;
    assert!(matches!(
        Xma2Data::parse(&data, 1),
        Err(XmaError::InvalidFrames(_))
    ));

    // A frame shorter than its own prefix.
    let mut short = encode_single_stream(&[100]);
    short[4] = 0;
    short[5] = (short[5] & 1) | 0b0001_0100; // length 10 < 15
    assert!(matches!(
        Xma2Data::parse(&short, 1),
        Err(XmaError::InvalidFrames(_))
    ));
}

#[test]
fn two_streams_interleave_and_reassemble_independently() {
    // Equal packet counts: choose frame sizes filling both streams to one
    // packet each, then a second round for two rounds total.
    let stream_a: &[usize] = &[300, 200];
    let stream_b: &[usize] = &[150, 400];
    let data = encode_interleaved(&[stream_a, stream_b]);
    // Both streams fit in one packet each -> two file-order packets.
    assert_eq!(data.len(), 2 * XMA_PACKET_BYTES);

    // File order: packet 0 stream 0, packet 1 stream 1; each skip = 1.
    let first = XmaPacketHeader::parse(&data).unwrap();
    let second = XmaPacketHeader::parse(&data[XMA_PACKET_BYTES..]).unwrap();
    assert_eq!(first.skip_packets, 1);
    assert_eq!(second.skip_packets, 1);

    let parsed = Xma2Data::parse(&data, 2).unwrap();
    assert_eq!(parsed.streams()[0].packets, [0]);
    assert_eq!(parsed.streams()[1].packets, [1]);
    let lens_a: Vec<usize> = parsed.streams()[0]
        .frames
        .iter()
        .map(|f| f.bit_len as usize)
        .collect();
    let lens_b: Vec<usize> = parsed.streams()[1]
        .frames
        .iter()
        .map(|f| f.bit_len as usize)
        .collect();
    assert_eq!(lens_a, stream_a);
    assert_eq!(lens_b, stream_b);
}

#[test]
fn multi_packet_interleave_chains_are_followed() {
    // Two rounds for each stream: file order 0,1,2,3 with stream 0 owning 0,2
    // and stream 1 owning 1,3. The frame sizes total 17,015 bits with the
    // terminator, exceeding one packet payload of 16,352 bits.
    let lens: &[usize] = &[16_000, 1_000];
    let data = encode_interleaved(&[lens, lens]);
    assert_eq!(data.len(), 4 * XMA_PACKET_BYTES);
    let parsed = Xma2Data::parse(&data, 2).unwrap();
    assert_eq!(parsed.streams()[0].packets, [0, 2]);
    assert_eq!(parsed.streams()[1].packets, [1, 3]);
    for stream in parsed.streams() {
        let lens_out: Vec<usize> = stream.frames.iter().map(|f| f.bit_len as usize).collect();
        assert_eq!(&lens_out, lens);
    }
}

#[test]
fn broken_interleave_is_rejected() {
    let lens: &[usize] = &[300];
    let mut data = encode_interleaved(&[lens, lens]);
    // Claim packet 0 skips nothing, so stream 0 would chain to packet 1,
    // which stream 1 also expects: ambiguous ownership.
    data[3] = 0;
    assert!(matches!(
        Xma2Data::parse(&data, 2),
        Err(XmaError::InvalidInterleave(_))
    ));
}

#[test]
fn stream_ending_exactly_without_terminator_is_accepted() {
    // Encode without the zero terminator: the final frame ends exactly at
    // the bitstream end, which is a complete stream.
    let lens = [100usize, 200];
    let bits = build_stream_bits(&lens, false);
    let packet_count = bits.writer.bits.div_ceil(XMA_PACKET_PAYLOAD_BITS).max(1);
    let mut data = vec![0u8; packet_count * XMA_PACKET_BYTES];
    for packet in 0..packet_count {
        emit_packet(
            &mut data,
            packet,
            &bits,
            packet * XMA_PACKET_PAYLOAD_BITS,
            0,
        );
    }
    let parsed = Xma2Data::parse(&data, 1).unwrap();
    // The trailing zero-filled packet region reads as padding, so both
    // frames must reassemble exactly.
    let lens_out: Vec<usize> = parsed.streams()[0]
        .frames
        .iter()
        .map(|f| f.bit_len as usize)
        .collect();
    assert_eq!(lens_out, lens);
}

#[test]
fn short_all_zero_tail_is_padding_but_nonzero_is_not() {
    // Craft a stream whose final frame ends fewer than fifteen bits before
    // the packet end: the zero tail is truncated padding and must pass.
    // 16,352 - 16,340 = 12 zero tail bits.
    let lens = [16_340usize];
    let bits = build_stream_bits(&lens, false);
    let mut data = vec![0u8; XMA_PACKET_BYTES];
    emit_packet(&mut data, 0, &bits, 0, 0);
    let parsed = Xma2Data::parse(&data, 1).unwrap();
    assert_eq!(parsed.streams()[0].frames.len(), 1);
    assert_eq!(parsed.streams()[0].frames[0].bit_len, 16_340);

    // Set one bit inside the twelve-bit tail: no longer valid padding.
    let tail_bit = 16_345;
    data[4 + tail_bit / 8] |= 1 << (7 - (tail_bit % 8));
    assert!(matches!(
        Xma2Data::parse(&data, 1),
        Err(XmaError::InvalidFrames(_))
    ));
}

#[test]
fn reserved_header_bits_are_rejected_in_extent() {
    let mut data = encode_single_stream(&[100]);
    data[2] |= 0x01;
    assert!(matches!(
        Xma2Data::parse(&data, 1),
        Err(XmaError::InvalidPacket(_))
    ));
}

#[test]
fn packet_local_padding_does_not_terminate_stream() {
    // The first packet has only 12 unused zero bits; the second begins a
    // new independent frame. No prefix may borrow bits from the second
    // packet when the first packet's declared frame starts are exhausted.
    let first = build_stream_bits(&[XMA_PACKET_PAYLOAD_BITS - 12], false);
    let second = build_stream_bits(&[90, 101], true);
    let mut data = vec![0; 2 * XMA_PACKET_BYTES];
    emit_packet(&mut data, 0, &first, 0, 0);
    emit_packet(&mut data, 1, &second, 0, 0);
    let parsed = Xma2Data::parse(&data, 1).unwrap();
    let frames = &parsed.streams()[0].frames;
    assert_eq!(
        frames
            .iter()
            .map(|f| usize::from(f.bit_len))
            .collect::<Vec<_>>(),
        [XMA_PACKET_PAYLOAD_BITS - 12, 90, 101]
    );

    let mut reader = XmaPacketReader::new(data.len(), 1).unwrap();
    let mut reads = 0;
    let mut read = |offset: usize, output: &mut [u8]| {
        reads += 1;
        output.copy_from_slice(&data[offset..offset + XMA_PACKET_BYTES]);
        Ok(())
    };
    for frame in frames {
        assert_eq!(
            reader.next_frame(0, &mut read).unwrap().as_ref(),
            Some(frame)
        );
    }
    assert_eq!(reader.next_frame(0, &mut read).unwrap(), None);
    assert_eq!(reads, 2);
}

#[test]
fn length_prefix_can_span_two_packets_when_header_declares_a_start() {
    // Six prefix bits remain in the first packet, with the remaining nine
    // bits and frame body in the next packet.
    let lens = [XMA_PACKET_PAYLOAD_BITS - 6, 80];
    let data = encode_single_stream(&lens);
    let parsed = Xma2Data::parse(&data, 1).unwrap();
    for (index, frame) in parsed.streams()[0].frames.iter().enumerate() {
        let source = build_stream_bits(&lens, true);
        assert_eq!(usize::from(frame.bit_len), lens[index]);
        for bit in 0..lens[index] {
            let position = source.frame_starts[index] + bit;
            assert_eq!(
                (frame.bytes[bit / 8] >> (7 - bit % 8)) & 1,
                (source.writer.bytes[position / 8] >> (7 - position % 8)) & 1
            );
        }
    }
}

#[test]
fn independent_packet_reader_clones_preserve_position() {
    let data = encode_single_stream(&[100, 20_000, 70]);
    let mut reader = XmaPacketReader::new(data.len(), 1).unwrap();
    let read = |offset: usize, output: &mut [u8]| {
        output.copy_from_slice(&data[offset..offset + XMA_PACKET_BYTES]);
        Ok(())
    };
    assert_eq!(reader.next_frame(0, read).unwrap().unwrap().bit_len, 100);
    let mut checkpoint = reader.clone();
    assert_eq!(
        reader.next_frame(0, read).unwrap(),
        checkpoint.next_frame(0, read).unwrap()
    );
    assert_eq!(
        reader.next_frame(0, read).unwrap(),
        checkpoint.next_frame(0, read).unwrap()
    );
    assert_eq!(reader.next_frame(0, read).unwrap(), None);
}
