// SPDX-License-Identifier: GPL-3.0-or-later
//! Names in the bounded guest namespace. No host or network lookup.

use super::security;
use crate::{cpu::ExitReason, memory::GuestMemory, runtime::ServiceContext};
use xenora_security::{GenericMapping, Luid, Sid, lookup_privilege_name, lookup_privilege_value};

type Outcome = Result<u64, ExitReason>;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NOACCESS: u32 = 998;
const ERROR_NO_SUCH_PRIVILEGE: u32 = 1313;
const ERROR_NONE_MAPPED: u32 = 1332;

fn fail(context: &ServiceContext<'_>, error: u32) -> Outcome {
    context.state.fail(context.teb, error, 0)
}

fn string(memory: &GuestMemory, address: u64, wide: bool) -> Option<String> {
    if address == 0 {
        return None;
    }
    let mut units = Vec::new();
    for index in 0..256 {
        let pointer = address.checked_add(index * if wide { 2 } else { 1 })?;
        let unit = if wide {
            memory.read_u16(pointer).ok()?
        } else {
            u16::from(memory.read_u8(pointer).ok()?)
        };
        if unit == 0 {
            return String::from_utf16(&units).ok();
        }
        units.push(unit);
    }
    None
}

fn local_system(memory: &GuestMemory, system: u64, wide: bool) -> bool {
    system == 0
        || string(memory, system, wide).is_some_and(|name| {
            name.is_empty() || name == "." || name.eq_ignore_ascii_case("XENORA")
        })
}

fn text_bytes(text: &str, wide: bool) -> Vec<u8> {
    if wide {
        text.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        text.bytes().chain([0]).collect()
    }
}

fn privilege_value(
    context: &mut ServiceContext<'_>,
    system: u64,
    name: u64,
    output: u64,
    wide: bool,
) -> Outcome {
    if !local_system(context.memory, system, wide) {
        return fail(context, ERROR_NONE_MAPPED);
    }
    let Some(name) = string(context.memory, name, wide) else {
        return fail(context, ERROR_INVALID_PARAMETER);
    };
    let Some(luid) = lookup_privilege_value(&name) else {
        return fail(context, ERROR_NO_SUCH_PRIVILEGE);
    };
    if output == 0 || context.memory.check_write(output, 8).is_err() {
        return fail(context, ERROR_NOACCESS);
    }
    context
        .memory
        .write_u64(output, luid.to_raw())
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

fn privilege_name(
    context: &mut ServiceContext<'_>,
    system: u64,
    luid: u64,
    output: u64,
    length: u64,
    wide: bool,
) -> Outcome {
    if !local_system(context.memory, system, wide) {
        return fail(context, ERROR_NONE_MAPPED);
    }
    let Ok(luid) = context.memory.read_u64(luid) else {
        return fail(context, ERROR_NOACCESS);
    };
    let Some(name) = lookup_privilege_name(Luid::from_raw(luid)) else {
        return fail(context, ERROR_NO_SUCH_PRIVILEGE);
    };
    let Ok(capacity) = context.memory.read_u32(length) else {
        return fail(context, ERROR_NOACCESS);
    };
    let bytes = text_bytes(name, wide);
    let chars = name.len() as u32;
    if output == 0 || capacity <= chars {
        context
            .memory
            .write_u32(length, chars + 1)
            .map_err(ExitReason::MemoryFault)?;
        return fail(context, ERROR_INSUFFICIENT_BUFFER);
    }
    context
        .memory
        .check_write(length, 4)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_bytes(output, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_u32(length, chars)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(crate) fn lookup_privilege_value_a(
    context: &mut ServiceContext<'_>,
    system: u64,
    name: u64,
    output: u64,
) -> Outcome {
    privilege_value(context, system, name, output, false)
}
pub(crate) fn lookup_privilege_value_w(
    context: &mut ServiceContext<'_>,
    system: u64,
    name: u64,
    output: u64,
) -> Outcome {
    privilege_value(context, system, name, output, true)
}
pub(crate) fn lookup_privilege_name_a(
    context: &mut ServiceContext<'_>,
    system: u64,
    luid: u64,
    output: u64,
    length: u64,
) -> Outcome {
    privilege_name(context, system, luid, output, length, false)
}
pub(crate) fn lookup_privilege_name_w(
    context: &mut ServiceContext<'_>,
    system: u64,
    luid: u64,
    output: u64,
    length: u64,
) -> Outcome {
    privilege_name(context, system, luid, output, length, true)
}

struct Account {
    sid: &'static str,
    name: &'static str,
    domain: &'static str,
    kind: u32,
}
const ACCOUNTS: &[Account] = &[
    Account {
        sid: "S-1-5-21-0-0-1-500",
        name: "Administrator",
        domain: "XENORA",
        kind: 1,
    },
    Account {
        sid: "S-1-5-21-0-0-1-501",
        name: "Guest",
        domain: "XENORA",
        kind: 1,
    },
    Account {
        sid: "S-1-5-1000",
        name: "xenora",
        domain: "XENORA",
        kind: 1,
    },
    Account {
        sid: "S-1-5-32-545",
        name: "Users",
        domain: "BUILTIN",
        kind: 4,
    },
    Account {
        sid: "S-1-5-32-544",
        name: "Administrators",
        domain: "BUILTIN",
        kind: 4,
    },
    Account {
        sid: "S-1-1-0",
        name: "Everyone",
        domain: "",
        kind: 5,
    },
    Account {
        sid: "S-1-5-11",
        name: "Authenticated Users",
        domain: "NT AUTHORITY",
        kind: 5,
    },
    Account {
        sid: "S-1-5-4",
        name: "INTERACTIVE",
        domain: "NT AUTHORITY",
        kind: 5,
    },
    Account {
        sid: "S-1-5-18",
        name: "SYSTEM",
        domain: "NT AUTHORITY",
        kind: 5,
    },
    Account {
        sid: "S-1-5-19",
        name: "LOCAL SERVICE",
        domain: "NT AUTHORITY",
        kind: 5,
    },
    Account {
        sid: "S-1-5-20",
        name: "NETWORK SERVICE",
        domain: "NT AUTHORITY",
        kind: 5,
    },
    Account {
        sid: "S-1-16-4096",
        name: "Low Mandatory Level",
        domain: "Mandatory Label",
        kind: 10,
    },
    Account {
        sid: "S-1-16-8192",
        name: "Medium Mandatory Level",
        domain: "Mandatory Label",
        kind: 10,
    },
    Account {
        sid: "S-1-16-12288",
        name: "High Mandatory Level",
        domain: "Mandatory Label",
        kind: 10,
    },
];
#[allow(clippy::too_many_arguments)]
fn account_output(
    context: &mut ServiceContext<'_>,
    account: &Account,
    primary: &[u8],
    primary_count: u32,
    output: u64,
    length: u64,
    domain: u64,
    domain_len: u64,
    kind: u64,
    wide: bool,
) -> Outcome {
    let domain_bytes = text_bytes(account.domain, wide);
    let domain_count = account.domain.len() as u32 + 1;
    let capacities = (
        context.memory.read_u32(length),
        context.memory.read_u32(domain_len),
    );
    let (Ok(capacity), Ok(domain_capacity)) = capacities else {
        return fail(context, ERROR_NOACCESS);
    };
    context
        .memory
        .check_write(length, 4)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .check_write(domain_len, 4)
        .map_err(ExitReason::MemoryFault)?;
    if capacity < primary_count || domain_capacity < domain_count || output == 0 || domain == 0 {
        context
            .memory
            .write_u32(length, primary_count)
            .map_err(ExitReason::MemoryFault)?;
        context
            .memory
            .write_u32(domain_len, domain_count)
            .map_err(ExitReason::MemoryFault)?;
        return fail(context, ERROR_INSUFFICIENT_BUFFER);
    }
    if kind == 0 {
        return fail(context, ERROR_NOACCESS);
    }
    for (address, size) in [
        (output, primary.len()),
        (domain, domain_bytes.len()),
        (kind, 4),
    ] {
        context
            .memory
            .check_write(address, size)
            .map_err(ExitReason::MemoryFault)?;
    }
    context
        .memory
        .write_bytes(output, primary)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_bytes(domain, &domain_bytes)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_u32(kind, account.kind)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_u32(length, primary_count)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_u32(domain_len, domain_count)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

#[allow(clippy::too_many_arguments)]
fn account_sid(
    context: &mut ServiceContext<'_>,
    system: u64,
    sid: u64,
    output: u64,
    length: u64,
    domain: u64,
    domain_len: u64,
    kind: u64,
    wide: bool,
) -> Outcome {
    if !local_system(context.memory, system, wide) {
        return fail(context, ERROR_NONE_MAPPED);
    }
    let Some(sid) = security::read_sid(context.memory, sid) else {
        return fail(context, 1337);
    };
    let Some(account) = ACCOUNTS.iter().find(|account| {
        account
            .sid
            .parse::<Sid>()
            .is_ok_and(|expected| expected == sid)
    }) else {
        return fail(context, ERROR_NONE_MAPPED);
    };
    let bytes = text_bytes(account.name, wide);
    account_output(
        context,
        account,
        &bytes,
        account.name.len() as u32 + 1,
        output,
        length,
        domain,
        domain_len,
        kind,
        wide,
    )
}

#[allow(clippy::too_many_arguments)]
fn account_name(
    context: &mut ServiceContext<'_>,
    system: u64,
    name: u64,
    output: u64,
    length: u64,
    domain: u64,
    domain_len: u64,
    kind: u64,
    wide: bool,
) -> Outcome {
    if !local_system(context.memory, system, wide) {
        return fail(context, ERROR_NONE_MAPPED);
    }
    let Some(name) = string(context.memory, name, wide) else {
        return fail(context, ERROR_INVALID_PARAMETER);
    };
    let Some(account) = ACCOUNTS.iter().find(|account| {
        name.eq_ignore_ascii_case(account.name)
            || name.split_once('\\').is_some_and(|(domain, name)| {
                domain.eq_ignore_ascii_case(account.domain)
                    && name.eq_ignore_ascii_case(account.name)
            })
    }) else {
        return fail(context, ERROR_NONE_MAPPED);
    };
    let bytes = account
        .sid
        .parse::<Sid>()
        .and_then(|sid| sid.to_bytes())
        .map_err(|_| ExitReason::ServiceAbiViolation)?;
    account_output(
        context,
        account,
        &bytes,
        bytes.len() as u32,
        output,
        length,
        domain,
        domain_len,
        kind,
        wide,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lookup_account_sid_a(
    context: &mut ServiceContext<'_>,
    system: u64,
    sid: u64,
    output: u64,
    length: u64,
    domain: u64,
    domain_len: u64,
    kind: u64,
) -> Outcome {
    account_sid(
        context, system, sid, output, length, domain, domain_len, kind, false,
    )
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn lookup_account_sid_w(
    context: &mut ServiceContext<'_>,
    system: u64,
    sid: u64,
    output: u64,
    length: u64,
    domain: u64,
    domain_len: u64,
    kind: u64,
) -> Outcome {
    account_sid(
        context, system, sid, output, length, domain, domain_len, kind, true,
    )
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn lookup_account_name_a(
    context: &mut ServiceContext<'_>,
    system: u64,
    name: u64,
    output: u64,
    length: u64,
    domain: u64,
    domain_len: u64,
    kind: u64,
) -> Outcome {
    account_name(
        context, system, name, output, length, domain, domain_len, kind, false,
    )
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn lookup_account_name_w(
    context: &mut ServiceContext<'_>,
    system: u64,
    name: u64,
    output: u64,
    length: u64,
    domain: u64,
    domain_len: u64,
    kind: u64,
) -> Outcome {
    account_name(
        context, system, name, output, length, domain, domain_len, kind, true,
    )
}

pub(crate) fn map_generic_mask(
    context: &mut ServiceContext<'_>,
    mask: u64,
    mapping: u64,
) -> Result<(), ExitReason> {
    let value = context
        .memory
        .read_u32(mask)
        .map_err(ExitReason::MemoryFault)?;
    let mut bytes = [0; 16];
    context
        .memory
        .read_bytes(mapping, &mut bytes)
        .map_err(ExitReason::MemoryFault)?;
    let get = |index| u32::from_le_bytes(bytes[index..index + 4].try_into().expect("mapping word"));
    let mapping = GenericMapping {
        generic_read: get(0),
        generic_write: get(4),
        generic_execute: get(8),
        generic_all: get(12),
    };
    context
        .memory
        .write_u32(mask, mapping.map(value))
        .map_err(ExitReason::MemoryFault)
}
