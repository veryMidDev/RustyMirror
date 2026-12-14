//! Thin platform shims only (see the thin-shim rule in `AGENTS.md`).
//!
//! Future contents, each behind a narrow Rust-facing API:
//! - Windows IDD driver glue (Phase 1, gate D1)
//! - Android MediaCodec / wgpu interop (Phase 4, gate D3)
//!
//! No protocol, encode-policy, UI, or state logic belongs here — that
//! stays in Rust in the `host`/`android` crates. Phase 0 ships an empty
//! shim crate so the workspace layout and lint boundary exist early.
