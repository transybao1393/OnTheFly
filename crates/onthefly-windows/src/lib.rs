//! Windows implementation of [`onthefly_types::Backend`]: on-demand screen
//! capture (GDI), UI Automation for the element list, `SendInput` for mouse
//! and keyboard, and low-level hooks to notice the user's own input.
//!
//! The crate builds on every OS. Off Windows it contains only [`logic`], the
//! pure part (coordinate mapping, role normalisation, key tables, input
//! coalescing, validation), so its tests run on any development machine.
//!
//! Requirements on the host process (see the notes on [`WindowsBackend`]):
//! it should declare per-monitor DPI awareness v2 in its manifest, and it
//! cannot drive windows of elevated processes unless it is elevated itself.

pub mod logic;

#[cfg(target_os = "windows")]
mod win;

#[cfg(target_os = "windows")]
pub use win::WindowsBackend;
