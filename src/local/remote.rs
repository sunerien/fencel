//! The controller alone authenticates hosts and owns their tunnels and journals.
use super::*;
mod ssh;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Fault {
    Invalid,
    Changed,
    Permission,
    Timeout,
    Offline,
    Incompatible,
    Cancelled,
    Isolation,
    MissingImage,
    Stale,
    Conflict,
    Storage,
    Protocol,
}

#[derive(Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    pub alias: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    #[serde(serialize_with = "network::serialize_endpoint")]
    pub proxy: String,
}

impl Draft {
    pub(super) fn profile(&self) -> network::Profile {
        network::Profile {
            mode: if self.proxy.is_empty() {
                network::Mode::Direct
            } else {
                network::Mode::HttpProxy
            },
            endpoint: self.proxy.clone(),
            ..Default::default()
        }
    }

    pub(super) fn field_error(&self) -> Option<&'static str> {
        let name = |s: &str| {
            s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if self.alias.len() > 18 || !name(&self.alias) || self.alias.eq_ignore_ascii_case("local") {
            Some(
                "Alias · Start with a letter and use up to 18 letters, digits, dots, dashes or underscores.",
            )
        } else if self.host.len() > 180
            || !(network::valid_host(&self.host) || self.host.parse::<std::net::Ipv6Addr>().is_ok())
        {
            Some("SSH host or IP · Enter a hostname or address without a scheme, login or path.")
        } else if self.port == 0 {
            Some("Port · Enter a number from 1 to 65535.")
        } else if self.user.len() > 32 || !name(&self.user) {
            Some("SSH user · Enter a login name of up to 32 characters without a password.")
        } else if self.profile().proxy_tls() || self.profile().remote_route().is_err() {
            Some(
                "Target HTTP proxy · Use http://host:port without credentials or a loopback address.",
            )
        } else {
            None
        }
    }

    fn validate(&self) -> Result<(), Fault> {
        if self.field_error().is_some() {
            Err(Fault::Invalid)
        } else {
            Ok(())
        }
    }
}

const HOSTS: &str = "hosts.json";
const MAX_HOSTS: usize = 8;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", deny_unknown_fields)]
pub(super) enum Op {
    List,
    Inspect { id: u64 },
    Review { id: u64 },
    Confirm { token: u64 },
    Test { id: u64 },
    Use { id: u64 },
    Local,
    Remove { id: u64 },
    Restore { id: u64 },
    Probe { id: u64 },
    Cancel,
}
impl Op {
    pub(super) fn checking(self) -> bool {
        matches!(
            self,
            Self::Review { .. } | Self::Probe { .. } | Self::Test { .. }
        )
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Target {
    id: u64,
    draft: Draft,
    key: String,
    removed: bool,
}

fn catalog(store: &Store) -> Result<Vec<Target>, Fault> {
    let Some(bytes) = store
        .read_bounded(HOSTS, 16384)
        .map_err(|_| Fault::Storage)?
    else {
        return Ok(vec![]);
    };
    let list: Vec<Target> = serde_json::from_slice(&bytes).map_err(|_| Fault::Storage)?;
    if list.len() > MAX_HOSTS {
        return Err(Fault::Storage);
    }
    for (i, t) in list.iter().enumerate() {
        t.draft.validate()?;
        ssh::fingerprint(&t.key)?;
        if t.id == 0
            || list[..i]
                .iter()
                .any(|u| u.id == t.id || u.draft.alias.eq_ignore_ascii_case(&t.draft.alias))
        {
            return Err(Fault::Storage);
        }
    }
    Ok(list)
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Page {
    pub active: u64,
    pub alias: String,
    pub stale: bool,
    pub list: Vec<(u64, String, bool)>,
    pub selected: u64,
    pub draft: Option<Draft>,
    pub pin: String,
    pub previous: String,
    pub resources: Vec<(u64, Phase)>,
    pub token: Option<u64>,
    pub removing: bool,
    pub removed: bool,
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub verified_limits: bool,
    pub probe: Option<network::Report>,
    pub fault: Option<Fault>,
}

enum Change {
    Save(Target),
    Remove(u64),
}
struct Review {
    before: Vec<Target>,
    change: Change,
    token: u64,
    at: u64,
}
pub(super) struct Connected {
    target: Target,
    link: ssh::Link,
    stale: bool,
    pub run: Runtime<Docker>,
}
#[derive(Default)]
pub(super) struct Manager {
    pub active: Option<Box<Connected>>,
    review: Option<Review>,
}

pub(super) fn permitted(action: Action) -> bool {
    !matches!(
        action,
        Action::Desktop { .. }
            | Action::Api { .. }
            | Action::Credential { .. }
            | Action::Network { .. }
            | Action::Execution {
                op: execution::Op::StartCode { .. } | execution::Op::ReviewCode { .. },
                ..
            }
            | Action::Create { profile: 1.., .. }
            | Action::Create {
                template: Template::Assistant | Template::Desktop,
                ..
            }
    )
}

fn resources(book: &Book) -> Vec<(u64, Phase)> {
    book.items
        .iter()
        .filter(|r| r.phase != Phase::Purged)
        .map(|r| (r.id, r.phase))
        .collect()
}

impl Manager {
    #[cfg(test)]
    pub fn interrupt(&mut self) {
        self.active.as_mut().unwrap().link.interrupt()
    }
    pub fn id(&self) -> u64 {
        self.active.as_ref().map_or(0, |c| c.target.id)
    }
    pub fn disconnected(&mut self) -> bool {
        self.active.as_ref().is_some_and(|c| !c.stale) && self.stale()
    }
    pub fn stale(&mut self) -> bool {
        self.active.as_mut().is_some_and(|c| {
            c.stale |= !c.link.alive();
            c.stale
        })
    }
    pub fn invalidate(&mut self) {
        self.review = None;
    }

    fn inspect(&self, store: &Store, t: &Target, page: &mut Page) -> Result<(), Fault> {
        page.selected = t.id;
        page.draft = Some(t.draft.clone());
        page.removed = t.removed;
        page.pin = ssh::fingerprint(&t.key)?;
        if let Some(c) = self.active.as_ref().filter(|c| c.target.id == t.id) {
            page.resources = resources(&c.run.book);
        } else {
            let root = store.target(t.id).map_err(|_| Fault::Storage)?;
            if !root.try_exists().map_err(|_| Fault::Storage)? {
                return Ok(());
            }
            let journal = Store::open(&root).map_err(|_| Fault::Storage)?;
            if let Some(data) = journal
                .read_bounded(FILE, LIMIT)
                .map_err(|_| Fault::Storage)?
            {
                let book: Book = serde_json::from_slice(&data).map_err(|_| Fault::Storage)?;
                book.validate(journal.owner).map_err(|_| Fault::Storage)?;
                page.resources = resources(&book);
            }
        }
        Ok(())
    }

    fn review(
        &mut self,
        page: &mut Page,
        before: Vec<Target>,
        change: Change,
    ) -> Result<(), Fault> {
        let token = random().map_err(|_| Fault::Storage)?;
        self.review = Some(Review {
            before,
            change,
            token,
            at: now(),
        });
        page.token = Some(token);
        Ok(())
    }

    pub fn handle(&mut self, store: &Store, op: Op, draft: Option<Draft>) -> Page {
        self.handle_with(store, op, draft, &mut || false)
    }

    pub fn handle_with(
        &mut self,
        store: &Store,
        op: Op,
        draft: Option<Draft>,
        cancel: &mut impl FnMut() -> bool,
    ) -> Page {
        let mut page = Page::default();
        let mut stopped = false;
        let mut check = || {
            stopped = stopped || (op.checking() && cancel());
            stopped
        };
        let result = self.apply(store, op, draft, &mut page, &mut check);
        let result = if check() {
            self.invalidate();
            Err(Fault::Cancelled)
        } else {
            result
        };
        if let Err(e) = result {
            page = Page {
                fault: Some(e),
                ..Page::default()
            };
        }
        page.active = self.id();
        page.stale = self.stale();
        if let Some(c) = &self.active {
            page.alias = c.target.draft.alias.clone();
        }
        if page.selected == 0 && page.token.is_none() {
            if let Ok(list) = catalog(store) {
                page.list = list
                    .into_iter()
                    .map(|t| (t.id, t.draft.alias, t.removed))
                    .collect();
            } else {
                page.fault = Some(Fault::Storage)
            }
        }
        page
    }

    fn apply(
        &mut self,
        store: &Store,
        op: Op,
        draft: Option<Draft>,
        page: &mut Page,
        cancel: &mut impl FnMut() -> bool,
    ) -> Result<(), Fault> {
        let pending = self.review.take();
        if cancel() {
            return Err(Fault::Cancelled);
        }
        if op == Op::Local {
            self.active = None;
            return Ok(());
        }
        let mut list = catalog(store)?;
        let mut detach = false;
        let find = |id| {
            list.iter()
                .find(|t| t.id == id)
                .cloned()
                .ok_or(Fault::Invalid)
        };
        match op {
            Op::Cancel => return Err(Fault::Conflict),
            Op::List => return Ok(()),
            Op::Local => unreachable!(),
            Op::Inspect { id } => return self.inspect(store, &find(id)?, page),
            Op::Review { id } => {
                let draft = draft.ok_or(Fault::Invalid)?;
                draft.validate()?;
                if id != 0 && id == self.id()
                    || list
                        .iter()
                        .any(|t| t.id != id && draft.alias.eq_ignore_ascii_case(&t.draft.alias))
                {
                    return Err(Fault::Conflict);
                }
                let id = if id == 0 {
                    let new = random().map_err(|_| Fault::Storage)?;
                    if list.len() >= MAX_HOSTS || find(new).is_ok() {
                        return Err(Fault::Conflict);
                    }
                    new
                } else {
                    let old = find(id)?;
                    if old.removed {
                        return Err(Fault::Conflict);
                    }
                    page.previous = ssh::fingerprint(&old.key)?;
                    id
                };
                let target = Target {
                    id,
                    key: ssh::scan(&draft, cancel)?,
                    draft,
                    removed: false,
                };
                self.inspect(store, &target, page)?;
                return self.review(page, list, Change::Save(target));
            }
            Op::Remove { id } => {
                let target = find(id)?;
                if target.removed {
                    return Err(Fault::Conflict);
                }
                self.inspect(store, &target, page)?;
                page.removing = true;
                return self.review(page, list, Change::Remove(id));
            }
            Op::Confirm { token } => {
                let review = pending
                    .filter(|p| {
                        token == p.token
                            && p.before == list
                            && now().checked_sub(p.at).is_some_and(|age| age < 120_000)
                    })
                    .ok_or(Fault::Conflict)?;
                match review.change {
                    Change::Save(t) => {
                        list.retain(|old| old.id != t.id);
                        list.push(t);
                    }
                    Change::Remove(id) => {
                        list.iter_mut()
                            .find(|t| t.id == id)
                            .ok_or(Fault::Invalid)?
                            .removed = true;
                        detach = self.id() == id;
                    }
                }
            }
            Op::Restore { id } => {
                list.iter_mut()
                    .find(|t| t.id == id && t.removed)
                    .ok_or(Fault::Invalid)?
                    .removed = false
            }
            Op::Probe { id } => {
                let target = find(id)?;
                if self.stale() || self.id() != id {
                    return Err(Fault::Stale);
                }
                self.inspect(store, &target, page)?;
                page.probe = Some(
                    self.active
                        .as_ref()
                        .ok_or(Fault::Stale)?
                        .link
                        .probe(&target.draft, cancel)?,
                );
                return Ok(());
            }
            Op::Test { id } | Op::Use { id } => {
                let target = find(id)?;
                if target.removed {
                    return Err(Fault::Conflict);
                }
                let (link, engine, version) =
                    ssh::Link::connect(id, &target.draft, &target.key, cancel)?;
                let root = store.target(id).map_err(|_| Fault::Storage)?;
                if let Some(c) = self.active.as_mut().filter(|c| c.target.id == id) {
                    if engine.context_with(cancel).map_err(|_| Fault::Offline)?
                        != c.run.book.context
                    {
                        return Err(Fault::Changed);
                    }
                    if op == (Op::Use { id }) {
                        c.stale = true;
                        c.run.engine = engine;
                        c.link = link;
                        c.run.apply(Action::Refresh).map_err(|_| Fault::Stale)?;
                        c.stale = false;
                    } else {
                        engine.test_offline(cancel).map_err(|_| Fault::Isolation)?;
                    }
                } else {
                    let mut run =
                        Runtime::open_with(&root, engine, cancel).map_err(|e| match e {
                            Code::Denied => Fault::Changed,
                            Code::Unavailable => Fault::Offline,
                            _ => Fault::Storage,
                        })?;
                    if !run.book.profiles.is_empty()
                        || run
                            .book
                            .items
                            .iter()
                            .any(|r| r.profile != 0 || r.template != Template::Dev)
                    {
                        return Err(Fault::Storage);
                    }
                    if op == (Op::Use { id }) {
                        run.store
                            .write_json(FILE, &run.book, LIMIT)
                            .map_err(|_| Fault::Storage)?;
                        run.apply(Action::Refresh).map_err(|_| Fault::Stale)?;
                        self.active = Some(Box::new(Connected {
                            target: target.clone(),
                            link,
                            run,
                            stale: false,
                        }));
                    } else {
                        run.engine
                            .test_offline(cancel)
                            .map_err(|_| Fault::Isolation)?;
                    }
                }
                page.verified_limits = matches!(op, Op::Test { .. });
                page.version = Some(version);
                return self.inspect(store, &target, page);
            }
        }
        store
            .write_json(HOSTS, &list, 16384)
            .map_err(|_| Fault::Storage)?;
        if detach {
            self.active = None;
        }
        Ok(())
    }
}
