//! The time a step took, where a clock exists. In a browser's WebAssembly
//! (`wasm32-unknown-unknown`) `std::time::Instant::now` panics, so there every
//! reading is zero. Times are reported, in the journal and build-meta, and are
//! never part of a build's outputs, so no output depends on them.

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub(crate) use std::time::Instant;

/// A clock that reads zero (see the module).
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Instant;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
impl Instant {
    pub(crate) fn now() -> Self {
        Instant
    }

    pub(crate) fn elapsed(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
}
