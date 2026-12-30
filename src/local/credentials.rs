//! The view can name a role and a workspace, never a path, account or a value.
use super::*;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::Memory;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Purpose {
    Api,
    Code,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", deny_unknown_fields)]
pub(super) enum SecretRef {
    #[serde(rename = "keychain-v1")]
    Keychain {
        workspace: Workspace,
        purpose: Purpose,
    },
}

impl SecretRef {
    pub(super) fn new(workspace: Workspace, purpose: Purpose) -> Self {
        Self::Keychain { workspace, purpose }
    }

    pub(super) fn workspace(self) -> Workspace {
        let Self::Keychain { workspace, .. } = self;
        workspace
    }

    pub(super) fn purpose(self) -> Purpose {
        let Self::Keychain { purpose, .. } = self;
        purpose
    }

    fn account(self, generation: u64) -> String {
        let workspace = match self.workspace() {
            Workspace::Studio => "studio",
            Workspace::Scratch => "scratch",
        };
        let purpose = match self.purpose() {
            Purpose::Api => "api",
            Purpose::Code => "code",
        };
        format!("{generation:016x}.{workspace}.{purpose}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Status {
    Missing,
    Invalid,
    Ready([u8; 4]),
}

fn describe(value: Option<&[u8]>) -> Status {
    let Some(key) = value else {
        return Status::Missing;
    };
    if !(16..=512).contains(&key.len())
        || !key
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(b))
        || key.starts_with(b"sk-ant-oat")
    {
        return Status::Invalid;
    }
    let hash = Sha256::digest(key);
    Status::Ready([hash[0], hash[1], hash[2], hash[3]])
}

pub(super) mod platform;
pub(super) mod proxy;
pub(super) type Key = Zeroizing<Vec<u8>>;

pub(super) fn api_key(workspace: Workspace, generation: u64) -> ResultOf<Key> {
    client_key(workspace, generation, Purpose::Api)
}

pub(super) fn client_key(workspace: Workspace, generation: u64, purpose: Purpose) -> ResultOf<Key> {
    let slot = SecretRef::new(workspace, purpose);
    let key = platform::system()?
        .read(&slot.account(generation))?
        .ok_or(Fault::Missing)?;
    if matches!(describe(Some(&key)), Status::Ready(_)) {
        Ok(key)
    } else {
        Err(Fault::Invalid)
    }
}
type ResultOf<T> = Result<T, Fault>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum Fault {
    Locked,
    Missing,
    Invalid,
    Stale,
    Cancelled,
    Unavailable,
    Denied,
}

pub(super) trait Vault {
    fn read(&self, account: &str) -> ResultOf<Option<Key>>;
    fn put(&self, account: &str, value: &[u8], replace: bool) -> ResultOf<()>;
    fn delete(&self, account: &str) -> ResultOf<()>;
}

use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Change {
    Add,
    Replace,
    Revoke,
    Check { id: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Op {
    Show,
    Review { change: Change },
    Confirm { token: u64 },
}

#[derive(Serialize, Deserialize)]
pub(super) struct Impact {
    pub id: u64,
    pub profile: u8,
    pub eligible: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Page {
    pub slot: SecretRef,
    pub status: Status,
    pub affected: Vec<Impact>,
    pub confirm: Option<(u64, Change)>,
    pub completed: Option<Change>,
}

// The full comparison digest stays in controller memory only. The view gets a short fingerprint.
pub(super) struct Permit {
    slot: SecretRef,
    change: Change,
    token: u64,
    seq: u64,
    issued: Instant,
    digest: Option<[u8; 32]>,
}

fn digest(value: Option<&Key>) -> Option<[u8; 32]> {
    value.map(|k| Sha256::digest(&**k).into())
}

impl<E: Engine> Runtime<E> {
    fn eligible(&self, slot: SecretRef, r: &Resource) -> bool {
        slot.workspace() == r.name
            && r.phase == Phase::Running
            // Desktop programs can run outside the command journal and
            // outlive their viewer. Never deliver credentials to that UID.
            && r.template != Template::Desktop
            // Never deliver a secret to a shared UID after admitting arbitrary code.
            && matches!(
                self.store.read_bounded(&execution::filename(r.id), 1),
                Ok(None)
            )
            && (slot.purpose() == Purpose::Api || r.template == Template::Assistant)
            && self
                .book
                .profile(r.profile)
                .is_ok_and(|p| p.egress == network::Egress::Offline)
    }

    fn credential_target(&self, slot: SecretRef, id: u64) -> ResultOf<&Resource> {
        let r = self.book.get(id).map_err(|_| Fault::Denied)?;
        if !self.eligible(slot, r)
            || r.container.is_none()
            || !self.engine.volume(r).map_err(|_| Fault::Unavailable)?
            || !matches!(self.engine.observe(r),Ok(Observed::Running(started)) if Some(&started)==r.started.as_ref())
        {
            return Err(Fault::Denied);
        }
        Ok(r)
    }

    pub(super) fn credential(
        &mut self,
        vault: &dyn Vault,
        slot: SecretRef,
        op: Op,
        prompt: impl FnOnce(SecretRef, Change) -> ResultOf<Option<Key>>,
        cancel: &mut impl FnMut() -> bool,
    ) -> ResultOf<Page> {
        let prior = self.credential_review.take();
        self.review = None;
        self.confirmation = None;
        self.check().map_err(|_| Fault::Unavailable)?;
        let (status, confirm, completed) = match op {
            Op::Confirm { token } => {
                let permit = prior
                    .filter(|p| {
                        p.token == token
                            && p.slot == slot
                            && p.seq == self.book.seq
                            && p.issued.elapsed() < Duration::from_secs(30)
                    })
                    .ok_or(Fault::Stale)?;
                if cancel() {
                    return Err(Fault::Cancelled);
                }
                let entered = prompt(slot, permit.change)?;
                let status = self.commit_credential(vault, &permit, entered, cancel)?;
                (status, None, Some(permit.change))
            }
            Op::Show | Op::Review { .. } => {
                if let Op::Review {
                    change: Change::Check { id },
                } = op
                {
                    self.credential_target(slot, id)?;
                }
                let value = vault.read(&slot.account(self.book.generation))?;
                let status = describe(value.as_ref().map(|key| key.as_slice()));
                let mut confirm = None;
                if let Op::Review { change } = op {
                    match (change, status) {
                        (Change::Add, Status::Missing) => {}
                        (Change::Add, _) => return Err(Fault::Stale),
                        (_, Status::Missing) => return Err(Fault::Missing),
                        (Change::Check { .. }, Status::Invalid) => return Err(Fault::Invalid),
                        _ => {}
                    }
                    let token = random().map_err(|_| Fault::Unavailable)?;
                    self.credential_review = Some(Permit {
                        slot,
                        change,
                        token,
                        seq: self.book.seq,
                        issued: Instant::now(),
                        digest: digest(value.as_ref()),
                    });
                    confirm = Some((token, change));
                }
                (status, confirm, None)
            }
        };
        let affected = self
            .book
            .items
            .iter()
            .filter(|r| {
                r.name == slot.workspace()
                    && r.active()
                    && (slot.purpose() == Purpose::Api || r.template == Template::Assistant)
            })
            .map(|r| Impact {
                id: r.id,
                profile: r.profile,
                eligible: self.eligible(slot, r),
            })
            .collect();
        Ok(Page {
            slot,
            status,
            affected,
            confirm,
            completed,
        })
    }
    fn commit_credential(
        &self,
        vault: &dyn Vault,
        permit: &Permit,
        entered: Option<Key>,
        cancel: &mut impl FnMut() -> bool,
    ) -> ResultOf<Status> {
        let slot = permit.slot;
        let account = slot.account(self.book.generation);
        let mut check_time = || {
            if cancel() {
                return Err(Fault::Cancelled);
            }
            if permit.issued.elapsed() >= Duration::from_secs(120) {
                return Err(Fault::Stale);
            }
            Ok(())
        };
        check_time()?;
        self.check().map_err(|_| Fault::Unavailable)?;
        if let Change::Check { id } = permit.change {
            self.credential_target(slot, id)?;
        }
        let previous = vault.read(&account)?;
        if digest(previous.as_ref()) != permit.digest {
            return Err(Fault::Stale);
        }
        // The system can prompt for keychain access. Recheck the grant after it returns.
        check_time()?;
        match permit.change {
            Change::Add | Change::Replace => {
                let key = entered.ok_or(Fault::Cancelled)?;
                let status = describe(Some(&key));
                if !matches!(status, Status::Ready(_)) {
                    return Err(Fault::Invalid);
                }
                // Commit the namespace even before the first sandbox exists.
                if self.book.seq == 0 {
                    self.store
                        .write_json(FILE, &self.book, LIMIT)
                        .map_err(|_| Fault::Unavailable)?;
                }
                vault.put(&account, &key, permit.change == Change::Replace)?;
                Ok(status)
            }
            Change::Revoke => {
                vault.delete(&account)?;
                Ok(Status::Missing)
            }
            Change::Check { id } => {
                let key = previous.ok_or(Fault::Missing)?;
                let resource = self.credential_target(slot, id)?;
                let mut command = self
                    .engine
                    .credential_worker(resource)
                    .map_err(|_| Fault::Unavailable)?;
                check_time()?;
                deliver(&mut command, &key, cancel)?;
                Ok(describe(Some(&key)))
            }
        }
    }
}

fn deliver(cmd: &mut Command, key: &[u8], cancel: &mut impl FnMut() -> bool) -> ResultOf<()> {
    if !matches!(describe(Some(key)), Status::Ready(_)) {
        return Err(Fault::Invalid);
    }
    if cancel() {
        return Err(Fault::Cancelled);
    }
    // No untrusted output reaches the parent, even across split or binary writes.
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Fault::Unavailable)?;
    // A bounded frame fits in a fresh pipe. Partial input must never become a valid key.
    let mut pipe = child.stdin.take().expect("piped input");
    let sent = pipe
        .write_all(&(key.len() as u16).to_be_bytes())
        .and_then(|_| pipe.write_all(key));
    drop(pipe);
    network::wait_worker(&mut child, 8, cancel).map_err(|err| match err {
        network::Problem::Cancelled => Fault::Cancelled,
        _ => Fault::Unavailable,
    })?;
    sent.map_err(|_| Fault::Unavailable)
}
