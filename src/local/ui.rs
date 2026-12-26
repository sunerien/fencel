//! One inherited private channel for the local development view. No listeners.
use super::*;
use crate::{
    ipc,
    view::{header, panel, theme},
};
use cpui::{App, Color, Ui};
use std::{
    io,
    os::{fd::OwnedFd, unix::net::UnixDatagram},
    process::{Command, ExitCode, Stdio},
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u32,
    grant: u64,
    request: u64,
    generation: u64,
    after: u64,
    action: Action,
}
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Snapshot {
    request: u64,
    generation: u64,
    pub(super) seq: u64,
    pub(super) rows: Vec<Row>,
    events: Vec<Event>,
    confirm: Option<(u64, u64)>,
    pub(super) error: Option<Code>,
    done: bool,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Row {
    id: u64,
    name: Workspace,
    template: Template,
    pub(super) phase: Phase,
}
impl Snapshot {
    fn at(book: &Book, request: u64) -> Self {
        Self {
            request,
            generation: book.generation,
            seq: book.seq,
            rows: book
                .items
                .iter()
                .rev()
                .filter(|r| r.phase != Phase::Purged)
                .map(|r| Row {
                    id: r.id,
                    name: r.name,
                    template: r.template,
                    phase: r.phase,
                })
                .collect(),
            events: book.events.iter().rev().take(5).cloned().collect(),
            ..Default::default()
        }
    }
}

pub(super) fn serve<E: Engine>(
    socket: &UnixDatagram,
    run: &mut Runtime<E>,
    grant: u64,
    last: &mut u64,
) -> io::Result<()> {
    let mut buf = [0; crate::control::MAX_FRAME + 1];
    let len = socket.recv(&mut buf)?;
    if len == buf.len() || !crate::domain::is_object(&buf[..len]) {
        return Ok(());
    }
    let Ok(req) = serde_json::from_slice::<Request>(&buf[..len]) else {
        return Ok(());
    };
    let request = req.request;
    if req.grant != grant || req.version != VERSION || request <= *last {
        return ipc::send(
            socket,
            &Snapshot {
                request,
                error: Some(Code::Denied),
                done: true,
                ..Default::default()
            },
        );
    }
    *last = request;
    let progress = socket.try_clone()?;
    run.publish = Some(Box::new(move |book| {
        // A detached view cannot cancel an accepted operation.
        let _ = ipc::send(&progress, &Snapshot::at(book, request));
    }));
    let result = if req.action != Action::Refresh
        && (req.generation != run.book.generation || req.after != run.book.seq)
    {
        Err(Code::SnapshotRequired)
    } else {
        run.apply(req.action)
    };
    run.publish = None;
    let mut reply = Snapshot::at(&run.book, request);
    reply.done = true;
    reply.error = result.err();
    reply.confirm = run.confirmation.map(|(id, token, _)| (id, token));
    ipc::send(socket, &reply)
}

fn controller() -> Result<(), Code> {
    let root = std::env::home_dir()
        .ok_or(Code::InvalidConfig)?
        .join(".fencel-local");
    let mut run = Runtime::open(&root, Docker::selected()?)?;
    let grant = random()?;
    let mut last = 0;
    let io_err = |_: io::Error| Code::Unavailable;
    let (server, client) = UnixDatagram::pair().map_err(io_err)?;
    server
        .set_read_timeout(Some(Duration::from_millis(250)))
        .map_err(io_err)?;
    server
        .set_write_timeout(Some(Duration::from_millis(150)))
        .map_err(io_err)?;
    ipc::send(&server, &grant).map_err(io_err)?;
    let mut child = Command::new(std::env::current_exe().map_err(io_err)?)
        .arg("--local-view")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/")
        .stdin(Stdio::from(OwnedFd::from(client)))
        .spawn()
        .map_err(io_err)?;
    loop {
        if let Some(status) = child.try_wait().map_err(io_err)? {
            return if status.success() {
                Ok(())
            } else {
                Err(Code::Unavailable)
            };
        }
        if let Err(e) = serve(&server, &mut run, grant, &mut last)
            && !matches!(
                e.kind(),
                io::ErrorKind::WouldBlock
                    | io::ErrorKind::TimedOut
                    | io::ErrorKind::Interrupted
                    | io::ErrorKind::ConnectionRefused
            )
        {
            return Err(Code::Unavailable);
        }
    }
}

pub(crate) fn launch() -> ExitCode {
    match controller() {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => {
            eprintln!(
                "Local runtime: {code:?}. Check the selected local engine and private state directory."
            );
            ExitCode::FAILURE
        }
    }
}

pub(super) struct Client {
    socket: UnixDatagram,
    pub(super) grant: u64,
    request: u64,
    pub(super) state: Snapshot,
    pending: bool,
    clock: Instant,
    template: Template,
    name: Workspace,
}

impl Client {
    pub(super) fn new(socket: UnixDatagram) -> Result<Self, Code> {
        socket
            .set_nonblocking(true)
            .map_err(|_| Code::Unavailable)?;
        Ok(Self {
            socket,
            grant: 0,
            request: 0,
            state: Snapshot::default(),
            pending: false,
            clock: Instant::now(),
            template: Template::Dev,
            name: Workspace::Studio,
        })
    }
    pub(super) fn send(&mut self, action: Action) -> Result<(), Code> {
        if self.pending {
            return Err(Code::Conflict);
        }
        self.request += 1;
        let req = Request {
            version: VERSION,
            grant: self.grant,
            request: self.request,
            generation: self.state.generation,
            after: self.state.seq,
            action,
        };
        ipc::send(&self.socket, &req).map_err(|_| Code::Unavailable)?;
        self.clock = Instant::now();
        self.pending = true;
        self.state.confirm = None;
        Ok(())
    }
    pub(super) fn receive(&mut self) -> Result<(), Code> {
        let mut buf = [0; crate::control::MAX_FRAME + 1];
        loop {
            let len = match self.socket.recv(&mut buf) {
                Ok(size) => size,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => return Err(Code::Unavailable),
            };
            let msg: Snapshot =
                serde_json::from_slice(&buf[..len]).map_err(|_| Code::InvalidState)?;
            if !self.pending || msg.request != self.request || msg.seq < self.state.seq {
                continue;
            }
            if self.state.generation != 0 && self.state.generation != msg.generation {
                return Err(Code::SnapshotRequired);
            }
            self.pending = !msg.done;
            self.state = msg;
            self.clock = Instant::now();
        }
        if self.pending && self.clock.elapsed() > Duration::from_secs(45) {
            return Err(Code::Unavailable);
        }
        Ok(())
    }
    fn content(&mut self, ui: &mut Ui<'_>) -> Option<Action> {
        let mut action = None;
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.text("Local sandboxes").text_size(28).font_bold();
                if !self.pending && ui.button("Refresh").outline().clicked() {
                    action = Some(Action::Refresh)
                }
            });
        ui.text("Linux ARM64   /   Offline   /   1 CPU   /   512 MiB   /   64 processes")
            .muted();
        if self.pending {
            ui.text("Checking local resources…").muted();
        }
        if let Some(code) = self.state.error {
            ui.heading(format!("Last operation: {code:?}"));
            let hint = match code {
                Code::Denied => "Check ownership and your selected engine. No automatic retry.",
                Code::Conflict => "Review existing workspaces and refresh before trying again.",
                Code::InvalidState => "Preserve the journal and relaunch to recover from disk.",
                _ => {
                    "State is unconfirmed. Check Docker and the verified local images, then refresh."
                }
            };
            ui.text(hint);
            return action;
        }
        ui.row().w_fill().gap(16).items_stretch().children(|ui| {
            panel(ui, |ui| {
                ui.heading("New sandbox");
                ui.text("Runs a local readiness task for up to 15 minutes. No desktop or login.")
                    .muted();
                if !self.pending {
                    ui.row().gap(8).children(|ui| {
                        for name in [Workspace::Studio, Workspace::Scratch] {
                            let b = ui.button(format!("{name:?}")).small();
                            if (if self.name == name {
                                b.primary()
                            } else {
                                b.outline()
                            })
                            .clicked()
                            {
                                self.name = name
                            }
                        }
                    });
                    ui.row().gap(8).children(|ui| {
                        for (t, label) in [
                            (Template::Dev, "Development"),
                            (Template::Assistant, "Claude Code"),
                        ] {
                            let b = ui.button(label).small();
                            if (if self.template == t {
                                b.primary()
                            } else {
                                b.outline()
                            })
                            .clicked()
                            {
                                self.template = t
                            }
                        }
                    });
                    ui.text(&crate::domain::CATALOG.tools).text_sm();
                    if self
                        .state
                        .rows
                        .iter()
                        .any(|r| r.name == self.name && r.phase != Phase::Retained)
                    {
                        ui.text("This slot is occupied.").muted();
                    } else if ui.button("Create sandbox").primary().clicked() {
                        match random() {
                            Ok(id) => {
                                action = Some(Action::Create {
                                    id,
                                    name: self.name,
                                    template: self.template,
                                })
                            }
                            Err(err) => self.state.error = Some(err),
                        }
                    }
                }
            });
            panel(ui, |ui| {
                ui.heading("Workspaces");
                if self.state.rows.is_empty() {
                    ui.text("No workspaces yet.").muted();
                }
                for row in &self.state.rows {
                    let id = row.id;
                    ui.text(format!(
                        "{:?} · {} · {:?}",
                        row.name,
                        row.template.id(),
                        row.phase
                    ))
                    .font_semibold();
                    ui.text(format!("{id:016x}")).mono().text_sm();
                    if self.pending {
                        continue;
                    }
                    match row.phase {
                        Phase::Running | Phase::Restarted => {
                            if ui.button("Stop").outline().clicked() {
                                action = Some(Action::Stop { id })
                            }
                        }
                        Phase::Retained => {
                            if let Some((_, confirm)) =
                                self.state.confirm.filter(|(target, _)| *target == id)
                            {
                                ui.text("Delete all files in this volume permanently?");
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
                            action = Some(Action::Remove { id })
                        }
                        _ => {}
                    }
                    ui.separator();
                }
            });
        });
        ui.heading("Recent activity");
        for e in &self.state.events {
            ui.text(format!("{:02}   {:016x}   {:?}", e.seq, e.id, e.phase))
                .mono()
                .text_sm();
        }
        action
    }
}
impl App for Client {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let awaiting_reply = self.pending;
        if let Err(e) = self.receive() {
            self.pending = false;
            self.state.error = Some(e)
        }
        let watch = !self.state.rows.is_empty()
            && self.state.error.is_none()
            && self.state.confirm.is_none();
        if awaiting_reply && !self.pending && watch {
            let wake = ui.waker();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(10));
                wake.wake();
            });
        }
        ui.column().fill().bg(Color::hex(0xf4f7f6)).children(|ui| {
            header(ui, "LOCAL DEVELOPMENT");
            ui.scroll().fill().children(|ui| {
                ui.column().w_fill().p(28).gap(16).children(|ui| {
                    let mut action = self.content(ui);
                    if action.is_none()
                        && !self.pending
                        && watch
                        && self.clock.elapsed() > Duration::from_secs(10)
                    {
                        action = Some(Action::Refresh)
                    }
                    if let Some(a) = action
                        && let Err(err) = self.send(a)
                    {
                        self.state.error = Some(err)
                    }
                });
            });
        });
        if self.pending {
            ui.request_repaint();
        }
    }
}

pub(crate) fn view() -> ExitCode {
    let ready = || {
        let socket = ipc::inherited_socket()?;
        let grant = ipc::receive(&socket)?;
        let mut client = Client::new(socket)?;
        client.grant = grant;
        client.send(Action::Refresh)?;
        Ok::<_, Code>(client)
    };
    let Ok(client) = ready() else {
        return ExitCode::FAILURE;
    };
    let options = cpui::Options::new("Fencel · Local development")
        .size(940, 700)
        .min_size(800, 640)
        .theme(theme());
    if cpui::run(options, client).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
