//! One host-authorized operation over Docker exec stdio. No listening socket.
use super::*;
use rustix::fs::{OFlags, fcntl_setfl};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const REQUEST: &[u8] = b"GET https://api.anthropic.com:443/v1/models\n";

// Losing the Docker client must not leave a guest waiting indefinitely.
pub(in crate::local) const GUEST: &str = r#"import signal, sys
signal.alarm(25)
print("GET https://api.anthropic.com:443/v1/models", flush=True)
status = sys.stdin.buffer.readline(5)
if status != b"000\n" and not (len(status)==4 and status[:3].isdigit() and 100<=int(status[:3])<600):
    sys.exit(1)
"#;

// Verify the same transport before reporting readiness, without resolving
// any name or sending traffic on creation or controller recovery.
pub(in crate::local) fn verify_gateway(cmd: &mut Command) -> Result<(), Problem> {
    exchange(cmd, &mut || false, |_| {
        Ok(Report {
            code: Finding::Offline,
            passed: vec![],
            status: None,
            failed: None,
            attempt: 0,
        })
    })
    .map(|_| ())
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
            || profile.egress != Egress::ModelsV1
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
        let resource = self.gateway_resource(id, revision)?;
        let mut guest = self
            .engine
            .gateway(resource)
            .map_err(|_| Problem::PolicyDenied)?;
        let profile = self.book.profile(revision)?;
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
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Problem::Unavailable)?;
    let result = (|| {
        let mut output = child.stdout.take().ok_or(Problem::Unavailable)?;
        fcntl_setfl(&output, OFlags::NONBLOCK).map_err(|_| Problem::Unavailable)?;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut buf = [0; REQUEST.len()];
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
            if buf[..n] != REQUEST[..n] {
                return Err(Problem::PolicyDenied);
            }
        }
        // Only this single frame can trigger work. Never forward guest bytes.
        drop(output);
        let report = check(cancel)?;
        let status = if report.code == Finding::Reachable {
            report.status.unwrap_or(0)
        } else {
            0
        };
        writeln!(
            child.stdin.take().ok_or(Problem::Unavailable)?,
            "{status:03}"
        )
        .map_err(|_| Problem::Unavailable)?;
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
