//! Host routing and versioned gateway operations. Container sockets stay isolated.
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
    ProxyKey { revision: u8, remove: bool },
    Review { id: u64, revision: u8 },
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
    FetchV1,
    #[serde(rename = "msg-v1")]
    MessagesV1,
    #[serde(rename = "cc-v1")]
    CodeV1,
}

impl Egress {
    #[cfg(feature = "local-runtime")]
    pub(super) fn uses_guest_gateway(&self) -> bool {
        matches!(self, Self::ModelsV1 | Self::FetchV1)
    }

    pub(super) fn offline(&self) -> bool {
        *self == Self::Offline
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "Egress::offline")]
    pub egress: Egress,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        serialize_with = "serialize_origin"
    )]
    pub origin: String,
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
            origin: String::new(),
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
    InvalidCredential,
    KeychainUnavailable,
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
    TooLarge,
    InvalidCa,
    Cancelled,
}

#[cfg(feature = "local-runtime")]
impl Problem {
    pub(in crate::local) fn hint(self) -> &'static str {
        match self {
            Self::InvalidProfile => {
                "Use http://host:port or https://proxy.example.com:port. Omit credentials and paths."
            }
            Self::RemoteLocalhost => {
                "Remote loopback belongs to the remote host. No request was sent."
            }
            Self::UnsupportedTarget => "Use Hosts for remote checks. No request was sent.",
            Self::MissingCredential => {
                "Use HTTPS, System CA and one attempt. Save the revision and set its proxy key."
            }
            Self::InvalidCredential => {
                "Use user:password with visible ASCII characters, up to 512 bytes."
            }
            Self::KeychainUnavailable => "Unlock the Mac Keychain and retry in the same revision.",
            Self::HistoryFull => "Revision limit reached. Choose an existing revision.",
            Self::Stale => "Reopen settings and review the latest revision.",
            Self::Unavailable => {
                "Check the controller and Python installation, then reopen settings."
            }
            Self::PolicyDenied => {
                "Access blocked. Check the running sandbox and its original policy."
            }
            Self::TooLarge => "The response exceeded 1 MiB. No content was delivered.",
            Self::AddressDenied => "DNS returned a restricted address. No connection was made.",
            Self::RedirectDenied => "The gateway blocked a redirect. No second request was sent.",
            Self::DnsFailure => "Check the DNS resolver for the selected first hop.",
            Self::TcpFailure => "Check connectivity to the selected endpoint.",
            Self::ProxyRefused => "Check the proxy address, port and CONNECT permission.",
            Self::ProxyAuthRequired => {
                "HTTP 407 · Check the HTTPS proxy key. Keep credentials out of the address."
            }
            Self::Certificate => {
                "Check the CA and hostname. Certificate verification remains enabled."
            }
            Self::TlsFailure => "Check TLS support on the selected route.",
            Self::Timeout => "Check the route or increase the time budget. No route change.",
            Self::ProtocolFailure => {
                "The peer closed the connection or returned an invalid response."
            }
            Self::InvalidCa => "Check the private network-ca.pem bundle. No trust fallback.",
            Self::Cancelled => "Probe stopped. No profile changes.",
        }
    }
}

pub(super) fn valid_host(host: &str) -> bool {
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

fn valid_origin(host: &str) -> bool {
    host.len() <= 128
        && valid_host(host)
        && !host.bytes().any(|c| c.is_ascii_uppercase())
        && host.rsplit_once('.').is_some_and(|(_, tld)| {
            tld.len() >= 2
                && tld.bytes().all(|c| c.is_ascii_lowercase())
                && !matches!(tld, "localhost" | "local" | "internal" | "arpa" | "onion")
        })
        && host != "api.anthropic.com"
}

fn serialize_origin<S: serde::Serializer>(host: &str, serializer: S) -> Result<S::Ok, S::Error> {
    if !valid_origin(host) {
        return Err(serde::ser::Error::custom("invalid public origin"));
    }
    serializer.serialize_str(host)
}

pub(super) fn serialize_endpoint<S: serde::Serializer>(
    endpoint: &str,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if !endpoint.is_empty() && parse_proxy(endpoint).is_none() {
        return Err(serde::ser::Error::custom("invalid proxy endpoint"));
    }
    serializer.serialize_str(endpoint)
}

pub(super) fn parse_proxy(endpoint: &str) -> Option<(&str, u16)> {
    if endpoint.to_ascii_lowercase().contains("sk-ant-") {
        return None;
    }
    let secure = endpoint.starts_with("https://");
    let authority = endpoint
        .strip_prefix("http://")
        .or_else(|| endpoint.strip_prefix("https://"))?;
    let (host, raw) = authority.rsplit_once(':')?;
    let port = raw.parse::<u16>().ok()?;
    if authority.len() > 200 || port == 0 || raw != port.to_string() {
        return None;
    }
    if let Some(ip) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        ip.parse::<Ipv6Addr>().ok()?;
        return Some((ip, port));
    }
    // Avoid search-domain expansion for an authenticated proxy name.
    (valid_host(host) && (!secure || host.contains('.'))).then_some((host, port))
}

#[cfg(feature = "local-runtime")]
#[derive(Serialize, Deserialize)]
pub(super) enum Dns {
    None,
    Mac,
    MacThenProxy,
}
impl Profile {
    #[cfg(feature = "local-runtime")]
    pub(super) fn dns(&self, site: Site) -> Dns {
        match (site, self.route()) {
            (Site::Remote, _) | (_, Route::Offline) => Dns::None,
            (_, Route::Proxy) => Dns::MacThenProxy,
            _ => Dns::Mac,
        }
    }

    #[cfg(feature = "local-runtime")]
    pub(super) fn summary(&self) -> serde_json::Value {
        let (connect, read, total) = self.budget.seconds();
        serde_json::json!({
            "site":Site::Mac,"source":"local-profile","environment":"ignored",
            "route":self.route(),"dns":self.dns(Site::Mac),
            "connectSeconds":connect,"readSeconds":read,"totalSeconds":total,
            "attempts":self.attempts,"modelTrust":self.ca,"proxyTls":self.proxy_tls(),
            "proxyAuthentication":if self.secret.is_some() {"Keychain"} else {"none"},
            "modelAuthentication":"unchecked","noProxy":self.bypass.then_some("api.anthropic.com"),
            "guest":NetworkProfile::Offline,"gateway":self.egress
        })
    }

    pub(super) fn proxy_tls(&self) -> bool {
        self.route() == Route::Proxy && self.endpoint.starts_with("https://")
    }
    pub(super) fn proxy(&self) -> Option<(&str, u16)> {
        parse_proxy(&self.endpoint)
    }

    pub(super) fn validate(&self) -> Result<(), Problem> {
        if !(match self.egress {
            Egress::FetchV1 => valid_origin(&self.origin),
            _ => self.origin.is_empty(),
        }) {
            return Err(Problem::InvalidProfile);
        }
        if self.egress != Egress::Offline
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

    pub(super) fn remote_route(&self) -> Result<(), Problem> {
        self.validate()?;
        if self.route() == Route::Proxy
            && let Some((host, _)) = self.proxy()
            && (host.eq_ignore_ascii_case("localhost")
                || host.to_ascii_lowercase().ends_with(".localhost")
                || host.parse::<IpAddr>().is_ok_and(|ip| {
                    ip.to_canonical().is_loopback() || ip.to_canonical().is_unspecified()
                }))
        {
            return Err(Problem::RemoteLocalhost);
        }
        Ok(())
    }
    pub(super) fn check(&self, site: Site) -> Result<(), Problem> {
        self.validate()?;
        if site == Site::Remote {
            self.remote_route()?;
            return Err(Problem::UnsupportedTarget);
        }
        if self.secret.is_some()
            && (!self.proxy_tls() || self.ca != Trust::System || self.attempts != 1)
        {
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
pub(super) use gateway::{GUEST, audit, verify_gateway};

#[cfg(all(test, feature = "local-runtime"))]
pub(super) use gateway::fixture_delivery;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_rules_require_one_exact_public_dns_origin() {
        let mut p = Profile {
            mode: Mode::Direct,
            egress: Egress::FetchV1,
            ..Profile::default()
        };
        for host in [
            "",
            "a",
            "api.anthropic.com",
            "localhost",
            "a.localhost",
            "router.local",
            "host.internal",
            "*.example.org",
            "example.org:443",
            "https://example.org",
            "Example.org",
            "example.org.",
            "example.org/path",
            "api.example.org\n",
            "name:secret@invalid.test",
            "123.456",
            "0x7f.0x0.0x0.0x1",
            "127.0.0.1",
            "[::1]",
            "169.254.169.254",
            "home.arpa",
        ] {
            p.origin = host.into();
            assert_eq!(p.validate(), Err(Problem::InvalidProfile), "{host}");
            if !host.is_empty() {
                assert!(serde_json::to_vec(&p).is_err());
            }
        }
        for host in ["registry.npmjs.org", "packages.example.org", "example.test"] {
            p.origin = host.into();
            p.validate().unwrap();
            assert_eq!(
                p,
                serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap()
            );
        }
        p.egress = Egress::Offline;
        assert!(p.validate().is_err());
        p.egress = Egress::FetchV1;
        p.ca = Trust::LocalPem;
        assert!(p.validate().is_err());
    }
}
