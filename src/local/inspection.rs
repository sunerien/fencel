//! Observe the selected context without replaying a journal intent.
use super::*;
use serde_json::{Value, json};
use std::process::ExitCode;

impl<E: Engine> Runtime<E> {
    pub(super) fn endpoint_changed(&self) -> bool {
        self.engine
            .endpoint_epoch()
            .is_ok_and(|stamp| stamp != self.initial_epoch)
    }

    pub(super) fn observe_phase(&self, r: &Resource) -> Result<Phase, Code> {
        let volume = self.engine.volume(r)?;
        Ok(match self.engine.observe(r)? {
            Observed::Absent if r.phase == Phase::Retained && volume => Phase::Retained,
            Observed::Absent if r.phase == Phase::Failed && !volume && r.container.is_none() => {
                Phase::Failed
            }
            Observed::Absent => Phase::Missing,
            _ if !volume => return Err(Code::Denied),
            Observed::Created => Phase::CleanupRequired,
            Observed::Running(_) | Observed::Unhealthy if r.container.is_none() => {
                return Err(Code::Conflict);
            }
            Observed::Unhealthy => return Err(Code::Unavailable),
            Observed::Running(start) => match &r.started {
                Some(old) if *old != start || r.phase == Phase::Restarted => Phase::Restarted,
                Some(_) => Phase::Running,
                // A live process alone is insufficient proof of admission.
                None => Phase::Starting,
            },
            Observed::Exited { oom, success } => r.exit_phase(oom, success),
        })
    }

    pub(super) fn inspect_json(&self) -> Result<Value, Code> {
        self.check()?;
        let epoch = self.engine.endpoint_epoch()?;
        let mut items = Vec::new();
        for r in self.book.items.iter().filter(|r| r.phase != Phase::Purged) {
            let profile = self
                .book
                .profile(r.profile)
                .map_err(|_| Code::InvalidState)?;
            items.push(json!({
                "network":profile.summary(),
                "id": format!("{:016x}",r.id), "name":r.name, "template":r.template,
                "revision":r.profile, "created":r.created, "operationId":r.operation,
                "recorded":r.phase, "observed":self.observe_phase(r)?,
            }));
        }
        self.check()?;
        if self.engine.endpoint_epoch()? != epoch {
            return Err(Code::SnapshotRequired);
        }
        Ok(
            json!({"schema":1,"timestamp":now(),"sequence":self.book.seq,
                  "endpointEpoch":epoch, "items":items}),
        )
    }
}

fn report() -> Result<Value, Code> {
    if std::env::args_os().len() != 2 {
        return Err(Code::InvalidInput);
    }
    let path = std::env::home_dir()
        .ok_or(Code::InvalidConfig)?
        .join(".fencel-local");
    Runtime::open(&path, Docker::selected()?)?.inspect_json()
}

pub(crate) fn stdout() -> ExitCode {
    let result = report();
    let failed = result.is_err();
    let reply = result.unwrap_or_else(|error| json!({"schema":1, "error":error}));
    if serde_json::to_writer(std::io::stdout().lock(), &reply).is_err() || failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
