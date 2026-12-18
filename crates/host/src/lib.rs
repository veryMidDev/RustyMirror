//! RustyMirror host library: capture, encode policy, and USB session server.
//!
//! `main.rs` stays the Rune host UI; headless binaries live in `src/bin/`.
//! Windows-only capture lives in [`capture`]; encoding and session logic are
//! platform-free so they are exercised by `cargo test`.
//!
//! Workspace lints deny `unsafe_code`; `capture` is the single documented
//! platform shim module that opts out for DXGI/D3D11 COM calls.

pub mod encode;
pub mod session;

#[cfg(windows)]
pub mod capture;
