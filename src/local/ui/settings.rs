//! Settings travel on the existing private, generation-bound controller channel.
use super::*;
use crate::local::network::*;

impl NetOp {
    pub(super) fn load(revision: u8) -> Action {
        Action::Network {
            op: Self::Load { revision },
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Details {
    site: Site,
    route: Route,
    dns: Dns,
    source: String,
    environment: String,
    policy: NetworkProfile,
    #[serde(skip_serializing_if = "Option::is_none")]
    gateway_id: Option<u64>,
    authentication: String,
    proxy_tls: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_removed: Option<bool>,
    destination: String,
    no_proxy: Option<String>,
}

impl Details {
    fn new(profile: &Profile, site: Site) -> Self {
        let route = profile.route();
        let dns = profile.dns(site);
        Self {
            site,
            route,
            dns,
            source: "local-profile".into(),
            environment: "ignored".into(),
            policy: NetworkProfile::Offline,
            gateway_id: None,
            authentication: "unchecked".into(),
            proxy_tls: profile.proxy_tls(),
            key_removed: None,
            destination: if matches!(profile.egress, Egress::MessagesV1 | Egress::CodeV1) {
                "https://api.anthropic.com/v1/messages".into()
            } else if profile.egress == Egress::FetchV1 {
                format!("https://{}:443", profile.origin)
            } else {
                "https://api.anthropic.com/v1/models".into()
            },
            no_proxy: profile.bypass.then(|| "api.anthropic.com".into()),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Settings {
    revision: u8,
    latest: u8,
    saved: Profile,
    pub(super) draft: Profile,
    details: Details,
    report: Option<Report>,
    problem: Option<Problem>,
    saved_now: bool,
    #[serde(skip)]
    stale: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pinned: Vec<u64>,
}

pub(super) fn cancelled(socket: &UnixDatagram, req: &Request) -> bool {
    let mut buf = [0; crate::control::MAX_FRAME + 1];
    match socket.recv(&mut buf) {
        Ok(n) => {
            n < buf.len()
                && crate::domain::is_object(&buf[..n])
                && serde_json::from_slice::<Request>(&buf[..n]).is_ok_and(|c| {
                    c.version == VERSION
                        && c.context == req.context
                        && c.host.is_none()
                        && c.grant == req.grant
                        && c.request == req.request
                        && req.generation == c.generation
                        && req.after == c.after
                        && if matches!(req.action, Action::Host { .. }) {
                            diagnostics::clean(&c)
                                && c.action
                                    == Action::Host {
                                        op: remote::Op::Cancel,
                                    }
                        } else if matches!(req.action, Action::Wizard { .. }) {
                            diagnostics::clean(&c)
                                && c.action
                                    == Action::Wizard {
                                        op: wizard::Op::Cancel,
                                    }
                        } else if matches!(req.action, Action::Doctor { .. } | Action::Refresh) {
                            diagnostics::clean(&c)
                                && c.action
                                    == Action::Doctor {
                                        op: doctor::Op::Cancel,
                                    }
                        } else {
                            c.action == Action::Network { op: NetOp::Cancel }
                        }
                })
        }
        Err(e) => !matches!(
            e.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ),
    }
}

pub(super) fn reply<E: Engine>(
    socket: &UnixDatagram,
    run: &mut Runtime<E>,
    req: Request,
    op: NetOp,
) -> io::Result<()> {
    run.confirmation = None;
    run.review = None;
    let mut response = Snapshot {
        request: req.request,
        generation: req.generation,
        seq: req.after,
        done: true,
        ..Default::default()
    };
    let revision = match op {
        NetOp::Load { revision } | NetOp::Save { revision, .. } | NetOp::Test { revision, .. } => {
            revision
        }
        NetOp::Review { revision, .. }
        | NetOp::Gateway { revision, .. }
        | NetOp::ProxyKey { revision, .. } => revision,
        NetOp::Cancel => return Ok(()),
    };
    let preview = run.gateway_preview.take();
    let Ok(saved) = run.book.profile(revision) else {
        if matches!(op, NetOp::Review { .. } | NetOp::Gateway { .. }) {
            audit(revision, Finding::Failure(Problem::Stale));
        }
        response.error = Some(Code::Conflict);
        return ipc::send(socket, &response);
    };
    let mut page = Settings {
        revision,
        latest: run.book.profiles.len() as u8,
        draft: saved.clone(),
        details: Details::new(&saved, Site::Mac),
        saved,
        report: None,
        problem: None,
        saved_now: false,
        stale: false,
        pinned: vec![],
    };
    if let NetOp::ProxyKey { remove, .. } = op {
        use credentials::proxy::Intent;
        if req.draft.is_some() || page.saved.secret.is_none() {
            page.problem = Some(Problem::Stale);
        } else {
            let intent = if remove {
                Intent::Remove
            } else {
                Intent::Store
            };
            match run.authorize_proxy(revision, &page.saved, intent) {
                Ok(_) => page.details.key_removed = Some(remove),
                Err(e) => page.problem = Some(e),
            }
        }
    } else if let NetOp::Review { id, .. } = op {
        if page.saved.egress != Egress::FetchV1
            || req.draft.is_some()
            || run.gateway_resource(id, revision).is_err()
        {
            audit(revision, Finding::Failure(Problem::PolicyDenied));
            response.error = Some(Code::Denied);
            return ipc::send(socket, &response);
        }
        run.gateway_preview = Some((id, revision, req.request, Instant::now()));
        page.details.gateway_id = Some(id);
    } else if !matches!(op, NetOp::Load { .. }) {
        if let NetOp::Gateway { id, .. } = op
            && page.saved.egress == Egress::FetchV1
            && !preview.is_some_and(|(target, rev, request, at)| {
                id == target
                    && rev == revision
                    && request.checked_add(1) == Some(req.request)
                    && at.elapsed() <= Duration::from_secs(30)
            })
        {
            audit(revision, Finding::Failure(Problem::PolicyDenied));
            response.error = Some(Code::Denied);
            return ipc::send(socket, &response);
        }
        let draft = match op {
            NetOp::Gateway { .. } => req.draft.is_none().then_some(&page.saved),
            _ => req.draft.as_ref().filter(|d| d.validate().is_ok()),
        };
        let Some(draft) = draft else {
            if matches!(op, NetOp::Gateway { .. }) {
                audit(revision, Finding::Failure(Problem::InvalidProfile));
            }
            page.problem = Some(Problem::InvalidProfile);
            response.settings = Some(page);
            return ipc::send(socket, &response);
        };
        page.draft = draft.clone();
        page.details = Details::new(draft, Site::Mac);
        match op {
            NetOp::Save { expected, .. } => match run.save_profile(expected, draft.clone()) {
                Ok(index) => {
                    page.saved_now = true;
                    page.saved = draft.clone();
                    page.revision = index;
                    page.latest = run.book.profiles.len() as u8;
                }
                Err(err) => page.problem = Some(err),
            },
            NetOp::Test { .. } | NetOp::Gateway { .. } => {
                let timeout = socket.read_timeout()?;
                socket.set_read_timeout(Some(Duration::from_millis(1)))?;
                let trace = Trace::new(req.context, req.request);
                let mut cancel = || cancelled(socket, &req);
                let result = match op {
                    NetOp::Gateway { id, .. } => {
                        page.details.gateway_id = Some(id);
                        run.gateway(id, revision, &mut cancel)
                    }
                    NetOp::Test { site, .. } => {
                        page.details = Details::new(draft, site);
                        if site == Site::Mac && draft.secret.is_some() {
                            if draft != &page.saved {
                                Err(Problem::Stale)
                            } else {
                                run.probe_with_key(revision, draft, &mut cancel)
                            }
                        } else {
                            run.probe(draft, site, &mut cancel)
                        }
                    }
                    _ => unreachable!(),
                };
                socket.set_read_timeout(timeout)?;
                let error = match &result {
                    Err(e) => Some(*e),
                    Ok(Report {
                        code: Finding::Failure(e),
                        ..
                    }) => Some(*e),
                    _ => None,
                };
                let id = match op {
                    NetOp::Gateway { id, .. } => Some(id),
                    _ => None,
                };
                trace.finish(
                    &run.store,
                    Kind::Network,
                    id,
                    None,
                    Some(revision),
                    error.map(Reason::Network),
                );
                match result {
                    Ok(report) => page.report = Some(report),
                    Err(err) => page.problem = Some(err),
                }
            }
            _ => unreachable!(),
        }
    }
    // Only active compute can use a revision. Retained volumes keep data only.
    page.pinned = run
        .book
        .items
        .iter()
        .filter(|r| r.active() && r.profile == page.revision)
        .map(|r| r.id)
        .collect();
    response.settings = Some(page);
    ipc::send(socket, &response)
}

pub(super) fn choice(ui: &mut Ui<'_>, text: &str, selected: bool) -> bool {
    button(ui, text, selected, false)
}

fn button(ui: &mut Ui<'_>, text: &str, primary: bool, disabled: bool) -> bool {
    let b = ui.button(text).small().disabled(disabled);
    (if primary { b.primary() } else { b.outline() }).clicked()
}

// Keep edits in the view only while switching modes within one revision.
// A rejected URI may contain credentials. Never retain it in the inactive tab.
#[derive(Default)]
pub(super) struct Drafts {
    direct: Option<Profile>,
    proxy: Option<Profile>,
}

impl Drafts {
    fn switch(&mut self, draft: &mut Profile, mode: Mode) {
        match draft.mode {
            Mode::Offline => {}
            Mode::Direct => {
                if draft.validate().is_err() {
                    draft.origin.clear();
                }
                self.direct = Some(draft.clone());
            }
            Mode::HttpProxy => {
                if draft.proxy().is_none() {
                    draft.endpoint.clear();
                }
                self.proxy = Some(draft.clone());
            }
        }
        *draft = match mode {
            Mode::Offline => None,
            Mode::Direct => self.direct.take(),
            Mode::HttpProxy => self.proxy.take(),
        }
        .unwrap_or_else(|| Profile {
            mode,
            ..Profile::default()
        });
    }
}

/// The editor masks pasted input immediately. Echo only a parsed host and port,
/// never an untrusted URL, including on the first frame after a paste.
pub(super) fn proxy_input(
    ui: &mut Ui<'_>,
    label: &str,
    endpoint: &mut String,
    limit: usize,
) -> bool {
    use zeroize::Zeroize;
    ui.row().w_fill().gap(12).items_center().children(|ui| {
        ui.text(label).font_medium();
        ui.text_input(endpoint)
            .aria_label(label)
            .password()
            .placeholder("Host and port only · No login or password")
            .max_length(limit);
    });
    if endpoint.contains(['@', '?', '#', '%']) || endpoint.to_ascii_lowercase().contains("sk-ant-")
    {
        endpoint.zeroize();
        return false;
    }
    if parse_proxy(endpoint).is_some() {
        ui.text(&*endpoint).w_fill().text_sm().mono();
    }
    true
}

fn proxy_fields(ui: &mut Ui<'_>, draft: &mut Profile) {
    proxy_input(ui, "Proxy address", &mut draft.endpoint, 208);
    ui.row().gap(8).children(|ui| {
        if button(
            ui,
            "Use a Keychain proxy key",
            draft.secret.is_some(),
            draft.bypass,
        ) {
            draft.secret = draft.secret.is_none().then_some(SecretRef::Proxy);
        }
        if button(
            ui,
            "Bypass proxy for api.anthropic.com",
            draft.bypass,
            draft.secret.is_some(),
        ) {
            draft.bypass = !draft.bypass;
        }
    });
}

fn limits(ui: &mut Ui<'_>, draft: &mut Profile) {
    ui.row().gap(8).children(|ui| {
        let (c, r, t) = draft.budget.seconds();
        if choice(ui, &format!("Connect {c}s / Read {r}s / Total {t}s"), false) {
            draft.budget = match draft.budget {
                Budget::Quick => Budget::Normal,
                Budget::Normal => Budget::Quick,
            };
        }
        if button(
            ui,
            &format!("Attempts {}", draft.attempts),
            false,
            draft.egress != Egress::Offline,
        ) {
            draft.attempts = 3 - draft.attempts;
        }
        if button(
            ui,
            match draft.ca {
                Trust::System => "System CA",
                Trust::LocalPem => "network-ca.pem",
            },
            false,
            draft.egress != Egress::Offline,
        ) {
            draft.ca = match draft.ca {
                Trust::System => Trust::LocalPem,
                Trust::LocalPem => Trust::System,
            };
        }
    });
}

impl Settings {
    pub(super) fn panel(
        &mut self,
        ui: &mut Ui<'_>,
        next: &mut (u8, Route, Egress),
        drafts: &mut Drafts,
    ) -> Option<Action> {
        if self.saved.egress == Egress::FetchV1
            && let Some(id) = self.details.gateway_id
        {
            return self.access(ui, id);
        }
        let mut action = self.navigation(ui);
        if ui.button("Diagnostics").outline().clicked() {
            action = Some(diagnostics::open(self.revision))
        }
        ui.column()
            .w_fill()
            .p(18)
            .gap(12)
            .bg(Color::hex(0xffffff))
            .bordered()
            .rounded(12)
            .children(|ui| {
                self.fields(ui, drafts);
                action = self.actions(ui, next).or(action);
            });
        self.results(ui);
        action
    }

    fn access(&self, ui: &mut Ui<'_>, id: u64) -> Option<Action> {
        ui.heading("Sandbox HTTPS access");
        ui.text(format!(
            "Workspace {id:016x} · Policy r{} · Direct via Mac",
            self.revision
        ))
        .muted();
        ui.text(format!("{}:443", self.saved.origin))
            .mono()
            .font_medium();
        ui.text("One request · 15 seconds · 1 MiB maximum");
        ui.text(
            "Any process in this workspace can use this grant. The path can disclose project data.",
        );
        ui.text("System TLS · No redirects, credentials or direct connections")
            .text_sm()
            .muted();
        if let Some(p) = self.problem {
            hint(ui, p);
        }
        if let Some(report) = &self.report {
            show_report(ui, report, &self.saved);
        }
        let mut action = None;
        ui.row().gap(8).children(|ui| {
            if self.problem.is_none()
                && self.report.is_none()
                && ui.button("Allow one GET").primary().clicked()
            {
                action = Some(Action::Network {
                    op: NetOp::Gateway {
                        id,
                        revision: self.revision,
                    },
                });
            }
            if ui.button("Back to sandboxes").outline().clicked() {
                action = Some(Action::Refresh);
            }
        });
        action
    }

    fn navigation(&self, ui: &mut Ui<'_>) -> Option<Action> {
        let revision = self.revision;
        let mut action = None;
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.text("Network settings").text_size(28).font_bold();
                ui.row().gap(10).items_center().children(|ui| {
                    if revision > 0 && choice(ui, "Previous", false) {
                        action = Some(NetOp::load(revision - 1))
                    }
                    ui.text(if revision == 0 {
                        "Built-in · r0".into()
                    } else {
                        format!("r{revision} of {}", self.latest)
                    })
                    .text_sm()
                    .font_medium();
                    if revision < self.latest && choice(ui, "Next", false) {
                        action = Some(NetOp::load(revision + 1))
                    }
                    if choice(ui, "Back to sandboxes", false) {
                        action = Some(Action::Refresh);
                    }
                });
            });
        ui.text("Mac routing   /   No direct guest egress   /   Model authentication unchecked")
            .muted();
        action
    }

    fn fields(&mut self, ui: &mut Ui<'_>, drafts: &mut Drafts) {
        let draft = &mut self.draft;
        let before = draft.clone();
        ui.row().gap(8).children(|ui| {
            for (mode, name) in [
                (Mode::Offline, "Offline"),
                (Mode::Direct, "Direct"),
                (Mode::HttpProxy, "HTTP proxy"),
            ] {
                if choice(ui, name, draft.mode == mode) && mode != draft.mode {
                    drafts.switch(draft, mode);
                }
            }
        });
        if draft.mode == Mode::HttpProxy {
            proxy_fields(ui, draft);
        }
        if draft.mode != Mode::Offline {
            limits(ui, draft);
        }
        if draft.mode == Mode::Direct {
            let enabled = draft.egress == Egress::ModelsV1;
            let compatible = draft.ca == Trust::System && draft.attempts == 1;
            ui.row().gap(8).items_center().children(|ui| {
                ui.text("Egress").text_sm();
                if button(ui, "Off", draft.egress == Egress::Offline, false) {
                    draft.egress = Egress::Offline;
                    draft.origin.clear();
                }
                if button(
                    ui,
                    if enabled {
                        "Disable API status check"
                    } else {
                        "Allow API status check"
                    },
                    enabled,
                    !compatible,
                ) {
                    draft.egress = if enabled {
                        Egress::Offline
                    } else {
                        Egress::ModelsV1
                    };
                    draft.origin.clear();
                }
                if button(
                    ui,
                    "HTTPS GET",
                    draft.egress == Egress::FetchV1,
                    !compatible,
                ) {
                    draft.egress = Egress::FetchV1;
                }
                if button(
                    ui,
                    "Claude API",
                    draft.egress == Egress::MessagesV1,
                    !compatible,
                ) {
                    draft.egress = Egress::MessagesV1;
                    draft.origin.clear();
                }
                if button(
                    ui,
                    "Claude Code",
                    draft.egress == Egress::CodeV1,
                    !compatible,
                ) {
                    draft.egress = Egress::CodeV1;
                    draft.origin.clear();
                }
            });
            if draft.egress == Egress::FetchV1 {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text_input(&mut draft.origin)
                        .aria_label("Exact host")
                        .placeholder("packages.example.org")
                        .max_length(128);
                    if choice(ui, "npm registry", false) {
                        draft.origin = "registry.npmjs.org".into();
                    }
                    if choice(ui, "PyPI", false) {
                        draft.origin = "pypi.org".into();
                    }
                });
            } else {
                let note = if draft.egress == Egress::CodeV1 {
                    "Assistant only · One approved Claude Code session · Up to 8 paid requests"
                } else if draft.egress == Egress::MessagesV1 {
                    "Direct to api.anthropic.com · New sandboxes only · Review each paid message"
                } else if draft.egress == Egress::ModelsV1 {
                    "New sandboxes only · Manual GET api.anthropic.com:443/v1/models · Status only"
                } else if compatible {
                    "Guest access off · Saved changes never apply to existing sandboxes"
                } else {
                    "Gateway requires System CA and one attempt. Guest access stays off."
                };
                ui.text(note).text_sm().muted();
            }
        }
        if before != *draft {
            self.stale |= self.problem.is_some() || self.report.is_some();
            self.problem = None;
            self.report = None;
            self.saved_now = false;
            self.details = Details::new(draft, Site::Mac);
        }
        let valid = draft.check(Site::Mac);
        let empty = draft.mode == Mode::HttpProxy && draft.endpoint.is_empty();
        if empty {
            ui.text("Enter an HTTP or HTTPS proxy address and port. Use HTTPS for a proxy key.")
                .text_sm()
                .muted();
        } else if draft.egress == Egress::FetchV1 {
            if valid.is_err() {
                ui.text(
                    "Enter one lowercase public DNS name without a scheme, port, path or wildcard.",
                )
                .text_sm();
            } else {
                ui.text("Direct via Mac · TCP 443 · Only new sandboxes · Approval per GET")
                    .text_sm();
            }
        } else if let Err(problem) = valid {
            hint(ui, problem);
        } else {
            let route = match draft.route() {
                Route::Offline => "Offline · No DNS or connection",
                Route::Proxy if draft.secret.is_some() && *draft != self.saved => {
                    "Save this revision before setting its Keychain entry."
                }
                Route::Proxy if draft.proxy_tls() => {
                    "Mac resolves HTTPS proxy · Proxy resolves model · Two TLS checks"
                }
                Route::Proxy => "Mac resolves proxy · Proxy resolves model",
                Route::ExplicitBypass => "Direct connection · Proxy bypassed for api.anthropic.com",
                Route::Direct => "Direct connection · Mac resolves model",
            };
            ui.text(route).font_medium().text_sm();
        }
        ui.separator();
    }
    fn actions(&self, ui: &mut Ui<'_>, next: &mut (u8, Route, Egress)) -> Option<Action> {
        let mut action = None;
        let revision = self.revision;
        let draft = &self.draft;
        let changed = *draft != self.saved;
        if self.stale {
            ui.text("Check out of date · Test the edited settings again")
                .text_sm()
                .font_semibold();
        }
        if !self.pinned.is_empty() && (changed || draft.secret.is_some()) {
            ui.text(
                "Existing sandboxes keep their saved revision. New selections apply at creation.",
            )
            .text_sm();
            for id in &self.pinned {
                ui.text(format!("Keeps r{revision} · {id:016x}"))
                    .text_sm()
                    .mono();
            }
        }
        if draft.secret.is_some() && !changed {
            ui.text(format!("Mac Keychain · HTTPS proxy r{revision} · Changes affect future checks on this revision only.")).text_sm();
        }
        ui.row().gap(8).items_center().children(|ui| {
            let disabled = draft.check(Site::Mac).is_err();
            for (name, site) in [
                ("Test on Mac", Site::Mac),
                ("Check remote support", Site::Remote),
            ] {
                if draft.secret.is_some() && (changed || site == Site::Remote) {
                    continue;
                }
                let name = if draft.secret.is_some() {
                    "Test with key"
                } else {
                    name
                };
                if button(
                    ui,
                    name,
                    false,
                    disabled
                        || matches!(
                            draft.egress,
                            Egress::FetchV1 | Egress::MessagesV1 | Egress::CodeV1
                        ),
                ) {
                    action = Some(Action::Network {
                        op: NetOp::Test { revision, site },
                    });
                }
            }
            if !changed && draft.secret.is_some() {
                for (label, remove) in [("Set proxy key", false), ("Remove proxy key", true)] {
                    if choice(ui, label, false) {
                        action = Some(Action::Network {
                            op: NetOp::ProxyKey { revision, remove },
                        });
                    }
                }
            }
            if changed {
                if button(ui, "Save revision", true, disabled) {
                    action = Some(Action::Network {
                        op: NetOp::Save {
                            revision,
                            expected: self.latest,
                        },
                    });
                }
                if choice(ui, "Discard edits", false) {
                    action = Some(NetOp::load(revision));
                }
            } else if choice(ui, "Use for next sandbox", true) {
                *next = (revision, draft.route(), draft.egress);
                action = Some(Action::Refresh);
            }
        });

        action
    }

    fn results(&self, ui: &mut Ui<'_>) {
        let revision = self.revision;
        let draft = &self.draft;
        if let Some(id) = self.details.gateway_id {
            ui.text(format!(
                "Gateway v1 · {id:016x} · r{revision} · API status only"
            ))
            .font_medium();
        }
        if let Some(problem) = self.problem {
            hint(ui, problem);
        } else if let Some(report) = &self.report {
            show_report(ui, report, draft);
        } else if let Some(removed) = self.details.key_removed {
            ui.text(if removed {
                "Local proxy key removed. The profile remains saved."
            } else {
                "Proxy key saved for this revision. Approve each test separately."
            });
        } else if self.saved_now {
            ui.text(format!(
                "Saved r{revision} on this Mac. Select it to use it for a new sandbox."
            ))
            .font_medium();
        }
        ui.column().w_fill().gap(5).children(|ui| {
            if matches!(draft.egress, Egress::MessagesV1 | Egress::CodeV1) {
                ui.text("Messages use a separate direct gateway and explicit API key approval.")
                    .text_sm();
            } else if draft.mode != Mode::Offline {
                ui.text(format!(
                    "GET {} · TLS verification required · No API key",
                    self.details.destination
                ))
                .text_sm();
            }
            let source = if *draft != self.saved {
                "Unsaved draft".to_string()
            } else {
                format!("Local profile r{revision}")
            };
            ui.text(format!(
                "{source} · Environment proxies and NO_PROXY ignored"
            ))
            .text_sm()
            .muted();
            ui.text(
                "127.0.0.1 refers to this Mac. Guests and remote hosts have their own loopback.",
            )
            .text_sm()
            .muted();
        });
    }
}

fn hint(ui: &mut Ui<'_>, problem: Problem) {
    let color = match problem {
        Problem::Cancelled | Problem::UnsupportedTarget | Problem::RemoteLocalhost => {
            Color::hex(0x365b64)
        }
        _ => Color::hex(0xa12d26),
    };
    ui.text(problem.hint())
        .text_color(color)
        .font_medium()
        .text_sm();
}

fn show_report(ui: &mut Ui<'_>, report: &Report, profile: &Profile) {
    let route = profile.route();
    if report.code == Finding::Offline {
        ui.text("Offline · No network request");
        return;
    }
    if report.attempt == 0
        && let Finding::Failure(p) = report.code
    {
        return hint(ui, p);
    }
    let mut stages = vec![];
    for stage in [
        Stage::Dns,
        Stage::Tcp,
        Stage::ProxyTls,
        Stage::Connect,
        Stage::Tls,
        Stage::Endpoint,
    ] {
        if stage == Stage::ProxyTls && !profile.proxy_tls() {
            continue;
        }
        let state = if report.passed.contains(&stage) {
            "OK"
        } else if report.failed == Some(stage) {
            "failed"
        } else if stage == Stage::Connect && route != Route::Proxy {
            "n/a"
        } else {
            "skipped"
        };
        let label = match stage {
            Stage::Dns => "DNS",
            Stage::Tcp => "TCP",
            Stage::ProxyTls => "Proxy TLS",
            Stage::Connect => "CONNECT",
            Stage::Tls => "TLS",
            Stage::Endpoint => "Endpoint",
        };
        stages.push(format!("{label} {state}"));
    }
    ui.text(format!(
        "Mac · Attempt {} · {}",
        report.attempt,
        stages.join(" / ")
    ))
    .text_sm();
    match report.code {
        Finding::Reachable => {
            let detail = if profile.egress == Egress::FetchV1 {
                "Response sent to the sandbox"
            } else {
                "Reachable · Account eligibility unknown"
            };
            ui.text(format!(
                "HTTP {} · {detail}",
                report.status.unwrap_or_default()
            ));
        }
        Finding::Failure(p) => hint(ui, p),
        Finding::Offline => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn network_drafts_do_not_cache_rejected_proxy_credentials() {
        let mut drafts = Drafts::default();
        let mut draft = Profile {
            mode: Mode::HttpProxy,
            endpoint: "http://user:secret@localhost:8080".into(),
            ..Profile::default()
        };
        drafts.switch(&mut draft, Mode::Direct);
        assert!(draft.endpoint.is_empty());
        drafts.switch(&mut draft, Mode::HttpProxy);
        assert!(draft.endpoint.is_empty());
        assert_eq!(draft.validate(), Err(Problem::InvalidProfile));
    }

    #[test]
    fn network_private_frame_separates_sources_and_limits_data() {
        let label = "a".repeat(60);
        let profile = Profile {
            mode: Mode::HttpProxy,
            endpoint: format!("http://{label}.{label}.{label}.test:3128"),
            ..Profile::default()
        };
        profile.validate().unwrap();
        let snapshot = Snapshot {
            request: u64::MAX,
            generation: u64::MAX,
            seq: u64::MAX,
            settings: Some(Settings {
                revision: 24,
                latest: 24,
                details: Details::new(&profile, Site::Mac),
                saved: profile.clone(),
                draft: profile,
                problem: None,
                saved_now: false,
                stale: false,
                pinned: vec![u64::MAX; 12],
                report: Some(Report {
                    durations: Default::default(),
                    code: Finding::Reachable,
                    attempt: 2,
                    status: Some(401),
                    failed: None,
                    passed: vec![
                        Stage::Dns,
                        Stage::Tcp,
                        Stage::Connect,
                        Stage::Tls,
                        Stage::Endpoint,
                    ],
                }),
            }),
            ..Default::default()
        };
        let data = serde_json::to_value(&snapshot).unwrap();
        let details = &data["settings"]["details"];
        assert_eq!(details["policy"], "offline");
        assert_eq!(details["authentication"], "unchecked");
        assert_eq!(details["environment"], "ignored");
        assert_eq!(details["route"], "Proxy");
        assert_eq!(details["dns"], "MacThenProxy");
        assert_eq!(details["site"], "Mac");
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        assert!(bytes.len() <= 2048, "{}", bytes.len());
        let (a, b) = UnixDatagram::pair().unwrap();
        ipc::send(&a, &snapshot).unwrap();
        ipc::receive::<Snapshot>(&b).unwrap();
    }
}
