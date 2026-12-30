use super::super::grant::Scope;
use super::*;
use crate::{
    tests::{click, visible},
    view::theme,
};
use cpui::{Context, Offscreen, Shortcut};
fn preview(active: bool) -> Screen {
    let scope = Scope {
        owner: 42,
        target: 0,
        revision: 1,
        sandbox: 23,
        instance: 45,
        session: 67,
    };
    let stamp = Stamp {
        scope,
        frame: 1,
        size: Size::Standard,
        challenge: (!active).then_some([4, 9]),
        input: active.then_some([5, 6]),
        remaining: 232000,
        input_remaining: if active { 59999 } else { 0 },
    };
    Screen::decode(Frame {
        stamp,
        pixels: vec![0x3c; stamp.size.bytes()],
    })
    .unwrap()
}
#[test]
fn a_view_starts_read_only_and_neither_paste_nor_a_guest_key_can_press_a_host_button() {
    let (_, side) = UnixStream::pair().unwrap();
    let mut app = Viewer::new(side, || true);
    app.boot = None;
    app.screen = Some(preview(false));
    let mut ctx = Context::new(theme());
    let mut target = Offscreen::new(800., 640., 1.).unwrap();
    ctx.frame(&mut target, &mut app);
    for label in [
        "Read only",
        "Allow input",
        "Detach",
        "Linux desktop",
        "This Mac",
        "1024x640",
    ] {
        assert!(visible(&ctx, label), "missing {label}")
    }
    ctx.input.push_key(Key::Tab);
    ctx.frame(&mut target, &mut app);
    ctx.input.push_key(Key::Enter);
    ctx.input.text.push_str("synthetic-host-clipboard");
    ctx.input.shortcuts.push(Shortcut::command('v'));
    let out = ctx.frame(&mut target, &mut app);
    assert!(!out.quit && out.clipboard.is_none() && out.file_dialog.is_none());
    assert!(app.pending.is_none() && !app.wanted);
    click(&mut ctx, &mut target, &mut app, "Allow input");
    assert!(matches!(app.pending, Some(Op::Acquire { .. })));
    app.pending = None;
    app.screen = Some(preview(true));
    ctx.frame(&mut target, &mut app);
    assert!(visible(&ctx, "Release input"));
    ctx.input.dropped.push("/tmp/fencel-fake-drop".into());
    ctx.input.text = "synthetic-paste".into();
    ctx.input.shortcuts.push(Shortcut::command('v'));
    let out = ctx.frame(&mut target, &mut app);
    assert!(
        app.pending.is_none() && !out.quit && out.clipboard.is_none() && out.file_dialog.is_none()
    );
    ctx.input.shortcuts.push(Shortcut::new('a'));
    ctx.frame(&mut target, &mut app);
    assert!(matches!(app.pending, Some(Op::Input { .. })));
    ctx.input.push_key(Key::Escape);
    ctx.frame(&mut target, &mut app);
    assert!(matches!(app.pending, Some(Op::Release {})) && !app.wanted);
}
#[test]
fn focus_loss_and_resize_discard_unacknowledged_input() {
    for focus in [false, true] {
        let (_, side) = UnixStream::pair().unwrap();
        let mut app = Viewer::new(side, || true);
        app.boot = None;
        app.wanted = true;
        app.screen = Some(preview(true));
        let mut ctx = Context::new(theme());
        let mut target = Offscreen::new(800., 640., 1.).unwrap();
        ctx.frame(&mut target, &mut app);
        ctx.input.shortcuts.push(Shortcut::new('z'));
        ctx.frame(&mut target, &mut app);
        assert!(matches!(app.pending, Some(Op::Input { .. })));
        if focus {
            click(&mut ctx, &mut target, &mut app, "800x600");
            assert!(matches!(
                app.pending,
                Some(Op::Resize {
                    size: Size::Small,
                    ..
                })
            ));
        } else {
            app.focus = || false;
            ctx.frame(&mut target, &mut app);
            assert!(matches!(app.pending, Some(Op::Release {})));
        }
        assert!(!app.wanted);
        app.disconnect();
        ctx.frame(&mut target, &mut app);
        assert!(app.screen.is_none() && visible(&ctx, "Desktop disconnected"));
        assert!(!visible(&ctx, "Allow input") && !visible(&ctx, "Linux desktop"));
    }
}
#[test]
#[ignore = "disposable ARM64 Desktop image and real Docker. Never save pixels"]
fn live_cpui_window_controls() {
    use super::super::live::{exec, fixture, wait_detach};
    fixture(|run, id| {
        let mut ctx = Context::new(theme());
        let mut target = Offscreen::new(800., 640., 1.).unwrap();
        let mut app = Viewer::new(run.bind_desktop(id).unwrap(), || true);
        macro_rules! wait {
            ($check:expr) => {{
                let start = Instant::now();
                loop {
                    let out = ctx.frame(&mut target, &mut app);
                    assert!(
                        out.clipboard.is_none()
                            && out.file_dialog.is_none()
                            && out.open_windows.is_empty()
                    );
                    if $check {
                        break;
                    }
                    assert!(
                        !visible(&ctx, "Desktop disconnected"),
                        "unexpected disconnect at {}",
                        line!()
                    );
                    assert!(
                        start.elapsed() < Duration::from_secs(9),
                        "timeout at {}",
                        line!()
                    );
                    std::thread::sleep(Duration::from_millis(8));
                }
            }};
        }
        macro_rules! button {
            ($label:expr) => {{
                wait!(visible(&ctx, $label));
                click(&mut ctx, &mut target, &mut app, $label);
            }};
        }
        macro_rules! next {
            () => {{
                let frame = app.screen.as_ref().unwrap().stamp.frame;
                wait!(
                    app.screen
                        .as_ref()
                        .is_some_and(|s| s.stamp.frame >= frame + 2)
                );
            }};
        }
        wait!(visible(&ctx, "Read only"));
        exec(
            run,
            id,
            "timeout 2 xdotool search --sync --onlyvisible --name 'Fencel workspace' windowactivate --sync; printf guest-canary | xclip -selection clipboard -i >/dev/null 2>&1",
        );
        next!();
        let colors = || "xdotool getactivewindow getwindowname";
        assert!(exec(run, id, colors()).contains("Fencel workspace"));
        let before = target.snapshot().pixels.to_vec();
        let region = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| n.label() == Some("Linux desktop"))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let mut variances = std::collections::HashSet::new();
        for y in region.y0 as usize..region.y1 as usize {
            for x in region.x0 as usize..region.x1 as usize {
                variances.insert(before[y * 800 + x]);
            }
        }
        assert!(variances.len() > 32);
        ctx.input.shortcuts.push(Shortcut::new(Key::Tab).alt());
        next!();
        assert!(exec(run, id, colors()).contains("Fencel workspace"));
        button!("Allow input");
        wait!(visible(&ctx, "Release input"));
        button!("Alt+Tab");
        next!();
        assert_eq!(exec(run, id, colors()), "xterm");
        let after = target.snapshot();
        assert!(
            before
                .iter()
                .zip(&after.pixels)
                .filter(|(a, b)| a != b)
                .count()
                > 4000
        );
        let host = tempfile::tempdir().unwrap();
        let file = host.path().join("host-canary.txt");
        std::fs::write(&file, b"host-file").unwrap();
        ctx.input.dropped.push(file.clone());
        ctx.input.text = "synthetic-host-paste".into();
        ctx.input.shortcuts.push(Shortcut::command('v'));
        next!();
        assert_eq!(
            "guest-canary",
            exec(run, id, "xclip -selection clipboard -o")
        );
        exec(
            run,
            id,
            "test ! -e host-canary.txt; test ! -e /var/run/docker.sock",
        );
        // A real focused guest shell sees only the bounded hardware-key events.
        ctx.input
            .shortcuts
            .extend("echo ".chars().map(Shortcut::new));
        ctx.input.shortcuts.push(Shortcut::new('q').shift());
        ctx.input.shortcuts.push(Shortcut::new('.').shift());
        ctx.input
            .shortcuts
            .extend("test.txt".chars().map(Shortcut::new));
        ctx.input.shortcuts.push(Shortcut::new(Key::Enter));
        next!();
        assert_eq!("Q", exec(run, id, "cat test.txt"));
        assert_eq!(std::fs::read(&file).unwrap(), b"host-file");
        assert_eq!(std::fs::read_dir(host.path()).unwrap().count(), 1);
        // Click the exposed part of the real browser, beyond the terminal.
        let (x, y) = (
            region.x0 + (region.x1 - region.x0) * 0.65,
            region.y0 + (region.y1 - region.y0) * 0.55,
        );
        ctx.input.pointer = Some((x as f32, y as f32));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.input.scroll = 10.;
        next!();
        assert!(exec(run, id, colors()).contains("Fencel workspace"));
        button!("800x600");
        wait!(
            app.screen
                .as_ref()
                .is_some_and(|s| s.stamp.size == Size::Small && s.stamp.input.is_none())
        );
        assert!(visible(&ctx, "Read only"));
        button!("Allow input");
        wait!(visible(&ctx, "Release input"));
        app.focus = || false;
        wait!(visible(&ctx, "Read only"));
        app.focus = || true;
        button!("Allow input");
        wait!(visible(&ctx, "Release input"));
        ctx.input.push_key(Key::Escape);
        wait!(visible(&ctx, "Read only"));
        button!("Detach");
        wait_detach(run);
        let first_history = serde_json::to_string(&run.book).unwrap();
        for marker in [
            "host-canary",
            "synthetic-host-paste",
            "guest-canary",
            "test.txt",
        ] {
            assert!(!first_history.contains(marker))
        }
        app = Viewer::new(run.bind_desktop(id).unwrap(), || true);
        wait!(visible(&ctx, "Read only"));
        assert_eq!("Q", exec(run, id, "cat test.txt"));
        assert_eq!(
            "guest-canary",
            exec(run, id, "xclip -selection clipboard -o")
        );
        assert!(app.pending.is_none());
        run.apply(crate::local::Action::Stop { id }).unwrap();
        wait!(visible(&ctx, "Desktop disconnected"));
        assert!(app.screen.is_none());
    })
}
