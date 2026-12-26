//! SQLite persistence and scene preview helpers for automations.

use crate::model::{
    Action, Automation, AutomationError, AutomationKind, Condition, RunRecord, RunStatus,
    ScenePreview, ScenePreviewItem, Trigger, TriggerKind,
};
use rusqlite::{Connection, OptionalExtension, params};
use tuya_domain::{ChannelId, HomeId, UserId};

/// Persist a scene or rule with its triggers, conditions, and ordered actions atomically.
pub fn save_automation(conn: &Connection, auto: &Automation) -> Result<(), AutomationError> {
    if auto.name.trim().is_empty() || auto.actions.is_empty() {
        return Err(AutomationError::InvalidDefinition(
            "name and at least one action are required".to_owned(),
        ));
    }
    if auto.cooldown_ms < 0 || auto.max_chain_depth == 0 {
        return Err(AutomationError::InvalidDefinition(
            "cooldown must be non-negative and max_chain_depth >= 1".to_owned(),
        ));
    }
    if auto.kind == AutomationKind::Scene
        && auto.triggers.iter().any(|t| t.kind != TriggerKind::Manual)
    {
        return Err(AutomationError::InvalidDefinition(
            "scenes may only use manual triggers".to_owned(),
        ));
    }

    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let outcome = (|| -> Result<(), AutomationError> {
        conn.execute(
            "INSERT INTO automations
               (home_id, id, name, kind, creator_id, enabled, paused, cooldown_ms, max_chain_depth, skip_missed, created_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11);",
            params![
                auto.home_id.as_str(),
                auto.id,
                auto.name.trim(),
                auto.kind.as_str(),
                auto.creator_id.as_str(),
                i64::from(auto.enabled),
                i64::from(auto.paused),
                auto.cooldown_ms,
                i64::from(auto.max_chain_depth),
                i64::from(auto.skip_missed),
                auto.created_ms,
            ],
        )?;
        for trigger in &auto.triggers {
            conn.execute(
                "INSERT INTO triggers (home_id, id, automation_id, kind, spec_json)
                 VALUES (?1, ?2, ?3, ?4, ?5);",
                params![
                    auto.home_id.as_str(),
                    trigger.id,
                    auto.id,
                    trigger.kind.as_str(),
                    trigger.spec_json
                ],
            )?;
        }
        for condition in &auto.conditions {
            if condition.max_age_ms < 0 {
                return Err(AutomationError::InvalidDefinition(
                    "condition max_age_ms must be non-negative".to_owned(),
                ));
            }
            let expected_json = serde_json::to_string(&condition.expected)?;
            conn.execute(
                "INSERT INTO conditions (home_id, id, automation_id, channel_id, expected_json, max_age_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6);",
                params![
                    auto.home_id.as_str(),
                    condition.id,
                    auto.id,
                    condition.channel_id.as_str(),
                    expected_json,
                    condition.max_age_ms
                ],
            )?;
        }
        for (pos, action) in auto.actions.iter().enumerate() {
            let desired_json = serde_json::to_string(&action.desired)?;
            conn.execute(
                "INSERT INTO actions (home_id, automation_id, position, channel_id, desired_json)
                 VALUES (?1, ?2, ?3, ?4, ?5);",
                params![
                    auto.home_id.as_str(),
                    auto.id,
                    i64::try_from(pos).unwrap_or(i64::MAX),
                    action.channel_id.as_str(),
                    desired_json
                ],
            )?;
        }
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            conn.execute_batch("COMMIT;")?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(err)
        }
    }
}

/// Load an automation along with its triggers, conditions, and ordered actions.
pub fn get_automation(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
) -> Result<Automation, AutomationError> {
    let row = conn
        .query_row(
            "SELECT name, kind, creator_id, enabled, paused, cooldown_ms, max_chain_depth, skip_missed, created_ms
             FROM automations WHERE home_id = ?1 AND id = ?2;",
            params![home_id.as_str(), automation_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)? == 1,
                    r.get::<_, i64>(4)? == 1,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, i64>(7)? == 1,
                    r.get::<_, i64>(8)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| AutomationError::NotFound(automation_id.to_owned()))?;
    let (name, kind, creator_id, enabled, paused, cooldown_ms, max_chain, skip_missed, created_ms) =
        row;
    Ok(Automation {
        home_id: home_id.clone(),
        id: automation_id.to_owned(),
        name,
        kind: AutomationKind::parse(&kind)?,
        creator_id: UserId::new(creator_id)
            .map_err(|e| AutomationError::InvalidDefinition(e.to_string()))?,
        enabled,
        paused,
        cooldown_ms,
        max_chain_depth: u32::try_from(max_chain).unwrap_or(1),
        skip_missed,
        created_ms,
        triggers: load_triggers(conn, home_id, automation_id)?,
        conditions: load_conditions(conn, home_id, automation_id)?,
        actions: load_actions(conn, home_id, automation_id)?,
    })
}

/// Pause or resume one automation without deleting it.
pub fn set_paused(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
    paused: bool,
) -> Result<(), AutomationError> {
    let changed = conn.execute(
        "UPDATE automations SET paused = ?1 WHERE home_id = ?2 AND id = ?3;",
        params![i64::from(paused), home_id.as_str(), automation_id],
    )?;
    if changed == 0 {
        return Err(AutomationError::NotFound(automation_id.to_owned()));
    }
    Ok(())
}

/// Disable an automation (for example after its creator loses required channel rights).
pub fn disable_automation(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
) -> Result<(), AutomationError> {
    conn.execute(
        "UPDATE automations SET enabled = 0 WHERE home_id = ?1 AND id = ?2;",
        params![home_id.as_str(), automation_id],
    )?;
    Ok(())
}

/// Preview affected channels and current vs desired values for a scene or rule.
pub fn preview_scene(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
) -> Result<ScenePreview, AutomationError> {
    let auto = get_automation(conn, home_id, automation_id)?;
    let mut items = Vec::with_capacity(auto.actions.len());
    for action in auto.actions {
        let (name, current): (String, Option<String>) = conn.query_row(
            "SELECT c.name, o.value_json
             FROM channels AS c
             LEFT JOIN observations AS o ON o.home_id = c.home_id AND o.channel_id = c.id
             WHERE c.home_id = ?1 AND c.id = ?2;",
            params![home_id.as_str(), action.channel_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        items.push(ScenePreviewItem {
            channel_id: action.channel_id,
            channel_name: name,
            current_value_json: current,
            desired: action.desired,
        });
    }
    Ok(ScenePreview {
        automation_id: auto.id,
        name: auto.name,
        items,
    })
}

/// Read persisted execution history for one automation, newest first.
pub fn list_runs(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
) -> Result<Vec<RunRecord>, AutomationError> {
    let mut stmt = conn.prepare(
        "SELECT id, occurrence_key, dry_run, chain_depth, status, detail, results_json, started_ms, finished_ms
         FROM runs WHERE home_id = ?1 AND automation_id = ?2
         ORDER BY started_ms DESC, rowid DESC;",
    )?;
    let rows = stmt
        .query_map(params![home_id.as_str(), automation_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? == 1,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(
            |(
                id,
                occurrence_key,
                dry_run,
                chain_depth,
                status,
                detail,
                json,
                started,
                finished,
            )| {
                Ok(RunRecord {
                    id,
                    automation_id: automation_id.to_owned(),
                    occurrence_key,
                    dry_run,
                    chain_depth: u32::try_from(chain_depth).unwrap_or(0),
                    status: RunStatus::parse(&status)?,
                    detail,
                    results: serde_json::from_str(&json)?,
                    started_ms: started,
                    finished_ms: finished,
                })
            },
        )
        .collect()
}

fn load_triggers(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
) -> Result<Vec<Trigger>, AutomationError> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, spec_json FROM triggers WHERE home_id = ?1 AND automation_id = ?2 ORDER BY id;",
    )?;
    let rows = stmt
        .query_map(params![home_id.as_str(), automation_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(id, kind, spec_json)| {
            Ok(Trigger {
                id,
                kind: TriggerKind::parse(&kind)?,
                spec_json,
            })
        })
        .collect()
}

fn load_conditions(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
) -> Result<Vec<Condition>, AutomationError> {
    let mut stmt = conn.prepare(
        "SELECT id, channel_id, expected_json, max_age_ms
         FROM conditions WHERE home_id = ?1 AND automation_id = ?2 ORDER BY id;",
    )?;
    let rows = stmt
        .query_map(params![home_id.as_str(), automation_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(id, ch, expected_json, max_age_ms)| {
            Ok(Condition {
                id,
                channel_id: ChannelId::new(ch)
                    .map_err(|e| AutomationError::InvalidDefinition(e.to_string()))?,
                expected: serde_json::from_str(&expected_json)?,
                max_age_ms,
            })
        })
        .collect()
}

fn load_actions(
    conn: &Connection,
    home_id: &HomeId,
    automation_id: &str,
) -> Result<Vec<Action>, AutomationError> {
    let mut stmt = conn.prepare(
        "SELECT channel_id, desired_json FROM actions
         WHERE home_id = ?1 AND automation_id = ?2 ORDER BY position ASC;",
    )?;
    let rows = stmt
        .query_map(params![home_id.as_str(), automation_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(ch, desired_json)| {
            Ok(Action {
                channel_id: ChannelId::new(ch)
                    .map_err(|e| AutomationError::InvalidDefinition(e.to_string()))?,
                desired: serde_json::from_str(&desired_json)?,
            })
        })
        .collect()
}
