use super::test_driver::Driver;
use super::*;
use crate::{local::tests::Fake, tests::visible};

#[test]
fn selecting_a_new_revision_returns_from_settings_to_the_wizard() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = Driver::start(&dir.path().join("state"), Fake::default());
    d.step("Settings");
    d.step("Network settings");
    d.click("Direct");
    d.step("Save revision");
    d.step("Use for next sandbox");
    assert_eq!(d.client.next.0, 1);
    assert!(visible(&d.ctx, "Review sandbox"));
    d.step("Review sandbox");
    assert!(visible(&d.ctx, "Create sandbox"));
}

#[test]
fn invalid_host_fields_do_not_offer_a_key_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = Driver::start(&dir.path().join("state"), Fake::default());
    d.step("Hosts");
    d.click("Add SSH host");
    assert!(!visible(&d.ctx, "Review host key"));
    assert!(visible(
        &d.ctx,
        "Alias · Start with a letter and use up to 18 letters, digits, dots, dashes or underscores."
    ));
}

#[test]
fn cancelled_host_checks_cannot_publish_a_fingerprint_or_enter_a_connection() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = Driver::start(&dir.path().join("state"), Fake::default());
    d.step("Hosts");
    d.click("Add SSH host");
    d.client.targets.edit(
        0,
        remote::Draft {
            alias: "Lab".into(),
            host: "127.0.0.1".into(),
            user: "fixture".into(),
            port: 1,
            ..Default::default()
        },
    );
    d.ctx.frame(&mut d.target, &mut d.client);
    d.click("Review host key");
    assert!(visible(&d.ctx, "Cancel check"));
    d.click("Cancel check");
    d.respond();
    assert_eq!(
        d.client.state.hosts.as_ref().unwrap().fault,
        Some(remote::Fault::Cancelled)
    );
    assert_eq!(d.client.targets.active, 0);
    assert!(!visible(&d.ctx, "Confirm verified key"));
    assert!(!dir.path().join("state/hosts.json").exists());
}

#[test]
fn network_reports_go_stale_and_profile_impact_comes_from_the_controller() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = Driver::start(&dir.path().join("state"), Fake::default());
    d.step("Review sandbox");
    d.step("Create sandbox");
    let id = d.run.book.items[0].id;
    d.step("Route r0");
    d.step("Test on Mac");
    assert!(visible(&d.ctx, "Offline · No network request"));
    d.click("Direct");
    assert!(visible(
        &d.ctx,
        "Check out of date · Test the edited settings again"
    ));
    assert!(!visible(&d.ctx, "Offline · No network request"));
    assert!(visible(&d.ctx, &format!("Keeps r0 · {id:016x}")));
    d.step("Save revision");
    assert_eq!(d.run.book.items[0].profile, 0);
    assert_eq!(d.run.book.items[0].phase, Phase::Running);
}

#[test]
fn rejected_proxy_urls_never_become_visible_or_persist_in_drafts() {
    for remote in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut d = Driver::start(&dir.path().join("state"), Fake::default());
        if remote {
            d.step("Hosts");
            d.click("Add SSH host");
            d.click("Target HTTP proxy");
        } else {
            d.step("Network settings");
            d.click("HTTP proxy");
            d.click("Proxy address");
        }
        d.ctx.input.text = "https://caller:proxy-canary@example.test:443".into();
        for _ in 0..3 {
            d.ctx.frame(&mut d.target, &mut d.client);
            for (_, node) in d.ctx.accessibility().nodes {
                for value in [node.label(), node.value()].into_iter().flatten() {
                    assert!(
                        !value.contains("proxy-canary"),
                        "proxy password reached the view"
                    );
                }
            }
        }
        let endpoint = if remote {
            d.client.targets.draft().proxy
        } else {
            d.client
                .state
                .settings
                .as_ref()
                .unwrap()
                .draft
                .endpoint
                .clone()
        };
        assert!(endpoint.is_empty());
        if remote {
            assert!(visible(&d.ctx, "Use direct checks"));
            assert!(!visible(&d.ctx, "Review host key"));
        }
        assert!(d.run.book.profiles.is_empty());
    }
}

fn credential_step(
    d: &mut Driver<Fake>,
    vault: &credentials::Memory,
    label: &str,
    entry: Option<&str>,
) {
    d.click(label);
    let req = ipc::receive::<Request>(&d.controller).unwrap();
    assert!(req.request > d.last);
    assert_eq!(req.grant, d.client.grant);
    assert_eq!(req.context, 0);
    d.last = req.request;
    let Action::Credential { slot, op } = req.action else {
        panic!()
    };
    assert!(
        !serde_json::to_string(&req)
            .unwrap()
            .contains("test-canary-")
    );
    keys::reply_with(
        &d.controller,
        &mut d.run,
        req,
        slot,
        op,
        Ok(vault),
        |_, change| {
            match change {
                credentials::Change::Add | credentials::Change::Replace => assert!(entry.is_some()),
                _ => assert!(entry.is_none()),
            }
            Ok(entry.map(|s| credentials::Key::new(s.as_bytes().to_vec())))
        },
    )
    .unwrap();
    d.ctx.frame(&mut d.target, &mut d.client);
    assert!(
        !serde_json::to_string(&d.client.state)
            .unwrap()
            .contains("test-canary-")
    );
    for (_, node) in d.ctx.accessibility().nodes {
        for value in [node.value(), node.label()].into_iter().flatten() {
            assert!(!value.contains("test-canary-"));
        }
    }
}

#[test]
fn key_management_through_the_wizard_keeps_secret_values_out_of_exported_diagnostics() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");
    let mut d = Driver::start(&root, Fake::default());
    let vault = credentials::Memory::default();
    d.step("Settings");
    for (label, input) in [
        ("Credentials", None),
        ("Add key", None),
        ("Continue to Keychain", Some("test-canary-first-offline")),
        ("Replace key", None),
        ("Confirm replacement", Some("test-canary-second-offline")),
    ] {
        credential_step(&mut d, &vault, label, input);
    }
    d.step("Back to sandboxes");
    d.step("Network settings");
    d.click("Direct");
    d.click("Claude API");
    d.step("Save revision");
    d.step("Use for next sandbox");
    d.step("Review sandbox");
    d.step("Create sandbox");
    let id = d.run.book.items[0].id;
    assert_eq!(d.run.book.items[0].profile, 1);
    d.step("Settings");
    credential_step(&mut d, &vault, "Credentials", None);
    credential_step(&mut d, &vault, "Review revocation", None);
    assert!(visible(&d.ctx, &format!("Studio · {id:016x} · Profile r1")));
    credential_step(&mut d, &vault, "Confirm revocation", None);
    assert!(visible(&d.ctx, "No key stored"));
    d.step("Back to sandboxes");
    d.step("Diagnostics");
    d.step("Preview report");
    let total = d
        .client
        .state
        .diagnostics
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .total;
    assert!(total as usize > doctor::PAGE);
    d.step("Older");
    d.step("Newer");
    d.step("Save locally");
    let report = std::fs::read_to_string(root.join("diagnostics-v1.json")).unwrap();
    let data: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert_eq!(data["events"].as_array().unwrap().len(), total as usize);
    assert!(!report.contains("test-canary-"));
    assert!(!report.contains("Fingerprint"));
    for entry in std::fs::read_dir(&root).unwrap().flatten() {
        if entry.path().is_file() {
            let bytes = std::fs::read(entry.path()).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("test-canary-"));
        }
    }
    assert_eq!(d.run.book.items[0].phase, Phase::Running);
}

#[test]
fn switching_pages_discards_unreviewed_host_data() {
    let temp = tempfile::tempdir().unwrap();
    let mut d = Driver::start(&temp.path().join("state"), Fake::default());
    d.step("Settings");
    d.step("Hosts");
    d.click("Add SSH host");
    d.client.targets.edit(
        0,
        remote::Draft {
            host: "example.test".into(),
            ..Default::default()
        },
    );
    d.step("Sandboxes");
    assert!(d.client.targets.draft().host.is_empty());
    d.step("Hosts");
    assert!(visible(&d.ctx, "Add SSH host"));
}
