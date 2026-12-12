//! Occupancy of the link's decoded event queue, including public payloads.
use super::Got;
use std::sync::{Arc, Mutex, mpsc};

#[derive(Default)]
pub(super) struct Budget {
    state: Mutex<(usize, usize, bool)>,
}

fn size(value: &serde_json::Value) -> usize {
    use serde_json::Value;
    std::mem::size_of::<Value>()
        + match value {
            Value::String(s) => s.capacity(),
            Value::Array(items) => items.iter().map(size).sum(),
            Value::Object(map) => map.iter().map(|(k, v)| 64 + k.capacity() + size(v)).sum(),
            _ => 0,
        }
}

fn charge(got: &Got) -> usize {
    std::mem::size_of::<Got>()
        + match got {
            Got::Event(v) => size(v),
            Got::Conflict(s) | Got::Unreadable(s) => s.capacity(),
            _ => 0,
        }
}

impl Budget {
    #[cfg(test)]
    pub(super) fn observed(&self) -> (usize, usize, bool) {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(super) fn release(&self, got: &Got) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.0 = state.0.saturating_sub(1);
        state.1 = state.1.saturating_sub(charge(got));
    }
}

pub(super) struct Sender(pub(super) mpsc::Sender<Got>, pub(super) Arc<Budget>);
impl Sender {
    pub(super) fn send(&self, got: Got) -> Result<(), ()> {
        let mut state = self
            .1
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.0 += 1;
        state.1 += charge(&got);
        drop(state);
        self.0.send(got).map_err(|_| ())
    }
}
