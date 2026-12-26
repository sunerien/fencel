use super::*;
use cpui::{Context, Key, Offscreen};

struct Screen {
    app: Demo,
    ctx: Context,
    target: Offscreen,
}

impl Screen {
    fn new(width: f32, height: f32) -> Self {
        let mut screen = Self {
            app: Demo::default(),
            ctx: Context::new(Theme {
                motion: 0.,
                ..theme()
            }),
            target: Offscreen::new(width, height, 1.).unwrap(),
        };
        screen.frame();
        screen
    }

    fn frame(&mut self) {
        self.ctx.frame(&mut self.target, &mut self.app);
    }

    fn visible(&self, name: &str) -> bool {
        self.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(name))
    }

    fn click(&mut self, name: &str) {
        let b = self
            .ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| n.label() == Some(name))
            .unwrap_or_else(|| panic!("Missing {name}"))
            .1
            .bounds()
            .unwrap();
        self.ctx.input.pointer = Some((((b.x0 + b.x1) / 2.) as f32, ((b.y0 + b.y1) / 2.) as f32));
        self.ctx.input.pressed = true;
        self.ctx.input.down = true;
        self.frame();
        self.ctx.input.down = false;
        self.ctx.input.released = true;
        self.frame();
        self.frame();
    }

    fn steps(&mut self, names: &[&str]) {
        for name in names {
            self.click(name);
        }
    }

    fn running() -> Self {
        let mut s = Self::new(1040., 720.);
        s.steps(&[
            "Check environment",
            "New sandbox",
            "Create sandbox",
            "Finish setup",
            "Open desktop",
        ]);
        s
    }
}

#[test]
fn keyboard_and_failed_preflight_at_minimum_size() {
    let mut s = Screen::new(800., 640.);
    for key in [Key::Tab, Key::Enter] {
        s.ctx.input.keys.push(key);
        s.frame();
    }
    s.frame();
    s.steps(&["New sandbox", "Simulate proxy failure"]);
    assert!(!s.visible("Open desktop"));
    assert!(!s.visible("Create sandbox"));
    s.steps(&["Fix and recheck", "Create sandbox", "Finish setup"]);
    assert!(s.visible("Open desktop"));
}

#[test]
fn disconnect_revokes_input_and_preserves_work() {
    let mut s = Screen::running();
    s.steps(&[
        "Grant input",
        "Browser",
        "Claude Code",
        "Start demo task",
        "Desktop",
        "Grant input",
        "Disconnect",
        "Reconnect",
    ]);
    assert!(s.visible("Grant input"));
    assert!(!s.visible("Release input"));
    s.steps(&["Claude Code", "Cancel task"]);
    assert!(!s.visible("Cancel task"));
}

#[test]
fn api_requires_credentials_and_never_replays_on_reconnect() {
    let mut s = Screen::running();
    s.click("API session");
    assert!(!s.visible("Send demo message"));
    s.steps(&[
        "Select demo key",
        "Send demo message",
        "Disconnect",
        "Reconnect",
        "Cancel task",
    ]);
    assert!(!s.visible("Cancel task"));
    s.steps(&["Disconnect", "Reconnect"]);
    assert!(s.visible("Send demo message"));
}

#[test]
fn export_survives_stop_and_removal_until_confirmed_purge() {
    let mut s = Screen::running();
    s.steps(&["Files", "Preview export", "Export copy", "Stop sandbox"]);
    assert!(!s.visible("Delete permanently"));
    s.steps(&[
        "Remove environment",
        "Confirm removal",
        "Preview export",
        "Back",
        "Delete workspace",
        "Keep files",
    ]);
    assert!(s.visible("Preview export"));
    s.steps(&["Delete workspace", "Delete permanently"]);
    assert!(s.visible("New sandbox"));
    assert!(!s.visible("Preview export"));
}

#[test]
fn preparation_can_be_cancelled_before_desktop_start() {
    let mut s = Screen::new(800., 640.);
    s.steps(&["Check environment", "New sandbox", "Create sandbox"]);
    assert!(!s.visible("Open desktop"));
    s.steps(&[
        "Cancel creation",
        "Create sandbox",
        "Finish setup",
        "Open desktop",
    ]);
    assert!(!s.visible("Create sandbox"));
    s.click("Browser");
    assert!(!s.app.browser);
    s.steps(&["Grant input", "Browser"]);
    assert!(s.app.browser);
}
