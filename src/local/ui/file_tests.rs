use super::test_driver::Driver;
use super::*;
use crate::local::tests::Fake;
use crate::tests::visible;
use std::fs;

impl<E: Engine> Driver<E> {
    pub(super) fn destination(&mut self, folder: &Path) {
        self.click("Choose destination");
        let req = ipc::receive::<Request>(&self.controller).unwrap();
        assert_eq!(req.grant, self.client.grant);
        assert_eq!(req.context, 0);
        assert!(req.request > self.last);
        self.last = req.request;
        let Action::Files { op } = req.action else {
            panic!()
        };
        assert!(matches!(op, Files::Destination { .. }));
        transfer_reply(&self.controller, &mut self.run, req, op, |import| {
            assert!(!import);
            Grant::open(folder.into())
        })
        .unwrap();
        self.ctx.frame(&mut self.target, &mut self.client);
    }

    fn files(&self) -> &Page {
        self.client.state.file.as_ref().unwrap()
    }

    pub(super) fn select_file(&mut self, part: &str) {
        let label = self
            .files()
            .names
            .iter()
            .find(|n| n.contains(part))
            .unwrap()
            .clone();
        self.step(&label);
    }
}

#[test]
fn open_refresh_and_export_a_selected_result_from_the_current_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("sample");
    let workspace = root.join("workspace");
    let out = root.join("out");
    for path in [&workspace, &out, &folder] {
        fs::create_dir(path).unwrap();
    }
    fs::create_dir(folder.join("empty")).unwrap();
    let snippet = "<script>never()</script>\n你好";
    fs::write(folder.join("index.html"), snippet).unwrap();
    fs::write(folder.join("run.sh"), "exit 9").unwrap();
    fs::write(folder.join(".env"), "protected").unwrap();
    let mut engine = Fake::default();
    engine.workspace = Some(workspace.clone());
    let mut d = Driver::start(&root.join("state"), engine);
    d.choose(&folder);
    d.step("Create sandbox");
    let id = d.client.state.rows[0].id;
    d.step("Files");
    assert!(visible(&d.ctx, "Local Linux · /workspace"));
    assert_eq!(d.files().selected, "project");
    d.step("Open folder");
    d.step("Open folder");
    assert!(visible(&d.ctx, "Empty folder"));
    d.step("Parent folder");
    d.select_file("index.html");
    assert!(visible(&d.ctx, snippet));
    assert_eq!(d.files().selected, "project/index.html");
    let token = d.files().token;
    fs::write(workspace.join("project/index.html"), "first revision").unwrap();
    d.step("Refresh files");
    assert_ne!(token, d.files().token);
    assert!(visible(&d.ctx, "Files changed · Review the new snapshot"));
    assert_eq!(d.files().text, "first revision");
    d.step("Use selected only");
    assert_eq!(d.files().files, 1);
    d.destination(&out);
    fs::write(workspace.join("project/index.html"), "second revision").unwrap();
    d.step("Confirm export");
    assert!(visible(&d.ctx, "Transfer complete"));
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("state/last-transfer.json")).unwrap()).unwrap();
    let stage = receipt["stage"].as_str().unwrap();
    assert!(stage.starts_with(&format!(".fencel-stage-{id:016x}-")));
    assert!(!out.join(stage).exists());
    assert_eq!(receipt["state"], "complete");
    let target = out.join(format!("fencel-{id:016x}/project"));
    assert_eq!(
        fs::read_to_string(target.join("index.html")).unwrap(),
        "first revision"
    );
    assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
    assert_eq!(
        fs::read_to_string(folder.join("index.html")).unwrap(),
        snippet
    );
    d.step("Overview");
    d.step("Files");
    d.step("Open folder");
    d.select_file("index.html");
    fs::remove_file(workspace.join("project/index.html")).unwrap();
    d.step("Refresh files");
    assert!(visible(
        &d.ctx,
        "Selection missing · Review the new snapshot"
    ));
    assert!(!visible(&d.ctx, "second revision"));
}

fn keyboard(d: &mut Driver<Fake>, label: &str) {
    use cpui::Key;
    d.ctx.input.pointer = None;
    for _ in 0..32 {
        d.ctx.input.keys.push(Key::Tab);
        d.ctx.frame(&mut d.target, &mut d.client);
        let tree = d.ctx.accessibility();
        if tree
            .nodes
            .iter()
            .any(|(id, node)| *id == tree.focus && node.label() == Some(label))
        {
            d.ctx.input.keys.push(Key::Enter);
            d.ctx.frame(&mut d.target, &mut d.client);
            d.ctx.frame(&mut d.target, &mut d.client);
            d.respond();
            return;
        }
    }
    panic!("unreachable by keyboard: {label}");
}

fn browser(root: &Path, workspace: &Path) -> Driver<Fake> {
    let mut engine = Fake::default();
    engine.workspace = Some(workspace.into());
    let mut d = Driver::start(&root.join("state"), engine);
    d.step("Review sandbox");
    d.step("Create sandbox");
    d.step("Files");
    d
}

#[test]
fn keyboard_drill_down_and_page_long_names_in_a_narrow_remote_view() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    let dir = "出荷".repeat(26);
    let leaf = "veryLongName".repeat(16);
    fs::create_dir_all(workspace.join(&dir)).unwrap();
    for n in 1..=5 {
        fs::write(
            workspace.join(&dir).join(format!("{leaf}{n}")),
            "x".repeat(800),
        )
        .unwrap();
    }
    let mut d = browser(&root, &workspace);
    keyboard(&mut d, "Open folder");
    assert_eq!(d.files().selected, format!("{dir}/{leaf}1"));
    keyboard(&mut d, "Next");
    assert_eq!(d.files().selected, format!("{dir}/{leaf}4"));
    d.client.state.file.as_mut().unwrap().remote = true;
    d.ctx.frame(&mut d.target, &mut d.client);
    assert!(visible(&d.ctx, "Remote Linux · /workspace"));
    for content in [&d.files().selected, &d.files().text] {
        let rect = d
            .ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| n.value() == Some(content) || n.label() == Some(content))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        assert!(
            rect.x0 >= 0. && rect.x1 <= 800. && rect.y1 - rect.y0 > 50.,
            "{rect:?}"
        );
    }
    keyboard(&mut d, "Previous");
    keyboard(&mut d, "Parent folder");
    assert_eq!(d.files().selected, dir);
}

#[test]
fn selected_subtree_retains_parents_but_excludes_siblings_even_on_a_name_collision() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("workspace");
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    fs::create_dir_all(ws.join("project/result/empty")).unwrap();
    fs::write(ws.join("project/result/data"), "approved").unwrap();
    fs::write(ws.join("project/result-old"), "unrelated").unwrap();
    fs::write(ws.join("project/notes"), "unrelated").unwrap();
    let mut d = browser(&root, &ws);
    let original = out.join(format!("fencel-{:016x}", d.files().sandbox));
    fs::create_dir(&original).unwrap();
    fs::write(original.join("keep"), "prior").unwrap();
    d.step("Open folder");
    d.select_file("result  ");
    d.step("Use selected only");
    assert_eq!((d.files().files, d.files().directories), (1, 3));
    d.destination(&out);
    d.step("Confirm export");
    assert!(d.files().conflict);
    d.step("Save separate copy");
    assert!(d.files().complete);
    let copy = out.join(&d.files().target).join("project");
    assert_eq!(
        fs::read_to_string(copy.join("result/data")).unwrap(),
        "approved"
    );
    assert!(copy.join("result/empty").is_dir());
    assert_eq!(fs::read_dir(copy).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(original.join("keep")).unwrap(), "prior");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2);
}

#[test]
fn refresh_revokes_the_destination_and_disallows_stale_actions_and_replies() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("workspace");
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    fs::create_dir_all(ws.join("empty")).unwrap();
    fs::write(ws.join("z"), "untouched").unwrap();
    let mut d = browser(&root, &ws);
    d.step("Use selected only");
    assert_eq!((d.files().files, d.files().directories), (0, 1));
    d.destination(&out);
    let stale = d.files().token;
    let request = d.last;
    d.click("Refresh files");
    ipc::send(
        &d.controller,
        &Snapshot {
            request,
            done: true,
            generation: d.run.book.generation,
            seq: d.run.book.seq,
            file: Some(Page {
                token: stale,
                text: "discard".into(),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .unwrap();
    d.client.receive().unwrap();
    assert!(d.client.pending);
    d.respond();
    assert!(visible(&d.ctx, "No changes detected in reviewed files"));
    assert!(d.files().folder.is_empty() && !d.files().scoped);
    assert_ne!(stale, d.files().token);
    let commit = Files::Commit {
        token: stale,
        save_copy: false,
    };
    assert!(matches!(
        d.run.files(commit, &mut |_| Ok(()), |_| unreachable!()),
        Err(Failure::Expired)
    ));
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    d.step("Overview");
    d.step("Files");
    d.step("Use selected only");
    d.destination(&out);
    d.step("Confirm export");
    assert!(out.join(&d.files().target).join("empty").is_dir());
    assert!(!out.join(&d.files().target).join("z").exists());
}

#[test]
fn hostile_names_and_links_never_enable_export_or_expose_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("workspace");
    fs::create_dir(&ws).unwrap();
    fs::write(root.join("private"), "outside text").unwrap();
    std::os::unix::fs::symlink("../private", ws.join("escape")).unwrap();
    let mut d = browser(&root, &ws);
    for name in ["escape", "trick\u{202e}txt", "bad\nname"] {
        if name != "escape" {
            fs::write(ws.join(name), "outside text").unwrap();
            d.step("Overview");
            d.step("Files");
        }
        assert_eq!(d.files().error, Some(Failure::Rejected));
        for blocked in [
            "Confirm export",
            "Export whole workspace…",
            "Use selected only",
            "outside text",
            name,
        ] {
            assert!(!visible(&d.ctx, blocked))
        }
        fs::remove_file(ws.join(name)).unwrap();
    }
}

#[test]
fn escaped_paths_and_content_fit_the_local_datagram_even_on_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let ws = root.join("workspace");
    let dir = "\"".repeat(180);
    let leaf = "\"".repeat(200);
    fs::create_dir_all(ws.join(&dir)).unwrap();
    for i in 0..3 {
        fs::write(ws.join(&dir).join(format!("{leaf}{i}")), "\"".repeat(1000)).unwrap();
    }
    let out = root.join("例".repeat(80));
    fs::create_dir(&out).unwrap();
    let mut d = browser(&root, &ws);
    d.step("Open folder");
    assert_eq!(d.files().selected, format!("{dir}/{leaf}0"));
    d.step("Use selected only");
    d.destination(&out);
    assert_eq!(d.files().selected, format!("{dir}/{leaf}0"));
    assert!(d.files().text.ends_with("Preview truncated"));
    assert!(serde_json::to_vec(&d.client.state).unwrap().len() <= 1980);
}

#[test]
fn denied_skips_cannot_be_narrowed_or_used_as_folders() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let ws = root.join("workspace");
    fs::create_dir(&ws).unwrap();
    fs::write(ws.join(".env"), "hidden").unwrap();
    let mut d = browser(&root, &ws);
    assert!(!visible(&d.ctx, "Use selected only"));
    assert!(!visible(&d.ctx, "Export whole workspace…"));
    let id = d.files().sandbox;
    let mut call = |op| d.run.files(op, &mut |_| Ok(()), |_| unreachable!());
    for make in [
        (|token| Files::Parent { token }) as fn(u64) -> Files,
        |token| Files::Enter { token },
        |token| Files::Destination { token },
        |token| Files::Narrow { token },
        |token| Files::Select { token, index: 1 },
    ] {
        let page = call(Files::Browse { id, hidden: true }).unwrap();
        assert_eq!(page.text, "Skipped · protected");
        assert!(matches!(call(make(page.token)), Err(Failure::Rejected)));
    }
}
