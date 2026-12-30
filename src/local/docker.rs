//! Closed Docker command set for local development. No host command comes from the view.
use super::*;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Read,
    os::unix::fs::FileTypeExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TEMP: &str = "rw,nodev,nosuid,size=64m,mode=0700,uid=10001,gid=10001";
const CLAUDE: &str = "rw,nodev,nosuid,size=8m,mode=0700,uid=10001,gid=10001";
// Continue to recognize pre-session sandboxes for recovery and removal.
const TASK: &str = include_str!("../../runtime/execution.py");
const LEGACY_TASK: &str = "import signal,sys; signal.signal(signal.SIGTERM,lambda *_:sys.exit(0)); signal.signal(signal.SIGALRM,lambda *_:sys.exit(0)); signal.alarm(900); signal.pause()";
const HEALTH: &str = r#"import os
from pathlib import Path
assert os.getuid()==os.getgid()==10001 and os.getcwd()=='/workspace'
assert os.statvfs('/').f_flag & os.ST_RDONLY
assert os.access('/workspace',os.W_OK)
assert not Path('/var/run/docker.sock').exists()
import socket
assert {name for _,name in socket.if_nameindex()}=={'lo'}
def limit(name): return Path('/sys/fs/cgroup',name+'.max').read_text().strip()
assert int(limit('memory'))<=536870912 and int(limit('pids'))<=64
quota,period=map(int,limit('cpu').split())
assert 0<quota<=period
"#;

#[derive(Clone)]
pub(super) struct Docker {
    binary: String,
    socket: String,
    engine: String,
    pub(super) target: Option<u64>,
}

fn deadline(r: &Resource) -> String {
    r.created.saturating_add(900_000).to_string()
}

fn leased(source: &Value) -> bool {
    if source == TASK {
        return true;
    }
    // Preserve the first lease-aware supervisor. Its resource endpoint and
    // API stream protocol are identical. It predates desktop activity.
    #[cfg(feature = "local-runtime")]
    if let Some(text) = source.as_str() {
        use sha2::{Digest, Sha256};
        return format!("{:x}", Sha256::digest(text.as_bytes()))
            == "3e764b5e993aa156226f6b52fe861b16156adfb3717c9e91b65b23f14d1cd7ab";
    }
    false
}

fn task_matches(cmd: &Value, r: &Resource) -> bool {
    if (leased(&cmd[3]) && cmd == &json!(["python3", "-I", "-c", cmd[3], deadline(r)]))
        || cmd == &json!(["python3", "-I", "-c", LEGACY_TASK])
    {
        return true;
    }
    // Match the exact pre-lease supervisor so an upgrade never mistakes a
    // healthy existing container for one that failed its isolation policy.
    #[cfg(feature = "local-runtime")]
    if let Some(source) = cmd[3].as_str() {
        use sha2::{Digest, Sha256};
        return cmd == &json!(["python3", "-I", "-c", source])
            && format!("{:x}", Sha256::digest(source.as_bytes()))
                == "4785508ebe6cdca132c0ad9e8e325d2f2277f684dac90fd0e5791ac21710006d";
    }
    false
}

#[cfg(feature = "local-runtime")]
fn check_measurement(data: &Value, started: Option<&str>) -> Result<(), Code> {
    if data["State"]["Status"] != "running"
        || started.is_none()
        || data["State"]["StartedAt"].as_str() != started
    {
        return Err(Code::Conflict);
    }
    // policy() already verified the exact supervisor. The two recognized
    // predecessors have no resource endpoint but can still be stopped.
    if !leased(&data["Config"]["Cmd"][3]) {
        return Err(Code::Unavailable);
    }
    Ok(())
}

impl Resource {
    fn key(&self) -> String {
        format!("fencel-{:016x}-{:016x}", self.id, self.nonce)
    }
    pub(super) fn volume_name(&self) -> String {
        format!("{}-data", self.key())
    }
}

fn docker_failure(stderr: &[u8]) -> Code {
    let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if text.contains("no space left on device") || text.contains("disk quota exceeded") {
        Code::StorageFull
    } else {
        Code::Unavailable
    }
}

#[cfg(feature = "local-runtime")]
pub(super) fn doctor_failure(stderr: &[u8]) -> Code {
    let s = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if s.contains("permission denied") || s.contains("operation not permitted") {
        Code::Denied
    } else if s.contains("no such image") {
        Code::InvalidInput
    } else {
        docker_failure(stderr)
    }
}

fn clean_environment(env: &Value) -> bool {
    // Only the fixed template's environment is expected. Never print the values.
    env.as_array().is_some_and(|entries| {
        entries.iter().all(|entry| {
            matches!(
                entry.as_str().and_then(|s| s.split_once('=')),
                Some(("PATH" | "HOME" | "XDG_CACHE_HOME" | "CLAUDE_CONFIG_DIR", _))
            )
        })
    })
}

impl Docker {
    fn volume_info(&self, r: &Resource) -> Result<Option<Value>, Code> {
        let name = r.volume_name();
        let list = self.command(&["volume", "ls", "--filter", &format!("name={name}"), "-q"])?;
        if !list.lines().any(|n| n == name) {
            return Ok(None);
        }
        let raw = self.command(&["volume", "inspect", "--format", "{{json .}}", &name])?;
        let v: Value = serde_json::from_str(&raw).map_err(|_| Code::InvalidState)?;
        if v["Name"] != name
            || v["Labels"]["dev.fencel.owner"] != self.label(r)
            || v["Driver"] != "local"
            || !(v["Options"].is_null() || v["Options"] == json!({}))
        {
            return Err(Code::Denied);
        }
        Ok(Some(v))
    }

    pub(super) fn selected() -> Result<Self, Code> {
        let var = |key| env::var(key).map_err(|_| Code::InvalidConfig);
        Self::connect(&var("FENCEL_DOCKER_BIN")?, &var("FENCEL_DOCKER_SOCKET")?)
    }
    pub(super) fn connect(binary: &str, socket: &str) -> Result<Self, Code> {
        Self::connect_with(binary, socket, &mut || false)
    }
    pub(super) fn connect_with(
        binary: &str,
        socket: &str,
        cancel: &mut dyn FnMut() -> bool,
    ) -> Result<Self, Code> {
        let mut d = Self::configured(binary, socket)?;
        d.engine = d.identity(cancel)?;
        Ok(d)
    }
    pub(super) fn configured(binary: &str, socket: &str) -> Result<Self, Code> {
        if !Path::new(binary).is_absolute()
            || !Path::new(socket).is_absolute()
            || !fs::symlink_metadata(socket).is_ok_and(|m| m.file_type().is_socket())
        {
            return Err(Code::InvalidConfig);
        }
        Ok(Self {
            binary: binary.into(),
            socket: format!("unix://{socket}"),
            engine: String::new(),
            target: None,
        })
    }
    fn endpoint(&self) -> Result<fs::Metadata, Code> {
        let path = self
            .socket
            .strip_prefix("unix://")
            .ok_or(Code::InvalidConfig)?;
        let meta = fs::symlink_metadata(path).map_err(|_| Code::Unavailable)?;
        if !meta.file_type().is_socket() {
            return Err(Code::Denied);
        }
        Ok(meta)
    }
    fn identity(&self, cancel: &mut dyn FnMut() -> bool) -> Result<String, Code> {
        self.endpoint()?;
        let info = self.query(
            &["info", "--format", "{{.ID}}/{{.OSType}}/{{.Architecture}}"],
            cancel,
        )?;
        let id = info
            .strip_suffix("/linux/aarch64")
            .or_else(|| info.strip_suffix("/linux/arm64"))
            .ok_or(Code::Incompatible)?;
        if id.is_empty() || id.len() > 128 {
            return Err(Code::Incompatible);
        }
        Ok(id.into())
    }
    fn client(&self) -> Command {
        // Docker can populate container Env from the user's config even with
        // an empty process environment. Use the system-owned empty directory.
        let mut cmd = Command::new(&self.binary);
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("DOCKER_CONFIG", "/var/empty")
            .args(["--host", &self.socket]);
        cmd
    }
    pub(super) fn command(&self, args: &[&str]) -> Result<String, Code> {
        self.query(args, &mut || false)
    }
    pub(super) fn query(
        &self,
        args: &[&str],
        cancel: &mut dyn FnMut() -> bool,
    ) -> Result<String, Code> {
        self.controlled(args, cancel, docker_failure)
    }
    /// A disposable capability check for an explicitly tested SSH host.
    /// The command uses the same health predicate as a real sandbox and no project volume.
    #[cfg(feature = "local-runtime")]
    pub(super) fn test_offline(&self, cancel: &mut impl FnMut() -> bool) -> Result<(), Code> {
        self.controlled(
            &[
                "run",
                "--rm",
                "--pull=never",
                "--platform=linux/arm64",
                "--network=none",
                "--read-only",
                "--cap-drop=ALL",
                "--security-opt=no-new-privileges",
                "--memory=512m",
                "--cpus=1",
                "--pids-limit=64",
                "--log-driver=none",
                "--tmpfs",
                &format!("/workspace:{TEMP}"),
                Template::Dev.config(),
                "python3",
                "-I",
                "-B",
                "-c",
                HEALTH,
            ],
            cancel,
            docker_failure,
        )
        .map(|_| ())
    }
    fn controlled(
        &self,
        args: &[&str],
        cancel: &mut dyn FnMut() -> bool,
        classify: fn(&[u8]) -> Code,
    ) -> Result<String, Code> {
        if cancel() {
            return Err(Code::Unavailable);
        }
        let mut child = self
            .client()
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| Code::Unavailable)?;
        let err = child.stderr.take().ok_or(Code::Unavailable)?;
        let failure = thread::spawn(move || {
            let mut bytes = vec![];
            let _ = err.take(8192).read_to_end(&mut bytes);
            classify(&bytes)
        });
        let out = child.stdout.take().ok_or(Code::Unavailable)?;
        let reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            out.take(131073).read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(bytes)
        });
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return Err(failure.join().unwrap_or(Code::Unavailable)),
                Ok(None) if Instant::now() < deadline && !cancel() => {
                    thread::sleep(Duration::from_millis(20))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Code::Unavailable);
                }
            }
        }
        let bytes = reader
            .join()
            .map_err(|_| Code::Unavailable)?
            .map_err(|_| Code::Unavailable)?;
        if bytes.len() > 131072 {
            return Err(Code::InvalidState);
        }
        String::from_utf8(bytes)
            .map(|s| s.trim().to_owned())
            .map_err(|_| Code::InvalidState)
    }
    #[cfg(feature = "local-runtime")]
    pub(super) fn display_command(
        &self,
        r: &Resource,
        epoch: &str,
        size: &str,
    ) -> Result<Command, Code> {
        if self.remote()
            || self.endpoint_epoch()? != epoch
            || r.template != Template::Desktop
            || r.image != Template::Desktop.config()
            || r.phase != Phase::Running
            || self.volume_info(r)?.is_none()
        {
            return Err(Code::Denied);
        }
        let data = self.verified(r)?;
        self.policy(r, &data)?;
        check_measurement(&data, r.started.as_deref())?;
        if data["State"]["Running"] != true || self.endpoint_epoch()? != epoch {
            return Err(Code::Denied);
        }
        let mut command = self.client();
        command.args([
            "exec",
            "-i",
            "--user",
            "10001:10001",
            r.container.as_deref().ok_or(Code::Denied)?,
            "/usr/bin/python3",
            "-I",
            "-B",
            "/usr/local/share/fencel/desktop.py",
            size,
        ]);
        Ok(command)
    }
    fn label(&self, r: &Resource) -> String {
        format!(
            "v1:{}:{}:{}",
            rustix::process::geteuid().as_raw(),
            self.engine,
            r.key()
        )
    }
    fn inspect(&self, r: &Resource) -> Result<Option<Value>, Code> {
        let name = r.key();
        let target = r.container.as_deref().unwrap_or(&name);
        let raw = match self.command(&["container", "inspect", "--format", "{{json .}}", target]) {
            Ok(raw) => raw,
            Err(Code::Unavailable) => {
                let entries = self.command(&[
                    "ps",
                    "-a",
                    "--no-trunc",
                    "--filter",
                    &format!("name={name}"),
                    "--format",
                    "{{.Names}}",
                ])?;
                if entries.lines().any(|n| n == name) {
                    return Err(Code::Denied);
                }
                if let Some(id) = &r.container
                    && !self
                        .command(&["ps", "-aq", "--no-trunc", "--filter", &format!("id={id}")])?
                        .is_empty()
                {
                    return Err(Code::Denied);
                }
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        self.validate_inspect(r, &raw).map(Some)
    }
    fn validate_inspect(&self, r: &Resource, raw: &str) -> Result<Value, Code> {
        let name = r.key();
        let data: Value = serde_json::from_str(raw).map_err(|_| Code::InvalidState)?;
        let id = data["Id"].as_str().ok_or(Code::Denied)?;
        if data["Name"] != format!("/{name}")
            || data["Config"]["Labels"]["dev.fencel.owner"] != self.label(r)
            || data["Image"] != r.image
            || id.len() != 64
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || r.container.as_ref().is_some_and(|c| c != id)
        {
            return Err(Code::Denied);
        }
        Ok(data)
    }
    fn verified(&self, r: &Resource) -> Result<Value, Code> {
        self.context()?;
        self.inspect(r)?.ok_or(Code::Conflict)
    }
    fn policy(&self, r: &Resource, data: &Value) -> Result<(), Code> {
        let h = &data["HostConfig"];
        let c = &data["Config"];
        let mounts = data["Mounts"].as_array().ok_or(Code::Denied)?;
        if !clean_environment(&c["Env"])
            || c["User"] != "10001:10001"
            || c["WorkingDir"] != "/workspace"
            || !task_matches(&c["Cmd"], r)
            || h["NetworkMode"] != "none"
            || h["LogConfig"]["Type"] != "none"
            || h["Privileged"] != false
            || h["ReadonlyRootfs"] != true
            || h["CapDrop"] != json!(["ALL"])
            || h["SecurityOpt"] != json!(["no-new-privileges"])
            || h["Memory"] != 536870912
            || h["NanoCpus"] != 1_000_000_000
            || h["PidsLimit"] != 64
            || h["Tmpfs"] != json!({"/tmp":TEMP,"/run/claude":CLAUDE})
            || ["PidMode", "IpcMode", "UTSMode"]
                .iter()
                .any(|key| h[key] == "host")
            || ["Binds", "Devices", "CapAdd", "PortBindings"]
                .iter()
                .any(|key| !matches!(h[key].to_string().as_str(), "null" | "[]" | "{}"))
            || mounts.iter().filter(|m| m["Type"] != "tmpfs").count() != 1
            || !mounts.iter().any(|m| {
                m["Type"] == "volume"
                    && m["Name"] == r.volume_name()
                    && m["Destination"] == "/workspace"
                    && m["RW"] == true
            })
        {
            return Err(Code::Denied);
        }
        Ok(())
    }
}

#[cfg(feature = "local-runtime")]
impl Docker {
    pub(super) fn diagnose(
        &self,
        checks: &mut doctor::Checks,
        workspace: Option<&Resource>,
        cancel: &mut dyn FnMut() -> bool,
    ) -> Result<(), Code> {
        use doctor::{Finding, Location, Status};
        let remote = self.target.is_some();
        let at = if remote {
            Location::Ssh
        } else {
            Location::Engine
        };
        let mut call = |args: &[&str]| self.controlled(args, cancel, doctor_failure);
        let start = Instant::now();
        let raw = call(&[
            "info",
            "--format",
            "{{.ID}}/{{.ServerVersion}}/{{.OSType}}/{{.Architecture}}/{{.CgroupVersion}}",
        ])?;
        let (id, info) = raw.split_once('/').ok_or(Code::Incompatible)?;
        if id.is_empty() || (!self.engine.is_empty() && id != self.engine) {
            return Err(Code::Denied);
        }
        checks.engine_info(info, remote, start)?;
        for template in [Template::Dev, Template::Assistant, Template::Desktop] {
            if remote && template != Template::Dev {
                continue;
            }
            let start = Instant::now();
            let image = template.config();
            let result = call(&["image", "inspect", "--format", "{{.Id}}", image]);
            let status = match result {
                Ok(ref got) if got == image => Status::Pass,
                Ok(_) | Err(Code::InvalidInput) => Status::Warn,
                Err(e) => return Err(e),
            };
            checks.add(at, Finding::Image(template), status, start);
        }
        let Some(r) = workspace else {
            checks.add(
                Location::Guest,
                Finding::Workspace,
                Status::Skipped,
                Instant::now(),
            );
            return Ok(());
        };
        let start = Instant::now();
        let cid = r.container.as_deref().ok_or(Code::Conflict)?;
        let raw = call(&["container", "inspect", "--format", "{{json .}}", cid])?;
        let data = self.validate_inspect(r, &raw)?;
        self.policy(r, &data)
            .map_err(|_| Code::IsolationUnavailable)?;
        if data["State"]["Running"] != true
            || data["State"]["StartedAt"].as_str() != r.started.as_deref()
        {
            return Err(Code::Conflict);
        }
        let raw = call(&[
            "exec",
            cid,
            "/usr/bin/python3",
            "-I",
            "-B",
            "-c",
            "import os; s=os.statvfs('/workspace'); print(int(os.access('/workspace',os.W_OK) and not s.f_flag & os.ST_RDONLY),s.f_bavail*s.f_frsize)",
        ])?;
        let (write, free) = raw.split_once(' ').ok_or(Code::InvalidState)?;
        checks.add(
            Location::Guest,
            Finding::Workspace,
            if write == "1" {
                Status::Pass
            } else {
                Status::Fail
            },
            start,
        );
        checks.disk(
            Location::Guest,
            free.parse().map_err(|_| Code::InvalidState)?,
            start,
        );
        Ok(())
    }
}
impl Engine for Docker {
    #[cfg(feature = "local-runtime")]
    fn endpoint_epoch(&self) -> Result<String, Code> {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::MetadataExt;
        let m = self.endpoint()?;
        // This is evidence of endpoint replacement, never an authorization.
        let epoch = format!(
            "{}:{}:{}:{}:{}",
            self.engine,
            m.dev(),
            m.ino(),
            m.ctime(),
            m.ctime_nsec()
        );
        Ok(format!("{:x}", Sha256::digest(epoch.as_bytes())))
    }
    #[cfg(feature = "local-runtime")]
    fn docker_engine(&self) -> Option<&Docker> {
        Some(self)
    }
    #[cfg(feature = "local-runtime")]
    fn measure(&self, r: &Resource) -> Result<resources::Sample, Code> {
        let data = self.verified(r)?;
        self.policy(r, &data)?;
        check_measurement(&data, r.started.as_deref())?;
        let cid = r.container.as_deref().ok_or(Code::Denied)?;
        let raw = self.command(&[
            "exec",
            cid,
            "/usr/bin/python3",
            "-I",
            "-B",
            "-c",
            include_str!("../../runtime/execution_client.py"),
            "resources",
        ])?;
        let sample: resources::Sample =
            serde_json::from_str(&raw).map_err(|_| Code::Unavailable)?;
        if sample.jobs.len() > 4 || sample.streams > 1 || sample.ttl > 900 || sample.idle > 300 {
            return Err(Code::InvalidState);
        }
        Ok(sample)
    }

    #[cfg(feature = "local-runtime")]
    fn evidence(&self, r: &Resource) -> Result<resources::Stamp, Code> {
        use sha2::{Digest, Sha256};
        self.context()?;
        let volume = self.volume_info(r)?;
        let data = self.inspect(r)?;
        if volume.is_none() && (data.is_some() || r.container.is_some() || r.started.is_some()) {
            return Err(Code::Denied);
        }
        let container = if let Some(d) = &data {
            // A restart may have completed while disconnected. Bind this review
            // to the current stopped incarnation, including StartedAt and FinishedAt.
            let state = &d["State"];
            if state["Running"] != false
                || !matches!(state["Status"].as_str(), Some("created" | "exited"))
            {
                return Err(Code::Conflict);
            }
            Some(d["Id"].as_str().ok_or(Code::Denied)?.to_owned())
        } else {
            None
        };
        let evidence = json!([
            volume.as_ref().map(|v| (&v["CreatedAt"], &v["Labels"])),
            data.as_ref().map(|d| &d["State"])
        ]);
        Ok(resources::Stamp {
            has_volume: volume.is_some(),
            container,
            fingerprint: Sha256::digest(evidence.to_string()).into(),
        })
    }
    #[cfg(feature = "local-runtime")]
    fn remove_matching(
        &mut self,
        r: &Resource,
        expected: &resources::Stamp,
        expires: std::time::Instant,
    ) -> Result<(), Code> {
        if self.evidence(r)? != *expected || std::time::Instant::now() >= expires {
            return Err(Code::Conflict);
        }
        if let Some(cid) = &expected.container {
            self.command(&["rm", cid])?;
        }
        Ok(())
    }
    fn remote(&self) -> bool {
        self.target.is_some()
    }
    #[cfg(feature = "local-runtime")]
    fn verify_isolation(&self, r: &Resource) -> Result<(), Code> {
        // observe() already verified this exact container and its loopback-only namespace.
        let cid = r.container.as_deref().ok_or(Code::Denied)?;
        let output = self.command(&[
            "exec",
            cid,
            "python3",
            "-I",
            "-B",
            "-c",
            include_str!("../../runtime/check_egress.py"),
        ])?;
        const CASES: &str =
            "direct private metadata ipv6 udp dns alternate-proxy without-proxy changed-proxy";
        let mut lines = output.lines();
        for case in CASES.split_whitespace() {
            if lines.next().and_then(|s| s.strip_prefix("denied ")) != Some(case) {
                return Err(Code::Denied);
            }
            // Only report a trusted category, never echo process output.
            eprintln!(
                "{}",
                json!({
                    "event": "egress-check", "at": now(), "revision": r.profile,
                    "case": case, "result": "denied"
                })
            );
        }
        if lines.next().is_some() {
            return Err(Code::Denied);
        }
        Ok(())
    }
    #[cfg(feature = "local-runtime")]
    fn api_lifetime(&self, r: &Resource) -> Result<Option<Command>, Code> {
        let data = self.verified(r)?;
        self.policy(r, &data)?;
        let mut cmd = self.api_document(r)?;
        cmd.arg(if leased(&data["Config"]["Cmd"][3]) {
            "lifetime"
        } else {
            "legacy-lifetime"
        });
        Ok(Some(cmd))
    }
    #[cfg(feature = "local-runtime")]
    fn api_document(&self, r: &Resource) -> Result<Command, Code> {
        let mut cmd = self.client();
        cmd.args([
            "exec",
            "-i",
            "--user",
            "10001:10001",
            r.container.as_deref().ok_or(Code::Denied)?,
            "/usr/bin/python3",
            "-I",
            "-B",
            "-c",
            include_str!("../../runtime/message_file.py"),
        ]);
        Ok(cmd)
    }
    #[cfg(feature = "local-runtime")]
    fn code_worker(&self, r: &Resource) -> Result<Command, Code> {
        let mut cmd = self.client();
        cmd.args([
            "exec",
            "-i",
            "--user",
            "10001:10001",
            r.container.as_deref().ok_or(Code::Denied)?,
            "/usr/bin/python3",
            "-I",
            "-B",
            "-c",
            include_str!("../../runtime/code_guest.py"),
        ]);
        Ok(cmd)
    }
    #[cfg(feature = "local-runtime")]
    fn session_worker(&self, r: &Resource) -> Result<Command, Code> {
        let mut cmd = self.client();
        cmd.args([
            "exec",
            "-i",
            "--user",
            "10001:10001",
            r.container.as_deref().ok_or(Code::Denied)?,
            "/usr/bin/python3",
            "-I",
            "-B",
            "-c",
            include_str!("../../runtime/execution_client.py"),
        ]);
        Ok(cmd)
    }
    #[cfg(feature = "local-runtime")]
    fn credential_worker(&self, r: &Resource) -> Result<Command, Code> {
        let cid = r.container.as_deref().ok_or(Code::Denied)?;
        let mut cmd = self.client();
        cmd.args([
            "exec",
            "-i",
            "--user",
            "10001:10001",
            cid,
            "/usr/bin/python3",
            "-I",
            "-B",
            "-c",
            include_str!("../../runtime/credential.py"),
        ]);
        Ok(cmd)
    }
    #[cfg(feature = "local-runtime")]
    fn gateway(&self, r: &Resource) -> Result<Command, Code> {
        let cid = r.container.as_deref().ok_or(Code::Denied)?;
        let mut cmd = self.client();
        cmd.args([
            "exec",
            "-i",
            cid,
            "python3",
            "-I",
            "-B",
            "-c",
            network::GUEST,
        ]);
        Ok(cmd)
    }
    #[cfg(feature = "local-runtime")]
    fn transfer(&self, r: &Resource, write: bool, option: &str) -> Result<Command, Code> {
        self.context()?;
        if !self.volume(r)? || !r.recognized_image() {
            return Err(Code::Denied);
        }
        let mount = format!(
            "type=volume,source={},destination=/workspace,volume-nocopy{}",
            r.volume_name(),
            if write { "" } else { ",readonly" }
        );
        let mut cmd = self.client();
        cmd.args([
            "run",
            "-i",
            "--rm",
            "--pull=never",
            "--platform=linux/arm64",
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--memory=512m",
            "--cpus=1",
            "--pids-limit=64",
            "--log-driver=none",
            "--user=10001:10001",
            "--label",
            &format!("dev.fencel.transfer={}", self.label(r)),
            "--mount",
            &mount,
            &r.image,
            "python3",
            "-I",
            "-B",
            "-X",
            "utf8",
            "-c",
            transfer::WORKER,
            if write { "write" } else { "scan" },
            "/workspace",
            "guest",
            "guest",
            option,
        ]);
        Ok(cmd)
    }
    fn context_with(&self, cancel: &mut dyn FnMut() -> bool) -> Result<String, Code> {
        if self.identity(cancel)? != self.engine {
            return Err(Code::Denied);
        }
        Ok(match self.target {
            Some(id) => format!("ssh-{id:016x}#{}", self.engine),
            None => format!("{}#{}", self.socket, self.engine),
        })
    }
    fn volume(&self, r: &Resource) -> Result<bool, Code> {
        Ok(self.volume_info(r)?.is_some())
    }
    fn allocate(&mut self, r: &Resource) -> Result<(), Code> {
        self.context()?;
        if self.command(&["image", "inspect", "--format", "{{.Id}}", &r.image])? != r.image {
            return Err(Code::Incompatible);
        }
        self.command(&[
            "volume",
            "create",
            "--label",
            &format!("dev.fencel.owner={}", self.label(r)),
            &r.volume_name(),
        ])?;
        if !self.volume(r)? {
            return Err(Code::Unavailable);
        }
        Ok(())
    }
    fn create(&mut self, r: &Resource) -> Result<String, Code> {
        self.context()?;
        if !self.volume(r)? {
            return Err(Code::Denied);
        }
        let id = self.command(&[
            "create",
            "--name",
            &r.key(),
            "--label",
            &format!("dev.fencel.owner={}", self.label(r)),
            "--pull=never",
            "--platform=linux/arm64",
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--memory=512m",
            "--cpus=1",
            "--pids-limit=64",
            "--log-driver=none",
            "--tmpfs",
            &format!("/tmp:{TEMP}"),
            "--tmpfs",
            &format!("/run/claude:{CLAUDE}"),
            "--mount",
            &format!(
                "type=volume,source={},destination=/workspace",
                r.volume_name()
            ),
            &r.image,
            "python3",
            "-I",
            "-c",
            TASK,
            &deadline(r),
        ])?;
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Code::InvalidState);
        }
        Ok(id)
    }
    fn observe(&self, r: &Resource) -> Result<Observed, Code> {
        let Some(data) = self.inspect(r)? else {
            return Ok(Observed::Absent);
        };
        let state = &data["State"];
        match state["Status"].as_str() {
            Some("created") => Ok(Observed::Created),
            Some("running") => {
                if self.policy(r, &data).is_err() {
                    return Ok(Observed::Unhealthy);
                }
                let cid = data["Id"].as_str().ok_or(Code::Denied)?;
                let probe = format!(
                    "try:\n    exec({HEALTH:?})\nexcept (AssertionError, ValueError, OSError):\n    print('blocked')\nelse:\n    print('ready')"
                );
                match self
                    .command(&["exec", cid, "python3", "-I", "-c", &probe])?
                    .as_str()
                {
                    "ready" => {}
                    "blocked" => return Ok(Observed::Unhealthy),
                    _ => return Err(Code::Unavailable),
                }
                let started = state["StartedAt"].as_str().ok_or(Code::InvalidState)?;
                Ok(Observed::Running(started.to_owned()))
            }
            Some("exited") => Ok(Observed::Exited {
                oom: state["OOMKilled"] == true,
                success: state["ExitCode"] == 0,
            }),
            _ => Err(Code::Unavailable),
        }
    }
    fn start(&mut self, r: &Resource) -> Result<(), Code> {
        let data = self.verified(r)?;
        self.policy(r, &data)?;
        if !self.volume(r)? || data["State"]["Status"] != "created" {
            return Err(Code::Denied);
        }
        self.command(&["start", data["Id"].as_str().ok_or(Code::Denied)?])?;
        Ok(())
    }
    fn stop(&mut self, r: &Resource) -> Result<(), Code> {
        let data = self.verified(r)?;
        // A container ID survives a process restart. Compare the incarnation
        // again at the last inspect before issuing the stop, including quarantine.
        if r.started
            .as_deref()
            .is_some_and(|s| data["State"]["StartedAt"] != s)
            || data["State"]["Running"] != true
        {
            return Err(Code::Conflict);
        }
        self.command(&[
            "stop",
            "--timeout",
            "5",
            data["Id"].as_str().ok_or(Code::Denied)?,
        ])?;
        Ok(())
    }
    fn remove(&mut self, r: &Resource) -> Result<(), Code> {
        let data = self.verified(r)?;
        if data["State"]["Running"] != false {
            return Err(Code::Conflict);
        }
        self.command(&["rm", data["Id"].as_str().ok_or(Code::Denied)?])?;
        Ok(())
    }
    fn purge(&mut self, r: &Resource) -> Result<(), Code> {
        self.context()?;
        if self.inspect(r)?.is_some() || !self.volume(r)? {
            return Err(Code::Denied);
        }
        self.command(&["volume", "rm", &r.volume_name()])?;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn network_policy_rejects_injected_environment() {
    assert!(clean_environment(&json!([
        "HOME=/tmp/home",
        "PATH=/usr/bin"
    ])));
    for item in [
        "HtTpS_PrOxY=http://proxy:3128",
        "ALL_PROXY=test",
        "no_proxy=*",
        "Authorization=test",
        "Proxy-Authorization=test",
        "SSL_CERT_FILE=test",
        "ANTHROPIC_API_KEY=test",
    ] {
        assert!(!clean_environment(&json!([item])));
    }
    assert!(!clean_environment(&Value::Null));
}

#[test]
fn storage_failure_reports_only_a_recovery_category() {
    for err in [
        "daemon: no space left on device /private/path",
        "Disk quota exceeded for private-account",
    ] {
        assert_eq!(docker_failure(err.as_bytes()), Code::StorageFull);
    }
    assert_eq!(docker_failure(b"permission denied"), Code::Unavailable);
}

#[cfg(all(test, feature = "local-runtime"))]
#[test]
fn recovery_endpoint_epoch_distinguishes_replacement_and_rejects_symlinks() {
    use std::os::unix::{fs::symlink, net::UnixListener};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("engine");
    let old = dir.path().join("previous");
    let _first = UnixListener::bind(&path).unwrap();
    let engine = Docker::configured("/bin/false", path.to_str().unwrap()).unwrap();
    let epoch = engine.endpoint_epoch().unwrap();
    assert_eq!(epoch, engine.endpoint_epoch().unwrap());
    fs::rename(&path, &old).unwrap();
    assert_eq!(engine.endpoint_epoch(), Err(Code::Unavailable));
    symlink(&old, &path).unwrap();
    assert_eq!(engine.endpoint_epoch(), Err(Code::Denied));
    fs::remove_file(&path).unwrap();
    let _second = UnixListener::bind(&path).unwrap();
    assert_ne!(engine.endpoint_epoch().unwrap(), epoch);
}

#[cfg(all(test, feature = "local-runtime"))]
#[test]
fn legacy_supervisor_lacks_metrics_only_on_the_expected_running_instance() {
    let mut data = json!({
        "State": {"Status": "running", "StartedAt": "original"},
        "Config": {"Cmd": ["python3", "-I", "-c", LEGACY_TASK]}
    });
    assert_eq!(
        check_measurement(&data, Some("original")),
        Err(Code::Unavailable)
    );
    assert_eq!(
        check_measurement(&data, Some("restarted")),
        Err(Code::Conflict)
    );
    data["State"]["Status"] = json!("exited");
    assert_eq!(
        check_measurement(&data, Some("original")),
        Err(Code::Conflict)
    );
    data["State"]["Status"] = json!("running");
    data["Config"]["Cmd"][3] = json!(TASK);
    assert_eq!(check_measurement(&data, Some("original")), Ok(()));
    let previous=TASK.replace(
        "            elif req == {\"op\": \"desktop-input\"}:\n                lease.last_active = boot_time()\n                response = {\"active\": True}\n", "");
    assert_ne!(previous, TASK);
    data["Config"]["Cmd"][3] = json!(previous);
    assert_eq!(check_measurement(&data, Some("original")), Ok(()));
    data["Config"]["Cmd"][3] = json!(previous + " ");
    assert_eq!(
        check_measurement(&data, Some("original")),
        Err(Code::Unavailable)
    );
    data["State"]["StartedAt"] = Value::Null;
    assert_eq!(check_measurement(&data, None), Err(Code::Conflict));
}
