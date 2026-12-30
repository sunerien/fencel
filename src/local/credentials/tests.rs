use super::*;

fn slot() -> SecretRef {
    SecretRef::new(Workspace::Studio, Purpose::Api)
}

#[test]
fn refs_reject_untrusted_selectors_and_unknown_versions() {
    let valid = serde_json::to_value(slot()).unwrap();
    assert_eq!(valid["source"], "keychain-v1");
    for (field, value) in [
        ("source", "file"),
        ("source", "keychain-v2"),
        ("path", "/etc/passwd"),
        ("purpose", "proxy"),
        ("purpose", "ssh"),
        ("workspace", "remote"),
        ("value", "raw-canary"),
        ("account", "other"),
        ("name", "other"),
    ] {
        let mut item = valid.clone();
        item[field] = value.into();
        assert!(
            serde_json::from_value::<SecretRef>(item).is_err(),
            "{field}"
        );
    }
    assert_ne!(slot().account(1), slot().account(2));
    assert_ne!(
        slot().account(1),
        SecretRef::new(Workspace::Scratch, Purpose::Api).account(1)
    );
    assert_ne!(
        slot().account(1),
        SecretRef::new(Workspace::Studio, Purpose::Code).account(1)
    );
}

#[test]
fn key_material_never_appears_in_metadata() {
    let key = b"synthetic-canary-for-offline-tests";
    let state = describe(Some(key));
    assert!(matches!(state, Status::Ready(_)));
    let text = serde_json::to_string(&state).unwrap();
    assert!(!text.contains("canary") && !text.contains("tests"));
    assert_eq!(describe(None), Status::Missing);
    for bad in [
        b"short".as_slice(),
        b"synthetic-long-credential\n",
        b"https://user:secret@bad.test",
        &[b'a'; 513],
    ] {
        assert_eq!(describe(Some(bad)), Status::Invalid);
    }
}

#[test]
#[ignore = "uses a disposable Keychain, never the user's login Keychain"]
fn disposable_keychain_scopes_rotates_and_revokes() {
    use security_framework::os::macos::keychain::CreateOptions;
    let dir = tempfile::tempdir().unwrap();
    let chain = CreateOptions::new()
        .password(&format!("{:016x}", random().unwrap()))
        .create(dir.path().join("fixture.keychain"))
        .unwrap();
    let vault = platform::Keychain(chain);
    let account = slot().account(11);
    let first = b"synthetic-material-number-one";
    let second = b"synthetic-material-number-two";
    assert!(vault.read(&account).unwrap().is_none());
    assert!(!vault.reference(&account).unwrap());
    vault.put(&account, first, false).unwrap();
    assert!(vault.reference(&account).unwrap());
    assert!(!vault.reference(&slot().account(12)).unwrap());
    assert!(vault.put(&account, second, false).is_err());
    assert!(vault.read(&slot().account(12)).unwrap().is_none());
    assert!(vault.read(&account).unwrap().unwrap().as_slice() == first);
    vault.put(&account, second, true).unwrap();
    assert!(vault.read(&account).unwrap().unwrap().as_slice() == second);
    vault.delete(&account).unwrap();
    assert!(vault.read(&account).unwrap().is_none());
    assert!(vault.put(&account, second, true).is_err());
}

use crate::local::tests::Fake;
use std::cell::RefCell;

#[derive(Default)]
pub(in crate::local) struct Memory(RefCell<Option<Key>>);
impl Vault for Memory {
    fn read(&self, _: &str) -> ResultOf<Option<Key>> {
        Ok(self.0.borrow().clone())
    }
    fn put(&self, _: &str, key: &[u8], replace: bool) -> ResultOf<()> {
        if self.0.borrow().is_some() != replace {
            return Err(Fault::Stale);
        }
        self.0.replace(Some(Zeroizing::new(key.to_vec())));
        Ok(())
    }
    fn delete(&self, _: &str) -> ResultOf<()> {
        self.0.take();
        Ok(())
    }
}

fn fixture() -> (tempfile::TempDir, Runtime<Fake>) {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    run.apply(Action::Create {
        id: 17,
        name: Workspace::Studio,
        template: Template::Dev,
        profile: 0,
    })
    .unwrap();
    (dir, run)
}

#[test]
fn execution_intent_disables_delivery_even_on_a_damaged_journal() {
    let (_dir, run) = fixture();
    let resource = run.book.get(17).unwrap();
    assert!(run.eligible(slot(), resource));
    run.store
        .write_json(&execution::filename(17), &0, 4096)
        .unwrap();
    assert!(!run.eligible(slot(), resource));
    assert!(matches!(
        run.credential_target(slot(), 17),
        Err(Fault::Denied)
    ));
}

fn op(
    run: &mut Runtime<Fake>,
    vault: &Memory,
    slot: SecretRef,
    op: Op,
    key: Option<&[u8]>,
) -> ResultOf<Page> {
    run.credential(
        vault,
        slot,
        op,
        |_, _| Ok(key.map(|k| Zeroizing::new(k.to_vec()))),
        &mut || false,
    )
}

#[test]
fn confirmation_is_scoped_consumed_and_invalidated_by_rotation() {
    let (dir, mut run) = fixture();
    let v = Memory::default();
    let scope = slot();
    let first = b"synthetic-first-canary";
    let second = b"synthetic-second-canary";
    let use_key = Op::Review {
        change: Change::Check { id: 17 },
    };
    assert!(matches!(
        op(&mut run, &v, scope, use_key, None),
        Err(Fault::Missing)
    ));
    let add = Op::Review {
        change: Change::Add,
    };
    let preview = op(&mut run, &v, scope, add, None).unwrap();
    let confirm = Op::Confirm {
        token: preview.confirm.unwrap().0,
    };
    let added = op(&mut run, &v, scope, confirm, Some(first)).unwrap();
    assert_eq!(added.status, describe(Some(first)));
    assert!(matches!(
        op(&mut run, &v, scope, confirm, Some(first)),
        Err(Fault::Stale)
    ));
    let review = op(&mut run, &v, scope, use_key, None).unwrap();
    assert_eq!(review.affected[0].id, 17);
    assert_eq!(review.affected[0].profile, 0);
    let confirm = Op::Confirm {
        token: review.confirm.unwrap().0,
    };
    v.put("", second, true).unwrap();
    assert!(matches!(
        op(&mut run, &v, scope, confirm, None),
        Err(Fault::Stale)
    ));
    for other in [
        SecretRef::new(Workspace::Scratch, Purpose::Api),
        SecretRef::new(Workspace::Studio, Purpose::Code),
    ] {
        assert!(matches!(
            op(&mut run, &v, other, use_key, None),
            Err(Fault::Denied)
        ));
    }
    let page = op(
        &mut run,
        &v,
        scope,
        Op::Review {
            change: Change::Revoke,
        },
        None,
    )
    .unwrap();
    let wire = serde_json::to_string(&page).unwrap();
    assert!(!wire.contains("canary"));
    let confirm = Op::Confirm {
        token: page.confirm.unwrap().0,
    };
    let revoked = op(&mut run, &v, scope, confirm, None).unwrap();
    assert_eq!(revoked.status, Status::Missing);
    assert!(matches!(
        op(&mut run, &v, scope, use_key, None),
        Err(Fault::Missing)
    ));
    assert!(
        !std::fs::read_to_string(dir.path().join("state").join(FILE))
            .unwrap()
            .contains("canary")
    );
}

#[test]
fn key_delivery_uses_only_stdin_and_discards_all_output() {
    let mut cmd = std::process::Command::new("/usr/bin/python3");
    cmd.args(["-I","-B","-c",r#"import os,sys
size=int.from_bytes(sys.stdin.buffer.read(2),'big')
value=sys.stdin.buffer.read()
assert size == len(value)
assert len(value)==24 and value not in repr(sys.argv).encode() and value not in repr(os.environ).encode()
sys.stdout.buffer.write(b'Authorization: Bearer ' + value + b'X'*131072)
sys.stderr.buffer.write(b'Proxy-Authorization: ' + value)
sys.stdout.buffer.write(b'{"nested":{"token":"' + value + b'"}} https://name:' + value + b'@example.test/')
sys.exit(0)"#]).env_clear();
    let key = b"synthetic-canary-value-1";
    assert_eq!(deliver(&mut cmd, key, &mut || false), Ok(()));
    assert_eq!(deliver(&mut cmd, key, &mut || true), Err(Fault::Cancelled));
}

#[test]
#[ignore = "requires the selected local Linux ARM64 Docker engine and both pinned images"]
fn live_credential_sessions_leave_no_artifacts() {
    use crate::local::transfer::{Files, Grant};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let state = root.join("state");
    let mut run = Runtime::open(&state, Docker::selected().unwrap()).unwrap();
    let chain = security_framework::os::macos::keychain::CreateOptions::new()
        .password(&format!("{:016x}", random().unwrap()))
        .create(root.join("isolated.keychain"))
        .unwrap();
    let vault = platform::Keychain(chain);
    let profile = proxy_fixture(&mut run);
    let mut markers = Vec::new();
    for _ in 0..2 {
        let value = format!("local:synthetic-{:016x}", random().unwrap());
        run.proxy_key(&vault, 1, &profile, proxy::Intent::Store, |_, _, _| {
            Ok(Some(Zeroizing::new(value.as_bytes().to_vec())))
        })
        .unwrap();
        let key = run
            .proxy_key(&vault, 1, &profile, proxy::Intent::Test, |_, _, _| Ok(None))
            .unwrap()
            .unwrap();
        assert!(key.as_slice() == value.as_bytes());
        assert!(
            vault
                .read(&slot().account(run.book.generation))
                .unwrap()
                .is_none()
        );
        markers.push(value);
    }
    let mut ids = vec![];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for (workspace, template, purpose) in [
            (Workspace::Studio, Template::Dev, Purpose::Api),
            (Workspace::Scratch, Template::Assistant, Purpose::Code),
        ] {
            let id = random().unwrap();
            run.apply(Action::Create {
                id,
                name: workspace,
                template,
                profile: 1,
            })
            .unwrap();
            ids.push(id);
            let r = run.book.get(id).unwrap().clone();
            let cid = r.container.as_deref().unwrap();
            let scope = SecretRef::new(workspace, purpose);
            let marker = format!("synthetic-{:016x}", random().unwrap());
            markers.push(marker.clone());
            let add = run
                .credential(
                    &vault,
                    scope,
                    Op::Review {
                        change: Change::Add,
                    },
                    |_, _| unreachable!(),
                    &mut || false,
                )
                .unwrap();
            run.credential(
                &vault,
                scope,
                Op::Confirm {
                    token: add.confirm.unwrap().0,
                },
                |_, _| Ok(Some(Zeroizing::new(marker.as_bytes().to_vec()))),
                &mut || false,
            )
            .unwrap();
            let change = Change::Check { id };
            let review = run
                .credential(
                    &vault,
                    scope,
                    Op::Review { change },
                    |_, _| unreachable!(),
                    &mut || false,
                )
                .unwrap();
            let confirm = Op::Confirm {
                token: review.confirm.unwrap().0,
            };
            let page = run
                .credential(&vault, scope, confirm, |_, _| Ok(None), &mut || false)
                .unwrap();
            assert_eq!(page.completed, Some(change));
            assert!(!serde_json::to_string(&page).unwrap().contains(&marker));
            let inspection = run.inspect_json().unwrap().to_string();
            let journal = std::fs::read_to_string(state.join(FILE)).unwrap();
            assert!(
                markers
                    .iter()
                    .all(|m| !inspection.contains(m) && !journal.contains(m))
            );
            assert!(!inspection.contains("proxy.example.test"));
            let check = run.engine.credential_worker(&r).unwrap();
            assert!(!format!("{check:?}").contains(&marker));
            for args in [
                &["inspect", cid][..],
                &["inspect", "--format", "{{.HostConfig.LogConfig.Type}}", cid],
                &["history", "--no-trunc", &r.image],
                &[
                    "exec",
                    cid,
                    "python3",
                    "-I",
                    "-B",
                    "-c",
                    "from pathlib import Path; assert not list(Path('/workspace').iterdir()); assert not list(Path('/run/claude').iterdir())",
                ],
            ] {
                let out = run
                    .engine
                    .command(args)
                    .unwrap_or_else(|_| panic!("failed {}", args[0]));
                if args.get(1) == Some(&"--format") {
                    assert_eq!(out, "none");
                }
                assert!(markers.iter().all(|secret| !out.contains(secret)));
            }
            assert!(
                !std::fs::read_to_string(state.join(FILE))
                    .unwrap()
                    .contains(&marker)
            );
            run.engine
                .command(&[
                    "exec",
                    cid,
                    "python3",
                    "-I",
                    "-B",
                    "-c",
                    "open('result.txt','w').write('result')",
                ])
                .unwrap();
            let mut pulse = |_| Ok(());
            let preview = run
                .files(
                    Files::Browse { id, hidden: true },
                    &mut pulse,
                    |_| unreachable!(),
                )
                .unwrap();
            assert_eq!(preview.files, 1);
            assert!(!serde_json::to_string(&preview).unwrap().contains(&marker));
            let token = preview.token;
            run.files(Files::Destination { token }, &mut pulse, |_| {
                Grant::open(root.clone())
            })
            .unwrap();
            let out = run
                .files(
                    Files::Commit {
                        token,
                        save_copy: false,
                    },
                    &mut pulse,
                    |_| unreachable!(),
                )
                .unwrap();
            assert!(
                !std::fs::read_to_string(state.join("last-transfer.json"))
                    .unwrap()
                    .contains(&marker)
            );
            assert_eq!(
                std::fs::read_to_string(root.join(out.target).join("result.txt")).unwrap(),
                "result"
            );
        }
    }));
    for id in ids {
        run.apply(Action::Stop { id }).unwrap();
        run.apply(Action::Remove { id }).unwrap();
        let confirm = run.preview(id).unwrap();
        run.apply(Action::Purge { id, confirm }).unwrap();
    }
    run.proxy_key(&vault, 1, &profile, proxy::Intent::Remove, |_, _, _| {
        Ok(None)
    })
    .unwrap();
    assert!(
        !vault
            .reference(&proxy::account(run.book.generation, 1, &profile))
            .unwrap()
    );
    result.unwrap();
}

#[test]
fn denied_expired_cancelled_and_failed_changes_preserve_the_original() {
    let (_dir, mut run) = fixture();
    let v = Memory::default();
    let key = b"synthetic-safe-original";
    v.put("", key, false).unwrap();
    let review = Op::Review {
        change: Change::Replace,
    };
    let prepare = |run: &mut Runtime<Fake>| Op::Confirm {
        token: op(run, &v, slot(), review, None)
            .unwrap()
            .confirm
            .unwrap()
            .0,
    };
    let expired = prepare(&mut run);
    run.credential_review.as_mut().unwrap().issued -= Duration::from_secs(31);
    assert!(matches!(
        op(&mut run, &v, slot(), expired, None),
        Err(Fault::Stale)
    ));
    let cancelled = prepare(&mut run);
    assert!(matches!(
        op(&mut run, &v, slot(), cancelled, None),
        Err(Fault::Cancelled)
    ));
    let invalid = prepare(&mut run);
    assert!(matches!(
        op(&mut run, &v, slot(), invalid, Some(b"bad")),
        Err(Fault::Invalid)
    ));
    let wrong = prepare(&mut run);
    let other = SecretRef::new(Workspace::Scratch, Purpose::Code);
    assert!(matches!(
        op(&mut run, &v, other, wrong, None),
        Err(Fault::Stale)
    ));
    assert!(v.read("").unwrap().unwrap().as_slice() == key);
    let valid = prepare(&mut run);
    let next = b"synthetic-new-canary";
    assert_eq!(
        op(&mut run, &v, slot(), valid, Some(next)).unwrap().status,
        describe(Some(next))
    );
    let delivery = Op::Review {
        change: Change::Check { id: 17 },
    };
    let token = op(&mut run, &v, slot(), delivery, None)
        .unwrap()
        .confirm
        .unwrap()
        .0;
    run.apply(Action::Stop { id: 17 }).unwrap();
    assert!(matches!(
        op(&mut run, &v, slot(), Op::Confirm { token }, None),
        Err(Fault::Stale)
    ));
    assert!(matches!(
        op(&mut run, &v, slot(), delivery, None),
        Err(Fault::Denied)
    ));
}

#[test]
fn locked_keychain_and_missing_sandbox_cannot_start_a_session() {
    struct Locked;
    impl Vault for Locked {
        fn read(&self, _: &str) -> ResultOf<Option<Key>> {
            Err(Fault::Locked)
        }
        fn put(&self, _: &str, _: &[u8], _: bool) -> ResultOf<()> {
            panic!("unexpected write")
        }
        fn delete(&self, _: &str) -> ResultOf<()> {
            panic!("unexpected delete")
        }
    }
    let (_dir, mut run) = fixture();
    for (id, error) in [(17, Fault::Locked), (999, Fault::Denied)] {
        let review = Op::Review {
            change: Change::Check { id },
        };
        assert!(
            matches!(run.credential(&Locked,slot(),review,|_,_| unreachable!(),&mut|| false),Err(e) if e==error)
        );
        assert!(run.credential_review.is_none());
    }
}

#[test]
fn noisy_failure_and_cancelled_worker_leave_only_fixed_results() {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear().args([
        "-I",
        "-B",
        "-c",
        r#"import sys
payload=sys.stdin.buffer.read()
sys.stderr.buffer.write(b'Authorization: ' + payload)
sys.stdout.buffer.write(payload)
raise ValueError(payload)"#,
    ]);
    let key = b"synthetic-secret-to-drop";
    assert_eq!(
        deliver(&mut cmd, key, &mut || false),
        Err(Fault::Unavailable)
    );
    let mut sleep = Command::new("/usr/bin/python3");
    sleep
        .env_clear()
        .args(["-I", "-c", "import time; time.sleep(6)"]);
    let mut polls = 0;
    let started = Instant::now();
    assert_eq!(
        deliver(&mut sleep, key, &mut || {
            polls += 1;
            polls > 1
        }),
        Err(Fault::Cancelled)
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn formatted_diagnostics_never_relay_worker_bytes() {
    // Run the real noisy fixtures in a child so an accidental inheritance of
    // stdout or stderr fails even if the outer test harness captures output.
    let out=Command::new(std::env::current_exe().unwrap())
        .args(["--exact","local::credentials::tests::key_delivery_uses_only_stdin_and_discards_all_output",
        "local::credentials::tests::noisy_failure_and_cancelled_worker_leave_only_fixed_results","--nocapture"])
        .output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("2 passed"));
    for stream in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(stream);
        for fragment in [
            "synthetic-",
            "Authorization:",
            "nested",
            "@example.test",
            "Traceback",
        ] {
            assert!(!text.contains(fragment));
        }
    }
}

#[test]
fn empty_installation_keeps_the_same_reference_after_restart_without_replaying_approval() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let mut run = Runtime::open(&path, Fake::default()).unwrap();
    let v = Memory::default();
    let preview = op(
        &mut run,
        &v,
        slot(),
        Op::Review {
            change: Change::Add,
        },
        None,
    )
    .unwrap();
    let token = preview.confirm.unwrap().0;
    op(
        &mut run,
        &v,
        slot(),
        Op::Confirm { token },
        Some(b"synthetic-first-install"),
    )
    .unwrap();
    let account = slot().account(run.book.generation);
    let confirm = op(
        &mut run,
        &v,
        slot(),
        Op::Review {
            change: Change::Revoke,
        },
        None,
    )
    .unwrap()
    .confirm
    .unwrap()
    .0;
    drop(run);
    let mut restored = Runtime::open(&path, Fake::default()).unwrap();
    assert_eq!(slot().account(restored.book.generation), account);
    assert!(matches!(
        op(
            &mut restored,
            &v,
            slot(),
            Op::Confirm { token: confirm },
            None
        ),
        Err(Fault::Stale)
    ));
    assert!(v.read("").unwrap().is_some());
}

fn proxy_fixture(run: &mut Runtime<impl Engine>) -> network::Profile {
    let profile = network::Profile {
        mode: network::Mode::HttpProxy,
        endpoint: "https://proxy.example.test:443".into(),
        secret: Some(network::SecretRef::Proxy),
        ..Default::default()
    };
    assert_eq!(run.save_profile(0, profile.clone()), Ok(1));
    profile
}

#[test]
fn network_proxy_key_binds_an_explicit_action_to_the_saved_origin() {
    use super::proxy::Intent;
    use network::Problem;
    let (_dir, mut run) = fixture();
    let profile = proxy_fixture(&mut run);
    let vault = Memory::default();
    let set = |p: &network::Profile, bytes: &[u8]| {
        run.proxy_key(&vault, 1, p, Intent::Store, |_, _, _| {
            Ok(Some(Zeroizing::new(bytes.to_vec())))
        })
    };
    let read = || {
        run.proxy_key(&vault, 1, &profile, Intent::Test, |p, r, intent| {
            assert_eq!(p, profile.endpoint);
            assert_eq!(r, 1);
            assert_eq!(intent, Intent::Test);
            Ok(None)
        })
    };
    assert!(matches!(read(), Err(Problem::MissingCredential)));
    for rejected in [
        &b"no-password"[..],
        b"name:",
        b":password",
        b"u:p\r\n",
        b"u:p\0",
        &[b'x'; 513],
    ] {
        assert!(matches!(
            set(&profile, rejected),
            Err(Problem::InvalidCredential)
        ));
        assert!(vault.0.borrow().is_none());
    }
    let mut changed = profile.clone();
    changed.endpoint = "https://other.example.test:443".into();
    assert!(matches!(
        run.proxy_key(&vault, 1, &changed, Intent::Test, |_, _, _| panic!()),
        Err(Problem::Stale)
    ));
    assert!(matches!(
        run.proxy_key(&vault, 0, &profile, Intent::Test, |_, _, _| panic!()),
        Err(Problem::Stale)
    ));
    assert!(set(&profile, b"user:private-marker").unwrap().is_none());
    assert!(matches!(
        run.proxy_key(&vault, 1, &profile, Intent::Remove, |_, _, _| Err(
            Fault::Cancelled
        )),
        Err(Problem::Cancelled)
    ));
    assert!(read().unwrap().unwrap().as_slice() == b"user:private-marker");
    set(&profile, b"new:replacement").unwrap();
    assert!(read().unwrap().unwrap().as_slice() == b"new:replacement");
    assert!(
        run.proxy_key(&vault, 1, &profile, Intent::Remove, |_, _, _| Ok(None))
            .unwrap()
            .is_none()
    );
    assert!(matches!(read(), Err(Problem::MissingCredential)));
    assert!(
        !serde_json::to_string(&run.book)
            .unwrap()
            .contains("private-marker")
    );
}

#[test]
fn network_proxy_key_accounts_are_separate_from_providers_and_revisions() {
    let (_dir, mut run) = fixture();
    let profile = proxy_fixture(&mut run);
    let account = proxy::account(1, 1, &profile);
    assert_ne!(account, proxy::account(1, 2, &profile));
    assert_ne!(account, proxy::account(2, 1, &profile));
    assert_ne!(account, slot().account(1));
    let changed = network::Profile {
        endpoint: "https://other.example.test:443".into(),
        ..profile
    };
    assert_ne!(account, proxy::account(1, 1, &changed));
    assert!(!account.contains("proxy.example.test"));
}

#[test]
fn proxy_edits_reject_changes_while_the_secure_dialog_is_open() {
    let (_dir, mut run) = fixture();
    let profile = proxy_fixture(&mut run);
    let vault = Memory::default();
    for intent in [proxy::Intent::Store, proxy::Intent::Remove] {
        for previous in [None, Some(Key::new(b"user:original".to_vec()))] {
            vault.0.replace(previous);
            let result = run.proxy_key(&vault, 1, &profile, intent, |_, _, _| {
                vault.0.replace(Some(Key::new(b"user:concurrent".to_vec())));
                Ok((intent == proxy::Intent::Store).then(|| Key::new(b"user:edited".to_vec())))
            });
            assert!(matches!(result, Err(network::Problem::Stale)));
            assert!(vault.0.borrow().as_ref().unwrap().as_slice() == b"user:concurrent");
        }
    }
}

#[test]
fn desktop_never_receives_an_offline_key_even_without_a_command_journal() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    run.apply(Action::Create {
        id: 71,
        profile: 0,
        name: Workspace::Studio,
        template: Template::Desktop,
    })
    .unwrap();
    let vault = Memory::default();
    vault
        .put("test", b"synthetic-key-for-a-test", false)
        .unwrap();
    let page = op(&mut run, &vault, slot(), Op::Show, None).unwrap();
    assert_eq!(page.affected.len(), 1);
    assert!(!page.affected[0].eligible);
    let check = Op::Review {
        change: Change::Check { id: 71 },
    };
    assert!(matches!(
        op(&mut run, &vault, slot(), check, None),
        Err(Fault::Denied)
    ));
    assert!(run.credential_review.is_none());
}
