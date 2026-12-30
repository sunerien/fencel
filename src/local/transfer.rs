//! File grants never cross the view channel. Only the reviewed snapshot can be committed.
mod browser;
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
pub(super) use browser::Change;
use browser::Cursor;
use rustix::fs::{CWD, Mode, OFlags, openat};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

pub(super) const WORKER: &str = include_str!("../../runtime/transfer.py");
const MAX_LINE: u64 = 3 * 1024 * 1024;
const MAX_BYTES: usize = 16 * 1024 * 1024;
pub(super) const PAGE: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Files {
    Import { id: u64, hidden: bool },
    Browse { id: u64, hidden: bool },
    Reply { id: u64, session: u64 },
    Select { token: u64, index: usize },
    Enter { token: u64 },
    Parent { token: u64 },
    Narrow { token: u64 },
    Refresh { token: u64 },
    Destination { token: u64 },
    Commit { token: u64, save_copy: bool },
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Failure {
    Rejected,
    Permission,
    Changed,
    Conflict,
    Cancelled,
    Unavailable,
    Expired,
    DiskFull,
    UnknownOutcome,
}

type TransferResult<T> = Result<T, Failure>;
type Pulse<'a> = dyn FnMut(usize) -> TransferResult<()> + 'a;

pub(super) struct Grant {
    path: PathBuf,
    directory: File,
}
impl Grant {
    pub(super) fn open(path: PathBuf) -> TransferResult<Self> {
        if !path.is_absolute()
            || path == Path::new("/")
            || std::env::home_dir().is_some_and(|home| home.starts_with(&path))
        {
            return Err(Failure::Rejected);
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let denied = |error: rustix::io::Errno| match error {
            rustix::io::Errno::ACCESS | rustix::io::Errno::PERM => Failure::Permission,
            rustix::io::Errno::NOENT => Failure::Changed,
            _ => Failure::Rejected,
        };
        let mut dir = openat(CWD, "/", flags, Mode::empty()).map_err(denied)?;
        for part in path.components().skip(1) {
            let Component::Normal(name) = part else {
                return Err(Failure::Rejected);
            };
            dir = openat(&dir, name, flags, Mode::empty()).map_err(denied)?;
        }
        Ok(Self {
            path,
            directory: File::from(dir),
        })
    }
    pub(super) fn pick(import: bool) -> TransferResult<Self> {
        let prompt = if import {
            "Choose a project folder to preview for import"
        } else {
            "Choose a parent folder for a new export"
        };
        // No caller-supplied strings are evaluated by the system picker.
        let script = r#"function run(argv) {
            const app = Application.currentApplication();
            app.includeStandardAdditions = true;
            return JSON.stringify(app.chooseFolder({withPrompt:argv[0]}).toString());
        }"#;
        let result = Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", script, prompt])
            .output()
            .map_err(|_| Failure::Unavailable)?;
        if !result.status.success() {
            return Err(Failure::Cancelled);
        }
        let path: String = serde_json::from_slice(&result.stdout).map_err(|_| Failure::Rejected)?;
        Self::open(PathBuf::from(path.trim_end_matches('/')))
    }
    pub(super) fn command(&self, write: bool, option: &str) -> TransferResult<Command> {
        let before = self.directory.metadata().map_err(|_| Failure::Rejected)?;
        let current = Self::open(self.path.clone())?
            .directory
            .metadata()
            .map_err(|_| Failure::Rejected)?;
        if before.dev() != current.dev() || before.ino() != current.ino() {
            return Err(Failure::Rejected);
        }
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir("/")
            .args([
                "-I",
                "-B",
                "-X",
                "utf8",
                "-c",
                WORKER,
                if write { "write" } else { "scan" },
            ])
            .arg(&self.path)
            .arg(before.dev().to_string())
            .arg(before.ino().to_string())
            .arg(option);
        Ok(cmd)
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Item {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    executable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    directory: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skip: Option<String>,
}

fn unsafe_character(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}'|'\u{feff}')
}

fn plain(value: &str, limit: usize) -> String {
    value
        .chars()
        .take(limit)
        .map(|c| if unsafe_character(c) { ' ' } else { c })
        .collect()
}

impl Item {
    fn size(&self) -> usize {
        self.data.as_ref().map_or(0, |data| {
            data.len() / 4 * 3 - data.bytes().rev().take_while(|&b| b == b'=').count()
        })
    }
    fn validate(&self, seen: &mut std::collections::HashMap<String, bool>) -> TransferResult<()> {
        let parts = self.path.split('/');
        if self.path.len() > 384
            || parts.clone().count() > 21
            || parts.clone().any(|name| {
                name.is_empty()
                    || name.len() > 255
                    || name.ends_with([' ', '.'])
                    || name.contains(['\\', ':'])
                    || plain(name, 255) != name
            })
            || self
                .path
                .rsplit_once('/')
                .is_some_and(|(parent, _)| seen.get(parent) != Some(&true))
            || seen
                .insert(self.path.clone(), self.directory == Some(true))
                .is_some()
        {
            return Err(Failure::Rejected);
        }
        match (
            &self.data,
            self.executable,
            self.directory,
            self.skip.as_deref(),
        ) {
            (None, None, Some(true), None) if parts.count() <= 20 => Ok(()),
            (
                None,
                None,
                None,
                Some("protected" | "oversized" | "private key" | "hidden" | "ignored"),
            ) => Ok(()),
            (Some(data), Some(_), None, None)
                if STANDARD
                    .decode(data)
                    .is_ok_and(|b| b.len() <= 2 * 1024 * 1024) =>
            {
                Ok(())
            }
            _ => Err(Failure::Rejected),
        }
    }
    fn text(&self) -> String {
        if let Some(reason) = &self.skip {
            return match reason.as_str() {
                "oversized" => "Skipped · Larger than 2 MiB".into(),
                _ => format!("Skipped · {}", plain(reason, 24)),
            };
        }
        let Some(data) = &self.data else {
            return "Directory".into();
        };
        let Ok(bytes) = STANDARD.decode(data) else {
            return "Invalid file".into();
        };
        if bytes.is_empty() {
            return "Empty file".into();
        }
        if bytes
            .iter()
            .any(|&b| b.is_ascii_control() && !matches!(b, b'\n' | b'\t' | b'\r'))
        {
            return "Binary file".into();
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return "Unknown encoding · No UTF-8 preview".into();
        };
        let mut preview = String::new();
        let mut lines = 1;
        for c in text.chars() {
            if c == '\n' {
                lines += 1;
            }
            if lines > 8 || preview.len() + c.len_utf8() > 320 {
                preview.push_str("\n… Preview truncated");
                break;
            }
            if c == '\n' || !unsafe_character(c) {
                preview.push(c)
            } else {
                preview.push(' ')
            }
        }
        preview
    }
}

fn worker(
    mut cmd: Command,
    items: Option<Vec<&Item>>,
    pulse: &mut Pulse,
) -> TransferResult<Vec<Item>> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Failure::Unavailable)?;
    let mut input = child.stdin.take().ok_or(Failure::Unavailable)?;
    let output = child.stdout.take().ok_or(Failure::Unavailable)?;
    // Stream to the helper while draining its bounded progress channel. EOF
    // before the final commit line means the staged tree must be discarded.
    let writing = items.is_some();
    let mut released = false;
    let result = std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> std::io::Result<_> {
            if let Some(rows) = items {
                for row in rows.iter().filter(|row| row.skip.is_none()) {
                    serde_json::to_writer(&mut input, row)?;
                    input.write_all(b"\n")?;
                }
                input.write_all(b"{}\n")?;
            }
            Ok(input)
        });
        let mut writer = Some(writer);
        let mut output = BufReader::new(output);
        let mut rows = Vec::new();
        let mut seen = std::collections::HashMap::new();
        let mut total = 0;
        let mut abort = None;
        loop {
            let mut line = Vec::new();
            (&mut output)
                .take(MAX_LINE)
                .read_until(b'\n', &mut line)
                .map_err(|_| Failure::Unavailable)?;
            if !line.ends_with(b"\n") {
                return Err(abort.unwrap_or(Failure::Unavailable));
            }
            let msg: serde_json::Value =
                serde_json::from_slice(&line).map_err(|_| Failure::Rejected)?;
            if msg["done"] == true {
                return Ok(rows);
            }
            if let Some(err) = msg["error"].as_str() {
                return Err(abort.unwrap_or(match err {
                    "conflict" => Failure::Conflict,
                    "diskFull" => Failure::DiskFull,
                    "changed" => Failure::Changed,
                    "permission" => Failure::Permission,
                    "unknown" => Failure::UnknownOutcome,
                    _ => Failure::Rejected,
                }));
            }
            if writing {
                let count = msg["progress"]
                    .as_u64()
                    .or_else(|| msg["ready"].as_u64())
                    .ok_or(Failure::Rejected)? as usize;
                if abort.is_none() {
                    abort = pulse(count).err()
                }
                if msg.get("ready").is_some() {
                    let mut input = writer
                        .take()
                        .ok_or(Failure::Rejected)?
                        .join()
                        .map_err(|_| Failure::Unavailable)?
                        .map_err(|_| Failure::Unavailable)?;
                    if abort.is_none() {
                        released = true;
                        input
                            .write_all(b"commit\n")
                            .map_err(|_| Failure::UnknownOutcome)?;
                    }
                }
            } else {
                let row: Item = serde_json::from_value(msg).map_err(|_| Failure::Rejected)?;
                if rows.len() >= 2048 {
                    return Err(Failure::Rejected);
                }
                row.validate(&mut seen)?;
                total += row.size();
                if total > MAX_BYTES {
                    return Err(Failure::Rejected);
                }
                rows.push(row);
                if rows.len() % 32 == 0 {
                    pulse(rows.len())?
                }
            }
        }
    });
    if result.is_err() && !writing {
        let _ = child.kill();
    }
    let ok = child.wait().is_ok_and(|s| s.success());
    if released && (!ok || matches!(result, Err(Failure::Unavailable))) {
        return Err(Failure::UnknownOutcome);
    }
    if !ok && result.is_ok() {
        return Err(Failure::Unavailable);
    }
    result
}

fn scan(cmd: Command, pulse: &mut Pulse) -> TransferResult<Vec<Item>> {
    let rows = worker(cmd, None, pulse)?;
    pulse(rows.len())?;
    Ok(rows)
}
fn staging_name(id: u64) -> TransferResult<String> {
    let nonce = || random().map_err(|_| Failure::Unavailable);
    Ok(format!(
        ".fencel-stage-{id:016x}-{:016x}{:016x}",
        nonce()?,
        nonce()?
    ))
}

fn write<'a>(
    mut cmd: Command,
    stage: &str,
    rows: impl IntoIterator<Item = &'a Item>,
    pulse: &mut Pulse,
) -> TransferResult<()> {
    cmd.arg(stage);
    worker(cmd, Some(rows.into_iter().collect()), pulse).map(|_| ())
}
pub(super) struct Review {
    pub(super) id: u64,
    token: u64,
    started: Instant,
    import: bool,
    reply: bool,
    grant: Option<Grant>,
    rows: Vec<Item>,
    cursor: Cursor,
    index: usize,
    conflict: bool,
}

#[derive(Serialize, Deserialize, Default)]
pub(super) struct Page {
    pub token: u64,
    pub sandbox: u64,
    pub remote: bool,
    pub directory: String,
    pub directories: usize,
    pub open: bool,
    pub selectable: bool,
    pub scoped: bool,
    pub change: Option<Change>,
    pub import: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reply: bool,
    pub target: String,
    pub folder: String,
    pub files: usize,
    pub bytes: usize,
    pub skipped: usize,
    pub count: usize,
    pub index: usize,
    pub names: Vec<String>,
    pub selected: String,
    pub text: String,
    pub complete: bool,
    pub conflict: bool,
    pub progress: Option<usize>,
    pub error: Option<Failure>,
}

/// Only review metadata can cross the creation channel. The transfer
/// token and snapshot contents stay with the controller.
#[derive(Serialize, Deserialize)]
pub(super) struct Project {
    pub folder: String,
    pub files: usize,
    pub bytes: usize,
    pub skipped: usize,
    pub count: usize,
    pub index: usize,
    pub selected: String,
    pub disposition: String,
}

fn tail(value: &str, limit: usize) -> String {
    let len = value.chars().count();
    if len <= limit {
        return plain(value, limit);
    }
    let suffix: String = value.chars().skip(len - limit + 1).collect();
    format!("…{}", plain(&suffix, limit - 1))
}

impl Review {
    fn totals(&self) -> (usize, usize, usize) {
        let mut files = 0;
        let mut bytes = 0;
        let mut skipped = 0;
        for row in self.scope() {
            if row.skip.is_some() {
                skipped += 1;
            }
            if row.data.is_some() {
                files += 1;
                bytes += row.size();
            }
        }
        (files, bytes, skipped)
    }

    pub(super) fn project(
        id: u64,
        hidden: bool,
        grant: Grant,
        pulse: &mut Pulse,
    ) -> TransferResult<Self> {
        let option = if hidden { "hidden" } else { "normal" };
        let rows = scan(grant.command(false, option)?, pulse)?;
        Ok(Self {
            id,
            token: random().map_err(|_| Failure::Unavailable)?,
            started: Instant::now(),
            import: true,
            reply: false,
            grant: Some(grant),
            rows,
            cursor: Cursor {
                hidden,
                ..Default::default()
            },
            index: 0,
            conflict: false,
        })
    }

    pub(super) fn project_entry(&self, index: usize) -> TransferResult<Project> {
        if index != 0 && index >= self.rows.len() {
            return Err(Failure::Rejected);
        }
        let grant = self.grant.as_ref().ok_or(Failure::Rejected)?;
        let (files, bytes, skipped) = self.totals();
        let (selected, disposition) = self
            .rows
            .get(index)
            .map(|row| {
                let label = if let Some(reason) = &row.skip {
                    format!("Skipped · {}", plain(reason, 24))
                } else if row.directory == Some(true) {
                    "Directory".into()
                } else {
                    format!("File · {} B", row.size())
                };
                (tail(&row.path, 80), label)
            })
            .unwrap_or_default();
        Ok(Project {
            folder: tail(&grant.path.to_string_lossy(), 80),
            files,
            bytes,
            skipped,
            count: self.rows.len(),
            index,
            selected,
            disposition,
        })
    }

    pub(super) fn validate_project(&self) -> TransferResult<u64> {
        if self.started.elapsed().as_secs() >= 180 {
            return Err(Failure::Expired);
        }
        self.grant
            .as_ref()
            .ok_or(Failure::Rejected)?
            .command(false, "normal")?;
        Ok(self.token)
    }
}

impl<E: Engine> Runtime<E> {
    fn allowed(&self, id: u64, import: bool) -> TransferResult<&Resource> {
        self.check().map_err(|_| Failure::Unavailable)?;
        let r = self.book.get(id).map_err(|_| Failure::Rejected)?;
        if !(matches!(r.phase, Phase::Running | Phase::Stopped | Phase::Restarted)
            || (!import && r.phase == Phase::Retained))
            || !self.engine.volume(r).map_err(|_| Failure::Unavailable)?
        {
            return Err(Failure::Rejected);
        }
        Ok(r)
    }
    pub(super) fn files(
        &mut self,
        op: Files,
        pulse: &mut Pulse,
        pick: impl Fn(bool) -> TransferResult<Grant>,
    ) -> TransferResult<Page> {
        self.confirmation = None;
        let old = self.review.take();
        let mut review = match op {
            Files::Import { id, hidden } | Files::Browse { id, hidden } => {
                let import = matches!(op, Files::Import { .. });
                let r = self.allowed(id, import)?;
                let option = if hidden { "hidden" } else { "normal" };
                if import {
                    Review::project(id, hidden, pick(true)?, pulse)?
                } else {
                    let command = self
                        .engine
                        .transfer(r, false, option)
                        .map_err(|_| Failure::Unavailable)?;
                    let rows = scan(command, pulse)?;
                    Review {
                        id,
                        token: random().map_err(|_| Failure::Unavailable)?,
                        started: Instant::now(),
                        import: false,
                        reply: false,
                        grant: None,
                        rows,
                        cursor: Cursor {
                            hidden,
                            ..Default::default()
                        },
                        index: 0,
                        conflict: false,
                    }
                }
            }
            Files::Reply { id, session } => {
                let r = self.allowed(id, false)?;
                let text = self
                    .history_text(r, session)
                    .map_err(|_| Failure::Rejected)?;
                Review {
                    id,
                    token: random().map_err(|_| Failure::Unavailable)?,
                    started: Instant::now(),
                    import: false,
                    reply: true,
                    grant: None,
                    cursor: Cursor::default(),
                    rows: vec![Item {
                        path: format!("claude-{session:016x}.txt"),
                        data: Some(STANDARD.encode(text.as_bytes())),
                        executable: Some(false),
                        directory: None,
                        skip: None,
                    }],
                    index: 0,
                    conflict: false,
                }
            }
            Files::Cancel => return Err(Failure::Cancelled),
            Files::Select { token, .. }
            | Files::Parent { token }
            | Files::Enter { token }
            | Files::Narrow { token }
            | Files::Refresh { token }
            | Files::Destination { token }
            | Files::Commit { token, .. } => {
                let review = old.ok_or(Failure::Expired)?;
                if review.token != token || review.started.elapsed().as_secs() >= 180 {
                    return Err(Failure::Expired);
                }
                review
            }
        };
        let r = self.allowed(review.id, review.import)?;
        match op {
            Files::Select { .. }
            | Files::Enter { .. }
            | Files::Parent { .. }
            | Files::Narrow { .. } => review.navigate(op)?,
            Files::Refresh { .. } => {
                if review.import || review.reply {
                    return Err(Failure::Rejected);
                }
                let option = if review.cursor.hidden {
                    "hidden"
                } else {
                    "normal"
                };
                let cmd = self
                    .engine
                    .transfer(r, false, option)
                    .map_err(|_| Failure::Unavailable)?;
                review.refresh(scan(cmd, pulse)?)?;
            }
            Files::Destination { .. } => {
                if review.import
                    || review.grant.is_some()
                    || !review.scope().any(|r| r.skip.is_none())
                {
                    return Err(Failure::Rejected);
                }
                review.grant = Some(pick(false)?);
            }
            Files::Commit { save_copy, .. } => {
                if save_copy != review.conflict {
                    return Err(Failure::Rejected);
                }
                let mut page = review.page();
                page.remote = self.engine.remote();
                if save_copy {
                    if review.import {
                        return Err(Failure::Rejected);
                    }
                    page.target.push_str(&format!("-{:016x}", review.token));
                }
                let grant = review.grant.as_ref().ok_or(Failure::Rejected)?;
                if review.import {
                    grant.command(false, "normal")?;
                }
                let command = if review.import {
                    self.engine
                        .transfer(r, true, &page.target)
                        .map_err(|_| Failure::Unavailable)?
                } else {
                    grant.command(true, &page.target)?
                };
                let stage = staging_name(review.id)?;
                let receipt = |state: &str| {
                    let record = serde_json::json!({
                        "version": 1, "sandbox": review.id, "generation": self.book.generation,
                        "operation": review.token, "stage": stage, "import": review.import, "target": page.target,
                        "files": page.files, "bytes": page.bytes, "skipped": page.skipped,
                        "state": state, "timestamp": now()
                    });
                    self.store
                        .write_json("last-transfer.json", &record, 4096)
                        .map_err(|_| Failure::UnknownOutcome)
                };
                receipt("pending")?;
                let result = write(command, &stage, review.scope(), &mut |n| {
                    pulse(n)?;
                    if review.started.elapsed().as_secs() >= 180 {
                        return Err(Failure::Expired);
                    }
                    Ok(())
                });
                match result {
                    Ok(()) => {
                        receipt("complete")?;
                        page.complete = true;
                        page.text.clear();
                        page.names.clear();
                    }
                    Err(Failure::Conflict) if !save_copy && !review.import => {
                        receipt("conflict")?;
                        review.conflict = true;
                        review.token = random().map_err(|_| Failure::Unavailable)?;
                        page.token = review.token;
                        page.conflict = true;
                        self.review = Some(review);
                    }
                    Err(error) => {
                        receipt(match error {
                            Failure::DiskFull => "diskFull",
                            Failure::UnknownOutcome => "unknown",
                            Failure::Cancelled => "cancelled",
                            _ => "rejected",
                        })?;
                        return Err(error);
                    }
                }
                return Ok(page);
            }
            _ => {}
        }
        let mut page = review.page();
        page.remote = self.engine.remote();
        self.review = Some(review);
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn folder_browser_exposes_only_direct_children_and_opens_an_empty_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let source = root.join("source");
        fs::create_dir_all(source.join("project/results")).unwrap();
        fs::write(source.join("project/demo.html"), "<script>bad()</script>").unwrap();
        fs::write(source.join("report.txt"), "hello").unwrap();
        let review =
            Review::project(7, false, Grant::open(source).unwrap(), &mut |_| Ok(())).unwrap();
        let page = review.page();
        assert_eq!(page.count, 2);
        assert_eq!(page.selected, "project");
        assert!(page.names.iter().all(|n| !n.contains("demo.html")));
    }

    #[test]
    fn previews_distinguish_binary_unknown_encoding_and_truncated_lines() {
        let entry = |bytes: &[u8]| Item {
            path: "note.txt".into(),
            data: Some(STANDARD.encode(bytes)),
            executable: Some(false),
            directory: None,
            skip: None,
        };
        assert_eq!(entry(b"a\nb").text(), "a\nb");
        assert_eq!(
            entry(&[0xff, 0xfe]).text(),
            "Unknown encoding · No UTF-8 preview"
        );
        assert_eq!(entry(b"\0\x01").text(), "Binary file");
        assert_eq!(entry(b"").text(), "Empty file");
        for text in ["汉".repeat(1024), "line\n".repeat(100)] {
            let snippet = entry(text.as_bytes()).text();
            assert!(snippet.ends_with("Preview truncated"));
            assert!(snippet.len() <= 360);
            assert!(snippet.lines().count() <= 10);
        }
    }

    #[test]
    fn preview_is_inert_bounded_and_same_bytes_are_published() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir(root.join("source")).unwrap();
        let source = root.join("source");
        fs::write(
            source.join("index.html"),
            "<script>not_a_command()</script>",
        )
        .unwrap();
        fs::write(source.join(".env"), "synthetic-secret").unwrap();
        let grant = Grant::open(source.clone()).unwrap();
        let mut pulse = |_| Ok(());
        let items = scan(grant.command(false, "normal").unwrap(), &mut pulse).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].skip.as_deref(), Some("protected"));
        assert_eq!(items[1].text(), "<script>not_a_command()</script>");
        fs::write(source.join("index.html"), "changed").unwrap();
        let target = Grant::open(root.clone()).unwrap();
        write(
            target.command(true, "result").unwrap(),
            &staging_name(1).unwrap(),
            &items,
            &mut pulse,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("result/index.html")).unwrap(),
            items[1].text()
        );
        assert!(!root.join("result/.env").exists());
        assert_eq!(
            write(
                target.command(true, "result").unwrap(),
                &staging_name(1).unwrap(),
                &items,
                &mut pulse
            ),
            Err(Failure::Conflict)
        );
        assert_eq!(
            write(
                target.command(true, "cancelled").unwrap(),
                &staging_name(1).unwrap(),
                &items,
                &mut |_| Err(Failure::Cancelled)
            ),
            Err(Failure::Cancelled)
        );
        assert!(!root.join("cancelled").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        fs::rename(&source, root.join("old")).unwrap();
        fs::create_dir(&source).unwrap();
        assert!(grant.command(false, "normal").is_err());
    }

    #[test]
    fn long_paths_are_distinguishable_without_overflowing_the_view() {
        let path = "\u{732b}".repeat(112);
        let review = Review {
            id: 1,
            token: 1,
            conflict: false,
            import: true,
            reply: false,
            grant: None,
            index: 1,
            cursor: Cursor {
                directory: path.clone(),
                ..Default::default()
            },
            started: Instant::now(),
            rows: (0..3)
                .map(|i| Item {
                    path: format!("{path}/{i}"),
                    data: Some(STANDARD.encode("x".repeat(640))),
                    directory: None,
                    executable: Some(false),
                    skip: None,
                })
                .collect(),
        };
        let page = review.page();
        assert_eq!(page.selected, format!("{path}/1"));
        assert_ne!(page.names[0], page.names[1]);
        assert!(serde_json::to_vec(&page).unwrap().len() < 1800);
    }

    #[test]
    fn revoked_and_untrusted_selections_are_denied() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(&root, root.join("link")).unwrap();
        for path in [
            root.join("link"),
            root.join(".."),
            root.join("missing"),
            "/".into(),
            "relative".into(),
        ] {
            assert!(Grant::open(path).is_err());
        }
        for forged in [
            r#"{"kind":"browse","id":1,"path":"../home"}"#,
            r#"{"kind":"commit","token":1,"dest":"/"}"#,
        ] {
            assert!(serde_json::from_str::<Files>(forged).is_err());
        }
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use std::fs;
    #[test]
    #[ignore = "requires a verified local image and a disposable Docker volume"]
    fn copy_modify_export_after_remove() {
        copy_modify_export(Template::Dev);
    }
    #[test]
    #[ignore = "requires a verified local Desktop image and a disposable Docker volume"]
    fn desktop_copy_modify_export_after_remove() {
        copy_modify_export(Template::Desktop);
    }
    fn copy_modify_export(template: Template) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let source = base.join("selected");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("hello.txt"), "original").unwrap();
        fs::write(source.join(".env"), "synthetic-secret").unwrap();
        fs::write(base.join("neighbor"), "outside").unwrap();
        let mut rt = Runtime::open(&base.join("state"), Docker::selected().unwrap()).unwrap();
        let id = random().unwrap();
        eprintln!("disposable copy {id:016x}");
        rt.apply(Action::Create {
            profile: 0,
            id,
            name: Workspace::Studio,
            template,
        })
        .unwrap();
        let r = rt.book.get(id).unwrap().clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut pulse = |_| Ok(());
            let import = rt
                .files(Files::Import { id, hidden: false }, &mut pulse, |_| {
                    Grant::open(source.clone())
                })
                .unwrap();
            assert_eq!(import.skipped, 1);
            assert_eq!(import.files, 1);
            let publish = Files::Commit {
                token: import.token,
                save_copy: false,
            };
            rt.files(publish, &mut pulse, |_| unreachable!()).unwrap();
            assert!(rt.files(publish, &mut pulse, |_| unreachable!()).is_err());
            rt.engine.command(&[
                "exec", r.container.as_deref().unwrap(), "sh", "-ec",
                "test ! -e project/.env && test ! -e neighbor && test $(cat project/hello.txt) = original
                echo edited >project/hello.txt
                echo generated >new.txt",
            ]).unwrap();
            assert_eq!(
                fs::read_to_string(source.join("hello.txt")).unwrap(),
                "original"
            );
            rt.apply(Action::Stop { id }).unwrap();
            let browse = rt
                .files(
                    Files::Browse { id, hidden: false },
                    &mut pulse,
                    |_| unreachable!(),
                )
                .unwrap();
            assert_eq!(browse.files, 2);
            rt.apply(Action::Remove { id }).unwrap();
            crate::local::ui::check_cancel(&mut rt, id);
            let browse = rt
                .files(
                    Files::Browse { id, hidden: false },
                    &mut pulse,
                    |_| unreachable!(),
                )
                .unwrap();
            let token = browse.token;
            assert!(
                rt.files(
                    Files::Select {
                        token,
                        index: 99999
                    },
                    &mut pulse,
                    |_| unreachable!()
                )
                .is_err()
            );
            let browse = rt
                .files(
                    Files::Browse { id, hidden: false },
                    &mut pulse,
                    |_| unreachable!(),
                )
                .unwrap();
            let token = browse.token;
            rt.files(Files::Destination { token }, &mut pulse, |_| {
                Grant::open(base.clone())
            })
            .unwrap();
            let out = rt
                .files(
                    Files::Commit {
                        token,
                        save_copy: false,
                    },
                    &mut pulse,
                    |_| unreachable!(),
                )
                .unwrap();
            assert_eq!(
                fs::read_to_string(base.join(&out.target).join("project/hello.txt")).unwrap(),
                "edited\n"
            );
            assert_eq!(
                fs::read_to_string(base.join(&out.target).join("new.txt")).unwrap(),
                "generated\n"
            );
            fs::write(base.join(&out.target).join("new.txt"), "keep").unwrap();
            let token = rt
                .files(
                    Files::Browse { id, hidden: false },
                    &mut pulse,
                    |_| unreachable!(),
                )
                .unwrap()
                .token;
            rt.files(Files::Destination { token }, &mut pulse, |_| {
                Grant::open(base.clone())
            })
            .unwrap();
            let collision = rt
                .files(
                    Files::Commit {
                        token,
                        save_copy: false,
                    },
                    &mut pulse,
                    |_| unreachable!(),
                )
                .unwrap();
            assert!(collision.conflict);
            assert_ne!(collision.token, token);
            let token = collision.token;
            let copy = rt
                .files(
                    Files::Commit {
                        token,
                        save_copy: true,
                    },
                    &mut pulse,
                    |_| unreachable!(),
                )
                .unwrap();
            assert_eq!(
                fs::read_to_string(base.join(&out.target).join("new.txt")).unwrap(),
                "keep"
            );
            assert_eq!(
                fs::read_to_string(base.join(&copy.target).join("new.txt")).unwrap(),
                "generated\n"
            );
        }));
        if rt.book.get(id).unwrap().phase == Phase::Running {
            rt.apply(Action::Stop { id }).unwrap();
        }
        rt.apply(Action::Remove { id }).unwrap();
        let confirm = rt.preview(id).unwrap();
        rt.apply(Action::Purge { id, confirm }).unwrap();
        if let Err(err) = result {
            std::panic::resume_unwind(err)
        }
    }
}
