//! Bounded, pull-only session control. Only metadata crosses the storage boundary.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
};

mod code;
#[cfg(test)]
mod tests;
pub(super) use code::{Language, Service};
#[cfg(test)]
mod code_tests;
const BUDGET: u64 = 16384;
const RING: u64 = 16384;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Op {
    List,
    ReviewCode {
        language: Language,
    },
    StartCode {
        session: u64,
    },
    Start {
        session: u64,
    },
    Read {
        session: u64,
        out: u64,
        err: u64,
    },
    Input {
        session: u64,
        seq: u64,
    },
    Resize {
        session: u64,
        seq: u64,
        rows: u16,
        cols: u16,
    },
    Cancel {
        session: u64,
        seq: u64,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Payload {
    Start(Spec),
    Input(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spec {
    pub argv: Vec<String>,
    pub cwd: String,
    pub stdin: String,
    pub pty: bool,
    pub rows: u16,
    pub cols: u16,
    pub timeout: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Fault {
    Key,
    Installation,
    Denied,
    Busy,
    Missing,
    Conflict,
    Unavailable,
    Invalid,
}
type Response<T> = Result<T, Fault>;

fn dimensions(rows: u16, cols: u16) -> bool {
    (4..=60).contains(&rows) && (20..=180).contains(&cols)
}

impl Spec {
    pub fn validate(&self) -> Response<()> {
        if self.argv.first().is_none_or(String::is_empty)
            || self.argv.len() > 32
            || self.argv.iter().any(|a| a.contains('\0'))
            || self.cwd.contains('\0')
            || !(self.cwd == "/workspace"
                || self
                    .cwd
                    .strip_prefix("/workspace/")
                    .is_some_and(|s| s.split('/').all(|p| !matches!(p, "" | "." | ".."))))
            || !dimensions(self.rows, self.cols)
            || !(1..=600).contains(&self.timeout)
            || (self.pty && !self.stdin.is_empty())
            || serde_json::to_vec(self).map_err(|_| Fault::Invalid)?.len() > 1024
        {
            return Err(Fault::Invalid);
        }
        Ok(())
    }
}

fn packet(op: Op, payload: Option<Payload>) -> Response<Vec<u8>> {
    let mut value = serde_json::to_value(op).map_err(|_| Fault::Invalid)?;
    match (op, payload) {
        (Op::Start { .. }, Some(Payload::Start(spec))) => {
            spec.validate()?;
            value["spec"] = serde_json::to_value(spec).map_err(|_| Fault::Invalid)?;
        }
        (Op::Input { .. }, Some(Payload::Input(s))) if !s.is_empty() && s.len() <= 800 => {
            value["text"] = s.into()
        }
        (Op::Cancel { .. } | Op::Read { .. }, None) => {}
        (Op::Resize { rows, cols, .. }, None) if dimensions(rows, cols) => {}
        _ => return Err(Fault::Invalid),
    }
    let data = serde_json::to_vec(&value).map_err(|_| Fault::Invalid)?;
    if data.len() > 1280 {
        return Err(Fault::Invalid);
    }
    Ok(data)
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum State {
    Running,
    Exited,
    Signalled,
    Timeout,
    Cancelled,
    InvalidCwd,
    Missing,
    Failed,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Outcome {
    pub state: State,
    pub started: u64,
    pub ended: Option<u64>,
    pub code: Option<u8>,
    pub signal: Option<u8>,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Chunk {
    pub offset: u64,
    pub total: u64,
    pub data: String,
}
impl Chunk {
    pub fn bytes(&self) -> Response<Vec<u8>> {
        STANDARD.decode(&self.data).map_err(|_| Fault::Invalid)
    }
    fn validate(&self, cursor: u64) -> Response<()> {
        if cursor > self.total
            || self.offset != cursor.max(self.total.saturating_sub(RING))
            || self.bytes()?.len() != (self.total - self.offset).min(384) as usize
        {
            return Err(Fault::Invalid);
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame {
    pub result: Outcome,
    pub seq: u64,
    pub out: Chunk,
    pub err: Chunk,
}
impl Frame {
    fn validate(&self, op: Op, pty: bool) -> Response<()> {
        let r = self.result;
        if (r.state == State::Running) != r.ended.is_none()
            || (r.state == State::Exited) != r.code.is_some()
            || (r.state == State::Signalled) != r.signal.is_some()
            || r.signal == Some(0)
            || (pty && self.err.total != 0)
        {
            return Err(Fault::Invalid);
        }
        let (out, err) = match op {
            Op::Read { out, err, .. } => (out, err),
            Op::Start { .. } if self.seq == 0 => (0, 0),
            Op::Input { seq, .. } | Op::Resize { seq, .. } | Op::Cancel { seq, .. }
                if self.seq == seq =>
            {
                (0, 0)
            }
            _ => return Err(Fault::Conflict),
        };
        self.out.validate(out)?;
        self.err.validate(err)
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub session: u64,
    pub pty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<(u16, u16)>,
    pub requested: u64,
    pub result: Option<Outcome>,
    pub totals: [u64; 2],
    pub truncated: [u64; 2],
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    generation: u64,
    nonce: u64,
    started: Option<String>,
    entries: Vec<Record>,
}
#[derive(Serialize, Deserialize)]
pub(super) enum Page {
    Code {
        workspace: Workspace,
        review: Option<(u64, Language, [u8; 4])>,
    },
    List(bool, Vec<(u64, bool, Option<State>)>),
    Session {
        session: u64,
        pty: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<(u16, u16)>,
        frame: Frame,
    },
    Archive {
        record: Record,
    },
}

impl Page {
    pub(super) fn answers(&self, op: Op) -> bool {
        match (self, op) {
            (Self::Code { review: None, .. } | Self::List(..), Op::List)
            | (
                Self::Code {
                    review: Some(_), ..
                },
                Op::ReviewCode { .. },
            ) => true,
            (Self::Archive { record }, Op::Read { session, .. }) => record.session == session,
            (
                Self::Session { session: id, .. },
                Op::Read { session, .. }
                | Op::Input { session, .. }
                | Op::Cancel { session, .. }
                | Op::Start { session }
                | Op::StartCode { session }
                | Op::Resize { session, .. },
            ) => *id == session,
            _ => false,
        }
    }
}

pub(super) fn filename(id: u64) -> String {
    format!("sessions-{id:016x}.json")
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Reply {
    Data(Frame),
    Error { error: Fault },
}
fn exchange(mut cmd: Command, data: &[u8]) -> Response<Frame> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Fault::Unavailable)?;
    // Both frames fit in an empty pipe. A timed out helper is never retried.
    let written = child.stdin.take().unwrap().write_all(data);
    network::wait_worker(&mut child, 4, &mut || false).map_err(|_| Fault::Unavailable)?;
    written.map_err(|_| Fault::Unavailable)?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .take(2049)
        .read_to_end(&mut bytes)
        .map_err(|_| Fault::Unavailable)?;
    if bytes.len() > 2048 {
        return Err(Fault::Invalid);
    }
    match serde_json::from_slice(&bytes).map_err(|_| Fault::Invalid)? {
        Reply::Data(frame) => Ok(frame),
        Reply::Error { error } => Err(error),
    }
}

impl<E: Engine> Runtime<E> {
    pub(super) fn execute(&mut self, id: u64, op: Op, payload: Option<Payload>) -> Response<Page> {
        let r = self.book.get(id).map_err(|_| Fault::Denied)?;
        let name = filename(id);
        let mut journal: Journal = match self
            .store
            .read_bounded(&name, BUDGET)
            .map_err(|_| Fault::Denied)?
        {
            Some(data) => serde_json::from_slice(&data).map_err(|_| Fault::Denied)?,
            None => Journal {
                generation: self.book.generation,
                nonce: r.nonce,
                started: r.started.clone(),
                entries: vec![],
            },
        };
        if journal.generation != self.book.generation
            || journal.nonce != r.nonce
            || journal.started != r.started
            || journal.entries.len() > 16
            || journal
                .entries
                .iter()
                .any(|e| e.size.is_some_and(|(rows, cols)| !dimensions(rows, cols)))
        {
            return Err(Fault::Denied);
        }
        let code = self
            .book
            .profile(r.profile)
            .map_err(|_| Fault::Denied)?
            .egress
            == network::Egress::CodeV1;
        if code
            && let Some(Payload::Input(text)) = &payload
            && api::credential_like(text)
        {
            return Err(Fault::Invalid);
        }
        let fresh = code && r.phase == Phase::Running && journal.entries.is_empty();
        let mut grant = None;
        let session = match op {
            Op::List if payload.is_none() && fresh => {
                return Ok(Page::Code {
                    workspace: r.name,
                    review: None,
                });
            }
            Op::ReviewCode { .. } | Op::StartCode { .. }
                if !fresh || payload.is_some() || r.template != Template::Assistant =>
            {
                return Err(Fault::Denied);
            }
            Op::ReviewCode { language } => {
                self.gateway_resource(id, r.profile)
                    .map_err(|_| Fault::Denied)?;
                return self.code.review(&self.book, r, language);
            }
            Op::StartCode { session } => {
                self.gateway_resource(id, r.profile)
                    .map_err(|_| Fault::Denied)?;
                grant = Some(self.code.approve(&self.book, r, session)?);
                session
            }
            Op::Start { .. } if code => return Err(Fault::Denied),
            Op::List if payload.is_none() => {
                return Ok(Page::List(
                    r.phase == Phase::Running,
                    journal
                        .entries
                        .iter()
                        .rev()
                        .map(|e| (e.session, e.pty, e.result.map(|s| s.state)))
                        .collect(),
                ));
            }
            Op::List => return Err(Fault::Invalid),
            Op::Start { session }
            | Op::Read { session, .. }
            | Op::Input { session, .. }
            | Op::Cancel { session, .. }
            | Op::Resize { session, .. } => session,
        };
        let pty = code || matches!(&payload, Some(Payload::Start(spec)) if spec.pty);
        let data = if grant.is_some() {
            Vec::new()
        } else {
            packet(op, payload)?
        };
        let op = if grant.is_some() {
            Op::Start { session }
        } else {
            op
        };
        let index = journal.entries.iter().position(|e| e.session == session);
        let starting = matches!(op, Op::Start { .. });
        if session == 0 || starting && index.is_some() {
            return Err(Fault::Conflict);
        }
        if !starting && index.is_none() {
            return Err(Fault::Missing);
        }
        if r.phase != Phase::Running {
            if let (Op::Read { .. }, Some(i)) = (op, index) {
                return Ok(Page::Archive {
                    record: journal.entries[i].clone(),
                });
            }
            return Err(Fault::Denied);
        }
        self.check().map_err(|_| Fault::Unavailable)?;
        let observed = self.engine.observe(r).map_err(|_| Fault::Unavailable)?;
        if !matches!(observed, Observed::Running(started) if Some(&started) == r.started.as_ref())
            || !self.engine.volume(r).map_err(|_| Fault::Unavailable)?
        {
            return Err(Fault::Denied);
        }
        let worker = if code && starting {
            self.engine.code_worker(r)
        } else {
            self.engine.session_worker(r)
        }
        .map_err(|_| Fault::Denied)?;
        let save = |j: &Journal| {
            self.store
                .write_json(&name, j, BUDGET)
                .map_err(|_| Fault::Unavailable)
        };
        let i = if let Some(i) = index {
            i
        } else {
            if journal.entries.len() >= 16 {
                return Err(Fault::Busy);
            }
            journal.entries.push(Record {
                session,
                pty,
                size: code.then_some((24, 80)),
                requested: now(),
                result: None,
                totals: [0; 2],
                truncated: [0; 2],
            });
            save(&journal)?;
            journal.entries.len() - 1
        };
        let response = if let Some((key, language)) = grant {
            self.code.launch(worker, session, key, language)
        } else {
            exchange(worker, &data)
        };
        let frame = match response {
            Err(Fault::Busy) if starting && !code => {
                journal.entries.pop();
                save(&journal)?;
                return Err(Fault::Busy);
            }
            other => other?,
        };
        let record = &mut journal.entries[i];
        let pty = record.pty;
        frame.validate(op, pty)?;
        let size = match op {
            Op::Resize { rows, cols, .. } if code => Some((rows, cols)),
            _ => record.size,
        };
        if record.result != Some(frame.result) || record.size != size {
            record.size = size;
            record.result = Some(frame.result);
            record.totals = [frame.out.total, frame.err.total];
            record.truncated = record.totals.map(|n| n.saturating_sub(RING));
            save(&journal)?;
        }
        Ok(Page::Session {
            session,
            size,
            pty,
            frame,
        })
    }
}
