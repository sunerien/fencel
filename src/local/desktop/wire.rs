//! One outstanding request per inherited stream. Metadata is canonical JSON;
//! the following RGB565 body has an exact size fixed by the preset.
use super::grant::{INPUT_MS, Scope, Stamp, VIEW_MS};
use super::rfb::Size;
use serde::{Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

pub(super) const WAIT: Duration = Duration::from_secs(4);
const MAX_META: usize = 4096;
pub(super) struct Pipe {
    pub socket: UnixStream,
    end: Instant,
}
pub(super) struct Frame {
    pub stamp: Stamp,
    pub pixels: Vec<u8>,
}
impl Pipe {
    pub fn new(socket: UnixStream) -> Self {
        Self {
            socket,
            end: Instant::now() + WAIT,
        }
    }
    pub fn limit(&mut self, duration: Duration) {
        self.end = Instant::now() + duration;
    }
    // Only one request is ever outstanding. Buffered bytes before a request
    // are unsolicited and must not be attributed to the next fresh frame.
    pub fn quiet(&self) -> io::Result<()> {
        use rustix::net::{RecvFlags, recv};
        match recv(
            &self.socket,
            &mut [0u8; 1],
            RecvFlags::PEEK | RecvFlags::DONTWAIT,
        ) {
            Err(rustix::io::Errno::AGAIN) => Ok(()),
            Err(e) => Err(e.into()),
            Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        }
    }
    fn left(&self) -> io::Result<Duration> {
        self.end
            .checked_duration_since(Instant::now())
            .filter(|s| !s.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
    pub fn send<T: Serialize>(&mut self, packet: &T) -> io::Result<()> {
        let data = serde_json::to_vec(packet)?;
        if data.len() > MAX_META {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.write_all(&(data.len() as u32).to_be_bytes())?;
        self.write_all(&data)
    }
    pub fn receive<T: DeserializeOwned + Serialize>(&mut self) -> io::Result<T> {
        let mut size = [0; 4];
        self.read_exact(&mut size)?;
        let mut data = [0; MAX_META];
        let bytes = data
            .get_mut(..u32::from_be_bytes(size) as usize)
            .ok_or(io::ErrorKind::InvalidData)?;
        self.read_exact(bytes)?;
        let value: T = serde_json::from_slice(bytes)?;
        if serde_json::to_vec(&value)? != bytes {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(value)
    }
    pub fn frame(&mut self, scope: Scope, frame: u64, size: Size) -> io::Result<Frame> {
        let stamp: Stamp = self.receive()?;
        if stamp.scope != scope
            || stamp.frame != frame
            || stamp.size != size
            || !(1..=VIEW_MS).contains(&stamp.remaining)
            || stamp.input.is_some() == stamp.challenge.is_some()
            || stamp.input.is_some() != (stamp.input_remaining > 0)
            || stamp.input_remaining > stamp.remaining.min(INPUT_MS)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut pixels = vec![0; size.bytes()];
        self.read_exact(&mut pixels)?;
        self.left()?;
        Ok(Frame { stamp, pixels })
    }
}

impl Read for Pipe {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.left()?))?;
        self.socket.read(b)
    }
}
impl Write for Pipe {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.left()?))?;
        self.socket.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::desktop::grant::{Access, Op, Request, Scope};
    fn pair() -> (Pipe, Pipe) {
        let (a, b) = UnixStream::pair().unwrap();
        (Pipe::new(a), Pipe::new(b))
    }
    #[test]
    fn a_queued_record_or_closed_peer_cannot_supply_a_future_update() {
        let (mut a, b) = pair();
        assert!(b.quiet().is_ok());
        a.write_all(&[0, 0, 0, 1]).unwrap();
        assert!(b.quiet().is_err());
        drop(a);
        let (a, b) = pair();
        drop(a);
        assert!(b.quiet().is_err());
    }
    #[test]
    fn metadata_is_strict_and_bounded() {
        for bytes in [
            &b"[]"[..],
            b"{}",
            b"[0,0]",
            b"{\"ticket\":[0,0],\"op\":\"Open\"}",
            b"{\"op\":\"Poll\",\"record\":true}",
        ] {
            let (mut a, mut b) = pair();
            a.write_all(&(bytes.len() as u32).to_be_bytes()).unwrap();
            a.write_all(bytes).unwrap();
            assert!(b.receive::<Op>().is_err());
        }
        let (mut a, mut b) = pair();
        a.write_all(&u32::MAX.to_be_bytes()).unwrap();
        assert!(b.receive::<Op>().is_err());
        assert!(a.send(&vec![0; 8192]).is_err());
    }

    #[test]
    fn stale_wrong_size_or_foreign_frames_fail_before_reading_pixels() {
        let scope = Scope {
            owner: 1,
            target: 0,
            revision: 1,
            sandbox: 2,
            instance: 3,
            session: 5,
        };
        let (mut access, hello) = Access::new(scope).unwrap();
        let header = access
            .accept(
                &Request {
                    scope,
                    after: 0,
                    op: Op::Open {
                        ticket: hello.ticket,
                    },
                },
                1,
            )
            .unwrap();
        for bad in [
            Stamp { frame: 0, ..header },
            Stamp {
                size: Size::Wide,
                ..header
            },
            Stamp {
                scope: Scope {
                    session: 7,
                    ..scope
                },
                ..header
            },
            Stamp {
                input: Some([3, 3]),
                ..header
            },
            Stamp {
                remaining: 0,
                ..header
            },
            Stamp {
                challenge: None,
                ..header
            },
        ] {
            let (mut a, mut b) = pair();
            a.send(&bad).unwrap();
            assert_eq!(
                b.frame(scope, 1, Size::Standard).err().unwrap().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let (mut a, mut b) = pair();
        a.send(&header).unwrap();
        drop(a);
        assert!(b.frame(scope, 1, Size::Standard).is_err());
    }
    #[test]
    fn slow_readers_and_trickles_cannot_extend_the_deadline() {
        let (mut a, b) = pair();
        a.limit(Duration::from_millis(45));
        let start = Instant::now();
        assert!(a.write_all(&vec![0; Size::Wide.bytes()]).is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        drop(b);
        let (mut a, mut b) = pair();
        let t = std::thread::spawn(move || {
            for _ in 0..30 {
                if a.write_all(&[0]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(12));
            }
        });
        b.limit(Duration::from_millis(50));
        assert!(b.read_exact(&mut [0; 30]).is_err());
        drop(b);
        t.join().unwrap();
    }
}
