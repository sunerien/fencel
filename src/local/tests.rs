use super::*;

#[test]
fn lifecycle_is_durable_and_mutations_are_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    assert!(Runtime::open(&path, Fake::default()).is_err());
    let create = Action::Create {
        id: 7,
        name: Workspace::Studio,
        template: Template::Dev,
    };
    run.apply(create).unwrap();
    assert_eq!(run.book.get(7).unwrap().phase, Phase::Running);
    let seq = run.book.seq;
    run.apply(create).unwrap();
    assert_eq!(run.book.seq, seq);
    assert_eq!(
        run.apply(Action::Create {
            id: 8,
            name: Workspace::Studio,
            template: Template::Dev
        }),
        Err(Code::Conflict)
    );
    assert_eq!(
        run.apply(Action::Create {
            id: 7,
            name: Workspace::Scratch,
            template: Template::Dev
        }),
        Err(Code::Conflict)
    );
    assert_eq!(run.engine.starts, 1);
    run.apply(Action::Stop { id: 7 }).unwrap();
    run.apply(Action::Stop { id: 7 }).unwrap();
    assert_eq!(run.engine.stops, 1);
    run.apply(Action::Remove { id: 7 }).unwrap();
    run.apply(Action::Remove { id: 7 }).unwrap();
    assert_eq!(run.engine.removes, 1);
    assert!(run.engine.volume);
    let engine = std::mem::take(&mut run.engine);
    drop(run);
    let mut run = Runtime::open(&path, engine).unwrap();
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(7).unwrap().phase, Phase::Retained);
    assert_eq!(
        run.apply(Action::Purge { id: 7, confirm: 0 }),
        Err(Code::Denied)
    );
    assert!(run.engine.volume);
    let confirm = run.preview(7).unwrap();
    run.apply(Action::Purge { id: 7, confirm }).unwrap();
    assert!(!run.engine.volume);
    assert_eq!(run.book.get(7).unwrap().phase, Phase::Purged);
    run.apply(create).unwrap();
    assert_eq!(run.engine.starts, 1);
}

#[test]
fn restart_never_replays_start_or_purges_files() {
    for phase in [
        Phase::Creating,
        Phase::Allocated,
        Phase::Starting,
        Phase::Stopping,
        Phase::Deleting,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime");
        let mut run = Runtime::open(&path, Fake::default()).unwrap();
        run.apply(Action::Create {
            id: 1,
            name: Workspace::Studio,
            template: Template::Dev,
        })
        .unwrap();
        if phase == Phase::Deleting {
            run.apply(Action::Stop { id: 1 }).unwrap();
        }
        run.record(1, phase).unwrap();
        let engine = std::mem::take(&mut run.engine);
        drop(run);
        let mut run = Runtime::open(&path, engine).unwrap();
        run.apply(Action::Refresh).unwrap();
        assert!(run.engine.volume);
        assert_eq!(run.engine.starts, 1);
        assert_eq!(
            run.book.get(1).unwrap().phase,
            match phase {
                Phase::Stopping => Phase::Stopped,
                Phase::Deleting => Phase::Retained,
                _ => Phase::Running,
            }
        );
    }
}

#[derive(Default)]
struct Fake {
    volume: bool,
    exists: bool,
    starts: u32,
    stops: u32,
    removes: u32,
    offline: bool,
    oom: bool,
    foreign: bool,
    unhealthy: bool,
    probe_lost: bool,
}
impl Engine for Fake {
    fn context(&self) -> Result<String, Code> {
        if self.offline {
            Err(Code::Unavailable)
        } else {
            Ok("test".into())
        }
    }
    fn volume(&self, _: &Resource) -> Result<bool, Code> {
        if self.foreign {
            Err(Code::Denied)
        } else {
            Ok(self.volume)
        }
    }
    fn allocate(&mut self, _: &Resource) -> Result<(), Code> {
        self.volume = true;
        Ok(())
    }
    fn create(&mut self, _: &Resource) -> Result<String, Code> {
        self.exists = true;
        Ok("a".repeat(64))
    }
    fn observe(&self, _: &Resource) -> Result<Observed, Code> {
        if self.probe_lost {
            return Err(Code::Unavailable);
        }
        Ok(if !self.exists {
            Observed::Absent
        } else if self.starts == 0 {
            Observed::Created
        } else if self.stops > 0 || self.oom {
            Observed::Exited {
                oom: self.oom,
                success: true,
            }
        } else if self.unhealthy {
            Observed::Unhealthy
        } else {
            Observed::Running(self.starts.to_string())
        })
    }
    fn start(&mut self, _: &Resource) -> Result<(), Code> {
        self.starts += 1;
        Ok(())
    }
    fn stop(&mut self, _: &Resource) -> Result<(), Code> {
        self.stops += 1;
        Ok(())
    }
    fn remove(&mut self, _: &Resource) -> Result<(), Code> {
        self.exists = false;
        self.removes += 1;
        Ok(())
    }
    fn purge(&mut self, _: &Resource) -> Result<(), Code> {
        self.volume = false;
        Ok(())
    }
}

#[test]
fn observations_never_turn_an_outage_into_removal() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    run.apply(Action::Create {
        id: 5,
        name: Workspace::Studio,
        template: Template::Dev,
    })
    .unwrap();
    run.engine.offline = true;
    assert_eq!(run.apply(Action::Refresh), Err(Code::Unavailable));
    run.engine.offline = false;
    run.engine.starts += 1;
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(5).unwrap().phase, Phase::Restarted);
    run.engine.oom = true;
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(5).unwrap().phase, Phase::Oom);
    run.engine.exists = false;
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(5).unwrap().phase, Phase::Missing);
    run.apply(Action::Remove { id: 5 }).unwrap();
    let confirm = run.preview(5).unwrap();
    run.engine.foreign = true;
    assert_eq!(
        run.apply(Action::Purge { id: 5, confirm }),
        Err(Code::Denied)
    );
    assert!(run.engine.volume);
}

#[test]
fn docker_rejects_untrusted_endpoints_and_path_inputs() {
    for endpoint in ["tcp://localhost:2375", "../daemon", "/tmp/no-such-socket"] {
        assert!(Docker::connect("/bin/false", endpoint).is_err());
    }
    for json in [
        r#"{"kind":"purge","id":1,"confirm":4,"path":"../home"}"#,
        r#"{"kind":"remove","id":"../workspace"}"#,
    ] {
        assert!(serde_json::from_str::<Action>(json).is_err())
    }
}

#[test]
#[ignore = "requires explicit local Docker selection and the verified development image"]
fn live_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Docker::selected().unwrap()).unwrap();
    let id = random().unwrap();
    eprintln!("disposable lifecycle id {id:016x}");
    let create = Action::Create {
        id,
        name: Workspace::Studio,
        template: Template::Dev,
    };
    run.apply(create).unwrap();
    run.apply(create).unwrap();
    let r = run.book.get(id).unwrap().clone();
    assert_eq!(r.phase, Phase::Running);
    let cid = r.container.as_deref().unwrap();
    run.engine
        .command(&["exec", cid, "sh", "-ec", "echo synthetic >/workspace/check"])
        .unwrap();
    drop(run);
    let mut run = Runtime::open(&path, Docker::selected().unwrap()).unwrap();
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Running);
    run.apply(Action::Stop { id }).unwrap();
    run.apply(Action::Stop { id }).unwrap();
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Stopped);
    run.apply(Action::Remove { id }).unwrap();
    run.apply(Action::Remove { id }).unwrap();
    assert_eq!(run.engine.observe(&r).unwrap(), Observed::Absent);
    assert!(run.engine.volume(&r).unwrap());
    let data = run
        .engine
        .command(&[
            "run",
            "--rm",
            "--network=none",
            "--pull=never",
            "--read-only",
            "--security-opt=no-new-privileges",
            "--cap-drop=ALL",
            "--pids-limit=64",
            "--cpus=1",
            "--memory=512m",
            "--mount",
            &format!(
                "type=volume,source={},destination=/workspace,readonly",
                r.volume_name()
            ),
            &r.image,
            "cat",
            "/workspace/check",
        ])
        .unwrap();
    assert_eq!(data, "synthetic");
    let confirm = run.preview(id).unwrap();
    run.apply(Action::Purge { id, confirm }).unwrap();
    assert!(!run.engine.volume(&r).unwrap());
}

#[test]
fn failed_health_probe_stops_compute_without_purging_data() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(
        &dir.path().join("state"),
        Fake {
            unhealthy: true,
            ..Fake::default()
        },
    )
    .unwrap();
    let action = Action::Create {
        id: 17,
        name: Workspace::Studio,
        template: Template::Dev,
    };
    assert_eq!(run.apply(action), Err(Code::Unavailable));
    assert_eq!(run.engine.stops, 1);
    assert_eq!(run.engine.removes, 1);
    assert!(run.engine.volume);
    assert_eq!(run.book.get(17).unwrap().phase, Phase::Retained);
}

#[cfg(feature = "local-runtime")]
#[test]
fn private_view_must_refresh_and_cannot_regress() {
    use super::ui::{Client, serve};
    use std::os::unix::net::UnixDatagram;
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let (server, view) = UnixDatagram::pair().unwrap();
    let mut client = Client::new(view).unwrap();
    let mut last = 0;
    let mut drain = |client: &mut Client, run: &mut Runtime<Fake>| {
        serve(&server, run, 123, &mut last).unwrap();
        client.receive().unwrap();
    };
    let create = Action::Create {
        id: 31,
        name: Workspace::Studio,
        template: Template::Dev,
    };
    client.grant = 122;
    client.send(create).unwrap();
    drain(&mut client, &mut run);
    assert_eq!(client.state.error, Some(Code::Denied));
    assert!(run.book.items.is_empty());
    client.grant = 123;
    client.send(Action::Refresh).unwrap();
    drain(&mut client, &mut run);
    client.send(create).unwrap();
    drain(&mut client, &mut run);
    assert_eq!(client.state.rows[0].phase, Phase::Running);
    assert_eq!(client.state.seq, 4);
    client.send(Action::Stop { id: 31 }).unwrap();
    drain(&mut client, &mut run);
    assert_eq!(client.state.rows[0].phase, Phase::Stopped);
}

#[cfg(feature = "local-runtime")]
#[test]
fn gui_lifecycle_requires_a_second_click_to_destroy_files() {
    exercise_view(Fake::default());
}

#[cfg(feature = "local-runtime")]
#[test]
#[ignore = "uses an explicitly selected local Docker Engine and disposable volume"]
fn live_gui_lifecycle() {
    exercise_view(Docker::selected().unwrap());
}

#[cfg(feature = "local-runtime")]
fn exercise_view(engine: impl Engine) {
    use super::ui::{Client, serve};
    use crate::tests::{click, visible};
    use std::os::unix::net::UnixDatagram;
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("runtime"), engine).unwrap();
    let (server, view) = UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    let mut client = Client::new(view).unwrap();
    client.grant = 123;
    let mut ctx = cpui::Context::new(crate::view::theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    let mut last = 0;
    client.send(Action::Refresh).unwrap();
    for (button, volume) in [
        ("Create sandbox", false),
        ("Stop", true),
        ("Remove compute · Keep files", true),
        ("Review deletion", true),
        ("Keep files", true),
        ("Review deletion", true),
        ("Confirm permanent deletion", true),
    ] {
        serve(&server, &mut run, 123, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        assert_eq!(
            run.book
                .items
                .first()
                .is_some_and(|r| run.engine.volume(r).unwrap()),
            volume
        );
        assert!(visible(&ctx, button), "missing {button}");
        click(&mut ctx, &mut target, &mut client, button);
    }
    serve(&server, &mut run, 123, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(visible(&ctx, "No workspaces yet."));
    assert!(!run.engine.volume(&run.book.items[0]).unwrap());
}

#[test]
fn corrupt_or_foreign_journal_is_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    run.apply(Action::Create {
        id: 23,
        name: Workspace::Studio,
        template: Template::Dev,
    })
    .unwrap();
    let file = path.join(FILE);
    let backup = std::fs::read(&file).unwrap();
    drop(run);
    for (key, value) in [
        ("version", serde_json::json!(98)),
        ("context", serde_json::json!("other")),
        ("owner", serde_json::json!(999999)),
    ] {
        let mut doc: serde_json::Value = serde_json::from_slice(&backup).unwrap();
        doc[key] = value;
        let bad = serde_json::to_vec(&doc).unwrap();
        std::fs::write(&file, &bad).unwrap();
        assert!(Runtime::open(&path, Fake::default()).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), bad);
    }
    std::fs::write(&file, &backup).unwrap();
    let run = Runtime::open(&path, Fake::default()).unwrap();
    assert_eq!(run.book.get(23).unwrap().phase, Phase::Running);
}

#[test]
fn disconnected_probe_preserves_compute_and_volume() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    run.apply(Action::Create {
        id: 3,
        name: Workspace::Studio,
        template: Template::Dev,
    })
    .unwrap();
    run.engine.probe_lost = true;
    assert_eq!(run.apply(Action::Refresh), Err(Code::Unavailable));
    assert!(run.engine.exists && run.engine.volume);
    assert_eq!(run.engine.stops, 0);
}

#[test]
fn two_controllers_cannot_win_the_same_slot() {
    use std::sync::{Arc, Barrier};
    let dir = tempfile::tempdir().unwrap();
    let gate = Arc::new(Barrier::new(2));
    let workers: Vec<_> = (1..=2)
        .map(|id| {
            let gate = gate.clone();
            let path = dir.path().join("race");
            std::thread::spawn(move || {
                gate.wait();
                let result = Runtime::open(&path, Fake::default());
                gate.wait();
                result.and_then(|mut run| {
                    run.apply(Action::Create {
                        id,
                        name: Workspace::Studio,
                        template: Template::Dev,
                    })
                })
            })
        })
        .collect();
    let results: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let run = Runtime::open(&dir.path().join("race"), Fake::default()).unwrap();
    assert_eq!(run.book.items.len(), 1);
}

#[test]
fn failed_persistence_blocks_effects_until_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    run.apply(Action::Create {
        id: 44,
        name: Workspace::Studio,
        template: Template::Dev,
    })
    .unwrap();
    let moved = dir.path().join("moved");
    std::fs::rename(&path, &moved).unwrap();
    assert!(run.apply(Action::Stop { id: 44 }).is_err());
    std::fs::rename(&moved, &path).unwrap();
    assert!(run.apply(Action::Refresh).is_err());
    assert_eq!(run.engine.stops, 0);
}

#[test]
fn interrupted_creation_cleans_up_only_unstarted_compute() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    run.apply(Action::Create {
        id: 19,
        name: Workspace::Studio,
        template: Template::Dev,
    })
    .unwrap();
    run.record(19, Phase::Starting).unwrap();
    drop(run);
    let mut run = Runtime::open(
        &path,
        Fake {
            exists: true,
            volume: true,
            ..Fake::default()
        },
    )
    .unwrap();
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(19).unwrap().phase, Phase::Retained);
    assert_eq!(run.engine.removes, 1);
    assert!(run.engine.volume);
    run.record(19, Phase::Purging).unwrap();
    let engine = std::mem::take(&mut run.engine);
    drop(run);
    let mut run = Runtime::open(&path, engine).unwrap();
    run.apply(Action::Refresh).unwrap();
    assert!(run.engine.volume);
    assert_eq!(run.book.get(19).unwrap().phase, Phase::Retained);
}

#[test]
fn removal_after_external_restart_never_kills_the_new_task() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("runtime"), Fake::default()).unwrap();
    run.apply(Action::Create {
        id: 33,
        name: Workspace::Studio,
        template: Template::Dev,
    })
    .unwrap();
    run.apply(Action::Stop { id: 33 }).unwrap();
    run.engine.starts += 1;
    run.engine.stops = 0;
    assert_eq!(run.apply(Action::Remove { id: 33 }), Err(Code::Conflict));
    assert_eq!(run.engine.removes, 0);
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(33).unwrap().phase, Phase::Restarted);
}
