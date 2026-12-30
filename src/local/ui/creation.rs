//! Host-scoped configuration, confirmation and lifecycle progress.
use super::*;
use wizard::{Fault, Intent, Op};

pub(super) fn reply<E: Engine>(
    socket: &UnixDatagram,
    run: &mut Runtime<E>,
    req: Request,
    op: Op,
    pick: impl FnOnce(bool) -> Result<Grant, Failure>,
) -> io::Result<()> {
    let previous = run.wizard.take();
    clear_reviews(run);
    let mut response = Snapshot {
        request: req.request,
        generation: run.book.generation,
        seq: run.book.seq,
        done: true,
        ..Default::default()
    };
    if !diagnostics::clean(&req)
        || req.after != run.book.seq
        || req.generation != run.book.generation
    {
        response.wizard = Some(Err(Fault::Runtime(Code::SnapshotRequired)));
        return ipc::send(socket, &response);
    }
    run.wizard = previous;
    let trace = Trace::new(req.context, req.request);
    if let Op::Confirm { id, token } = op {
        let (action, copy) = match run.approve_wizard(id, token) {
            Ok(plan) => plan,
            Err(fault) => {
                response.wizard = Some(Err(fault));
                return ipc::send(socket, &response);
            }
        };
        run.publish = Some(progress(socket, req.request)?);
        let result = run.apply(action);
        run.publish = None;
        let kind = if matches!(action, Action::Create { .. }) {
            Kind::Create
        } else {
            Kind::Stop
        };
        trace.finish(
            &run.store,
            kind,
            Some(id),
            None,
            None,
            result.err().map(Reason::Runtime),
        );
        response = Snapshot::at(&run.book, req.request);
        response.done = true;
        response.endpoint_changed = run.endpoint_changed();
        response.error = result.err();
        if result.is_ok() {
            if let Some(copy) = copy {
                let transfer = Trace::new(req.context, req.request);
                let published = run.publish_project(copy);
                transfer.finish(
                    &run.store,
                    Kind::Transfer,
                    Some(id),
                    None,
                    None,
                    published.err().map(Reason::Transfer),
                );
                response.copy = Some(published);
            }
            response.measure(run);
        }
    } else {
        let timeout = socket.read_timeout()?;
        socket.set_read_timeout(Some(Duration::from_millis(1)))?;
        response.wizard = Some(run.review_wizard(op, pick, &mut |_| {
            if settings::cancelled(socket, &req) {
                Err(Failure::Cancelled)
            } else {
                Ok(())
            }
        }));
        socket.set_read_timeout(timeout)?;
    }
    ipc::send(socket, &response)
}

pub(super) fn review(intent: Intent) -> Action {
    Action::Wizard {
        op: Op::Review { intent },
    }
}

#[derive(Default)]
pub(super) struct Form {
    project: bool,
    hidden: bool,
    advanced: bool,
}

impl Client {
    pub(super) fn configure(&mut self, ui: &mut Ui<'_>) -> Option<Action> {
        let local = self.targets.active == 0;
        let mut action = None;
        ui.heading("New sandbox");
        ui.row().gap(8).items_center().children(|ui| {
            for name in [Workspace::Studio, Workspace::Scratch] {
                if settings::choice(ui, &format!("{name:?}"), self.name == name) {
                    self.name = name;
                }
            }
        });
        ui.row().gap(8).children(|ui| {
            for (t, label) in [
                (Template::Dev, "Development"),
                (Template::Assistant, "Assistant"),
                (Template::Desktop, "Desktop"),
            ] {
                if !local && t != Template::Dev {
                    ui.button(label).small().outline().disabled(true);
                } else if settings::choice(ui, label, self.template == t) {
                    self.template = t;
                }
            }
        });
        if !local {
            ui.text("SSH supports offline Development only.").text_sm();
        }
        ui.row().gap(8).children(|ui| {
            if settings::choice(ui, "Empty workspace", !self.form.project) {
                self.form.project = false;
            }
            if settings::choice(ui, "Project copy", self.form.project) {
                self.form.project = true;
            }
        });
        self.route(ui);
        if self.next.2 != network::Egress::Offline {
            ui.text(access(self.next.2)).font_medium().text_sm();
        }
        let disabled = if self
            .state
            .rows
            .iter()
            .any(|r| r.name == self.name && r.busy)
        {
            ui.text("This slot is occupied. Choose another or remove compute.")
                .text_sm();
            true
        } else if self.next.2 == network::Egress::CodeV1 && self.template != Template::Assistant {
            ui.text("Select the Assistant template for Claude Code.")
                .text_sm();
            true
        } else {
            false
        };
        ui.row().gap(8).items_center().children(|ui| {
            if ui
                .button(if self.form.project {
                    "Choose folder"
                } else {
                    "Review sandbox"
                })
                .primary()
                .disabled(disabled)
                .clicked()
            {
                action = Some(review(Intent::Create {
                    name: self.name,
                    template: self.template,
                    profile: self.next.0,
                    project: self.form.project.then_some(self.form.hidden),
                }));
            }
            if ui
                .button(if self.form.advanced {
                    "Less"
                } else {
                    "Advanced"
                })
                .small()
                .outline()
                .clicked()
            {
                self.form.advanced = !self.form.advanced;
            }
        });
        if self.form.advanced {
            ui.text("Fixed limits · 1 CPU · 512 MiB · 64 processes · 15 min lifetime · 5 min idle")
                .text_sm();
            ui.text(&crate::domain::CATALOG.tools).muted().text_sm();
            if self.form.project
                && ui
                    .button(if self.form.hidden {
                        "Include dotfiles · On"
                    } else {
                        "Include dotfiles · Off"
                    })
                    .small()
                    .outline()
                    .clicked()
            {
                self.form.hidden = !self.form.hidden;
            }
            if local {
                ui.text("No keys are copied. Configure a reference for this slot before using a paid session.").text_sm();
                if ui
                    .button("Manage key reference")
                    .small()
                    .outline()
                    .clicked()
                {
                    let purpose = if self.next.2 == network::Egress::CodeV1 {
                        credentials::Purpose::Code
                    } else {
                        credentials::Purpose::Api
                    };
                    action = Some(Action::Credential {
                        slot: credentials::SecretRef::new(self.name, purpose),
                        op: credentials::Op::Show,
                    });
                }
            }
        }
        action
    }

    pub(super) fn preparing(&mut self, ui: &mut Ui<'_>, op: Op) -> Option<Action> {
        let mut picking = false;
        let mut current = None;
        let label = match op {
            Op::Review {
                intent: Intent::Create {
                    project: Some(_), ..
                },
            } => {
                picking = true;
                "Choose the source folder on this Mac"
            }
            Op::Review {
                intent: Intent::Stop { .. },
            } => "Checking active sessions",
            Op::Select { .. } => "Reading the selected entry",
            Op::Confirm { id, .. } => {
                current = Some(id);
                match self.state.rows.iter().find(|r| r.id == id).map(|r| r.phase) {
                    Some(Phase::Creating) => "Checking the local image and preparing storage",
                    Some(Phase::Allocated) => "Creating compute with the selected policy",
                    Some(Phase::Starting) => "Starting and checking health and isolation",
                    Some(Phase::Running) => "Finalizing the workspace",
                    Some(Phase::Stopping) => "Stopping sessions and compute",
                    _ => "Checking the reviewed operation",
                }
            }
            _ => "Checking the configuration",
        };
        ui.heading(label);
        ui.text(format!("{} s elapsed", self.submitted.elapsed().as_secs()))
            .mono();
        if let Some(id) = current {
            ui.text(format!("Sandbox {id:016x}")).mono();
            ui.text(
                "Closing the window leaves the accepted operation running. Reopen to inspect it.",
            );
            if let Some(e) = self.state.events.iter().find(|e| e.id == id) {
                ui.text(format!("Operation {} · {:?}", e.operation, e.phase))
                    .font_medium();
            }
        }
        if picking {
            ui.text("Cancel in the folder picker or cancel the scan. No sandbox has been created.");
            if self.cancelled {
                ui.text("Cancellation requested");
            } else if ui.button("Cancel scan").outline().clicked() {
                self.cancelled = self.cancel(Action::Wizard { op: Op::Cancel });
            }
        }
        None
    }
}

fn access(policy: network::Egress) -> &'static str {
    match policy {
        network::Egress::CodeV1 => "Claude Code · Assistant only · Paid session",
        network::Egress::MessagesV1 => "Claude API · Paid approval per message",
        network::Egress::FetchV1 => "HTTPS GET · Approval per request",
        network::Egress::ModelsV1 => "Gateway v1 · API status only",
        network::Egress::Offline => "No guest network access",
    }
}

pub(super) fn sessions(work: Option<[u8; 2]>) -> String {
    work.map_or_else(
        || "Session count unknown".into(),
        |[jobs, streams]| format!("Commands {jobs} · API streams {streams}"),
    )
}

pub(super) fn copy_hint(error: Failure) -> &'static str {
    match error {
        Failure::DiskFull => "Free space on the selected engine before importing.",
        Failure::Permission => "Access denied. Check folder permissions and try again.",
        Failure::Changed => "Source missing or changed during the scan. Review a fresh copy.",
        Failure::Rejected => {
            "Check folder permissions, unsupported entries and the 16 MiB total limit."
        }
        Failure::Cancelled => "Selection cancelled. The source folder is unchanged.",
        Failure::Conflict => "The destination exists. Inspect the current project before retrying.",
        Failure::Expired => "The folder review expired. Choose the folder again.",
        Failure::Unavailable => "Check access to the folder and engine.",
        Failure::UnknownOutcome => {
            "Publication unconfirmed. Inspect workspace files before any retry."
        }
    }
}

pub(super) fn confirm(
    ui: &mut Ui<'_>,
    page: &Result<wizard::Page, Fault>,
    alias: &str,
) -> Option<Action> {
    let page = match page {
        Ok(p) => p,
        Err(fault) => {
            ui.heading("Review unavailable");
            let hint = match fault {
                Fault::Runtime(Code::Conflict | Code::SnapshotRequired) => {
                    "The selection, host or active sessions changed, or the review expired. Refresh and review again."
                }
                Fault::Runtime(code) => navigation::failure(*code, false).1,
                Fault::Project(error) => copy_hint(*error),
            };
            ui.text(hint);
            return ui
                .button("Refresh")
                .primary()
                .clicked()
                .then_some(Action::Refresh);
        }
    };
    let mut action = None;
    let target = if alias.is_empty() { "This Mac" } else { alias };
    let id = page.id;
    let token = page.token;
    let (submit, back) = match page.intent {
        Intent::Create {
            name,
            template,
            profile,
            project,
        } => {
            ui.heading("Confirm sandbox");
            let template = match template {
                Template::Assistant => "Assistant",
                Template::Dev => "Development",
                Template::Desktop => "Desktop",
            };
            ui.row().gap(16).items_center().children(|ui| {
                ui.text(format!("{name:?} · {template}")).font_semibold();
                ui.text(format!("{target} · Linux ARM64 · {id:016x}"))
                    .mono()
                    .text_sm();
            });
            ui.text("Verified local image only · 1 CPU · 512 MiB · 64 processes · 15 min lifetime · 5 min idle");
            ui.text(format!(
                "Profile r{profile} · {:?} check · No direct egress",
                page.route
            ));
            ui.text(access(page.egress)).font_semibold();
            match page.egress {
                network::Egress::CodeV1 | network::Egress::MessagesV1 => {
                    ui.text(format!("Keychain · {name:?} · No key at creation. Paid access needs separate approval."));
                }
                _ => {
                    ui.text("No credential delivery");
                }
            }
            if let Some(p) = &page.project {
                ui.text(format!(
                    "Sandbox on {target} · /workspace/project · Files {} · {} B · Skipped {}",
                    p.files, p.bytes, p.skipped
                ))
                .font_medium();
                ui.text(format!("From this Mac · {}", p.folder)).text_sm();
                ui.text(if project == Some(true) {
                    "Includes allowed dotfiles. No scripts run."
                } else {
                    "Excludes dotfiles. No scripts run."
                })
                .text_sm()
                .muted();
                if p.count > 0 {
                    ui.row().gap(8).items_center().children(|ui| {
                        if ui
                            .button("Previous")
                            .small()
                            .outline()
                            .disabled(p.index == 0)
                            .clicked()
                        {
                            action = Some(Action::Wizard {
                                op: Op::Select {
                                    token,
                                    index: p.index.saturating_sub(1),
                                },
                            });
                        }
                        ui.text(format!("{} of {}", p.index + 1, p.count)).text_sm();
                        if ui
                            .button("Next")
                            .small()
                            .outline()
                            .disabled(p.index + 1 >= p.count)
                            .clicked()
                        {
                            action = Some(Action::Wizard {
                                op: Op::Select {
                                    token,
                                    index: p.index + 1,
                                },
                            });
                        }
                    });
                    ui.text(&p.disposition).text_sm().font_medium();
                    ui.text(&p.selected).mono().text_sm();
                }
            } else {
                ui.text(format!(
                    "Empty volume on {target} · /workspace · No host directory mounted"
                ));
            }
            ("Create sandbox", "Edit configuration")
        }
        Intent::Stop { .. } => {
            ui.heading("Stop this sandbox?");
            ui.text(format!("{target} · {id:016x}")).mono();
            ui.text(sessions(page.work)).font_semibold();
            ui.text("Stops all processes, including desktop apps. Save work before stopping. Workspace files stay on this host.");
            ("Confirm stop", "Keep running")
        }
    };
    ui.row().gap(10).children(|ui| {
        if ui.button(back).outline().clicked() {
            action = Some(Action::Refresh);
        }
        if ui.button(submit).primary().clicked() {
            action = Some(Action::Wizard {
                op: Op::Confirm { id, token },
            });
        }
    });
    action
}
