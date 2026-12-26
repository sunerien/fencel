use super::*;
use cpui::{Context, Key, Offscreen};
use std::sync::{Mutex, MutexGuard};

// CPUI shares one translation catalog across all windows in the process.
static LANGUAGE: Mutex<()> = Mutex::new(());

struct Screen {
    _language: MutexGuard<'static, ()>,
    app: Demo,
    ctx: Context,
    target: Offscreen,
}

impl Screen {
    fn new(width: f32, height: f32) -> Self {
        let guard = LANGUAGE.lock().unwrap_or_else(|err| err.into_inner());
        initialize_language();
        let mut screen = Self {
            _language: guard,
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
            .any(|(_, n)| n.label() == Some(name) || n.value() == Some(name))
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
    for key in [Key::Tab, Key::Tab, Key::Enter] {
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

#[test]
fn keyboard_switches_language_and_keeps_the_wizard_after_a_proxy_error() {
    let mut s = Screen::new(800., 640.);
    assert!(s.visible("Check environment"));
    for key in [Key::Tab, Key::Enter] {
        s.ctx.input.keys.push(key);
        s.frame();
    }
    s.frame();
    assert!(s.visible("检查环境"));
    assert!(s.visible("交互原型  /  模拟数据"));
    assert_eq!(s.ctx.locale(), Locale::zh_cn());
    assert!(!s.visible("Check environment"));
    s.steps(&["检查环境", "新建沙箱", "模拟代理故障", "English"]);
    assert!(s.visible("Fix and recheck"));
    assert_eq!(s.ctx.locale(), Locale::en());
    s.steps(&[
        "Fix and recheck",
        "简体中文",
        "创建沙箱",
        "完成准备",
        "打开桌面",
    ]);
    assert!(s.visible("允许键鼠控制"));
}

#[test]
fn switching_preserves_desktop_input_and_active_sessions() {
    let mut s = Screen::running();
    s.steps(&["Grant input", "Browser", "简体中文"]);
    assert!(s.visible("释放键鼠控制"));
    assert!(s.app.browser);
    s.steps(&["API 会话", "选择演示密钥", "发送演示消息", "English"]);
    assert!(s.visible("Cancel task"));
    assert!(!s.visible("Send demo message"));
    s.steps(&[
        "Disconnect",
        "简体中文",
        "重新连接",
        "取消任务",
        "Claude Code",
        "启动演示任务",
        "English",
        "Finish demo",
    ]);
    assert!(s.visible("Stop sandbox"));
}

#[test]
fn switching_preserves_export_and_confirmation_state_and_survives_purge() {
    let mut s = Screen::running();
    s.steps(&[
        "Files",
        "Preview export",
        "简体中文",
        "导出副本",
        "停止沙箱",
        "移除环境",
        "English",
    ]);
    assert!(!s.visible("Delete permanently"));
    assert!(s.visible("Remove the stopped environment?"));
    s.steps(&[
        "Confirm removal",
        "Delete workspace",
        "简体中文",
        "保留文件",
    ]);
    assert!(s.visible("预览导出"));
    s.steps(&["删除工作区", "永久删除"]);
    assert!(s.visible("新建沙箱"));
    s.click("English");
    assert!(s.visible("New sandbox"));
}

#[test]
fn catalogs_have_matching_messages_and_variables() {
    let problems = translations().check();
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn switching_keeps_nondefault_form_values() {
    let mut s = Screen::new(800., 640.);
    s.steps(&["Check environment", "New sandbox"]);
    s.app.project = 1;
    s.app.network = 1;
    s.app.template = 1;
    s.app.resources = 1;
    s.app.key = 1;
    s.frame();
    s.click("简体中文");
    assert!(!s.visible("模拟代理故障"));
    s.steps(&["创建沙箱", "完成准备", "打开桌面"]);
    assert!(s.visible("orbit-docs"));
    assert!(s.visible("Linux 桌面 · Python    /    直连    /    4 CPU · 8 GB"));
    s.steps(&["API 会话", "English"]);
    assert!(s.visible("Send demo message"));
}
