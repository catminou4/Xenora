// SPDX-License-Identifier: GPL-3.0-or-later

//! Wiping of key material and temporary secret buffers held by the CNG
//! services. This covers the buffers Xenora owns. Expanded round keys and
//! keyed HMAC states held inside the packaged RustCrypto values, and copies a
//! compiler may leave on the stack, are outside its reach.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{Ordering, compiler_fence};

/// Overwrite `bytes` with zeroes through writes the optimiser may not drop.
pub(super) fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned and exclusively borrowed `u8`.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// A fixed-size host buffer that is wiped when dropped. It is sized once, so no
/// reallocation can leave a stale copy behind.
pub(super) struct SecretBytes(Box<[u8]>);

impl SecretBytes {
    /// Allocate `length` zero bytes, or report that the host cannot.
    pub(super) fn zeroed(length: usize) -> Option<Self> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(length).ok()?;
        bytes.resize(length, 0);
        Some(Self(bytes.into_boxed_slice()))
    }
}

impl Deref for SecretBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl DerefMut for SecretBytes {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::{SecretBytes, wipe};

    #[test]
    fn wipe_clears_every_byte() {
        let mut bytes = [0xA5u8; 67];
        wipe(&mut bytes);
        assert_eq!(bytes, [0u8; 67]);
        let buffer = SecretBytes::zeroed(33).unwrap();
        assert_eq!(&*buffer, &[0u8; 33]);
    }
}
