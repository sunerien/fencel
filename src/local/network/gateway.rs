//! One host-authorized operation over Docker exec stdio. No host listener.
use super::*;
use rustix::fs::{OFlags, fcntl_setfl};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const REQUEST: &[u8] = b"GET https://api.anthropic.com:443/v1/models\n";

pub(in crate::local) const GUEST: &str = include_str!("../../../runtime/gateway_guest.py");

// Verify the same transport before reporting readiness, without resolving
// any name or sending traffic on creation or controller recovery.
pub(in crate::local) fn verify_gateway(cmd: &mut Command) -> Result<(), Problem> {
    exchange(cmd, &mut || false, |_| {
        Ok(Report {
            durations: Default::default(),
            code: Finding::Offline,
            passed: vec![],
            status: None,
            failed: None,
            attempt: 0,
        })
    })
    .map(|_| ())
}

// Never include guest text, destinations, provider data or identifiers.
pub(in crate::local) fn audit(revision: u8, outcome: Finding) {
    eprintln!(
        "{}",
        serde_json::json!({
            "event": "egress", "at": now(), "revision": revision, "result": outcome
        })
    );
}

impl<E: Engine> Runtime<E> {
    pub(in crate::local) fn gateway_resource(
        &self,
        id: u64,
        revision: u8,
    ) -> Result<&Resource, Problem> {
        let denied = Problem::PolicyDenied;
        let resource = self.book.get(id).map_err(|_| denied)?;
        let profile = self.book.profile(revision)?;
        profile.check(Site::Mac)?;
        if resource.profile != revision
            || resource.phase != Phase::Running
            || resource.container.is_none()
            || profile.egress == Egress::Offline
        {
            return Err(denied);
        }
        self.check().map_err(|_| Problem::Unavailable)?;
        if !self.engine.volume(resource).map_err(|_| denied)?
            || !matches!(self.engine.observe(resource), Ok(Observed::Running(started))
                if resource.started.as_ref() == Some(&started))
        {
            return Err(denied);
        }
        Ok(resource)
    }

    pub(in crate::local) fn gateway(
        &self,
        id: u64,
        revision: u8,
        cancel: &mut impl FnMut() -> bool,
    ) -> Result<Report, Problem> {
        let result = self.gateway_once(id, revision, cancel);
        audit(
            revision,
            match &result {
                Ok(report) => report.code,
                Err(problem) => Finding::Failure(*problem),
            },
        );
        result
    }

    fn gateway_once(
        &self,
        id: u64,
        revision: u8,
        cancel: &mut impl FnMut() -> bool,
    ) -> Result<Report, Problem> {
        if !self.book.profile(revision)?.egress.uses_guest_gateway() {
            return Err(Problem::PolicyDenied);
        }
        let resource = self.gateway_resource(id, revision)?;
        let mut guest = self
            .engine
            .gateway(resource)
            .map_err(|_| Problem::PolicyDenied)?;
        let profile = self.book.profile(revision)?;
        if profile.egress == Egress::FetchV1 {
            guest.arg("fetch");
            return fetch_exchange(&mut guest, cancel, |request, cancel| {
                self.gateway_resource(id, revision)?;
                self.fetch(&profile, request, cancel)
            });
        }
        exchange(&mut guest, cancel, |cancel| {
            self.probe(&profile, Site::Mac, cancel)
        })
    }
}

fn exchange<F: FnMut() -> bool>(
    cmd: &mut Command,
    cancel: &mut F,
    check: impl FnOnce(&mut F) -> Result<Report, Problem>,
) -> Result<Report, Problem> {
    communicate(cmd, false, cancel, |_, cancel| {
        check(cancel).map(|r| (r, vec![]))
    })
}

fn fetch_exchange<F: FnMut() -> bool>(
    cmd: &mut Command,
    cancel: &mut F,
    check: impl FnOnce(&str, &mut F) -> Result<(Report, Vec<u8>), Problem>,
) -> Result<Report, Problem> {
    communicate(cmd, true, cancel, check)
}

fn communicate<F: FnMut() -> bool>(
    cmd: &mut Command,
    fetch: bool,
    cancel: &mut F,
    check: impl FnOnce(&str, &mut F) -> Result<(Report, Vec<u8>), Problem>,
) -> Result<Report, Problem> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Problem::Unavailable)?;
    let result = (|| {
        let mut output = child.stdout.take().ok_or(Problem::Unavailable)?;
        fcntl_setfl(&output, OFlags::NONBLOCK).map_err(|_| Problem::Unavailable)?;
        let deadline = Instant::now() + Duration::from_secs(if fetch { 19 } else { 3 });
        let mut read = |buf: &mut [u8]| {
            let mut n = 0;
            while n < buf.len() {
                if cancel() {
                    return Err(Problem::Cancelled);
                }
                if Instant::now() >= deadline {
                    return Err(Problem::Timeout);
                }
                match output.read(&mut buf[n..]) {
                    Ok(0) => return Err(Problem::PolicyDenied),
                    Ok(size) => n += size,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => return Err(Problem::Unavailable),
                }
            }
            Ok(())
        };
        let size = if fetch {
            let mut header = [0; 2];
            read(&mut header)?;
            usize::from(u16::from_be_bytes(header))
        } else {
            REQUEST.len()
        };
        if !(1..=1024).contains(&size) {
            return Err(Problem::PolicyDenied);
        }
        let mut buf = vec![0; size];
        read(&mut buf)?;
        if !fetch && buf != REQUEST {
            return Err(Problem::PolicyDenied);
        }
        drop(output);
        let request = std::str::from_utf8(&buf).map_err(|_| Problem::PolicyDenied)?;
        let (report, body) = check(request, cancel)?;
        let status = if report.code == Finding::Reachable {
            report.status.unwrap_or(0)
        } else {
            0
        };
        let mut input = child.stdin.take().ok_or(Problem::Unavailable)?;
        fcntl_setfl(&input, OFlags::NONBLOCK).map_err(|_| Problem::Unavailable)?;
        let mut header = format!("{status:03}\n").into_bytes();
        if fetch {
            header.extend_from_slice(&(body.len() as u32).to_be_bytes());
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        for mut data in [header.as_slice(), &body] {
            while !data.is_empty() {
                if cancel() {
                    return Err(Problem::Cancelled);
                }
                if Instant::now() >= deadline {
                    return Err(Problem::Timeout);
                }
                match input.write(data) {
                    Ok(0) => return Err(Problem::Unavailable),
                    Ok(written) => data = &data[written..],
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(_) => return Err(Problem::Unavailable),
                }
            }
        }
        drop(input);
        wait_worker(&mut child, 3, cancel)?;
        Ok(report)
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guest(code: &str) -> Command {
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.args(["-I", "-B", "-c", code]);
        cmd
    }

    #[test]
    fn gateway_accepts_only_the_canonical_guest_operation() {
        for line in [
            "GET https://evilapi.anthropic.com:443/v1/models",
            "GET https://sub.api.anthropic.com:443/v1/models",
            "GET https://api.anthropic.com:8443/v1/models",
            "GET https://api.anthropic.com:443/v1/models?data=secret",
            "GET https://api.anthropic.com:443/v1/messages",
            "GET https://127.0.0.1:443/v1/models",
            "GET https://api.anthropic.com:443/v1/models Host: other.test",
            "CONNECT api.anthropic.com:443",
            "secret-canary",
        ] {
            let mut cmd = guest(&format!("print({line:?})"));
            let result = exchange(&mut cmd, &mut || false, |_| panic!("unexpected dial"));
            assert_eq!(result.unwrap_err(), Problem::PolicyDenied);
        }
    }

    #[test]
    fn gateway_returns_only_status_and_stops_on_cancellation() {
        let mut cmd = guest(GUEST);
        let report = exchange(&mut cmd, &mut || false, |_| {
            Ok(Report {
                durations: Default::default(),
                code: Finding::Reachable,
                passed: vec![],
                status: Some(401),
                failed: None,
                attempt: 1,
            })
        })
        .unwrap();
        assert_eq!(report.status, Some(401));
        let mut cmd = guest("import time; time.sleep(10)");
        let result = exchange(&mut cmd, &mut || true, |_| panic!("unexpected dial"));
        assert_eq!(result.unwrap_err(), Problem::Cancelled);
    }
}

#[cfg(test)]
mod fetch_tests {
    use super::*;

    #[test]
    fn gateway_worker_blocks_unapproved_origins_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let run = Runtime::open(
            &dir.path().join("state"),
            crate::local::tests::Fake::default(),
        )
        .unwrap();
        let profile = Profile {
            mode: Mode::Direct,
            egress: Egress::FetchV1,
            origin: "packages.example.test".into(),
            ..Profile::default()
        };
        let (report, body) = run
            .fetch(&profile, "GET https://other.test:443/", &mut || false)
            .unwrap();
        assert_eq!(report.code, Finding::Failure(Problem::PolicyDenied));
        assert!(body.is_empty());
        assert!(!serde_json::to_string(&report).unwrap().contains(".test"));
        assert_eq!(
            run.probe(&profile, Site::Mac, &mut || false).unwrap_err(),
            Problem::PolicyDenied
        );
    }

    #[test]
    fn gateway_fetch_pumps_a_bounded_binary_response_and_rejects_bad_frames() {
        let mut guest = Command::new("/usr/bin/python3");
        guest.args([
            "-I",
            "-B",
            "-c",
            r#"import sys
sys.stdout.buffer.write(b"\x00\x03abc")
sys.stdout.flush()
assert sys.stdin.buffer.read() == b"200\n" + (1048576).to_bytes(4,"big") + bytes(range(256))*4096"#,
        ]);
        let r = fetch_exchange(&mut guest, &mut || false, |request, _| {
            assert_eq!(request, "abc");
            Ok((
                Report {
                    durations: Default::default(),
                    code: Finding::Reachable,
                    attempt: 1,
                    passed: vec![],
                    failed: None,
                    status: Some(200),
                },
                (0..=255u8).cycle().take(1048576).collect(),
            ))
        })
        .unwrap();
        assert_eq!(r.status, Some(200));
        for data in [r"\xff\xff", r"\x00\x00", r"\x00\x01\xff", r"\x00\x03a"] {
            let mut guest = Command::new("/usr/bin/python3");
            guest.args([
                "-I",
                "-B",
                "-c",
                &format!("import sys; sys.stdout.buffer.write(b'{data}')"),
            ]);
            let result = fetch_exchange(&mut guest, &mut || false, |_, _| panic!("bad request"));
            assert_eq!(result.unwrap_err(), Problem::PolicyDenied);
        }
    }
}

#[cfg(test)]
pub(in crate::local) fn fixture_delivery(cmd: &mut Command) -> Result<Report, Problem> {
    fetch_exchange(cmd.arg("fetch"), &mut || false, |request, _| {
        assert_eq!(request, "GET https://one.example.test:443/package");
        Ok((
            Report {
                durations: Default::default(),
                code: Finding::Reachable,
                passed: vec![Stage::Tls, Stage::Endpoint],
                status: Some(200),
                attempt: 1,
                failed: None,
            },
            b"mock-package".to_vec(),
        ))
    })
}
