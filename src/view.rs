use crate::{control::*, domain::*, ipc::Client};
use cpui::{App, Color, IconName as Icon, Theme, Ui};
use std::time::{Duration, Instant};

pub fn theme() -> Theme {
    Theme::light()
        .with_accent(Color::hex(0x11695d))
        .with_font_size(15.)
}

pub struct Dashboard {
    client: Result<Client, Code>,
    request: u64,
    version: Option<String>,
    state: Result<Report, Code>,
    poll: Instant,
}

impl Dashboard {
    pub fn new(client: Result<Client, Code>) -> Self {
        let mut app = Self {
            client,
            request: 0,
            version: None,
            state: Err(Code::Unavailable),
            poll: Instant::now(),
        };
        app.refresh();
        app
    }

    fn refresh(&mut self) {
        self.dispatch(Action::Snapshot {});
        if let Ok(report) = &self.state {
            self.dispatch(Action::Subscribe {
                after: report.watermark,
            });
        }
    }

    fn dispatch(&mut self, action: Action) {
        self.request += 1;
        self.state = self.request_report(action);
        self.poll = Instant::now() + Duration::from_millis(150);
    }

    fn request_report(&mut self, action: Action) -> Result<Report, Code> {
        let client = self.client.as_ref().map_err(|e| *e)?;
        let reply = match client.call(self.request, action) {
            Ok(reply) => reply,
            Err(code) => {
                if code == Code::Unavailable {
                    self.client = Err(code);
                    self.version = None;
                }
                return Err(code);
            }
        };
        self.version = Some(reply.service_version);
        if let Some(error) = reply.error_code {
            return Err(error);
        }
        let mut report = reply.report.ok_or(Code::Incompatible)?;
        if let Action::Subscribe { after } = action {
            let old = self.state.as_mut().map_err(|_| Code::SnapshotRequired)?;
            if old.watermark != after
                || report.watermark != after + report.events.len() as u64
                || report
                    .events
                    .iter()
                    .enumerate()
                    .any(|(i, e)| e.sequence != after + i as u64 + 1)
            {
                return Err(Code::SnapshotRequired);
            }
            old.events.append(&mut report.events);
            report.events = std::mem::take(&mut old.events);
        }
        Ok(report)
    }
}

fn failure(code: Code) -> (&'static str, &'static str) {
    match code {
        Code::Unavailable => (
            "Service unavailable",
            "Close any other Fencel window and retry. If disconnected, relaunch Fencel.",
        ),
        Code::Incompatible => (
            "Version mismatch",
            "Use a matching build or restore a supported settings backup. Files are unchanged.",
        ),
        Code::InvalidConfig => (
            "Check settings.json",
            "Keep a backup, then correct or move the settings file and retry.",
        ),
        Code::InvalidState => (
            "Sandbox state unreadable",
            "Preserve sandbox.json and restore a verified backup before retrying.",
        ),
        Code::Denied => (
            "Access denied",
            "Verify the current account and private directory permissions, then relaunch.",
        ),
        Code::InvalidInput => (
            "Request rejected",
            "Refresh the snapshot and check the selected workspace.",
        ),
        Code::Conflict => (
            "Workspace changed",
            "Refresh to inspect the existing operation before continuing.",
        ),
        Code::SnapshotRequired => (
            "Snapshot expired",
            "Refresh the controller state before continuing.",
        ),
    }
}

fn header(ui: &mut Ui<'_>) {
    ui.row()
        .w_fill()
        .p(18)
        .bg(Color::hex(0x122e32))
        .items_center()
        .justify_between()
        .children(|ui| {
            ui.row().items_center().gap(10).children(|ui| {
                ui.icon(Icon::Layers)
                    .size(24)
                    .text_color(Color::hex(0x74e1c4));
                ui.text("Fencel")
                    .font_bold()
                    .text_size(22)
                    .text_color(Color::hex(0xffffff));
            });
            ui.text("MOCK MODE")
                .mono()
                .font_bold()
                .text_color(Color::hex(0xffda93));
        });
}

fn panel(ui: &mut Ui<'_>, content: impl FnOnce(&mut Ui<'_>)) {
    ui.column()
        .w_fill()
        .bg(Color::hex(0xffffff))
        .bordered()
        .rounded(12)
        .p(22)
        .gap(18)
        .children(content);
}

fn progress(ui: &mut Ui<'_>, op: Operation, events: &[Event]) {
    ui.row().gap(10).items_center().children(|ui| {
        ui.badge(format!("{:?}", op.status)).success();
        ui.text(format!("Operation #{}", op.operation_id))
            .mono()
            .text_sm();
    });
    for event in events {
        ui.row().items_center().gap(12).children(|ui| {
            ui.text(format!("{:02}", event.sequence))
                .mono()
                .text_color(theme().accent);
            ui.text(match event.payload_type {
                Payload::CreateAccepted => "Create accepted",
                Payload::WorkspacePrepared => "Workspace prepared",
                Payload::ModelReady => "Model ready",
            });
        });
    }
    ui.separator();
    ui.text("Reopen Fencel to resume from this snapshot.")
        .text_sm()
        .muted();
}

impl Dashboard {
    fn environment(&self, ui: &mut Ui<'_>) {
        ui.heading("Environment");
        if let Some(v) = &self.version {
            ui.text(format!("Controller v{v}")).mono();
        }
        if let Ok(report) = &self.state {
            for (icon, title, detail) in [
                (
                    Icon::Laptop,
                    "Private connection",
                    "Local controller connected".to_owned(),
                ),
                (
                    Icon::Shield,
                    "Offline profile",
                    format!(
                        "Configuration v{} · {:?}",
                        report.settings.version, report.settings.workspace
                    ),
                ),
                (
                    Icon::MessageSquare,
                    "Mock model",
                    format!("Probe returned {:?}", report.probe.response),
                ),
            ] {
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    ui.icon(icon).size(20).text_color(theme().accent);
                    ui.column().w_fill().gap(4).children(|ui| {
                        ui.text(title).font_semibold();
                        ui.text(detail).muted().text_sm();
                    });
                    ui.icon(Icon::Check).text_color(theme().accent);
                });
            }
        }
        if self.state.is_err() {
            ui.text("Checks paused").font_semibold();
            ui.text("Sample creation requires a fresh controller snapshot.")
                .muted();
        }
        ui.separator();
        ui.text(format!("localmock   /   request {:04}", self.request))
            .mono()
            .text_sm()
            .muted();
    }

    fn workspace(&mut self, ui: &mut Ui<'_>) {
        match &self.state {
            Err(code) => {
                let (title, hint) = failure(*code);
                ui.heading(title);
                if self.client.is_ok() || *code != Code::Unavailable {
                    ui.text(hint);
                }
                let label = serde_json::to_value(code).unwrap_or_default();
                ui.text(label.as_str().unwrap_or("UNAVAILABLE"))
                    .mono()
                    .text_sm();
                if self.client.is_err() {
                    ui.text("Relaunch Fencel to start a new controller.")
                        .font_semibold();
                } else if ui.button("Retry connection").primary().clicked() {
                    self.refresh();
                }
            }
            Ok(r) => {
                ui.heading(format!("{:?} workspace", r.settings.workspace));
                if let Some(op) = r.operation {
                    progress(ui, op, &r.events);
                } else {
                    ui.text("Create one sample to follow its progress through the controller.");
                    ui.text("Close the window at any time. Your operation will continue.")
                        .muted();
                    if r.capabilities.contains(&Capability::CreateMock)
                        && ui
                            .button("Create sample")
                            .primary()
                            .icon_end(Icon::ArrowRight)
                            .clicked()
                    {
                        self.dispatch(Action::Create {
                            workspace: r.settings.workspace,
                        });
                    }
                }
            }
        }
    }

    fn content(&mut self, ui: &mut Ui<'_>) {
        ui.row()
            .w_fill()
            .justify_between()
            .items_center()
            .children(|ui| {
                ui.text("Local sandbox").text_size(29).font_bold();
                if self.state.is_ok() && ui.button("Refresh").outline().clicked() {
                    self.refresh();
                }
            });
        ui.text(
            "This Mac   /   Simulated runtime and model   /   No Docker, credentials or charges",
        )
        .muted();
        ui.row().w_fill().items_stretch().gap(18).children(|ui| {
            panel(ui, |ui| self.environment(ui));
            panel(ui, |ui| self.workspace(ui));
        });
    }
}

impl App for Dashboard {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if let Ok(r) = &self.state
            && r.operation.is_some_and(|op| op.status != Status::Ready)
        {
            ui.request_repaint();
            if Instant::now() >= self.poll {
                self.dispatch(Action::Subscribe { after: r.watermark });
            }
        }
        ui.column().fill().bg(Color::hex(0xf4f7f6)).children(|ui| {
            header(ui);
            ui.scroll().fill().children(|ui| {
                ui.column()
                    .w_fill()
                    .p(28)
                    .gap(18)
                    .children(|ui| self.content(ui));
            });
        });
    }
}
