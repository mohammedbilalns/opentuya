//! Home-scoped scenes, timezone-aware schedules, conditions, and safe rule execution.

pub mod engine;
pub mod model;
pub mod schedule;
pub mod store;

pub use engine::{AutomationEngine, PreparedRun};
pub use model::{
    Action, ActionExecutor, ActionOutcome, ActionResult, Automation, AutomationError,
    AutomationKind, Condition, ExecutionRequest, RunRecord, RunStatus, ScenePreview,
    ScenePreviewItem, Trigger, TriggerKind,
};
pub use schedule::{
    GeoLocation, ScheduleDecision, SolarEvent, countdown_due, daily_schedule_due, sensor_matches,
    solar_event_due, sunrise_sunset_utc,
};
pub use store::{
    disable_automation, get_automation, list_runs, preview_scene, save_automation, set_paused,
};
