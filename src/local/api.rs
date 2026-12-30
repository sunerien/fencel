//! One immutable, explicitly approved message per sandbox session.
use super::*;
use credentials::Key;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::FileExt,
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

mod record;
use record::{Meta, Record};
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Op {
    Open,
    Review,
    Send { token: u64 },
    Read { session: u64, offset: u32 },
    Cancel { session: u64 },
    Save { session: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Fault {
    Denied,
    Key,
    Stale,
    Invalid,
    Busy,
    File,
    Unavailable,
}

#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    pub model: String,
    pub message: String,
    pub file: String,
    pub tokens: u16,
    pub seconds: u16,
}

fn safe(c: char) -> bool {
    matches!(c, '\n' | '\t')
        || (!c.is_control()
            && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200e}'|'\u{200f}'))
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub(super) fn credential_like(text: &str) -> bool {
    text.contains("PRIVATE KEY-----")
        || text.split("sk-ant-").skip(1).any(|tail| {
            tail.as_bytes().get(..12).is_some_and(|prefix| {
                prefix
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(b))
            })
        })
}

impl Draft {
    pub fn validate(&self) -> Result<(), Fault> {
        if [&self.model, &self.message, &self.file]
            .into_iter()
            .any(|s| credential_like(s))
            || self.model.len() > 96
            || !self.model.split('.').all(identifier)
            || self.message.trim().is_empty()
            || !self.message.chars().all(safe)
            || !(1..=4096).contains(&self.tokens)
            || !(1..=120).contains(&self.seconds)
            || (!self.file.is_empty()
                && !self.file.split_once('.').is_some_and(|(base, ext)| {
                    base.len() <= 60
                        && identifier(base)
                        && matches!(ext, "txt" | "md" | "rs" | "py")
                }))
            || serde_json::to_vec(self).map_err(|_| Fault::Invalid)?.len() > 900
        {
            return Err(Fault::Invalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum State {
    Streaming,
    Complete,
    Empty,
    TokenLimit,
    Cancelled,
    Timeout,
    Authentication,
    Permission,
    Model,
    RateLimit,
    Server,
    Network,
    Tls,
    Protocol,
    Rejected,
    Unsupported,
    TooLarge,
    Disconnected,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Reply {
    pub session: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelling: bool,
    pub model: String,
    pub state: State,
    pub http: Option<u16>,
    pub request: String,
    pub input: Option<u32>,
    pub output: Option<u32>,
    pub cache_creation_input: Option<u32>,
    pub cache_read_input: Option<u32>,
    pub offset: u32,
    pub size: u32,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Page {
    Home {
        workspace: Workspace,
        revision: u8,
        running: bool,
        history: Vec<(u64, State)>,
    },
    Preview {
        token: u64,
        workspace: Workspace,
        revision: u8,
        fingerprint: [u8; 4],
        model: String,
        tokens: u16,
        seconds: u16,
        content: String,
    },
    Reply(Reply),
    Saved {
        session: u64,
    },
}

impl Page {
    pub(super) fn answers(&self, op: Op) -> bool {
        match (self, op) {
            (Self::Home { .. }, Op::Open) | (Self::Preview { .. }, Op::Review) => true,
            (Self::Saved { session }, Op::Save { session: id }) => *session == id,
            (Self::Reply(reply), Op::Send { token: session } | Op::Cancel { session }) => {
                reply.session == session && reply.offset == 0
            }
            (Self::Reply(reply), Op::Read { session, offset }) => {
                reply.session == session && reply.offset == offset
            }
            _ => false,
        }
    }
}

struct Permit {
    token: u64,
    id: u64,
    nonce: u64,
    revision: u8,
    issued: Instant,
    digest: [u8; 32],
    body: Vec<u8>,
    draft: Draft,
}

#[derive(Default)]
pub(super) struct Service {
    #[cfg(test)]
    pub fixture: Option<fn() -> Command>,
    preview: Option<Permit>,
    workers: Vec<JoinHandle<()>>,
}

impl Service {
    fn launch(
        &mut self,
        mut worker: Command,
        file: File,
        mut lifetime: Option<Lifetime>,
        key: Key,
        permit: Permit,
    ) -> Result<(), Fault> {
        if lifetime.as_mut().is_some_and(Lifetime::ended) {
            return Err(Fault::Denied);
        }
        let seconds = permit.draft.seconds;
        let mut child = worker
            .arg(seconds.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::from(
                file.try_clone().map_err(|_| Fault::Unavailable)?,
            ))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Fault::Unavailable)?;
        let mut input = child.stdin.take().unwrap();
        self.workers.retain(|j| !j.is_finished());
        self.workers.push(thread::spawn(move || {
            let timed_out = network::wait_worker(&mut child, seconds.into(), &mut || {
                let mut flag = [0];
                file.read_exact_at(&mut flag, 0).is_err()
                    || flag[0] != b'0'
                    || lifetime.as_mut().is_some_and(Lifetime::ended)
            }) == Err(network::Problem::Timeout);
            if timed_out {
                let _ = file.write_all_at(b"2", 0);
            }
            let _ = file.sync_all();
            // A duplicate can outlive this thread during a concurrent spawn.
            // Release the writer lock once the adapter has stopped writing.
            if matches!(child.try_wait(), Ok(Some(_))) {
                let _ = file.unlock();
            }
        }));
        input
            .write_all(&key)
            .and_then(|_| input.write_all(b"\n"))
            .and_then(|_| input.write_all(&permit.body))
            // serde_json emits compact, newline-free bytes even for multiline prompts.
            .and_then(|_| input.write_all(b"\n"))
            .map_err(|_| Fault::Unavailable)?;
        drop(input);
        Ok(())
    }
    pub fn clear(&mut self) {
        self.preview = None;
    }
}

// Runtime drops its directory lock before waiting, so a new view can
// inspect and cancel the same stream while the old controller drains.
impl Drop for Service {
    fn drop(&mut self) {
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

pub(super) fn python() -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/")
        .args(["-I", "-B", "-X", "utf8", "-c"]);
    cmd
}

// Only the fixed official provider is available in the shipped worker.
pub(super) const ADAPTER: &str = concat!(
    "__name__='messages'\n",
    include_str!("../../runtime/preflight.py"),
    "\n",
    include_str!("../../runtime/claude.py"),
    "\n"
);
fn adapter() -> Command {
    let mut cmd = python();
    cmd.arg(format!("{ADAPTER}main(public_destination)"));
    cmd
}

// Hold a fixed, unprivileged guest process for the duration of the POST.
// No payload or secret crosses this descriptor. An early exit ends streaming.
struct Lifetime(std::process::Child);
impl Lifetime {
    fn start(mut cmd: Command) -> Result<Self, Fault> {
        use rustix::fs::{OFlags, fcntl_setfl};
        let mut lease = Self(
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| Fault::Unavailable)?,
        );
        let mut out = lease.0.stdout.take().ok_or(Fault::Unavailable)?;
        fcntl_setfl(&out, OFlags::NONBLOCK).map_err(|_| Fault::Unavailable)?;
        let start = Instant::now();
        let mut ready = [0];
        loop {
            match out.read(&mut ready) {
                Ok(1) if ready == *b"1" => return Ok(lease),
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && start.elapsed() < Duration::from_secs(4) =>
                {
                    thread::sleep(Duration::from_millis(10))
                }
                _ => return Err(Fault::Unavailable),
            }
        }
    }
    fn ended(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }
}
impl Drop for Lifetime {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = network::wait_worker(&mut self.0, 1, &mut || false);
    }
}

fn document(mut cmd: Command, name: &str, body: &[u8]) -> Result<String, Fault> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Fault::File)?;
    let mut stdin = child.stdin.take().unwrap();
    thread::scope(|s| {
        let tx = s.spawn(move || {
            writeln!(stdin, "{name}")?;
            stdin.write_all(body)
        });
        network::wait_worker(&mut child, 6, &mut || false).map_err(|_| Fault::File)?;
        tx.join().map_err(|_| Fault::File)?.map_err(|_| Fault::File)
    })?;
    let mut text = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .take(513)
        .read_to_string(&mut text)
        .map_err(|_| Fault::File)?;
    if text.len() > 512 || !text.chars().all(safe) || text.is_empty() == body.is_empty() {
        return Err(Fault::File);
    }
    Ok(text)
}

impl<E: Engine> Runtime<E> {
    pub(super) fn messages(
        &mut self,
        id: u64,
        op: Op,
        draft: Option<Draft>,
    ) -> Result<Page, Fault> {
        #[cfg(test)]
        if let Some(worker) = self.api_service.fixture {
            return self.api(
                id,
                op,
                draft,
                |_| Ok(Key::new(b"synthetic-private-key".to_vec())),
                worker,
            );
        }
        let generation = self.book.generation;
        self.api(
            id,
            op,
            draft,
            |name| credentials::api_key(name, generation).map_err(|_| Fault::Key),
            adapter,
        )
    }

    fn api(
        &mut self,
        id: u64,
        op: Op,
        draft: Option<Draft>,
        resolve: impl FnOnce(Workspace) -> Result<Key, Fault>,
        worker: impl FnOnce() -> Command,
    ) -> Result<Page, Fault> {
        let permit = self.api_service.preview.take();
        let r = self.book.get(id).map_err(|_| Fault::Denied)?;
        let revision = r.profile;
        let workspace = r.name;
        let profile = self.book.profile(revision).map_err(|_| Fault::Denied)?;
        if profile.egress != network::Egress::MessagesV1
            || profile.check(network::Site::Mac).is_err()
            || draft.is_some() != (op == Op::Review)
        {
            return Err(Fault::Denied);
        }
        let live = || {
            self.gateway_resource(id, revision)
                .map_err(|_| Fault::Denied)
        };
        let records = record::list(&self.store, self.book.generation, r)?;
        let find = |session| {
            records
                .iter()
                .find(|a| a.reply.session == session)
                .ok_or(Fault::Denied)
        };
        match op {
            Op::Open => Ok(Page::Home {
                workspace,
                revision,
                running: r.phase == Phase::Running,
                history: records
                    .iter()
                    .rev()
                    .map(|r| (r.reply.session, r.reply.state))
                    .collect(),
            }),
            Op::Read { session, offset } => find(session)?.page(offset),
            Op::Cancel { session } => {
                let record = find(session)?;
                record.cancel()?;
                let mut page = record.page(0)?;
                if let Page::Reply(reply) = &mut page {
                    reply.cancelling = reply.state == State::Streaming;
                }
                Ok(page)
            }
            Op::Save { session } => {
                let record = find(session)?;
                if record.reply.state == State::Streaming || record.reply.text.is_empty() {
                    return Err(Fault::Invalid);
                }
                document(
                    self.engine.api_document(live()?).map_err(|_| Fault::File)?,
                    &format!("claude-{session:016x}.txt"),
                    record.reply.text.as_bytes(),
                )?;
                Ok(Page::Saved { session })
            }
            Op::Review => {
                let draft = draft.ok_or(Fault::Invalid)?;
                draft.validate()?;
                live()?;
                let mut content = draft.message.clone();
                if !draft.file.is_empty() {
                    let data = document(
                        self.engine.api_document(r).map_err(|_| Fault::File)?,
                        &draft.file,
                        &[],
                    )?;
                    content.push_str(&format!("\n\nFile: {}\n{}", draft.file, data));
                }
                if serde_json::to_vec(&content)
                    .map_err(|_| Fault::Invalid)?
                    .len()
                    > 1080
                {
                    return Err(Fault::Invalid);
                }
                if credential_like(&content) {
                    return Err(Fault::Invalid);
                }
                let key = resolve(workspace)?;
                // Neither the provider payload nor the persisted model ID may
                // contain the credential selected for this request.
                if key.is_empty()
                    || [&draft.model, &content].into_iter().any(|field| {
                        field
                            .as_bytes()
                            .windows(key.len())
                            .any(|bytes| bytes == key.as_slice())
                    })
                {
                    return Err(Fault::Invalid);
                }
                let digest: [u8; 32] = Sha256::digest(&*key).into();
                let token = random().map_err(|_| Fault::Unavailable)?;
                let body = serde_json::to_vec(&serde_json::json!({
                    "model":draft.model,"max_tokens":draft.tokens,"stream":true,
                    "messages":[{"role":"user","content":content}]
                }))
                .map_err(|_| Fault::Invalid)?;
                let result = Page::Preview {
                    token,
                    workspace,
                    revision,
                    content,
                    fingerprint: digest[..4].try_into().unwrap(),
                    model: draft.model.clone(),
                    tokens: draft.tokens,
                    seconds: draft.seconds,
                };
                self.api_service.preview = Some(Permit {
                    token,
                    id,
                    nonce: r.nonce,
                    revision,
                    digest,
                    issued: Instant::now(),
                    body,
                    draft,
                });
                Ok(result)
            }
            Op::Send { token } => {
                let permit = permit
                    .filter(|p| {
                        p.id == id
                            && p.token == token
                            && p.revision == revision
                            && p.nonce == r.nonce
                    })
                    .ok_or(Fault::Stale)?;
                if records.len() >= record::SLOTS as usize
                    || records
                        .iter()
                        .any(|s| s.reply.state == State::Streaming || s.reply.session == token)
                {
                    return Err(Fault::Busy);
                }
                let key = resolve(workspace)?;
                live()?;
                if permit.issued.elapsed() > Duration::from_secs(60)
                    || permit.digest != <[u8; 32]>::from(Sha256::digest(&*key))
                {
                    return Err(Fault::Stale);
                }
                let lifetime = self
                    .engine
                    .api_lifetime(r)
                    .map_err(|_| Fault::Denied)?
                    .map(Lifetime::start)
                    .transpose()?;
                if permit.issued.elapsed() > Duration::from_secs(60) {
                    return Err(Fault::Stale);
                }
                let meta = Meta::new(&self.book, r, &permit);
                let mut file = self
                    .store
                    .response_file(id, records.len() as u8, true)
                    .map_err(|_| Fault::Unavailable)?;
                meta.reserve(&mut file)?;
                self.api_service
                    .launch(worker(), file, lifetime, key, permit)?;
                Record::initial(meta).page(0)
            }
        }
    }

    /// Export only the existing response. Never reconstruct a prompt,
    /// reattach the selected file or start another provider request.
    pub(super) fn history_text(&self, r: &Resource, session: u64) -> Result<String, Fault> {
        if self.engine.remote()
            || self
                .book
                .profile(r.profile)
                .map_err(|_| Fault::Denied)?
                .egress
                != network::Egress::MessagesV1
        {
            return Err(Fault::Denied);
        }
        let reply = record::list(&self.store, self.book.generation, r)?
            .into_iter()
            .map(|entry| entry.reply)
            .find(|reply| reply.session == session)
            .ok_or(Fault::Denied)?;
        if reply.state == State::Streaming || reply.text.is_empty() {
            return Err(Fault::Invalid);
        }
        Ok(reply.text)
    }

    pub(super) fn remove_messages(&self, id: u64) -> Result<(), Code> {
        let r = self.book.get(id)?;
        if self
            .book
            .profile(r.profile)
            .is_ok_and(|p| p.egress == network::Egress::MessagesV1)
        {
            let records = record::list(&self.store, self.book.generation, r)
                .map_err(|_| Code::InvalidState)?;
            for slot in (0..records.len() as u8).rev() {
                self.store.remove_response(id, slot)?;
            }
        }
        Ok(())
    }
    pub(super) fn cancel_messages(&self, id: u64) {
        if let Ok(r) = self.book.get(id)
            && let Ok(records) = record::list(&self.store, self.book.generation, r)
        {
            for record in records {
                let _ = record.cancel();
            }
        }
    }
}
