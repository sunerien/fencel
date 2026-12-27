//! Host routing intent. No profile can grant a container network access.
use super::*;
use std::net::{IpAddr, Ipv6Addr};

pub(super) const MAX_PROFILES: usize = 24;

#[cfg(feature = "local-runtime")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum NetOp {
    Load { revision: u8 },
    Save { revision: u8, expected: u8 },
    Test { revision: u8, site: Site },
    Gateway { id: u64, revision: u8 },
    Cancel,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Mode {
    #[default]
    Offline,
    Direct,
    HttpProxy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum SecretRef {
    Proxy,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Trust {
    #[default]
    System,
    LocalPem,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Budget {
    Quick,
    #[default]
    Normal,
}

impl Budget {
    #[cfg(feature = "local-runtime")]
    pub(super) fn seconds(self) -> (u64, u64, u64) {
        match self {
            Self::Quick => (2, 2, 5),
            Self::Normal => (5, 5, 15),
        }
    }
}

// Version the exact capability. Older revisions never inherit new destinations.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Egress {
    #[default]
    Offline,
    ModelsV1,
}

impl Egress {
    fn offline(&self) -> bool {
        *self == Self::Offline
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "Egress::offline")]
    pub egress: Egress,
    #[serde(serialize_with = "serialize_endpoint")]
    pub endpoint: String,
    pub secret: Option<SecretRef>,
    pub ca: Trust,
    pub budget: Budget,
    pub attempts: u8,
    // The only possible exception is the exact fixed model hostname.
    pub bypass: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            mode: Mode::Offline,
            egress: Egress::Offline,
            endpoint: String::new(),
            secret: None,
            ca: Trust::System,
            budget: Budget::Normal,
            attempts: 1,
            bypass: false,
        }
    }
}

impl std::fmt::Debug for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Profile")
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Site {
    Mac,
    Remote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Route {
    Offline,
    Direct,
    Proxy,
    ExplicitBypass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Problem {
    InvalidProfile,
    RemoteLocalhost,
    UnsupportedTarget,
    MissingCredential,
    HistoryFull,
    Stale,
    Unavailable,
    DnsFailure,
    TcpFailure,
    ProxyRefused,
    ProxyAuthRequired,
    Certificate,
    TlsFailure,
    Timeout,
    ProtocolFailure,
    PolicyDenied,
    AddressDenied,
    RedirectDenied,
    InvalidCa,
    Cancelled,
}

fn valid_host(host: &str) -> bool {
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    let mut labels = host.split('.');
    // Require an alphabetic top-level label to exclude numeric IPv4 aliases.
    let last = labels.next_back().unwrap_or_default();
    last.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && host.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn serialize_endpoint<S: serde::Serializer>(
    endpoint: &str,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if !endpoint.is_empty() && parse_proxy(endpoint).is_none() {
        return Err(serde::ser::Error::custom("invalid proxy endpoint"));
    }
    serializer.serialize_str(endpoint)
}

fn parse_proxy(endpoint: &str) -> Option<(&str, u16)> {
    let authority = endpoint.strip_prefix("http://")?;
    let (host, raw) = authority.rsplit_once(':')?;
    let port = raw.parse::<u16>().ok()?;
    if authority.len() > 200 || port == 0 || raw != port.to_string() {
        return None;
    }
    if let Some(ip) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        ip.parse::<Ipv6Addr>().ok()?;
        return Some((ip, port));
    }
    valid_host(host).then_some((host, port))
}

impl Profile {
    pub(super) fn proxy(&self) -> Option<(&str, u16)> {
        parse_proxy(&self.endpoint)
    }

    pub(super) fn validate(&self) -> Result<(), Problem> {
        if self.egress == Egress::ModelsV1
            && (self.mode != Mode::Direct || self.ca != Trust::System || self.attempts != 1)
        {
            return Err(Problem::InvalidProfile);
        }
        let valid = match self.mode {
            Mode::Offline => self == &Self::default(),
            Mode::Direct => self.endpoint.is_empty() && !self.bypass && self.secret.is_none(),
            Mode::HttpProxy => self.proxy().is_some() && !(self.bypass && self.secret.is_some()),
        };
        if !valid || !(1..=2).contains(&self.attempts) {
            return Err(Problem::InvalidProfile);
        }
        Ok(())
    }

    pub(super) fn check(&self, site: Site) -> Result<(), Problem> {
        self.validate()?;
        if site == Site::Remote {
            if self.route() == Route::Proxy
                && let Some((host, _)) = self.proxy()
                && (host.eq_ignore_ascii_case("localhost")
                    || host.to_ascii_lowercase().ends_with(".localhost")
                    || host
                        .parse::<IpAddr>()
                        .is_ok_and(|ip| ip.to_canonical().is_loopback()))
            {
                return Err(Problem::RemoteLocalhost);
            }
            return Err(Problem::UnsupportedTarget);
        }
        if self.secret.is_some() {
            return Err(Problem::MissingCredential);
        }
        Ok(())
    }

    pub(super) fn route(&self) -> Route {
        match self.mode {
            Mode::Offline => Route::Offline,
            Mode::Direct => Route::Direct,
            Mode::HttpProxy if self.bypass => Route::ExplicitBypass,
            Mode::HttpProxy => Route::Proxy,
        }
    }
}

impl Book {
    pub(super) fn profile(&self, index: u8) -> Result<Profile, Problem> {
        if index == 0 {
            return Ok(Profile::default());
        }
        self.profiles
            .get(usize::from(index) - 1)
            .cloned()
            .ok_or(Problem::Stale)
    }
}

impl<E: Engine> Runtime<E> {
    pub(super) fn save_profile(&mut self, expected: u8, profile: Profile) -> Result<u8, Problem> {
        profile.check(Site::Mac)?;
        if self.stalled || usize::from(expected) != self.book.profiles.len() {
            return Err(Problem::Stale);
        }
        if let Some(i) = self.book.profiles.iter().position(|p| *p == profile) {
            return Ok(i as u8 + 1);
        }
        if self.book.profiles.len() >= MAX_PROFILES {
            return Err(Problem::HistoryFull);
        }
        // The same locked journal commits revisions and sandbox references.
        let mut next = self.book.clone();
        next.profiles.push(profile);
        next.validate(self.store.owner)
            .map_err(|_| Problem::InvalidProfile)?;
        self.stalled = true;
        self.store
            .write_json(FILE, &next, LIMIT)
            .map_err(|_| Problem::Unavailable)?;
        self.book = next;
        self.stalled = false;
        Ok(expected + 1)
    }
}

#[cfg(feature = "local-runtime")]
mod probe;
#[cfg(feature = "local-runtime")]
pub(super) use probe::*;

#[cfg(feature = "local-runtime")]
mod gateway;
#[cfg(feature = "local-runtime")]
pub(super) use gateway::{GUEST, verify_gateway};
