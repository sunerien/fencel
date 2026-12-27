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
enum Dns {
    None,
    Mac,
    MacThenProxy,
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
    destination: String,
    no_proxy: Option<String>,
}

impl Details {
    fn new(profile: &Profile, site: Site) -> Self {
        let route = profile.route();
        let dns = match (site, route) {
            (Site::Remote, _) | (_, Route::Offline) => Dns::None,
            (_, Route::Proxy) => Dns::MacThenProxy,
            _ => Dns::Mac,
        };
        Self {
            site,
            route,
            dns,
            source: "local-profile".into(),
            environment: "ignored".into(),
            policy: NetworkProfile::Offline,
            gateway_id: None,
            authentication: "unchecked".into(),
            destination: "https://api.anthropic.com/v1/models".into(),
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
}

fn cancelled(socket: &UnixDatagram, req: &Request) -> bool {
    let mut buf = [0; crate::control::MAX_FRAME + 1];
    match socket.recv(&mut buf) {
        Ok(n) => {
            n < buf.len()
                && crate::domain::is_object(&buf[..n])
                && serde_json::from_slice::<Request>(&buf[..n]).is_ok_and(|c| {
                    c.version == VERSION
                        && c.grant == req.grant
                        && c.request == req.request
                        && req.generation == c.generation
                        && req.after == c.after
                        && c.action == Action::Network { op: NetOp::Cancel }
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
        NetOp::Gateway { revision, .. } => revision,
        NetOp::Cancel => return Ok(()),
    };
    let Ok(saved) = run.book.profile(revision) else {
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
    };
    if !matches!(op, NetOp::Load { .. }) {
        let draft = match op {
            NetOp::Gateway { .. } => req.draft.is_none().then_some(&page.saved),
            _ => req.draft.as_ref().filter(|d| d.validate().is_ok()),
        };
        let Some(draft) = draft else {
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
                let mut cancel = || cancelled(socket, &req);
                let result = match op {
                    NetOp::Gateway { id, .. } => {
                        page.details.gateway_id = Some(id);
                        let result = run.gateway(id, revision, &mut cancel);
                        let outcome = match &result {
                            Ok(report) => report.code,
                            Err(problem) => Finding::Failure(*problem),
                        };
                        eprintln!("Fencel gateway v1 r{revision} {outcome:?}");
                        result
                    }
                    NetOp::Test { site, .. } => {
                        page.details = Details::new(draft, site);
                        run.probe(draft, site, &mut cancel)
                    }
                    _ => unreachable!(),
                };
                socket.set_read_timeout(timeout)?;
                match result {
                    Ok(report) => page.report = Some(report),
                    Err(err) => page.problem = Some(err),
                }
            }
            _ => unreachable!(),
        }
    }
    response.settings = Some(page);
    ipc::send(socket, &response)
}

impl Problem {
    fn hint(self) -> &'static str {
        match self {
            Self::InvalidProfile => {
                "Use http://host:port only. Remove credentials, paths and query strings."
            }
            Self::RemoteLocalhost => {
                "Remote loopback belongs to the remote host. No request was sent."
            }
            Self::UnsupportedTarget => "Remote checks are unavailable. No request was sent.",
            Self::MissingCredential => {
                "Proxy SecretRef is unavailable. Authenticated proxies are disabled."
            }
            Self::HistoryFull => "Revision limit reached. Choose an existing revision.",
            Self::Stale => "Reopen settings and review the latest revision.",
            Self::Unavailable => {
                "Check the controller and Python installation, then reopen settings."
            }
            Self::PolicyDenied => {
                "Access blocked. Check the running sandbox and its original policy."
            }
            Self::AddressDenied => "DNS returned a restricted address. No connection was made.",
            Self::RedirectDenied => "The gateway blocked a redirect. No second request was sent.",
            Self::DnsFailure => "Check the DNS resolver for the selected first hop.",
            Self::TcpFailure => "Check connectivity to the selected model endpoint.",
            Self::ProxyRefused => "Check the proxy address, port and CONNECT permission.",
            Self::ProxyAuthRequired => {
                "HTTP 407 · Proxy authentication required. Do not enter a password."
            }
            Self::Certificate => {
                "Check the CA and hostname. Certificate verification remains enabled."
            }
            Self::TlsFailure => "Check TLS support on the selected route.",
            Self::Timeout => "Check the route or increase the time budget. No route change.",
            Self::ProtocolFailure => {
                "The peer closed the connection or returned an invalid response."
            }
            Self::InvalidCa => "Check the private network-ca.pem bundle. No trust fallback.",
            Self::Cancelled => "Probe stopped. No profile changes.",
        }
    }
}

fn choice(ui: &mut Ui<'_>, text: &str, selected: bool) -> bool {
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
            Mode::Direct => self.direct = Some(draft.clone()),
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

fn proxy_fields(ui: &mut Ui<'_>, draft: &mut Profile) {
    ui.row().w_fill().gap(12).items_center().children(|ui| {
        ui.text("Proxy address").font_medium();
        ui.text_input(&mut draft.endpoint)
            .aria_label("Proxy address")
            .placeholder("http://host:port · No credentials")
            .max_length(207);
    });
    ui.row().gap(8).children(|ui| {
        if button(ui, "Proxy SecretRef", draft.secret.is_some(), draft.bypass) {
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
            draft.egress == Egress::ModelsV1,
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
            draft.egress == Egress::ModelsV1,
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
        let mut action = self.navigation(ui);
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
            }
            let note = if draft.egress == Egress::ModelsV1 {
                "New sandboxes only · Manual GET api.anthropic.com:443/v1/models · Status only"
            } else if compatible {
                "Guest access off · Saved changes never apply to existing sandboxes"
            } else {
                "Gateway requires System CA and one attempt. Guest access stays off."
            };
            ui.text(note).text_sm().muted();
        }
        if before != *draft {
            self.problem = None;
            self.report = None;
            self.saved_now = false;
            self.details = Details::new(draft, Site::Mac);
        }
        let valid = draft.check(Site::Mac);
        let empty = draft.mode == Mode::HttpProxy && draft.endpoint.is_empty();
        if empty {
            ui.text("Enter an HTTP proxy address and port to test or save.")
                .text_sm()
                .muted();
        } else if let Err(problem) = valid {
            hint(ui, problem);
        } else {
            let route = match draft.route() {
                Route::Offline => "Offline · No DNS or connection",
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
        ui.row().gap(8).items_center().children(|ui| {
            let disabled = draft.check(Site::Mac).is_err();
            for (name, site) in [
                ("Test on Mac", Site::Mac),
                ("Check remote support", Site::Remote),
            ] {
                if button(ui, name, false, disabled) {
                    action = Some(Action::Network {
                        op: NetOp::Test { revision, site },
                    });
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
            show_report(ui, report, draft.route());
        } else if self.saved_now {
            ui.text(format!(
                "Saved r{revision} on this Mac. Select it to use it for a new sandbox."
            ))
            .font_medium();
        }
        ui.column().w_fill().gap(5).children(|ui| {
            if draft.mode != Mode::Offline {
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

fn show_report(ui: &mut Ui<'_>, report: &Report, route: Route) {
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
        Stage::Connect,
        Stage::Tls,
        Stage::Endpoint,
    ] {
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
            ui.text(format!(
                "HTTP {} · Reachable · Account eligibility unknown",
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
                report: Some(Report {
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
