//! Opt-in local lifecycle. The controller owns the engine and durable state.
#[cfg(feature = "local-runtime")]
mod api;
#[cfg(feature = "local-runtime")]
mod credentials;
#[cfg(feature = "local-runtime")]
pub(crate) mod desktop;
#[cfg(feature = "local-runtime")]
pub(crate) mod doctor;
#[cfg(feature = "local-runtime")]
mod execution;
#[cfg(feature = "local-runtime")]
pub(crate) mod inspection;
#[cfg(feature = "local-runtime")]
mod remote;
#[cfg(feature = "local-runtime")]
mod resources;
#[cfg(feature = "local-runtime")]
mod transfer;
#[cfg(feature = "local-runtime")]
mod wizard;
use crate::{
    domain::{Code, NetworkProfile, Template, Workspace},
    store::Store,
};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

mod docker;
mod network;
#[cfg(feature = "local-runtime")]
pub(crate) mod ui;
use docker::Docker;
#[cfg(test)]
mod tests;

const FILE: &str = "lifecycle.json";
const LIMIT: u64 = 64 * 1024;
const VERSION: u32 = 1;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn random() -> Result<u64, Code> {
    getrandom::u64()
        .map_err(|_| Code::Unavailable)
        .and_then(|v| {
            if v == 0 {
                Err(Code::Unavailable)
            } else {
                Ok(v)
            }
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
enum Action {
    #[cfg(feature = "local-runtime")]
    Desktop {
        id: u64,
    },
    #[cfg(feature = "local-runtime")]
    Wizard {
        op: wizard::Op,
    },
    #[cfg(feature = "local-runtime")]
    Doctor {
        op: doctor::Op,
    },
    #[cfg(feature = "local-runtime")]
    Resources {
        op: resources::Op,
    },
    #[cfg(feature = "local-runtime")]
    Host {
        op: remote::Op,
    },
    #[cfg(feature = "local-runtime")]
    Api {
        id: u64,
        op: api::Op,
    },
    #[cfg(feature = "local-runtime")]
    Execution {
        id: u64,
        op: execution::Op,
    },
    #[cfg(feature = "local-runtime")]
    Credential {
        slot: credentials::SecretRef,
        op: credentials::Op,
    },
    #[cfg(feature = "local-runtime")]
    Files {
        op: transfer::Files,
    },
    #[cfg(feature = "local-runtime")]
    Network {
        op: network::NetOp,
    },
    Refresh,
    Create {
        #[serde(default)]
        profile: u8,
        id: u64,
        name: Workspace,
        template: Template,
    },
    Stop {
        id: u64,
    },
    Remove {
        id: u64,
    },
    Preview {
        id: u64,
    },
    Purge {
        id: u64,
        confirm: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Creating,
    Allocated,
    Starting,
    Running,
    Stopping,
    Stopped,
    Deleting,
    Retained,
    Purging,
    Purged,
    Failed,
    Oom,
    Missing,
    Restarted,
    CleanupRequired,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resource {
    id: u64,
    name: Workspace,
    nonce: u64,
    image: String,
    network: NetworkProfile,
    #[serde(default)]
    profile: u8,
    template: Template,
    created: u64,
    phase: Phase,
    container: Option<String>,
    started: Option<String>,
    operation: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    seq: u64,
    operation: u64,
    id: u64,
    at: u64,
    phase: Phase,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    version: u32,
    owner: u32,
    context: String,
    generation: u64,
    seq: u64,
    items: Vec<Resource>,
    #[serde(default)]
    profiles: Vec<network::Profile>,
    events: Vec<Event>,
}

impl Book {
    fn check_slot(&self, name: Workspace, template: Template, profile: u8) -> Result<(), Code> {
        if self
            .profile(profile)
            .map_err(|_| Code::InvalidConfig)?
            .egress
            == network::Egress::CodeV1
            && template != Template::Assistant
        {
            return Err(Code::InvalidConfig);
        }
        if self.items.len() >= 64
            || self
                .items
                .iter()
                .filter(|r| r.phase != Phase::Purged)
                .count()
                >= 12
            || self.items.iter().any(|r| r.name == name && r.active())
        {
            return Err(Code::Conflict);
        }
        Ok(())
    }

    fn get(&self, id: u64) -> Result<&Resource, Code> {
        self.items.iter().find(|r| r.id == id).ok_or(Code::Conflict)
    }
    fn current(&mut self, id: u64) -> Result<&mut Resource, Code> {
        self.items
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or(Code::Conflict)
    }
    fn validate(&self, owner: u32) -> Result<(), Code> {
        if self.version != VERSION {
            return Err(Code::Incompatible);
        }
        if self.owner != owner {
            return Err(Code::Denied);
        }
        if self.generation == 0
            || self.profiles.len() > network::MAX_PROFILES
            || self
                .profiles
                .iter()
                .any(|p| p.check(network::Site::Mac).is_err())
            || self.items.len() > 64
            || self.events.len() > 12
            || self.events.last().map_or(0, |e| e.seq) != self.seq
            || self
                .events
                .windows(2)
                .any(|w| w[0].seq.checked_add(1) != Some(w[1].seq))
        {
            return Err(Code::InvalidState);
        }
        for (i, r) in self.items.iter().enumerate() {
            if r.id == 0
                || usize::from(r.profile) > self.profiles.len()
                || r.nonce == 0
                || !r.recognized_image()
                || (self
                    .profile(r.profile)
                    .is_ok_and(|p| p.egress == network::Egress::CodeV1)
                    && (r.template != Template::Assistant
                        || r.image != Template::Assistant.config()))
                || r.created == 0
                || r.operation == 0
                || r.operation > self.seq
                || r.container
                    .as_ref()
                    .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
                || self.items[..i]
                    .iter()
                    .any(|old| old.id == r.id || (old.name == r.name && old.active() && r.active()))
            {
                return Err(Code::InvalidState);
            }
        }
        Ok(())
    }
}

// Retain recovery and export for pre-Bash workspaces, including tombstones.
const LEGACY_ASSISTANT: &str =
    "sha256:1ea2435683d7fe8275193744155b68f278efa41cf523191f60b76220672deac2";
impl Resource {
    fn recognized_image(&self) -> bool {
        self.image == self.template.config()
            || self.template == Template::Assistant && self.image == LEGACY_ASSISTANT
    }
    fn exit_phase(&self, oom: bool, success: bool) -> Phase {
        if self.container.is_none() {
            // Found by exact owner label, never registered as an admitted task.
            Phase::CleanupRequired
        } else if oom {
            Phase::Oom
        } else if success {
            Phase::Stopped
        } else {
            Phase::Failed
        }
    }

    fn active(&self) -> bool {
        match self.phase {
            Phase::Retained | Phase::Purging | Phase::Purged => false,
            // A delayed allocation discovered by label can require cleanup
            // after the display name has already been reused.
            Phase::CleanupRequired | Phase::Deleting | Phase::Missing | Phase::Failed => {
                self.container.is_some() || self.started.is_some()
            }
            _ => true,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Observed {
    Absent,
    Created,
    Unhealthy,
    Running(String),
    Exited { oom: bool, success: bool },
}

/// Every lookup verifies the full owner tuple before returning a resource.
/// Unavailable targets and foreign resources are never reported as absent.
trait Engine {
    #[cfg(feature = "local-runtime")]
    fn endpoint_epoch(&self) -> Result<String, Code>;
    #[cfg(feature = "local-runtime")]
    fn docker_engine(&self) -> Option<&Docker> {
        None
    }
    #[cfg(feature = "local-runtime")]
    fn measure(&self, _: &Resource) -> Result<resources::Sample, Code> {
        Err(Code::Unavailable)
    }
    #[cfg(feature = "local-runtime")]
    fn evidence(&self, r: &Resource) -> Result<resources::Stamp, Code>;
    #[cfg(feature = "local-runtime")]
    fn remove_matching(
        &mut self,
        r: &Resource,
        expected: &resources::Stamp,
        expires: std::time::Instant,
    ) -> Result<(), Code> {
        if self.evidence(r)? != *expected || std::time::Instant::now() >= expires {
            return Err(Code::Conflict);
        }
        if expected.container.is_some() {
            self.remove(r)?
        }
        Ok(())
    }
    #[cfg(feature = "local-runtime")]
    fn api_lifetime(&self, r: &Resource) -> Result<Option<std::process::Command>, Code> {
        let mut command = self.api_document(r)?;
        command.arg("lifetime");
        Ok(Some(command))
    }
    #[cfg(feature = "local-runtime")]
    fn api_document(&self, _: &Resource) -> Result<std::process::Command, Code> {
        Err(Code::Denied)
    }
    #[cfg(feature = "local-runtime")]
    fn code_worker(&self, _: &Resource) -> Result<std::process::Command, Code> {
        Err(Code::Denied)
    }
    #[cfg(feature = "local-runtime")]
    fn session_worker(&self, _: &Resource) -> Result<std::process::Command, Code> {
        Err(Code::Denied)
    }
    #[cfg(feature = "local-runtime")]
    fn credential_worker(&self, _: &Resource) -> Result<std::process::Command, Code> {
        Err(Code::Denied)
    }
    #[cfg(feature = "local-runtime")]
    fn verify_isolation(&self, r: &Resource) -> Result<(), Code>;
    #[cfg(feature = "local-runtime")]
    fn verify_gateway(&self, r: &Resource) -> Result<(), Code> {
        network::verify_gateway(self.gateway(r)?.arg("verify")).map_err(|_| Code::Unavailable)
    }
    #[cfg(feature = "local-runtime")]
    fn gateway(&self, _: &Resource) -> Result<std::process::Command, Code> {
        Err(Code::Denied)
    }
    #[cfg(feature = "local-runtime")]
    fn transfer(&self, _: &Resource, _: bool, _: &str) -> Result<std::process::Command, Code> {
        Err(Code::Denied)
    }
    fn remote(&self) -> bool {
        false
    }
    fn context(&self) -> Result<String, Code> {
        self.context_with(&mut || false)
    }
    fn context_with(&self, cancel: &mut dyn FnMut() -> bool) -> Result<String, Code>;
    fn volume(&self, r: &Resource) -> Result<bool, Code>;
    fn allocate(&mut self, r: &Resource) -> Result<(), Code>;
    fn create(&mut self, r: &Resource) -> Result<String, Code>;
    fn observe(&self, r: &Resource) -> Result<Observed, Code>;
    fn start(&mut self, r: &Resource) -> Result<(), Code>;
    fn stop(&mut self, r: &Resource) -> Result<(), Code>;
    fn remove(&mut self, r: &Resource) -> Result<(), Code>;
    fn purge(&mut self, r: &Resource) -> Result<(), Code>;
}

type Publisher = Box<dyn Fn(&Book)>;

struct Runtime<E> {
    #[cfg(feature = "local-runtime")]
    display: desktop::Service,
    #[cfg(feature = "local-runtime")]
    hosts: remote::Manager,
    #[cfg(feature = "local-runtime")]
    cleanup: Option<resources::Plan>,
    #[cfg(feature = "local-runtime")]
    wizard: Option<wizard::Plan>,
    store: Store,
    book: Book,
    #[cfg(feature = "local-runtime")]
    initial_epoch: String,
    engine: E,
    confirmation: Option<(u64, u64, u64)>,
    publish: Option<Publisher>,
    #[cfg(feature = "local-runtime")]
    review: Option<transfer::Review>,
    #[cfg(feature = "local-runtime")]
    credential_review: Option<credentials::Permit>,
    #[cfg(feature = "local-runtime")]
    gateway_preview: Option<(u64, u8, u64, std::time::Instant)>,
    #[cfg(feature = "local-runtime")]
    api_service: api::Service,
    #[cfg(feature = "local-runtime")]
    code: execution::Service,
    #[cfg(feature = "local-runtime")]
    doctor: doctor::Service,
    stalled: bool,
}

impl<E: Engine> Runtime<E> {
    fn open(path: &Path, engine: E) -> Result<Self, Code> {
        Self::open_with(path, engine, &mut || false)
    }
    fn open_with(path: &Path, engine: E, cancel: &mut dyn FnMut() -> bool) -> Result<Self, Code> {
        let store = Store::open(path)?;
        let context = engine.context_with(cancel)?;
        let book = match store
            .read_bounded(FILE, LIMIT)
            .map_err(|_| Code::InvalidState)?
        {
            Some(data) => {
                if !crate::domain::is_object(&data) {
                    return Err(Code::InvalidState);
                }
                serde_json::from_slice(&data).map_err(|_| Code::InvalidState)?
            }
            None => Book {
                version: VERSION,
                owner: store.owner,
                context: context.clone(),
                generation: random()?,
                seq: 0,
                items: vec![],
                profiles: vec![],
                events: vec![],
            },
        };
        book.validate(store.owner)?;
        if book.context != context {
            return Err(Code::Denied);
        }
        Ok(Self {
            #[cfg(feature = "local-runtime")]
            display: desktop::Service::default(),
            #[cfg(feature = "local-runtime")]
            hosts: remote::Manager::default(),
            #[cfg(feature = "local-runtime")]
            cleanup: None,
            #[cfg(feature = "local-runtime")]
            wizard: None,
            store,
            book,
            #[cfg(feature = "local-runtime")]
            initial_epoch: engine.endpoint_epoch()?,
            engine,
            confirmation: None,
            publish: None,
            #[cfg(feature = "local-runtime")]
            review: None,
            #[cfg(feature = "local-runtime")]
            credential_review: None,
            #[cfg(feature = "local-runtime")]
            gateway_preview: None,
            #[cfg(feature = "local-runtime")]
            api_service: api::Service::default(),
            #[cfg(feature = "local-runtime")]
            code: execution::Service::default(),
            #[cfg(feature = "local-runtime")]
            doctor: doctor::Service::default(),
            stalled: false,
        })
    }
    fn record(&mut self, id: u64, phase: Phase) -> Result<(), Code> {
        // A failed rename or sync can leave the durable outcome unknown. Never
        // run recovery from the in-memory copy until the journal is reopened.
        if self.stalled {
            return Err(Code::InvalidState);
        }
        self.stalled = true;
        let seq = self.book.seq.checked_add(1).ok_or(Code::InvalidState)?;
        let r = self.book.current(id)?;
        if matches!(
            phase,
            Phase::Creating | Phase::Stopping | Phase::Deleting | Phase::Purging
        ) {
            r.operation = seq;
        }
        r.phase = phase;
        #[cfg(feature = "local-runtime")]
        if phase != Phase::Running {
            self.display.revoke(Some(id));
        }
        let operation = r.operation;
        self.book.seq = seq;
        self.book.events.push(Event {
            seq,
            operation,
            id,
            at: now(),
            phase,
        });
        if self.book.events.len() > 12 {
            self.book.events.remove(0);
        }
        self.book.validate(self.store.owner)?;
        self.store.write_json(FILE, &self.book, LIMIT)?;
        self.stalled = false;
        if let Some(show) = &self.publish {
            show(&self.book)
        }
        Ok(())
    }
    fn check(&self) -> Result<(), Code> {
        if self.stalled {
            return Err(Code::InvalidState);
        }
        if self.engine.context()? != self.book.context {
            return Err(Code::Denied);
        }
        Ok(())
    }
    fn retained(&self, r: &Resource) -> Result<(), Code> {
        if self.engine.volume(r)? && self.engine.observe(r)? == Observed::Absent {
            Ok(())
        } else {
            Err(Code::Conflict)
        }
    }
    fn preview(&mut self, id: u64) -> Result<u64, Code> {
        self.check()?;
        let r = self.book.get(id)?;
        if r.phase != Phase::Retained
            || !self.engine.volume(r)?
            || self.engine.observe(r)? != Observed::Absent
        {
            return Err(Code::Denied);
        }
        let token = random()?;
        self.confirmation = Some((id, token, now()));
        Ok(token)
    }
    fn apply(&mut self, action: Action) -> Result<(), Code> {
        #[cfg(feature = "local-runtime")]
        {
            self.review = None;
        }
        let previous = self.confirmation.take();
        self.check()?;
        match action {
            #[cfg(feature = "local-runtime")]
            Action::Desktop { .. }
            | Action::Doctor { .. }
            | Action::Wizard { .. }
            | Action::Resources { .. }
            | Action::Host { .. }
            | Action::Api { .. }
            | Action::Execution { .. }
            | Action::Files { .. }
            | Action::Network { .. }
            | Action::Credential { .. } => Err(Code::Denied),
            Action::Refresh => {
                for r in self.book.items.clone() {
                    if r.phase != Phase::Purged {
                        self.reconcile_intent(
                            r.id,
                            self.engine.remote() || r.phase == Phase::Deleting,
                        )?;
                    }
                }
                Ok(())
            }
            Action::Create {
                id,
                name,
                template,
                profile,
            } => {
                if let Ok(old) = self.book.get(id) {
                    return if old.name == name && old.template == template && old.profile == profile
                    {
                        Ok(())
                    } else {
                        Err(Code::Conflict)
                    };
                }
                if id == 0 {
                    return Err(Code::Conflict);
                }
                self.book.check_slot(name, template, profile)?;
                self.book.items.push(Resource {
                    id,
                    name,
                    nonce: random()?,
                    image: template.config().into(),
                    network: NetworkProfile::Offline,
                    profile,
                    template,
                    created: now(),
                    phase: Phase::Creating,
                    container: None,
                    started: None,
                    operation: 0,
                });
                self.record(id, Phase::Creating)?;
                if let Err(err) = self.provision(id) {
                    // Leave ambiguous objects intact. Reconcile from the durable intent.
                    if !self.stalled {
                        self.reconcile(id)?;
                    }
                    return Err(err);
                }
                Ok(())
            }
            Action::Stop { id } => {
                let r = self.book.get(id)?;
                match r.phase {
                    Phase::Purged => return Ok(()),
                    Phase::Retained => return self.retained(self.book.get(id)?),
                    Phase::Stopped | Phase::Running | Phase::Restarted | Phase::Stopping => {}
                    _ => return Err(Code::Conflict),
                }
                let current = self.engine.observe(r)?;
                if !self.engine.volume(r)? {
                    return Err(Code::Denied);
                }
                if r.phase == Phase::Stopped
                    || !matches!(current, Observed::Running(ref s) if Some(s) == r.started.as_ref())
                {
                    self.reconcile_intent(id, true)?;
                    return if self.book.get(id)?.phase == Phase::Stopped {
                        Ok(())
                    } else {
                        Err(Code::Conflict)
                    };
                }
                self.record(id, Phase::Stopping)?;
                self.reconcile(id)?;
                match self.book.get(id)?.phase {
                    Phase::Stopped => Ok(()),
                    Phase::Running => Err(Code::Unavailable),
                    _ => Err(Code::Conflict),
                }
            }
            Action::Remove { id } => {
                match self.book.get(id)?.phase {
                    Phase::Purged => return Ok(()),
                    Phase::Retained => return self.retained(self.book.get(id)?),
                    Phase::Stopped
                    | Phase::Failed
                    | Phase::Missing
                    | Phase::Oom
                    | Phase::Deleting
                    | Phase::CleanupRequired => {}
                    _ => return Err(Code::Conflict),
                }
                self.record(id, Phase::Deleting)?;
                self.reconcile(id)
            }
            Action::Preview { id } => self.preview(id).map(|_| ()),
            Action::Purge { id, confirm } => {
                let Some((expected, token, at)) = previous else {
                    return Err(Code::Denied);
                };
                let r = self.book.get(id)?;
                if id != expected
                    || confirm != token
                    || now().checked_sub(at).is_none_or(|age| age > 30_000)
                    || r.phase != Phase::Retained
                    || self.engine.observe(r)? != Observed::Absent
                    || !self.engine.volume(r)?
                {
                    return Err(Code::Denied);
                }
                self.record(id, Phase::Purging)?;
                self.check()?;
                self.engine.purge(self.book.get(id)?)?;
                #[cfg(feature = "local-runtime")]
                self.remove_messages(id)?;
                self.reconcile(id)
            }
        }
    }
    fn provision(&mut self, id: u64) -> Result<(), Code> {
        let r = self.book.get(id)?;
        if self.engine.volume(r)? || self.engine.observe(r)? != Observed::Absent {
            return Err(Code::Conflict);
        }
        self.engine.allocate(r)?;
        self.record(id, Phase::Allocated)?;
        let container = self.engine.create(self.book.get(id)?)?;
        self.book.current(id)?.container = Some(container);
        self.record(id, Phase::Starting)?;
        self.engine.start(self.book.get(id)?)?;
        self.reconcile(id)?;
        if self.book.get(id)?.phase != Phase::Running {
            return Err(Code::Unavailable);
        }
        Ok(())
    }
    fn reconcile(&mut self, id: u64) -> Result<(), Code> {
        self.reconcile_intent(id, false)
    }
    fn reconcile_intent(&mut self, id: u64, inspect_only: bool) -> Result<(), Code> {
        let r = self.book.get(id)?.clone();
        let volume = self.engine.volume(&r)?;
        // A delayed Docker create may become visible after the first observation
        // found only its volume. Keep checking ownership before offering purge.
        if matches!(r.phase, Phase::Retained | Phase::Purging) {
            if r.phase == Phase::Retained && r.container.is_none() {
                match self.engine.observe(&r)? {
                    Observed::Absent => {}
                    Observed::Created | Observed::Exited { .. } => {
                        return self.record(id, Phase::CleanupRequired);
                    }
                    _ => return Err(Code::Conflict),
                }
            }
            // Never replay a destructive workspace deletion after a crash.
            let phase = if volume {
                Phase::Retained
            } else if r.phase == Phase::Purging {
                Phase::Purged
            } else {
                return Err(Code::InvalidState);
            };
            return if phase == r.phase {
                Ok(())
            } else {
                self.record(id, phase)
            };
        }
        let mut seen = self.engine.observe(&r)?;
        if r.container.is_none() && matches!(seen, Observed::Running(_) | Observed::Unhealthy) {
            // No durable start authorization for a late allocation.
            return Err(Code::Conflict);
        }
        let failure = match &seen {
            Observed::Unhealthy => Some(Code::Unavailable),
            #[cfg(feature = "local-runtime")]
            Observed::Running(_)
                if r.phase == Phase::Starting && self.engine.verify_isolation(&r).is_err() =>
            {
                Some(Code::IsolationUnavailable)
            }
            #[cfg(feature = "local-runtime")]
            Observed::Running(_)
                if r.phase == Phase::Starting
                    && self
                        .book
                        .profile(r.profile)
                        .map_err(|_| Code::InvalidState)?
                        .egress
                        .uses_guest_gateway()
                    && self.engine.verify_gateway(&r).is_err() =>
            {
                Some(Code::GatewayUnavailable)
            }
            _ => None,
        };
        if let Some(error) = failure {
            #[cfg(feature = "local-runtime")]
            eprintln!(
                "{}",
                serde_json::json!({
                    "event":"readiness", "at": now(), "revision": r.profile, "result": error
                })
            );
            self.engine.stop(&r)?;
            self.engine.remove(&r)?;
            if self.engine.observe(&r)? != Observed::Absent {
                return Err(Code::Unavailable);
            }
            self.record(id, Phase::Retained)?;
            return Err(error);
        }
        if let Observed::Running(started) = &seen
            && (r.phase == Phase::Deleting
                || (r.phase == Phase::Stopping && r.started.as_ref() != Some(started)))
        {
            self.book.current(id)?.started = Some(started.clone());
            self.record(id, Phase::Restarted)?;
            return Err(Code::Conflict);
        }
        // Reconnect reports what the target observed. An outstanding stop or rm
        // needs another explicit action if the previous request did not arrive.
        if !inspect_only && r.phase == Phase::Stopping && matches!(seen, Observed::Running(_)) {
            #[cfg(feature = "local-runtime")]
            self.cancel_messages(id);
            self.engine.stop(&r)?;
            seen = self.engine.observe(&r)?;
        }
        if (r.phase == Phase::Deleting && (!inspect_only || seen == Observed::Absent))
            || (!inspect_only
                && seen == Observed::Created
                && matches!(r.phase, Phase::Allocated | Phase::Starting))
        {
            if seen != Observed::Absent {
                self.engine.remove(&r)?;
                if self.engine.observe(&r)? != Observed::Absent {
                    return Err(Code::Unavailable);
                }
            }
            return self.record(
                id,
                if volume {
                    Phase::Retained
                } else {
                    Phase::Purged
                },
            );
        }
        let phase = match seen {
            Observed::Absent
                if matches!(
                    r.phase,
                    Phase::Creating | Phase::Allocated | Phase::Starting
                ) =>
            {
                if volume {
                    Phase::Retained
                } else {
                    Phase::Failed
                }
            }
            Observed::Absent => Phase::Missing,
            Observed::Unhealthy => return Err(Code::Unavailable),
            Observed::Created => Phase::CleanupRequired,
            Observed::Running(started) => {
                if !volume {
                    return Err(Code::Denied);
                }
                let changed = r.started.as_ref().is_some_and(|old| old != &started);
                self.book.current(id)?.started = Some(started);
                if changed || r.phase == Phase::Restarted {
                    Phase::Restarted
                } else {
                    Phase::Running
                }
            }
            Observed::Exited { oom, success } => r.exit_phase(oom, success),
        };
        if phase != r.phase {
            self.record(id, phase)?
        }
        Ok(())
    }
}
