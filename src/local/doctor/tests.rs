use super::*;
use network::{Problem, Stage};
#[test]
fn classified_examples_never_echo_input() {
    for (msg, expected) in [
        ("permission denied: CANARY", Code::Denied),
        ("cannot connect to CANARY", Code::Unavailable),
        ("no space left on device CANARY", Code::StorageFull),
    ] {
        assert_eq!(docker::doctor_failure(msg.as_bytes()), expected);
    }
    for (problem, stage, hint) in [
        (Problem::DnsFailure, Stage::Dns, "DNS"),
        (Problem::ProxyAuthRequired, Stage::Connect, "407"),
        (Problem::Certificate, Stage::Tls, "CA"),
    ] {
        let mut checks = Checks::default();
        checks.route(
            Ok(network::Report {
                durations: Default::default(),
                code: network::Finding::Failure(problem),
                attempt: 1,
                passed: vec![],
                failed: Some(stage),
                status: None,
            }),
            Instant::now(),
        );
        let row = checks
            .0
            .iter()
            .find(|c| c.status == Status::Fail && c.code == Finding::Network(problem))
            .unwrap();
        assert!(row.code.hint().contains(hint));
    }
}
#[test]
fn default_is_passive_and_separates_connectivity_from_auth() {
    let mut c = Checks::base(0, false);
    c.passive(&network::Profile::default(), false);
    assert!(
        c.0.iter()
            .any(|r| r.code == Finding::ModelAuth && r.status == Status::Skipped)
    );
    assert!(
        !c.0.iter()
            .any(|r| r.code == Finding::Endpoint && r.status == Status::Pass)
    );
    let mut c = Checks::default();
    c.route(
        Ok(network::Report {
            durations: Default::default(),
            code: network::Finding::Reachable,
            attempt: 1,
            passed: vec![Stage::Dns, Stage::Tcp, Stage::Tls, Stage::Endpoint],
            failed: None,
            status: Some(401),
        }),
        Instant::now(),
    );
    assert!(
        c.0.iter()
            .any(|r| r.code == Finding::Endpoint && r.status == Status::Pass)
    );
}
#[test]
fn report_uses_only_public_versions() {
    let mut c = Checks::default();
    c.engine_info("29.5.2-CANARY/linux/aarch64/2", false, Instant::now())
        .unwrap();
    assert!(!serde_json::to_string(&c).unwrap().contains("CANARY"));
    assert!(
        c.engine_info("CANARY/linux/amd64/1", false, Instant::now())
            .is_err()
    );
}

#[test]
fn frozen_export_requires_review_and_never_reads_credential_or_workspace_files() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state");
    let store = Store::open(&path).unwrap();
    std::fs::write(path.join("network-ca.pem"), "CANARY").unwrap();
    std::fs::write(path.join("response-secret"), "CANARY").unwrap();
    let mut service = Service::default();
    assert!(service.page(Op::Export { token: 2 }, Some(&store)).is_err());
    service.record(7, 0, Checks::base(7, true), None, false);
    events::Trace::new(7, 1).finish(
        &store,
        events::Kind::Disconnect,
        None,
        None,
        None,
        Some(events::Error::Ssh(remote::Fault::Stale)),
    );
    let p = service.page(Op::Preview, Some(&store)).unwrap();
    let token = p.token.unwrap();
    assert!(!path.join("diagnostics-v1.json").exists());
    events::Trace::new(7, 2).finish(&store, events::Kind::Transfer, None, None, None, None);
    service.page(Op::Export { token }, Some(&store)).unwrap();
    assert!(service.page(Op::Export { token }, Some(&store)).is_err());
    let raw = std::fs::read_to_string(path.join("diagnostics-v1.json")).unwrap();
    assert!(raw.len() < 65536 && !raw.contains("CANARY") && !raw.contains("response-secret"));
    let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(json["events"].as_array().unwrap().len(), 1);
    assert_eq!(json["events"][0]["context_id"], 7);
    assert_eq!(json["schema"], 1);
    assert!(json["checks"][0]["next_step"].is_string());
    std::fs::write(path.join("events-v1.json"), "CANARY").unwrap();
    assert!(service.page(Op::Preview, Some(&store)).is_err());
}

#[test]
fn doctor_connection_requires_selection_and_scrubs_mock_proxy() {
    use crate::local::tests::Fake;
    use std::io::{Read, Write};
    let temp = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&temp.path().join("state"), Fake::default()).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let profile = network::Profile {
        mode: network::Mode::HttpProxy,
        endpoint: format!("http://{}", listener.local_addr().unwrap()),
        budget: network::Budget::Quick,
        ..Default::default()
    };
    let revision = run.save_profile(0, profile).unwrap();
    let check = |deep| Op::Check { revision, deep };
    run.diagnostics(0, false, check(false), &mut || false)
        .unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let cancelled = run
        .diagnostics(0, false, check(true), &mut || true)
        .unwrap();
    assert!(
        cancelled
            .checks
            .0
            .iter()
            .any(|r| r.code == Finding::Cancelled)
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let worker = std::thread::spawn(move || {
        let start = Instant::now();
        let mut stream = loop {
            if let Ok((s, _)) = listener.accept() {
                break s;
            }
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(10))
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut buf = [0; 512];
        let n = stream.read(&mut buf).unwrap();
        assert!(buf[..n].starts_with(b"CONNECT "));
        stream.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authorization: CANARY\r\n\r\n").unwrap();
    });
    let p = run
        .diagnostics(0, false, check(true), &mut || false)
        .unwrap();
    worker.join().unwrap();
    assert!(
        p.checks
            .0
            .iter()
            .any(|r| r.code == Finding::Network(Problem::ProxyAuthRequired))
    );
    assert!(
        p.checks
            .0
            .iter()
            .any(|r| r.code == Finding::Proxy && r.status == Status::Fail)
    );
    let data = serde_json::to_string(&p).unwrap();
    assert!(!data.contains("127.0.0.1") && !data.contains("CANARY"));
}

#[test]
fn canned_outputs_and_model_errors_are_closed_categories() {
    use events::{Error, Kind, api_event};
    for (state, expected) in [
        (api::State::Complete, None),
        (api::State::Model, Some(Error::Model)),
        (api::State::Authentication, Some(Error::Authentication)),
        (
            api::State::Disconnected,
            Some(Error::Response(api::State::Disconnected)),
        ),
    ] {
        let reply = api::Reply {
            cancelling: false,
            session: 43,
            model: "CANARY".into(),
            state,
            http: None,
            request: "nested CANARY".into(),
            input: None,
            output: None,
            cache_creation_input: None,
            cache_read_input: None,
            offset: 0,
            size: 0,
            text: "sensitive CANARY".into(),
        };
        let event = api_event(
            api::Op::Read {
                session: 43,
                offset: 0,
            },
            &Ok(api::Page::Reply(reply)),
        )
        .unwrap();
        assert_eq!(event, (Kind::Response, Some(43), expected));
        assert!(!serde_json::to_string(&event).unwrap().contains("CANARY"));
    }
    assert_eq!(
        api_event(api::Op::Review, &Err(api::Fault::Denied))
            .unwrap()
            .2,
        Some(Error::PolicyDenied)
    );
}

#[test]
fn interrupted_target_skips_all_work_and_rejects_remote_deep_checks() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(
        &dir.path().join("state"),
        crate::local::tests::Fake::default(),
    )
    .unwrap();
    run.book.context = "sensitive-user@CANARY".into();
    let p = run
        .diagnostics(
            81,
            true,
            Op::Check {
                revision: 0,
                deep: false,
            },
            &mut || panic!("no worker"),
        )
        .unwrap();
    assert!(
        p.checks
            .0
            .iter()
            .any(|r| r.code == Finding::Disconnected && r.status == Status::Fail)
    );
    assert!(!serde_json::to_string(&p).unwrap().contains("CANARY"));
    assert!(
        run.diagnostics(
            81,
            true,
            Op::Check {
                revision: 0,
                deep: true
            },
            &mut || panic!("no worker")
        )
        .is_err()
    );
    assert!(
        run.diagnostics(81, true, Op::Preview, &mut || false)
            .is_err()
    );
    run.diagnostics(
        81,
        true,
        Op::Check {
            revision: 0,
            deep: false,
        },
        &mut || panic!("no worker"),
    )
    .unwrap();
    let p = run
        .diagnostics(81, true, Op::Preview, &mut || false)
        .unwrap();
    assert!(
        run.diagnostics(
            0,
            false,
            Op::Export {
                token: p.token.unwrap()
            },
            &mut || false
        )
        .is_err()
    );
}

#[test]
fn oversized_and_expired_reviews_never_publish_or_retry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let store = Store::open(&path).unwrap();
    let mut service = Service::default();
    let mut checks = Checks::default();
    for _ in 0..500 {
        checks.add(
            Location::Controller,
            Finding::Storage,
            Status::Fail,
            Instant::now(),
        )
    }
    service.record(0, 0, checks, None, false);
    let token = service
        .page(Op::Preview, Some(&store))
        .unwrap()
        .token
        .unwrap();
    assert!(service.page(Op::Export { token }, Some(&store)).is_err());
    service.record(0, 0, Checks::default(), None, false);
    let token = service
        .page(Op::Preview, Some(&store))
        .unwrap()
        .token
        .unwrap();
    service.preview.as_mut().unwrap().1 -= std::time::Duration::from_secs(300);
    assert!(service.page(Op::Export { token }, Some(&store)).is_err());
    assert!(!path.join(BUNDLE).exists());
}

#[test]
fn network_proxy_key_check_cannot_send_credentials_or_claim_failure() {
    let mut c = Checks::default();
    let p = network::Profile {
        mode: network::Mode::HttpProxy,
        endpoint: "https://proxy.test:443".into(),
        secret: Some(network::SecretRef::Proxy),
        ..Default::default()
    };
    c.passive(&p, false);
    assert!(
        c.0.iter()
            .any(|r| r.code == Finding::CredentialReference && r.status == Status::Skipped)
    );
    assert!(
        c.0.iter()
            .all(|r| r.code != Finding::ModelAuth || r.status == Status::Skipped)
    );
}

#[test]
fn reachable_proxy_cannot_hide_a_failed_sandbox_policy() {
    for (failure, name) in [
        (Code::IsolationUnavailable, "Isolation"),
        (Code::GatewayUnavailable, "Gateway"),
    ] {
        let mut c = Checks::default();
        c.failure(false, failure, Instant::now());
        c.route(
            Ok(network::Report {
                durations: Default::default(),
                code: network::Finding::Reachable,
                attempt: 1,
                passed: vec![
                    Stage::Dns,
                    Stage::Tcp,
                    Stage::Connect,
                    Stage::Tls,
                    Stage::Endpoint,
                ],
                failed: None,
                status: Some(401),
            }),
            Instant::now(),
        );
        let rows = c.rows();
        assert!(
            rows.iter()
                .any(|v| v["code"] == name && v["status"] == "fail")
        );
        assert!(
            rows.iter()
                .any(|v| v["code"] == "Proxy" && v["status"] == "pass")
        );
    }
}
