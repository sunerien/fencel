//! A private socket pair per view. No filesystem socket, listener or discovery endpoint.
use crate::{control::*, domain::Code};
use std::{
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixDatagram,
    },
    path::PathBuf,
    process::{Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_millis(800);
const STEP: Duration = Duration::from_millis(600);

pub(crate) fn send(socket: &UnixDatagram, value: &impl serde::Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    socket.send(&bytes)?;
    Ok(())
}

pub(crate) fn receive<T: serde::de::DeserializeOwned>(socket: &UnixDatagram) -> Result<T, Code> {
    let mut buf = [0; MAX_FRAME + 1];
    let size = socket.recv(&mut buf).map_err(|_| Code::Unavailable)?;
    if size > MAX_FRAME {
        return Err(Code::InvalidInput);
    }
    serde_json::from_slice(&buf[..size]).map_err(|_| Code::Incompatible)
}

pub struct Client {
    socket: UnixDatagram,
    peer: Peer,
}

pub(crate) fn inherited_socket() -> Result<UnixDatagram, Code> {
    let fd = io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(|_| Code::Unavailable)?;
    let socket = UnixDatagram::from(fd);
    socket
        .set_read_timeout(Some(TIMEOUT))
        .map_err(|_| Code::Unavailable)?;
    socket
        .set_write_timeout(Some(TIMEOUT))
        .map_err(|_| Code::Unavailable)?;
    Ok(socket)
}

impl Client {
    pub fn inherited() -> Result<Self, Code> {
        let socket = inherited_socket()?;
        let peer: Peer = receive(&socket)?;
        if peer.version != crate::domain::VERSION {
            return Err(Code::Incompatible);
        }
        Ok(Self { socket, peer })
    }

    pub fn call(&self, request_id: u64, action: Action) -> Result<Reply, Code> {
        let request = Request {
            request_id,
            peer: self.peer,
            action,
        };
        send(&self.socket, &request).map_err(|_| Code::Unavailable)?;
        // A timeout may leave the previous response queued. Never replay a mutation.
        for _ in 0..2 {
            let reply: Reply = receive(&self.socket)?;
            if reply.request_id == request_id {
                return Ok(reply);
            }
            if reply.request_id > request_id {
                break;
            }
        }
        Err(Code::SnapshotRequired)
    }
}

pub fn serve(root: PathBuf, mut command: Command) -> io::Result<ExitStatus> {
    let mut controller = Controller::new(root).map_err(|_| io::ErrorKind::Other)?;
    let (socket, view) = UnixDatagram::pair()?;
    socket.set_read_timeout(Some(Duration::from_millis(150)))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    send(&socket, &controller.peer)?;
    let mut child = command.stdin(Stdio::from(OwnedFd::from(view))).spawn()?;
    let result = supervise(&socket, &mut child, &mut controller);
    if result.is_err() {
        // A failed controller cannot leave an orphaned view with stale status.
        drop(socket);
        let _ = child.wait();
    }
    result
}

fn supervise(
    socket: &UnixDatagram,
    child: &mut std::process::Child,
    controller: &mut Controller,
) -> io::Result<ExitStatus> {
    let mut tick = Instant::now() + STEP;
    let mut pending = false;
    let mut buf = [0; MAX_FRAME + 1];
    loop {
        if let Some(status) = child.try_wait()? {
            // Closing the window detaches. Finish accepted work before retiring.
            while pending {
                std::thread::sleep(tick.saturating_duration_since(Instant::now()));
                pending = controller.advance().map_err(|_| io::ErrorKind::Other)?;
                tick = Instant::now() + STEP;
            }
            return Ok(status);
        }
        if pending && Instant::now() >= tick {
            // The controller reports a stalled operation on the next request.
            pending = controller.advance().unwrap_or(false);
            tick = Instant::now() + STEP;
        }
        let size = match socket.recv(&mut buf) {
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        let reply = controller.handle(&buf[..size]);
        if !pending
            && reply
                .report
                .as_ref()
                .and_then(|r| r.operation)
                .is_some_and(|o| o.status.pending())
        {
            tick = Instant::now() + STEP;
            pending = true;
        }
        // Losing a reply must not abort a committed operation.
        let _ = send(socket, &reply);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_discards_a_delayed_reply_without_resending() {
        let dir = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(dir.path().join("private")).unwrap();
        let (server, socket) = UnixDatagram::pair().unwrap();
        let client = Client {
            socket,
            peer: controller.peer,
        };
        for request_id in [7, 8] {
            let req = Request {
                request_id,
                peer: controller.peer,
                action: Action::Snapshot {},
            };
            send(
                &server,
                &controller.handle(&serde_json::to_vec(&req).unwrap()),
            )
            .unwrap();
        }
        assert_eq!(client.call(8, Action::Snapshot {}).unwrap().request_id, 8);
        let req: Request = receive(&server).unwrap();
        assert_eq!(req.request_id, 8);
        server.set_nonblocking(true).unwrap();
        assert!(server.recv(&mut [0u8; 32]).is_err());
    }
}
