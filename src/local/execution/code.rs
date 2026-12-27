//! A single Code grant per sandbox. Closing the view never resubmits a launch.
use super::*;
use credentials::Key;
use sha2::{Digest, Sha256};
use std::{
    os::{fd::OwnedFd, unix::net::UnixStream},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(in crate::local) enum Language {
    #[default]
    Default,
    English,
    Chinese,
}

pub(super) struct Permit {
    session: u64,
    id: u64,
    nonce: u64,
    seq: u64,
    issued: Instant,
    digest: [u8; 32],
    language: Language,
}

#[derive(Default)]
pub(in crate::local) struct Service {
    preview: Option<Permit>,
    workers: Vec<JoinHandle<()>>,
    #[cfg(test)]
    pub(in crate::local) key: Option<Vec<u8>>,
    #[cfg(test)]
    pub(in crate::local) fixture: Option<fn() -> Command>,
}

impl Drop for Service {
    fn drop(&mut self) {
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

impl Service {
    pub(in crate::local) fn clear(&mut self) {
        self.preview = None;
    }
    fn key(&self, name: Workspace, generation: u64) -> Response<Key> {
        #[cfg(test)]
        {
            let _ = (name, generation);
            self.key.clone().map(Key::new).ok_or(Fault::Key)
        }
        #[cfg(not(test))]
        credentials::client_key(name, generation, credentials::Purpose::Code)
            .map_err(|_| Fault::Key)
    }

    pub(super) fn review(
        &mut self,
        book: &Book,
        r: &Resource,
        language: Language,
    ) -> Response<Page> {
        let key = self.key(r.name, book.generation)?;
        let digest: [u8; 32] = Sha256::digest(&*key).into();
        let session = random().map_err(|_| Fault::Unavailable)?;
        self.preview = Some(Permit {
            session,
            id: r.id,
            nonce: r.nonce,
            seq: book.seq,
            issued: Instant::now(),
            digest,
            language,
        });
        Ok(Page::Code {
            workspace: r.name,
            review: Some((session, language, digest[..4].try_into().unwrap())),
        })
    }

    pub(super) fn approve(
        &mut self,
        book: &Book,
        r: &Resource,
        session: u64,
    ) -> Response<(Key, Language)> {
        let permit = self
            .preview
            .take()
            .filter(|p| {
                p.session == session
                    && p.id == r.id
                    && p.nonce == r.nonce
                    && p.seq == book.seq
                    && p.issued.elapsed() < Duration::from_secs(30)
            })
            .ok_or(Fault::Denied)?;
        let key = self.key(r.name, book.generation)?;
        if Sha256::digest(&*key)[..] != permit.digest {
            return Err(Fault::Denied);
        }
        Ok((key, permit.language))
    }

    #[cfg(test)]
    fn signer(&self) -> Command {
        self.fixture
            .expect("Code tests require a synthetic adapter")()
    }

    #[cfg(not(test))]
    fn signer(&self) -> Command {
        let mut cmd = api::python();
        cmd.arg(format!(
            "{}{}\nsign(lambda: connect(public_destination))",
            api::ADAPTER,
            include_str!("../../../runtime/code_signer.py")
        ));
        cmd
    }

    pub(super) fn launch(
        &mut self,
        mut guest: Command,
        session: u64,
        key: Key,
        language: Language,
    ) -> Response<Frame> {
        // A socketpair carries only framed Claude traffic. The separate host
        // stdin pipe is never inherited by Docker or the sandbox.
        let (mut peer, other) = UnixStream::pair().map_err(|_| Fault::Unavailable)?;
        peer.set_read_timeout(Some(Duration::from_secs(8)))
            .map_err(|_| Fault::Unavailable)?;
        let input = other.try_clone().map_err(|_| Fault::Unavailable)?;
        let mut adapter = guest
            .stdin(OwnedFd::from(input))
            .stdout(OwnedFd::from(other))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Fault::Unavailable)?;
        drop(guest);
        self.workers.retain(|j| !j.is_finished());
        let (closed, monitor) = std::sync::mpsc::channel();
        self.workers.push(thread::spawn(move || {
            let _ = network::wait_worker(&mut adapter, 615, &mut || false);
            let _ = closed.send(());
        }));
        writeln!(peer, "{session} {language:?}").map_err(|_| Fault::Installation)?;
        let mut line = Vec::new();
        use std::io::{BufRead, BufReader};
        BufReader::new((&mut peer).take(2049))
            .read_until(b'\n', &mut line)
            .map_err(|_| Fault::Installation)?;
        if line.len() > 2048 || !line.ends_with(b"\n") {
            return Err(Fault::Installation);
        }
        let frame = match serde_json::from_slice(&line).map_err(|_| Fault::Installation)? {
            Reply::Data(frame) => frame,
            Reply::Error { error } => return Err(error),
        };
        frame.validate(Op::Start { session }, true)?;
        peer.set_read_timeout(None)
            .map_err(|_| Fault::Unavailable)?;
        let mut signer = self
            .signer()
            .stdin(Stdio::piped())
            .stdout(OwnedFd::from(peer))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Fault::Unavailable)?;
        let mut pipe = signer.stdin.take().unwrap();
        self.workers.push(thread::spawn(move || {
            let _ = network::wait_worker(&mut signer, 610, &mut || {
                !matches!(
                    monitor.try_recv(),
                    Err(std::sync::mpsc::TryRecvError::Empty)
                )
            });
        }));
        pipe.write_all(&key).map_err(|_| Fault::Unavailable)?;
        Ok(frame)
    }
}
