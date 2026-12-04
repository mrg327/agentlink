//! Methods on the generated enums (`enums.rs`): mappings from Claude Code's names.

use crate::enums::{PermMode, PrState};

impl PermMode {
    /// Claude Code's `permission_mode` value (hook payloads); `None` for a name this build does not know.
    pub fn from_claude(s: &str) -> Option<Self> {
        Some(match s {
            "default" | "manual" => PermMode::Default,
            "plan" => PermMode::Plan,
            "acceptEdits" => PermMode::AcceptEdits,
            "auto" => PermMode::Auto,
            "dontAsk" => PermMode::DontAsk,
            "bypassPermissions" => PermMode::Bypass,
            _ => return None,
        })
    }
}

impl PrState {
    /// The status line's `pr.review_state`; absent or unknown is `None` (no state reported).
    pub fn from_claude(s: Option<&str>) -> Self {
        match s {
            Some("pending") => PrState::Pending,
            Some("approved") => PrState::Approved,
            Some("changes_requested") => PrState::Changes,
            Some("draft") => PrState::Draft,
            _ => PrState::None,
        }
    }
}
