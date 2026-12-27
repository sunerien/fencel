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

pub(super) struct Docker {
    binary: String,
    socket: String,
    engine: String,
    pub(super) target: Option<u64>,
}

impl Resource {
    fn key(&self) -> String {
        format!("fencel-{:016x}-{:016x}", self.id, self.nonce)
    }
    pub(super) fn volume_name(&self) -> String {
        format!("{}-data", self.key())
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
    pub(super) fn selected() -> Result<Self, Code> {
        let var = |key| env::var(key).map_err(|_| Code::InvalidConfig);
        Self::connect(&var("FENCEL_DOCKER_BIN")?, &var("FENCEL_DOCKER_SOCKET")?)
    }
    pub(super) fn connect(binary: &str, socket: &str) -> Result<Self, Code> {
        if !Path::new(binary).is_absolute()
            || !Path::new(socket).is_absolute()
            || !fs::symlink_metadata(socket).is_ok_and(|m| m.file_type().is_socket())
        {
            return Err(Code::InvalidConfig);
        }
        let mut d = Self {
            binary: binary.into(),
            socket: format!("unix://{socket}"),
            engine: String::new(),
            target: None,
        };
        d.engine = d.identity()?;
        Ok(d)
    }
    fn identity(&self) -> Result<String, Code> {
        let info = self.command(&["info", "--format", "{{.ID}}/{{.OSType}}/{{.Architecture}}"])?;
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
        let mut child = self
            .client()
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| Code::Unavailable)?;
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
                Ok(Some(_)) => return Err(Code::Unavailable),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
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
        let data: Value = serde_json::from_str(&raw).map_err(|_| Code::InvalidState)?;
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
        Ok(Some(data))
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
            || (c["Cmd"] != json!(["python3", "-I", "-c", TASK])
                && c["Cmd"] != json!(["python3", "-I", "-c", LEGACY_TASK]))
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

impl Engine for Docker {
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
    fn context(&self) -> Result<String, Code> {
        if self.identity()? != self.engine {
            return Err(Code::Denied);
        }
        Ok(match self.target {
            Some(id) => format!("ssh-{id:016x}#{}", self.engine),
            None => format!("{}#{}", self.socket, self.engine),
        })
    }
    fn volume(&self, r: &Resource) -> Result<bool, Code> {
        let name = r.volume_name();
        let list = self.command(&["volume", "ls", "--filter", &format!("name={name}"), "-q"])?;
        if !list.lines().any(|n| n == name) {
            return Ok(false);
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
        Ok(true)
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
