use super::*;
use crate::local::tests::Fake;

fn draft() -> Draft {
    Draft {
        model: "example-id".into(),
        message: "private prompt".into(),
        file: String::new(),
        tokens: 128,
        seconds: 15,
    }
}

fn setup<E: Engine>(engine: E) -> (tempfile::TempDir, Runtime<E>) {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), engine).unwrap();
    let revision = run
        .save_profile(
            0,
            network::Profile {
                mode: network::Mode::Direct,
                egress: network::Egress::MessagesV1,
                ..Default::default()
            },
        )
        .unwrap();
    run.apply(Action::Create {
        id: 71,
        name: Workspace::Studio,
        profile: revision,
        template: Template::Dev,
    })
    .unwrap();
    (dir, run)
}

fn key(_: Workspace) -> Result<Key, Fault> {
    Ok(Key::new(b"synthetic-private-key".to_vec()))
}

#[test]
fn no_implicit_content_or_endpoint() {
    for bad in [
        Draft {
            file: "../secret".into(),
            ..draft()
        },
        Draft {
            file: ".env".into(),
            ..draft()
        },
        Draft {
            model: "".into(),
            ..draft()
        },
        Draft {
            tokens: 0,
            ..draft()
        },
        Draft {
            seconds: 121,
            ..draft()
        },
    ] {
        assert!(bad.validate().is_err());
    }
    let (_dir, mut run) = setup(Fake::default());
    let Page::Preview { token, content, .. } = run
        .api(71, Op::Review, Some(draft()), key, fixture)
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(content, "private prompt");
    let rotated = |_| Ok(Key::new(b"changed-synthetic-key".to_vec()));
    assert!(matches!(
        run.api(71, Op::Send { token }, None, rotated, fixture),
        Err(Fault::Stale)
    ));
    assert!(matches!(
        run.api(71, Op::Send { token }, None, key, fixture),
        Err(Fault::Stale)
    ));
    run.book.profiles[0].egress = network::Egress::ModelsV1;
    assert!(matches!(
        run.api(71, Op::Review, Some(draft()), key, fixture),
        Err(Fault::Denied)
    ));
}

fn fixture() -> Command {
    let mut cmd = python();
    cmd.arg(r#"import json,sys,time
assert sys.stdin.buffer.readline()==b"synthetic-private-key\n"
data=json.loads(sys.stdin.buffer.readline())
assert data==dict(model="example-id",max_tokens=128,stream=True,messages=[dict(role="user",content="private prompt")])
print('{"request":"req_test","http":200}', flush=True)
print('{"input":7,"output":1}',flush=True)
print('{"text":"partial text"}',flush=True)
time.sleep(5)"#);
    cmd
}

#[test]
fn recover_cancel_and_prevent_duplicate_submission() {
    let (dir, mut run) = setup(Fake::default());
    let Page::Preview { token, .. } = run
        .api(71, Op::Review, Some(draft()), key, fixture)
        .unwrap()
    else {
        panic!()
    };
    run.api(71, Op::Send { token }, None, key, fixture).unwrap();
    assert!(matches!(
        run.api(71, Op::Send { token }, None, key, fixture),
        Err(Fault::Stale)
    ));
    let read = Op::Read {
        session: token,
        offset: 0,
    };
    for _ in 0..100 {
        if let Page::Reply(r) = run.api(71, read, None, key, fixture).unwrap()
            && r.text == "partial text"
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let Page::Reply(r) = run.api(71, read, None, key, fixture).unwrap() else {
        panic!()
    };
    assert_eq!(r.state, State::Streaming);
    assert_eq!(r.text, "partial text");
    let start = Instant::now();
    run.api(71, Op::Cancel { session: token }, None, key, fixture)
        .unwrap();
    drop(run);
    assert!(start.elapsed() < Duration::from_secs(2));
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let Page::Reply(r) = run.api(71, read, None, key, fixture).unwrap() else {
        panic!()
    };
    assert_eq!(r.state, State::Cancelled);
    assert_eq!(r.text, "partial text");
    assert_eq!(r.request, "req_test");
    assert_eq!(r.output, Some(1));
    for entry in std::fs::read_dir(dir.path().join("state")).unwrap() {
        let raw = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!raw.contains("private prompt") && !raw.contains("synthetic-private-key"));
    }
}

#[test]
fn detached_http_stream_can_be_cancelled_after_reopen() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;
    let (dir, mut run) = setup(Fake::default());
    let path = dir.path().join("fixture.sock");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let Page::Preview { token, .. } = run
        .api(71, Op::Review, Some(draft()), key, fixture)
        .unwrap()
    else {
        panic!()
    };
    let mock = || {
        let mut cmd = python();
        cmd.arg(format!("{ADAPTER}\ndef connect(_):\n s=socket.socket(socket.AF_UNIX)\n s.connect({path:?})\n return s\nmain(None)"));
        cmd
    };
    run.api(71, Op::Send { token }, None, key, mock).unwrap();
    let now = Instant::now();
    let mut socket = loop {
        if let Ok((stream, _)) = listener.accept() {
            break stream;
        }
        assert!(now.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(15));
    };
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let mut reader = BufReader::new(&socket);
    let mut size = 0;
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length: ") {
            size = n.trim().parse::<usize>().unwrap();
        }
    }
    let mut data = vec![0; size];
    reader.read_exact(&mut data).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&data).unwrap()["messages"][0]["content"],
        "private prompt"
    );
    socket
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nrequest-id: req_local\r\n\r\n",
        )
        .unwrap();
    for row in [
        r#"{"type":"message_start","message":{"usage":{"input_tokens":33}}}"#,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"incomplete"}}"#,
    ] {
        write!(socket, "data: {row}\n\n").unwrap();
    }
    let service = std::mem::take(&mut run.api_service);
    drop(run);
    let detached = thread::spawn(move || drop(service));
    let now = Instant::now();
    let mut restored = loop {
        if let Ok(r) = Runtime::open(&dir.path().join("state"), Fake::default()) {
            break r;
        }
        assert!(now.elapsed() < Duration::from_secs(2));
        thread::sleep(Duration::from_millis(10));
    };
    let read = Op::Read {
        session: token,
        offset: 0,
    };
    loop {
        let Page::Reply(r) = restored.api(71, read, None, key, fixture).unwrap() else {
            panic!()
        };
        if r.text == "incomplete" {
            assert_eq!(r.state, State::Streaming);
            break;
        }
        assert!(now.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(10));
    }
    restored
        .api(71, Op::Cancel { session: token }, None, key, fixture)
        .unwrap();
    assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    detached.join().unwrap();
    let Page::Reply(r) = restored.api(71, read, None, key, fixture).unwrap() else {
        panic!()
    };
    assert_eq!(r.state, State::Cancelled);
    assert_eq!(r.text, "incomplete");
    assert_eq!(r.input, Some(33));
    assert_eq!(r.request, "req_local");
    assert!(listener.accept().is_err());
}

#[test]
fn deadline_stops_stalled_worker() {
    let (_dir, mut run) = setup(Fake::default());
    let Page::Preview { token, .. } = run
        .api(
            71,
            Op::Review,
            Some(Draft {
                seconds: 1,
                ..draft()
            }),
            key,
            fixture,
        )
        .unwrap()
    else {
        panic!()
    };
    run.api(71, Op::Send { token }, None, key, fixture).unwrap();
    for worker in run.api_service.workers.drain(..) {
        worker.join().unwrap()
    }
    let Page::Reply(r) = run
        .api(
            71,
            Op::Read {
                session: token,
                offset: 0,
            },
            None,
            key,
            fixture,
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(r.state, State::Timeout);
}

#[test]
#[ignore = "requires a pinned offline development image"]
fn live_messages_explicit_attachment_and_save() {
    let (_dir, mut run) = setup(Docker::selected().unwrap());
    let cid = run.book.get(71).unwrap().container.clone().unwrap();
    eprintln!("Disposable API sandbox {cid}");
    run.engine.command(&["exec",&cid,"/usr/bin/python3","-I","-c",
        "from pathlib import Path;Path('notes.txt').write_text('approved');Path('alias.txt').symlink_to('notes.txt')"]).unwrap();
    assert!(matches!(
        run.api(
            71,
            Op::Review,
            Some(Draft {
                file: "alias.txt".into(),
                ..draft()
            }),
            key,
            fixture
        ),
        Err(Fault::File)
    ));
    run.api_service.fixture = Some(|| {
        let mut cmd = python();
        cmd.arg(r#"import json,sys
assert sys.stdin.buffer.readline()==b"synthetic-private-key\n"
assert json.loads(sys.stdin.buffer.readline())["messages"]==[{"role":"user","content":"private prompt\n\nFile: notes.txt\napproved"}]
print('{"request":"req_mock","http":200}')
print('{"input":9,"output":11}')
print('{"text":"**plain** 中文"}')
print('{"state":"complete"}')"#);
        cmd
    });
    let session = ui::exercise_messages(&mut run, &cid);
    let file = format!("claude-{session:016x}.txt");
    assert_eq!(
        document(
            run.engine.api_document(run.book.get(71).unwrap()).unwrap(),
            &file,
            b""
        )
        .unwrap(),
        "**plain** 中文"
    );
    assert!(matches!(
        run.messages(71, Op::Save { session }, None),
        Err(Fault::File)
    ));
    let Page::Preview { token, .. } = run
        .api(71, Op::Review, Some(draft()), key, fixture)
        .unwrap()
    else {
        panic!()
    };
    run.api(71, Op::Send { token }, None, key, fixture).unwrap();
    run.apply(Action::Stop { id: 71 }).unwrap();
    for job in run.api_service.workers.drain(..) {
        job.join().unwrap();
    }
    let Page::Reply(reply) = run
        .messages(
            71,
            Op::Read {
                session: token,
                offset: 0,
            },
            None,
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(reply.state, State::Cancelled);
    run.apply(Action::Remove { id: 71 }).unwrap();
    let confirm = run.preview(71).unwrap();
    run.apply(Action::Purge { id: 71, confirm }).unwrap();
}

#[test]
fn private_reply_survives_stop_but_not_confirmed_purge() {
    let (_dir, mut run) = setup(Fake::default());
    let Page::Preview { token, .. } = run
        .api(71, Op::Review, Some(draft()), key, fixture)
        .unwrap()
    else {
        panic!()
    };
    run.api(71, Op::Send { token }, None, key, fixture).unwrap();
    run.apply(Action::Stop { id: 71 }).unwrap();
    for job in run.api_service.workers.drain(..) {
        job.join().unwrap();
    }
    run.apply(Action::Remove { id: 71 }).unwrap();
    let confirm = run.preview(71).unwrap();
    assert!(run.store.response_file(71, 0, false).is_ok());
    run.apply(Action::Purge { id: 71, confirm }).unwrap();
    assert_eq!(
        run.store.response_file(71, 0, false).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn expired_reviews_and_other_gateways_fail_closed() {
    let (_dir, mut run) = setup(Fake::default());
    let Page::Preview { token, .. } = run
        .api(71, Op::Review, Some(draft()), key, fixture)
        .unwrap()
    else {
        panic!()
    };
    run.api_service.preview.as_mut().unwrap().issued -= Duration::from_secs(65);
    assert!(matches!(
        run.api(71, Op::Send { token }, None, key, fixture),
        Err(Fault::Stale)
    ));
    assert!(matches!(
        run.gateway(71, 1, &mut || false),
        Err(network::Problem::PolicyDenied)
    ));
    let p = run.book.profile(1).unwrap();
    assert!(matches!(
        run.probe(&p, network::Site::Mac, &mut || false),
        Err(network::Problem::PolicyDenied)
    ));
    for variant in [
        network::Profile {
            origin: "evil.example".into(),
            ..p.clone()
        },
        network::Profile {
            attempts: 2,
            ..p.clone()
        },
        network::Profile {
            ca: network::Trust::LocalPem,
            ..p.clone()
        },
        network::Profile {
            mode: network::Mode::HttpProxy,
            endpoint: "http://spy.example:80".into(),
            ..p.clone()
        },
    ] {
        assert!(variant.validate().is_err())
    }
    assert!(run.store.response_file(71, 0, false).is_err());
}

// A concurrent spawn can temporarily hold the same open file description.
// Completion must become observable even before that duplicate disappears.
#[test]
fn cancelled_worker_releases_its_lock_with_a_duplicate_still_open() {
    let (_dir, mut run) = setup(Fake::default());
    run.api(71, Op::Review, Some(draft()), key, fixture)
        .unwrap();
    let permit = run.api_service.preview.take().unwrap();
    let resource = run.book.get(71).unwrap();
    let mut file = run.store.response_file(71, 0, true).unwrap();
    Meta::new(&run.book, resource, &permit)
        .reserve(&mut file)
        .unwrap();
    let duplicate = file.try_clone().unwrap();
    run.api_service
        .launch(
            fixture(),
            file,
            None,
            key(Workspace::Studio).unwrap(),
            permit,
        )
        .unwrap();
    let current = || {
        record::list(&run.store, run.book.generation, resource)
            .unwrap()
            .remove(0)
    };
    let active = current();
    assert_eq!(active.reply.state, State::Streaming);
    active.cancel().unwrap();
    drop(run.api_service);
    assert_eq!(current().reply.state, State::Cancelled);
    drop(duplicate);
}

#[test]
fn adapter_accepts_one_bounded_frame_without_waiting_for_all_writer_copies() {
    use std::io::Read;
    for (body, expected, keep_open) in [
        (b"{}\n".to_vec(), true, true),
        ([vec![b'x'; 4096], vec![b'\n']].concat(), true, true),
        (b"{}".to_vec(), false, false),
        ([vec![b'x'; 4097], vec![b'\n']].concat(), false, false),
        (vec![b'\n'], false, false),
    ] {
        // Exercise the shipped adapter entry point with the network operation replaced.
        let request = r#"
def request(key, body, emit, destination):
    assert key == 'synthetic-private-key'
    print(len(body), flush=True)
main(None)"#;
        let mut child = python()
            .arg(format!("{ADAPTER}{request}"))
            .arg("15")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        let held = keep_open.then(|| {
            std::os::fd::AsFd::as_fd(&pipe)
                .try_clone_to_owned()
                .unwrap()
        });
        pipe.write_all(b"synthetic-private-key\n").unwrap();
        pipe.write_all(&body).unwrap();
        drop(pipe);
        let done = network::wait_worker(&mut child, 4, &mut || false);
        drop(held);
        assert_eq!(done, Ok(()));
        let mut observed = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut observed)
            .unwrap();
        if expected {
            assert_eq!(observed.trim(), (body.len() - 1).to_string());
        } else {
            assert!(observed.is_empty());
        }
    }
}

#[test]
fn export_final_partial_reply_from_private_history_without_restarting_compute() {
    use crate::local::transfer::{Failure, Files, Grant};
    let (dir, mut run) = setup(Fake::default());
    let Page::Preview { token, .. } = run
        .api(71, Op::Review, Some(draft()), key, fixture)
        .unwrap()
    else {
        panic!()
    };
    run.api(71, Op::Send { token }, None, key, fixture).unwrap();
    let mut pulse = |_| Ok(());
    let op = Files::Reply {
        id: 71,
        session: token,
    };
    assert!(matches!(
        run.files(op, &mut pulse, |_| unreachable!()),
        Err(Failure::Rejected)
    ));
    for _ in 0..100 {
        if let Page::Reply(r) = run
            .api(
                71,
                Op::Read {
                    session: token,
                    offset: 0,
                },
                None,
                key,
                fixture,
            )
            .unwrap()
            && r.text == "partial text"
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    run.apply(Action::Stop { id: 71 }).unwrap();
    for job in run.api_service.workers.drain(..) {
        job.join().unwrap();
    }
    run.apply(Action::Remove { id: 71 }).unwrap();
    for forged in [
        Files::Reply {
            id: 71,
            session: token ^ 1,
        },
        Files::Reply {
            id: 72,
            session: token,
        },
    ] {
        assert!(matches!(
            run.files(forged, &mut pulse, |_| unreachable!()),
            Err(Failure::Rejected)
        ));
    }
    let page = run.files(op, &mut pulse, |_| unreachable!()).unwrap();
    assert_eq!(
        (page.files, page.bytes, page.text.as_str()),
        (1, 12, "partial text")
    );
    let root = dir.path().canonicalize().unwrap().join("output");
    std::fs::create_dir(&root).unwrap();
    let page = run
        .files(
            Files::Destination { token: page.token },
            &mut pulse,
            |import| {
                assert!(!import);
                Grant::open(root.clone())
            },
        )
        .unwrap();
    let target = root.join(&page.target);
    assert!(!target.exists());
    let publish = Files::Commit {
        token: page.token,
        save_copy: false,
    };
    let saved = run.files(publish, &mut pulse, |_| unreachable!()).unwrap();
    assert!(saved.complete);
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
    let text = std::fs::read_to_string(target.join(format!("claude-{token:016x}.txt"))).unwrap();
    assert_eq!(text, "partial text");
    assert!(matches!(
        run.files(publish, &mut pulse, |_| unreachable!()),
        Err(Failure::Expired)
    ));
    assert_eq!(run.book.get(71).unwrap().phase, Phase::Retained);
}

#[test]
fn credential_material_cannot_become_a_model_identifier_or_review_content() {
    let (_dir, mut run) = setup(Fake::default());
    for draft in [
        Draft {
            model: "sk-ant-synthetic-123456".into(),
            ..draft()
        },
        Draft {
            model: "synthetic-private-key".into(),
            ..draft()
        },
        Draft {
            message: "private synthetic-private-key value".into(),
            ..draft()
        },
        Draft {
            message: "sk-ant-synthetic-123456".into(),
            ..draft()
        },
        Draft {
            file: "sk-ant-synthetic-123456.txt".into(),
            ..draft()
        },
    ] {
        assert!(matches!(
            run.api(71, Op::Review, Some(draft), key, fixture),
            Err(Fault::Invalid)
        ));
        assert!(run.api_service.preview.is_none());
        assert!(run.store.response_file(71, 0, false).is_err());
    }
}
