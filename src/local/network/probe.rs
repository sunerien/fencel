use super::*;
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::local) enum Finding {
    Reachable,
    Offline,
    #[serde(untagged)]
    Failure(Problem),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::local) enum Stage {
    Dns,
    Tcp,
    Connect,
    Tls,
    Endpoint,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::local) struct Report {
    pub code: Finding,
    pub attempt: u8,
    pub passed: Vec<Stage>,
    pub failed: Option<Stage>,
    pub status: Option<u16>,
}

pub(in crate::local) fn wait_worker(
    child: &mut Child,
    seconds: u64,
    cancel: &mut impl FnMut() -> bool,
) -> Result<(), Problem> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let failure = loop {
        if cancel() {
            break Problem::Cancelled;
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(Problem::Unavailable),
            Err(_) => break Problem::Unavailable,
            Ok(None) if Instant::now() >= deadline => break Problem::Timeout,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    // No shell, subprocesses or detached resolver threads in the worker.
    let _ = child.kill();
    child.wait().map_err(|_| Problem::Unavailable)?;
    Err(failure)
}

impl<E: Engine> Runtime<E> {
    pub(in crate::local) fn probe(
        &self,
        profile: &Profile,
        site: Site,
        cancel: &mut impl FnMut() -> bool,
    ) -> Result<Report, Problem> {
        profile.check(site)?;
        if self.stalled {
            return Err(Problem::Unavailable);
        }
        let proxy = match profile.route() {
            Route::Offline => {
                return Ok(Report {
                    code: Finding::Offline,
                    attempt: 0,
                    passed: vec![],
                    failed: None,
                    status: None,
                });
            }
            Route::Proxy => Some(profile.proxy().ok_or(Problem::InvalidProfile)?),
            Route::Direct | Route::ExplicitBypass => None,
        };
        let ca = match profile.ca {
            Trust::System => None,
            Trust::LocalPem => {
                let pem = self
                    .store
                    .read_bounded("network-ca.pem", 65536)
                    .ok()
                    .flatten()
                    .and_then(|b| String::from_utf8(b).ok())
                    .filter(|s| {
                        s.starts_with("-----BEGIN CERTIFICATE-----") && !s.contains("PRIVATE KEY")
                    })
                    .ok_or(Problem::InvalidCa)?;
                Some(pem)
            }
        };
        let (connect, read, total) = profile.budget.seconds();
        let input = serde_json::json!({
            "proxy":proxy, "ca":ca, "connect":connect,"read":read,"total":total,
            "attempts":profile.attempts, "gateway":profile.egress == Egress::ModelsV1
        });
        if cancel() {
            return Err(Problem::Cancelled);
        }
        let mut child = Command::new("/usr/bin/python3")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir("/")
            .args([
                "-I",
                "-B",
                "-X",
                "utf8",
                "-c",
                include_str!("../../../runtime/preflight.py"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Problem::Unavailable)?;
        let stdin = child.stdin.take().expect("piped stdin");
        std::thread::scope(|scope| {
            let writer = scope.spawn(move || serde_json::to_writer(stdin, &input));
            wait_worker(&mut child, total, cancel)?;
            writer
                .join()
                .map_err(|_| Problem::Unavailable)?
                .map_err(|_| Problem::Unavailable)
        })?;
        let out = child.stdout.take().ok_or(Problem::Unavailable)?;
        serde_json::from_reader(out.take(1024)).map_err(|_| Problem::Unavailable)
    }
}
