use super::*;

#[test]
fn lifecycle_is_durable_and_mutations_are_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    assert!(Runtime::open(&path, Fake::default()).is_err());
    let create = Action::Create {
        profile: 0,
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
            profile: 0,
            id: 8,
            name: Workspace::Studio,
            template: Template::Dev
        }),
        Err(Code::Conflict)
    );
    assert_eq!(
        run.apply(Action::Create {
            profile: 0,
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
            profile: 0,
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
                Phase::Deleting => Phase::Stopped,
                _ => Phase::Running,
            }
        );
    }
}

#[derive(Default)]
pub(super) struct Fake {
    #[cfg(feature = "local-runtime")]
    pub(super) workspace: Option<std::path::PathBuf>,
    pub(super) allocation_error: Option<Code>,
    #[cfg(feature = "local-runtime")]
    pub(super) measured_jobs: Option<Vec<u64>>,
    volume: bool,
    exists: bool,
    starts: u32,
    stops: u32,
    ignore_stop: bool,
    failed_exit: bool,
    removes: u32,
    offline: bool,
    #[cfg(feature = "local-runtime")]
    epoch: u64,
    oom: bool,
    foreign: bool,
    unhealthy: bool,
    probe_lost: bool,
    #[cfg(feature = "local-runtime")]
    gateway_down: bool,
    #[cfg(feature = "local-runtime")]
    isolation_failed: bool,
}
impl Engine for Fake {
    #[cfg(feature = "local-runtime")]
    fn transfer(
        &self,
        _: &Resource,
        write: bool,
        option: &str,
    ) -> Result<std::process::Command, Code> {
        transfer::Grant::open(self.workspace.clone().ok_or(Code::Denied)?)
            .and_then(|grant| grant.command(write, option))
            .map_err(|_| Code::Denied)
    }
    #[cfg(feature = "local-runtime")]
    fn endpoint_epoch(&self) -> Result<String, Code> {
        Ok(self.epoch.to_string())
    }
    #[cfg(feature = "local-runtime")]
    fn evidence(&self, r: &Resource) -> Result<resources::Stamp, Code> {
        let has_volume = self.volume(r)?;
        if !has_volume && (self.exists || r.container.is_some() || r.started.is_some()) {
            return Err(Code::Denied);
        }
        let container = match self.observe(r)? {
            Observed::Absent => None,
            Observed::Exited { .. } | Observed::Created => r.container.clone(),
            _ => return Err(Code::Conflict),
        };
        Ok(resources::Stamp {
            has_volume,
            container,
            fingerprint: [self.starts as u8; 32],
        })
    }
    #[cfg(feature = "local-runtime")]
    fn api_lifetime(&self, _: &Resource) -> Result<Option<std::process::Command>, Code> {
        Ok(None)
    }
    #[cfg(feature = "local-runtime")]
    fn verify_isolation(&self, _: &Resource) -> Result<(), Code> {
        if self.isolation_failed {
            Err(Code::Unavailable)
        } else {
            Ok(())
        }
    }
    #[cfg(feature = "local-runtime")]
    fn verify_gateway(&self, _: &Resource) -> Result<(), Code> {
        if self.gateway_down {
            Err(Code::Unavailable)
        } else {
            Ok(())
        }
    }
    fn context_with(&self, cancel: &mut dyn FnMut() -> bool) -> Result<String, Code> {
        if self.offline || cancel() {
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
    #[cfg(feature = "local-runtime")]
    fn measure(&self, _: &Resource) -> Result<resources::Sample, Code> {
        let jobs = self.measured_jobs.clone().ok_or(Code::Unavailable)?;
        Ok(resources::Sample {
            ttl: 800,
            idle: 200,
            jobs,
            streams: 0,
            cpu_milli: 1,
            memory: 200,
            pids: 4,
            tmp: 0,
            claude: 0,
            free: 100 << 20,
            oom_kills: 0,
        })
    }
    fn allocate(&mut self, _: &Resource) -> Result<(), Code> {
        if let Some(code) = self.allocation_error {
            return Err(code);
        }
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
                success: !self.failed_exit,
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
    fn stop(&mut self, r: &Resource) -> Result<(), Code> {
        if r.started
            .as_ref()
            .is_some_and(|s| s != &self.starts.to_string())
        {
            return Err(Code::Conflict);
        }
        if !self.ignore_stop {
            self.stops += 1;
        }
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
        profile: 0,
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
    let profile = run
        .save_profile(
            0,
            network::Profile {
                mode: network::Mode::HttpProxy,
                endpoint: "http://proxy-canary.invalid:3128".into(),
                ..network::Profile::default()
            },
        )
        .unwrap();
    let create = Action::Create {
        profile,
        id,
        name: Workspace::Studio,
        template: Template::Dev,
    };
    run.apply(create).unwrap();
    run.apply(create).unwrap();
    let r = run.book.get(id).unwrap().clone();
    assert_eq!(r.phase, Phase::Running);
    let cid = r.container.as_deref().unwrap();
    let inspection = run
        .engine
        .command(&["inspect", "--format", "{{json .}}", cid])
        .unwrap();
    let inspected: serde_json::Value = serde_json::from_str(&inspection).unwrap();
    let clean = !inspection.contains("proxy-canary")
        && inspected["HostConfig"]["NetworkMode"] == "none"
        && inspected["Config"]["Env"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| {
                let name = item
                    .as_str()
                    .unwrap()
                    .split('=')
                    .next()
                    .unwrap()
                    .to_ascii_lowercase();
                !name.ends_with("_proxy") && !name.contains("authorization")
            });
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
    assert!(clean, "workload received a network setting");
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
        profile: 0,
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
        profile: 0,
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
    let id = client.reviewed(
        &server,
        &mut run,
        &mut last,
        wizard::Intent::Create {
            name: Workspace::Studio,
            template: Template::Dev,
            profile: 0,
            project: None,
        },
    );
    assert_eq!(client.state.rows[0].phase, Phase::Running);
    assert_eq!(client.state.seq, 4);
    client.reviewed(&server, &mut run, &mut last, wizard::Intent::Stop { id });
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
        ("Review sandbox", false),
        ("Create sandbox", false),
        ("Resources", true),
        ("Back to sandboxes", true),
        ("Stop", true),
        ("Confirm stop", true),
        ("Remove compute · Keep files", true),
        ("Confirm compute cleanup", true),
        ("Back to sandboxes", true),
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

#[cfg(feature = "local-runtime")]
#[test]
fn execution_rejects_a_disconnected_daemon_before_admission() {
    use execution::{Fault, Op, Payload, Spec};
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    run.apply(Action::Create {
        profile: 0,
        id: 87,
        name: Workspace::Studio,
        template: Template::Dev,
    })
    .unwrap();
    run.engine.offline = true;
    let spec = Spec {
        argv: vec!["pwd".into()],
        cwd: "/workspace".into(),
        pty: false,
        stdin: String::new(),
        rows: 24,
        cols: 80,
        timeout: 30,
    };
    assert!(matches!(
        run.execute(87, Op::Start { session: 1 }, Some(Payload::Start(spec))),
        Err(Fault::Unavailable)
    ));
    assert!(
        run.store
            .read_bounded(&execution::filename(87), 4096)
            .unwrap()
            .is_none()
    );
}

#[test]
fn corrupt_or_foreign_journal_is_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    run.apply(Action::Create {
        profile: 0,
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
        profile: 0,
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
                        profile: 0,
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
        profile: 0,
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
        profile: 0,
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
        profile: 0,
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

mod network_contract {
    use super::network::*;
    use super::*;

    fn proxy(endpoint: &str) -> Profile {
        Profile {
            mode: Mode::HttpProxy,
            endpoint: endpoint.into(),
            ..Profile::default()
        }
    }

    #[test]
    fn network_rejects_credentials_and_does_not_expand_bypass() {
        for s in [
            "http://user:secret@host:80",
            "http://secret%40host:80",
            "https://host:80",
            "socks5://host:443",
            "http://localhost:0",
            "http://host:80/path",
            "http://host:80?Authorization=secret",
            "http://host:80\r\nAuthorization: secret",
            "http://127.1:12",
            "http://0177.0.0.1:80",
            "http://0x7f000001:80",
            "http://a..b:8080",
            "http://*:3128",
            "http://[::1]:65536",
        ] {
            let profile = proxy(s);
            assert_eq!(profile.validate(), Err(Problem::InvalidProfile));
            assert!(!format!("{profile:?}").contains("secret"));
            assert!(serde_json::to_string(&profile).is_err());
        }
        let mut profile = proxy("http://[::1]:8080");
        assert_eq!(profile.validate(), Ok(()));
        assert_eq!(profile.route(), Route::Proxy);
        assert_eq!(profile.check(Site::Remote), Err(Problem::RemoteLocalhost));
        assert_eq!(
            proxy("http://proxy.example:80").check(Site::Remote),
            Err(Problem::UnsupportedTarget)
        );
        profile.bypass = true;
        assert_eq!(profile.route(), Route::ExplicitBypass);
        profile.secret = Some(SecretRef::Proxy);
        assert_eq!(profile.validate(), Err(Problem::InvalidProfile));
        profile.bypass = false;
        assert_eq!(profile.check(Site::Mac), Err(Problem::MissingCredential));
        assert_eq!(Profile::default().route(), Route::Offline);
        profile.attempts = 3;
        assert_eq!(profile.validate(), Err(Problem::InvalidProfile));
    }

    #[test]
    fn network_revisions_are_immutable_scoped_and_revalidated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime");
        let mut run = Runtime::open(&path, Fake::default()).unwrap();
        let bad = proxy("http://user:secret@localhost:8080");
        assert!(run.save_profile(0, bad.clone()).is_err());
        assert!(!path.join(FILE).exists());
        let first = proxy("http://localhost:8080");
        assert_eq!(run.save_profile(0, first.clone()), Ok(1));
        let create = |profile| Action::Create {
            id: 11,
            name: Workspace::Studio,
            template: Template::Dev,
            profile,
        };
        assert!(run.apply(create(2)).is_err());
        run.apply(create(1)).unwrap();
        let direct = Profile {
            mode: Mode::Direct,
            ..Profile::default()
        };
        assert!(run.save_profile(0, direct.clone()).is_err());
        assert_eq!(run.save_profile(1, direct), Ok(2));
        assert_eq!(run.apply(create(2)), Err(Code::Conflict));
        run.apply(create(1)).unwrap();
        assert_eq!(run.engine.starts, 1);
        // Fake models a single slot. Supply an empty backend for the second slot.
        run.engine = Fake::default();
        run.apply(Action::Create {
            id: 12,
            name: Workspace::Scratch,
            template: Template::Dev,
            profile: 0,
        })
        .unwrap();
        drop(run);
        let mut run = Runtime::open(&path, Fake::default()).unwrap();
        assert_eq!(run.book.get(11).unwrap().profile, 1);
        assert_eq!(run.book.get(11).unwrap().network, NetworkProfile::Offline);
        assert_eq!(run.book.get(12).unwrap().profile, 0);
        assert_eq!(run.book.profile(1).unwrap(), first);
        run.book.profiles[0] = bad;
        assert_eq!(run.book.validate(run.store.owner), Err(Code::InvalidState));
    }
}

#[cfg(feature = "local-runtime")]
#[test]
fn network_offline_and_missing_trust_never_start_a_worker() {
    use network::*;
    let dir = tempfile::tempdir().unwrap();
    let run = Runtime::open(&dir.path().join("runtime"), Fake::default()).unwrap();
    let mut never = || panic!("unexpected probe");
    let mut draft = Profile::default();
    let report = run.probe(&draft, Site::Mac, &mut never).unwrap();
    assert_eq!(report.attempt, 0);
    assert_eq!(report.code, Finding::Offline);
    draft.mode = Mode::Direct;
    draft.ca = Trust::LocalPem;
    assert_eq!(
        run.probe(&draft, Site::Mac, &mut never).unwrap_err(),
        Problem::InvalidCa
    );
}

#[cfg(feature = "local-runtime")]
#[test]
fn network_cancel_reaps_child() {
    use network::*;
    let mut cmd = std::process::Command::new("/usr/bin/python3");
    cmd.args(["-I", "-c", "import time;time.sleep(60)"]);
    let mut polls = 0;
    let mut child = cmd.spawn().unwrap();
    let result = wait_worker(&mut child, 5, &mut || {
        polls += 1;
        polls == 3
    });
    assert_eq!(result, Err(Problem::Cancelled));
    assert!(child.try_wait().unwrap().is_some());
}

#[cfg(feature = "local-runtime")]
#[test]
fn network_gui_saves_selects_and_recovers_previous_versions() {
    use super::ui::{Client, serve};
    use crate::tests::{click, visible};
    use std::os::unix::net::UnixDatagram;
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("runtime"), Fake::default()).unwrap();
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
    for button in [
        "Network settings",
        "Test on Mac",
        "Direct",
        "Save revision",
        "Use for next sandbox",
        "Review sandbox",
        "Create sandbox",
    ] {
        if button != "Save revision" {
            serve(&server, &mut run, 123, &mut last).unwrap();
        }
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, button), "missing {button}");
        if button == "Direct" {
            assert!(visible(&ctx, "Offline · No network request"));
        }
        click(&mut ctx, &mut target, &mut client, button);
    }
    serve(&server, &mut run, 123, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    assert_eq!(run.book.items[0].profile, 1);
    assert_eq!(run.book.items[0].network, NetworkProfile::Offline);
    assert_eq!(run.book.profiles[0].mode, network::Mode::Direct);
    assert!(visible(&ctx, "Next check · Offline (r0)"));
    for button in ["Route r1", "Previous", "Use for next sandbox"] {
        click(&mut ctx, &mut target, &mut client, button);
        serve(&server, &mut run, 123, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
    }
    assert!(visible(&ctx, "Next check · Offline (r0)"));
    assert_eq!(run.book.items[0].profile, 1);
}

#[cfg(feature = "local-runtime")]
#[test]
fn network_worker_reports_407_and_closes_a_live_tunnel_on_cancel() {
    use network::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let run = Runtime::open(&dir.path().join("runtime"), Fake::default()).unwrap();
    for cancel in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let profile = Profile {
            mode: Mode::HttpProxy,
            endpoint: format!("http://{}", listener.local_addr().unwrap()),
            budget: Budget::Quick,
            ..Profile::default()
        };
        let (ready, received) = std::sync::mpsc::channel();
        let responder = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_secs(4);
            let mut stream = loop {
                if let Ok((s, _)) = listener.accept() {
                    break s;
                }
                assert!(Instant::now() < deadline, "worker did not connect");
                std::thread::sleep(Duration::from_millis(10));
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let request =
                b"CONNECT api.anthropic.com:443 HTTP/1.1\r\nHost: api.anthropic.com:443\r\n\r\n";
            let mut buf = vec![0; request.len()];
            stream.read_exact(&mut buf).unwrap();
            assert_eq!(buf, request);
            if cancel {
                ready.send(()).unwrap();
            } else {
                stream.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authorization: secret-canary\r\n\r\n").unwrap();
            }
            assert_eq!(stream.read(&mut buf).unwrap(), 0);
        });
        let result = run.probe(&profile, Site::Mac, &mut || received.try_recv().is_ok());
        responder.join().unwrap();
        if cancel {
            assert_eq!(result.unwrap_err(), Problem::Cancelled);
        } else {
            let report = result.unwrap();
            assert_eq!(report.code, Finding::Failure(Problem::ProxyAuthRequired));
            let json = serde_json::to_string(&report).unwrap();
            assert!(
                !json.contains("secret")
                    && !json.contains("Authorization")
                    && !json.contains("127.0.0.1")
            );
        }
    }
}
#[cfg(feature = "local-runtime")]
#[test]
fn network_gui_keeps_route_drafts_and_distinguishes_remote_checks() {
    use super::ui::{Client, serve};
    use crate::tests::{click, visible};
    use std::os::unix::net::UnixDatagram;
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let (server, view) = UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    let mut client = Client::new(view).unwrap();
    client.grant = 123;
    let mut ctx = cpui::Context::new(crate::view::theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    let mut last = 0;
    let mut reply = |ctx: &mut cpui::Context, target: &mut cpui::Offscreen, client: &mut Client| {
        serve(&server, &mut run, 123, &mut last).unwrap();
        ctx.frame(target, client);
    };
    client.send(Action::Refresh).unwrap();
    reply(&mut ctx, &mut target, &mut client);
    click(&mut ctx, &mut target, &mut client, "Network settings");
    reply(&mut ctx, &mut target, &mut client);
    click(&mut ctx, &mut target, &mut client, "Direct");
    click(&mut ctx, &mut target, &mut client, "Check remote support");
    assert!(visible(&ctx, "Checking remote support"));
    assert!(!visible(&ctx, "Cancel check"));
    reply(&mut ctx, &mut target, &mut client);
    assert!(visible(
        &ctx,
        "Use Hosts for remote checks. No request was sent."
    ));
    click(&mut ctx, &mut target, &mut client, "HTTP proxy");
    assert!(visible(&ctx, "Proxy address"));
    click(&mut ctx, &mut target, &mut client, "Proxy address");
    let endpoint = "http://127.0.0.1:3128";
    ctx.input.text = endpoint.into();
    ctx.frame(&mut target, &mut client);
    ctx.frame(&mut target, &mut client);
    click(
        &mut ctx,
        &mut target,
        &mut client,
        "Use a Keychain proxy key",
    );
    click(
        &mut ctx,
        &mut target,
        &mut client,
        "Bypass proxy for api.anthropic.com",
    );
    assert!(visible(
        &ctx,
        "Use HTTPS, System CA and one attempt. Save the revision and set its proxy key."
    ));
    click(
        &mut ctx,
        &mut target,
        &mut client,
        "Use a Keychain proxy key",
    );
    for button in ["Attempts 1", "System CA", "Offline", "Direct", "HTTP proxy"] {
        click(&mut ctx, &mut target, &mut client, button);
    }
    assert!(visible(&ctx, endpoint));
    assert!(visible(&ctx, "Attempts 2"));
    assert!(visible(&ctx, "network-ca.pem"));
    click(&mut ctx, &mut target, &mut client, "Check remote support");
    reply(&mut ctx, &mut target, &mut client);
    assert!(visible(
        &ctx,
        "Remote loopback belongs to the remote host. No request was sent."
    ));
    click(&mut ctx, &mut target, &mut client, "network-ca.pem");
    click(&mut ctx, &mut target, &mut client, "Test on Mac");
    click(&mut ctx, &mut target, &mut client, "Cancel check");
    reply(&mut ctx, &mut target, &mut client);
    assert!(visible(&ctx, "Probe stopped. No profile changes."));
    assert!(visible(&ctx, endpoint));
    click(&mut ctx, &mut target, &mut client, "Discard edits");
    reply(&mut ctx, &mut target, &mut client);
    click(&mut ctx, &mut target, &mut client, "HTTP proxy");
    assert!(!visible(&ctx, endpoint));
    click(&mut ctx, &mut target, &mut client, "Proxy address");
    ctx.input.text = endpoint.into();
    ctx.frame(&mut target, &mut client);
    ctx.frame(&mut target, &mut client);
    click(
        &mut ctx,
        &mut target,
        &mut client,
        "Bypass proxy for api.anthropic.com",
    );
    click(&mut ctx, &mut target, &mut client, "Check remote support");
    reply(&mut ctx, &mut target, &mut client);
    assert!(visible(
        &ctx,
        "Use Hosts for remote checks. No request was sent."
    ));
    for button in ["Save revision", "Use for next sandbox"] {
        click(&mut ctx, &mut target, &mut client, button);
        reply(&mut ctx, &mut target, &mut client);
    }
    assert!(visible(&ctx, "Next check · Direct · Proxy bypass (r1)"));
    assert_eq!(run.book.profiles.len(), 1);
}

#[test]
fn egress_requires_an_explicit_compatible_revision() {
    use network::*;
    let mut legacy = serde_json::to_value(Profile {
        mode: Mode::Direct,
        ..Profile::default()
    })
    .unwrap();
    assert!(
        legacy.get("egress").is_none(),
        "preserve the existing journal format"
    );
    let direct: Profile = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(direct.egress, Egress::Offline);
    legacy["egress"] = "allow-all".into();
    assert!(serde_json::from_value::<Profile>(legacy).is_err());

    let enabled = Profile {
        egress: Egress::ModelsV1,
        ..direct
    };
    assert_eq!(enabled.validate(), Ok(()));
    for invalid in [
        Profile {
            mode: Mode::Offline,
            ..enabled.clone()
        },
        Profile {
            mode: Mode::HttpProxy,
            endpoint: "http://proxy.invalid:80".into(),
            ..enabled.clone()
        },
        Profile {
            ca: Trust::LocalPem,
            ..enabled.clone()
        },
        Profile {
            attempts: 2,
            ..enabled.clone()
        },
    ] {
        assert_eq!(invalid.validate(), Err(Problem::InvalidProfile));
    }
}

#[cfg(feature = "local-runtime")]
#[test]
fn egress_cannot_reuse_a_revision_or_a_restarted_instance() {
    use network::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    let revision = run
        .save_profile(
            0,
            Profile {
                mode: Mode::Direct,
                egress: Egress::ModelsV1,
                ..Profile::default()
            },
        )
        .unwrap();
    run.apply(Action::Create {
        id: 1,
        name: Workspace::Studio,
        template: Template::Dev,
        profile: revision,
    })
    .unwrap();
    run.apply(Action::Create {
        id: 1,
        name: Workspace::Studio,
        template: Template::Dev,
        profile: 0,
    })
    .unwrap_err();
    assert!(run.gateway_resource(1, revision).is_ok());
    assert!(run.gateway_resource(1, 0).is_err());
    assert!(run.gateway_resource(2, revision).is_err());
    run.engine.starts += 1;
    assert!(run.gateway_resource(1, revision).is_err());
    run.apply(Action::Refresh).unwrap();
    assert!(run.gateway_resource(1, revision).is_err());
    run.engine = Fake::default();
    run.apply(Action::Create {
        id: 2,
        name: Workspace::Scratch,
        template: Template::Dev,
        profile: 0,
    })
    .unwrap();
    assert!(run.gateway_resource(2, 0).is_err());
    assert!(run.gateway_resource(2, revision).is_err());
}

#[cfg(feature = "local-runtime")]
#[test]
fn gateway_gui_requires_a_new_revision_and_an_explicit_click() {
    use super::ui::{Client, serve};
    use crate::tests::{click, visible};
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("runtime"), Fake::default()).unwrap();
    let (server, view) = std::os::unix::net::UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    let mut client = Client::new(view).unwrap();
    client.grant = 123;
    let mut ctx = cpui::Context::new(crate::view::theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    let mut last = 0;
    client.send(Action::Refresh).unwrap();
    for (button, request) in [
        ("Network settings", true),
        ("Direct", true),
        ("Allow API status check", false),
        ("Save revision", false),
        ("Use for next sandbox", true),
        ("Review sandbox", true),
        ("Create sandbox", true),
        ("Check API status", true),
    ] {
        if request {
            serve(&server, &mut run, 123, &mut last).unwrap();
        }
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, button), "missing {button}");
        if button == "Create sandbox" {
            assert!(visible(&ctx, "Gateway v1 · API status only"));
        }
        if button == "Check API status" {
            assert!(visible(&ctx, "GET api.anthropic.com · No key"));
        }
        click(&mut ctx, &mut target, &mut client, button);
    }
    serve(&server, &mut run, 123, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(visible(
        &ctx,
        "Access blocked. Check the running sandbox and its original policy."
    ));
    assert_eq!(run.book.items[0].profile, 1);
    assert_eq!(run.engine.starts, 1);
}

#[cfg(feature = "local-runtime")]
#[test]
fn failed_isolation_check_blocks_even_offline_creation() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(
        &dir.path().join("state"),
        Fake {
            isolation_failed: true,
            ..Fake::default()
        },
    )
    .unwrap();
    let result = run.apply(Action::Create {
        id: 22,
        name: Workspace::Studio,
        template: Template::Dev,
        profile: 0,
    });
    assert_eq!(result, Err(Code::IsolationUnavailable));
    assert_eq!(run.book.get(22).unwrap().phase, Phase::Retained);
    assert_eq!((run.engine.stops, run.engine.removes), (1, 1));
    assert!(run.engine.volume);
}

#[cfg(feature = "local-runtime")]
#[test]
fn gateway_install_failure_retains_only_the_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(
        &dir.path().join("state"),
        Fake {
            gateway_down: true,
            ..Fake::default()
        },
    )
    .unwrap();
    let profile = run
        .save_profile(
            0,
            network::Profile {
                mode: network::Mode::Direct,
                egress: network::Egress::ModelsV1,
                ..network::Profile::default()
            },
        )
        .unwrap();
    let result = run.apply(Action::Create {
        id: 7,
        name: Workspace::Studio,
        template: Template::Dev,
        profile,
    });
    assert_eq!(result, Err(Code::GatewayUnavailable));
    assert_eq!(run.book.get(7).unwrap().phase, Phase::Retained);
    assert_eq!((run.engine.stops, run.engine.removes), (1, 1));
    assert!(run.engine.volume);
}

#[cfg(feature = "local-runtime")]
#[test]
#[ignore = "requires the selected local ARM64 Docker engine and development image"]
fn live_gateway_isolates_two_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Docker::selected().unwrap()).unwrap();
    let profile = run
        .save_profile(
            0,
            network::Profile {
                mode: network::Mode::Direct,
                egress: network::Egress::ModelsV1,
                ..network::Profile::default()
            },
        )
        .unwrap();

    let (server, view) = std::os::unix::net::UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    let mut client = ui::Client::new(view).unwrap();
    client.grant = random().unwrap();
    let mut last = 0;
    client.send(Action::Refresh).unwrap();
    ui::serve(&server, &mut run, client.grant, &mut last).unwrap();
    client.receive().unwrap();
    assert_eq!(client.state.error, None);
    let a = client.reviewed(
        &server,
        &mut run,
        &mut last,
        wizard::Intent::Create {
            name: Workspace::Studio,
            profile,
            template: Template::Dev,
            project: None,
        },
    );
    let b = client.reviewed(
        &server,
        &mut run,
        &mut last,
        wizard::Intent::Create {
            name: Workspace::Scratch,
            profile: 0,
            template: Template::Dev,
            project: None,
        },
    );
    eprintln!("disposable gateway ids {a:016x} {b:016x}");
    drop(run);
    let mut run = Runtime::open(&path, Docker::selected().unwrap()).unwrap();
    run.apply(Action::Refresh).unwrap();
    assert!(run.gateway_resource(a, profile).is_ok());
    assert_eq!(
        run.gateway(b, profile, &mut || true).unwrap_err(),
        network::Problem::PolicyDenied
    );
    assert_eq!(
        run.gateway(b, 0, &mut || true).unwrap_err(),
        network::Problem::PolicyDenied
    );
    let mut results = Vec::new();
    for id in [a, b] {
        let r = run.book.get(id).unwrap();
        let cid = r.container.as_deref().unwrap();
        results.push(run.engine.command(&[
            "exec",
            cid,
            "python3",
            "-I",
            "-B",
            "-c",
            include_str!("../../runtime/check_egress.py"),
        ]));
        run.apply(Action::Stop { id }).unwrap();
        run.apply(Action::Remove { id }).unwrap();
        let confirm = run.preview(id).unwrap();
        run.apply(Action::Purge { id, confirm }).unwrap();
    }
    for result in results {
        let events = result.unwrap();
        assert_eq!(events.lines().count(), 9, "{events}");
        assert!(events.lines().all(|line| line.starts_with("denied ")));
    }
}

#[cfg(feature = "local-runtime")]
#[test]
fn gateway_fetch_preview_is_bound_to_the_workspace() {
    use super::ui::{Client, serve};
    use crate::tests::{click, visible};
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("runtime"), Fake::default()).unwrap();
    let (server, view) = std::os::unix::net::UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    let mut client = Client::new(view).unwrap();
    client.grant = 12;
    let mut ctx = cpui::Context::new(crate::view::theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    let mut last = 0;
    client.send(Action::Refresh).unwrap();
    for (button, request) in [
        ("Network settings", true),
        ("Direct", true),
        ("HTTPS GET", false),
        ("npm registry", false),
        ("Save revision", false),
        ("Use for next sandbox", true),
        ("Review sandbox", true),
        ("Create sandbox", true),
        ("Review HTTPS access", true),
        ("Allow one GET", true),
    ] {
        if request {
            serve(&server, &mut run, 12, &mut last).unwrap();
        }
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, button), "missing {button}");
        if button == "Allow one GET" {
            assert!(visible(&ctx, "registry.npmjs.org:443"));
            assert!(visible(&ctx, "One request · 15 seconds · 1 MiB maximum"));
        }
        click(&mut ctx, &mut target, &mut client, button);
    }
    serve(&server, &mut run, 12, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(visible(
        &ctx,
        "Access blocked. Check the running sandbox and its original policy."
    ));
    assert_eq!(run.book.profile(1).unwrap().origin, "registry.npmjs.org");
    assert_eq!(run.engine.starts, 1);
}

#[cfg(feature = "local-runtime")]
#[test]
fn gateway_fetch_failed_install_and_invalid_edits_do_not_expand_access() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(
        &path,
        Fake {
            gateway_down: true,
            ..Fake::default()
        },
    )
    .unwrap();
    let mut rule = network::Profile {
        mode: network::Mode::Direct,
        egress: network::Egress::FetchV1,
        origin: "registry.npmjs.org".into(),
        ..network::Profile::default()
    };
    let profile = run.save_profile(0, rule.clone()).unwrap();
    let result = run.apply(Action::Create {
        id: 11,
        name: Workspace::Studio,
        template: Template::Dev,
        profile,
    });
    assert_eq!(result, Err(Code::GatewayUnavailable));
    assert_eq!(run.book.get(11).unwrap().phase, Phase::Retained);
    rule.origin = "*.org".into();
    assert!(run.save_profile(1, rule).is_err());
    drop(run);
    let restored = Runtime::open(&path, Fake::default()).unwrap();
    assert_eq!(restored.book.profiles.len(), 1);
    assert_eq!(
        restored.book.profile(profile).unwrap().origin,
        "registry.npmjs.org"
    );
    assert!(restored.gateway_resource(11, profile).is_err());
}

#[cfg(feature = "local-runtime")]
#[test]
fn gateway_fetch_requires_a_recent_matching_preview() {
    use network::{Egress, Mode, NetOp, Profile};
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let revision = run
        .save_profile(
            0,
            Profile {
                mode: Mode::Direct,
                egress: Egress::FetchV1,
                origin: "one.example.test".into(),
                ..Profile::default()
            },
        )
        .unwrap();
    run.apply(Action::Create {
        id: 73,
        name: Workspace::Studio,
        template: Template::Dev,
        profile: revision,
    })
    .unwrap();
    let (server, view) = std::os::unix::net::UnixDatagram::pair().unwrap();
    let mut client = ui::Client::new(view).unwrap();
    client.grant = 87;
    let mut last = 0;
    let mut call = |action| {
        client.send(action).unwrap();
        ui::serve(&server, &mut run, 87, &mut last).unwrap();
        client.receive().unwrap();
        client.state.error
    };
    let review = Action::Network {
        op: NetOp::Review { id: 73, revision },
    };
    let allow = Action::Network {
        op: NetOp::Gateway { id: 73, revision },
    };
    assert_eq!(call(Action::Refresh), None);
    assert_eq!(call(allow), Some(Code::Denied));
    assert_eq!(call(review), None);
    assert_eq!(call(Action::Refresh), None);
    assert_eq!(call(allow), Some(Code::Denied));
    assert_eq!(call(review), None);
    assert_eq!(
        call(Action::Network {
            op: NetOp::Gateway { id: 74, revision }
        }),
        Some(Code::Denied)
    );
    assert_eq!(call(allow), Some(Code::Denied));
    assert_eq!(call(review), None);
    assert_eq!(call(allow), None);
    assert_eq!(call(allow), Some(Code::Denied));
    assert_eq!(call(review), None);
    run.gateway_preview.as_mut().unwrap().3 -= std::time::Duration::from_secs(31);
    client.send(allow).unwrap();
    ui::serve(&server, &mut run, 87, &mut last).unwrap();
    client.receive().unwrap();
    assert_eq!(client.state.error, Some(Code::Denied));
}

#[cfg(feature = "local-runtime")]
#[test]
#[ignore = "requires the selected local ARM64 Docker engine and development image"]
fn live_gateway_grants_are_private_and_used_once() {
    use network::{Egress, Finding, Mode, Problem, Profile};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Docker::selected().unwrap()).unwrap();
    let (a, b) = (random().unwrap(), random().unwrap());
    eprintln!("disposable grant ids {a:016x} {b:016x}");
    for (expected, id, name, origin) in [
        (0, a, Workspace::Studio, "one.example.test"),
        (1, b, Workspace::Scratch, "two.example.test"),
    ] {
        let profile = run
            .save_profile(
                expected,
                Profile {
                    mode: Mode::Direct,
                    egress: Egress::FetchV1,
                    origin: origin.into(),
                    ..Profile::default()
                },
            )
            .unwrap();
        run.apply(Action::Create {
            id,
            name,
            template: Template::Dev,
            profile,
        })
        .unwrap();
    }
    const CLIENT: &str = r#"import socket,sys,time
s = socket.socket(socket.AF_UNIX)
s.settimeout(8)
for _ in range(100 if sys.argv[1] != 'closed' else 1):
    try:
        s.connect('\0fencel.https.v1')
        break
    except ConnectionRefusedError:
        time.sleep(.03)
else:
    print('closed')
    sys.exit()
s.sendall(sys.argv[1].encode())
s.shutdown(socket.SHUT_WR)
print(s.makefile('rb').read().decode())"#;
    let mut results = vec![];
    let fetch = |run: &Runtime<Docker>, id, rev, request: &str, fake: bool| {
        let r = run.book.get(id).unwrap();
        let cid = r.container.as_deref().unwrap();
        let engine = &run.engine;
        std::thread::scope(|s| {
            let client =
                s.spawn(|| engine.command(&["exec", cid, "python3", "-I", "-c", CLIENT, request]));
            let result = if fake {
                network::fixture_delivery(&mut engine.gateway(r).unwrap())
            } else {
                run.gateway(id, rev, &mut || false)
            };
            (result.map(|r| r.code), client.join().unwrap())
        })
    };
    let closed = |run: &Runtime<Docker>, id| {
        run.engine.command(&[
            "exec",
            run.book.get(id).unwrap().container.as_deref().unwrap(),
            "python3",
            "-I",
            "-c",
            CLIENT,
            "closed",
        ])
    };
    let request = "GET https://one.example.test:443/package";
    let before = closed(&run, a);
    results.push(fetch(&run, b, 2, request, false));
    let delivery = fetch(&run, a, 1, request, true);
    let after = closed(&run, a);
    drop(run);
    let mut run = Runtime::open(&path, Docker::selected().unwrap()).unwrap();
    run.apply(Action::Refresh).unwrap();
    let restarted = closed(&run, b);
    for id in [a, b] {
        run.apply(Action::Stop { id }).unwrap();
        run.apply(Action::Remove { id }).unwrap();
        let confirm = run.preview(id).unwrap();
        run.apply(Action::Purge { id, confirm }).unwrap();
        if id == a {
            results.push(fetch(&run, b, 2, request, false));
        }
    }
    for state in [before, after, restarted] {
        assert_eq!(state.unwrap(), "closed");
    }
    assert_eq!(
        delivery,
        (Ok(Finding::Reachable), Ok("200\nmock-package".into()))
    );
    for pair in results {
        assert_eq!(
            pair,
            (
                Ok(Finding::Failure(Problem::PolicyDenied)),
                Ok("000".into())
            )
        );
    }
}

#[cfg(feature = "local-runtime")]
#[test]
fn credential_view_never_accepts_plaintext_and_requires_review() {
    use crate::tests::{click, visible};
    use credentials::{Change, Impact, Op, Page, Purpose, SecretRef, Status};
    let (server, view) = std::os::unix::net::UnixDatagram::pair().unwrap();
    let mut client = ui::Client::new(view).unwrap();
    let mut ctx = cpui::Context::new(crate::view::theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(!visible(&ctx, "Credentials"));
    let temp = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&temp.path().join("runtime"), Fake::default()).unwrap();
    client.grant = 37;
    client.send(Action::Refresh).unwrap();
    ui::serve(&server, &mut run, 37, &mut 0).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(visible(&ctx, "Credentials"));
    let slot = SecretRef::new(Workspace::Studio, Purpose::Api);
    let mut invalid = serde_json::to_value(Action::Credential { slot, op: Op::Show }).unwrap();
    invalid["value"] = "synthetic-canary".into();
    assert!(serde_json::from_value::<Action>(invalid).is_err());
    let page = Page {
        slot,
        status: Status::Ready([1, 2, 3, 4]),
        affected: vec![Impact {
            id: 17,
            profile: 2,
            eligible: true,
        }],
        confirm: None,
        completed: None,
    };
    client.state.credential = Some(Ok(page));
    ctx.frame(&mut target, &mut client);
    assert!(visible(&ctx, "Review revocation"));
    assert!(visible(&ctx, "Review delivery"));
    assert!(!visible(&ctx, "Confirm revocation"));
    let page = client
        .state
        .credential
        .as_mut()
        .unwrap()
        .as_mut()
        .ok()
        .unwrap();
    page.confirm = Some((89, Change::Revoke));
    ctx.frame(&mut target, &mut client);
    assert!(visible(&ctx, "Confirm revocation"));
    assert!(visible(&ctx, "Studio · 0000000000000011 · Profile r2"));
    click(&mut ctx, &mut target, &mut client, "Confirm revocation");
    let mut buf = [0; 4096];
    server
        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    let n = server.recv(&mut buf).unwrap();
    let frame: serde_json::Value = serde_json::from_slice(&buf[..n]).unwrap();
    assert_eq!(frame["action"]["op"]["token"], 89);
    assert!(frame.get("draft").is_none());
}

#[test]
fn ssh_recovery_queries_before_any_explicit_retry() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("remote"), Fake::default()).unwrap();
    let id = 1;
    run.apply(Action::Create {
        id,
        profile: 0,
        name: Workspace::Studio,
        template: Template::Dev,
    })
    .unwrap();
    run.record(id, Phase::Stopping).unwrap();
    run.engine.probe_lost = true;
    assert_eq!(run.reconcile_intent(id, true), Err(Code::Unavailable));
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Stopping);
    run.engine.probe_lost = false;
    run.reconcile_intent(id, true).unwrap();
    assert_eq!(run.engine.stops, 0);
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Running);
    run.record(id, Phase::Stopping).unwrap();
    run.engine.stops = 1;
    run.reconcile_intent(id, true).unwrap();
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Stopped);
    run.record(id, Phase::Deleting).unwrap();
    run.reconcile_intent(id, true).unwrap();
    assert_eq!(run.engine.removes, 0);
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Stopped);
    run.record(id, Phase::Deleting).unwrap();
    run.engine.exists = false;
    run.reconcile_intent(id, true).unwrap();
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Retained);
    assert_eq!(run.engine.starts, 1);
    assert_eq!(run.engine.stops, 1);
    assert_eq!(run.engine.removes, 0);
}

#[cfg(feature = "local-runtime")]
#[test]
fn cleanup_is_read_only_until_confirmed_and_revalidates_every_candidate() {
    use resources::{Op, Page};
    for race in [
        "restart",
        "ownership",
        "offline",
        "replay",
        "expired",
        "lost",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private");
        let mut run = Runtime::open(&path, Fake::default()).unwrap();
        let id = 42;
        run.apply(Action::Create {
            id,
            profile: 0,
            name: Workspace::Studio,
            template: Template::Dev,
        })
        .unwrap();
        let plan = Op::Review { only: None };
        assert!(
            matches!(run.resources(plan),Ok(Page::Preview{ref entries,..}) if entries.is_empty())
        );
        run.apply(Action::Stop { id }).unwrap();
        let before = std::fs::read(path.join(FILE)).unwrap();
        let Page::Preview { entries, token, .. } = run.resources(plan).unwrap() else {
            panic!()
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(std::fs::read(path.join(FILE)).unwrap(), before);
        assert_eq!(run.engine.removes, 0);
        let confirm = Op::Confirm { token };
        match race {
            "restart" => run.engine.stops = 0,
            "ownership" => run.engine.foreign = true,
            "offline" => run.engine.offline = true,
            "expired" => run.cleanup.as_mut().unwrap().issued -= std::time::Duration::from_secs(61),
            "replay" => {
                assert!(matches!(
                    run.resources(confirm),
                    Ok(Page::Finished {
                        removed: 1,
                        failed: 0
                    })
                ));
                assert_eq!(run.book.get(id).unwrap().phase, Phase::Retained);
                assert_eq!(run.engine.removes, 1);
            }
            _ => run.engine.probe_lost = true,
        }
        assert!(!matches!(
            run.resources(confirm),
            Ok(Page::Finished { removed: 1, .. })
        ));
        assert!(run.resources(confirm).is_err());
        if race != "replay" {
            assert_eq!(run.engine.removes, 0)
        }
        assert!(run.engine.volume);
    }
}

#[cfg(feature = "local-runtime")]
#[test]
fn failed_creation_without_a_volume_can_be_retired_without_deleting_anything() {
    use resources::{Op, Page};
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(
        &dir.path().join("state"),
        Fake {
            probe_lost: true,
            ..Default::default()
        },
    )
    .unwrap();
    let id = 47;
    assert!(
        run.apply(Action::Create {
            id,
            name: Workspace::Studio,
            profile: 0,
            template: Template::Dev
        })
        .is_err()
    );
    run.engine.probe_lost = false;
    run.apply(Action::Refresh).unwrap();
    let Page::Preview { token, entries, .. } =
        run.resources(Op::Review { only: Some(id) }).unwrap()
    else {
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
    assert_eq!(run.engine.removes, 0);
    assert!(!run.engine.volume);
    assert!(!run.book.get(id).unwrap().active());
}

#[cfg(feature = "local-runtime")]
#[test]
fn doctor_traces_typed_results_without_touching_session_input() {
    use std::os::unix::net::UnixDatagram;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    let (server, view) = UnixDatagram::pair().unwrap();
    let mut client = ui::Client::new(view).unwrap();
    client.grant = 123;
    let mut last = 0;
    client.send(Action::Refresh).unwrap();
    ui::serve(&server, &mut run, 123, &mut last).unwrap();
    client.receive().unwrap();
    let id = client.reviewed(
        &server,
        &mut run,
        &mut last,
        wizard::Intent::Create {
            name: Workspace::Studio,
            template: Template::Dev,
            profile: 0,
            project: None,
        },
    );
    client
        .send(Action::Execution {
            id,
            op: execution::Op::Read {
                session: 44,
                out: 0,
                err: 0,
            },
        })
        .unwrap();
    ui::serve(&server, &mut run, 123, &mut last).unwrap();
    client.receive().unwrap();
    let bytes = std::fs::read(path.join("events-v1.json")).expect("diagnostic event history");
    let events: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(events[0]["event"], "create");
    assert_eq!(events[0]["outcome"], "pass");
    assert_eq!(events[1]["sandbox_id"], id);
    assert_eq!(events[1]["session_id"], 44);
    assert_eq!(events[1]["outcome"], "fail");
    assert!(events[1]["duration"].is_number());
    std::fs::write(path.join("events-v1.json"), b"SYNTHETIC-CANARY").unwrap();
    client.reviewed(&server, &mut run, &mut last, wizard::Intent::Stop { id });
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Stopped);
}
#[cfg(feature = "local-runtime")]
#[test]
fn doctor_available_on_first_run() {
    use std::os::unix::net::UnixDatagram;
    let (_server, view) = UnixDatagram::pair().unwrap();
    let mut client = ui::Client::new(view).unwrap();
    let mut ctx = cpui::Context::new(crate::view::theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(crate::tests::visible(&ctx, "Diagnostics"));
}

#[cfg(feature = "local-runtime")]
#[test]
fn doctor_gui_reviews_a_fixed_report_before_local_export() {
    use crate::tests::{click, visible};
    use std::os::unix::net::UnixDatagram;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    let (server, view) = UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    let mut client = ui::Client::new(view).unwrap();
    client.grant = 123;
    let mut ctx = cpui::Context::new(crate::view::theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    let mut last = 0;
    client.send(Action::Refresh).unwrap();
    for label in ["Diagnostics", "Preview report", "Save locally"] {
        ui::serve(&server, &mut run, 123, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, label), "{label} not reachable");
        assert!(!path.join("diagnostics-v1.json").exists());
        click(&mut ctx, &mut target, &mut client, label);
    }
    ui::serve(&server, &mut run, 123, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(path.join("diagnostics-v1.json").exists());
    assert!(visible(&ctx, "Report saved"));
    assert!(!path.join("events-v1.json").exists());
    assert_eq!(run.book.seq, 0);
}

fn recovery_runtime(path: &Path) -> Runtime<Fake> {
    let mut run = Runtime::open(path, Fake::default()).unwrap();
    run.apply(Action::Create {
        id: 42,
        name: Workspace::Studio,
        profile: 0,
        template: Template::Dev,
    })
    .unwrap();
    run
}

#[test]
fn recovery_stop_checks_the_current_incarnation_and_result() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = recovery_runtime(&dir.path().join("state"));
    let stop = Action::Stop { id: 42 };
    run.apply(stop).unwrap();
    run.engine.stops = 0;
    run.engine.starts += 1;
    assert_eq!(run.apply(stop), Err(Code::Conflict));
    assert_eq!(run.engine.stops, 0);
    assert_eq!(run.book.get(42).unwrap().phase, Phase::Restarted);
    run.engine.starts += 1;
    assert_eq!(run.apply(stop), Err(Code::Conflict));
    assert_eq!(run.engine.stops, 0);
    run.engine.ignore_stop = true;
    assert_eq!(run.apply(stop), Err(Code::Unavailable));
    assert_eq!(run.book.get(42).unwrap().phase, Phase::Running);
    run.engine.ignore_stop = false;
    run.engine.oom = true;
    assert_eq!(run.apply(stop), Err(Code::Conflict));
    assert_eq!(run.book.get(42).unwrap().phase, Phase::Oom);
    assert_eq!(run.engine.stops, 0);
}

#[test]
fn recovery_finds_a_late_create_on_a_local_volume_without_deleting_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = recovery_runtime(&path);
    let r = run.book.current(42).unwrap();
    r.container = None;
    r.started = None;
    run.record(42, Phase::Allocated).unwrap();
    drop(run);
    let mut run = Runtime::open(
        &path,
        Fake {
            volume: true,
            ..Fake::default()
        },
    )
    .unwrap();
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(42).unwrap().phase, Phase::Retained);
    run.engine.exists = true;
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(42).unwrap().phase, Phase::CleanupRequired);
    assert_eq!(run.engine.removes, 0);
    assert_eq!(run.preview(42), Err(Code::Denied));
    assert!(run.engine.volume);
}

#[test]
fn recovery_inspection_never_tears_down_a_different_unhealthy_task() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = recovery_runtime(&dir.path().join("state"));
    run.engine.unhealthy = true;
    run.engine.starts += 1;
    assert_eq!(run.reconcile_intent(42, true), Err(Code::Conflict));
    assert_eq!((run.engine.stops, run.engine.removes), (0, 0));
}

#[test]
fn recovery_restores_only_metadata_and_rechecks_the_actual_task() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = recovery_runtime(&path);
    let backup = std::fs::read(path.join(FILE)).unwrap();
    run.apply(Action::Stop { id: 42 }).unwrap();
    let engine = std::mem::take(&mut run.engine);
    drop(run);
    let mut newer: serde_json::Value = serde_json::from_slice(&backup).unwrap();
    newer["version"] = (VERSION + 1).into();
    std::fs::write(path.join(FILE), newer.to_string()).unwrap();
    assert!(matches!(
        Runtime::open(&path, Fake::default()),
        Err(Code::Incompatible)
    ));
    assert_eq!(
        std::fs::read_to_string(path.join(FILE)).unwrap(),
        newer.to_string()
    );
    std::fs::write(path.join(FILE), backup).unwrap();
    let mut run = Runtime::open(&path, engine).unwrap();
    run.apply(Action::Refresh).unwrap();
    assert_eq!(run.book.get(42).unwrap().phase, Phase::Stopped);
    assert!(run.engine.volume);
    assert_eq!(
        (run.engine.starts, run.engine.stops, run.engine.removes),
        (1, 1, 0)
    );
}

#[cfg(feature = "local-runtime")]
#[test]
fn recovery_script_observes_without_resuming_or_exposing_private_state() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = recovery_runtime(&dir.path().join("state"));
    run.record(42, Phase::Stopping).unwrap();
    let before = run.book.seq;
    let value = run.inspect_json().unwrap();
    assert_eq!(value["schema"], 1);
    assert_eq!(value["items"][0]["recorded"], "stopping");
    assert_eq!(value["items"][0]["observed"], "running");
    assert_eq!(value["items"][0]["operationId"], before);
    assert_eq!(value["items"][0]["id"], "000000000000002a");
    assert!(
        !value
            .to_string()
            .contains(&run.book.get(42).unwrap().nonce.to_string())
    );
    assert!(!value.to_string().contains("test"));
    run.engine.offline = true;
    assert_eq!(run.inspect_json(), Err(Code::Unavailable));
    run.engine.offline = false;
    run.engine.epoch += 1;
    let replaced = run.inspect_json().unwrap();
    assert_ne!(value["endpointEpoch"], replaced["endpointEpoch"]);
    assert!(run.endpoint_changed());
    assert_eq!(replaced["items"][0]["observed"], "running");
    run.engine.starts += 1;
    assert_eq!(
        run.inspect_json().unwrap()["items"][0]["observed"],
        "restarted"
    );
    run.engine.oom = true;
    assert_eq!(run.inspect_json().unwrap()["items"][0]["observed"], "oom");
    run.engine.exists = false;
    assert_eq!(
        run.inspect_json().unwrap()["items"][0]["observed"],
        "missing"
    );
    run.engine.foreign = true;
    assert_eq!(run.inspect_json(), Err(Code::Denied));
    assert_eq!(run.book.seq, before);
    assert_eq!(run.engine.stops, 0);
}

#[cfg(feature = "local-runtime")]
#[test]
fn recovery_details_must_not_display_a_previous_observation_as_live() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = recovery_runtime(&dir.path().join("state"));
    run.apply(Action::Stop { id: 42 }).unwrap();
    run.engine.exists = false;
    assert!(matches!(
        run.resources(resources::Op::Inspect { id: 42 }),
        Err(Code::SnapshotRequired)
    ));
}

#[test]
fn recovery_late_compute_cannot_take_the_name_back_from_its_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = recovery_runtime(&dir.path().join("state"));
    let mut late = run.book.get(42).unwrap().clone();
    late.id = 43;
    late.container = None;
    late.started = None;
    late.phase = Phase::Retained;
    run.book.items.push(late);
    run.engine.starts = 0;
    run.reconcile_intent(43, false).unwrap();
    assert_eq!(run.book.get(43).unwrap().phase, Phase::CleanupRequired);
    run.record(43, Phase::Deleting).unwrap();
    assert_eq!(run.book.get(42).unwrap().phase, Phase::Running);
    assert!(!run.stalled);
}

#[cfg(feature = "local-runtime")]
#[test]
fn recovery_late_exit_agrees_across_refresh_inspection_and_resource_details() {
    for (oom, failed_exit) in [(false, false), (false, true), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let mut run = recovery_runtime(&dir.path().join("state"));
        let r = run.book.current(42).unwrap();
        r.container = None;
        r.started = None;
        run.record(42, Phase::Retained).unwrap();
        run.engine.oom = oom;
        run.engine.failed_exit = failed_exit;
        run.engine.stops = 1;
        for _ in 0..2 {
            run.apply(Action::Refresh).unwrap();
            assert_eq!(run.book.get(42).unwrap().phase, Phase::CleanupRequired);
            assert_eq!(
                run.inspect_json().unwrap()["items"][0]["observed"],
                "cleanupRequired"
            );
            assert!(matches!(
                run.resources(resources::Op::Inspect { id: 42 }),
                Ok(resources::Page::Details {
                    phase: Phase::CleanupRequired,
                    sample: None,
                    ..
                })
            ));
        }
        assert_eq!(run.engine.removes, 0);
        assert!(run.engine.volume);
        run.engine.oom = false;
        run.engine.stops = 0;
        assert_eq!(run.apply(Action::Refresh), Err(Code::Conflict));
        assert_eq!(run.inspect_json(), Err(Code::Conflict));
    }
}

#[cfg(feature = "local-runtime")]
#[test]
fn network_https_proxy_revisions_require_fresh_explicit_key_access() {
    use network::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    let mut profile = Profile {
        mode: Mode::HttpProxy,
        endpoint: "https://proxy.example.test:8443".into(),
        secret: Some(SecretRef::Proxy),
        ..Profile::default()
    };
    assert_eq!(profile.check(Site::Mac), Ok(()));
    assert_eq!(profile.route(), Route::Proxy);
    assert_eq!(profile.check(Site::Remote), Err(Problem::UnsupportedTarget));
    assert_eq!(run.save_profile(0, profile.clone()), Ok(1));
    // Passive checks and unattended diagnostics cannot use the SecretRef.
    assert!(matches!(
        run.probe(&profile, Site::Mac, &mut || panic!()),
        Err(Problem::MissingCredential)
    ));
    for other in [
        Profile {
            bypass: true,
            ..profile.clone()
        },
        Profile {
            ca: Trust::LocalPem,
            ..profile.clone()
        },
        Profile {
            attempts: 2,
            ..profile.clone()
        },
        Profile {
            egress: Egress::MessagesV1,
            ..profile.clone()
        },
        Profile {
            endpoint: "http://proxy.example.test:8443".into(),
            ..profile.clone()
        },
        Profile {
            endpoint: "https://private-marker@proxy.example.test:8443".into(),
            ..profile.clone()
        },
    ] {
        assert!(other.check(Site::Mac).is_err());
        assert!(run.save_profile(1, other).is_err());
    }
    profile.budget = Budget::Quick;
    assert_eq!(run.save_profile(1, profile.clone()), Ok(2));
    assert_eq!(run.book.profile(1).unwrap().budget, Budget::Normal);
    run.apply(Action::Create {
        id: 8,
        name: Workspace::Studio,
        template: Template::Dev,
        profile: 1,
    })
    .unwrap();
    assert_eq!(run.book.get(8).unwrap().network, NetworkProfile::Offline);
    let sample = run.inspect_json().unwrap();
    let details = &sample["items"][0]["network"];
    assert_eq!(details["route"], "Proxy");
    assert_eq!(details["guest"], "offline");
    assert_eq!(details["dns"], "MacThenProxy");
    assert_eq!(details["environment"], "ignored");
    assert_eq!(details["proxyAuthentication"], "Keychain");
    assert_eq!(details["modelAuthentication"], "unchecked");
    assert_eq!(details["totalSeconds"], 15);
    let public = sample.to_string();
    assert!(!public.contains("private-marker") && !public.contains("proxy.example"));
    let journal = std::fs::read_to_string(path.join(FILE)).unwrap();
    assert!(!journal.contains("private-marker"));
    drop(run);
    assert_eq!(
        Runtime::open(&path, Fake::default())
            .unwrap()
            .book
            .profile(2),
        Ok(profile)
    );
}

#[cfg(feature = "local-runtime")]
#[test]
fn network_https_proxy_gui_requires_a_saved_revision_and_handles_locked_keys() {
    use super::ui::{Client, serve};
    use crate::tests::{click, visible};
    use std::os::unix::net::UnixDatagram;
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let (server, view) = UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(std::time::Duration::from_millis(500)))
        .unwrap();
    let mut client = Client::new(view).unwrap();
    let mut ctx = cpui::Context::new(crate::view::theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    let mut last = 0;
    let mut pump = |ctx: &mut cpui::Context, target: &mut cpui::Offscreen, client: &mut Client| {
        serve(&server, &mut run, 0, &mut last).unwrap();
        ctx.frame(target, client);
    };
    client.send(Action::Refresh).unwrap();
    pump(&mut ctx, &mut target, &mut client);
    click(&mut ctx, &mut target, &mut client, "Network settings");
    pump(&mut ctx, &mut target, &mut client);
    click(&mut ctx, &mut target, &mut client, "HTTP proxy");
    click(&mut ctx, &mut target, &mut client, "Proxy address");
    ctx.input.text = "https://proxy.example.test:443".into();
    ctx.frame(&mut target, &mut client);
    ctx.frame(&mut target, &mut client);
    click(
        &mut ctx,
        &mut target,
        &mut client,
        "Use a Keychain proxy key",
    );
    assert!(!visible(&ctx, "Set proxy key"));
    click(&mut ctx, &mut target, &mut client, "Save revision");
    pump(&mut ctx, &mut target, &mut client);
    for button in ["Set proxy key", "Test with key", "Remove proxy key"] {
        assert!(visible(&ctx, button), "{button}");
        click(&mut ctx, &mut target, &mut client, button);
        pump(&mut ctx, &mut target, &mut client);
        assert!(visible(
            &ctx,
            "Unlock the Mac Keychain and retry in the same revision."
        ));
    }
    click(&mut ctx, &mut target, &mut client, "Attempts 1");
    assert!(!visible(&ctx, "Set proxy key"));
    assert!(!visible(&ctx, "Test with key"));
    assert!(!visible(&ctx, "Remove proxy key"));
    assert_eq!(run.book.profiles.len(), 1);
}
