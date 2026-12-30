use super::*;

fn draft() -> Draft {
    Draft {
        alias: "Lab".into(),
        host: "build.example.org".into(),
        user: "alice".into(),
        port: 22,
        ..Default::default()
    }
}

#[test]
fn reject_untrusted_arguments_and_inherited_routes() {
    draft().validate().unwrap();
    for host in [
        "-oProxyCommand=x",
        "alice@server",
        "host;echo",
        "host\nfoo",
        "$(date)",
        "127.1",
        "a/b",
    ] {
        assert_eq!(
            Draft {
                host: host.into(),
                ..draft()
            }
            .validate(),
            Err(Fault::Invalid)
        );
    }
    for endpoint in [
        "http://localhost:8080",
        "http://127.0.0.1:443",
        "http://u:p@host:3128",
        "https://proxy.example.test:443",
        "http://[::1]:8080",
    ] {
        assert!(
            Draft {
                proxy: endpoint.into(),
                ..draft()
            }
            .validate()
            .is_err()
        );
    }
    assert!(
        Draft {
            user: "-root".into(),
            ..draft()
        }
        .validate()
        .is_err()
    );
    assert!(
        Draft {
            alias: "Local".into(),
            ..draft()
        }
        .validate()
        .is_err()
    );
}

#[test]
fn strict_identity_and_redacted_diagnostics() {
    for (message, status) in [
        ("Host key verification failed.", Fault::Changed),
        (
            "alice@host: Permission denied (publickey).",
            Fault::Permission,
        ),
        ("Connection timed out", Fault::Timeout),
        (
            "ssh: connect to host secret.example port 22: Connection refused",
            Fault::Offline,
        ),
    ] {
        let failure = ssh::classify(message);
        assert_eq!(failure, status);
        let public = serde_json::to_string(&failure).unwrap();
        for forbidden in ["alice", "secret.example", "port", "22"] {
            assert!(!public.contains(forbidden))
        }
    }
    let cmd = ssh::client(&draft(), "/tmp/test-hosts");
    let args = cmd
        .get_args()
        .map(|s| s.to_str().unwrap())
        .collect::<Vec<_>>();
    for option in [
        "StrictHostKeyChecking=yes",
        "ForwardAgent=no",
        "BatchMode=yes",
        "UpdateHostKeys=no",
        "IdentitiesOnly=no",
        "IdentityFile=none",
        "ControlMaster=no",
        "GlobalKnownHostsFile=/dev/null",
    ] {
        assert!(args.contains(&option), "{option}");
    }
}

#[test]
fn incompatible_servers_cannot_be_selected() {
    for value in [
        "",
        "linux/amd64/1.47",
        "linux/arm64/1.22",
        "windows/arm64/1.47",
        "linux/arm64/2.0",
    ] {
        assert_eq!(ssh::compatible(value), Err(Fault::Incompatible));
    }
    assert!(ssh::compatible("linux/arm64/1.47").is_ok());
}

#[test]
fn context_scope_rejects_local_secrets_and_paid_services() {
    assert!(permitted(Action::Refresh));
    assert!(!permitted(Action::Create {
        id: 8,
        profile: 1,
        template: Template::Dev,
        name: Workspace::Studio
    }));
    assert!(!permitted(Action::Execution {
        id: 8,
        op: execution::Op::StartCode { session: 1 }
    }));
    assert!(!permitted(Action::Network {
        op: network::NetOp::Load { revision: 0 }
    }));
}

#[test]
fn unreviewed_or_expired_hosts_are_never_trusted() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(&root.path().join("private")).unwrap();
    let mut hosts = Manager::default();
    assert_eq!(
        hosts.handle(&store, Op::Confirm { token: 3 }, None).fault,
        Some(Fault::Conflict)
    );
    assert!(catalog(&store).unwrap().is_empty());
    hosts.review = Some(Review {
        before: vec![],
        token: 3,
        at: 0,
        change: Change::Save(Target {
            id: 12,
            draft: draft(),
            key: String::new(),
            removed: false,
        }),
    });
    assert_eq!(
        hosts.handle(&store, Op::Confirm { token: 3 }, None).fault,
        Some(Fault::Conflict)
    );
    assert!(catalog(&store).unwrap().is_empty());
}

fn start(run: &mut Runtime<Docker>, cwd: &str, script: &str, session: u64) {
    use execution::{Payload, Spec};
    let spec = Spec {
        argv: vec![
            "python3".into(),
            "-I".into(),
            "-c".into(),
            script.into(),
            "x y;$(touch injected)".into(),
        ],
        cwd: cwd.into(),
        stdin: String::new(),
        pty: false,
        rows: 24,
        cols: 80,
        timeout: 30,
    };
    run.execute(
        71,
        execution::Op::Start { session },
        Some(Payload::Start(spec)),
    )
    .unwrap();
}

fn verify(run: &mut Runtime<Docker>, session: u64) {
    for _ in 0..10 {
        let execution::Page::Session { frame, .. } = run
            .execute(
                71,
                execution::Op::Read {
                    session,
                    out: 0,
                    err: 0,
                },
                None,
            )
            .unwrap()
        else {
            panic!()
        };
        if frame.result.state == execution::State::Running {
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        }
        assert_eq!(frame.result.code, Some(0));
        return;
    }
    panic!("session did not finish")
}

// Only a disposable loopback SSH endpoint. Pin comes from its console, never
// from the network scan. The optional proxy fixture must reply 407 locally.
#[test]
#[ignore = "requires an isolated SSH agent and a disposable Linux ARM64 target"]
fn live_ssh() {
    use std::{env, fs};
    use transfer::{Files, Grant};
    let base = tempfile::tempdir().unwrap();
    let root = base.path().canonicalize().unwrap();
    let store = Store::open(&root.join("local")).unwrap();
    let mut hosts = Manager::default();
    let d = Draft {
        host: "127.0.0.1".into(),
        port: env::var("FENCEL_TEST_PORT").unwrap().parse().unwrap(),
        user: env::var("FENCEL_TEST_USER").unwrap(),
        proxy: env::var("FENCEL_TEST_PROXY").unwrap_or_default(),
        ..draft()
    };
    let preview = hosts.handle(&store, Op::Review { id: 0 }, Some(d.clone()));
    assert_eq!(preview.fault, None);
    assert_eq!(preview.pin, env::var("FENCEL_TEST_PIN").unwrap());
    ui::exercise_hosts(d.clone(), &preview.pin);
    assert!(matches!(
        ssh::Link::connect(1, &d, "wrong", &mut || false),
        Err(Fault::Changed)
    ));
    let host = preview.selected;
    let call = |h: &mut Manager, op| {
        let p = h.handle(&store, op, None);
        assert_eq!(p.fault, None, "{op:?}");
        p
    };
    call(
        &mut hosts,
        Op::Confirm {
            token: preview.token.unwrap(),
        },
    );
    let selection = Op::Use { id: host };
    let verified = call(&mut hosts, Op::Test { id: host });
    assert!(verified.version.is_some() && verified.verified_limits);
    assert_eq!(hosts.id(), 0);
    call(&mut hosts, selection);
    if !d.proxy.is_empty() {
        assert_eq!(
            call(&mut hosts, Op::Probe { id: host }).probe.unwrap().code,
            network::Finding::Failure(network::Problem::ProxyAuthRequired)
        );
    }
    let id = 71;
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    let path = "folder ;$(touch injected)";
    fs::create_dir(source.join(path)).unwrap();
    fs::write(source.join(path).join("a b.txt"), "original").unwrap();
    let c = hosts.active.as_mut().unwrap();
    let create = Action::Create {
        id,
        profile: 0,
        name: Workspace::Studio,
        template: Template::Dev,
    };
    c.run.apply(create).unwrap();
    let cid = c.run.book.get(id).unwrap().container.clone();
    let initial = c.run.engine.measure(c.run.book.get(id).unwrap()).unwrap();
    assert_eq!(
        (initial.cpu_milli, initial.memory, initial.pids),
        (1000, 512 << 20, 64)
    );
    start(
        &mut c.run,
        "/workspace",
        "open('prior','x').write('keep')",
        1,
    );
    verify(&mut c.run, 1);
    let mut pulse = |_| Ok(());
    let import = Files::Import { id, hidden: false };
    let token = c
        .run
        .files(import, &mut pulse, |_| Grant::open(source.clone()))
        .unwrap()
        .token;
    let commit = |token| Files::Commit {
        token,
        save_copy: false,
    };
    // Interrupt before the final publish acknowledgement, preserving prior work.
    let result = c.run.files(
        commit(token),
        &mut |_| {
            c.link.interrupt();
            Ok(())
        },
        |_| unreachable!(),
    );
    assert!(result.is_err());
    assert!(hosts.stale());
    call(&mut hosts, selection);
    let run = &mut hosts.active.as_mut().unwrap().run;
    run.apply(create).unwrap();
    assert_eq!(cid, run.book.get(id).unwrap().container);
    let token = run
        .files(import, &mut pulse, |_| Grant::open(source.clone()))
        .unwrap()
        .token;
    run.files(commit(token), &mut pulse, |_| unreachable!())
        .unwrap();
    start(
        run,
        &format!("/workspace/project/{path}"),
        "import sys,time;time.sleep(1);assert sys.argv[1]=='x y;$(touch injected)';open('result','x').write(open('a b.txt').read())",
        2,
    );
    // Simulate losing the response, switching and restarting the controller.
    call(&mut hosts, Op::Local);
    drop(hosts);
    let mut hosts = Manager::default();
    call(&mut hosts, selection);
    let run = &mut hosts.active.as_mut().unwrap().run;
    assert!(
        matches!(run.execute(id,execution::Op::List,None),Ok(execution::Page::List(_,v)) if v.len()==2)
    );
    verify(run, 2);
    let attached = run.engine.measure(run.book.get(id).unwrap()).unwrap();
    assert!(attached.ttl > 0 && attached.ttl < initial.ttl);
    run.apply(Action::Stop { id }).unwrap();
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Stopped);
    let resources::Page::Preview { token, entries, .. } = run
        .resources(resources::Op::Review { only: Some(id) })
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(entries.len(), 1);
    assert!(matches!(
        run.resources(resources::Op::Confirm { token }),
        Ok(resources::Page::Finished {
            removed: 1,
            failed: 0
        })
    ));
    let page = call(&mut hosts, Op::Remove { id: host });
    assert_eq!(page.resources, vec![(id, Phase::Retained)]);
    call(
        &mut hosts,
        Op::Confirm {
            token: page.token.unwrap(),
        },
    );
    assert_eq!(hosts.id(), 0);
    assert_eq!(
        hosts.handle(&store, selection, None).fault,
        Some(Fault::Conflict)
    );
    call(&mut hosts, Op::Restore { id: host });
    call(&mut hosts, selection);
    let run = &mut hosts.active.as_mut().unwrap().run;
    let token = run
        .files(
            Files::Browse { id, hidden: false },
            &mut pulse,
            |_| unreachable!(),
        )
        .unwrap()
        .token;
    run.files(Files::Destination { token }, &mut pulse, |_| {
        Grant::open(root.clone())
    })
    .unwrap();
    let export = run
        .files(commit(token), &mut pulse, |_| unreachable!())
        .unwrap();
    let output = root.join(export.target);
    assert_eq!(fs::read_to_string(output.join("prior")).unwrap(), "keep");
    let sub = output.join("project").join(path);
    assert!(!sub.join("injected").exists());
    assert_eq!(fs::read_to_string(sub.join("result")).unwrap(), "original");
    let confirm = run.preview(id).unwrap();
    run.apply(Action::Purge { id, confirm }).unwrap();
    assert_eq!(run.book.get(id).unwrap().phase, Phase::Purged);
}

#[test]
fn network_remote_userinfo_is_rejected_before_private_serialization() {
    for text in [
        "http://name:private-marker@proxy.test:8080",
        "http://proxy.test:8080\r\nAuthorization: private-marker",
    ] {
        let d = Draft {
            proxy: text.into(),
            ..draft()
        };
        assert_eq!(d.validate(), Err(Fault::Invalid));
        assert!(serde_json::to_string(&d).is_err());
    }
}

#[test]
fn a_host_removal_never_commits_over_a_concurrent_edit() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state")).unwrap();
    let mut bytes = b"\0\0\0\x0bssh-ed25519\0\0\0\x20".to_vec();
    bytes.extend([7; 32]);
    let mut targets = [Target {
        id: 17,
        draft: draft(),
        key: STANDARD.encode(bytes),
        removed: false,
    }];
    store.write_json(HOSTS, &targets, 16384).unwrap();
    let mut manager = Manager::default();
    let review = manager.handle(&store, Op::Remove { id: 17 }, None);
    let op = Op::Confirm {
        token: review.token.unwrap(),
    };
    targets[0].draft.alias = "Updated".into();
    store.write_json(HOSTS, &targets, 16384).unwrap();
    assert_eq!(
        manager.handle(&store, op, None).fault,
        Some(Fault::Conflict)
    );
    let saved = catalog(&store).unwrap();
    assert!(!saved[0].removed);
    assert_eq!(saved[0].draft.alias, "Updated");
    assert_eq!(
        manager.handle(&store, op, None).fault,
        Some(Fault::Conflict)
    );
}

#[test]
fn cancelled_host_checks_stop_before_querying_the_engine_or_opening_state() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("fixture.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let path = socket.to_str().unwrap();
    let mut seen = 0;
    let mut cancel = || {
        seen += 1;
        true
    };
    assert!(matches!(
        Docker::connect_with("/usr/bin/true", path, &mut cancel),
        Err(Code::Unavailable)
    ));
    let engine = Docker::configured("/usr/bin/true", path).unwrap();
    let root = temp.path().join("state");
    assert!(matches!(
        Runtime::open_with(&root, engine, &mut cancel),
        Err(Code::Unavailable)
    ));
    assert_eq!(seen, 2);
    assert!(!root.join(FILE).exists());
}
