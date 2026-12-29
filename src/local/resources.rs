//! Read-only measurements and single-use cleanup plans. No global engine enumeration.
use super::*;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub(super) enum Op {
    Inspect { id: u64 },
    Review { only: Option<u64> },
    Confirm { token: u64 },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sample {
    pub ttl: u16,
    pub idle: u16,
    pub jobs: Vec<u64>,
    pub streams: u8,
    pub cpu_milli: u64,
    pub memory: u64,
    pub pids: u64,
    pub tmp: u64,
    pub claude: u64,
    pub free: u64,
    pub oom_kills: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Page {
    Details {
        id: u64,
        phase: Phase,
        sample: Option<Sample>,
    },
    Preview {
        token: u64,
        entries: Vec<(u64, Phase, String)>,
        excluded: usize,
    },
    Finished {
        removed: usize,
        failed: usize,
    },
}

// Keep the full container ID and observed state in the controller. A short
// display prefix is never accepted as an authorization or removal argument.
#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    pub has_volume: bool,
    pub container: Option<String>,
    pub fingerprint: [u8; 32],
}
struct Candidate {
    id: u64,
    nonce: u64,
    phase: Phase,
    stamp: Stamp,
}
pub(super) struct Plan {
    token: u64,
    seq: u64,
    pub issued: Instant,
    items: Vec<Candidate>,
}

fn eligible(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Stopped | Phase::Failed | Phase::Oom | Phase::CleanupRequired | Phase::Missing
    )
}

impl<E: Engine> Runtime<E> {
    pub(super) fn resources(&mut self, op: Op) -> Result<Page, Code> {
        let pending = self.cleanup.take();
        self.check()?;
        match op {
            Op::Inspect { id } => {
                let r = self.book.get(id)?;
                if self.observe_phase(r)? != r.phase {
                    return Err(Code::SnapshotRequired);
                }
                let sample = if r.phase == Phase::Running {
                    Some(self.engine.measure(r)?)
                } else {
                    None
                };
                Ok(Page::Details {
                    id,
                    phase: r.phase,
                    sample,
                })
            }
            Op::Review { only } => {
                let mut items = vec![];
                let mut entries = vec![];
                let mut excluded = 0;
                for r in self
                    .book
                    .items
                    .iter()
                    .filter(|r| r.phase != Phase::Purged && only.is_none_or(|id| id == r.id))
                {
                    if !eligible(r.phase) {
                        excluded += 1;
                        continue;
                    }
                    let stamp = match self.engine.evidence(r) {
                        Ok(stamp) => stamp,
                        Err(Code::Denied | Code::Conflict) => {
                            excluded += 1;
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    entries.push((
                        r.id,
                        r.phase,
                        stamp.container.as_deref().map_or_else(
                            || {
                                if stamp.has_volume {
                                    "absent".into()
                                } else {
                                    "journal only".into()
                                }
                            },
                            |cid| cid.chars().take(12).collect(),
                        ),
                    ));
                    items.push(Candidate {
                        id: r.id,
                        nonce: r.nonce,
                        phase: r.phase,
                        stamp,
                    });
                }
                let token = random()?;
                if !items.is_empty() {
                    self.cleanup = Some(Plan {
                        token,
                        issued: Instant::now(),
                        seq: self.book.seq,
                        items,
                    });
                }
                Ok(Page::Preview {
                    token,
                    entries,
                    excluded,
                })
            }
            Op::Confirm { token } => {
                let plan = pending
                    .filter(|p| {
                        p.token == token
                            && p.seq == self.book.seq
                            && p.issued.elapsed() < Duration::from_secs(60)
                    })
                    .ok_or(Code::Denied)?;
                let expires = plan.issued + Duration::from_secs(60);
                let mut removed = 0;
                let total = plan.items.len();
                for item in plan.items {
                    if self.stalled || plan.issued.elapsed() >= Duration::from_secs(60) {
                        break;
                    }
                    if self.remove_reviewed(item, expires).is_ok() {
                        removed += 1
                    }
                }
                Ok(Page::Finished {
                    removed,
                    failed: total - removed,
                })
            }
        }
    }

    fn remove_reviewed(&mut self, item: Candidate, expires: Instant) -> Result<(), Code> {
        self.check()?;
        let r = self.book.get(item.id)?.clone();
        if r.phase != item.phase
            || r.nonce != item.nonce
            || self.engine.evidence(&r)? != item.stamp
            || Instant::now() >= expires
        {
            return Err(Code::Conflict);
        }
        self.record(r.id, Phase::Deleting)?;
        // A lost acknowledgement leaves a durable intent. Only inspection may
        // finish it. Retry a surviving container through a fresh review.
        self.engine.remove_matching(&r, &item.stamp, expires)?;
        if self.engine.observe(&r)? != Observed::Absent
            || self.engine.volume(&r)? != item.stamp.has_volume
        {
            return Err(Code::Unavailable);
        }
        self.record(
            r.id,
            if item.stamp.has_volume {
                Phase::Retained
            } else {
                Phase::Purged
            },
        )
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a verified disposable Linux ARM64 Docker environment"]
fn live_resources() {
    use std::{io::Read, process::Stdio, thread::sleep};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("controller");
    let mut run = Runtime::open(&path, Docker::selected().unwrap()).unwrap();
    let ids = [random().unwrap(), random().unwrap()];
    let plan = Op::Review { only: None };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for (id, name) in ids.into_iter().zip([Workspace::Studio, Workspace::Scratch]) {
            run.apply(Action::Create {
                id,
                name,
                template: Template::Dev,
                profile: 0,
            })
            .unwrap();
        }
        let id = ids[0];
        let sample = |run: &Runtime<Docker>| run.engine.measure(run.book.get(id).unwrap()).unwrap();
        let before = sample(&run);
        assert!((1..=900).contains(&before.ttl));
        assert_eq!(
            (before.cpu_milli, before.memory, before.pids),
            (1000, 512 << 20, 64)
        );
        assert_eq!((before.tmp, before.claude), (64 << 20, 8 << 20));
        assert!(before.free > 0);
        let mut worker = run
            .engine
            .api_lifetime(run.book.get(id).unwrap())
            .unwrap()
            .unwrap()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = [0];
        worker
            .stdout
            .take()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        assert_eq!(ready, *b"1");
        assert_eq!(sample(&run).streams, 1);
        let op = doctor::Op::Check {
            revision: 0,
            deep: false,
        };
        let checks = run.diagnostics(0, false, op, &mut || false).unwrap().checks;
        assert!(
            checks
                .0
                .iter()
                .any(|r| r.code == doctor::Finding::Workspace && r.status == doctor::Status::Pass)
        );
        assert!(
            checks
                .0
                .iter()
                .any(|r| r.code == doctor::Finding::FreeSpace
                    && r.location == doctor::Location::Guest)
        );
        let stopped = run.diagnostics(0, false, op, &mut || true).unwrap();
        assert!(
            stopped
                .checks
                .0
                .iter()
                .any(|r| r.code == doctor::Finding::Cancelled)
        );
        assert_eq!(sample(&run).streams, 1);
        drop(worker.stdin.take());
        assert!(worker.wait().unwrap().success());
        let spec = execution::Spec {
            argv: vec!["sleep".into(), "15".into()],
            cwd: "/workspace".into(),
            stdin: String::new(),
            pty: false,
            rows: 24,
            cols: 80,
            timeout: 30,
        };
        run.execute(
            id,
            execution::Op::Start { session: 17 },
            Some(execution::Payload::Start(spec)),
        )
        .unwrap();
        sleep(Duration::from_secs(1));
        let during = sample(&run);
        assert_eq!(during.jobs, [17]);
        assert_eq!(during.streams, 0);
        assert!(during.idle >= 299 && during.ttl < before.ttl);
        for id in ids {
            run.apply(Action::Stop { id }).unwrap();
        }
        let Page::Preview { token, entries, .. } = run.resources(plan).unwrap() else {
            panic!()
        };
        assert_eq!(entries.len(), 2);
        let cid = run.book.get(ids[1]).unwrap().container.clone().unwrap();
        run.engine.command(&["start", &cid]).unwrap();
        assert!(matches!(
            run.resources(Op::Confirm { token }),
            Ok(Page::Finished {
                removed: 1,
                failed: 1
            })
        ));
        assert_eq!(run.book.get(ids[0]).unwrap().phase, Phase::Retained);
        assert_eq!(
            run.engine
                .command(&["inspect", "--format", "{{.State.Running}}", &cid])
                .unwrap(),
            "true"
        );
        // No controller observation while the second incarnation ran.
        run.engine
            .command(&["stop", "--timeout", "3", &cid])
            .unwrap();
        run.apply(Action::Refresh).unwrap();
        assert_eq!(run.book.get(ids[1]).unwrap().phase, Phase::Stopped);
        let Page::Preview { token, entries, .. } = run.resources(plan).unwrap() else {
            panic!()
        };
        assert_eq!(entries.len(), 1);
        run.engine.command(&["start", &cid]).unwrap();
        let snapshot = run.inspect_json().unwrap();
        let observed = &snapshot["items"][1];
        assert_eq!(observed["recorded"], "stopped");
        assert_eq!(observed["observed"], "restarted");
        run.engine
            .command(&["stop", "--timeout", "3", &cid])
            .unwrap();
        assert!(matches!(
            run.resources(Op::Confirm { token }),
            Ok(Page::Finished {
                removed: 0,
                failed: 1
            })
        ));
        run.engine.command(&["start", &cid]).unwrap();
        assert_eq!(run.apply(Action::Stop { id: ids[1] }), Err(Code::Conflict));
        assert_eq!(
            run.engine
                .command(&["inspect", "--format", "{{.State.Running}}", &cid])
                .unwrap(),
            "true"
        );
        run.apply(Action::Stop { id: ids[1] }).unwrap();
        let Page::Preview { token, entries, .. } = run.resources(plan).unwrap() else {
            panic!()
        };
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            run.resources(Op::Confirm { token }),
            Ok(Page::Finished {
                removed: 1,
                failed: 0
            })
        ));
        for id in ids {
            let r = run.book.get(id).unwrap();
            assert!(run.engine.volume(r).unwrap());
            assert_eq!(run.engine.observe(r).unwrap(), Observed::Absent);
        }
    }));
    let _ = run.apply(Action::Refresh);
    for id in ids {
        let Ok(r) = run.book.get(id) else { continue };
        if matches!(r.phase, Phase::Running | Phase::Restarted) {
            run.apply(Action::Stop { id }).unwrap();
        }
        run.apply(Action::Remove { id }).unwrap();
        if run.book.get(id).unwrap().phase == Phase::Retained {
            let confirm = run.preview(id).unwrap();
            run.apply(Action::Purge { id, confirm }).unwrap();
        }
    }
    if let Err(e) = result {
        std::panic::resume_unwind(e)
    }
}
