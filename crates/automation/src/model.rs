//! Domain types, errors, preview DTOs, and execution boundary for automations.

use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fmt;
use tuya_domain::{ChannelId, HomeId, PropertyValue, UserId};
use tuya_storage::StorageError;

/// Scene (manual explicit target states) vs rule (triggered automation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationKind {
    Scene,
    Rule,
}

impl AutomationKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Scene => "scene",
            Self::Rule => "rule",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, AutomationError> {
        match raw {
            "scene" => Ok(Self::Scene),
            "rule" => Ok(Self::Rule),
            other => Err(AutomationError::InvalidDefinition(format!(
                "unknown automation kind {other}"
            ))),
        }
    }
}

/// Supported automation trigger kinds stored in migration 004.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    Manual,
    Schedule,
    Countdown,
    Sensor,
    Sunrise,
    Sunset,
}

impl TriggerKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Schedule => "schedule",
            Self::Countdown => "countdown",
            Self::Sensor => "sensor",
            Self::Sunrise => "sunrise",
            Self::Sunset => "sunset",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, AutomationError> {
        match raw {
            "manual" => Ok(Self::Manual),
            "schedule" => Ok(Self::Schedule),
            "countdown" => Ok(Self::Countdown),
            "sensor" => Ok(Self::Sensor),
            "sunrise" => Ok(Self::Sunrise),
            "sunset" => Ok(Self::Sunset),
            other => Err(AutomationError::InvalidDefinition(format!(
                "unknown trigger kind {other}"
            ))),
        }
    }
}

/// Persisted trigger definition attached to an automation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trigger {
    pub id: String,
    pub kind: TriggerKind,
    pub spec_json: String,
}

/// Observation condition checked before any rule actions are dispatched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    pub id: String,
    pub channel_id: ChannelId,
    pub expected: PropertyValue,
    pub max_age_ms: i64,
}

/// Ordered target write inside a scene or rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub channel_id: ChannelId,
    pub desired: PropertyValue,
}

/// Home-scoped scene or automation rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Automation {
    pub home_id: HomeId,
    pub id: String,
    pub name: String,
    pub kind: AutomationKind,
    pub creator_id: UserId,
    pub enabled: bool,
    pub paused: bool,
    pub cooldown_ms: i64,
    pub max_chain_depth: u32,
    pub skip_missed: bool,
    pub created_ms: i64,
    pub triggers: Vec<Trigger>,
    pub conditions: Vec<Condition>,
    pub actions: Vec<Action>,
}

/// Status recorded in the `runs` table for an execution attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Succeeded,
    Partial,
    Failed,
    Skipped,
    Denied,
}

impl RunStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Denied => "denied",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, AutomationError> {
        match raw {
            "succeeded" => Ok(Self::Succeeded),
            "partial" => Ok(Self::Partial),
            "failed" => Ok(Self::Failed),
            "skipped" => Ok(Self::Skipped),
            "denied" => Ok(Self::Denied),
            other => Err(AutomationError::InvalidDefinition(format!(
                "unknown run status {other}"
            ))),
        }
    }
}

/// Per-action outcome recorded in execution history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcome {
    Planned,
    Confirmed,
    Failed,
    Unknown,
}

/// One action's recorded outcome inside a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult {
    pub position: usize,
    pub channel_id: ChannelId,
    pub desired: PropertyValue,
    pub outcome: ActionOutcome,
    pub detail: String,
}

/// Persisted execution history record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub id: String,
    pub automation_id: String,
    pub occurrence_key: String,
    pub dry_run: bool,
    pub chain_depth: u32,
    pub status: RunStatus,
    pub detail: String,
    pub results: Vec<ActionResult>,
    pub started_ms: i64,
    pub finished_ms: i64,
}

/// One affected channel shown in a scene preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenePreviewItem {
    pub channel_id: ChannelId,
    pub channel_name: String,
    pub current_value_json: Option<String>,
    pub desired: PropertyValue,
}

/// Preview of all channels changed when a scene runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenePreview {
    pub automation_id: String,
    pub name: String,
    pub items: Vec<ScenePreviewItem>,
}

/// Inputs for executing a scene or rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionRequest {
    pub home_id: HomeId,
    pub automation_id: String,
    pub occurrence_key: String,
    pub now_ms: i64,
    pub chain_depth: u32,
    pub dry_run: bool,
}

/// Errors produced by automation validation, scheduling, or execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutomationError {
    InvalidDefinition(String),
    InvalidSchedule(String),
    NotFound(String),
    GlobalStopActive,
    Disabled(String),
    DuplicateOccurrence(String),
    QueueFull {
        limit: usize,
    },
    ChainLimitExceeded {
        depth: u32,
        max: u32,
    },
    CreatorUnauthorized {
        automation_id: String,
        reason: String,
    },
    Storage(String),
    Serialization(String),
}

impl fmt::Display for AutomationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDefinition(msg) => write!(f, "invalid automation: {msg}"),
            Self::InvalidSchedule(msg) => write!(f, "invalid schedule: {msg}"),
            Self::NotFound(msg) => write!(f, "automation not found: {msg}"),
            Self::GlobalStopActive => f.write_str("global automation stop is active"),
            Self::Disabled(id) => write!(f, "automation {id} is disabled"),
            Self::DuplicateOccurrence(key) => {
                write!(f, "occurrence {key} already executed")
            }
            Self::QueueFull { limit } => write!(f, "automation action queue full (limit {limit})"),
            Self::ChainLimitExceeded { depth, max } => {
                write!(f, "causal chain depth {depth} exceeds max {max}")
            }
            Self::CreatorUnauthorized {
                automation_id,
                reason,
            } => write!(
                f,
                "creator lost access for automation {automation_id}; disabled ({reason})"
            ),
            Self::Storage(msg) => write!(f, "storage error: {msg}"),
            Self::Serialization(msg) => write!(f, "serialization error: {msg}"),
        }
    }
}

impl Error for AutomationError {}

impl From<rusqlite::Error> for AutomationError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Storage(err.to_string())
    }
}

impl From<StorageError> for AutomationError {
    fn from(err: StorageError) -> Self {
        Self::Storage(err.to_string())
    }
}

impl From<serde_json::Error> for AutomationError {
    fn from(err: serde_json::Error) -> Self {
        Self::Serialization(err.to_string())
    }
}

/// Dispatch boundary implemented by the command service or test fake.
pub trait ActionExecutor {
    fn execute_action(
        &mut self,
        request_id: &str,
        channel_id: &ChannelId,
        desired: &PropertyValue,
    ) -> (ActionOutcome, String);
}
