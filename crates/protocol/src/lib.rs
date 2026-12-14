//! Shared RustyMirror wire types.
//!
//! Platform-free by rule (`AGENTS.md`): no Windows/Android dependencies.
//! Wire formats are versioned here first, with tests, before either end
//! consumes them. The frame/control types land in Phase 3 (`TODO.md`);
//! until then this crate only carries the protocol version.

#![forbid(unsafe_code)]

/// Wire-format version. Bump on any incompatible header/control change.
pub const PROTOCOL_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use super::PROTOCOL_VERSION;

    #[test]
    fn protocol_version_is_set() {
        assert_eq!(PROTOCOL_VERSION, 1);
    }
}
