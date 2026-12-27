use super::*;

fn sample() -> Spec {
    Spec {
        argv: vec!["cat".into()],
        cwd: "/workspace".into(),
        stdin: "private-canary".into(),
        pty: false,
        rows: 24,
        cols: 80,
        timeout: 10,
    }
}

#[test]
fn rejects_unbounded_specs_and_cross_mode_payloads() {
    for spec in [
        Spec {
            argv: vec![],
            ..sample()
        },
        Spec {
            argv: vec!["bad\0".into()],
            ..sample()
        },
        Spec {
            cwd: "/workspace/../tmp".into(),
            ..sample()
        },
        Spec {
            stdin: "a".repeat(1025),
            ..sample()
        },
        Spec {
            timeout: 0,
            ..sample()
        },
        Spec {
            rows: 61,
            ..sample()
        },
        Spec {
            pty: true,
            ..sample()
        },
    ] {
        assert!(spec.validate().is_err());
    }
    assert!(
        packet(
            Op::Cancel { session: 1, seq: 1 },
            Some(Payload::Start(sample()))
        )
        .is_err()
    );
    assert!(
        packet(
            Op::Input { session: 1, seq: 1 },
            Some(Payload::Input("x".repeat(801)))
        )
        .is_err()
    );
    assert!(serde_json::from_str::<Spec>(r#"{"argv":["pwd"],"cwd":"/workspace","stdin":"","pty":false,"rows":24,"cols":80,"timeout":1,"env":{}}"#).is_err());
}

#[test]
fn rejects_bogus_result_and_stream_pages() {
    let mut page = Chunk {
        offset: 3,
        total: 7,
        data: "YmFy".into(),
    };
    assert!(page.validate(0).is_err());
    page.offset = 4;
    assert!(page.validate(4).is_ok());
    assert!(page.validate(5).is_err());
    page.data = "!".into();
    assert!(page.validate(4).is_err());
}

#[test]
#[ignore = "requires isolated ARM64 Linux development image"]
fn live_execution_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Docker::selected().unwrap()).unwrap();
    let id = random().unwrap();
    eprintln!("disposable session sandbox {id:016x}");
    run.apply(Action::Create {
        id,
        name: Workspace::Studio,
        template: Template::Dev,
        profile: 0,
    })
    .unwrap();
    ui::exercise_terminal(&mut run);
    let start = Op::Start { session: 81 };
    let poll = Op::Read {
        session: 81,
        out: 0,
        err: 0,
    };
    assert!(
        run.execute(id, start, Some(Payload::Start(sample())))
            .is_ok()
    );
    assert!(matches!(
        run.execute(id, start, Some(Payload::Start(sample()))),
        Err(Fault::Conflict)
    ));
    assert!(matches!(
        run.execute(id + 1, poll, None),
        Err(Fault::Denied)
    ));
    drop(run);
    let mut run = Runtime::open(&path, Docker::selected().unwrap()).unwrap();
    run.apply(Action::Refresh).unwrap();
    let Page::Session { frame, .. } = run.execute(id, poll, None).unwrap() else {
        panic!()
    };
    assert_eq!(frame.result.code, Some(0));
    assert_eq!(frame.out.bytes().unwrap(), b"private-canary");
    let stored = std::fs::read_to_string(path.join(filename(id))).unwrap();
    assert!(!stored.contains("private-canary") && !stored.contains(&frame.out.data));
    let cid = run.book.get(id).unwrap().container.as_deref().unwrap();
    run.engine
        .command(&[
            "exec",
            cid,
            "python3",
            "-I",
            "-B",
            "-c",
            include_str!("../../../runtime/check_execution.py"),
        ])
        .unwrap();
    run.apply(Action::Stop { id }).unwrap();
    assert!(matches!(
        run.execute(id, poll, None),
        Ok(Page::Archive { .. })
    ));
    run.apply(Action::Remove { id }).unwrap();
    let confirm = run.preview(id).unwrap();
    run.apply(Action::Purge { id, confirm }).unwrap();
}
