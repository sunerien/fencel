//! A controller-owned, local-only Linux desktop. Pixels and input are never journaled.
mod grant;
mod rfb;
mod service;
mod wire;
use super::{Code, Engine, Phase, Runtime, Template, random};
use grant::Scope;
pub(super) use service::Service;
use std::{io, os::unix::net::UnixStream};

impl<E: Engine> Runtime<E> {
    fn bind_desktop(&mut self, id: u64) -> Result<UnixStream, Code> {
        if self.engine.remote()
            || self.hosts.active.is_some()
            || self.engine.endpoint_epoch()? != self.initial_epoch
        {
            return Err(Code::Denied);
        }
        if self.display.busy() {
            return Err(Code::Conflict);
        }
        self.check()?;
        let r = self.book.get(id)?.clone();
        if r.phase != Phase::Running
            || r.template != Template::Desktop
            || r.image != Template::Desktop.config()
        {
            return Err(Code::Denied);
        }
        let engine = self.engine.docker_engine().ok_or(Code::Denied)?.clone();
        if self.observe_phase(&r)? != Phase::Running {
            return Err(Code::Denied);
        }
        let epoch = self.initial_epoch.clone();
        let scope = Scope {
            owner: self.store.owner,
            target: 0,
            revision: self.book.generation,
            sandbox: r.id,
            instance: r.nonce,
            session: random()?,
        };
        self.display
            .bind(scope, move |size| {
                engine
                    .display_command(&r, &epoch, &size.label())
                    .map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))
            })
            .map_err(|_| Code::Unavailable)
    }
    pub(super) fn open_desktop(&mut self, id: u64) -> Result<(), Code> {
        let side = self.bind_desktop(id)?;
        if self.display.launch(side).is_err() {
            self.display.revoke(None);
            return Err(Code::Unavailable);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::local::tests::Fake;

    #[test]
    fn desktop_is_local_pinned_and_never_a_generic_lifecycle_action() {
        let template = Template::Desktop;
        assert_eq!(template.id(), "desktop");
        for digest in [template.config(), template.digest()] {
            assert_eq!(digest.len(), 71);
            assert!(digest.starts_with("sha256:"));
            assert_ne!(digest, Template::Dev.config());
        }
        let dir = tempfile::tempdir().unwrap();
        let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
        let create = Action::Create {
            id: 43,
            name: Workspace::Scratch,
            profile: 0,
            template,
        };
        assert!(!remote::permitted(create));
        run.apply(create).unwrap();
        assert_eq!(run.book.items[0].image, template.config());
        let show = Action::Desktop { id: 43 };
        assert!(!remote::permitted(show));
        assert_eq!(run.apply(show), Err(Code::Denied));
        let seq = run.book.seq;
        assert!(run.open_desktop(43).is_err());
        assert!(run.open_desktop(55).is_err());
        assert_eq!(seq, run.book.seq);
        run.apply(Action::Stop { id: 43 }).unwrap();
        assert_eq!(run.open_desktop(43), Err(Code::Denied));
    }
}

mod controls;
#[cfg(test)]
mod live;
mod viewer;
pub(crate) use viewer::view;
