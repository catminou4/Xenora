// SPDX-License-Identifier: GPL-3.0-or-later

//! Cross-language fixture checks for the binary readers.
//!
//! The bytes are built by `scripts/audit/ui_template_oracle.py`, an
//! independent Python encoder written from the public Microsoft structures.
//! The expected fields below come from that decoder's output, not from the
//! Rust crate. `python3 scripts/audit/ui_template_oracle.py --check` rebuilds
//! the same bytes. This is synthetic cross-language evidence, not Windows
//! execution and not independent acceptance.

use xenora_ui_controls::accel::{AcceleratorMessage, AcceleratorTable};
use xenora_ui_controls::dialog::{
    BaseUnits, DialogKind, TemplateReference, map_dialog_rect, parse_template,
};
use xenora_ui_controls::menu::{MenuItemKind, parse_ex_template, parse_template as parse_menu};

const DIALOG_EX: &[u8] = include_bytes!("fixtures/dialog-ex.bin");
const DIALOG_CLASSIC: &[u8] = include_bytes!("fixtures/dialog-classic.bin");
const MENU_CLASSIC: &[u8] = include_bytes!("fixtures/menu-classic.bin");
const MENU_EX: &[u8] = include_bytes!("fixtures/menu-ex.bin");
const ACCEL: &[u8] = include_bytes!("fixtures/accel.bin");

#[test]
fn the_extended_dialog_fixture_matches_the_independent_decoder() {
    let template = parse_template(DIALOG_EX).expect("extended dialog fixture parses");
    assert_eq!(template.kind, DialogKind::Extended);
    assert_eq!(template.help_id, 66);
    assert_eq!(template.style, 0x00c8_00c0);
    assert_eq!(template.extended_style, 0);
    assert_eq!((template.rect.x, template.rect.y), (0, 0));
    assert_eq!((template.rect.width, template.rect.height), (240, 120));
    assert_eq!(template.menu, TemplateReference::Ordinal(5));
    assert_eq!(template.class, TemplateReference::None);
    assert_eq!(template.title, "Fixture");

    let font = template.font.as_ref().expect("font");
    assert_eq!(font.point_size, 9);
    assert_eq!(font.weight, 400);
    assert!(font.italic);
    assert_eq!(font.charset, 0);
    assert_eq!(font.typeface, "MS Shell Dlg");

    assert_eq!(template.items.len(), 2);
    let button = &template.items[0];
    assert_eq!(button.id, 1001);
    assert_eq!(button.style, 0x5001_0000);
    assert_eq!(button.help_id, 0);
    assert_eq!(button.class, TemplateReference::Ordinal(0x80));
    assert_eq!(button.title, TemplateReference::Name("OK".into()));
    assert_eq!(
        (
            button.rect.x,
            button.rect.y,
            button.rect.width,
            button.rect.height
        ),
        (10, 10, 60, 14)
    );
    assert!(button.creation_data.is_empty());

    let edit = &template.items[1];
    assert_eq!(edit.id, 1002);
    assert_eq!(edit.style, 0x5000_0000);
    assert_eq!(edit.class, TemplateReference::Ordinal(0x81));
    assert_eq!(edit.title, TemplateReference::None);
    assert_eq!(edit.creation_data, vec![1, 2, 3]);
    assert_eq!((edit.rect.width, edit.rect.height), (100, 12));
}

#[test]
fn the_classic_dialog_fixture_matches_the_independent_decoder() {
    let template = parse_template(DIALOG_CLASSIC).expect("classic dialog fixture parses");
    assert_eq!(template.kind, DialogKind::Classic);
    assert_eq!(template.style, 0x00c8_0040);
    assert_eq!((template.rect.x, template.rect.y), (1, 2));
    assert_eq!((template.rect.width, template.rect.height), (180, 90));
    assert_eq!(template.title, "Old");
    let font = template.font.as_ref().expect("font");
    assert_eq!(font.point_size, 8);
    assert_eq!(font.weight, 0);
    assert!(!font.italic);
    assert_eq!(font.typeface, "");
    assert_eq!(template.items.len(), 1);
    let item = &template.items[0];
    assert_eq!(item.id, 7);
    assert_eq!(item.style, 0x5001_0000);
    assert_eq!(item.class, TemplateReference::Ordinal(0x82));
    assert!(item.creation_data.is_empty());
}

#[test]
fn the_menu_fixtures_match_the_independent_decoder() {
    let classic = parse_menu(MENU_CLASSIC).expect("classic menu fixture parses");
    assert_eq!(classic.len(), 2);
    let file = classic.item(0).unwrap();
    assert_eq!(file.text, "&File");
    let MenuItemKind::Popup(children) = &file.kind else {
        panic!("File is a popup");
    };
    assert_eq!(children.len(), 2);
    assert_eq!(children.item(0).unwrap().command_id(), Some(100));
    assert_eq!(children.item(0).unwrap().text, "&New");
    let exit = children.item(1).unwrap();
    assert_eq!(exit.command_id(), Some(101));
    assert_eq!(exit.text, "E&xit");
    assert!(!exit.enabled);
    assert_eq!(classic.item(1).unwrap().command_id(), Some(900));
    assert_eq!(classic.item(1).unwrap().text, "&Help");

    let extended = parse_ex_template(MENU_EX).expect("extended menu fixture parses");
    assert_eq!(extended.len(), 2);
    let view = extended.item(0).unwrap();
    let MenuItemKind::Popup(children) = &view.kind else {
        panic!("View is a popup");
    };
    let grid = children.item(0).unwrap();
    assert_eq!(grid.command_id(), Some(200));
    assert!(grid.checked);
    assert_eq!(grid.text, "&Grid");
    assert_eq!(extended.item(1).unwrap().command_id(), Some(300));
    assert_eq!(extended.item(1).unwrap().text, "About");
}

#[test]
fn the_accelerator_fixture_matches_the_independent_decoder() {
    let table = AcceleratorTable::parse(ACCEL).expect("accelerator fixture parses");
    assert_eq!(table.len(), 3);
    assert_eq!(table.entries()[0].command, 40001);
    assert_eq!(table.entries()[1].command, 40002);
    assert_eq!(table.entries()[2].command, 40003);
    assert_eq!(
        table
            .find(AcceleratorMessage::VirtualKey {
                key: 0x41,
                shift: false,
                control: true,
                alt: false
            })
            .unwrap()
            .command,
        40001
    );
    assert_eq!(
        table
            .find(AcceleratorMessage::Character { key: 0x42 })
            .unwrap()
            .command,
        40002
    );
    assert_eq!(
        table
            .find(AcceleratorMessage::VirtualKey {
                key: 0x70,
                shift: true,
                control: false,
                alt: true
            })
            .unwrap()
            .command,
        40003
    );
}

#[test]
fn dialog_unit_conversion_uses_the_documented_quarters_and_eighths() {
    let base = BaseUnits::SHELL_8PT;
    assert_eq!((base.x, base.y), (6, 11));
    let rect = xenora_ui_controls::dialog::DialogRect {
        x: 5,
        y: 5,
        width: 4,
        height: 4,
    };
    let pixels = map_dialog_rect(rect, base).unwrap();
    // 5 * 6 / 4 = 7.5 rounds to 8; 5 * 11 / 8 = 6.875 rounds to 7;
    // 4 * 6 / 4 = 6; 4 * 11 / 8 = 5.5 rounds to 6.
    assert_eq!(pixels.x, 8);
    assert_eq!(pixels.y, 7);
    assert_eq!(pixels.width, 6);
    assert_eq!(pixels.height, 6);
}
