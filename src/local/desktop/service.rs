//! Controller side of one private view. The GUI never receives a Docker
//! handle, a container name or an address it could reconnect to.
use super::{
    grant::{Access, Op, Request, Scope, VIEW_MS},
    rfb::{Rfb, Size},
    wire::{Pipe, WAIT},
};
use std::{
    io::{self, Write},
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

struct Guest {
    link: Rfb<Pipe>,
    process: Process,
}

impl Guest {
    fn connect(mut cmd: Command, size: Size) -> io::Result<Self> {
        let (pipe, other) = UnixStream::pair()?;
        let process = Process(
            cmd.stdin(Stdio::from(OwnedFd::from(other.try_clone()?)))
                .stdout(Stdio::from(OwnedFd::from(other)))
                .stderr(Stdio::null())
                .spawn()?,
        );
        drop(cmd);
        let link = Rfb::open(Pipe::new(pipe), size)?;
        Ok(Self { link, process })
    }
}
impl Drop for Guest {
    fn drop(&mut self) {
        self.link.stream.limit(Duration::from_millis(100));
        let _ = self.link.release();
        let _ = self.link.stream.socket.shutdown(Shutdown::Write);
        // Let Docker propagate EOF and let the guest drop its viewer lock
        // before an explicit resize or a new local attachment.
        for _ in 0..75 {
            if !matches!(self.process.0.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

struct Active {
    sandbox: u64,
    quit: Arc<AtomicBool>,
    endpoint: UnixStream,
    worker: JoinHandle<()>,
    viewer: Option<Process>,
}
impl Drop for Active {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Release);
        let _ = self.endpoint.shutdown(Shutdown::Both);
        self.viewer.take();
        // Never block the lifecycle controller on an unresponsive engine.
        // The worker owns only its bounded exec and cannot accept more input.
        let end = Instant::now() + Duration::from_millis(950);
        while !self.worker.is_finished() && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[derive(Default)]
pub(in crate::local) struct Service(Option<Active>);
impl Service {
    pub(in crate::local) fn revoke(&mut self, which: Option<u64>) {
        if self
            .0
            .as_ref()
            .is_some_and(|a| which.is_none_or(|id| id == a.sandbox))
        {
            self.0.take();
        }
    }
    pub(in crate::local) fn reap(&mut self) {
        if self
            .0
            .as_mut()
            .and_then(|a| a.viewer.as_mut())
            .is_some_and(|child| matches!(child.0.try_wait(), Ok(Some(_))))
        {
            self.revoke(None);
        }
    }
    pub(super) fn busy(&mut self) -> bool {
        self.reap();
        self.0.as_ref().is_some_and(|v| !v.worker.is_finished())
    }
    pub(super) fn launch(&mut self, side: UnixStream) -> io::Result<()> {
        let active = self.0.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        active.viewer = Some(Process(
            Command::new(std::env::current_exe()?)
                .arg("--desktop-view")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .current_dir("/")
                .stdin(Stdio::from(OwnedFd::from(side)))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        ));
        Ok(())
    }
    pub(super) fn bind(
        &mut self,
        scope: Scope,
        command: impl Fn(Size) -> io::Result<Command> + Send + 'static,
    ) -> io::Result<UnixStream> {
        if self.busy() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        self.revoke(None);
        let (socket, side) = UnixStream::pair()?;
        let endpoint = socket.try_clone()?;
        let quit = Arc::new(AtomicBool::new(false));
        let stop = quit.clone();
        let worker = thread::Builder::new()
            .name("desktop".into())
            .spawn(move || {
                let mut pipe = Pipe::new(socket);
                let _ = broker(&mut pipe, scope, &stop, command);
                let _ = pipe.socket.shutdown(Shutdown::Both);
            })?;
        self.0 = Some(Active {
            sandbox: scope.sandbox,
            quit,
            endpoint,
            worker,
            viewer: None,
        });
        Ok(side)
    }
}

fn broker(
    peer: &mut Pipe,
    scope: Scope,
    quit: &AtomicBool,
    command: impl Fn(Size) -> io::Result<Command>,
) -> io::Result<()> {
    let (mut access, hello) = Access::new(scope)?;
    let start = Instant::now();
    let wall = SystemTime::now();
    let elapsed = || {
        start
            .elapsed()
            .max(wall.elapsed().unwrap_or_default())
            .as_millis() as u64
    };
    let check = || {
        if quit.load(Ordering::Acquire) || elapsed() >= VIEW_MS {
            Err(io::Error::from(io::ErrorKind::Interrupted))
        } else {
            Ok(())
        }
    };
    let mut guest: Option<Guest> = None;
    peer.send(&hello)?;
    loop {
        check()?;
        peer.limit(if guest.is_none() {
            Duration::from_millis(access.deadline())
        } else {
            WAIT
        });
        let req: Request = peer.receive()?;
        peer.quiet()?;
        let stamp = access.accept(&req, elapsed())?;
        check()?;
        if matches!(req.op, Op::Open { .. } | Op::Resize { .. }) {
            drop(guest.take());
            let cmd = command(stamp.size)?;
            check()?;
            guest = Some(Guest::connect(cmd, stamp.size)?);
        }
        let link = &mut guest.as_mut().ok_or(io::ErrorKind::NotConnected)?.link;
        check()?;
        link.stream.quiet()?;
        if let Op::Input { events, .. } = &req.op {
            let left = access.deadline().saturating_sub(elapsed());
            link.stream.limit(Duration::from_millis(left.min(250)));
            link.send(events)?;
        }
        link.stream.limit(WAIT);
        if stamp.input.is_none() {
            link.release()?;
        }
        let pixels = link.frame()?;
        link.stream.quiet()?;
        check()?;
        let stamp = access.stamp(elapsed())?;
        if stamp.input.is_none() {
            link.release()?;
        }
        peer.limit(WAIT);
        peer.send(&stamp)?;
        peer.write_all(&pixels)?;
    }
}

#[cfg(test)]
mod tests {
    use super::super::grant::{Hello, Op, Request};
    use super::*;
    use std::io::Read;
    fn scope() -> Scope {
        Scope {
            owner: rustix::process::geteuid().as_raw(),
            target: 0,
            revision: 12,
            sandbox: 7,
            instance: 11,
            session: 2,
        }
    }
    #[test]
    fn no_guest_access_before_view_redemption_and_no_takeover() {
        let mut service = Service::default();
        let side = service.bind(scope(), |_| panic!("no guest")).unwrap();
        let mut peer = Pipe::new(side);
        let hello = peer.receive::<Hello>().unwrap();
        assert!(service.bind(scope(), |_| panic!()).is_err());
        service.revoke(Some(8));
        assert!(service.busy());
        peer.send(&Request {
            scope: Scope {
                sandbox: 12,
                ..scope()
            },
            after: 0,
            op: Op::Open {
                ticket: hello.ticket,
            },
        })
        .unwrap();
        assert_eq!(peer.socket.read(&mut [0; 1]).unwrap(), 0);
        service.revoke(None);
        assert!(!service.busy());
    }
    #[test]
    fn matching_stop_and_controller_loss_invalidate_the_private_channel() {
        for stop in [false, true] {
            let mut service = Service::default();
            let mut peer = Pipe::new(service.bind(scope(), |_| panic!()).unwrap());
            let _ = peer.receive::<Hello>().unwrap();
            if stop {
                service.revoke(Some(7));
                assert!(!service.busy());
            } else {
                drop(service);
            }
            assert_eq!(peer.socket.read(&mut [0; 1]).unwrap(), 0);
        }
    }
}
