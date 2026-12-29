//! One inherited private channel for the local development view. No listeners.
mod diagnostics;
mod hosts;
#[cfg(test)]
pub(super) use hosts::exercise_hosts;
mod keys;
mod limits;
mod messages;
#[cfg(test)]
pub(super) use messages::exercise_messages;
mod settings;
mod terminal;
use super::transfer::{Failure, Files, Grant, Page};
use super::*;
use crate::{
    ipc,
    view::{header, panel, theme},
};
use cpui::{App, Color, Ui};
use doctor::events::{self, Error as Reason, Kind, Trace};
use network::NetOp;
use settings::Settings;
use std::{
    io,
    os::{fd::OwnedFd, unix::net::UnixDatagram},
    process::{Command, ExitCode, Stdio},
    time::{Duration, Instant},
};
#[cfg(test)]
pub(super) use terminal::{exercise_terminal, launch_code_view};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    context: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<remote::Draft>,
    version: u32,
    grant: u64,
    request: u64,
    generation: u64,
    after: u64,
    action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payload: Option<execution::Payload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<api::Draft>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft: Option<network::Profile>,
}
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Snapshot {
    #[serde(rename = "x", default, skip_serializing_if = "std::ops::Not::not")]
    endpoint_changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<Result<doctor::Page, Code>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resources: Option<Result<resources::Page, Code>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hosts: Option<remote::Page>,
    request: u64,
    generation: u64,
    pub(super) seq: u64,
    pub(super) rows: Vec<Row>,
    events: Vec<Activity>,
    confirm: Option<(u64, u64)>,
    pub(super) error: Option<Code>,
    done: bool,
    file: Option<Page>,
    #[serde(skip_serializing_if = "Option::is_none")]
    execution: Option<Result<execution::Page, execution::Fault>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api: Option<Result<api::Page, api::Fault>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<Settings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) credential: Option<Result<credentials::Page, credentials::Fault>>,
}
// Only send fields displayed in the activity list. Keep a full dashboard
// within the macOS local datagram budget even with 12 revision references.
#[derive(Clone, Serialize, Deserialize)]
struct Activity {
    #[serde(rename = "s")]
    seq: u64,
    #[serde(rename = "o")]
    operation: u64,
    id: u64,
    #[serde(rename = "p")]
    phase: Phase,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Row {
    id: u64,
    #[serde(rename = "n")]
    name: Workspace,
    #[serde(rename = "t")]
    template: Template,
    #[serde(rename = "p")]
    pub(super) phase: Phase,
    #[serde(rename = "r")]
    profile: u8,
    #[serde(
        rename = "g",
        default,
        skip_serializing_if = "network::Egress::offline"
    )]
    gateway: network::Egress,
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
                    profile: r.profile,
                    gateway: if r.phase == Phase::Running
                        || book
                            .profile(r.profile)
                            .is_ok_and(|p| p.egress == network::Egress::MessagesV1)
                    {
                        book.profile(r.profile)
                            .map(|p| p.egress)
                            .unwrap_or_default()
                    } else {
                        network::Egress::Offline
                    },
                })
                .collect(),
            events: book
                .events
                .iter()
                .rev()
                .take(5)
                .map(|event| Activity {
                    seq: event.seq,
                    operation: event.operation,
                    id: event.id,
                    phase: event.phase,
                })
                .collect(),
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
    let selected = run.hosts.active.as_ref().map_or(&run.book, |c| &c.run.book);
    let valid = req.context == run.hosts.id()
        && req.generation == selected.generation
        && req.after == selected.seq;
    let host = if let Action::Host { op } = req.action {
        Some(op)
    } else {
        None
    };
    let wrong_context = req.context != run.hosts.id()
        || (run.hosts.id() != 0 && req.generation != selected.generation);
    let stale = run.hosts.stale();
    if let Action::Doctor { op } = req.action
        && valid
        && diagnostics::clean(&req)
    {
        run.hosts.invalidate();
        return if let Some(c) = run.hosts.active.as_mut() {
            diagnostics::reply(socket, &mut c.run, req, stale, op)
        } else {
            diagnostics::reply(socket, run, req, false, op)
        };
    }
    run.doctor.invalidate();
    if let Some(c) = run.hosts.active.as_mut() {
        c.run.doctor.invalidate()
    }
    if host.is_some()
        || wrong_context
        || req.host.is_some()
        || stale
        || (run.hosts.id() != 0 && !remote::permitted(req.action))
    {
        clear_reviews(run);
        if let Some(c) = run.hosts.active.as_mut() {
            clear_reviews(&mut c.run)
        }
        let accepted = valid
            && host.is_some()
            && req.payload.is_none()
            && req.message.is_none()
            && req.draft.is_none()
            && req.host.is_some() == matches!(host, Some(remote::Op::Review { .. }));
        let op = if accepted {
            host.unwrap()
        } else {
            remote::Op::List
        };
        let trace = Trace::new(req.context, request);
        let mut page = run.hosts.handle(&run.store, op, req.host);
        if !accepted {
            page.fault = Some(if stale {
                remote::Fault::Stale
            } else {
                remote::Fault::Conflict
            })
        }
        if op != remote::Op::List || page.fault.is_some() {
            Trace {
                context: if page.selected != 0 {
                    page.selected
                } else {
                    page.active
                },
                ..trace
            }
            .finish(
                &run.store,
                Kind::Host,
                None,
                None,
                None,
                page.fault.map(Reason::Ssh),
            );
        }
        let book = run.hosts.active.as_ref().map_or(&run.book, |c| &c.run.book);
        return ipc::send(
            socket,
            &Snapshot {
                request,
                generation: book.generation,
                seq: book.seq,
                done: true,
                hosts: Some(page),
                ..Default::default()
            },
        );
    }
    run.hosts.invalidate();
    if let Some(c) = run.hosts.active.as_mut() {
        serve_selected(socket, &mut c.run, req)
    } else {
        serve_selected(socket, run, req)
    }
}

fn clear_reviews<E: Engine>(run: &mut Runtime<E>) {
    run.cleanup = None;
    run.review = None;
    run.confirmation = None;
    run.credential_review = None;
    run.gateway_preview = None;
    run.code.clear();
    run.api_service.clear();
}

fn progress(socket: &UnixDatagram, request: u64) -> io::Result<Publisher> {
    let sender = socket.try_clone()?;
    Ok(Box::new(move |book| {
        // A detached view cannot cancel an accepted operation.
        let _ = ipc::send(&sender, &Snapshot::at(book, request));
    }))
}

fn serve_selected<E: Engine>(
    socket: &UnixDatagram,
    run: &mut Runtime<E>,
    req: Request,
) -> io::Result<()> {
    let request = req.request;
    let trace = Trace::new(req.context, request);
    if let Action::Resources { op } = req.action {
        let plan = run.cleanup.take();
        clear_reviews(run);
        let page = if req.generation == run.book.generation
            && req.after == run.book.seq
            && req.message.is_none()
            && req.payload.is_none()
            && req.draft.is_none()
        {
            run.cleanup = plan;
            if matches!(op, resources::Op::Confirm { .. }) {
                run.publish = Some(progress(socket, request)?);
            }
            let page = run.resources(op);
            run.publish = None;
            page
        } else {
            Err(Code::Denied)
        };
        if matches!(op, resources::Op::Confirm { .. }) {
            let error = match &page {
                Err(e) => Some(Reason::Runtime(*e)),
                Ok(resources::Page::Finished { failed: 1.., .. }) => Some(Reason::Partial),
                _ => None,
            };
            trace.finish(&run.store, Kind::Cleanup, None, None, None, error);
        }
        return ipc::send(
            socket,
            &Snapshot {
                request,
                generation: run.book.generation,
                seq: run.book.seq,
                resources: Some(page),
                done: true,
                ..Default::default()
            },
        );
    }
    run.cleanup = None;
    if !matches!(
        req.action,
        Action::Execution {
            op: execution::Op::StartCode { .. },
            ..
        }
    ) {
        run.code.clear();
    }
    if let Action::Api { id, op } = req.action {
        run.confirmation = None;
        run.review = None;
        run.gateway_preview = None;
        run.credential_review = None;
        let page = if req.generation == run.book.generation
            && req.after == run.book.seq
            && req.payload.is_none()
            && req.draft.is_none()
        {
            run.messages(id, op, req.message)
        } else {
            run.api_service.clear();
            Err(api::Fault::Denied)
        };
        if let Some((kind, session, error)) = events::api_event(op, &page) {
            trace.finish(
                &run.store,
                kind,
                Some(id),
                session,
                run.book.get(id).ok().map(|r| r.profile),
                error,
            );
        }
        return ipc::send(
            socket,
            &Snapshot {
                request,
                generation: run.book.generation,
                seq: run.book.seq,
                api: Some(page),
                done: true,
                ..Default::default()
            },
        );
    }
    run.api_service.clear();
    if req.message.is_some() {
        return Ok(());
    }
    if let Action::Execution { id, op } = req.action {
        run.confirmation = None;
        run.review = None;
        run.gateway_preview = None;
        run.credential_review = None;
        let reply = if req.generation == run.book.generation
            && req.after == run.book.seq
            && req.draft.is_none()
        {
            run.execute(id, op, req.payload)
        } else {
            Err(execution::Fault::Denied)
        };
        if let Some((kind, session, error)) = events::execution_event(op, &reply) {
            trace.finish(
                &run.store,
                kind,
                Some(id),
                session,
                run.book.get(id).ok().map(|r| r.profile),
                error,
            );
        }
        return ipc::send(
            socket,
            &Snapshot {
                request,
                generation: run.book.generation,
                seq: run.book.seq,
                execution: Some(reply),
                done: true,
                ..Default::default()
            },
        );
    }
    if req.payload.is_some() {
        return Ok(());
    }
    if let Action::Credential { slot, op } = req.action
        && req.generation == run.book.generation
        && req.after == run.book.seq
        && req.draft.is_none()
    {
        run.gateway_preview = None;
        return keys::reply(socket, run, req, slot, op);
    }
    run.credential_review = None;
    if let Action::Network { op } = req.action
        && req.generation == run.book.generation
        && req.after == run.book.seq
    {
        return settings::reply(socket, run, req, op);
    }
    run.gateway_preview = None;
    if let Action::Network {
        op: NetOp::Review { revision, .. } | NetOp::Gateway { revision, .. },
    } = req.action
    {
        network::audit(revision, network::Finding::Failure(network::Problem::Stale));
    }
    if let Action::Files { op } = req.action
        && req.generation == run.book.generation
        && req.after == run.book.seq
    {
        return transfer_reply(socket, run, req, op);
    }
    run.publish = Some(progress(socket, request)?);
    let result = if matches!(req.action, Action::Remove { .. }) {
        // Raw rm is an internal recovery operation. The view must supply a reviewed plan.
        Err(Code::Denied)
    } else if req.action != Action::Refresh
        && (req.generation != run.book.generation || req.after != run.book.seq)
    {
        Err(Code::SnapshotRequired)
    } else {
        run.apply(req.action)
    };
    run.publish = None;
    let operation = match req.action {
        Action::Create { id, .. } => Some((Kind::Create, Some(id))),
        Action::Stop { id } => Some((Kind::Stop, Some(id))),
        Action::Purge { id, .. } => Some((Kind::Purge, Some(id))),
        Action::Refresh if result.is_err() => Some((Kind::Refresh, None)),
        _ => None,
    };
    if let Some((kind, id)) = operation {
        trace.finish(
            &run.store,
            kind,
            id,
            None,
            id.and_then(|i| run.book.get(i).ok().map(|r| r.profile)),
            result.err().map(Reason::Runtime),
        );
    }
    let mut reply = Snapshot::at(&run.book, request);
    reply.done = true;
    reply.endpoint_changed = run.endpoint_changed();
    reply.error = result.err();
    reply.confirm = run.confirmation.map(|(id, token, _)| (id, token));
    ipc::send(socket, &reply)
}

// Request zero is reserved for loss of the selected tunnel. Never retry a write.
fn notify_disconnect<E: Engine>(socket: &UnixDatagram, run: &mut Runtime<E>) -> Result<(), Code> {
    if run.hosts.disconnected() {
        let page = run.hosts.handle(&run.store, remote::Op::List, None);
        if let Some(c) = run.hosts.active.as_mut() {
            Trace::new(page.active, 0).finish(
                &c.run.store,
                Kind::Disconnect,
                None,
                None,
                None,
                Some(Reason::Ssh(remote::Fault::Stale)),
            );
            clear_reviews(&mut c.run);
            let book = &c.run.book;
            ipc::send(
                socket,
                &Snapshot {
                    generation: book.generation,
                    seq: book.seq,
                    done: true,
                    hosts: Some(page),
                    ..Default::default()
                },
            )
            .map_err(|_| Code::Unavailable)?;
        }
    }
    Ok(())
}

fn controller() -> Result<(), Code> {
    let root = std::env::home_dir()
        .ok_or(Code::InvalidConfig)?
        .join(".fencel-local");
    rustix::process::setrlimit(
        rustix::process::Resource::Core,
        rustix::process::Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )
    .map_err(|_| Code::Unavailable)?;
    let mut run = Docker::selected().and_then(|d| Runtime::open(&root, d));
    let mut startup = diagnostics::Startup::default();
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
        let served = match &mut run {
            Ok(runtime) => {
                notify_disconnect(&server, runtime)?;
                serve(&server, runtime, grant, &mut last)
            }
            Err(error) => startup.serve(&server, grant, &mut last, &root, *error),
        };
        if let Err(e) = served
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
    targets: hosts::State,
    next_check: Option<Instant>,
    socket: UnixDatagram,
    pub(super) grant: u64,
    request: u64,
    pub(super) state: Snapshot,
    pending: bool,
    messages: messages::View,
    terminal: terminal::State,
    transfer: bool,
    credential_pending: bool,
    diagnosing: bool,
    network_op: Option<NetOp>,
    drafts: settings::Drafts,
    next: (u8, network::Route, network::Egress),
    cancelled: bool,
    hidden: bool,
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
            targets: hosts::State::default(),
            next_check: None,
            grant: 0,
            request: 0,
            state: Snapshot::default(),
            pending: false,
            messages: messages::View::default(),
            terminal: terminal::State::default(),
            transfer: false,
            credential_pending: false,
            diagnosing: false,
            network_op: None,
            drafts: settings::Drafts::default(),
            next: (0, network::Route::Offline, network::Egress::Offline),
            cancelled: false,
            hidden: false,
            clock: Instant::now(),
            template: Template::Dev,
            name: Workspace::Studio,
        })
    }
    pub(super) fn send(&mut self, action: Action) -> Result<(), Code> {
        if self.pending {
            return Err(Code::Conflict);
        }
        let draft = match action {
            Action::Network {
                op: NetOp::Test { .. } | NetOp::Save { .. },
            } => {
                let draft = &self.state.settings.as_ref().ok_or(Code::Denied)?.draft;
                draft.validate().map_err(|_| Code::InvalidConfig)?;
                Some(draft.clone())
            }
            _ => None,
        };
        self.network_op = match action {
            Action::Network { op } => Some(op),
            _ => None,
        };
        self.diagnosing = matches!(action, Action::Doctor { .. });
        self.credential_pending = matches!(
            action,
            Action::Credential { .. }
                | Action::Network {
                    op: NetOp::ProxyKey { .. }
                }
        );
        self.transfer = matches!(action, Action::Files { .. });
        if self.transfer {
            self.hidden = false;
        }
        self.cancelled = false;
        self.request += 1;
        let req = Request {
            context: self.targets.active,
            host: matches!(
                action,
                Action::Host {
                    op: remote::Op::Review { .. }
                }
            )
            .then(|| self.targets.draft()),
            version: VERSION,
            grant: self.grant,
            request: self.request,
            generation: self.state.generation,
            after: self.state.seq,
            action,
            message: if let Action::Api { id, op } = action {
                self.messages.id = id;
                (op == api::Op::Review).then(|| self.messages.draft.clone())
            } else {
                None
            },
            payload: if let Action::Execution { id, op } = action {
                self.terminal.polling = matches!(op, execution::Op::Read { .. });
                self.terminal.id = id;
                self.terminal.payload.take()
            } else {
                self.terminal.polling = false;
                None
            },
            draft,
        };
        ipc::send(&self.socket, &req).map_err(|_| Code::Unavailable)?;
        if !matches!(self.network_op, Some(NetOp::Test { .. })) {
            self.drafts = settings::Drafts::default();
        }
        self.clock = Instant::now();
        self.pending = true;
        if matches!(action, Action::Create { .. }) {
            self.next = (0, network::Route::Offline, network::Egress::Offline);
        }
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
            let disconnect = msg.request == 0
                && !self.pending
                && self.targets.active != 0
                && msg.generation == self.state.generation
                && msg.seq >= self.state.seq
                && msg
                    .hosts
                    .as_ref()
                    .is_some_and(|p| p.stale && p.active == self.targets.active);
            if !disconnect && (!self.pending || msg.request != self.request) {
                continue;
            }
            if let Some(page) = &msg.hosts {
                if self.targets.active != page.active {
                    self.next = (0, network::Route::Offline, network::Egress::Offline);
                    self.template = Template::Dev;
                    self.hidden = false;
                }
                self.targets.accept(page);
            } else if msg.seq < self.state.seq {
                continue;
            }
            if msg.hosts.is_none()
                && self.state.generation != 0
                && self.state.generation != msg.generation
            {
                return Err(Code::SnapshotRequired);
            }
            self.pending = !msg.done;
            if let Some(Ok(page)) = &msg.execution {
                self.terminal.accept(page);
            } else if msg.execution.is_some() {
                self.terminal.failed();
            } else {
                self.terminal = terminal::State::default();
            }
            if let Some(Ok(page)) = &msg.api {
                self.messages.accept(page)?;
            } else if msg.api.is_none() {
                self.messages = messages::View::default();
            }
            self.state = msg;
            self.clock = Instant::now();
        }
        if self.pending
            && self.clock.elapsed()
                > Duration::from_secs(
                    if self.transfer
                        || self.diagnosing
                        || self.credential_pending
                        || matches!(self.network_op, Some(NetOp::Test { .. }))
                        || self.targets.active != 0
                        || self.state.resources.is_some()
                        || self.state.hosts.is_some()
                    {
                        180
                    } else {
                        45
                    },
                )
        {
            return Err(Code::Unavailable);
        }
        Ok(())
    }
    fn cancel(&self, action: Action) -> bool {
        ipc::send(
            &self.socket,
            &Request {
                context: self.targets.active,
                host: None,
                version: VERSION,
                grant: self.grant,
                request: self.request,
                generation: self.state.generation,
                after: self.state.seq,
                action,
                message: None,
                payload: None,
                draft: None,
            },
        )
        .is_ok()
    }
    fn content(&mut self, ui: &mut Ui<'_>) -> Option<Action> {
        if self.pending && self.diagnosing {
            ui.heading("Running diagnostics");
            if self.cancelled {
                ui.text("Cancellation requested");
            } else if ui.button("Cancel check").outline().clicked() {
                self.cancelled = self.cancel(Action::Doctor {
                    op: doctor::Op::Cancel,
                });
            }
            return None;
        }
        if !self.pending
            && let Some(page) = &self.state.diagnostics
        {
            return diagnostics::panel(ui, page);
        }
        if let Some(page) = &self.state.resources {
            return limits::panel(
                ui,
                page,
                self.clock.elapsed(),
                &self.targets.alias,
                self.pending,
            );
        }
        if let Some(page) = &self.state.hosts {
            return self.targets.panel(ui, page, self.pending);
        }
        let local = self.targets.active == 0;
        if let Some(page) = &self.state.api {
            return self.messages.panel(
                ui,
                page,
                self.pending,
                self.clock.elapsed(),
                self.state.error.is_some(),
            );
        }
        if let Some(page) = &self.state.execution {
            return self.terminal.panel(
                ui,
                page,
                self.pending,
                self.clock.elapsed(),
                self.state.error.is_some(),
            );
        }
        if self.pending && self.credential_pending {
            ui.heading("Waiting for Keychain");
            ui.text("Use the native Fencel dialog if prompted. No automatic retry.");
            return None;
        }
        if self.pending
            && let Some(op) = self.network_op
        {
            match op {
                NetOp::Test {
                    site: network::Site::Remote,
                    ..
                } => {
                    ui.heading("Checking remote support");
                    ui.text("Configuration check only. No network request.")
                        .muted();
                }
                NetOp::Test { .. } | NetOp::Gateway { .. } => {
                    ui.heading(
                        if matches!(op, NetOp::Gateway { .. }) && self.state.settings.is_some() {
                            "Waiting for the sandbox GET · 15 seconds"
                        } else if matches!(op, NetOp::Gateway { .. }) {
                            "Checking API status through the gateway"
                        } else {
                            "Testing route on this Mac"
                        },
                    );
                    if self.cancelled {
                        ui.text("Cancellation requested");
                    } else if ui.button("Cancel check").outline().clicked() {
                        self.cancelled = self.cancel(Action::Network { op: NetOp::Cancel });
                    }
                }
                NetOp::Review { .. } | NetOp::Load { .. } => {
                    ui.heading("Loading network settings");
                }
                NetOp::Save { .. } => {
                    ui.heading("Saving network revision");
                }
                NetOp::Cancel | NetOp::ProxyKey { .. } => {}
            }
            return None;
        }
        if !self.pending
            && self.state.error.is_none()
            && let Some(page) = &self.state.credential
        {
            return keys::panel(ui, page);
        }
        if !self.pending
            && self.state.error.is_none()
            && let Some(settings) = &mut self.state.settings
        {
            return settings.panel(ui, &mut self.next, &mut self.drafts);
        }
        if self.transfer && self.pending {
            ui.heading("Preparing files");
            if let Some(count) = self.state.file.as_ref().and_then(|p| p.progress) {
                ui.text(format!("{count} entries processed"));
            }
            if self.cancelled {
                ui.text("Cancellation requested");
            } else if ui.button("Cancel transfer").outline().clicked() {
                self.cancelled = self.cancel(Action::Files { op: Files::Cancel });
            }
            return None;
        }
        if !self.pending
            && self.state.error.is_none()
            && let Some(page) = &self.state.file
        {
            return files_panel(ui, page);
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
                if !self.pending && ui.button("Hosts").outline().clicked() {
                    action = Some(Action::Host {
                        op: remote::Op::List,
                    })
                }
                if local && !self.pending && ui.button("Credentials").outline().clicked() {
                    action = Some(keys::open(self.name));
                }
                if local && !self.pending && ui.button("Network settings").outline().clicked() {
                    action = Some(NetOp::load(self.next.0));
                }
                if !self.pending && ui.button("Refresh").outline().clicked() {
                    action = Some(Action::Refresh)
                }
            });
        ui.row().w_fill().items_center().justify_between().children(|ui|{
            ui.text("Linux ARM64   /   No direct egress   /   1 CPU   /   512 MiB   /   64 processes").muted();
            if !self.pending && ui.button("Diagnostics").outline().clicked(){action=Some(diagnostics::open(if local{self.next.0}else{0}))}
        });
        if self.pending {
            ui.text("Checking resources…").muted();
        }
        if self.state.endpoint_changed {
            ui.text("Docker endpoint changed since launch. The daemon or socket forwarder may have restarted.");
        }
        if let Some(code) = self.state.error {
            ui.heading(format!("Last operation: {code:?}"));
            let hint = match code {
                Code::StorageFull => {
                    "Storage full. Free space on the host or engine, then reopen and inspect before retrying."
                }
                Code::IsolationUnavailable => {
                    "Network isolation check failed. Compute removed. Refresh to review retained files."
                }
                Code::GatewayUnavailable => {
                    "Gateway verification failed. Compute removed. Refresh to review retained files."
                }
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
                ui.text("15 min lifetime · 5 min idle · Files retained on expiry.")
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
                            (Template::Assistant, "Assistant"),
                        ] {
                            if !local && t == Template::Assistant {
                                continue;
                            }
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
                    if !self.state.rows.is_empty()
                        && ui.button("Preview cleanup").small().outline().clicked()
                    {
                        action = Some(limits::action(resources::Op::Review { only: None }))
                    }
                    let route = match self.next.1 {
                        network::Route::Offline => "Offline",
                        network::Route::Direct => "Direct",
                        network::Route::Proxy => "HTTP proxy",
                        network::Route::ExplicitBypass => "Direct · Proxy bypass",
                    };
                    ui.text(format!("Next check · {route} (r{})", self.next.0))
                        .text_sm();
                    if self.next.2 == network::Egress::CodeV1 {
                        ui.text("Claude Code · Assistant only · Paid session")
                            .text_sm()
                            .font_medium();
                    } else if self.next.2 == network::Egress::MessagesV1 {
                        ui.text("Claude API · Paid approval per message")
                            .text_sm()
                            .font_medium();
                    } else if self.next.2 == network::Egress::FetchV1 {
                        ui.text("HTTPS GET · Approval per request")
                            .text_sm()
                            .font_medium();
                    } else if self.next.2 == network::Egress::ModelsV1 {
                        ui.text("Gateway v1 · API status only")
                            .text_sm()
                            .font_medium();
                    }
                    if self
                        .state
                        .rows
                        .iter()
                        .any(|r| r.name == self.name && r.phase != Phase::Retained)
                    {
                        ui.text("This slot is occupied.").muted();
                    } else if self.next.2 == network::Egress::CodeV1
                        && self.template != Template::Assistant
                    {
                        ui.text("Select the assistant template.").muted();
                    } else if ui.button("Create sandbox").primary().clicked() {
                        match random() {
                            Ok(id) => {
                                action = Some(Action::Create {
                                    profile: self.next.0,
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
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.text(format!("{id:016x}")).mono().text_sm();
                        if local
                            && !self.pending
                            && ui
                                .button(format!("Route r{}", row.profile))
                                .small()
                                .outline()
                                .clicked()
                        {
                            action = Some(NetOp::load(row.profile));
                        }
                        let code = row.gateway == network::Egress::CodeV1;
                        if !self.pending
                            && ui
                                .button(if code { "Claude Code" } else { "Terminal" })
                                .small()
                                .outline()
                                .clicked()
                        {
                            self.terminal.code = code;
                            action = Some(Action::Execution {
                                id,
                                op: execution::Op::List,
                            });
                        }
                    });
                    if self.pending {
                        continue;
                    }
                    if row.gateway == network::Egress::MessagesV1
                        && ui.button("Claude API").small().outline().clicked()
                    {
                        action = Some(Action::Api {
                            id,
                            op: api::Op::Open,
                        })
                    }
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
                    if matches!(
                        row.phase,
                        Phase::Running | Phase::Restarted | Phase::Stopped | Phase::Retained
                    ) {
                        ui.row().gap(6).children(|ui| {
                            if row.phase != Phase::Retained
                                && ui.button("Import folder").small().outline().clicked()
                            {
                                action = Some(Action::Files {
                                    op: Files::Import {
                                        id,
                                        hidden: self.hidden,
                                    },
                                })
                            }
                            if ui.button("Files & export").small().outline().clicked() {
                                action = Some(Action::Files {
                                    op: Files::Browse {
                                        id,
                                        hidden: self.hidden,
                                    },
                                })
                            }
                        });
                    }
                    if ui.button("Resources").small().outline().clicked() {
                        action = Some(limits::action(resources::Op::Inspect { id }))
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
                    ui.separator();
                }
            });
        });
        ui.heading("Recent activity");
        for e in &self.state.events {
            ui.text(format!(
                "{:02}   op {}   {:016x}   {:?}",
                e.seq, e.operation, e.id, e.phase
            ))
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
        let watch = self.state.api.is_none()
            && self.state.execution.is_none()
            && self.state.settings.is_none()
            && self.state.credential.is_none()
            && !self.state.rows.is_empty()
            && self.state.error.is_none()
            && self.state.confirm.is_none();
        // Wake an idle CPUI view for controller notices without polling Docker.
        if !self.pending
            && self.targets.active != 0
            && self.state.hosts.as_ref().is_none_or(|p| !p.stale)
            && self.next_check.is_none_or(|next| Instant::now() >= next)
        {
            let delay = Duration::from_secs(2);
            self.next_check = Some(Instant::now() + delay);
            let wake = ui.waker();
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                wake.wake();
            });
        }
        if awaiting_reply
            && !self.pending
            && (watch
                || self.state.execution.is_some()
                || self.state.api.is_some()
                || self.state.resources.is_some())
        {
            let delay = if watch || self.state.resources.is_some() {
                Duration::from_secs(10)
            } else {
                Duration::from_millis(300)
            };
            let wake = ui.waker();
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                wake.wake();
            });
        }
        ui.column().fill().bg(Color::hex(0xf4f7f6)).children(|ui| {
            if self.targets.active == 0 {
                header(ui, "LOCAL DEVELOPMENT")
            } else {
                header(ui, &format!("SSH  /  {}", self.targets.alias))
            }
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

fn files_panel(ui: &mut Ui<'_>, page: &Page) -> Option<Action> {
    let token = page.token;
    let mut choice = None;
    ui.row()
        .w_fill()
        .justify_between()
        .items_center()
        .children(|ui| {
            ui.heading(if page.complete {
                "Transfer complete"
            } else if page.import {
                "Import preview"
            } else {
                "Workspace files"
            });
            if ui
                .button(if page.complete || page.error.is_some() {
                    "Back to sandboxes"
                } else {
                    "Cancel"
                })
                .outline()
                .clicked()
            {
                choice = Some(Action::Refresh)
            }
        });
    if let Some(error) = page.error {
        let hint = match error {
            Failure::Rejected => {
                "Transfer refused. Check file types, access, reserved names and size limits."
            }
            Failure::Conflict => {
                "Target already exists. No files were overwritten. Use a new folder or workspace."
            }
            Failure::Expired => "The selection expired. Start a new preview.",
            Failure::Unavailable => {
                "Check the local engine and volume owner, then start a new preview."
            }
            Failure::DiskFull => {
                "Storage full. Free space on the destination, then review and retry."
            }
            Failure::UnknownOutcome => {
                "Publication unconfirmed. Inspect the destination before retrying."
            }
            Failure::Cancelled => "Transfer cancelled. No files were published.",
        };
        ui.text(hint);
        return choice;
    }
    let files = if page.files == 1 { "file" } else { "files" };
    let bytes = if page.bytes == 1 { "byte" } else { "bytes" };
    ui.text(format!(
        "{} {files}   /   {} {bytes}   /   {} skipped",
        page.files, page.bytes, page.skipped
    ))
    .mono()
    .text_sm();
    if page.import {
        ui.text(format!(
            "This Mac · {}   →   Linux · /workspace/project",
            page.folder
        ));
    } else if page.folder.is_empty() {
        ui.text("Linux · /workspace   →   This Mac · Choose a folder");
    } else {
        ui.text(format!(
            "Linux · /workspace   →   This Mac · {}/{}",
            page.folder, page.target
        ));
    }
    if page.complete {
        return choice;
    }
    if page.conflict {
        ui.text("The destination exists. Keep it and export a separate copy.");
        if ui.button("Save separate copy").primary().clicked() {
            choice = Some(Action::Files {
                op: Files::Commit {
                    token,
                    save_copy: true,
                },
            });
        }
        return choice;
    }
    ui.row().w_fill().gap(14).items_stretch().children(|ui| {
        panel(ui, |ui| {
            if page.count == 0 {
                ui.text("Empty folder").muted();
            }
            let start = page.index / transfer::PAGE * transfer::PAGE;
            for (n, name) in page.names.iter().enumerate() {
                let index = start + n;
                let button = ui.button(name).small();
                if (if index == page.index {
                    button.primary()
                } else {
                    button.outline()
                })
                .clicked()
                {
                    choice = Some(Action::Files {
                        op: Files::Select { token, index },
                    })
                }
            }
            ui.row().gap(8).children(|ui| {
                if start > 0 && ui.button("Previous").small().clicked() {
                    choice = Some(Action::Files {
                        op: Files::Select {
                            token,
                            index: start - 1,
                        },
                    })
                }
                if start + transfer::PAGE < page.count && ui.button("Next").small().clicked() {
                    choice = Some(Action::Files {
                        op: Files::Select {
                            token,
                            index: start + transfer::PAGE,
                        },
                    })
                }
            });
        });
        panel(ui, |ui| {
            ui.text("Plain text preview").font_semibold();
            ui.text(&page.selected).text_sm().muted();
            ui.text(&page.text).mono().text_sm();
        });
    });
    if page.files > 0 {
        let label = if page.import {
            "Confirm import"
        } else if page.folder.is_empty() {
            "Choose destination"
        } else {
            "Confirm export"
        };
        if ui.button(label).primary().clicked() {
            let op = if !page.import && page.folder.is_empty() {
                Files::Destination { token }
            } else {
                Files::Commit {
                    token,
                    save_copy: false,
                }
            };
            choice = Some(Action::Files { op })
        }
    }
    choice
}

fn transfer_reply<E: Engine>(
    socket: &UnixDatagram,
    run: &mut Runtime<E>,
    req: Request,
    op: Files,
) -> io::Result<()> {
    let mut response = Snapshot {
        request: req.request,
        generation: req.generation,
        seq: req.after,
        ..Default::default()
    };
    let timeout = socket.read_timeout()?;
    socket.set_read_timeout(Some(Duration::from_millis(1)))?;
    let mut pulse = |count| {
        response.file = Some(Page {
            progress: Some(count),
            ..Default::default()
        });
        ipc::send(socket, &response).map_err(|_| Failure::Cancelled)?;
        let mut buf = [0; crate::control::MAX_FRAME + 1];
        match socket.recv(&mut buf) {
            Ok(n) => {
                if let Ok(cancel) = serde_json::from_slice::<Request>(&buf[..n])
                    && cancel.grant == req.grant
                    && cancel.context == req.context
                    && cancel.host.is_none()
                    && cancel.version == VERSION
                    && cancel.request == req.request
                    && cancel.generation == req.generation
                    && cancel.after == req.after
                    && matches!(cancel.action, Action::Files { op: Files::Cancel })
                {
                    return Err(Failure::Cancelled);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return Err(Failure::Cancelled),
        }
        Ok(())
    };
    let trace = Trace::new(req.context, req.request);
    let id = match op {
        Files::Import { id, .. } | Files::Browse { id, .. } => Some(id),
        _ => run.review.as_ref().map(|r| r.id),
    };
    let page = run.files(op, &mut pulse, Grant::pick);
    trace.finish(
        &run.store,
        Kind::Transfer,
        id,
        None,
        None,
        page.as_ref().err().copied().map(Reason::Transfer),
    );
    socket.set_read_timeout(timeout)?;
    response.file = Some(page.unwrap_or_else(|e| Page {
        error: Some(e),
        ..Default::default()
    }));
    response.done = true;
    ipc::send(socket, &response)
}

#[cfg(test)]
pub(super) fn check_cancel(run: &mut Runtime<Docker>, id: u64) {
    let (server, view) = UnixDatagram::pair().unwrap();
    let mut last = 0;
    let mut client = Client::new(view).unwrap();
    client.grant = 123;
    client.state = Snapshot::at(&run.book, 0);
    client
        .send(Action::Files {
            op: Files::Browse { id, hidden: false },
        })
        .unwrap();
    ipc::send(
        &client.socket,
        &Request {
            context: 0,
            host: None,
            version: VERSION,
            grant: 123,
            request: 1,
            generation: run.book.generation,
            after: run.book.seq,
            payload: None,
            message: None,
            action: Action::Files { op: Files::Cancel },
            draft: None,
        },
    )
    .unwrap();
    serve(&server, run, 123, &mut last).unwrap();
    client.receive().unwrap();
    assert_eq!(
        client.state.file.as_ref().unwrap().error,
        Some(Failure::Cancelled)
    );
    assert!(run.review.is_none());
}

#[cfg(test)]
mod transfer_tests {
    use super::*;
    use crate::tests::{click, visible};
    #[test]
    fn file_review_keeps_markup_inert_and_requires_a_destination() {
        let (view, server) = UnixDatagram::pair().unwrap();
        let mut client = Client::new(view).unwrap();
        let mut ctx = cpui::Context::new(theme());
        let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
        client.state.file = Some(Page {
            token: 99,
            files: 1,
            count: 1,
            names: vec!["index.html".into()],
            text: "<html>inert</html>".into(),
            ..Default::default()
        });
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, "1 file   /   0 bytes   /   0 skipped"));
        assert!(visible(&ctx, "<html>inert</html>"));
        assert!(!visible(&ctx, "Confirm export"));
        click(&mut ctx, &mut target, &mut client, "Choose destination");
        assert_eq!(
            ipc::receive::<Request>(&server).unwrap().action,
            Action::Files {
                op: Files::Destination { token: 99 }
            }
        );
    }
}

#[cfg(test)]
#[test]
fn network_full_dashboard_fits_a_local_datagram() {
    let id = u64::MAX;
    let phase = Phase::CleanupRequired;
    let msg = Snapshot {
        request: id,
        generation: id,
        seq: id,
        done: true,
        rows: (0..12)
            .map(|_| Row {
                id,
                name: Workspace::Scratch,
                template: Template::Assistant,
                phase,
                profile: network::MAX_PROFILES as u8,
                gateway: network::Egress::ModelsV1,
            })
            .collect(),
        endpoint_changed: true,
        events: vec![
            Activity {
                seq: id,
                operation: id,
                id,
                phase
            };
            5
        ],
        confirm: Some((id, id)),
        error: Some(Code::SnapshotRequired),
        ..Default::default()
    };
    let len = serde_json::to_vec(&msg).unwrap().len();
    assert!(len <= 2048, "{len}");
    let (a, b) = UnixDatagram::pair().unwrap();
    ipc::send(&a, &msg).unwrap();
    ipc::receive::<Snapshot>(&b).unwrap();
}

#[test]
fn recovery_cleanup_publishes_ordered_progress_before_the_result() {
    use super::tests::Fake;
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let id = 32;
    run.apply(Action::Create {
        id,
        name: Workspace::Scratch,
        template: Template::Dev,
        profile: 0,
    })
    .unwrap();
    run.apply(Action::Stop { id }).unwrap();
    let resources::Page::Preview { token, .. } = run
        .resources(resources::Op::Review { only: Some(id) })
        .unwrap()
    else {
        panic!()
    };
    let (server, view) = UnixDatagram::pair().unwrap();
    let mut client = Client::new(view).unwrap();
    client.state = Snapshot::at(&run.book, 0);
    client
        .send(Action::Resources {
            op: resources::Op::Confirm { token },
        })
        .unwrap();
    serve(&server, &mut run, 0, &mut 0).unwrap();
    let mut next = client.state.seq + 1;
    for phase in [Phase::Deleting, Phase::Retained] {
        let progress: Snapshot = ipc::receive(&client.socket).unwrap();
        assert!(!progress.done);
        assert_eq!(progress.seq, next);
        assert_eq!(progress.events[0].id, id);
        assert_eq!(progress.events[0].operation, client.state.seq + 1);
        assert_eq!(progress.events[0].phase, phase);
        assert_eq!(progress.rows[0].phase, phase);
        next += 1;
    }
    let reply: Snapshot = ipc::receive(&client.socket).unwrap();
    assert!(reply.done);
    assert_eq!(reply.seq, next - 1);
    assert!(matches!(
        reply.resources,
        Some(Ok(resources::Page::Finished {
            removed: 1,
            failed: 0
        }))
    ));
    assert!(run.publish.is_none());
}
