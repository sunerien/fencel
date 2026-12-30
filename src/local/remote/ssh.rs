use super::*;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::DirBuilderExt,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn classify(message: &str) -> Fault {
    let lower = message.to_ascii_lowercase();
    if lower.contains("host key verification") || lower.contains("identification has changed") {
        Fault::Changed
    } else if lower.contains("permission denied") || lower.contains("administratively prohibited") {
        Fault::Permission
    } else if lower.contains("timed out") || lower.contains("timeout") {
        Fault::Timeout
    } else if lower.contains("python3") {
        Fault::Incompatible
    } else {
        Fault::Offline
    }
}

pub(super) fn fingerprint(key: &str) -> Result<String, Fault> {
    let bytes = STANDARD.decode(key).map_err(|_| Fault::Invalid)?;
    if bytes.len() != 51 || !bytes.starts_with(b"\0\0\0\x0bssh-ed25519\0\0\0\x20") {
        return Err(Fault::Invalid);
    }
    Ok(format!(
        "SHA256:{}",
        STANDARD_NO_PAD.encode(Sha256::digest(bytes))
    ))
}

fn command(binary: &str) -> Command {
    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn error(child: &mut Child) -> Fault {
    let mut bytes = vec![];
    if let Some(stderr) = child.stderr.take() {
        let _ = stderr.take(4096).read_to_end(&mut bytes);
    }
    classify(&String::from_utf8_lossy(&bytes))
}

// Both inputs and expected outputs fit into one pipe buffer. Fail closed on
// excessive output, even when a remote login banner blocks the writer.
fn exchange(
    cmd: &mut Command,
    input: &[u8],
    seconds: u64,
    cancel: &mut impl FnMut() -> bool,
) -> Result<String, Fault> {
    if cancel() {
        return Err(Fault::Cancelled);
    }
    let mut child = cmd.spawn().map_err(|_| Fault::Offline)?;
    let _ = child.stdin.take().unwrap().write_all(input);
    match network::wait_worker(&mut child, seconds, cancel) {
        Ok(()) => {}
        Err(network::Problem::Cancelled) => return Err(Fault::Cancelled),
        Err(network::Problem::Timeout) => return Err(Fault::Timeout),
        Err(_) => return Err(error(&mut child)),
    }
    let mut data = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .take(4097)
        .read_to_string(&mut data)
        .map_err(|_| Fault::Protocol)?;
    if data.len() > 4096 {
        return Err(Fault::Protocol);
    }
    Ok(data)
}

pub(super) fn scan(d: &Draft, cancel: &mut impl FnMut() -> bool) -> Result<String, Fault> {
    d.validate()?;
    let start = Instant::now();
    let mut scan = command("/usr/bin/ssh-keyscan");
    scan.args([
        "-T",
        "5",
        "-t",
        "ed25519",
        "-p",
        &d.port.to_string(),
        &d.host,
    ]);
    let data = exchange(&mut scan, &[], 8, cancel).map_err(|e| {
        if start.elapsed().as_secs() >= 5 {
            Fault::Timeout
        } else {
            e
        }
    })?;
    let mut fields = data
        .lines()
        .filter(|s| !s.starts_with('#'))
        .flat_map(str::split_whitespace);
    fields.next();
    if fields.next() != Some("ssh-ed25519") {
        return Err(Fault::Incompatible);
    }
    let key = fields.next().ok_or(Fault::Protocol)?;
    fingerprint(key)?;
    if fields.next().is_some() {
        return Err(Fault::Protocol);
    }
    Ok(key.into())
}

pub(super) fn client(d: &Draft, pins: &str) -> Command {
    let mut ssh = command("/usr/bin/ssh");
    if let Some(sock) = std::env::var_os("SSH_AUTH_SOCK") {
        ssh.env("SSH_AUTH_SOCK", sock);
    }
    ssh.args([
        "-F",
        "/dev/null",
        "-T",
        "-p",
        &d.port.to_string(),
        "-l",
        &d.user,
    ]);
    for opt in [
        "BatchMode=yes",
        "IdentityFile=none",
        "IdentitiesOnly=no",
        "ForwardAgent=no",
        "PreferredAuthentications=publickey",
        "ForwardX11=no",
        "ControlMaster=no",
        "StrictHostKeyChecking=yes",
        "HostKeyAlgorithms=ssh-ed25519",
        "HostKeyAlias=fencel-target",
        "UpdateHostKeys=no",
        "GlobalKnownHostsFile=/dev/null",
        &format!("UserKnownHostsFile={pins}"),
        "ConnectTimeout=6",
        "ServerAliveInterval=5",
        "ServerAliveCountMax=2",
        "ExitOnForwardFailure=yes",
    ] {
        ssh.args(["-o", opt]);
    }
    ssh
}

pub(super) fn compatible(version: &str) -> Result<(), Fault> {
    match version
        .strip_prefix("linux/arm64/1.")
        .and_then(|s| s.parse::<u8>().ok())
    {
        Some(41..=99) => Ok(()),
        _ => Err(Fault::Incompatible),
    }
}

pub(super) struct Link {
    dir: String,
    child: Option<Child>,
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_file(format!("{}/engine", self.dir));
        let _ = fs::remove_file(format!("{}/hosts", self.dir));
        let _ = fs::remove_dir(&self.dir);
    }
}

// No user input in remote shell source. EOF also closes the tunnel after a
// controller crash. Only the verified SSH account needs Docker privileges.
const HELLO: &str = r#"exec /usr/bin/python3 -I -B -c 'import os,sys,stat
p="/var/run/docker.sock"
if sys.platform!="linux" or sys.version_info<(3,10) or not os.path.exists(p) or not stat.S_ISSOCK(os.stat(p).st_mode): print("version",flush=True)
elif not os.access(p,os.R_OK|os.W_OK): print("denied",flush=True)
else: print("ready",flush=True)
sys.stdin.buffer.read()'"#;

impl Link {
    #[cfg(test)]
    pub(super) fn interrupt(&mut self) {
        let child = self.child.as_mut().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
    pub(super) fn alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    pub(super) fn connect(
        id: u64,
        d: &Draft,
        key: &str,
        cancel: &mut impl FnMut() -> bool,
    ) -> Result<(Self, Docker, String), Fault> {
        if scan(d, cancel)? != key {
            return Err(Fault::Changed);
        }
        let dir = format!(
            "/private/tmp/fencel-{:016x}",
            random().map_err(|_| Fault::Storage)?
        );
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| Fault::Storage)?;
        let mut link = Self { dir, child: None };
        let pins = format!("{}/hosts", link.dir);
        fs::write(&pins, format!("fencel-target ssh-ed25519 {key}\n"))
            .map_err(|_| Fault::Storage)?;
        let path = format!("{}/engine", link.dir);
        let child = client(d, &pins)
            .args([
                "-L",
                &format!("{path}:/var/run/docker.sock"),
                "--",
                &d.host,
                HELLO,
            ])
            .spawn()
            .map_err(|_| Fault::Offline)?;
        link.child = Some(child);
        link.ready(cancel)?;
        let bin = std::env::var("FENCEL_DOCKER_BIN").map_err(|_| Fault::Invalid)?;
        let mut docker = Docker::connect_with(&bin, &path, cancel).map_err(|e| {
            if e == Code::Incompatible {
                Fault::Incompatible
            } else {
                Fault::Permission
            }
        })?;
        docker.target = Some(id);
        let version = docker
            .query(
                &[
                    "version",
                    "--format",
                    "{{.Server.Os}}/{{.Server.Arch}}/{{.Server.APIVersion}}",
                ],
                cancel,
            )
            .map_err(|_| Fault::Incompatible)?;
        compatible(&version)?;
        let image = Template::Dev.config();
        if docker
            .query(&["image", "inspect", "--format", "{{.Id}}", image], cancel)
            .as_deref()
            != Ok(image)
        {
            return Err(Fault::MissingImage);
        }
        Ok((link, docker, version))
    }

    fn ready(&mut self, cancel: &mut impl FnMut() -> bool) -> Result<(), Fault> {
        let child = self.child.as_mut().unwrap();
        let stdout = child.stdout.as_mut().unwrap();
        rustix::fs::fcntl_setfl(&*stdout, rustix::fs::OFlags::NONBLOCK)
            .map_err(|_| Fault::Offline)?;
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut buf = [0; 32];
        let mut pos = 0;
        while Instant::now() < deadline {
            if cancel() {
                return Err(Fault::Cancelled);
            }
            if child.try_wait().map_err(|_| Fault::Offline)?.is_some() {
                return Err(error(child));
            }
            match child.stdout.as_mut().unwrap().read(&mut buf[pos..]) {
                Ok(n) => pos += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return Err(Fault::Offline),
            }
            if buf[..pos].contains(&b'\n') || pos == buf.len() {
                return match &buf[..pos] {
                    b"ready\n" => Ok(()),
                    b"denied\n" => Err(Fault::Permission),
                    _ => Err(Fault::Incompatible),
                };
            }
            std::thread::sleep(Duration::from_millis(20))
        }
        Err(Fault::Timeout)
    }

    pub(super) fn probe(
        &self,
        d: &Draft,
        cancel: &mut impl FnMut() -> bool,
    ) -> Result<network::Report, Fault> {
        d.validate()?;
        let input = serde_json::json!({"proxy":d.profile().proxy(),"ca":null,"connect":3,"read":4,"total":12,"attempts":1,"gateway":false,"remote":true});
        let source = STANDARD.encode(include_bytes!("../../../runtime/preflight.py"));
        let script = format!(
            "exec /usr/bin/python3 -I -B -c 'import base64;exec(base64.b64decode(\"{source}\"))'"
        );
        let mut cmd = client(d, &format!("{}/hosts", self.dir));
        let out = exchange(
            cmd.args(["--", &d.host, &script]),
            input.to_string().as_bytes(),
            22,
            cancel,
        )?;
        serde_json::from_str(&out).map_err(|_| Fault::Protocol)
    }
}
