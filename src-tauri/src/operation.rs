use std::sync::{Arc, Mutex};

use serde::Serialize;

pub(crate) const CANCELLED: &str = "operation_cancelled";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CancelStatus {
    Cancelling,
    Finalizing,
    Finished,
}

#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Running,
    Cancelling,
    Finalizing,
    Finished,
}

#[derive(Default)]
pub(crate) struct Operation(Mutex<Phase>);

impl Operation {
    pub(crate) fn cancel(&self) -> CancelStatus {
        let mut phase = self.0.lock().unwrap();
        match *phase {
            Phase::Running | Phase::Cancelling => {
                *phase = Phase::Cancelling;
                CancelStatus::Cancelling
            }
            Phase::Finalizing => CancelStatus::Finalizing,
            Phase::Finished => CancelStatus::Finished,
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        *self.0.lock().unwrap() == Phase::Cancelling
    }

    pub(crate) fn check_cancelled(&self) -> Result<(), String> {
        if self.is_cancelled() {
            return Err(CANCELLED.into());
        }
        Ok(())
    }

    fn transition(&self, next: Phase) -> Result<(), String> {
        let mut phase = self.0.lock().unwrap();
        if *phase == Phase::Cancelling {
            return Err(CANCELLED.into());
        }
        *phase = next;
        Ok(())
    }

    pub(crate) fn begin_finalizing(&self) -> Result<(), String> {
        self.transition(Phase::Finalizing)
    }

    pub(crate) fn finish(&self) -> Result<(), String> {
        self.transition(Phase::Finished)
    }
}

pub(crate) fn check_cancelled(operation: Option<&Operation>) -> Result<(), String> {
    operation.map_or(Ok(()), Operation::check_cancelled)
}

#[derive(Default)]
pub(crate) struct Operations {
    active: Mutex<Option<Active>>,
}

struct Active {
    id: String,
    operation: Arc<Operation>,
}

struct Registration<'a>(&'a Operations);

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        *self.0.active.lock().unwrap() = None;
    }
}

impl Operations {
    pub(crate) fn run<T>(
        &self,
        id: String,
        operation: Arc<Operation>,
        run: impl FnOnce(&Operation) -> Result<T, String>,
    ) -> Result<T, String> {
        let _registration = {
            let mut active = self.active.lock().unwrap();
            if active.is_some() {
                return Err("別の処理を実行中です。".into());
            }
            *active = Some(Active {
                id,
                operation: Arc::clone(&operation),
            });
            Registration(self)
        };
        let result = run(&operation);
        let finished = operation.finish();
        // A cleanup failure can follow an accepted cancellation.
        result.and_then(|value| finished.map(|()| value))
    }

    pub(crate) fn cancel(&self, id: &str) -> CancelStatus {
        let active = self.active.lock().unwrap();
        match active.as_ref() {
            Some(current) if current.id == id => current.operation.cancel(),
            _ => CancelStatus::Finished,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancellation_cannot_outlive_its_operation() {
        let operations = Operations::default();
        let first = operations.run("first".into(), Default::default(), |_| {
            assert_eq!(operations.cancel("first"), CancelStatus::Cancelling);
            Ok("partial result")
        });
        assert_eq!(first.unwrap_err(), CANCELLED);
        assert_eq!(operations.cancel("first"), CancelStatus::Finished);
        let second = operations.run("second".into(), Default::default(), |operation| {
            assert_eq!(operations.cancel("first"), CancelStatus::Finished);
            operation.finish()?;
            assert_eq!(operations.cancel("second"), CancelStatus::Finished);
            Ok("complete result")
        });
        assert_eq!(second.as_deref(), Ok("complete result"));
    }
}
