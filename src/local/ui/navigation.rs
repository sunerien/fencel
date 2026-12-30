//! The view remembers coordinates, never authority. The private controller owns
//! commands, sessions, confirmations and the authoritative per-host journal.
use super::*;

#[derive(Clone, Copy, Default, Eq, PartialEq, Hash)]
pub(super) enum Destination {
    #[default]
    Sandboxes,
    Settings,
    Overview(u64),
    Events(u64),
}

impl Destination {
    fn id(self) -> Option<u64> {
        match self {
            Self::Overview(id) | Self::Events(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Navigation {
    pub request: Option<Action>,
    pub page: Destination,
    rows: Vec<Row>,
    updated: Option<(u64, u64)>,
    gap: bool,
    interrupted: bool,
    pub terminal: Option<u64>,
    pub api: Option<u64>,
}

impl Snapshot {
    // Each surface gets an independent scroll and focus scope. Keep the
    // scope stable during polling, even as output grows or rows move.
    pub(super) fn panel_key(&self) -> [bool; 9] {
        [
            self.wizard.is_some(),
            self.execution.is_some(),
            self.api.is_some(),
            self.file.is_some(),
            self.hosts.is_some(),
            self.diagnostics.is_some(),
            self.settings.is_some(),
            self.credential.is_some(),
            self.resources.is_some(),
        ]
    }

    pub(super) fn dashboard(&self) -> bool {
        self.panel_key() == [false; 9]
    }
}

impl Navigation {
    pub(super) fn go(&mut self, page: Destination) {
        if page.id() != self.page.id() {
            self.terminal = None;
            self.api = None;
        }
        self.page = page;
    }

    pub(super) fn selected(&self) -> Option<Row> {
        let id = self.page.id()?;
        self.rows.iter().find(|r| r.id == id).copied()
    }

    pub fn observe(&mut self, msg: &Snapshot) {
        self.interrupted = false;
        // Every lifecycle update carries the complete current list. Never
        // append out-of-order deltas or mistake a tool reply for an empty list.
        if msg.dashboard() && msg.generation != 0 && msg.error.is_none() {
            if let Some((_, seq)) = self.updated
                && msg.seq > seq
            {
                self.gap = msg.seq - seq > msg.events.len() as u64;
            }
            self.updated = Some((now(), msg.seq));
            self.rows.clone_from(&msg.rows);
            if let Some(Action::Wizard {
                op: wizard::Op::Confirm { id, .. },
            }) = self.request
            {
                self.go(Destination::Overview(id));
            }
            if self.page.id().is_some() && self.selected().is_none() {
                self.go(Destination::Sandboxes);
            }
        }
        if let Some(Ok(execution::Page::Session { session, .. })) = &msg.execution {
            self.terminal = Some(*session);
        } else if msg.execution.is_some() {
            self.terminal = None;
        }
        if let Some(Ok(api::Page::Reply(reply))) = &msg.api {
            self.api = Some(reply.session);
        } else if msg.api.is_some() {
            self.api = None;
        }
        if msg.done {
            self.request = None;
        }
    }
}

fn button(ui: &mut Ui<'_>, text: &str, active: bool, disabled: bool) -> bool {
    ui.row()
        .rounded_md()
        .focus_within(|s| s.ring(2, Color::hex(0x155e95)))
        .children(|ui| {
            let b = ui.button(text).small().disabled(disabled);
            (if active { b.primary() } else { b.outline() }).clicked()
        })
}

pub(super) fn failure(code: Code, interrupted: bool) -> (&'static str, &'static str) {
    match code {
        Code::Unavailable if interrupted => (
            "Offline",
            "Reconnect to inspect progress. If the controller closed, reopen Fencel.",
        ),
        Code::Unavailable => (
            "Engine unavailable",
            "Start the selected engine and verify the installed image. Then refresh.",
        ),
        Code::Incompatible => (
            "Update required",
            "Reopen a matching app and controller version. Preserve the private journal.",
        ),
        Code::Denied => (
            "Access denied",
            "Check the current account, workspace ownership and engine permissions.",
        ),
        Code::StorageFull => (
            "Storage full",
            "Free space on the host or engine, then reopen and inspect before retrying.",
        ),
        Code::IsolationUnavailable => (
            "Isolation check failed",
            "Compute removed. Refresh to review retained files.",
        ),
        Code::GatewayUnavailable => (
            "Gateway check failed",
            "Compute removed. Refresh to review retained files.",
        ),
        Code::InvalidConfig => (
            "Setup required",
            "Check the selected engine, verified images and private state folder.",
        ),
        Code::InvalidState if interrupted => (
            "Unexpected reply",
            "Reopen the app. Keep the request number for diagnostics.",
        ),
        Code::InvalidState => (
            "State could not be verified",
            "Preserve the journal and relaunch to recover from disk.",
        ),
        Code::Conflict => (
            "Workspace conflict",
            "Review existing workspaces and refresh before trying again.",
        ),
        Code::InvalidInput => (
            "Invalid request",
            "Check the selected values before trying again.",
        ),
        Code::SnapshotRequired => (
            "Snapshot expired",
            "Refresh to check the active host and workspace before continuing.",
        ),
    }
}

impl Client {
    pub(super) fn reset_selection(&mut self) {
        self.nav = Navigation::default();
        self.form = creation::Form::default();
        self.drafts = settings::Drafts::default();
        self.name = Workspace::Studio;
        self.next = (0, network::Route::Offline, network::Egress::Offline);
        self.template = Template::Dev;
        self.hidden = false;
    }

    pub(super) fn interrupted(&mut self, code: Code) {
        self.pending = false;
        self.nav.request = None;
        self.nav.interrupted = true;
        self.targets.discard();
        self.messages = messages::View::default();
        self.terminal = terminal::State::default();
        self.drafts = settings::Drafts::default();
        self.state = Snapshot {
            error: Some(code),
            request: self.request,
            generation: self.state.generation,
            seq: self.state.seq,
            done: true,
            ..Default::default()
        };
    }

    pub(super) fn watching(&self) -> bool {
        self.state.dashboard()
            && self.nav.updated.is_some()
            && self.state.error.is_none()
            && self.state.confirm.is_none()
            && !matches!(self.state.copy, Some(Err(_)))
            && self.nav.page != Destination::Settings
    }

    fn status(&self) -> &'static str {
        if self.pending {
            return if self.state.generation == 0 {
                "Connecting"
            } else {
                "In progress"
            };
        }
        if let Some(code) = self.state.error {
            return failure(code, self.nav.interrupted).0;
        }
        if self.state.hosts.as_ref().is_some_and(|p| p.stale) {
            "Offline"
        } else if self.state.generation == 0 {
            "Setup required"
        } else {
            "Connected"
        }
    }

    pub(super) fn bar(&mut self, ui: &mut Ui<'_>) -> Option<Action> {
        let mut action = None;
        let disabled = self.pending
            || self.state.generation == 0
            || self.state.error.is_some()
            || self.state.hosts.as_ref().is_some_and(|p| p.stale);
        let plain = self.state.dashboard();
        let mut go = None;
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .p(14)
            .bg(Color::hex(0xffffff))
            .children(|ui| {
                ui.row().items_center().gap(9).children(|ui| {
                    ui.icon(cpui::IconName::Layers)
                        .size(23)
                        .text_color(Color::hex(0x11695d));
                    ui.text("Fencel").font_bold().text_size(20);
                    if button(
                        ui,
                        "Sandboxes",
                        plain && self.nav.page == Destination::Sandboxes,
                        disabled,
                    ) {
                        go = Some(Destination::Sandboxes);
                    }
                    if button(
                        ui,
                        "Settings",
                        plain && self.nav.page == Destination::Settings,
                        disabled,
                    ) {
                        go = Some(Destination::Settings);
                    }
                });
                ui.column().gap(2).children(|ui| {
                    ui.text(if self.targets.active == 0 {
                        "This Mac".into()
                    } else {
                        format!("SSH · {}", self.targets.alias)
                    })
                    .font_semibold();
                    if let Some((stamp, _)) = self.nav.updated {
                        let t = stamp / 1000;
                        ui.text(format!(
                            "Updated {:02}:{:02}:{:02} UTC",
                            t / 3600 % 24,
                            t / 60 % 60,
                            t % 60
                        ))
                        .text_sm()
                        .muted();
                    } else {
                        ui.text("No snapshot yet").text_sm().muted();
                    }
                });
                ui.column().gap(2).children(|ui| {
                    ui.text(self.status()).font_semibold();
                    ui.text(format!("Request {}", self.request))
                        .text_sm()
                        .muted();
                });
            });
        if let Some(row) = self.nav.selected()
            && self.state.error.is_none()
            && (plain
                || self.state.file.is_some()
                || self.state.execution.is_some()
                || self.state.api.is_some())
        {
            let id = row.id;
            let code = row.gateway == network::Egress::CodeV1;
            ui.row()
                .w_fill()
                .p(10)
                .gap(8)
                .items_center()
                .bg(Color::hex(0xe4efec))
                .children(|ui| {
                    ui.text(format!("{:?}", row.name)).font_semibold();
                    if button(
                        ui,
                        "Overview",
                        plain && self.nav.page == Destination::Overview(id),
                        disabled,
                    ) {
                        go = Some(Destination::Overview(id));
                    }
                    if button(
                        ui,
                        if code { "Claude Code" } else { "Terminal" },
                        self.state.execution.is_some(),
                        disabled,
                    ) {
                        self.terminal.code = code;
                        let op = self.nav.terminal.map_or(execution::Op::List, |session| {
                            execution::Op::Read {
                                session,
                                out: 0,
                                err: 0,
                            }
                        });
                        if self.state.execution.is_none() {
                            action = Some(Action::Execution { id, op });
                        }
                    }
                    if row.gateway == network::Egress::MessagesV1
                        && button(ui, "Claude API", self.state.api.is_some(), disabled)
                        && self.state.api.is_none()
                    {
                        let op = self.nav.api.map_or(api::Op::Open, |session| api::Op::Read {
                            session,
                            offset: 0,
                        });
                        action = Some(Action::Api { id, op });
                    }
                    if button(
                        ui,
                        "Files",
                        self.state.file.is_some(),
                        disabled || !files_available(row.phase),
                    ) && self.state.file.is_none()
                    {
                        action = Some(Action::Files {
                            op: Files::Browse {
                                id,
                                hidden: self.hidden,
                            },
                        });
                    }
                    if button(
                        ui,
                        "Events",
                        plain && self.nav.page == Destination::Events(id),
                        disabled,
                    ) {
                        go = Some(Destination::Events(id));
                    }
                    if button(ui, "Resources", false, disabled) {
                        action = Some(limits::action(resources::Op::Inspect { id }));
                    }
                });
        }
        if let Some(page) = go {
            self.nav.go(page);
            return Some(Action::Refresh);
        }
        action
    }

    pub(super) fn stale_rows(&self, ui: &mut Ui<'_>) {
        if self.nav.updated.is_some() {
            ui.heading("Stale · Read only");
            for row in &self.nav.rows {
                ui.row().items_center().gap(16).children(|ui| {
                    ui.text(format!("{:016x}", row.id)).mono();
                    ui.text(format!("{:?} · {:?}", row.name, row.phase)).muted();
                });
            }
        }
    }

    pub(super) fn recover(&self, ui: &mut Ui<'_>, code: Code) -> Option<Action> {
        let mut action = None;
        ui.heading(failure(code, self.nav.interrupted).0);
        ui.text(failure(code, self.nav.interrupted).1);
        ui.text("Last outcome unconfirmed. No action will be resubmitted.")
            .muted();
        ui.row().gap(10).children(|ui| {
            if ui
                .button(if self.nav.interrupted {
                    "Reconnect"
                } else {
                    "Refresh"
                })
                .primary()
                .clicked()
            {
                action = Some(Action::Refresh);
            }
            if !self.nav.interrupted && ui.button("Diagnostics").outline().clicked() {
                action = Some(diagnostics::open(0));
            }
        });
        self.stale_rows(ui);
        action
    }
}

fn files_available(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Running | Phase::Restarted | Phase::Stopped | Phase::Retained
    )
}

impl Client {
    pub(super) fn session_context(&self, ui: &mut Ui<'_>) -> Option<Action> {
        let row = self.nav.selected()?;
        let (id, purpose, setup) = if let Some(page) = &self.state.api {
            (
                self.messages.id,
                credentials::Purpose::Api,
                matches!(
                    page,
                    Err(_)
                        | Ok(api::Page::Home { .. }
                            | api::Page::Reply(api::Reply {
                                state: api::State::Authentication
                                    | api::State::Permission
                                    | api::State::Network
                                    | api::State::Tls,
                                ..
                            }))
                ),
            )
        } else if let Some(page) = &self.state.execution
            && self.terminal.code
        {
            (
                self.terminal.id,
                credentials::Purpose::Code,
                matches!(
                    page,
                    Err(_) | Ok(execution::Page::Code { review: None, .. })
                ),
            )
        } else {
            return None;
        };
        if row.id != id || self.targets.active != 0 {
            return None;
        }
        let mut action = None;
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.text(format!(
                "{:?} · {:?} · Profile r{}",
                row.name, row.phase, row.profile
            ))
            .font_medium()
            .text_sm();
            if setup && !self.pending {
                if ui.button("Manage key").small().outline().clicked() {
                    action = Some(Action::Credential {
                        slot: credentials::SecretRef::new(row.name, purpose),
                        op: credentials::Op::Show,
                    })
                }
                if ui.button("Network settings").small().outline().clicked() {
                    action = Some(NetOp::load(row.profile))
                }
                if ui.button("Diagnostics").small().outline().clicked() {
                    action = Some(diagnostics::open(row.profile))
                }
            }
        });
        if setup {
            ui.text("Live model access unverified. Subscription login is unavailable.")
                .text_sm()
                .muted();
        }
        action
    }

    pub(super) fn dashboard(&mut self, ui: &mut Ui<'_>) -> Option<Action> {
        let local = self.targets.active == 0;
        if self.pending {
            ui.heading(if self.nav.updated.is_none() {
                "Checking the environment…"
            } else {
                "Checking resources…"
            });
            ui.text("Closing the window leaves accepted work running. Reopen to check progress.")
                .muted();
            for row in &self.nav.rows {
                ui.text(format!(
                    "{:?} · {:016x} · {:?}",
                    row.name, row.id, row.phase
                ));
            }
            return None;
        }
        if self.state.endpoint_changed {
            ui.text("Docker endpoint changed since launch. The daemon or socket forwarder may have restarted.");
        }
        if self.nav.gap {
            ui.text("History gap · Showing the latest snapshot")
                .font_medium();
        }
        if let Some(row) = self.nav.selected() {
            return self.details(ui, row);
        }
        if self.nav.page == Destination::Settings || self.state.generation == 0 {
            return self.setup(ui, local);
        }
        let mut action = None;
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.text(if local {
                    "Local sandboxes"
                } else {
                    "SSH sandboxes"
                })
                .text_size(24)
                .font_bold();
                if !self.pending && ui.button("Hosts").small().outline().clicked() {
                    action = Some(Action::Host {
                        op: remote::Op::List,
                    })
                }
                if local && !self.pending && ui.button("Credentials").small().outline().clicked() {
                    action = Some(keys::open(self.name));
                }
                if local
                    && !self.pending
                    && ui.button("Network settings").small().outline().clicked()
                {
                    action = Some(NetOp::load(self.next.0));
                }
                if !self.pending && ui.button("Refresh").small().outline().clicked() {
                    action = Some(Action::Refresh)
                }
            });
        ui.row().w_fill().items_center().justify_between().children(|ui|{
            ui.text("Linux ARM64   /   No direct egress   /   1 CPU   /   512 MiB   /   64 processes").muted();
            if !self.pending && ui.button("Diagnostics").small().outline().clicked(){action=Some(diagnostics::open(if local{self.next.0}else{0}))}
        });

        ui.row().w_fill().gap(16).items_stretch().children(|ui| {
            panel(ui, |ui| {
                action=self.configure(ui).or(action);
            });
            panel(ui, |ui| {
                ui.row().w_fill().items_center().justify_between().children(|ui|{
                    ui.heading("Workspaces");
                    if !self.state.rows.is_empty() && ui.button("Preview cleanup").small().outline().clicked() {
                        action=Some(limits::action(resources::Op::Review{only:None}));
                    }
                });

                if self.state.rows.is_empty() {
                    ui.text("No workspaces yet.").muted();
                    ui.text("Start empty or select Project copy to review a local folder.");
                    ui.separator();
                    ui.heading("Environment setup");
                    if local {
                        ui.text("Start the selected Docker engine. Install the verified Linux ARM64 template and run Diagnostics before first use.");
                    } else {
                        ui.text("Check the selected Linux host and its Development template in Hosts.");
                    }
                }
                for row in &self.state.rows {
                    let id = row.id;
                    ui.key(id, |ui| {
                        ui.text(format!("{:?} · {} · {:?}",row.name,row.template.id(),row.phase)).font_semibold();
                        if matches!(row.phase,Phase::Running|Phase::Restarted) {
                            ui.text(creation::sessions(row.work)).text_sm().muted();
                        }
                        ui.row().gap(8).items_center().children(|ui| {
                            if ui.button(format!("Open {id:016x}")).small().outline().clicked() {
                                self.nav.go(Destination::Overview(id));
                                action = Some(Action::Refresh);
                            }
                            let code = row.gateway == network::Egress::CodeV1;
                            if ui.button(if code {"Claude Code"} else {"Terminal"}).small().outline().clicked() {
                                self.nav.go(Destination::Overview(id));
                                self.terminal.code = code;
                                action = Some(Action::Execution {id, op:execution::Op::List});
                            }
                        });
                        if row.gateway == network::Egress::MessagesV1 && ui.button("Claude API").small().outline().clicked() {
                            self.nav.go(Destination::Overview(id));
                            action = Some(Action::Api {id, op:api::Op::Open});
                        }
                        ui.separator();
                    });
                }
            });
        });
        action
    }

    fn setup(&self, ui: &mut Ui<'_>, local: bool) -> Option<Action> {
        ui.heading("Execution settings");
        ui.text(if local {
            "Manage this Mac and select defaults for your next sandbox."
        } else {
            "SSH supports offline Development sandboxes. Switch to Local for Keychain and model access."
        }).muted();

        let revision = if local { self.next.0 } else { 0 };
        let mut action = None;
        panel(ui, |ui| {
            let mut row = |title: &str, detail: &str, label: &str, command: Action| {
                ui.row()
                    .w_fill()
                    .justify_between()
                    .items_center()
                    .gap(14)
                    .children(|ui| {
                        ui.column().gap(4).children(|ui| {
                            ui.text(title).font_semibold();
                            ui.text(detail).text_sm().muted();
                        });
                        if ui.button(label).outline().clicked() {
                            action = Some(command);
                        }
                    });
            };
            if self.state.generation != 0 {
                row(
                    "Execution host",
                    "Verify SSH identities. Switching leaves tasks on their original host.",
                    "Hosts",
                    Action::Host {
                        op: remote::Op::List,
                    },
                );
                if local {
                    row(
                        &format!("Network profile · r{revision}"),
                        "Test a route or save a revision. Guests have no direct egress.",
                        "Network settings",
                        NetOp::load(revision),
                    );
                    row(
                        &format!("Keychain · {:?}", self.name),
                        "Manage API and Claude Code keys. Review affected sandboxes first.",
                        "Credentials",
                        keys::open(self.name),
                    );
                }
            }
            row(
                "Health checks",
                "Inspect permissions and connectivity. Preview a redacted report.",
                "Diagnostics",
                diagnostics::open(revision),
            );
        });
        action
    }

    pub(super) fn route(&self, ui: &mut Ui<'_>) {
        let route = match self.next.1 {
            network::Route::Offline => "Offline",
            network::Route::Direct => "Direct",
            network::Route::Proxy => "HTTP proxy",
            network::Route::ExplicitBypass => "Direct · Proxy bypass",
        };
        ui.text(format!("Next check · {route} (r{})", self.next.0))
            .text_sm();
    }

    fn details(&mut self, ui: &mut Ui<'_>, row: Row) -> Option<Action> {
        let id = row.id;
        let mut action = None;
        ui.row().w_fill().gap(12).items_center().children(|ui| {
            ui.heading(format!("{:?} · {}", row.name, row.template.id()));
            ui.text(format!("{id:016x}")).mono();
            ui.text(format!("{:?}", row.phase)).font_semibold();
            if ui.button("Refresh").small().outline().clicked() {
                action = Some(Action::Refresh);
            }
        });
        if let Some(outcome) = self.state.copy {
            match outcome {
                Ok(()) => {
                    ui.text("Project copied to /workspace/project")
                        .font_semibold();
                }
                Err(e) => {
                    ui.text(format!(
                        "Sandbox created · Import not confirmed · {}",
                        creation::copy_hint(e)
                    ))
                    .font_semibold();
                }
            }
        }
        if self.nav.page == Destination::Events(id) {
            ui.heading("Sandbox events");
            ui.text("Latest five host events, filtered to this sandbox. Earlier entries may have expired.").muted();
            let mut events = self.state.events.iter().filter(|e| e.id == id).peekable();
            if events.peek().is_none() {
                ui.text("No recent events for this sandbox.");
            }
            for event in events {
                ui.text(format!(
                    "#{}   ·   Operation {}   ·   {:?}",
                    event.seq, event.operation, event.phase
                ))
                .mono();
            }
            return action;
        }
        if row.template == Template::Desktop
            && row.phase == Phase::Running
            && self.targets.active == 0
        {
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                if ui.button("Open desktop").primary().clicked() {
                    action = Some(Action::Desktop { id })
                }
                ui.text("Read only").font_semibold();
                ui.text("Separate input approval · No clipboard or file sharing")
                    .muted()
                    .text_sm();
            });
        }
        ui.text("Switching tabs or closing the window leaves tasks running. Cancel a task in its session.").muted();
        ui.row().w_fill().gap(16).items_stretch().children(|ui| {
            panel(ui, |ui| {
                ui.heading("Lifecycle");
                if matches!(row.phase, Phase::Running | Phase::Restarted) {
                    ui.text(creation::sessions(row.work)).font_medium();
                }
                ui.text(match row.phase {
                    Phase::Running | Phase::Restarted => {
                        "Stop ends running sessions. The workspace and its files stay on this host."
                    }
                    Phase::Retained => {
                        "Compute removed. Export files here before deleting the workspace."
                    }
                    Phase::Failed
                    | Phase::CleanupRequired
                    | Phase::Missing
                    | Phase::Oom
                    | Phase::Stopped => {
                        "Review the remaining compute before removal. Workspace files are retained."
                    }
                    _ => "Check Events for the latest stage. Refresh to check for changes.",
                })
                .muted();
                match row.phase {
                    Phase::Running | Phase::Restarted => {
                        if ui.button("Stop").outline().clicked() {
                            action = Some(creation::review(wizard::Intent::Stop { id }))
                        }
                    }
                    Phase::Retained => {
                        if let Some((_, confirm)) =
                            self.state.confirm.filter(|(target, _)| *target == id)
                        {
                            ui.text(if row.gateway == network::Egress::MessagesV1 {
                                "Permanently delete workspace files and local API replies?"
                            } else {
                                "Delete all files in this volume permanently?"
                            });
                            if ui.button("Confirm permanent deletion").outline().clicked() {
                                action = Some(Action::Purge { id, confirm })
                            }
                            if ui.button("Keep files").clicked() {
                                action = Some(Action::Refresh)
                            }
                        } else if ui.button("Review deletion").outline().clicked() {
                            action = Some(Action::Preview { id })
                        }
                    }
                    Phase::Stopped
                    | Phase::Failed
                    | Phase::Missing
                    | Phase::Oom
                    | Phase::CleanupRequired
                        if ui.button("Remove compute · Keep files").outline().clicked() =>
                    {
                        action = Some(limits::action(resources::Op::Review { only: Some(id) }))
                    }
                    _ => {}
                }
            });
            panel(ui, |ui| {
                ui.heading("Workspace");
                if files_available(row.phase) {
                    if !self.state.rows.is_empty() && !self.pending {
                        if ui
                            .button(if self.hidden {
                                "Include dotfiles · On"
                            } else {
                                "Include dotfiles · Off"
                            })
                            .small()
                            .outline()
                            .clicked()
                        {
                            self.hidden = !self.hidden
                        }
                        ui.text("2 MiB per file · 16 MiB total · 2,048 entries")
                            .text_sm()
                            .muted();
                    }

                    ui.row().gap(8).children(|ui| {
                        if row.phase != Phase::Retained
                            && ui.button("Import folder").small().outline().clicked()
                        {
                            action = Some(Action::Files {
                                op: Files::Import {
                                    id,
                                    hidden: self.hidden,
                                },
                            });
                        }
                        if ui.button("Files & export").small().outline().clicked() {
                            action = Some(Action::Files {
                                op: Files::Browse {
                                    id,
                                    hidden: self.hidden,
                                },
                            });
                        }
                    });
                } else {
                    ui.text("Inspect Resources before opening files.");
                }
                if self.targets.active == 0 {
                    if ui
                        .button(format!("Route r{}", row.profile))
                        .small()
                        .outline()
                        .clicked()
                    {
                        action = Some(NetOp::load(row.profile));
                    }
                    self.route(ui);
                    if row.gateway == network::Egress::FetchV1
                        && ui.button("Review HTTPS access").small().outline().clicked()
                    {
                        action = Some(Action::Network {
                            op: NetOp::Review {
                                id,
                                revision: row.profile,
                            },
                        });
                    }
                    if row.gateway == network::Egress::ModelsV1 {
                        ui.text("GET api.anthropic.com · No key").text_sm().muted();
                        if ui.button("Check API status").small().outline().clicked() {
                            action = Some(Action::Network {
                                op: NetOp::Gateway {
                                    id,
                                    revision: row.profile,
                                },
                            });
                        }
                    }
                }
            });
        });
        action
    }
}
