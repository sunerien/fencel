//! Only typed references, one-use confirmation tokens and fixed outcomes traverse IPC.
use super::*;
use crate::local::credentials::{Change, Fault, Op, Page, Purpose, SecretRef, Status, platform};

pub(super) fn open(name: Workspace) -> Action {
    Action::Credential {
        slot: SecretRef::new(name, Purpose::Api),
        op: Op::Show,
    }
}

pub(super) fn reply<E: Engine>(
    socket: &UnixDatagram,
    run: &mut Runtime<E>,
    req: Request,
    slot: SecretRef,
    op: Op,
) -> io::Result<()> {
    let vault = platform::system();
    reply_with(
        socket,
        run,
        req,
        slot,
        op,
        vault
            .as_ref()
            .map(|v| v as &dyn credentials::Vault)
            .map_err(|e| *e),
        platform::prompt,
    )
}

pub(super) fn reply_with<E: Engine>(
    socket: &UnixDatagram,
    run: &mut Runtime<E>,
    req: Request,
    slot: SecretRef,
    op: Op,
    vault: Result<&dyn credentials::Vault, Fault>,
    prompt: impl FnOnce(SecretRef, Change) -> Result<Option<credentials::Key>, Fault>,
) -> io::Result<()> {
    let timeout = socket.read_timeout()?;
    socket.set_read_timeout(Some(Duration::from_millis(1)))?;
    let trace = Trace::new(req.context, req.request);
    let outcome = vault.and_then(|vault| {
        run.credential(vault, slot, op, prompt, &mut || {
            settings::cancelled(socket, &req)
        })
    });
    socket.set_read_timeout(timeout)?;
    if outcome.is_err() {
        run.credential_review = None;
    }
    if op != Op::Show || outcome.is_err() {
        let change = outcome.as_ref().ok().and_then(|page| page.completed);
        let id = match change {
            Some(Change::Check { id }) => Some(id),
            _ => None,
        };
        trace.finish(
            &run.store,
            if change == Some(Change::Revoke) {
                Kind::Revoke
            } else {
                Kind::Credential
            },
            id,
            None,
            None,
            outcome.as_ref().err().copied().map(Reason::Credentials),
        );
    }
    // Never log the request, capability token, account, fingerprint, exception or output.
    let action = match op {
        Op::Show => "show",
        Op::Review { .. } => "preview",
        Op::Confirm { .. } => "confirm",
    };
    eprintln!(
        "{}",
        serde_json::json!({
            "event":"credential","at":now(),"request":req.request,"action":action,
            "slot":slot, "failure":outcome.as_ref().err(),
            "completed":outcome.as_ref().ok().and_then(|page|page.completed),
        })
    );
    ipc::send(
        socket,
        &Snapshot {
            request: req.request,
            generation: req.generation,
            seq: req.after,
            done: true,
            credential: Some(outcome),
            ..Default::default()
        },
    )
}

pub(super) fn panel(ui: &mut Ui<'_>, page: &Result<Page, Fault>) -> Option<Action> {
    ui.heading("Credentials");
    let page = match page {
        Ok(page) => page,
        Err(problem) => {
            ui.text(match problem {
                Fault::Locked => {
                    "Keychain unavailable. Unlock the default Keychain and check access."
                }
                Fault::Missing => "No key is stored for this workspace and purpose.",
                Fault::Invalid => "Invalid key format. Use a dedicated Anthropic API key.",
                Fault::Cancelled => "Cancelled. Review again before continuing.",
                Fault::Stale => "This approval expired or the key changed. Review again.",
                Fault::Denied => "Check the original sandbox, template and offline policy.",
                Fault::Unavailable => "Check the local engine and Keychain before retrying.",
            });
            return ui
                .button("Back to sandboxes")
                .outline()
                .clicked()
                .then_some(Action::Refresh);
        }
    };
    let slot = page.slot;
    let mut action = None;
    let select = |slot| Action::Credential { slot, op: Op::Show };
    let review = |change| Action::Credential {
        slot,
        op: Op::Review { change },
    };
    ui.row().gap(8).children(|ui| {
        for name in [Workspace::Studio, Workspace::Scratch] {
            if super::settings::choice(ui, &format!("{name:?}"), slot.workspace() == name) {
                action = Some(select(SecretRef::new(name, slot.purpose())));
            }
        }
        for (purpose, label) in [
            (Purpose::Api, "Independent API"),
            (Purpose::Code, "Claude Code key"),
        ] {
            if super::settings::choice(ui, label, slot.purpose() == purpose) {
                action = Some(select(SecretRef::new(slot.workspace(), purpose)));
            }
        }
    });
    ui.text("Anthropic API key · macOS Keychain · Paid messages require approval")
        .font_medium();
    ui.text(match page.status {
        Status::Missing => "No key stored".to_string(),
        Status::Invalid => "Invalid key format · Replace or revoke".to_string(),
        Status::Ready([a, b, c, d]) => {
            format!("Fingerprint · SHA-256 · •••• {a:02x}{b:02x}{c:02x}{d:02x}")
        }
    })
    .mono();
    ui.text("Subscription logins, proxy passwords and SSH identities stay separate.")
        .text_sm()
        .muted();
    if let Some(change) = page.completed {
        ui.text(match change {
            Change::Add => "Stored in Keychain. No sandbox received a key.",
            Change::Replace => "Replaced for future sessions. Revoke the old key at the provider.",
            Change::Revoke => "Removed locally. Revoke the key at the provider as well.",
            Change::Check { .. } => "Offline delivery verified. Provider access remains untested.",
        })
        .font_medium();
    }
    ui.separator();
    ui.text("Affected sandboxes and profiles").font_semibold();
    if page.affected.is_empty() {
        ui.text("No matching sandbox. Profiles never store keys.")
            .muted();
    }
    for impact in &page.affected {
        ui.text(format!(
            "{:?} · {:016x} · Profile r{}",
            slot.workspace(),
            impact.id,
            impact.profile
        ))
        .mono()
        .text_sm();
        if !impact.eligible {
            ui.text(if slot.purpose() == Purpose::Code {
                "Review paid access in Claude Code. Stop the session before revoking its key."
            } else {
                "Offline delivery needs fresh Development or Assistant compute. Review paid messages in Claude API."
            })
            .text_sm();
        }
    }
    if let Some((token, change)) = page.confirm {
        let (label, detail) = match change {
            Change::Add => (
                "Continue to Keychain",
                "Enter the key only in the native secure field. No automatic delivery.",
            ),
            Change::Replace => (
                "Confirm replacement",
                "New sessions use the replacement. Revoke the previous key at the provider.",
            ),
            Change::Revoke => (
                "Confirm revocation",
                "Future checks will fail. Local removal cannot cancel charges or revoke a provider key.",
            ),
            Change::Check { .. } => (
                "Allow offline delivery",
                "Same-privilege processes may read the key. One offline check only. No provider call.",
            ),
        };
        ui.text(detail).text_sm();
        ui.row().gap(8).children(|ui| {
            if ui.button(label).primary().clicked() {
                action = Some(Action::Credential {
                    slot,
                    op: Op::Confirm { token },
                });
            }
            if ui.button("Cancel").outline().clicked() {
                action = Some(select(slot));
            }
            ui.text("Review expires in 30 seconds").muted().text_sm();
        });
    } else {
        ui.row().gap(8).children(|ui| {
            if page.status == Status::Missing {
                if ui.button("Add key").primary().clicked() {
                    action = Some(review(Change::Add));
                }
            } else {
                if ui.button("Replace key").outline().clicked() {
                    action = Some(review(Change::Replace));
                }
                if ui.button("Review revocation").outline().clicked() {
                    action = Some(review(Change::Revoke));
                }
                if matches!(page.status, Status::Ready(_))
                    && let Some(item) = page.affected.iter().find(|i| i.eligible)
                    && ui.button("Review delivery").primary().clicked()
                {
                    action = Some(review(Change::Check { id: item.id }));
                }
            }
        });
    }
    if ui.button("Back to sandboxes").outline().clicked() {
        action = Some(Action::Refresh);
    }
    action
}
