// SPDX-License-Identifier: GPL-3.0-or-later

//! Synchronous query completion for the admitted graphics profile.
//! https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ne-d3d11-d3d11_query
//! Timestamp queries use the guest monotonic performance clock around synchronous execution.
//! Pipeline statistics use reference-stage activity, not physical GPU hardware counters.
//! https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ns-d3d11-d3d11_query_data_pipeline_statistics

use super::{D3d11, E_INVALIDARG, E_NOTIMPL, E_POINTER, Kind, S_OK};
use crate::memory::GuestMemory;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Idle,
    Active(u64, u64),
    Ready(u64),
}

pub(super) struct Query {
    kind: u32,
    flags: u32,
    status: Status,
    pipeline_statistics: [u64; 11],
}

impl Query {
    pub(super) fn read(memory: &GuestMemory, address: u64, predicate: bool) -> Result<Self, u64> {
        let kind = memory.read_u32(address).map_err(|_| E_POINTER)?;
        let flags = memory
            .read_u32(address.checked_add(4).ok_or(E_POINTER)?)
            .map_err(|_| E_POINTER)?;
        if !matches!(kind, 0..=5) {
            return Err(E_NOTIMPL);
        }
        if predicate != (kind == 5) || flags != 0 {
            return Err(E_INVALIDARG);
        }
        Ok(Self {
            kind,
            flags,
            status: Status::Idle,
            pipeline_statistics: [0; 11],
        })
    }

    pub(super) fn data_size(&self) -> usize {
        match self.kind {
            0 | 5 => 4,
            3 => 16,
            4 => 88,
            _ => 8,
        }
    }

    pub(super) fn write_desc(&self, memory: &mut GuestMemory, address: u64) -> Result<(), u64> {
        let mut desc = [0; 8];
        desc[..4].copy_from_slice(&self.kind.to_le_bytes());
        desc[4..].copy_from_slice(&self.flags.to_le_bytes());
        memory.write_bytes(address, &desc).map_err(|_| E_POINTER)
    }
}

fn query(d: &D3d11, dev: u64, id: u64) -> Result<&Query, u64> {
    let object = d.live(id).ok_or(E_INVALIDARG)?;
    if object.device != Some(dev) {
        return Err(E_INVALIDARG);
    }
    let Kind::Query(query) = &object.kind else {
        return Err(E_INVALIDARG);
    };
    Ok(query)
}
fn query_mut(d: &mut D3d11, id: u64) -> Result<&mut Query, u64> {
    let Some(Kind::Query(query)) = d.live_mut(id).map(|object| &mut object.kind) else {
        return Err(E_INVALIDARG);
    };
    Ok(query)
}

pub(super) fn begin(d: &mut D3d11, context: u64, dev: u64, id: u64) -> Result<u64, u64> {
    let q = query(d, dev, id)?;
    if !matches!(q.kind, 1 | 3 | 4 | 5)
        || matches!(q.status, Status::Active(..))
        || d.context(context)?.predicate == id
    {
        return Err(E_INVALIDARG);
    }
    d.add_ref(id)?;
    let query = query_mut(d, id)?;
    query.status = Status::Active(context, 0);
    query.pipeline_statistics.fill(0);
    d.active_queries.entry(context).or_default().push(id);
    Ok(S_OK)
}

pub(super) fn end(
    d: &mut D3d11,
    state: &super::ServicesState,
    context: u64,
    dev: u64,
    id: u64,
) -> Result<u64, u64> {
    let q = query(d, dev, id)?;
    if d.context(context)?.predicate == id {
        return Err(E_INVALIDARG);
    }
    let (value, active) = match (q.kind, q.status) {
        (0, _) => (1, false),
        (2, _) => (state.clock.performance_count(), false),
        (1 | 3 | 4 | 5, Status::Active(owner, count)) if owner == context => (count, true),
        _ => return Err(E_INVALIDARG),
    };
    query_mut(d, id)?.status = Status::Ready(value);
    if active {
        let ids = d.active_queries.get_mut(&context).ok_or(E_INVALIDARG)?;
        ids.retain(|&other| other != id);
        if ids.is_empty() {
            d.active_queries.remove(&context);
        }
        d.release(id)?;
    }
    Ok(S_OK)
}

pub(super) fn get_data(
    d: &D3d11,
    dev: u64,
    id: u64,
    out: u64,
    size: u32,
    flags: u32,
    memory: &mut GuestMemory,
) -> Result<u64, u64> {
    let q = query(d, dev, id)?;
    if flags & !1 != 0 || (out == 0 && size != 0) || (out != 0 && size as usize != q.data_size()) {
        return Err(E_INVALIDARG);
    }
    let Status::Ready(value) = q.status else {
        return Ok(1);
    };
    if out != 0 {
        let bytes = match q.kind {
            0 | 5 => u32::from(value != 0).to_le_bytes().to_vec(),
            3 => {
                let mut data = vec![0; 16];
                data[..8].copy_from_slice(&super::super::PERFORMANCE_FREQUENCY.to_le_bytes());
                data
            }
            4 => q
                .pipeline_statistics
                .iter()
                .flat_map(|counter| counter.to_le_bytes())
                .collect(),
            _ => value.to_le_bytes().to_vec(),
        };
        memory.write_bytes(out, &bytes).map_err(|_| E_POINTER)?;
    }
    Ok(S_OK)
}

pub(super) fn is_ready(d: &D3d11, dev: u64, id: u64) -> Result<bool, u64> {
    Ok(matches!(query(d, dev, id)?.status, Status::Ready(_)))
}

pub(super) fn requires_begin(d: &D3d11, dev: u64, id: u64) -> Result<bool, u64> {
    Ok(matches!(query(d, dev, id)?.kind, 1 | 3 | 4 | 5))
}

pub(super) fn should_skip(d: &D3d11, context: u64, dev: u64) -> Result<bool, u64> {
    let b = d.context(context)?;
    if b.predicate == 0 {
        return Ok(false);
    }
    let q = query(d, dev, b.predicate)?;
    let Status::Ready(value) = q.status else {
        return Err(E_INVALIDARG);
    };
    Ok((value != 0) == b.predicate_value)
}

pub(super) fn has_occlusion(d: &D3d11, context: u64) -> bool {
    d.active_queries.get(&context).is_some_and(|ids| {
        ids.iter().any(|&id| {
        matches!(d.live(id).map(|o| &o.kind), Some(Kind::Query(q)) if matches!(q.kind, 1 | 5))
    })
    })
}

pub(super) fn has_pipeline(d: &D3d11, context: u64) -> bool {
    d.active_queries.get(&context).is_some_and(|ids| {
        ids.iter().any(|&id| {
        matches!(d.live(id).map(|object|&object.kind),Some(Kind::Query(query)) if query.kind==4)
    })
    })
}

/// ABI order: IA vertices, IA primitives, VS, GS invocations, GS primitives,
/// clipper invocations, clipper primitives, PS, HS, DS, CS invocations.
pub(super) fn add_pipeline(d: &mut D3d11, context: u64, counters: [u64; 11]) -> Result<(), u64> {
    let ids = d.active_queries.get(&context).cloned().unwrap_or_default();
    for id in ids {
        let query = query_mut(d, id)?;
        if query.kind == 4 && matches!(query.status,Status::Active(owner,_) if owner==context) {
            for (total, addition) in query.pipeline_statistics.iter_mut().zip(counters) {
                *total = total.saturating_add(addition);
            }
        }
    }
    Ok(())
}

pub(super) fn add_visible(d: &mut D3d11, context: u64, visible: usize) -> Result<(), u64> {
    let ids = d.active_queries.get(&context).cloned().unwrap_or_default();
    for id in ids {
        let q = query_mut(d, id)?;
        if let Status::Active(owner, count) = &mut q.status
            && matches!(q.kind, 1 | 5)
            && *owner == context
        {
            *count = count.saturating_add(visible as u64);
        }
    }
    Ok(())
}

pub(super) fn retire_context(d: &mut D3d11, context: u64) -> Result<(), u64> {
    for id in d.active_queries.remove(&context).unwrap_or_default() {
        query_mut(d, id)?.status = Status::Idle;
        d.release(id)?;
    }
    Ok(())
}

/// A failed replay leaves earlier immediate queries active, while abandoning
/// queries whose matching End did not execute in the failed command list.
pub(super) fn retire_replay_queries(
    d: &mut D3d11,
    context: u64,
    prior_queries: &[u64],
) -> Result<(), u64> {
    let mut abandoned = Vec::new();
    if let Some(active) = d.active_queries.get_mut(&context) {
        active.retain(|id| {
            if prior_queries.contains(id) {
                true
            } else {
                abandoned.push(*id);
                false
            }
        });
        if active.is_empty() {
            d.active_queries.remove(&context);
        }
    }
    for id in abandoned {
        query_mut(d, id)?.status = Status::Idle;
        d.release(id)?;
    }
    Ok(())
}
