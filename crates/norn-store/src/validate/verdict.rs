//! Recent complete validation verdicts, shared by one store's reader handles.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use norn_wire::ValidateParams;

use crate::store::StoreReading;

const RETAINED_VERDICTS: usize = 16;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct VerdictKey {
    generation: i64,
    selection: String,
}

impl VerdictKey {
    pub(super) fn new(params: &ValidateParams, reading: &StoreReading, fingerprint: &str) -> Self {
        let selection = serde_json::to_string(&(
            reading.epoch(),
            fingerprint,
            &params.vault,
            &params.predicates,
            &params.kinds,
            &params.fields,
            &params.targets,
            params.severity,
            &params.rule,
        ))
        .expect("a typed validation selection serializes");
        Self {
            generation: reading.write_generation(),
            selection: crate::hash::sub_fingerprint(&selection),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Verdicts {
    construction_complete: AtomicBool,
    recent: Mutex<VecDeque<(VerdictKey, bool)>>,
}

impl Verdicts {
    pub(crate) fn new(construction_complete: bool) -> Self {
        Self {
            construction_complete: AtomicBool::new(construction_complete),
            recent: Mutex::default(),
        }
    }

    pub(crate) fn finish_construction(&self) {
        self.construction_complete.store(true, Ordering::Release);
    }

    pub(crate) fn construction_complete(&self) -> bool {
        self.construction_complete.load(Ordering::Acquire)
    }

    pub(super) fn get(&self, key: &VerdictKey) -> Option<bool> {
        let mut recent = self.recent.lock().ok()?;
        let index = recent.iter().position(|(held, _)| held == key)?;
        let entry = recent
            .remove(index)
            .expect("the matching verdict is present");
        let has_errors = entry.1;
        recent.push_front(entry);
        Some(has_errors)
    }

    pub(super) fn remember(&self, key: VerdictKey, has_errors: bool) {
        let Ok(mut recent) = self.recent.lock() else {
            return;
        };
        // Concurrent misses can compute the same answer independently. Only
        // keep one entry so they cannot displace other selections.
        if let Some(index) = recent.iter().position(|(held, _)| *held == key) {
            recent.remove(index);
        }
        recent.push_front((key, has_errors));
        recent.truncate(RETAINED_VERDICTS);
    }
}
