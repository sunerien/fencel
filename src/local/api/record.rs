//! Private response cache. One writer per reserved slot and no prompt or key.
use super::*;
use std::fs::TryLockError;

pub(super) const SLOTS: u8 = 8;
const MAX: u64 = 200 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Meta {
    generation: u64,
    id: u64,
    nonce: u64,
    profile: u8,
    session: u64,
    created: u64,
    model: String,
    tokens: u16,
    seconds: u16,
    version: String,
    target: String,
}

impl Meta {
    pub fn new(book: &Book, r: &Resource, permit: &Permit) -> Self {
        Self {
            generation: book.generation,
            id: r.id,
            nonce: r.nonce,
            profile: r.profile,
            session: permit.token,
            created: now(),
            model: permit.draft.model.clone(),
            tokens: permit.draft.tokens,
            seconds: permit.draft.seconds,
            version: "2023-06-01".into(),
            target: "https://api.anthropic.com/v1/messages".into(),
        }
    }
    pub fn reserve(&self, file: &mut File) -> Result<(), Fault> {
        file.try_lock().map_err(|_| Fault::Busy)?;
        let meta = serde_json::to_vec(self).map_err(|_| Fault::Invalid)?;
        file.write_all(b"0\n")
            .and_then(|_| file.write_all(&meta))
            .and_then(|_| file.write_all(b"\n"))
            .and_then(|_| file.sync_all())
            .map_err(|_| Fault::Unavailable)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    request: Option<String>,
    http: Option<u16>,
    text: Option<String>,
    state: Option<State>,
    input: Option<u32>,
    output: Option<u32>,
    cache_creation_input: Option<u32>,
    cache_read_input: Option<u32>,
}

pub(super) struct Record {
    file: Option<File>,
    pub reply: Reply,
}

impl Record {
    pub fn initial(meta: Meta) -> Self {
        Self {
            file: None,
            reply: Reply {
                session: meta.session,
                model: meta.model,
                state: State::Streaming,
                cancelling: false,
                request: String::new(),
                input: None,
                output: None,
                cache_creation_input: None,
                cache_read_input: None,
                http: None,
                text: String::new(),
                offset: 0,
                size: 0,
            },
        }
    }
    fn read(mut file: File, generation: u64, r: &Resource) -> Result<Self, Fault> {
        let active = match file.try_lock() {
            Ok(()) => {
                file.unlock().map_err(|_| Fault::Unavailable)?;
                false
            }
            Err(TryLockError::WouldBlock) => true,
            Err(_) => return Err(Fault::Unavailable),
        };
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Fault::Unavailable)?;
        if bytes.len() as u64 > MAX {
            return Err(Fault::Invalid);
        }
        // A poll or a killed worker can split the last UTF-8 code point.
        let end = bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .ok_or(Fault::Invalid)?;
        let mut rows = bytes[..end].split(|b| *b == b'\n');
        let flag = rows.next().ok_or(Fault::Invalid)?;
        let meta: Meta = serde_json::from_slice(rows.next().ok_or(Fault::Invalid)?)
            .map_err(|_| Fault::Invalid)?;
        if meta.id != r.id
            || meta.nonce != r.nonce
            || meta.generation != generation
            || meta.profile != r.profile
            || meta.model.len() > 96
        {
            return Err(Fault::Denied);
        }
        let mut record = Self::initial(meta);
        let reply = &mut record.reply;
        for row in rows {
            let event: Event = serde_json::from_slice(row).map_err(|_| Fault::Invalid)?;
            if let Some(text) = event.text {
                reply.text.extend(text.chars().filter(|&c| safe(c)));
                if reply.text.len() > 32768 {
                    return Err(Fault::Invalid);
                }
            }
            if let Some(id) = event.request {
                if id.len() > 104 || (!id.is_empty() && !identifier(&id)) {
                    return Err(Fault::Invalid);
                }
                reply.request = id;
            }
            reply.input = event.input.or(reply.input);
            reply.output = event.output.or(reply.output);
            reply.cache_creation_input = event.cache_creation_input.or(reply.cache_creation_input);
            reply.cache_read_input = event.cache_read_input.or(reply.cache_read_input);
            reply.http = event.http.or(reply.http);
            if let Some(state) = event.state {
                reply.state = state
            }
        }
        if !active && reply.state == State::Streaming {
            reply.state = match flag {
                b"1" => State::Cancelled,
                b"2" => State::Timeout,
                _ => State::Disconnected,
            };
        }
        reply.cancelling = active && flag == b"1" && reply.state == State::Streaming;
        reply.size = reply.text.len() as u32;
        record.file = Some(file);
        Ok(record)
    }

    pub fn page(&self, offset: u32) -> Result<Page, Fault> {
        let mut reply = self.reply.clone();
        let text = reply.text.get(offset as usize..).ok_or(Fault::Invalid)?;
        reply.offset = offset;
        reply.text = text[..text.floor_char_boundary(text.len().min(480))].into();
        Ok(Page::Reply(reply))
    }
    pub fn cancel(&self) -> Result<(), Fault> {
        if self.reply.state == State::Streaming {
            self.file
                .as_ref()
                .ok_or(Fault::Unavailable)?
                .write_all_at(b"1", 0)
                .map_err(|_| Fault::Unavailable)?;
        }
        Ok(())
    }
}

pub(super) fn list(store: &Store, generation: u64, r: &Resource) -> Result<Vec<Record>, Fault> {
    let mut entries = vec![];
    for slot in 0..SLOTS {
        match store.response_file(r.id, slot, false) {
            Ok(file) => entries.push(Record::read(file, generation, r)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return Err(Fault::Denied),
        }
    }
    Ok(entries)
}
