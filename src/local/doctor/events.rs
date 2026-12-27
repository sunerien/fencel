//! Closed event vocabulary. Never accept message text, command data, paths or raw errors.
use super::*;
use std::time::Instant;

const FILE: &str = "events-v1.json";
const WEEK: u64 = 7 * 86_400_000;
const RECORDS: usize = 64;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(in crate::local) enum Kind {
    Create,
    Stop,
    Purge,
    Refresh,
    Cleanup,
    Host,
    Disconnect,
    Transfer,
    Credential,
    Revoke,
    Network,
    Execute,
    Terminal,
    Cancel,
    Messages,
    Response,
    Save,
    Review,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(in crate::local) enum Error {
    Runtime(Code),
    Ssh(remote::Fault),
    Network(network::Problem),
    Credentials(credentials::Fault),
    PolicyDenied,
    Authentication,
    Model,
    Api(api::Fault),
    Response(api::State),
    Execution(execution::Fault),
    Process(execution::State),
    Transfer(transfer::Failure),
    Partial,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::local) struct Entry {
    pub timestamp: u64,
    pub event: Kind,
    pub context_id: u64,
    pub sandbox_id: Option<u64>,
    pub session_id: Option<u64>,
    pub request_id: u64,
    pub revision: Option<u8>,
    pub outcome: Status,
    pub error_code: Option<Error>,
    pub duration: u64,
}

pub(in crate::local) fn read(store: &Store) -> Result<Vec<Entry>, Code> {
    let Some(raw) = store.read_bounded(FILE, LIMIT).map_err(|err| {
        if err.kind() == std::io::ErrorKind::InvalidData {
            Code::InvalidInput
        } else {
            Code::InvalidState
        }
    })?
    else {
        return Ok(vec![]);
    };
    let mut entries: Vec<Entry> = serde_json::from_slice(&raw).map_err(|_| Code::InvalidState)?;
    if entries.len() > RECORDS
        || serde_json::to_vec(&entries).map_err(|_| Code::InvalidState)? != raw
    {
        return Err(Code::InvalidState);
    }
    let at = now();
    entries.retain(|e| at.saturating_sub(e.timestamp) <= WEEK && e.timestamp <= at);
    Ok(entries)
}

pub(in crate::local) struct Trace {
    pub context: u64,
    pub request: u64,
    pub started: Instant,
}
impl Trace {
    pub fn new(context: u64, request: u64) -> Self {
        Self {
            context,
            request,
            started: Instant::now(),
        }
    }
    pub fn finish(
        &self,
        store: &Store,
        event: Kind,
        id: Option<u64>,
        session: Option<u64>,
        revision: Option<u8>,
        error: Option<Error>,
    ) {
        let entry = Entry {
            timestamp: now(),
            event,
            context_id: self.context,
            sandbox_id: id,
            session_id: session,
            request_id: self.request,
            revision,
            outcome: if error.is_some() {
                Status::Fail
            } else {
                Status::Pass
            },
            error_code: error,
            duration: self.started.elapsed().as_millis() as u64,
        };
        // Failure to record a diagnostic must never turn an accepted request into a retry.
        if append(store, entry).is_err() {
            eprintln!("Diagnostic history unavailable")
        }
    }
}
fn append(store: &Store, entry: Entry) -> Result<(), Code> {
    // Only rotate an oversized file. A malformed in-budget history blocks export.
    let mut entries = match read(store) {
        Err(Code::InvalidInput) => Vec::new(),
        result => result?,
    };
    if matches!(entry.event, Kind::Terminal | Kind::Response)
        && entries
            .iter()
            .rev()
            .find(|e| {
                e.context_id == entry.context_id
                    && e.event == entry.event
                    && e.session_id == entry.session_id
                    && e.sandbox_id == entry.sandbox_id
            })
            .is_some_and(|e| e.error_code == entry.error_code)
    {
        return Ok(());
    }
    if entries.len() == RECORDS {
        entries.remove(0);
    }
    entries.push(entry);
    store.write_json(FILE, &entries, LIMIT)
}

pub(in crate::local) fn api_event(
    op: api::Op,
    result: &Result<api::Page, api::Fault>,
) -> Option<(Kind, Option<u64>, Option<Error>)> {
    use api::{Op, State};
    let (kind, mut session) = match op {
        Op::Open => return None,
        Op::Review => (Kind::Review, None),
        Op::Send { .. } => (Kind::Messages, None),
        Op::Read { session, .. } => (Kind::Response, Some(session)),
        Op::Save { session } => (Kind::Save, Some(session)),
        Op::Cancel { session } => (Kind::Cancel, Some(session)),
    };
    let error = match result {
        Err(api::Fault::Key) => Some(Error::Authentication),
        Err(api::Fault::Denied) => Some(Error::PolicyDenied),
        Err(e) => Some(Error::Api(*e)),
        Ok(api::Page::Reply(reply)) => {
            session = Some(reply.session);
            match reply.state {
                State::Streaming if kind == Kind::Response => return None,
                State::Streaming | State::Complete | State::Cancelled => None,
                State::Authentication => Some(Error::Authentication),
                State::Model => Some(Error::Model),
                s => Some(Error::Response(s)),
            }
        }
        _ => None,
    };
    Some((kind, session, error))
}
pub(in crate::local) fn execution_event(
    op: execution::Op,
    result: &Result<execution::Page, execution::Fault>,
) -> Option<(Kind, Option<u64>, Option<Error>)> {
    use execution::{Op, State};
    let (kind, session) = match op {
        Op::List | Op::ReviewCode { .. } => return None,
        Op::StartCode { session } | Op::Start { session } => (Kind::Execute, session),
        Op::Read { session, .. } | Op::Input { session, .. } | Op::Resize { session, .. } => {
            (Kind::Terminal, session)
        }
        Op::Cancel { session, .. } => (Kind::Cancel, session),
    };
    let outcome = match result {
        Ok(execution::Page::Session { frame, .. }) => Some(frame.result),
        Ok(execution::Page::Archive { record }) => record.result,
        _ => None,
    };
    let error = match (result, outcome) {
        (Err(execution::Fault::Key), _) => Some(Error::Authentication),
        (Err(execution::Fault::Denied), _) => Some(Error::PolicyDenied),
        (Err(e), _) => Some(Error::Execution(*e)),
        (_, Some(o)) => match o.state {
            State::Running if kind == Kind::Terminal => return None,
            State::Running | State::Cancelled => None,
            State::Exited if o.code == Some(0) => None,
            s => Some(Error::Process(s)),
        },
        _ => None,
    };
    Some((kind, Some(session), error))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotation_tamper_and_age() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state")).unwrap();
        for n in 0..68 {
            Trace::new(9, n).finish(
                &store,
                Kind::Disconnect,
                None,
                None,
                None,
                Some(Error::Ssh(remote::Fault::Stale)),
            )
        }
        let mut entries = read(&store).unwrap();
        assert_eq!(entries.len(), 64);
        assert_eq!(entries[0].request_id, 4);
        entries[0].timestamp = 1;
        store.write_json(FILE, &entries, LIMIT).unwrap();
        assert_eq!(read(&store).unwrap().len(), 63);
        let mut bad = serde_json::to_value(entries).unwrap();
        bad[0]["nested"] = serde_json::json!({"error":"CANARY"});
        store.write_json(FILE, &bad, LIMIT).unwrap();
        assert!(read(&store).is_err());
        std::fs::write(
            dir.path().join("state").join(FILE),
            vec![b'x'; LIMIT as usize + 1],
        )
        .unwrap();
        assert!(read(&store).is_err());
        Trace::new(0, 69).finish(&store, Kind::Stop, Some(21), None, None, None);
        assert_eq!(read(&store).unwrap().len(), 1);
    }
}
