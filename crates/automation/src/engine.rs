//! Guarded automation execution engine enforcing stop, queue, chain, cooldown, and auth checks.

use crate::model::{
    ActionExecutor, ActionOutcome, ActionResult, Automation, AutomationError, ExecutionRequest,
    RunRecord, RunStatus,
};
use crate::store::{disable_automation, get_automation};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use tuya_domain::{ChannelId, HomeId, PropertyValue};
use tuya_storage::list_authorized_channels;

/// Outcome of validating and reserving an automation execution before dispatching actions.
pub enum PreparedRun {
    /// Execution short-circuited (paused, cooldown, unmet condition, chain limit, or dry run).
    Finished(RunRecord),
    /// Actions are reserved in the queue and ready to dispatch through the command service.
    Ready(Automation),
}

/// Executes scenes and rules with bounded queueing, deduplication, and creator auth rechecks.
pub struct AutomationEngine {
    queue_capacity: usize,
    queued_actions: usize,
    global_stopped: bool,
    run_seq: u64,
}

impl AutomationEngine {
    pub fn new(queue_capacity: usize) -> Self {
        Self {
            queue_capacity: queue_capacity.max(1),
            queued_actions: 0,
            global_stopped: false,
            run_seq: 0,
        }
    }

    /// Engage or clear the global automation emergency stop.
    pub fn set_global_stop(&mut self, stopped: bool) {
        self.global_stopped = stopped;
    }

    pub fn is_global_stopped(&self) -> bool {
        self.global_stopped
    }

    /// Execute one scene or rule occurrence and persist the outcome in `runs`.
    pub fn execute(
        &mut self,
        conn: &Connection,
        req: &ExecutionRequest,
        executor: &mut dyn ActionExecutor,
    ) -> Result<RunRecord, AutomationError> {
        let auto = match self.prepare_run(conn, req)? {
            PreparedRun::Finished(record) => return Ok(record),
            PreparedRun::Ready(auto) => auto,
        };
        let mut results = Vec::with_capacity(auto.actions.len());
        for (position, action) in auto.actions.iter().enumerate() {
            let action_req = format!("auto:{}:{}:{position}", auto.id, req.occurrence_key);
            let (outcome, detail) =
                executor.execute_action(&action_req, &action.channel_id, &action.desired);
            results.push(ActionResult {
                position,
                channel_id: action.channel_id.clone(),
                desired: action.desired.clone(),
                outcome,
                detail,
            });
        }
        self.finish_run(conn, req, auto.actions.len(), results)
    }

    /// Validate guards and reserve queue capacity for an automation execution.
    pub fn prepare_run(
        &mut self,
        conn: &Connection,
        req: &ExecutionRequest,
    ) -> Result<PreparedRun, AutomationError> {
        if self.global_stopped {
            return Err(AutomationError::GlobalStopActive);
        }
        let auto = get_automation(conn, &req.home_id, &req.automation_id)?;
        if !auto.enabled {
            return Err(AutomationError::Disabled(auto.id));
        }
        if occurrence_exists(conn, &req.home_id, &auto.id, &req.occurrence_key)? {
            return Err(AutomationError::DuplicateOccurrence(
                req.occurrence_key.clone(),
            ));
        }
        if auto.paused {
            return self
                .record_run(conn, req, RunStatus::Skipped, "paused", Vec::new())
                .map(PreparedRun::Finished);
        }
        if req.chain_depth > auto.max_chain_depth {
            let _ = self.record_run(
                conn,
                req,
                RunStatus::Denied,
                "chain limit exceeded",
                Vec::new(),
            );
            return Err(AutomationError::ChainLimitExceeded {
                depth: req.chain_depth,
                max: auto.max_chain_depth,
            });
        }
        if auto.cooldown_ms > 0
            && let Some(last_ms) = last_executed_ms(conn, &req.home_id, &auto.id)?
            && req.now_ms.saturating_sub(last_ms) < auto.cooldown_ms
        {
            return self
                .record_run(conn, req, RunStatus::Skipped, "cooldown active", Vec::new())
                .map(PreparedRun::Finished);
        }
        if let Some(reason) = unauthorized_reason(conn, &auto, req.now_ms)? {
            disable_automation(conn, &req.home_id, &auto.id)?;
            let _ = self.record_run(conn, req, RunStatus::Denied, &reason, Vec::new());
            return Err(AutomationError::CreatorUnauthorized {
                automation_id: auto.id,
                reason,
            });
        }
        if let Some(reason) = unmet_condition(conn, &auto, req.now_ms)? {
            return self
                .record_run(conn, req, RunStatus::Skipped, &reason, Vec::new())
                .map(PreparedRun::Finished);
        }
        if req.dry_run {
            let planned = auto
                .actions
                .iter()
                .enumerate()
                .map(|(position, a)| ActionResult {
                    position,
                    channel_id: a.channel_id.clone(),
                    desired: a.desired.clone(),
                    outcome: ActionOutcome::Planned,
                    detail: "dry run".to_owned(),
                })
                .collect();
            return self
                .record_run(conn, req, RunStatus::Succeeded, "dry run", planned)
                .map(PreparedRun::Finished);
        }
        if self.queued_actions.saturating_add(auto.actions.len()) > self.queue_capacity {
            return Err(AutomationError::QueueFull {
                limit: self.queue_capacity,
            });
        }

        self.queued_actions = self.queued_actions.saturating_add(auto.actions.len());
        Ok(PreparedRun::Ready(auto))
    }

    /// Release queue slots reserved by [`Self::prepare_run`] and persist the completed run.
    pub fn finish_run(
        &mut self,
        conn: &Connection,
        req: &ExecutionRequest,
        reserved_actions: usize,
        results: Vec<ActionResult>,
    ) -> Result<RunRecord, AutomationError> {
        self.queued_actions = self.queued_actions.saturating_sub(reserved_actions);
        let ok_count = results
            .iter()
            .filter(|r| r.outcome == ActionOutcome::Confirmed)
            .count();
        let status = if ok_count == results.len() {
            RunStatus::Succeeded
        } else if ok_count == 0 {
            RunStatus::Failed
        } else {
            RunStatus::Partial
        };
        let detail = format!("{ok_count}/{} actions confirmed", results.len());
        self.record_run(conn, req, status, &detail, results)
    }

    fn record_run(
        &mut self,
        conn: &Connection,
        req: &ExecutionRequest,
        status: RunStatus,
        detail: &str,
        results: Vec<ActionResult>,
    ) -> Result<RunRecord, AutomationError> {
        self.run_seq = self.run_seq.saturating_add(1);
        let id = format!("run_{}_{}", req.now_ms, self.run_seq);
        let results_json = serde_json::to_string(&results)?;
        conn.execute(
            "INSERT INTO runs
               (home_id, id, automation_id, occurrence_key, dry_run, chain_depth, status, detail, results_json, started_ms, finished_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10);",
            params![
                req.home_id.as_str(),
                id,
                req.automation_id,
                req.occurrence_key,
                i64::from(req.dry_run),
                i64::from(req.chain_depth),
                status.as_str(),
                detail,
                results_json,
                req.now_ms,
            ],
        )?;
        Ok(RunRecord {
            id,
            automation_id: req.automation_id.clone(),
            occurrence_key: req.occurrence_key.clone(),
            dry_run: req.dry_run,
            chain_depth: req.chain_depth,
            status,
            detail: detail.to_owned(),
            results,
            started_ms: req.now_ms,
            finished_ms: req.now_ms,
        })
    }
}

fn occurrence_exists(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
    occurrence_key: &str,
) -> Result<bool, AutomationError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM runs WHERE home_id = ?1 AND automation_id = ?2 AND occurrence_key = ?3;",
            params![home_id.as_str(), automation_id, occurrence_key],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn last_executed_ms(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
) -> Result<Option<i64>, AutomationError> {
    Ok(conn.query_row(
        "SELECT MAX(started_ms) FROM runs
         WHERE home_id = ?1 AND automation_id = ?2 AND dry_run = 0
           AND status IN ('succeeded','partial','failed');",
        params![home_id.as_str(), automation_id],
        |r| r.get(0),
    )?)
}

fn unauthorized_reason(
    conn: &Connection,
    auto: &Automation,
    now_ms: i64,
) -> Result<Option<String>, AutomationError> {
    let visible: HashMap<ChannelId, bool> =
        list_authorized_channels(conn, &auto.home_id, &auto.creator_id, now_ms)?
            .into_iter()
            .map(|c| (c.id, c.may_control))
            .collect();
    for condition in &auto.conditions {
        if !visible.contains_key(&condition.channel_id) {
            return Ok(Some(format!(
                "creator cannot view condition channel {}",
                condition.channel_id
            )));
        }
    }
    for action in &auto.actions {
        if visible.get(&action.channel_id).copied() != Some(true) {
            return Ok(Some(format!(
                "creator cannot control channel {}",
                action.channel_id
            )));
        }
    }
    Ok(None)
}

fn unmet_condition(
    conn: &Connection,
    auto: &Automation,
    now_ms: i64,
) -> Result<Option<String>, AutomationError> {
    for condition in &auto.conditions {
        let obs: Option<(String, i64)> = conn
            .query_row(
                "SELECT value_json, observed_ms FROM observations
                 WHERE home_id = ?1 AND channel_id = ?2;",
                params![auto.home_id.as_str(), condition.channel_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((value_json, observed_ms)) = obs else {
            return Ok(Some(format!(
                "condition unknown: no observation for {}",
                condition.channel_id
            )));
        };
        if now_ms < observed_ms || now_ms.saturating_sub(observed_ms) > condition.max_age_ms {
            return Ok(Some(format!(
                "condition unknown: stale observation for {}",
                condition.channel_id
            )));
        }
        let observed: PropertyValue = serde_json::from_str(&value_json)?;
        if observed != condition.expected {
            return Ok(Some(format!(
                "condition not met for {}",
                condition.channel_id
            )));
        }
    }
    Ok(None)
}
