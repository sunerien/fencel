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
    template: Template,
}

impl Dashboard {
    pub fn new(client: Result<Client, Code>) -> Self {
        let mut app = Self {
            client,
            request: 0,
            version: None,
            state: Err(Code::Unavailable),
            poll: Instant::now(),
            template: Template::Dev,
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
        Code::StorageFull => (
            "Storage full",
            "Free disk space and reopen to inspect saved state.",
        ),
        #[cfg(feature = "local-runtime")]
        Code::IsolationUnavailable => (
            "Sandbox isolation check failed",
            "Verify the local Docker engine and the pinned development image.",
        ),
        #[cfg(feature = "local-runtime")]
        Code::GatewayUnavailable => (
            "Gateway unavailable",
            "Refresh the workspace and verify the local Docker engine.",
        ),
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

pub(crate) fn header(ui: &mut Ui<'_>, mode: &str) {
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
            ui.text(mode)
                .mono()
                .font_bold()
                .text_color(Color::hex(0xffda93));
        });
}

pub(crate) fn panel(ui: &mut Ui<'_>, content: impl FnOnce(&mut Ui<'_>)) {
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
        if op.status == Status::Ready {
            ui.badge("Ready").success();
        } else {
            ui.badge(format!("{:?}", op.status));
        }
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
                Payload::Download => "Download",
                Payload::Verification => "Verification",
                Payload::Extraction => "Extraction",
                Payload::Startup => "Startup",
                Payload::PullCancelled => "Staging reservation released",
                Payload::VerificationFailed => "Digest mismatch",
                Payload::WorkspacePrepared => "Workspace prepared",
                Payload::ModelReady => "Model ready",
            });
        });
    }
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
                    if let Some(pull) = &r.pull {
                        ui.text(format!("Mock pull · {}", pull.template.id()))
                            .mono()
                            .text_sm();
                        if op.status.pending() && ui.button("Cancel pull").outline().clicked() {
                            self.dispatch(Action::CancelPull {
                                attempt: op.operation_id,
                            });
                            return;
                        }
                        if matches!(op.status, Status::Cancelled | Status::Failed)
                            && ui.button("Retry pull").primary().clicked()
                        {
                            self.dispatch(Action::RetryPull {
                                attempt: op.operation_id,
                            });
                            return;
                        }
                    }
                    progress(ui, op, &r.events);
                } else {
                    ui.row().gap(8).children(|ui| {
                        for (choice, label) in [
                            (Template::Dev, "Development"),
                            (Template::Assistant, "Claude Code"),
                        ] {
                            let button = ui.button(label).small();
                            let button = if self.template == choice {
                                button.primary()
                            } else {
                                button.outline()
                            };
                            if button.clicked() {
                                self.template = choice;
                            }
                        }
                    });
                    let compatible = self.template.supported(std::env::consts::ARCH);
                    ui.text(format!(
                        "{} v{} · {}",
                        self.template.id(),
                        CATALOG.version,
                        CATALOG.platform
                    ))
                    .mono()
                    .text_sm();
                    ui.text(&CATALOG.tools).text_sm();
                    if self.template == Template::Assistant {
                        ui.text(format!("Claude Code {}", CATALOG.claude.version))
                            .font_semibold();
                    }
                    if compatible && r.capabilities.contains(&Capability::CreateMock) {
                        if ui
                            .button("Create sample")
                            .primary()
                            .icon_end(Icon::ArrowRight)
                            .clicked()
                        {
                            self.dispatch(Action::Create {
                                workspace: r.settings.workspace,
                                template: self.template,
                            });
                        }
                    } else {
                        ui.text("Requires an ARM64 target. Emulation is disabled.");
                    }
                    ui.text("Offline shell · No desktop or login")
                        .text_sm()
                        .muted();
                    let digest = self.template.digest();
                    ui.column().gap(3).children(|ui| {
                        ui.text("Reference manifest · SHA-256").text_sm().muted();
                        for part in digest.as_bytes()[7..].chunks(32) {
                            ui.text(String::from_utf8_lossy(part)).mono().text_sm();
                        }
                    });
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
            && r.operation.is_some_and(|op| op.status.pending())
        {
            ui.request_repaint();
            if Instant::now() >= self.poll {
                self.dispatch(Action::Subscribe { after: r.watermark });
            }
        }
        ui.column().fill().bg(Color::hex(0xf4f7f6)).children(|ui| {
            header(ui, "MOCK MODE");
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
