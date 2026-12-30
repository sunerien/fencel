//! Local diagnostic proxy credentials never enter a sandbox or a model request.
use super::*;
use network::{Problem, Profile};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::local) enum Intent {
    Store,
    Remove,
    Test,
}

pub(super) fn account(generation: u64, revision: u8, profile: &Profile) -> String {
    let digest = Sha256::digest(profile.endpoint.as_bytes());
    format!("proxy-v1.{generation:016x}.{revision}.{digest:x}")
}

fn valid(value: &[u8]) -> bool {
    value.len() <= 512
        && value.iter().all(u8::is_ascii_graphic)
        && value
            .iter()
            .position(|&b| b == b':')
            .is_some_and(|i| i > 0 && i + 1 < value.len())
}

fn prompt(endpoint: &str, revision: u8, action: Intent) -> ResultOf<Option<Key>> {
    let (button, detail) = match action {
        Intent::Store => (
            "Save proxy key",
            "Enter user:password for this HTTPS proxy only. This replaces the key for this revision on this Mac. Do not enter a model API key.",
        ),
        Intent::Remove => (
            "Delete local key",
            "Delete only the Mac Keychain entry for this revision. Revoke the original at the proxy if needed.",
        ),
        Intent::Test => (
            "Allow once",
            "Use this revision’s proxy key for one TLS-protected CONNECT to api.anthropic.com:443. The model check sends no API key or prompt.",
        ),
    };
    platform::dialog(
        &format!("Fencel · Proxy r{revision}\n{endpoint}"),
        button,
        detail,
        action == Intent::Store,
    )
}

fn failure(err: Fault) -> Problem {
    match err {
        Fault::Cancelled => Problem::Cancelled,
        Fault::Missing => Problem::MissingCredential,
        Fault::Stale => Problem::Stale,
        _ => Problem::KeychainUnavailable,
    }
}

impl<E: Engine> Runtime<E> {
    pub(in crate::local) fn authorize_proxy(
        &self,
        revision: u8,
        profile: &Profile,
        intent: Intent,
    ) -> Result<Option<Key>, Problem> {
        self.proxy_key(
            &platform::system().map_err(failure)?,
            revision,
            profile,
            intent,
            prompt,
        )
    }

    pub(super) fn proxy_key(
        &self,
        vault: &impl Vault,
        revision: u8,
        profile: &Profile,
        intent: Intent,
        approve: impl FnOnce(&str, u8, Intent) -> ResultOf<Option<Key>>,
    ) -> Result<Option<Key>, Problem> {
        if self.engine.remote() || self.book.profile(revision)? != *profile {
            return Err(Problem::Stale);
        }
        profile.check(network::Site::Mac)?;
        if profile.secret != Some(network::SecretRef::Proxy) || !profile.proxy_tls() {
            return Err(Problem::PolicyDenied);
        }
        self.check().map_err(|_| Problem::Unavailable)?;
        let name = account(self.book.generation, revision, profile);
        // Compare inside the controller only. A diagnostic test still reads
        // the credential for the first time after the user authorizes it.
        let original = if intent == Intent::Test {
            None
        } else {
            Some(digest(vault.read(&name).map_err(failure)?.as_ref()))
        };
        let entry = approve(&profile.endpoint, revision, intent).map_err(failure)?;
        self.check().map_err(|_| Problem::Unavailable)?;
        let saved = vault.read(&name).map_err(failure)?;
        if original.is_some_and(|before| before != digest(saved.as_ref())) {
            return Err(Problem::Stale);
        }
        match intent {
            Intent::Store => {
                let key = entry
                    .filter(|k| valid(k))
                    .ok_or(Problem::InvalidCredential)?;
                vault.put(&name, &key, saved.is_some()).map_err(failure)?;
                Ok(None)
            }
            Intent::Remove => {
                if saved.is_some() {
                    vault.delete(&name).map_err(failure)?;
                }
                Ok(None)
            }
            Intent::Test => {
                let key = saved.ok_or(Problem::MissingCredential)?;
                if !valid(&key) {
                    return Err(Problem::InvalidCredential);
                }
                Ok(Some(key))
            }
        }
    }
}
