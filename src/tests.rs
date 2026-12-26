use super::*;
use cpui::{App, Context, Offscreen};
use std::process::Command;

pub(crate) fn visible(ctx: &Context, name: &str) -> bool {
    ctx.accessibility()
        .nodes
        .iter()
        .any(|(_, n)| n.value() == Some(name) || n.label() == Some(name))
}

pub(crate) fn click(ctx: &mut Context, target: &mut Offscreen, app: &mut impl App, name: &str) {
    let rect = ctx
        .accessibility()
        .nodes
        .into_iter()
        .find(|(_, n)| n.label() == Some(name))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    assert!(rect.y1 <= 640. && rect.x1 <= 800.);
    ctx.input.pointer = Some((
        ((rect.x0 + rect.x1) / 2.) as f32,
        ((rect.y0 + rect.y1) / 2.) as f32,
    ));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(target, app);
    ctx.input.released = true;
    ctx.input.down = false;
    ctx.frame(target, app);
    ctx.frame(target, app);
}

#[test]
fn missing_service_has_recovery_and_no_actions() {
    let mut app = view::Dashboard::new(Err(domain::Code::Unavailable));
    let mut ctx = Context::new(view::theme());
    let mut target = Offscreen::new(800., 640., 1.).unwrap();
    ctx.frame(&mut target, &mut app);
    assert!(visible(&ctx, "Service unavailable"));
    assert!(!visible(&ctx, "Retry connection"));
    assert!(visible(&ctx, "Relaunch Fencel to start a new controller."));
    assert!(!visible(&ctx, "Create sample"));
}

#[test]
fn desktop_round_trip() {
    // The test executable doubles as the child to exercise the actual inherited channel.
    if let Ok(phase) = std::env::var("FENCEL_TEST_PHASE") {
        let mut app = view::Dashboard::new(ipc::Client::inherited());
        let mut ctx = Context::new(view::theme());
        let mut target = Offscreen::new(800., 640., 1.).unwrap();
        ctx.frame(&mut target, &mut app);
        assert!(visible(&ctx, "MOCK MODE"));
        assert!(visible(
            &ctx,
            &format!("Controller v{}", env!("CARGO_PKG_VERSION"))
        ));
        if phase == "first" || phase == "live" {
            assert!(visible(&ctx, "Development"));
            assert!(visible(&ctx, "Claude Code"));
            if phase == "live" {
                click(&mut ctx, &mut target, &mut app, "Claude Code");
                assert!(visible(&ctx, "Claude Code 2.1.358"));
            }
            click(&mut ctx, &mut target, &mut app, "Create sample");
            assert!(visible(&ctx, "Create accepted"));
            if phase == "first" {
                return;
            }
            click(&mut ctx, &mut target, &mut app, "Cancel pull");
            assert!(visible(&ctx, "Cancelled"));
            assert!(visible(&ctx, "Staging reservation released"));
            assert!(!visible(&ctx, "Model ready"));
            click(&mut ctx, &mut target, &mut app, "Retry pull");
            assert!(visible(&ctx, "Operation #2"));
            for _ in 0..80 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                ctx.frame(&mut target, &mut app);
                if visible(&ctx, "Model ready") {
                    break;
                }
            }
        }
        assert!(
            visible(&ctx, "Model ready"),
            "phase {phase} did not reach Model ready, visible labels: {:?}",
            ctx.accessibility()
                .nodes
                .iter()
                .filter_map(|(_, node)| node.label().or_else(|| node.value()))
                .collect::<Vec<_>>()
        );
        assert!(visible(&ctx, "Workspace prepared"));
        for stage in ["Download", "Verification", "Extraction", "Startup"] {
            assert!(visible(&ctx, stage));
        }
        assert!(!visible(&ctx, "Create sample"));
        click(&mut ctx, &mut target, &mut app, "Refresh");
        assert!(visible(&ctx, "Model ready"));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (phase, name) in [
        ("first", "restore"),
        ("reopen", "restore"),
        ("live", "live"),
    ] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "tests::desktop_round_trip"])
            .env("FENCEL_TEST_PHASE", phase);
        assert!(ipc::serve(dir.path().join(name), child).unwrap().success());
        let store = store::Store::open(&dir.path().join(name)).unwrap();
        let saved = store.load().unwrap().unwrap();
        assert_eq!(saved.operation().status, domain::Status::Ready);
        assert_eq!(saved.events.len(), 7);
    }
}

#[test]
fn incompatible_settings_are_preserved_and_retry_rechecks_the_controller() {
    if let Ok(settings) = std::env::var("FENCEL_TEST_SETTINGS") {
        let mut app = view::Dashboard::new(ipc::Client::inherited());
        let mut ctx = Context::new(view::theme());
        let mut target = Offscreen::new(800., 640., 1.).unwrap();
        ctx.frame(&mut target, &mut app);
        assert!(visible(&ctx, "Version mismatch"));
        assert!(visible(&ctx, "INCOMPATIBLE"));
        assert!(!visible(&ctx, "Create sample"));
        assert!(!visible(&ctx, "private-marker"));
        assert_eq!(
            std::fs::read_to_string(&settings).unwrap(),
            r#"{"version":2,"future":"private-marker"}"#
        );
        std::fs::rename(&settings, format!("{settings}.backup")).unwrap();
        click(&mut ctx, &mut target, &mut app, "Retry connection");
        assert!(visible(&ctx, "Create sample"));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private");
    let store = store::Store::open(&path).unwrap();
    let file = path.join("settings.json");
    std::fs::write(&file, r#"{"version":2,"future":"private-marker"}"#).unwrap();
    drop(store);
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "tests::incompatible_settings_are_preserved_and_retry_rechecks_the_controller",
        ])
        .env("FENCEL_TEST_SETTINGS", file);
    assert!(ipc::serve(path, child).unwrap().success());
}
