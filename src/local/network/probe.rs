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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(in crate::local) enum Stage {
    Dns,
    Tcp,
    ProxyTls,
    Connect,
    Tls,
    Endpoint,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::local) struct Report {
    #[serde(default, skip_serializing)]
    pub durations: std::collections::BTreeMap<Stage, u32>,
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
        if matches!(
            profile.egress,
            Egress::FetchV1 | Egress::MessagesV1 | Egress::CodeV1
        ) {
            return Err(Problem::PolicyDenied);
        }
        self.worker(profile, None, None, cancel)
            .map(|(report, _)| report)
    }

    pub(in crate::local) fn probe_with_key(
        &self,
        revision: u8,
        profile: &Profile,
        cancel: &mut impl FnMut() -> bool,
    ) -> Result<Report, Problem> {
        if cancel() {
            return Err(Problem::Cancelled);
        }
        let key = self
            .authorize_proxy(revision, profile, credentials::proxy::Intent::Test)?
            .ok_or(Problem::MissingCredential)?;
        self.worker(profile, None, Some(&key), cancel)
            .map(|(r, _)| r)
    }

    pub(super) fn fetch(
        &self,
        profile: &Profile,
        request: &str,
        cancel: &mut impl FnMut() -> bool,
    ) -> Result<(Report, Vec<u8>), Problem> {
        profile.check(Site::Mac)?;
        if profile.egress != Egress::FetchV1 {
            return Err(Problem::PolicyDenied);
        }
        self.worker(profile, Some(request), None, cancel)
    }

    pub(super) fn worker(
        &self,
        profile: &Profile,
        request: Option<&str>,
        credential: Option<&[u8]>,
        cancel: &mut impl FnMut() -> bool,
    ) -> Result<(Report, Vec<u8>), Problem> {
        if self.stalled {
            return Err(Problem::Unavailable);
        }
        profile.check(Site::Mac)?;
        if profile.secret.is_some() != credential.is_some() {
            return Err(Problem::MissingCredential);
        }
        let proxy = match profile.route() {
            Route::Offline => {
                return Ok((
                    Report {
                        durations: Default::default(),
                        code: Finding::Offline,
                        attempt: 0,
                        passed: vec![],
                        failed: None,
                        status: None,
                    },
                    vec![],
                ));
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
        let mut input = serde_json::json!({
            "proxy":proxy, "proxyTls":profile.proxy_tls(), "proxyKey":profile.secret.is_some(), "ca":ca, "connect":connect,"read":read,"total":total,
            "timed":true,"attempts":profile.attempts, "gateway":profile.egress != Egress::Offline
        });
        if let Some(request) = request {
            input["origin"] = profile.origin.clone().into();
            input["request"] = request.into();
        }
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
        let out = child.stdout.take().expect("piped stdout");
        let bytes = std::thread::scope(|scope| {
            let reader = scope.spawn(move || {
                let mut bytes = Vec::new();
                out.take(1024 * 1024 + 1025).read_to_end(&mut bytes)?;
                Ok::<_, std::io::Error>(bytes)
            });
            let writer = scope.spawn(move || {
                use std::io::Write;
                let mut pipe = stdin;
                serde_json::to_writer(&mut pipe, &input)?;
                pipe.write_all(b"\n")?;
                if let Some(key) = credential {
                    pipe.write_all(key)?;
                    pipe.write_all(b"\n")?;
                }
                Ok::<(), std::io::Error>(())
            });
            wait_worker(&mut child, total, cancel)?;
            writer
                .join()
                .map_err(|_| Problem::Unavailable)?
                .map_err(|_| Problem::Unavailable)?;
            reader
                .join()
                .map_err(|_| Problem::Unavailable)?
                .map_err(|_| Problem::Unavailable)
        })?;
        let split = bytes
            .iter()
            .position(|&b| b == b'\n')
            .filter(|&n| n < 1024)
            .ok_or(Problem::Unavailable)?;
        let report: Report =
            serde_json::from_slice(&bytes[..split]).map_err(|_| Problem::Unavailable)?;
        let body = &bytes[split + 1..];
        if body.len() > 1024 * 1024
            || (!body.is_empty() && (request.is_none() || report.code != Finding::Reachable))
        {
            return Err(Problem::ProtocolFailure);
        }
        Ok((report, body.to_vec()))
    }
}

#[test]
fn network_private_worker_reaps_cancelled_tls_before_any_credentials_leave() {
    use crate::local::tests::Fake;
    use std::{net::TcpListener, sync::mpsc};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let profile = Profile {
        mode: Mode::HttpProxy,
        endpoint: format!("https://{}", listener.local_addr().unwrap()),
        secret: Some(SecretRef::Proxy),
        budget: Budget::Quick,
        ..Profile::default()
    };
    let (start, ready) = mpsc::channel();
    let peer = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            if let Ok((s, _)) = listener.accept() {
                break s;
            }
            assert!(Instant::now() < deadline, "worker did not connect");
            std::thread::sleep(Duration::from_millis(10));
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let mut record = [0; 5];
        stream.read_exact(&mut record).unwrap();
        assert_eq!(record[0], 22);
        let mut data = vec![0; u16::from_be_bytes([record[3], record[4]]) as usize];
        stream.read_exact(&mut data).unwrap();
        assert!(!String::from_utf8_lossy(&data).contains("private-marker"));
        start.send(()).unwrap();
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty());
    });
    let result = run.worker(&profile, None, Some(b"test:private-marker"), &mut || {
        ready.try_recv().is_ok()
    });
    peer.join().unwrap();
    assert_eq!(result.unwrap_err(), Problem::Cancelled);
}
