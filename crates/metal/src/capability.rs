//! Unified host capability profile for production backend selection.
//!
//! Production execution must never infer support from success or failure of a
//! later operation: every selectable feature is probed once from the device
//! and reported as an explicit, classified capability. The profile is the
//! single source of truth used by the runtime to choose between native Metal
//! execution, classified CPU-reference execution and explicit refusal.

use objc2::rc::autoreleasepool;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLArgumentBuffersTier, MTLDevice, MTLGPUFamily};

/// One classified capability line in [`CapabilityProfile`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    /// Present on this device.
    Supported,
    /// Absent on this device; dependent features must be refused explicitly.
    Unsupported,
}

impl Capability {
    #[must_use]
    pub fn is_supported(self) -> bool {
        self == Self::Supported
    }
}

/// Probed capabilities of one Metal device relevant to Xenora's bounded
/// production execution profiles.
#[derive(Clone, Debug)]
pub struct CapabilityProfile {
    /// Human-readable device name for evidence records.
    pub device_name: String,
    /// Apple GPU family 7: nonuniform threadgroups and object/mesh render
    /// pipelines. `NativeCompute::new` already refuses devices without it, so
    /// a constructed profile always reports it supported; the field exists so
    /// evidence records state the requirement explicitly.
    pub apple_family_7: Capability,
    /// Apple GPU family 9: mesh draws inside indirect command buffers.
    pub mesh_indirect_commands: Capability,
    /// Metal argument buffers tier 2: required for SM 6.6 bindless descriptor
    /// tables and their generated resource IDs.
    pub argument_buffers_tier2: Capability,
    /// `MTLDevice.supportsRaytracing`: required for native acceleration
    /// structures and intersection queries.
    pub raytracing: Capability,
}

impl CapabilityProfile {
    /// Probe a device once. This performs no allocation beyond the evidence
    /// strings and never fails: absence of a feature is data, not an error.
    #[must_use]
    pub fn query(device: &ProtocolObject<dyn MTLDevice>) -> Self {
        autoreleasepool(|_| Self::query_in_pool(device))
    }

    fn query_in_pool(device: &ProtocolObject<dyn MTLDevice>) -> Self {
        let tier2 = device.argumentBuffersSupport() == MTLArgumentBuffersTier::Tier2;
        Self {
            device_name: device.name().to_string(),
            apple_family_7: if device.supportsFamily(MTLGPUFamily::Apple7) {
                Capability::Supported
            } else {
                Capability::Unsupported
            },
            mesh_indirect_commands: if device.supportsFamily(MTLGPUFamily::Apple9) {
                Capability::Supported
            } else {
                Capability::Unsupported
            },
            argument_buffers_tier2: if tier2 {
                Capability::Supported
            } else {
                Capability::Unsupported
            },
            raytracing: if device.supportsRaytracing() {
                Capability::Supported
            } else {
                Capability::Unsupported
            },
        }
    }

    /// One-line evidence summary for diagnostics and execution records.
    #[must_use]
    pub fn evidence_line(&self) -> String {
        fn mark(capability: Capability) -> &'static str {
            match capability {
                Capability::Supported => "yes",
                Capability::Unsupported => "no",
            }
        }
        format!(
            "device={} family7={} meshIndirect={} argumentBuffersTier2={} raytracing={}",
            self.device_name,
            mark(self.apple_family_7),
            mark(self.mesh_indirect_commands),
            mark(self.argument_buffers_tier2),
            mark(self.raytracing),
        )
    }
}

impl crate::NativeCompute {
    /// Probe this device's capability profile once.
    #[must_use]
    pub fn capability_profile(&self) -> CapabilityProfile {
        CapabilityProfile::query(self.device())
    }
}
