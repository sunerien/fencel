use super::test_driver::Driver;
use super::*;
use crate::{
    local::tests::Fake,
    tests::{click, visible},
};
use cpui::{Context, Offscreen};

#[test]
fn wizard_keeps_the_project_and_slot_until_explicit_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let (controller, socket) = UnixDatagram::pair().unwrap();
    controller
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut client = Client::new(socket).unwrap();
    client.grant = 34;
    let mut last = 0;
    let mut ctx = Context::new(theme());
    let mut target = Offscreen::new(800., 640., 1.).unwrap();
    macro_rules! press {
        ($label:expr) => {{
            assert!(visible(&ctx, $label), "missing {}", $label);
            click(&mut ctx, &mut target, &mut client, $label);
        }};
    }
    macro_rules! respond {
        () => {{
            serve(&controller, &mut run, 34, &mut last).unwrap();
            ctx.frame(&mut target, &mut client);
        }};
    }
    client.send(Action::Refresh).unwrap();
    respond!();
    assert!(!visible(&ctx, "Create sandbox"));
    press!("Scratch");
    press!("Assistant");
    press!("Network settings");
    respond!();
    press!("Use for next sandbox");
    respond!();
    press!("Review sandbox");
    respond!();
    for label in [
        "Confirm sandbox",
        "Scratch · Assistant",
        "This Mac",
        "No credential delivery",
        "Create sandbox",
    ] {
        assert!(visible(&ctx, label), "missing {label}");
    }
    assert!(run.book.items.is_empty());
    press!("Edit configuration");
    respond!();
    assert!(run.book.items.is_empty());
    press!("Review sandbox");
    respond!();
    press!("Create sandbox");
    assert!(!visible(&ctx, "Create sandbox"));
    respond!();
    assert_eq!(run.book.items.len(), 1);
    assert_eq!(run.book.items[0].name, Workspace::Scratch);
    assert_eq!(run.book.items[0].template, Template::Assistant);
    assert_eq!(run.book.items[0].phase, Phase::Running);
    press!("Stop");
    respond!();
    assert!(visible(&ctx, "Session count unknown"));
    assert_eq!(run.book.items[0].phase, Phase::Running);
    press!("Keep running");
    respond!();
    assert_eq!(run.book.items[0].phase, Phase::Running);
    press!("Stop");
    respond!();
    press!("Confirm stop");
    respond!();
    assert_eq!(run.book.items[0].phase, Phase::Stopped);
    assert!(visible(&ctx, "Remove compute · Keep files"));
}

#[test]
fn a_private_client_cannot_skip_creation_or_stop_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let (controller, socket) = UnixDatagram::pair().unwrap();
    let mut client = Client::new(socket).unwrap();
    client.grant = 70;
    let mut last = 0;
    let mut roundtrip = |run: &mut Runtime<Fake>, action| {
        client.send(action).unwrap();
        serve(&controller, run, 70, &mut last).unwrap();
        client.receive().unwrap();
        client.state.error
    };
    let create = Action::Create {
        id: 56,
        name: Workspace::Studio,
        template: Template::Dev,
        profile: 0,
    };
    assert_eq!(roundtrip(&mut run, Action::Refresh), None);
    assert_eq!(roundtrip(&mut run, create), Some(Code::Denied));
    assert!(run.book.items.is_empty());
    run.apply(create).unwrap();
    assert_eq!(roundtrip(&mut run, Action::Refresh), None);
    assert_eq!(
        roundtrip(&mut run, Action::Stop { id: 56 }),
        Some(Code::Denied)
    );
    assert_eq!(run.book.items[0].phase, Phase::Running);
}

impl Client {
    pub(in crate::local) fn reviewed<E: Engine>(
        &mut self,
        server: &UnixDatagram,
        run: &mut Runtime<E>,
        last: &mut u64,
        intent: wizard::Intent,
    ) -> u64 {
        self.send(creation::review(intent)).unwrap();
        serve(server, run, self.grant, last).unwrap();
        self.receive().unwrap();
        let page = self.state.wizard.as_ref().unwrap().as_ref().unwrap();
        let (id, token) = (page.id, page.token);
        self.send(Action::Wizard {
            op: wizard::Op::Confirm { id, token },
        })
        .unwrap();
        serve(server, run, self.grant, last).unwrap();
        self.receive().unwrap();
        assert!(self.state.wizard.is_none());
        assert_eq!(self.state.error, None);
        id
    }
}

#[test]
fn allocation_failures_survive_reopen_without_resubmission() {
    for (error, label) in [
        (Code::StorageFull, "Storage full"),
        (Code::Denied, "Access denied"),
        (Code::Unavailable, "Engine unavailable"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state");
        let mut engine = Fake::default();
        engine.allocation_error = Some(error);
        let mut d = Driver::start(&path, engine);
        d.step("Review sandbox");
        d.step("Create sandbox");
        let id = d.run.book.items[0].id;
        assert!(visible(&d.ctx, label));
        assert!(visible(&d.ctx, "Request 3"));
        assert_eq!(d.run.book.get(id).unwrap().phase, Phase::Failed);
        d.step("Refresh");
        assert!(visible(&d.ctx, "Remove compute · Keep files"));
        assert_eq!(d.run.book.items.len(), 1);
        drop(d);
        let reopened = Driver::start(&path, Fake::default());
        assert_eq!(reopened.run.book.items.len(), 1);
        assert!(visible(&reopened.ctx, &format!("Open {id:016x}")));
        assert!(!visible(
            &reopened.ctx,
            "This slot is occupied. Choose another or remove compute."
        ));
    }
}

#[test]
fn cancelled_copy_review_and_partial_creation_leave_the_source_alone() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    let folder = path.join("project");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("index.txt"), "unchanged").unwrap();
    let mut d = Driver::start(&path.join("controller"), Fake::default());
    d.choose(&folder);
    let page = d.client.state.wizard.as_ref().unwrap().as_ref().unwrap();
    let (id, token) = (page.id, page.token);
    d.step("Edit configuration");
    assert!(d.run.wizard.is_none() && d.run.book.items.is_empty());
    d.client
        .send(Action::Wizard {
            op: wizard::Op::Confirm { id, token },
        })
        .unwrap();
    d.respond();
    assert!(visible(&d.ctx, "Review unavailable"));
    d.step("Refresh");
    d.choose(&folder);
    d.step("Create sandbox");
    assert!(matches!(
        d.client.state.copy,
        Some(Err(Failure::Unavailable))
    ));
    assert_eq!(d.run.book.items.len(), 1);
    assert!(visible(&d.ctx, "Running"));
    assert_eq!(
        std::fs::read_to_string(folder.join("index.txt")).unwrap(),
        "unchanged"
    );
}

#[test]
#[ignore = "requires an explicitly selected local engine and disposable workspace"]
fn live_project_copy_through_wizard_and_reviewed_stop() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    let folder = path.join("src");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("hello.txt"), "reviewed").unwrap();
    std::fs::write(folder.join(".env"), "synthetic-disabled").unwrap();
    std::fs::write(folder.join("install.sh"), "touch /workspace/installed").unwrap();
    let mut d = Driver::start(&path.join("state"), Docker::selected().unwrap());
    d.choose(&folder);
    let p = d.client.state.wizard.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(p.project.as_ref().unwrap().skipped, 1);
    assert_eq!(p.project.as_ref().unwrap().files, 2);
    let (id, token) = (p.id, p.token);
    eprintln!("disposable wizard {id:016x}");
    d.step("Next");
    assert!(visible(&d.ctx, "Create sandbox"));
    std::fs::write(folder.join("hello.txt"), "changed").unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        d.step("Create sandbox");
        assert!(visible(&d.ctx, "Project copied to /workspace/project"));
        assert_eq!(d.client.state.rows[0].work, Some([0, 0]));
        let cid = d.run.book.get(id).unwrap().container.as_ref().unwrap();
        d.run.engine.command(&["exec",cid,"sh","-ec",
           "test $(cat project/hello.txt) = reviewed && test ! -e project/.env && test ! -e installed"]).unwrap();
        use sha2::{Digest, Sha256};
        let digest = format!("{:x}", Sha256::digest(b"reviewed"));
        let inside = d
            .run
            .engine
            .command(&["exec", cid, "sha256sum", "project/hello.txt"])
            .unwrap();
        assert_eq!(inside.split_whitespace().next(), Some(digest.as_str()));
        d.step("Files");
        d.step("Open folder");
        d.select_file("hello.txt");
        assert!(visible(&d.ctx, "reviewed"));
        d.step("Use selected only");
        let destination = path.join("export");
        std::fs::create_dir(&destination).unwrap();
        d.destination(&destination);
        d.step("Confirm export");
        assert!(visible(&d.ctx, "Transfer complete"));
        let copied = destination.join(format!("fencel-{id:016x}/project"));
        let output = std::fs::read(copied.join("hello.txt")).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(output)), digest);
        assert_eq!(std::fs::read_dir(copied).unwrap().count(), 1);
        d.step("Terminal");
        assert!(visible(&d.ctx, "Open shell"));
        d.step("Overview");
        d.step("Stop");
        d.step("Confirm stop");
        assert_eq!(d.run.book.get(id).unwrap().phase, Phase::Stopped);
        assert_eq!(
            std::fs::read_to_string(folder.join("hello.txt")).unwrap(),
            "changed"
        );
        d.client
            .send(Action::Wizard {
                op: wizard::Op::Confirm { id, token },
            })
            .unwrap();
        d.respond();
        assert!(visible(&d.ctx, "Review unavailable"));
        assert_eq!(d.run.book.items.len(), 1);
    }));
    if let Ok(r) = d.run.book.get(id) {
        if matches!(r.phase, Phase::Running | Phase::Restarted) {
            d.run.apply(Action::Stop { id }).unwrap();
        }
        d.run.apply(Action::Remove { id }).unwrap();
        let confirm = d.run.preview(id).unwrap();
        d.run.apply(Action::Purge { id, confirm }).unwrap();
    }
    if let Err(err) = result {
        std::panic::resume_unwind(err)
    }
}

#[test]
fn preview_distinguishes_skipped_entries_and_retains_the_source_name() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    let folder = path.join("examples".repeat(12)).join("selected-project");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(".env"), "redacted").unwrap();
    std::fs::write(folder.join("README.md"), "reviewed").unwrap();
    let mut d = Driver::start(&path.join("state"), Fake::default());
    d.choose(&folder);
    let p = d
        .client
        .state
        .wizard
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .project
        .as_ref()
        .unwrap();
    assert!(p.folder.ends_with("/selected-project"));
    assert!(visible(&d.ctx, "Skipped · protected"));
    assert!(visible(&d.ctx, ".env"));
    d.step("Next");
    assert!(visible(&d.ctx, "File · 8 B"));
    assert!(visible(&d.ctx, "README.md"));
    assert!(serde_json::to_vec(&d.client.state).unwrap().len() <= 2048);
    d.run.wizard = None;
    d.step("Create sandbox");
    assert!(visible(&d.ctx, "Review unavailable"));
    d.step("Refresh");
    assert!(visible(&d.ctx, "Choose folder"));
    assert!(d.run.book.items.is_empty());
}

#[test]
fn desktop_template_opens_a_separate_read_only_view_only_while_running() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let (controller, socket) = UnixDatagram::pair().unwrap();
    controller
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut client = Client::new(socket).unwrap();
    client.grant = 47;
    let mut last = 0;
    let mut ctx = Context::new(theme());
    let mut screen = Offscreen::new(800., 640., 1.).unwrap();
    macro_rules! reply {
        () => {{
            serve(&controller, &mut run, 47, &mut last).unwrap();
            ctx.frame(&mut screen, &mut client);
        }};
    }
    macro_rules! press {
        ($label:expr) => {{
            assert!(visible(&ctx, $label), "missing {}", $label);
            click(&mut ctx, &mut screen, &mut client, $label);
        }};
    }
    client.send(Action::Refresh).unwrap();
    reply!();
    press!("Desktop");
    press!("Review sandbox");
    reply!();
    assert!(visible(&ctx, "Studio · Desktop"));
    press!("Create sandbox");
    reply!();
    assert!(visible(&ctx, "Read only"));
    press!("Open desktop");
    assert_eq!(
        client.nav.request,
        Some(Action::Desktop {
            id: run.book.items[0].id
        })
    );
    reply!();
    assert_eq!(run.book.items[0].phase, Phase::Running);
    assert!(client.state.error.is_some());
}
