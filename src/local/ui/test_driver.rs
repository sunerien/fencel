use super::*;
use crate::tests::{click, visible};
use cpui::{Context, Offscreen};
pub(super) struct Driver<E> {
    pub(super) run: Runtime<E>,
    pub(super) controller: UnixDatagram,
    pub(super) client: Client,
    pub(super) last: u64,
    pub(super) ctx: Context,
    pub(super) target: Offscreen,
}

impl<E: Engine> Driver<E> {
    pub(super) fn start(root: &Path, engine: E) -> Self {
        let run = Runtime::open(root, engine).unwrap();
        let (controller, socket) = UnixDatagram::pair().unwrap();
        controller
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut client = Client::new(socket).unwrap();
        client.grant = 33;
        client.send(Action::Refresh).unwrap();
        let mut d = Self {
            run,
            controller,
            client,
            last: 0,
            ctx: Context::new(theme()),
            target: Offscreen::new(800., 640., 1.).unwrap(),
        };
        d.respond();
        d
    }
    pub(super) fn respond(&mut self) {
        serve(
            &self.controller,
            &mut self.run,
            self.client.grant,
            &mut self.last,
        )
        .unwrap();
        self.ctx.frame(&mut self.target, &mut self.client);
    }
    pub(super) fn click(&mut self, label: &str) {
        assert!(visible(&self.ctx, label), "missing {label}");
        click(&mut self.ctx, &mut self.target, &mut self.client, label);
    }
    pub(super) fn step(&mut self, label: &str) {
        self.click(label);
        self.respond();
    }
    pub(super) fn choose(&mut self, folder: &Path) {
        self.click("Project copy");
        self.click("Choose folder");
        let req = ipc::receive::<Request>(&self.controller).unwrap();
        assert_eq!(req.grant, self.client.grant);
        assert_eq!(req.context, 0);
        assert!(req.request > self.last);
        self.last = req.request;
        let Action::Wizard { op } = req.action else {
            panic!()
        };
        // Substitute only the native folder dialog. The production controller
        // scans the real directory and binds its descriptor and bytes.
        creation::reply(&self.controller, &mut self.run, req, op, |import| {
            assert!(import);
            Grant::open(folder.into())
        })
        .unwrap();
        self.ctx.frame(&mut self.target, &mut self.client);
    }
}
