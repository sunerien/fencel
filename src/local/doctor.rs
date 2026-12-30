use super::*;
pub(super) mod events;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Status {
    Pass,
    Warn,
    Fail,
    Skipped,
}
#[cfg(test)]
mod tests;

use network::{Problem, Stage};
use std::time::Instant;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Location {
    Mac,
    Controller,
    Engine,
    Ssh,
    Guest,
    Route,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Finding {
    Gui,
    Service,
    AppleSilicon,
    Ssh,
    Disconnected,
    Daemon,
    Configuration,
    Permission,
    Isolation,
    Gateway,
    Image(Template),
    DockerVersion([u16; 3]),
    LinuxArm64,
    CgroupV2,
    Workspace,
    FreeSpace,
    CredentialReference,
    Key(credentials::Purpose),
    ModelAuth,
    Profile(network::Route),
    Dns,
    Tcp,
    Proxy,
    ProxyTls,
    Tls,
    Endpoint,
    Network(Problem),
    Cancelled,
    Storage,
    State,
    Changed,
}
impl Finding {
    pub fn hint(self) -> &'static str {
        match self {
            Self::Gui | Self::Service => concat!(
                "Fencel ",
                env!("CARGO_PKG_VERSION"),
                " · keep the view and controller together."
            ),
            Self::AppleSilicon => "Use a native Apple Silicon build.",
            Self::Ssh => "Select a pinned connection in Hosts for SSH diagnostics.",
            Self::Disconnected => {
                "Reconnect in Hosts and refresh. Check the agent and host identity."
            }
            Self::Daemon => {
                "Check the selected Docker daemon and Unix socket. Start the engine if needed."
            }
            Self::Configuration => {
                "Choose a trusted engine at launch or check both FENCEL_DOCKER_BIN and FENCEL_DOCKER_SOCKET."
            }
            Self::Permission => {
                "Check Docker socket permissions and SSH forwarding rights. Keep access private."
            }
            Self::Isolation => {
                "Check the sandbox mounts, offline network and resource limits before restarting."
            }
            Self::Gateway => {
                "Check the approved gateway and profile. A working proxy does not grant sandbox access."
            }
            Self::Image(_) => {
                "Build or load the pinned image on this engine before using the template."
            }
            Self::DockerVersion(_) => "Docker engine responded. Use a supported Docker release.",
            Self::LinuxArm64 => "Select a Linux ARM64 engine.",
            Self::CgroupV2 => {
                "Use cgroup v2 for resource controls. Verify effective limits in Resources."
            }
            Self::Workspace => {
                "Check the first running workspace as UID 10001. Start a sandbox if skipped."
            }
            Self::FreeSpace => "Below 16 MiB, free space on this filesystem before retrying.",
            Self::Key(_) => {
                "Reference only. If missing or locked, review Credentials for this workspace."
            }
            Self::CredentialReference => {
                "Use Test with key for a proxy. No Keychain secret was read."
            }
            Self::ModelAuth => {
                "Authentication is untested. An HTTP response only confirms connectivity."
            }
            Self::Profile(_) => {
                "Review the saved revision in Network settings. Offline blocks requests."
            }
            Self::Dns => "Check first-hop DNS. A proxy may resolve the destination.",
            Self::Tcp => "Check the route to the first hop.",
            Self::ProxyTls => "Verify the proxy hostname, system CA and clock.",
            Self::Proxy => "Check CONNECT support if using a proxy.",
            Self::Tls => "Check certificate trust, hostname and clock.",
            Self::Endpoint => {
                "Check the HTTPS route. Use a saved diagnostic revision for a connection test."
            }
            Self::Network(e) => e.hint(),
            Self::Cancelled => "Check cancelled. No automatic retry.",
            Self::Storage => "Free disk space. Preserve state and reopen the controller.",
            Self::State => {
                "Check private state ownership and locks. Preserve the journal before recovery."
            }
            Self::Changed => "Refresh and verify the original engine and workspace identity.",
        }
    }
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub(super) struct Check {
    pub location: Location,
    pub status: Status,
    pub code: Finding,
    pub duration: u64,
}
#[derive(Default, Serialize, Deserialize, Debug, Clone)]
pub(super) struct Checks(pub Vec<Check>);
impl Checks {
    pub fn add(&mut self, location: Location, code: Finding, status: Status, start: Instant) {
        self.0.push(Check {
            location,
            code,
            status,
            duration: start.elapsed().as_millis() as u64,
        });
    }
    pub fn base(context: u64, stale: bool) -> Self {
        let mut c = Self::default();
        let t = Instant::now();
        c.add(Location::Mac, Finding::Gui, Status::Pass, t);
        c.add(Location::Controller, Finding::Service, Status::Pass, t);
        c.add(
            Location::Mac,
            Finding::AppleSilicon,
            if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                Status::Pass
            } else {
                Status::Fail
            },
            t,
        );
        if stale {
            c.add(Location::Ssh, Finding::Disconnected, Status::Fail, t)
        } else {
            c.add(
                Location::Ssh,
                Finding::Ssh,
                if context == 0 {
                    Status::Skipped
                } else {
                    Status::Pass
                },
                t,
            )
        }
        if let Some(home) = std::env::home_dir()
            && let Ok(stat) = rustix::fs::statvfs(&home)
        {
            c.disk(
                Location::Mac,
                stat.f_bavail.saturating_mul(stat.f_frsize),
                t,
            );
        } else {
            c.add(Location::Mac, Finding::FreeSpace, Status::Warn, t)
        }
        c
    }
    pub fn disk(&mut self, at: Location, bytes: u64, t: Instant) {
        self.add(
            at,
            Finding::FreeSpace,
            if bytes < 16 * 1024 * 1024 {
                Status::Warn
            } else {
                Status::Pass
            },
            t,
        )
    }
    pub fn engine_info(&mut self, info: &str, remote: bool, start: Instant) -> Result<(), Code> {
        let at = if remote {
            Location::Ssh
        } else {
            Location::Engine
        };
        let mut fields = info.split('/');
        let mut version = fields.next().unwrap_or_default().split(['.', '-']);
        let mut parts = [0; 3];
        for n in &mut parts {
            *n = version
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or(Code::Incompatible)?;
        }
        self.add(at, Finding::DockerVersion(parts), Status::Pass, start);
        if fields.next() != Some("linux") || !matches!(fields.next(), Some("arm64" | "aarch64")) {
            return Err(Code::Incompatible);
        }
        self.add(at, Finding::LinuxArm64, Status::Pass, start);
        self.add(
            at,
            Finding::CgroupV2,
            if fields.next() == Some("2") {
                Status::Pass
            } else {
                Status::Fail
            },
            start,
        );
        Ok(())
    }
    fn failure(&mut self, remote: bool, err: Code, t: Instant) {
        self.add(
            if remote {
                Location::Ssh
            } else {
                Location::Engine
            },
            match err {
                Code::InvalidConfig => Finding::Configuration,
                Code::Incompatible => Finding::LinuxArm64,
                Code::StorageFull => Finding::Storage,
                Code::Denied => Finding::Permission,
                Code::IsolationUnavailable => Finding::Isolation,
                Code::GatewayUnavailable => Finding::Gateway,
                Code::Conflict => Finding::Changed,
                Code::InvalidState => Finding::State,
                _ => Finding::Daemon,
            },
            Status::Fail,
            t,
        )
    }
    fn passive(&mut self, profile: &network::Profile, deep: bool) {
        let t = Instant::now();
        self.add(
            Location::Mac,
            Finding::Profile(profile.route()),
            if profile.validate().is_ok() {
                Status::Pass
            } else {
                Status::Fail
            },
            t,
        );
        self.add(
            Location::Mac,
            Finding::CredentialReference,
            Status::Skipped,
            t,
        );
        self.add(Location::Route, Finding::ModelAuth, Status::Skipped, t);
        if !deep {
            self.stages(None)
        }
    }
    fn stages(&mut self, report: Option<&network::Report>) {
        for (stage, code) in [
            (Stage::Dns, Finding::Dns),
            (Stage::Tcp, Finding::Tcp),
            (Stage::ProxyTls, Finding::ProxyTls),
            (Stage::Connect, Finding::Proxy),
            (Stage::Tls, Finding::Tls),
            (Stage::Endpoint, Finding::Endpoint),
        ] {
            let status = match report {
                Some(r) if r.passed.contains(&stage) => Status::Pass,
                Some(r) if r.failed == Some(stage) => Status::Fail,
                _ => Status::Skipped,
            };
            let duration = report
                .and_then(|r| r.durations.get(&stage))
                .copied()
                .unwrap_or_default();
            self.0.push(Check {
                location: Location::Route,
                code,
                status,
                duration: u64::from(duration),
            });
        }
    }
    fn route(&mut self, report: Result<network::Report, Problem>, t: Instant) {
        self.stages(report.as_ref().ok());
        let problem = match report {
            Ok(network::Report {
                code: network::Finding::Failure(e),
                ..
            })
            | Err(e) => e,
            _ => return,
        };
        self.add(Location::Route, Finding::Network(problem), Status::Fail, t)
    }
    fn local(&mut self, cancel: &mut dyn FnMut() -> bool) {
        let t = Instant::now();
        let result = (|| {
            let bin = std::env::var("FENCEL_DOCKER_BIN").map_err(|_| Code::InvalidConfig)?;
            let socket = std::env::var("FENCEL_DOCKER_SOCKET").map_err(|_| Code::InvalidConfig)?;
            let meta = std::fs::symlink_metadata(&socket).map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    Code::Denied
                } else {
                    Code::Unavailable
                }
            })?;
            if !std::os::unix::fs::FileTypeExt::is_socket(&meta.file_type()) {
                return Err(Code::InvalidConfig);
            }
            Docker::configured(&bin, &socket)?.diagnose(self, None, cancel)
        })();
        if let Err(e) = result {
            self.failure(false, e, t)
        }
    }
    fn rows(&self) -> Vec<serde_json::Value> {
        self.0
            .iter()
            .map(|c| {
                let mut row = serde_json::json!(c);
                row["next_step"] = c.code.hint().into();
                row
            })
            .collect()
    }
}
pub(crate) fn stdout() -> std::process::ExitCode {
    let mut c = Checks::base(0, false);
    c.local(&mut || false);
    c.passive(&network::Profile::default(), false);
    let report = serde_json::json!({"schema":1,"timestamp":now(),"checks":c.rows()});
    if serde_json::to_writer(std::io::stdout().lock(), &report).is_err()
        || c.0.iter().any(|r| r.status == Status::Fail)
    {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub(super) enum Op {
    Check { revision: u8, deep: bool },
    Preview,
    More { token: u64, offset: u8 },
    Export { token: u64 },
    Cancel,
}
#[derive(Default, Serialize, Deserialize, Clone)]
pub(super) struct Page {
    pub context: u64,
    pub timestamp: u64,
    pub revision: u8,
    pub sandbox: Option<u64>,
    pub deep: bool,
    pub can_test: bool,
    pub checks: Checks,
    pub token: Option<u64>,
    pub offset: u8,
    pub total: u8,
    pub entries: Vec<events::Entry>,
    pub range: Option<(u64, u64)>,
    pub exported: bool,
    pub startup: bool,
}
pub(super) const OMITTED: &str = "Addresses, accounts, paths, proxy settings, credentials, headers, commands, environment, prompts, replies, files and raw errors";
const BUNDLE: &str = "diagnostics-v1.json";
// Leave room for engine, credential and route checks in the same IPC frame.
// Only the preview is paginated. The export includes every reviewed event.
pub(super) const PAGE: usize = 3;
#[derive(Default)]
pub(super) struct Service {
    result: Option<Page>,
    preview: Option<(u64, Instant, Vec<events::Entry>)>,
}
impl Service {
    pub fn invalidate(&mut self) {
        self.result = None;
        self.preview = None
    }
    fn record(
        &mut self,
        context: u64,
        revision: u8,
        checks: Checks,
        sandbox: Option<u64>,
        deep: bool,
    ) {
        self.invalidate();
        self.result = Some(Page {
            context,
            timestamp: now(),
            revision,
            checks,
            sandbox,
            deep,
            ..Page::default()
        });
    }
    pub fn startup(&mut self, error: Code, cancel: &mut dyn FnMut() -> bool) {
        let mut c = Checks::base(0, false);
        let mut cancelled = false;
        c.local(&mut || {
            cancelled |= cancel();
            cancelled
        });
        if cancelled {
            c.0.retain(|r| r.code != Finding::Daemon);
            c.add(
                Location::Controller,
                Finding::Cancelled,
                Status::Warn,
                Instant::now(),
            );
        }
        if !cancelled && !c.0.iter().any(|r| r.status == Status::Fail) {
            c.add(
                Location::Controller,
                if error == Code::StorageFull {
                    Finding::Storage
                } else {
                    Finding::State
                },
                Status::Fail,
                Instant::now(),
            );
        }
        c.passive(&network::Profile::default(), false);
        self.record(0, 0, c, None, false);
        if let Some(p) = self.result.as_mut() {
            p.startup = true
        }
    }
    pub fn page(&mut self, op: Op, store: Option<&Store>) -> Result<Page, Code> {
        let mut p = self.result.clone().ok_or(Code::Denied)?;
        let plan = self.preview.take();
        let (token, issued, events, offset) = match op {
            Op::Check { .. } => return Ok(p),
            Op::Preview => (
                random()?,
                Instant::now(),
                events::read(store.ok_or(Code::InvalidState)?)?,
                0,
            ),
            Op::More { token, .. } | Op::Export { token } => {
                let (_, issued, entries) = plan
                    .filter(|(t, at, _)| *t == token && at.elapsed().as_secs() < 300)
                    .ok_or(Code::Denied)?;
                (
                    token,
                    issued,
                    entries,
                    if let Op::More { offset, .. } = op {
                        usize::from(offset)
                    } else {
                        0
                    },
                )
            }
            Op::Cancel => return Err(Code::Denied),
        };
        p.range = events
            .iter()
            .map(|e| e.timestamp)
            .min()
            .zip(events.iter().map(|e| e.timestamp).max());
        p.total = events.len() as u8;
        if matches!(op, Op::Export { .. }) {
            let json = serde_json::json!({
                "schema": 1,
                "checked_at": p.timestamp,
                "context_id": p.context,
                "sandbox_id": p.sandbox,
                "revision": p.revision,
                "connection_test": p.deep,
                "checks": p.checks.rows(),
                "omitted": OMITTED,
                "event_range": p.range,
                "events": events,
            });
            store
                .ok_or(Code::InvalidState)?
                .write_json(BUNDLE, &json, LIMIT)?;
            p.exported = true;
        } else {
            if offset >= events.len().max(1) {
                return Err(Code::Denied);
            }
            p.offset = offset as u8;
            p.entries = events
                .iter()
                .rev()
                .skip(offset)
                .take(PAGE)
                .cloned()
                .collect();
            p.token = Some(token);
            self.preview = Some((token, issued, events));
        }
        Ok(p)
    }
}

impl<E: Engine> Runtime<E> {
    pub fn diagnostics(
        &mut self,
        context: u64,
        stale: bool,
        op: Op,
        cancel: &mut dyn FnMut() -> bool,
    ) -> Result<Page, Code> {
        if let Op::Check { revision, deep } = op {
            self.doctor.invalidate();
            let profile = self
                .book
                .profile(revision)
                .map_err(|_| Code::InvalidConfig)?;
            let can_test = context == 0
                && !stale
                && profile.route() != network::Route::Offline
                && matches!(
                    profile.egress,
                    network::Egress::Offline | network::Egress::ModelsV1
                );
            if deep && !can_test {
                return Err(Code::Denied);
            }
            let mut c = Checks::base(context, stale);
            let workspace = self.book.items.iter().find(|r| r.phase == Phase::Running);
            let mut stopped = false;
            let mut poll = || {
                stopped |= cancel();
                stopped
            };
            if !stale {
                let t = Instant::now();
                if let Some(d) = self.engine.diagnostic_engine() {
                    if let Err(e) = d.diagnose(&mut c, workspace, &mut poll)
                        && !poll()
                    {
                        c.failure(context != 0, e, t)
                    }
                } else {
                    c.add(Location::Engine, Finding::Daemon, Status::Skipped, t)
                }
            }
            if context == 0
                && let Some(r) = workspace
            {
                for purpose in [credentials::Purpose::Api, credentials::Purpose::Code] {
                    if poll() {
                        break;
                    }
                    let start = Instant::now();
                    let status = match credentials::platform::reference(
                        self.book.generation,
                        r.name,
                        purpose,
                    ) {
                        Ok(true) => Status::Pass,
                        Ok(false) => Status::Warn,
                        Err(_) => Status::Skipped,
                    };
                    c.add(Location::Mac, Finding::Key(purpose), status, start)
                }
            }
            let unattended = deep && profile.secret.is_none();
            c.passive(&profile, unattended);
            if unattended {
                let t = Instant::now();
                if !poll() {
                    let result = self.probe(&profile, network::Site::Mac, &mut poll);
                    if !stopped {
                        c.route(result, t);
                    }
                }
            }
            if stopped {
                c.add(
                    Location::Controller,
                    Finding::Cancelled,
                    Status::Warn,
                    Instant::now(),
                );
            }
            self.doctor
                .record(context, revision, c, workspace.map(|r| r.id), deep);
            if let Some(p) = self.doctor.result.as_mut() {
                p.can_test = can_test;
            }
        } else if self
            .doctor
            .result
            .as_ref()
            .is_none_or(|p| p.context != context)
        {
            self.doctor.invalidate();
            return Err(Code::Denied);
        }
        self.doctor.page(op, Some(&self.store))
    }
}
