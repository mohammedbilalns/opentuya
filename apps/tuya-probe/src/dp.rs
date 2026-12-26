//! Sanitized DP parsing, transition tracking, and eight-node comparison.

use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const EIGHT_NODE_SWITCH_DPS: [u16; 8] = [1, 2, 3, 4, 5, 6, 141, 171];
pub const EIGHT_NODE_TIMER_DPS: [u16; 2] = [7, 8];
pub const EIGHT_NODE_MASTER_DP: u16 = 13;

/// Coarse DP value type recorded in sanitized output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpType {
    Bool,
    Integer,
    Float,
    String,
    Array,
    Object,
    Null,
}

impl DpType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Integer => "integer",
            Self::Float => "float",
            Self::String => "string",
            Self::Array => "array",
            Self::Object => "object",
            Self::Null => "null",
        }
    }
}

/// Sanitized DP value summary (omits raw string/object/array contents).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SanitizedValue {
    Bool(bool),
    Integer(i64),
    Float,
    RedactedString { len: usize },
    Array { len: usize },
    Object { len: usize },
    Null,
}

impl SanitizedValue {
    pub fn dp_type(&self) -> DpType {
        match self {
            Self::Bool(_) => DpType::Bool,
            Self::Integer(_) => DpType::Integer,
            Self::Float => DpType::Float,
            Self::RedactedString { .. } => DpType::String,
            Self::Array { .. } => DpType::Array,
            Self::Object { .. } => DpType::Object,
            Self::Null => DpType::Null,
        }
    }

    pub fn from_json(value: &Value) -> Self {
        match value {
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => n.as_i64().map_or(Self::Float, Self::Integer),
            Value::String(s) => Self::RedactedString {
                len: s.chars().count(),
            },
            Value::Array(items) => Self::Array { len: items.len() },
            Value::Object(map) => Self::Object { len: map.len() },
            Value::Null => Self::Null,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::Integer(n) => n.to_string(),
            Self::Float => "float".to_owned(),
            Self::RedactedString { len } => format!("string(len={len})"),
            Self::Array { len } => format!("array(len={len})"),
            Self::Object { len } => format!("object(len={len})"),
            Self::Null => "null".to_owned(),
        }
    }
}

/// Extract numeric DP entries from a Tuya JSON reply payload.
///
/// Accepts `{"dps": {...}}` or nested `{"data": {"dps": {...}}}` envelopes.
pub fn extract_dps(payload: &[u8]) -> Option<BTreeMap<u16, SanitizedValue>> {
    let root: Value = serde_json::from_slice(payload).ok()?;
    let dps_obj = root.get("dps").and_then(Value::as_object).or_else(|| {
        root.get("data")
            .and_then(|data| data.get("dps"))
            .and_then(Value::as_object)
    })?;
    let mut out = BTreeMap::new();
    for (k, v) in dps_obj {
        if let Ok(dp) = k.parse::<u16>()
            && dp > 0
        {
            out.insert(dp, SanitizedValue::from_json(v));
        }
    }
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpObservation {
    pub dp_type: DpType,
    pub last_value: SanitizedValue,
    pub saw_false_to_true: bool,
    pub saw_true_to_false: bool,
    pub updates: u64,
}

/// Tracks sanitized DP observations and bidirectional boolean transitions.
#[derive(Debug, Default)]
pub struct ObservationLog {
    entries: BTreeMap<u16, DpObservation>,
}

impl ObservationLog {
    pub fn record(&mut self, dps: &BTreeMap<u16, SanitizedValue>) {
        for (&dp, value) in dps {
            match self.entries.get_mut(&dp) {
                Some(obs) => {
                    if let (Some(prev), Some(next)) = (obs.last_value.as_bool(), value.as_bool()) {
                        if !prev && next {
                            obs.saw_false_to_true = true;
                        } else if prev && !next {
                            obs.saw_true_to_false = true;
                        }
                    }
                    obs.dp_type = value.dp_type();
                    obs.last_value = value.clone();
                    obs.updates = obs.updates.saturating_add(1);
                }
                None => {
                    self.entries.insert(
                        dp,
                        DpObservation {
                            dp_type: value.dp_type(),
                            last_value: value.clone(),
                            saw_false_to_true: false,
                            saw_true_to_false: false,
                            updates: 1,
                        },
                    );
                }
            }
        }
    }

    pub fn last_bool(&self, dp: u16) -> Option<bool> {
        self.entries.get(&dp).and_then(|o| o.last_value.as_bool())
    }

    pub fn entries(&self) -> &BTreeMap<u16, DpObservation> {
        &self.entries
    }

    /// Compare observed DPs against the candidate eight-node layout.
    pub fn compare_eight_node(&self) -> EightNodeComparison {
        let present: BTreeSet<u16> = self.entries.keys().copied().collect();
        let matched_switches = EIGHT_NODE_SWITCH_DPS
            .into_iter()
            .filter(|dp| present.contains(dp))
            .collect();
        let missing_switches = EIGHT_NODE_SWITCH_DPS
            .into_iter()
            .filter(|dp| !present.contains(dp))
            .collect();
        let timer_dps_present = EIGHT_NODE_TIMER_DPS
            .into_iter()
            .filter(|dp| present.contains(dp))
            .collect();
        let master_dp_present = present.contains(&EIGHT_NODE_MASTER_DP);
        let unexpected_dps = present
            .into_iter()
            .filter(|dp| {
                !EIGHT_NODE_SWITCH_DPS.contains(dp)
                    && !EIGHT_NODE_TIMER_DPS.contains(dp)
                    && *dp != EIGHT_NODE_MASTER_DP
            })
            .collect();
        EightNodeComparison {
            matched_switches,
            missing_switches,
            timer_dps_present,
            master_dp_present,
            unexpected_dps,
        }
    }

    /// Produce a sanitized JSON regression fixture containing no keys, IDs, or IPs.
    pub fn to_sanitized_fixture(&self, label: &str, protocol: &str) -> Value {
        let mut dps = Map::new();
        for (&dp, obs) in &self.entries {
            dps.insert(
                dp.to_string(),
                json!({
                    "type": obs.dp_type.as_str(),
                    "updates": obs.updates,
                    "observed_false_to_true": obs.saw_false_to_true,
                    "observed_true_to_false": obs.saw_true_to_false,
                    "candidate_timer_readonly": EIGHT_NODE_TIMER_DPS.contains(&dp),
                    "candidate_master_disabled": dp == EIGHT_NODE_MASTER_DP,
                }),
            );
        }
        json!({
            "schema": "opentuya.sanitized_probe_fixture.v1",
            "label": label,
            "protocol": protocol,
            "dps": dps,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EightNodeComparison {
    pub matched_switches: Vec<u16>,
    pub missing_switches: Vec<u16>,
    pub timer_dps_present: Vec<u16>,
    pub master_dp_present: bool,
    pub unexpected_dps: Vec<u16>,
}
