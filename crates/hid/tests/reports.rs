use xenora_hid::{
    Descriptor, DeviceKind, Error, KEYBOARD_NKRO_DESCRIPTOR, ReportKind, Usage, extract_bits,
    insert_bits,
};

fn desktop(id: u16) -> Usage {
    Usage { page: 1, id }
}

fn key(id: u16) -> Usage {
    Usage { page: 7, id }
}

fn button(id: u16) -> Usage {
    Usage { page: 9, id }
}

#[test]
fn gamepad_layout_and_scaling() {
    let descriptor = Descriptor::parse(DeviceKind::Gamepad.descriptor_bytes()).unwrap();
    let input = descriptor.report(ReportKind::Input, 1).unwrap();
    assert_eq!(input.windows_len(), 14);
    assert_eq!(input.wire_len(), 14);
    assert_eq!(input.fields[0].logical_min, -32768);
    assert_eq!(input.fields[0].physical_max, 32767);
    let mut bytes = input.new_windows_buffer();
    input.set_value(&mut bytes, desktop(0x30), -32768).unwrap();
    input.set_value(&mut bytes, desktop(0x31), 32767).unwrap();
    input.set_value(&mut bytes, desktop(0x32), -2).unwrap();
    input.set_value(&mut bytes, desktop(0x35), 1234).unwrap();
    input.set_value(&mut bytes, desktop(0x33), 255).unwrap();
    input.set_value(&mut bytes, desktop(0x34), 128).unwrap();
    input.set_value(&mut bytes, desktop(0x39), 7).unwrap();
    assert_eq!(input.get_scaled_value(&bytes, desktop(0x39)), Ok(315.0));
    input.set_value(&mut bytes, desktop(0x39), 8).unwrap();
    assert_eq!(
        input.get_scaled_value(&bytes, desktop(0x39)),
        Err(Error::ValueOutOfRange)
    );
    input
        .set_pressed_usages(&mut bytes, 9, &[button(1), button(9), button(16)])
        .unwrap();
    assert_eq!(
        bytes,
        [1, 0, 128, 255, 127, 254, 255, 210, 4, 255, 128, 8, 1, 129]
    );
    assert_eq!(input.get_value(&bytes, desktop(0x32)), Ok(-2));
    assert_eq!(
        input.pressed_usages(&bytes, 9).unwrap(),
        [button(1), button(9), button(16)]
    );
    let before = bytes.clone();
    assert!(input.set_value(&mut bytes, desktop(0x33), 256).is_err());
    assert!(input.set_value(&mut bytes, desktop(0x39), 16).is_err());
    assert!(
        input
            .set_pressed_usages(&mut bytes, 9, &[button(17)])
            .is_err()
    );
    assert_eq!(before, bytes);
    assert_eq!(
        input.get_value(&bytes[..13], desktop(0x32)),
        Err(Error::InvalidBuffer)
    );
    assert_eq!(input.windows_to_wire(&bytes).unwrap(), bytes);
    let output = descriptor.report(ReportKind::Output, 2).unwrap();
    let feature = descriptor.report(ReportKind::Feature, 3).unwrap();
    let mut pid = output.new_windows_buffer();
    output
        .set_value(
            &mut pid,
            Usage {
                page: 0x0f,
                id: 0x70,
            },
            32768,
        )
        .unwrap();
    output
        .set_value(
            &mut pid,
            Usage {
                page: 0x0f,
                id: 0x71,
            },
            65535,
        )
        .unwrap();
    assert_eq!(pid, [2, 0, 128, 255, 255]);
    let mut gain = feature.new_windows_buffer();
    feature
        .set_value(
            &mut gain,
            Usage {
                page: 0x0f,
                id: 0x7e,
            },
            127,
        )
        .unwrap();
    assert_eq!(gain, [3, 127]);
}

#[test]
fn unnumbered_mouse_and_keyboard() {
    let descriptor = Descriptor::parse(DeviceKind::Mouse.descriptor_bytes()).unwrap();
    let mouse = descriptor.report(ReportKind::Input, 0).unwrap();
    assert_eq!(mouse.windows_len(), 7);
    assert_eq!(mouse.wire_len(), 6);
    let mut bytes = mouse.new_windows_buffer();
    mouse
        .set_pressed_usages(&mut bytes, 9, &[button(2), button(5)])
        .unwrap();
    mouse.set_value(&mut bytes, desktop(0x30), -257).unwrap();
    mouse.set_value(&mut bytes, desktop(0x31), 256).unwrap();
    mouse.set_value(&mut bytes, desktop(0x38), -1).unwrap();
    assert_eq!(
        mouse.windows_to_wire(&bytes).unwrap(),
        [18, 255, 254, 0, 1, 255]
    );
    assert_eq!(mouse.wire_to_windows(&bytes[1..]).unwrap(), bytes);
    assert!(mouse.fields[2].is_relative());
    let descriptor = Descriptor::parse(DeviceKind::Keyboard.descriptor_bytes()).unwrap();
    let keyboard = descriptor.report(ReportKind::Input, 0).unwrap();
    assert_eq!(keyboard.wire_len(), 8);
    let mut bytes = keyboard.new_windows_buffer();
    keyboard
        .set_pressed_usages(&mut bytes, 7, &[key(0xe1), key(4), key(0x2c)])
        .unwrap();
    assert_eq!(bytes, [0, 2, 0, 4, 0x2c, 0, 0, 0, 0]);
    assert_eq!(
        keyboard.pressed_usages(&bytes, 7).unwrap(),
        [key(0xe1), key(4), key(0x2c)]
    );
    let before = bytes.clone();
    assert_eq!(
        keyboard.set_pressed_usages(
            &mut bytes,
            7,
            &[key(4), key(5), key(6), key(7), key(8), key(9), key(10)]
        ),
        Err(Error::ArrayFull)
    );
    assert_eq!(bytes, before);
    let output = descriptor.report(ReportKind::Output, 0).unwrap();
    let mut led = output.new_windows_buffer();
    output
        .set_pressed_usages(&mut led, 8, &[Usage { page: 8, id: 3 }])
        .unwrap();
    assert_eq!(led, [0, 4]);

    let descriptor = Descriptor::parse(KEYBOARD_NKRO_DESCRIPTOR).unwrap();
    let keyboard = descriptor.report(ReportKind::Input, 0).unwrap();
    let mut bytes = keyboard.new_windows_buffer();
    let keys: Vec<_> = (4..=0x73).map(key).collect();
    keyboard.set_pressed_usages(&mut bytes, 7, &keys).unwrap();
    assert_eq!(&bytes[2..], &[255; 14]);
    assert_eq!(keyboard.pressed_usages(&bytes, 7).unwrap(), keys);
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn independent_python_packing_vectors() {
    for line in include_str!("bit_vectors.txt").lines() {
        let parts: Vec<&str> = line.split_ascii_whitespace().collect();
        let offset = parts[0].parse().unwrap();
        let width = parts[1].parse().unwrap();
        let value = parts[2].parse().unwrap();
        let mut input = hex_bytes(parts[3]);
        let expected = hex_bytes(parts[4]);
        insert_bits(&mut input, offset, width, value).unwrap();
        assert_eq!(input, expected, "vector: {line}");
        assert_eq!(extract_bits(&expected, offset, width), Ok(value));
    }
    assert!(extract_bits(&[], 0, 1).is_err());
    assert!(extract_bits(&[1], u32::MAX, 32).is_err());
    assert!(extract_bits(&[1], 0, 0).is_err());
    assert!(insert_bits(&mut [0], 0, 3, 8).is_err());
}

#[test]
fn global_stack_extended_usages_and_long_item() {
    let bytes = [
        0x05, 1, 0x09, 5, 0xa1, 1, 0x15, 0, 0x25, 7, 0x75, 3, 0x95, 1, 0x09, 0x30, 0x81, 2, 0xfe,
        2, 0xaa, 0x3f, 0x81, // Unknown long item with complete payload
        0xa4, 0x05, 9, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 2, 0x19, 1, 0x29, 2, 0x81, 2, 0xb4, 0x0b,
        0x31, 0, 1, 0, // Four-byte extended usage
        0x81, 2, 0xc0,
    ];
    let descriptor = Descriptor::parse(&bytes).unwrap();
    let report = descriptor.report(ReportKind::Input, 0).unwrap();
    assert_eq!(report.bit_len, 8);
    assert_eq!(report.fields[2].bit_offset, 5);
    assert_eq!(report.fields[2].usages, [desktop(0x31)]);
    let mut report_bytes = report.new_windows_buffer();
    report
        .set_value(&mut report_bytes, desktop(0x30), 5)
        .unwrap();
    report
        .set_pressed_usages(&mut report_bytes, 9, &[button(1)])
        .unwrap();
    report
        .set_value(&mut report_bytes, desktop(0x31), 6)
        .unwrap();
    assert_eq!(report_bytes, [0, 0xcd]);
}

#[test]
fn invalid_and_corrupted_descriptors() {
    assert_eq!(Descriptor::parse(&[]), Err(Error::InvalidItem));
    assert_eq!(
        Descriptor::parse(&[0xfe, 3, 0xaa, 0]),
        Err(Error::Truncated)
    );
    assert_eq!(Descriptor::parse(&[0xb4]), Err(Error::Unbalanced));
    assert!(Descriptor::parse(&[0x85, 0]).is_err());
    assert!(Descriptor::parse(&[0x75, 33]).is_err());
    for kind in [DeviceKind::Gamepad, DeviceKind::Mouse, DeviceKind::Keyboard] {
        let bytes = kind.descriptor_bytes();
        for length in 0..bytes.len() {
            assert!(
                Descriptor::parse(&bytes[..length]).is_err(),
                "accepted prefix {length}"
            );
        }
        for index in 0..bytes.len() {
            for bit in 0..8 {
                let mut corrupted = bytes.to_vec();
                corrupted[index] ^= 1 << bit;
                if let Ok(descriptor) = Descriptor::parse(&corrupted) {
                    for report in &descriptor.reports {
                        assert!(report.bit_len <= xenora_hid::MAX_REPORT_BITS);
                        assert_eq!(
                            report.windows_len(),
                            1 + report.bit_len.div_ceil(8) as usize
                        );
                        let mut offset = 0;
                        for field in &report.fields {
                            assert_eq!(field.bit_offset, offset);
                            offset += u32::from(field.bit_size) * field.count;
                        }
                        assert_eq!(offset, report.bit_len);
                    }
                }
            }
        }
    }
}

#[test]
fn physical_extrema_are_independent_optional_globals() {
    // A lone positive physical minimum must neither override logical scaling
    // nor fail validation against an undeclared maximum. Push/Pop restores
    // each item's defined state, not the effective values of earlier fields.
    let bytes = [
        0x05, 1, 0x09, 5, 0xa1, 1, 0x15, 0, 0x25, 10, 0x75, 4, 0x95, 1, 0x35, 20, 0x09, 0x30, 0x81,
        2, 0xa4, 0x45, 40, 0x09, 0x31, 0x81, 2, 0xb4, 0x09, 0x32, 0x81, 2, 0x35, 0, 0x45, 0, 0x09,
        0x33, 0x81, 2, 0xc0,
    ];
    let descriptor = Descriptor::parse(&bytes).unwrap();
    let report = descriptor.report(ReportKind::Input, 0).unwrap();
    let ranges: Vec<_> = report
        .fields
        .iter()
        .map(|f| (f.physical_min, f.physical_max))
        .collect();
    assert_eq!(ranges, [(0, 10), (20, 40), (0, 10), (0, 10)]);
    assert_eq!(report.fields[1].scaled(5), Ok(30.0));

    // The opposite direction (only physical maximum) also defaults both.
    let bytes = [
        0x05, 1, 0x09, 5, 0xa1, 1, 0x15, 0x80, 0x25, 0x7f, 0x75, 8, 0x95, 1, 0x45, 100, 0x09, 0x30,
        0x81, 2, 0xc0,
    ];
    let descriptor = Descriptor::parse(&bytes).unwrap();
    let field = &descriptor.report(ReportKind::Input, 0).unwrap().fields[0];
    assert_eq!((field.physical_min, field.physical_max), (-128, 127));
}

fn report_with_locals(locals: &[u8], main: &[u8]) -> Result<Descriptor, Error> {
    let mut bytes = vec![
        0x05, 1, 0x09, 5, 0xa1, 1, 0x05, 9, 0x15, 0, 0x25, 1, 0x75, 2, 0x95, 1,
    ];
    bytes.extend_from_slice(locals);
    bytes.extend_from_slice(main);
    bytes.push(0xc0);
    Descriptor::parse(&bytes)
}

#[test]
fn extended_usage_range_width_and_reserved_items() {
    let extended_pair = [
        0x1b, 1, 0, 9, 0, // Extended min
        0x2b, 2, 0, 9, 0, // Extended max
    ];
    assert!(report_with_locals(&extended_pair, &[0x81, 2]).is_ok());
    for locals in [
        &[0x1b, 1, 0, 9, 0, 0x29, 2][..],
        &[0x19, 1, 0x2b, 2, 0, 9, 0][..],
    ] {
        assert_eq!(
            report_with_locals(locals, &[0x81, 2]),
            Err(Error::InvalidRange)
        );
    }
    assert_eq!(
        report_with_locals(&[0x09, 1], &[0x81, 0x82]),
        Err(Error::InvalidItem)
    );
    for main in [[0x82, 2, 2], [0x92, 2, 2], [0xb2, 2, 2]] {
        assert_eq!(
            report_with_locals(&[0x09, 1], &main),
            Err(Error::InvalidItem)
        );
    }
    assert!(report_with_locals(&[0x09, 1], &[0x91, 0x82]).is_ok());
    assert!(report_with_locals(&[0x09, 1], &[0xb1, 0x82]).is_ok());
    assert_eq!(Descriptor::parse(&[0xa1, 1, 0xc0]), Err(Error::InvalidItem));
    assert_eq!(
        report_with_locals(&[0x09, 1], &[0x81, 2, 0x85, 1]),
        Err(Error::MixedReportIds)
    );
    assert_eq!(
        Descriptor::parse(&[0x05, 1, 0x09, 5, 0xa1, 1, 0x09, 1, 0xa1, 0x80, 0xc0, 0xc0]),
        Err(Error::Unsupported)
    );
    assert_eq!(
        Descriptor::parse(&[0x05, 1, 0x09, 5, 0xa1, 1, 0x09, 1, 0xa1, 7, 0xc0, 0xc0]),
        Err(Error::InvalidItem)
    );
}

#[test]
fn delimiter_boundaries_and_nullable_buttons() {
    let delimited = [0xa9, 1, 0x09, 1, 0xa9, 0, 0xa9, 1, 0x09, 2, 0xa9, 0];
    let descriptor = report_with_locals(&delimited, &[0x81, 0x42]).unwrap();
    let report = descriptor.report(ReportKind::Input, 0).unwrap();
    assert_eq!(report.fields[0].usages, [button(1)]);
    assert_eq!(report.pressed_usages(&[0, 1], 9), Ok(vec![button(1)]));
    assert_eq!(report.pressed_usages(&[0, 2], 9), Ok(vec![]));
    assert_eq!(report.pressed_usages(&[0, 3], 9), Ok(vec![]));

    let descriptor = report_with_locals(&[0x09, 1], &[0x81, 2]).unwrap();
    let report = descriptor.report(ReportKind::Input, 0).unwrap();
    assert_eq!(
        report.pressed_usages(&[0, 2], 9),
        Err(Error::ValueOutOfRange)
    );
    assert_eq!(
        report_with_locals(&delimited, &[0x81, 0]),
        Err(Error::InvalidItem)
    );

    let mut descriptor_bytes = vec![0x05, 1];
    descriptor_bytes.extend_from_slice(&delimited);
    descriptor_bytes.extend_from_slice(&[0xa1, 1, 0xc0]);
    assert_eq!(
        Descriptor::parse(&descriptor_bytes),
        Err(Error::InvalidItem)
    );
}

#[test]
fn designator_and_string_metadata_reset_and_aliases() {
    let bytes = [
        0x05, 1, 0x09, 5, 0x39, 1, 0x49, 3, 0x59,
        4, // Application designator index and range.
        0x79, 2, 0x89, 6, 0x99, 8, // Application string index and range.
        0xa1, 1, 0x09, 1, 0xa9, 1, 0x39, 9, 0x79, 10, 0xa9, 0, // Preferred alternative.
        0xa9, 1, 0x39, 11, 0x79, 12, 0xa9, 0, 0xa1, 0, // Nested physical collection.
        0x15, 0, 0x25, 1, 0x75, 2, 0x95, 3, 0x05, 9, 0x19, 1, 0x29, 3, 0x39, 20, 0x49, 22, 0x59,
        23, 0x79, 30, 0x89, 32, 0x99, 33, 0x81, 2, 0x09, 4, 0x95, 1, 0x81,
        2, // No local metadata inherited.
        0xc0, 0x09, 5, 0x81, 2, // No local metadata inherited across EndCollection.
        0xc0,
    ];
    let descriptor = Descriptor::parse(&bytes).unwrap();
    assert_eq!(descriptor.collections[0].designator_indices, [1, 3, 4]);
    assert_eq!(descriptor.collections[0].string_indices, [2, 6, 7, 8]);
    assert_eq!(descriptor.collections[1].designator_indices, [9]);
    assert_eq!(descriptor.collections[1].string_indices, [10]);
    let report = descriptor.report(ReportKind::Input, 0).unwrap();
    assert_eq!(report.fields[0].designator_indices, [20, 22, 23]);
    assert_eq!(report.fields[0].string_indices, [30, 32, 33]);
    for field in &report.fields[1..] {
        assert!(field.designator_indices.is_empty());
        assert!(field.string_indices.is_empty());
    }
    for (min, max) in [(0x49, 0x59), (0x89, 0x99)] {
        assert_eq!(
            report_with_locals(&[0x09, 1, min, 3, max, 2], &[0x81, 2]),
            Err(Error::InvalidRange)
        );
        assert_eq!(
            report_with_locals(&[0x09, 1, max, 2], &[0x81, 2]),
            Err(Error::InvalidRange)
        );
        assert_eq!(
            report_with_locals(&[0x09, 1, min, 1], &[0x81, 2]),
            Err(Error::Unbalanced)
        );
        assert_eq!(
            report_with_locals(&[0x09, 1, min, 1, 0xa9, 1], &[0x81, 2]),
            Err(Error::Unbalanced)
        );
        assert_eq!(
            report_with_locals(
                &[0x09, 1, min, 0, max | 2, 0xff, 0xff, 0xff, 0xff],
                &[0x81, 2]
            ),
            Err(Error::Limit)
        );
    }
}
