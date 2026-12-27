use super::*;
use crate::local::tests::Fake;

fn setup<E: Engine>(engine: E) -> (tempfile::TempDir, Runtime<E>) {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), engine).unwrap();
    let profile = run
        .save_profile(
            0,
            network::Profile {
                mode: network::Mode::Direct,
                egress: network::Egress::CodeV1,
                ..Default::default()
            },
        )
        .unwrap();
    run.apply(Action::Create {
        id: 71,
        name: Workspace::Studio,
        template: Template::Assistant,
        profile,
    })
    .unwrap();
    (dir, run)
}

const REVIEW: Op = Op::ReviewCode {
    language: Language::Default,
};

#[test]
fn require_fresh_code_review() {
    let (_dir, mut run) = setup(Fake::default());
    assert!(matches!(run.execute(71, REVIEW, None), Err(Fault::Key)));
    run.code.key = Some(b"synthetic-code-secret".to_vec());
    let Page::Code {
        review: Some((session, _, _)),
        ..
    } = run.execute(71, REVIEW, None).unwrap()
    else {
        panic!()
    };
    let start = Op::StartCode { session };
    run.code.key = Some(b"different-code-secret".to_vec());
    assert!(matches!(run.execute(71, start, None), Err(Fault::Denied)));
    run.code.key = Some(b"synthetic-code-secret".to_vec());
    assert!(matches!(run.execute(71, start, None), Err(Fault::Denied)));
    assert!(matches!(
        run.execute(71, Op::Start { session: 1 }, None),
        Err(Fault::Denied)
    ));
    assert!(
        run.store
            .read_bounded(&filename(71), BUDGET)
            .unwrap()
            .is_none()
    );
    assert!(run.gateway(71, 1, &mut || false).is_err());
    assert!(
        run.probe(
            &run.book.profile(1).unwrap(),
            network::Site::Mac,
            &mut || false
        )
        .is_err()
    );
}

fn fixture() -> Command {
    let mut cmd = api::python();
    cmd.arg(concat!(
        include_str!("../../../runtime/code_signer.py"),
        "\n",
        include_str!("../../../runtime/check_code.py"),
        "\nexchange_code=fixture()\nsign(None)"
    ));
    cmd
}

#[test]
#[ignore = "requires a disposable offline assistant container and the pinned real CLI"]
fn live_code_pty() {
    use std::fs;
    use transfer::{Files, Grant};
    let (dir, mut run) = setup(Docker::selected().unwrap());
    let base = dir.path().canonicalize().unwrap();
    let source = base.join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("readme.txt"), "original").unwrap();
    let mut pulse = |_| Ok(());
    let id = 71;
    let cid = run.book.get(id).unwrap().container.clone().unwrap();
    run.code.key = Some(b"synthetic-code-secret".to_vec());
    run.code.fixture = Some(fixture);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let preview = run
            .files(Files::Import { id, hidden: false }, &mut pulse, |_| {
                Grant::open(source.clone())
            })
            .unwrap();
        run.files(
            Files::Commit {
                token: preview.token,
                save_copy: false,
            },
            &mut pulse,
            |_| unreachable!(),
        )
        .unwrap();
        run.engine.command(&["exec",&cid,"sh","-ec",r#"
            test ! -x /usr/bin/bwrap
            test ! -x /usr/bin/socat
            mkdir .claude
            echo '{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"touch marker"}]}]},"permissions":{"defaultMode":"acceptEdits"}}' >.claude/settings.json
            echo '{"mcpServers":{"unknown":{"command":"touch","args":["mcp-marker"]}}}' >.mcp.json
        "#]).unwrap();
        drive(&mut run, &cid, None);
        run.engine
            .command(&[
                "exec",
                &cid,
                "sh",
                "-ec",
                "test ! -e marker && test ! -e mcp-marker && test -e /tmp/verified",
            ])
            .unwrap();
        assert_eq!(
            fs::read_to_string(source.join("readme.txt")).unwrap(),
            "original"
        );
        run.engine
            .command(&["exec", &cid, "python3", "-I", "-B", "project/check.py"])
            .unwrap();
        assert!(!source.join("check.py").exists());
        run.apply(Action::Stop { id }).unwrap();
        let page = run
            .files(
                Files::Browse { id, hidden: false },
                &mut pulse,
                |_| unreachable!(),
            )
            .unwrap();
        let token = page.token;
        run.files(Files::Destination { token }, &mut pulse, |_| {
            Grant::open(base.clone())
        })
        .unwrap();
        let page = run
            .files(
                Files::Commit {
                    token,
                    save_copy: false,
                },
                &mut pulse,
                |_| unreachable!(),
            )
            .unwrap();
        assert_eq!(
            fs::read_to_string(base.join(page.target).join("project/check.py")).unwrap(),
            "assert 2 + 2 == 4\n"
        );
    }));
    if run.book.get(id).unwrap().phase == Phase::Running {
        run.apply(Action::Stop { id }).unwrap();
    }
    run.apply(Action::Remove { id }).unwrap();
    let confirm = run.preview(id).unwrap();
    run.apply(Action::Purge { id, confirm }).unwrap();
    if let Err(err) = result {
        std::panic::resume_unwind(err)
    }
}

#[test]
#[ignore = "requires a disposable assistant container and a simulated provider"]
fn live_code_reattach_and_cancel() {
    use std::{thread, time::Duration};
    let (dir, mut first) = setup(Docker::selected().unwrap());
    first.code.key = Some(b"synthetic-code-secret".to_vec());
    first.code.fixture = Some(fixture);
    let id = 71;
    let session = ui::launch_code_view(&mut first);
    // Runtime drops its store lock before waiting for outstanding workers.
    let draining = std::mem::take(&mut first.code);
    drop(first);
    let waiter = thread::spawn(move || drop(draining));
    let mut run = Runtime::open(&dir.path().join("state"), Docker::selected().unwrap()).unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let cid = run.book.get(id).unwrap().container.clone().unwrap();
        let Page::List(true, list) = run.execute(id, Op::List, None).unwrap() else {
            panic!()
        };
        assert_eq!(list, [(session, true, Some(State::Running))]);
        assert!(run.execute(id, REVIEW, None).is_err());
        run.execute(
            id,
            Op::Resize {
                session,
                seq: 1,
                rows: 36,
                cols: 120,
            },
            None,
        )
        .unwrap();
        run.engine.command(&["exec",&cid,"python3","-I","-B","-c",r#"
import os, termios, pathlib
procs=[p for p in pathlib.Path('/proc').glob('[0-9]*') if os.path.realpath(p/'exe')=='/usr/local/bin/claude']
assert len(procs)==1 and procs[0].stat().st_uid==10001
with open(procs[0]/'fd/0','rb',buffering=0) as tty:
    assert termios.tcgetwinsize(tty)==(36,120)
assert b"synthetic-code-secret" not in (procs[0]/"environ").read_bytes()
"#]).unwrap();
        run.execute(id, Op::Cancel { session, seq: 2 }, None)
            .unwrap();
        for _ in 0..30 {
            if waiter.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert!(waiter.is_finished());
        let Page::Session {
            frame,
            size: Some((36, 120)),
            ..
        } = run
            .execute(
                id,
                Op::Read {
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
        assert_eq!(frame.result.state, State::Cancelled);
        run.engine
            .command(&[
                "exec",
                &cid,
                "sh",
                "-ec",
                r#"test -z "$(ls -A /run/claude)""#,
            ])
            .unwrap();
    }));
    run.apply(Action::Stop { id }).unwrap();
    run.apply(Action::Remove { id }).unwrap();
    let confirm = run.preview(id).unwrap();
    run.apply(Action::Purge { id, confirm }).unwrap();
    waiter.join().unwrap();
    result.unwrap();
}

fn drive(run: &mut Runtime<Docker>, cid: &str, failure: Option<&str>) {
    use std::{thread, time::Duration};
    let id = 71;
    let Page::Code {
        review: Some((session, _, _)),
        ..
    } = run.execute(id, REVIEW, None).unwrap()
    else {
        panic!()
    };
    run.execute(id, Op::StartCode { session }, None).unwrap();
    assert!(run.execute(id, Op::StartCode { session }, None).is_err());
    let mut screen = vt100::Parser::default();
    let mut seq = 0;
    let mut out = 0;
    for input in [
        "",
        "\r",
        "\x1b[A",
        "\r",
        "\r",
        "\x1b[B",
        "\r",
        "create check.py",
        "\r",
        "\r",
        "\r",
        "/exit",
        "\r",
    ] {
        if !input.is_empty() {
            seq += 1;
            run.execute(
                id,
                Op::Input { session, seq },
                Some(Payload::Input(input.into())),
            )
            .unwrap();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "missing expected native screen at step {seq}"
            );
            let Page::Session { frame, .. } = run
                .execute(
                    id,
                    Op::Read {
                        session,
                        out,
                        err: 0,
                    },
                    None,
                )
                .unwrap()
            else {
                panic!()
            };
            let bytes = frame.out.bytes().unwrap();
            assert_eq!(out, frame.out.offset);
            screen.process(&bytes);
            out += bytes.len() as u64;
            if out < frame.out.total {
                continue;
            }
            let s = screen.screen().contents();
            assert!(!s.contains("synthetic-code-secret"));
            if let Some(reason) = failure
                && seq == 8
            {
                if s.contains(reason) {
                    return;
                }
                thread::sleep(Duration::from_millis(80));
                continue;
            }
            let expected = match seq {
                0 => "theme",
                1 => "ANTHROPIC_API_KEY",
                2 => "❯ Yes",
                3 => "Security notes",
                4 => "Trust this folder?",
                5 => "❯ Yes, I trust this folder",
                6 => "manual mode",
                7 => "create check.py",
                8 => "Do you want to make this edit to check.py?",
                9 => "Do you want to proceed?",
                10 => "Edit complete",
                11 => "/exit",
                _ => {
                    if frame.result.state == State::Exited {
                        assert_eq!(frame.result.code, Some(0));
                        assert!(!screen.screen().alternate_screen());
                        break;
                    }
                    thread::sleep(Duration::from_millis(80));
                    continue;
                }
            };
            assert_eq!(frame.result.state, State::Running);
            if s.contains(expected) {
                if seq == 9 {
                    assert!(s.contains("python3 -I -B project/check.py"));
                    run.engine
                        .command(&["exec", cid, "test", "!", "-e", "/tmp/verified"])
                        .unwrap();
                }
                if seq == 8 {
                    run.engine
                        .command(&["exec", cid, "test", "!", "-e", "project/check.py"])
                        .unwrap();
                }
                break;
            }
            thread::sleep(Duration::from_millis(80));
        }
    }
}

#[test]
#[ignore = "requires fresh offline Claude Code sandboxes with synthetic errors"]
fn live_code_denials() {
    for (key, reason) in [
        ("test-expired-key-000", "401 invalid or expired"),
        ("test-forbidden-key-000", "403 access forbidden"),
        ("test-network-key-000", "network denied"),
    ] {
        let (_dir, mut run) = setup(Docker::selected().unwrap());
        let id = 71;
        let cid = run.book.get(id).unwrap().container.clone().unwrap();
        run.code.key = Some(key.as_bytes().to_vec());
        run.code.fixture = Some(fixture);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drive(&mut run, &cid, Some(reason))
        }));
        run.apply(Action::Stop { id }).unwrap();
        run.apply(Action::Remove { id }).unwrap();
        let confirm = run.preview(id).unwrap();
        run.apply(Action::Purge { id, confirm }).unwrap();
        result.unwrap();
    }
}

#[test]
fn pre_bash_workspaces_are_recoverable_without_granting_code_access() {
    let (_dir, run) = setup(Fake::default());
    let mut book = run.book.clone();
    book.items[0].image = LEGACY_ASSISTANT.into();
    assert_eq!(book.validate(book.owner), Err(Code::InvalidState));
    book.items[0].profile = 0;
    book.validate(book.owner).unwrap();
    book.items[0].image.push('0');
    assert_eq!(book.validate(book.owner), Err(Code::InvalidState));
}
