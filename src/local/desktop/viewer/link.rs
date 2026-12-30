//! One exchange at a time. The UI must acknowledge each frame before the
//! worker can request another. A stalled or closed window loses its view.
use super::*;
use crate::local::desktop::{
    grant::{Hello, Request},
    wire::{Pipe, WAIT},
};
use std::{
    net::Shutdown,
    sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, sync_channel},
};

pub(super) const POLL: Duration = Duration::from_millis(115);

pub(super) struct Link {
    halt: UnixStream,
    commands: SyncSender<Op>,
    frames: Receiver<Screen>,
    pub busy: bool,
}
impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.halt.shutdown(Shutdown::Both);
    }
}
impl Link {
    pub fn start(side: UnixStream, wake: cpui::Waker) -> io::Result<Self> {
        let halt = side.try_clone()?;
        let (commands, reader) = sync_channel(1);
        let (writer, frames) = sync_channel(1);
        std::thread::Builder::new()
            .name("desktop-view".into())
            .spawn(move || {
                let _ = exchange(Pipe::new(side), reader, writer, &wake);
                wake.wake();
            })?;
        Ok(Self {
            halt,
            commands,
            frames,
            busy: true,
        })
    }
    pub fn next(&mut self) -> Result<Option<Screen>, ()> {
        match self.frames.try_recv() {
            Ok(frame) => {
                self.busy = false;
                Ok(Some(frame))
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(_) => Err(()),
        }
    }
    pub fn send(&mut self, op: Op) -> Result<(), ()> {
        if self.busy {
            return Err(());
        }
        self.commands.try_send(op).map_err(|_| ())?;
        self.busy = true;
        Ok(())
    }
}

fn exchange(
    mut pipe: Pipe,
    reader: Receiver<Op>,
    writer: SyncSender<Screen>,
    wake: &cpui::Waker,
) -> io::Result<()> {
    let Hello { scope, ticket } = pipe.receive()?;
    if scope.owner != rustix::process::geteuid().as_raw()
        || scope.target != 0
        || [scope.sandbox, scope.revision, scope.instance, scope.session].contains(&0)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut op = Op::Open { ticket };
    let mut size = Size::Standard;
    let mut after = 0;
    loop {
        let reset = matches!(op, Op::Open { .. } | Op::Resize { .. } | Op::Release {});
        if let Op::Resize { size: new, .. } = op {
            size = new
        }
        pipe.limit(if reset { WAIT * 2 } else { WAIT });
        pipe.quiet()?;
        pipe.send(&Request { scope, after, op })?;
        after += 1;
        let frame = pipe.frame(scope, after, size)?;
        if reset && frame.stamp.input.is_some() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let hold = if frame.stamp.input.is_some() {
            Duration::from_millis(600)
        } else {
            WAIT
        };
        let screen = Screen::decode(frame)?;
        writer
            .try_send(screen)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        wake.wake();
        op = match reader.recv_timeout(POLL) {
            Ok(op) => op,
            Err(RecvTimeoutError::Timeout) => {
                wake.wake();
                reader
                    .recv_timeout(hold)
                    .map_err(|_| io::ErrorKind::TimedOut)?
            }
            Err(_) => return Ok(()),
        }
    }
}
