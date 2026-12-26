use crate::{domain::*, store::Store};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MAX_FRAME: usize = 4096;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Peer {
    grant: [u8; 16],
    owner: u32,
    target_id: ExecutionTarget,
    pub version: u32,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Action {
    Snapshot {},
    Subscribe {
        after: u64,
    },
    Create {
        workspace: Workspace,
        #[serde(default)]
        template: Template,
    },
    CancelPull {
        attempt: u64,
    },
    RetryPull {
        attempt: u64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub request_id: u64,
    pub peer: Peer,
    pub action: Action,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Capability {
    Snapshot,
    Subscribe,
    CreateMock,
    ManageMockPull,
}

#[derive(Serialize, Deserialize)]
pub enum SecretRef {
    None,
}

#[derive(Serialize, Deserialize)]
pub struct Session {
    pub credential: SecretRef,
    pub response: ModelResponse,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
pub enum ModelResponse {
    Pong,
}

// Fixed, in-memory probe. No prompts, provider keys or external transports.
fn mock_model() -> Session {
    Session {
        credential: SecretRef::None,
        response: ModelResponse::Pong,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub capabilities: Vec<Capability>,
    pub settings: Settings,
    pub operation: Option<Operation>,
    pub events: Vec<Event>,
    pub watermark: u64,
    pub probe: Session,
    pub pull: Option<Pull>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub request_id: u64,
    pub target_id: ExecutionTarget,
    pub service_version: String,
    pub operation_id: Option<u64>,
    pub error_code: Option<Code>,
    pub retryable: bool,
    pub report: Option<Report>,
}

impl Reply {
    fn new(request_id: u64, result: Result<Report, Code>) -> Self {
        let error_code = result.as_ref().err().copied();
        let report = result.ok();
        Self {
            request_id,
            target_id: ExecutionTarget::LocalMock,
            service_version: env!("CARGO_PKG_VERSION").into(),
            operation_id: report
                .as_ref()
                .and_then(|r| r.operation)
                .map(|op| op.operation_id),
            error_code,
            retryable: matches!(error_code, Some(Code::Unavailable | Code::SnapshotRequired)),
            report,
        }
    }
}

pub struct Controller {
    root: PathBuf,
    pub peer: Peer,
    store: Option<Store>,
    attached: bool,
    committed: Option<Settings>,
    stalled: Option<Code>,
}

impl Controller {
    pub fn new(root: PathBuf) -> Result<Self, Code> {
        let mut grant = [0; 16];
        getrandom::fill(&mut grant).map_err(|_| Code::Unavailable)?;
        let peer = Peer {
            grant,
            owner: rustix::process::geteuid().as_raw(),
            target_id: ExecutionTarget::LocalMock,
            version: VERSION,
        };
        Ok(Self {
            root,
            peer,
            store: None,
            attached: false,
            committed: None,
            stalled: None,
        })
    }

    pub fn handle(&mut self, bytes: &[u8]) -> Reply {
        if bytes.len() > MAX_FRAME || !is_object(bytes) {
            return Reply::new(0, Err(Code::InvalidInput));
        }
        let Ok(request) = serde_json::from_slice::<Request>(bytes) else {
            #[derive(Deserialize)]
            struct Correlation {
                #[serde(rename = "requestId")]
                id: u64,
            }
            let id = serde_json::from_slice::<Correlation>(bytes).map_or(0, |c| c.id);
            return Reply::new(id, Err(Code::InvalidInput));
        };
        let result = self.dispatch(request.peer, request.action);
        if matches!(result, Err(Code::SnapshotRequired)) {
            self.attached = false;
        }
        Reply::new(request.request_id, result)
    }

    fn dispatch(&mut self, peer: Peer, action: Action) -> Result<Report, Code> {
        if peer.grant != self.peer.grant || peer.owner != self.peer.owner {
            return Err(Code::Denied);
        }
        if peer.version != VERSION {
            return Err(Code::Incompatible);
        }
        if !self.attached && !matches!(action, Action::Snapshot {}) {
            return Err(Code::SnapshotRequired);
        }
        if let Some(error) = self.stalled
            && !matches!(action, Action::Snapshot {})
        {
            return Err(error);
        }
        if self.store.is_none() {
            self.store = Some(Store::open(&self.root)?);
        }
        let store = self.store.as_ref().ok_or(Code::Unavailable)?;
        let settings = store.settings()?;
        let mut sandbox = store.load()?;
        if self.committed.is_some() && self.committed != sandbox.as_ref().map(|s| s.settings) {
            return Err(Code::InvalidState);
        }
        let after = match action {
            Action::Snapshot {} => {
                self.attached = true;
                self.stalled = None;
                0
            }
            Action::Subscribe { after } => after,
            Action::CancelPull { attempt } | Action::RetryPull { attempt } => {
                let existing = sandbox.as_mut().ok_or(Code::Conflict)?;
                if matches!(action, Action::CancelPull { .. }) {
                    existing.cancel(attempt)?;
                } else {
                    let pull = existing.pull.as_ref().ok_or(Code::Conflict)?;
                    if !pull.template.supported(std::env::consts::ARCH) {
                        return Err(Code::Incompatible);
                    }
                    existing.retry(attempt)?;
                }
                store.save(existing)?;
                0
            }
            Action::Create {
                workspace,
                template,
            } => {
                if !template.supported(std::env::consts::ARCH) {
                    return Err(Code::Incompatible);
                }
                if let Some(existing) = &sandbox {
                    if workspace != existing.settings.workspace
                        || existing
                            .pull
                            .as_ref()
                            .is_some_and(|p| p.template != template)
                    {
                        return Err(Code::Conflict);
                    }
                } else {
                    if workspace != settings.workspace {
                        return Err(Code::Conflict);
                    }
                    let mut new = Sandbox::new(store.owner, settings);
                    new.select(template);
                    store.save(&new)?;
                    sandbox = Some(new);
                }
                0
            }
        };
        self.committed = sandbox.as_ref().map(|s| s.settings);
        let pull = sandbox.as_ref().and_then(|s| s.pull.clone());
        let operation = sandbox.as_ref().map(Sandbox::operation);
        let mut events = Vec::new();
        let effective = if let Some(existing) = sandbox {
            events = existing.events;
            existing.settings
        } else {
            settings
        };
        let watermark = events.last().map_or(0, |e| e.sequence);
        if after > watermark
            || (matches!(action, Action::Subscribe { .. })
                && pull.as_ref().is_some_and(|p| after < p.offset))
        {
            return Err(Code::SnapshotRequired);
        }
        events.retain(|e| e.sequence > after);
        Ok(Report {
            capabilities: vec![
                Capability::Snapshot,
                Capability::Subscribe,
                Capability::CreateMock,
                Capability::ManageMockPull,
            ],
            settings: effective,
            operation,
            events,
            watermark,
            probe: mock_model(),
            pull,
        })
    }

    // Driven by the controller clock, even when the view is gone.
    pub fn advance(&mut self) -> Result<bool, Code> {
        let result = self.advance_sample();
        self.stalled = result.as_ref().err().copied();
        result
    }

    fn advance_sample(&self) -> Result<bool, Code> {
        let store = self.store.as_ref().ok_or(Code::Unavailable)?;
        let mut sandbox = store.load()?.ok_or(Code::InvalidState)?;
        if self.committed != Some(sandbox.settings) {
            return Err(Code::InvalidState);
        }
        if !sandbox.operation().status.pending() {
            return Ok(false);
        }
        sandbox.advance();
        store.save(&sandbox)?;
        Ok(sandbox.operation().status.pending())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Controller) {
        let dir = tempfile::tempdir().unwrap();
        let service = Controller::new(dir.path().join("state")).unwrap();
        (dir, service)
    }

    fn call(c: &mut Controller, action: Action) -> Reply {
        let request = Request {
            request_id: 42,
            peer: c.peer,
            action,
        };
        c.handle(&serde_json::to_vec(&request).unwrap())
    }

    #[test]
    fn reattach_uses_snapshot_then_fresh_events() {
        let (_dir, mut c) = fixture();
        assert_eq!(
            call(&mut c, Action::Subscribe { after: 0 }).error_code,
            Some(Code::SnapshotRequired)
        );
        let initial = call(&mut c, Action::Snapshot {}).report.unwrap();
        assert_eq!(initial.watermark, 0);
        assert!(initial.capabilities.contains(&Capability::CreateMock));
        let create = Action::Create {
            template: Template::Dev,
            workspace: Workspace::Studio,
        };
        let first = call(&mut c, create);
        assert_eq!(first.request_id, 42);
        assert_eq!(first.operation_id, Some(1));
        assert_eq!(call(&mut c, create).operation_id, first.operation_id);
        assert_eq!(
            call(
                &mut c,
                Action::Create {
                    template: Template::Dev,
                    workspace: Workspace::Scratch
                }
            )
            .error_code,
            Some(Code::Conflict)
        );
        c.advance().unwrap();
        let changes = call(&mut c, Action::Subscribe { after: 0 }).report.unwrap();
        assert_eq!(changes.events.len(), 2);
        let path = c.root.clone();
        drop(c);
        let mut c = Controller::new(path).unwrap();
        let recovered = call(&mut c, Action::Snapshot {}).report.unwrap();
        assert_eq!(recovered.watermark, 2);
        while c.advance().unwrap() {}
        let last = call(&mut c, Action::Subscribe { after: 2 });
        assert_eq!(last.error_code, None);
        let last = last.report.unwrap();
        assert_eq!(last.events.len(), 5);
        assert_eq!(last.operation.unwrap().status, Status::Ready);
        assert_eq!(call(&mut c, create).operation_id, first.operation_id);
        assert_eq!(
            call(&mut c, Action::Subscribe { after: 100 }).error_code,
            Some(Code::SnapshotRequired)
        );
    }

    #[test]
    fn retry_discards_old_deltas_without_reusing_sequence_numbers() {
        let (_dir, mut c) = fixture();
        call(&mut c, Action::Snapshot {});
        call(
            &mut c,
            Action::Create {
                workspace: Workspace::Studio,
                template: Template::Dev,
            },
        );
        let cancelled = call(&mut c, Action::CancelPull { attempt: 1 })
            .report
            .unwrap();
        let started = call(&mut c, Action::RetryPull { attempt: 1 })
            .report
            .unwrap();
        assert_eq!(started.watermark, cancelled.watermark + 1);
        assert_eq!(
            call(&mut c, Action::Subscribe { after: 1 }).error_code,
            Some(Code::SnapshotRequired)
        );
        assert_eq!(
            call(&mut c, Action::Snapshot {}).report.unwrap().watermark,
            started.watermark
        );
        let delta = call(
            &mut c,
            Action::Subscribe {
                after: cancelled.watermark,
            },
        )
        .report
        .unwrap();
        assert_eq!(delta.events[0].operation_id, 2);
        assert_eq!(
            call(&mut c, Action::CancelPull { attempt: 1 }).error_code,
            Some(Code::Conflict)
        );
    }

    #[test]
    fn deny_forged_origin_owner_and_unknown_capabilities() {
        let (_dir, mut c) = fixture();
        call(&mut c, Action::Snapshot {});
        let good = serde_json::json!({"requestId":45,"peer":c.peer,"action":{"kind":"create","workspace":"studio"}});
        for (field, bad, code) in [
            ("grant", serde_json::json!(vec![0u8; 16]), Code::Denied),
            ("owner", serde_json::json!(c.peer.owner + 1), Code::Denied),
            ("version", serde_json::json!(77), Code::Incompatible),
            ("targetId", serde_json::json!("remote"), Code::InvalidInput),
        ] {
            let mut req = good.clone();
            req["peer"][field] = bad;
            assert_eq!(c.handle(req.to_string().as_bytes()).error_code, Some(code));
        }
        for action in [
            serde_json::json!({"kind":"snapshot","path":"private-marker"}),
            serde_json::json!({"kind":"hostShell","command":"private-marker"}),
            serde_json::json!({"kind":"create","workspace":"../../private-marker"}),
            serde_json::json!({"kind":"create","workspace":"studio","apiKey":"private-marker"}),
        ] {
            let mut req = good.clone();
            req["action"] = action;
            let reply = c.handle(req.to_string().as_bytes());
            assert_eq!(reply.error_code, Some(Code::InvalidInput));
            assert!(
                !serde_json::to_string(&reply)
                    .unwrap()
                    .contains("private-marker")
            );
        }
        assert_eq!(call(&mut c, Action::Snapshot {}).operation_id, None);
        assert_eq!(c.handle(good.to_string().as_bytes()).operation_id, Some(1));
    }

    #[test]
    fn failed_background_write_stops_subscription_until_refresh() {
        let (_dir, mut c) = fixture();
        call(&mut c, Action::Snapshot {});
        call(
            &mut c,
            Action::Create {
                template: Template::Dev,
                workspace: Workspace::Studio,
            },
        );
        let state = c.root.join("sandbox.json");
        let backup = c.root.join("backup");
        std::fs::rename(&state, &backup).unwrap();
        assert_eq!(c.advance(), Err(Code::InvalidState));
        std::fs::rename(&backup, &state).unwrap();
        assert_eq!(
            call(&mut c, Action::Subscribe { after: 1 }).error_code,
            Some(Code::InvalidState)
        );
        assert_eq!(call(&mut c, Action::Snapshot {}).operation_id, Some(1));
        assert!(c.advance().unwrap());
    }

    #[test]
    fn malformed_frames_never_reflect_untrusted_input() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().join("state")).unwrap();
        let bad = br#"{"requestId":201,"action":{"kind":"read","path":"private-marker"}}"#;
        let reply = c.handle(bad);
        assert_eq!(reply.request_id, 201);
        assert_eq!(reply.error_code, Some(Code::InvalidInput));
        assert!(
            !serde_json::to_string(&reply)
                .unwrap()
                .contains("private-marker")
        );
        assert_eq!(
            c.handle(&vec![b' '; MAX_FRAME + 1]).error_code,
            Some(Code::InvalidInput)
        );
        assert_eq!(
            Settings::parse(br#"[1,"studio","offline"]"#),
            Err(Code::InvalidConfig)
        );
    }
}
