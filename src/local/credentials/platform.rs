//! Restrict all operations to one Keychain and fixed service names. Never search the keychain list.
use super::*;
use security_framework::os::macos::keychain::SecKeychain;

const SERVICE: &str = "dev.fencel.local.anthropic.v1";
fn service(account: &str) -> &'static str {
    if account.starts_with("proxy-v1.") {
        "dev.fencel.local.proxy.v1"
    } else {
        SERVICE
    }
}
const ITEM_NOT_FOUND: i32 = -25300;

pub(super) struct Keychain(pub(super) SecKeychain);

impl Vault for Keychain {
    fn read(&self, account: &str) -> ResultOf<Option<Key>> {
        match self.0.find_generic_password(service(account), account) {
            Ok((value, _)) => Ok(Some(Zeroizing::new(value.as_ref().to_vec()))),
            Err(e) if e.code() == ITEM_NOT_FOUND => Ok(None),
            Err(_) => Err(Fault::Locked),
        }
    }

    fn put(&self, account: &str, value: &[u8], replace: bool) -> ResultOf<()> {
        if replace {
            let (_, mut item) = self
                .0
                .find_generic_password(service(account), account)
                .map_err(|_| Fault::Locked)?;
            item.set_password(value).map_err(|_| Fault::Locked)
        } else {
            self.0
                .add_generic_password(service(account), account, value)
                .map_err(|_| Fault::Locked)
        }
    }

    fn delete(&self, account: &str) -> ResultOf<()> {
        let (_, item) = self
            .0
            .find_generic_password(service(account), account)
            .map_err(|_| Fault::Locked)?;
        item.delete();
        // The platform wrapper discards the deletion return code.
        if self.read(account)?.is_some() {
            return Err(Fault::Locked);
        }
        Ok(())
    }
}

use objc2::{MainThreadMarker, MainThreadOnly, rc::autoreleasepool};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSApplication, NSApplicationActivationPolicy,
    NSSecureTextField,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

pub(in crate::local) fn system() -> ResultOf<impl Vault> {
    if cfg!(test) {
        return Err(Fault::Locked);
    }
    SecKeychain::default()
        .map(Keychain)
        .map_err(|_| Fault::Locked)
}

// The secure field lives in the controller. Neither the desktop view nor a helper
// process receives the user's text. Cancel is always the default button.
pub(in crate::local) fn prompt(slot: SecretRef, change: Change) -> ResultOf<Option<Key>> {
    let role = match slot.purpose() {
        Purpose::Api => "Independent API",
        Purpose::Code => "Claude Code API key",
    };
    let title = format!("Fencel · {:?} · {role}", slot.workspace());
    let (button, detail) = match change {
            Change::Add => (
                "Save in Keychain",
                "Enter a dedicated, quota-limited API key. Never enter a subscription login, proxy password or SSH identity.".into(),
            ),
            Change::Replace => (
                "Replace in Keychain",
                "Enter a new API key. Future sessions will use it. Revoke the old key at the provider.".into(),
            ),
            Change::Revoke => (
                "Delete local key",
                "Further requests will fail until you add a key. Revoke the original at the provider. Prior charges remain.".into(),
            ),
            Change::Check { id } => (
                "Allow once",
                format!("Deliver the key to the offline check in {id:016x}? Processes with equivalent access may read it. No model request."),
            ),
        };
    dialog(
        &title,
        button,
        &detail,
        matches!(change, Change::Add | Change::Replace),
    )
}

pub(super) fn dialog(
    title: &str,
    button: &str,
    detail: &str,
    secure_entry: bool,
) -> ResultOf<Option<Key>> {
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().ok_or(Fault::Unavailable)?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(detail));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        alert.addButtonWithTitle(&NSString::from_str(button));
        let field = secure_entry.then(|| {
            let field = NSSecureTextField::initWithFrame(
                NSSecureTextField::alloc(mtm),
                NSRect::new(NSPoint::new(0., 0.), NSSize::new(340., 26.)),
            );
            alert.setAccessoryView(Some(&field));
            alert.window().setInitialFirstResponder(Some(&field));
            field
        });
        app.activate();
        let approved = alert.runModal() == NSAlertSecondButtonReturn;
        let key = field.and_then(|input| {
            let bytes =
                approved.then(|| Zeroizing::new(input.stringValue().to_string().into_bytes()));
            input.setStringValue(&NSString::from_str(""));
            bytes
        });
        if approved {
            Ok(key)
        } else {
            Err(Fault::Cancelled)
        }
    })
}

impl Keychain {
    pub(super) fn reference(&self, account: &str) -> ResultOf<bool> {
        use security_framework::item::{ItemClass, ItemSearchOptions};
        match ItemSearchOptions::new()
            .keychains(std::slice::from_ref(&self.0))
            .class(ItemClass::generic_password())
            .service(service(account))
            .account(account)
            .load_refs(true)
            .search()
        {
            Ok(items) => Ok(!items.is_empty()),
            Err(e) if e.code() == ITEM_NOT_FOUND => Ok(false),
            Err(_) => Err(Fault::Locked),
        }
    }
}
pub(in crate::local) fn reference(
    generation: u64,
    workspace: Workspace,
    purpose: Purpose,
) -> ResultOf<bool> {
    if cfg!(test) {
        return Err(Fault::Locked);
    }
    let keychain = Keychain(SecKeychain::default().map_err(|_| Fault::Locked)?);
    keychain.reference(&SecretRef::new(workspace, purpose).account(generation))
}
