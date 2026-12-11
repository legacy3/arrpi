//! Creator-owned issue mutations distinguish closing from fixing.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    Fixed,
    Duplicate,
    Wontfix,
    External,
}

impl CloseReason {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Duplicate => "duplicate",
            Self::Wontfix => "wontfix",
            Self::External => "external",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Close {
    pub issue_id: u64,
    pub reason: CloseReason,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Comment {
    pub issue_id: u64,
    pub message: String,
}
