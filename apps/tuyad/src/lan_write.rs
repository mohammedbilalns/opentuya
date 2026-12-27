//! Outcomes of a batched absolute LAN write.

use crate::lan::ObservedDp;

/// Evidence resolving one requested DP in the batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WriteOutcome {
    Confirmed,
    Failed { reason: String },
    Unknown { reason: String },
    Unavailable { reason: String },
}

/// Channel outcomes in input order and the full set of fresh device observations.
pub(crate) struct BatchWriteOutcome {
    pub(crate) outcomes: Vec<WriteOutcome>,
    pub(crate) observed: Vec<ObservedDp>,
}

impl BatchWriteOutcome {
    pub(crate) fn unresolved(count: usize, outcome: WriteOutcome) -> Self {
        Self {
            outcomes: vec![outcome; count],
            observed: Vec::new(),
        }
    }
}
