// SPDX-License-Identifier: GPL-3.0-or-later

//! Session-scoped names for synthetic kernel objects.

use super::{
    events::Waitable,
    file_mapping::{BackingReservations, NamedMapping},
    jobs::Job,
    mailslots::MailslotNamespace,
    named_pipes::PipeNamespace,
};
use crate::memory::GuestMemory;
use std::collections::BTreeMap;
use std::sync::{Mutex, Weak};

const MAX_NAMES: usize = 1024;
const MAX_NAME_UNITS: usize = 260;
const ERROR_INVALID_NAME: u32 = 123;
const ERROR_NOACCESS: u32 = 998;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;

#[derive(Default)]
pub(super) struct SessionNamespace {
    pub(super) process_launches: std::sync::atomic::AtomicUsize,
    pub(super) named: Mutex<NamedObjects>,
    pub(super) backings: Mutex<BackingReservations>,
    pub(super) pipes: Mutex<PipeNamespace>,
    pub(super) mailslots: Mutex<MailslotNamespace>,
}

#[derive(Clone)]
pub(super) enum NamedObject {
    Waitable(Weak<Mutex<Waitable>>),
    Mapping(Weak<NamedMapping>),
    Job(Weak<Job>),
}

impl NamedObject {
    fn alive(&self) -> bool {
        match self {
            Self::Waitable(value) => value.strong_count() != 0,
            Self::Mapping(value) => value.strong_count() != 0,
            Self::Job(value) => value.strong_count() != 0,
        }
    }
}

#[derive(Default)]
pub(super) struct NamedObjects {
    entries: BTreeMap<String, NamedObject>,
}

impl NamedObjects {
    pub(super) fn get(&mut self, name: &str) -> Option<NamedObject> {
        self.entries.retain(|_, value| value.alive());
        self.entries.get(name).cloned()
    }

    pub(super) fn check_capacity(&mut self) -> Result<(), u32> {
        self.entries.retain(|_, value| value.alive());
        if self.entries.len() >= MAX_NAMES {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        Ok(())
    }

    pub(super) fn insert(&mut self, name: String, object: NamedObject) -> Result<(), u32> {
        self.check_capacity()?;
        self.entries.insert(name, object);
        Ok(())
    }
}

/// Narrow guest names use the existing UTF-8 console code page. Windows
/// kernel names are case sensitive; the unprefixed namespace is Local.
pub(super) fn read_name(memory: &GuestMemory, address: u64, wide: bool) -> Result<String, u32> {
    if address == 0 {
        return Err(ERROR_INVALID_NAME);
    }
    let (limit, unit_size) = if wide {
        (MAX_NAME_UNITS, 2)
    } else {
        (MAX_NAME_UNITS * 3, 1)
    };
    let mut units = Vec::new();
    for index in 0..=limit {
        let at = address
            .checked_add(index as u64 * unit_size)
            .ok_or(ERROR_NOACCESS)?;
        let unit = if wide {
            memory.read_u16(at)
        } else {
            memory.read_u8(at).map(u16::from)
        }
        .map_err(|_| ERROR_NOACCESS)?;
        if unit != 0 {
            units.push(unit);
            continue;
        }
        let name = if wide {
            String::from_utf16(&units).map_err(|_| ERROR_INVALID_NAME)?
        } else {
            String::from_utf8(units.into_iter().map(|unit| unit as u8).collect())
                .map_err(|_| ERROR_INVALID_NAME)?
        };
        if name.encode_utf16().count() > MAX_NAME_UNITS {
            return Err(ERROR_INVALID_NAME);
        }
        let (global, text) = if let Some(text) = name.strip_prefix("Global\\") {
            (true, text)
        } else {
            (false, name.strip_prefix("Local\\").unwrap_or(&name))
        };
        if text.is_empty() || text.contains('\\') || text.chars().any(char::is_control) {
            return Err(ERROR_INVALID_NAME);
        }
        return Ok(if global {
            format!("Global\\{text}")
        } else {
            text.to_owned()
        });
    }
    Err(ERROR_INVALID_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPermissions;
    use std::sync::Arc;

    #[test]
    fn names_are_bounded_and_local_aliases_default() {
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 4096, MemoryPermissions::READ_WRITE)
            .unwrap();
        for (name, expected) in [
            ("Name", Ok("Name")),
            ("Local\\Name", Ok("Name")),
            ("Global\\Name", Ok("Global\\Name")),
            ("local\\Name", Err(ERROR_INVALID_NAME)),
            ("Local\\", Err(ERROR_INVALID_NAME)),
            ("A\\B", Err(ERROR_INVALID_NAME)),
            ("", Err(ERROR_INVALID_NAME)),
        ] {
            memory.write_bytes(0x1000, name.as_bytes()).unwrap();
            memory.write_u8(0x1000 + name.len() as u64, 0).unwrap();
            assert_eq!(
                read_name(&memory, 0x1000, false)
                    .as_deref()
                    .map_err(|error| *error),
                expected
            );
        }
        memory.write_bytes(0x1000, &[b'A'; 261]).unwrap();
        memory.write_u8(0x1000 + 261, 0).unwrap();
        assert_eq!(read_name(&memory, 0x1000, false), Err(ERROR_INVALID_NAME));
    }

    #[test]
    fn quota_recovers_after_live_objects_drop() {
        let mut names = NamedObjects::default();
        let object = Arc::new(Mutex::new(Waitable::Event {
            manual_reset: true,
            signaled: false,
        }));
        for index in 0..MAX_NAMES {
            names
                .insert(
                    index.to_string(),
                    NamedObject::Waitable(Arc::downgrade(&object)),
                )
                .unwrap();
        }
        assert_eq!(
            names.insert(
                "extra".into(),
                NamedObject::Waitable(Arc::downgrade(&object))
            ),
            Err(ERROR_NOT_ENOUGH_MEMORY)
        );
        drop(object);
        let next = Arc::new(Mutex::new(Waitable::Event {
            manual_reset: true,
            signaled: true,
        }));
        names
            .insert("extra".into(), NamedObject::Waitable(Arc::downgrade(&next)))
            .unwrap();
        assert!(names.get("0").is_none());
        assert!(names.get("extra").is_some());
    }
}
