//! Private host settings. Only public fingerprints and connection metadata enter the view.
use super::*;
use remote::{Fault, Op};

#[derive(Default)]
pub(super) struct State {
    pub active: u64,
    pub alias: String,
    editing: Option<u64>,
    form: remote::Draft,
    port: String,
    rejected_proxy: bool,
}

fn action(op: Op) -> Action {
    Action::Host { op }
}

fn hint(f: Fault) -> &'static str {
    match f {
        Fault::Invalid => {
            "Check alias, login, address, port and target proxy. No passwords or loopback proxies."
        }
        Fault::Changed => {
            "Identity changed. Verify the host key independently. A different engine needs a new alias."
        }
        Fault::Permission => {
            "Access denied. Check your SSH agent, Docker socket permissions and SSH forwarding policy."
        }
        Fault::Timeout => "Connection timed out. Check the link and reconnect before retrying.",
        Fault::Offline => "Host unreachable. Check the address and SSH service.",
        Fault::Incompatible => {
            "Requires Ed25519, Linux ARM64, Python 3.10+ and Docker API 1.41 or newer."
        }
        Fault::Cancelled => "Host check cancelled. No connection or host changes were saved.",
        Fault::Isolation => {
            "Host connected. Check read-only storage, cgroup v2 limits and a loopback-only guest network."
        }
        Fault::MissingImage => {
            "Development image unavailable by the pinned config ID. Check the installed build and image store."
        }
        Fault::Stale => {
            "Connection interrupted. Results are unknown. Reconnect to query existing work."
        }
        Fault::Conflict => {
            "Refresh the host list. Use unique names and switch to Local before editing."
        }
        Fault::Storage => "Cannot verify the private journal. Preserve it for recovery.",
        Fault::Protocol => "Unexpected reply. Check the target configuration.",
    }
}

impl State {
    pub fn draft(&self) -> remote::Draft {
        remote::Draft {
            port: self.port.parse().unwrap_or(0),
            ..self.form.clone()
        }
    }
    pub fn accept(&mut self, page: &remote::Page) {
        self.active = page.active;
        self.alias = page.alias.clone();
        if page.fault.is_none() {
            self.discard();
        }
    }

    pub(super) fn discard(&mut self) {
        self.editing = None;
        self.rejected_proxy = false;
        self.port.clear();
        self.form = remote::Draft::default();
    }

    pub(super) fn edit(&mut self, id: u64, draft: remote::Draft) {
        self.editing = Some(id);
        self.rejected_proxy = false;
        self.port = draft.port.to_string();
        self.form = draft;
    }

    fn fields(&mut self, ui: &mut Ui<'_>, id: u64) -> Option<Action> {
        ui.heading(if id == 0 {
            "Add SSH host"
        } else {
            "Edit SSH host"
        });
        for (label, field, max) in [
            ("Alias", &mut self.form.alias, 18),
            ("SSH host or IP", &mut self.form.host, 180),
            ("Port", &mut self.port, 5),
            ("SSH user", &mut self.form.user, 32),
        ] {
            ui.row().w_fill().gap(12).items_center().children(|ui| {
                ui.text(label).font_medium();
                ui.text_input(field).aria_label(label).max_length(max);
            });
        }
        if !settings::proxy_input(ui, "Target HTTP proxy", &mut self.form.proxy, 207) {
            self.rejected_proxy = true;
        } else if !self.form.proxy.is_empty() {
            self.rejected_proxy = false;
        }
        ui.text("Leave proxy blank for direct checks. Use http://host:port without credentials.");
        ui.text("Use a trusted Linux ARM64 host. Docker access can grant full control of it.")
            .font_medium();
        ui.text("SSH agent only · No agent forwarding · /var/run/docker.sock")
            .muted();
        if self.rejected_proxy {
            ui.text("Proxy address cleared. Enter a host and port without credentials.")
                .text_sm();
            if ui.button("Use direct checks").small().outline().clicked() {
                self.rejected_proxy = false;
            }
        } else if let Some(hint) = self.draft().field_error() {
            ui.text(hint).text_sm();
        } else if ui.button("Review host key").primary().clicked() {
            return Some(action(Op::Review { id }));
        }
        if ui.button("Cancel").outline().clicked() {
            self.editing = None;
            return Some(action(Op::List));
        }
        None
    }

    pub fn panel(&mut self, ui: &mut Ui<'_>, page: &remote::Page, pending: bool) -> Option<Action> {
        let mut open = false;
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.heading("Execution hosts");
                open = !pending
                    && self.editing.is_none()
                    && page.draft.is_none()
                    && ui.button("Diagnostics").outline().clicked();
            });
        if pending {
            ui.text("Waiting for the controller…");
            return None;
        }
        if open {
            return Some(diagnostics::open(0));
        }
        if let Some(f) = page.fault {
            ui.text(hint(f)).font_medium();
        }
        if page.stale {
            ui.text("Stale · Reconnect to check the last operation. No automatic replay.")
                .font_medium();
        }
        if let Some(id) = self.editing {
            return self.fields(ui, id);
        }
        if let Some(d) = &page.draft {
            let id = page.selected;
            ui.text(format!(
                "{}   ·   {}@{}   ·   port {}",
                d.alias, d.user, d.host, d.port
            ))
            .font_medium();
            ui.text(format!(
                "Model check   ·   {}",
                if d.proxy.is_empty() {
                    "Direct"
                } else {
                    &d.proxy
                }
            ))
            .muted();
            if !page.previous.is_empty() && page.pin != page.previous {
                ui.text("Host key changed. Verify the replacement before continuing.");
                ui.text(format!("Old   {}", page.previous)).mono();
            }
            ui.text(format!("Ed25519   {}", page.pin)).mono().text_sm();
            if let Some(token) = page.token {
                if page.removing {
                    ui.text("Removing this alias leaves all remote tasks and files in place.");
                    ui.text("Restore the saved identity here, then reconnect to inspect results.");
                    owned(ui, page);
                } else {
                    ui.text("Compare this fingerprint with the server console or administrator.");
                    ui.text("Only confirm after an independent match. SSH access starts on Test or Use.");
                }
                if ui
                    .button(if page.removing {
                        "Remove alias only"
                    } else {
                        "Confirm verified key"
                    })
                    .primary()
                    .clicked()
                {
                    return Some(action(Op::Confirm { token }));
                }
            } else if page.removed {
                ui.text("Saved for recovery. Restoring does not start a connection.");
                if ui.button("Restore alias").clicked() {
                    return Some(action(Op::Restore { id }));
                }
            } else {
                if let Some(v) = &page.version {
                    ui.text(format!(
                        "Verified   ·   {v}   ·   Python 3.10+   ·   Development"
                    ));
                }
                if page.verified_limits {
                    ui.text(
                        "Verified · Loopback only · Read-only root · CPU, memory and PID limits",
                    )
                    .text_sm();
                }
                if let Some(r) = &page.probe {
                    ui.text(format!(
                        "Target check   ·   {:?}   ·   HTTP {}",
                        r.code,
                        r.status.map_or_else(|| "—".into(), |s| s.to_string())
                    ));
                    let dns = if d.proxy.is_empty() {
                        "Host resolves model"
                    } else {
                        "Host resolves proxy · Proxy resolves model"
                    };
                    ui.text(format!("{dns} · Guest offline · Account unchecked"))
                        .text_sm();
                    if let network::Finding::Failure(reason) = r.code {
                        let hint = match reason {
                            network::Problem::ProxyAuthRequired => {
                                "HTTP 407 · Host checks cannot use Mac proxy credentials."
                            }
                            network::Problem::AddressDenied => {
                                "Remote DNS resolved to a loopback or unspecified address."
                            }
                            other => other.hint(),
                        };
                        if let Some(stage) = r.failed {
                            ui.text(format!("{stage:?} · {hint}")).text_sm();
                        } else {
                            ui.text(hint).text_sm();
                        }
                    }
                }
                ui.text("Test runs an offline disposable container without project mounts. Use connects without testing limits.").text_sm().muted();
                let mut next = None;
                ui.row().gap(8).children(|ui| {
                    if ui.button("Test host").outline().clicked() {
                        next = Some(action(Op::Test { id }))
                    }
                    if ui
                        .button(if id == self.active {
                            "Reconnect"
                        } else {
                            "Use host"
                        })
                        .primary()
                        .clicked()
                    {
                        next = Some(action(Op::Use { id }))
                    }
                    if id != self.active && ui.button("Edit").outline().clicked() {
                        self.edit(id, d.clone());
                    }
                    if ui.button("Review removal").outline().clicked() {
                        next = Some(action(Op::Remove { id }))
                    }
                });
                if next.is_some() {
                    return next;
                }
                if id == self.active && !page.stale {
                    ui.text(
                        "One GET from this host to api.anthropic.com/v1/models · No key or prompt.",
                    );
                    if ui
                        .button("Check model access from host")
                        .outline()
                        .clicked()
                    {
                        return Some(action(Op::Probe { id }));
                    }
                    if ui.button("Open sandboxes").primary().clicked() {
                        return Some(Action::Refresh);
                    }
                }
                owned(ui, page);
            }
            if ui.button("All hosts").outline().clicked() {
                return Some(action(Op::List));
            }
        } else {
            ui.text("Switching keeps running tasks on their original host.")
                .muted();
            if self.active != 0 && ui.button("Use Local").outline().clicked() {
                return Some(action(Op::Local));
            }
            for (id, name, removed) in &page.list {
                let status = if *removed {
                    "Removed · Recover"
                } else if *id == self.active {
                    "Selected"
                } else {
                    "SSH"
                };
                if ui
                    .button(format!("{name}   ·   {status}"))
                    .outline()
                    .clicked()
                {
                    return Some(action(Op::Inspect { id: *id }));
                }
            }
            if page.list.len() < 8 && ui.button("Add SSH host").primary().clicked() {
                self.edit(
                    0,
                    remote::Draft {
                        port: 22,
                        ..Default::default()
                    },
                );
            }
            if !page.stale && ui.button("Open sandboxes").outline().clicked() {
                return Some(Action::Refresh);
            }
        }
        None
    }
}
fn owned(ui: &mut Ui<'_>, page: &remote::Page) {
    ui.text(format!(
        "Last known resources   ·   {}",
        page.resources.len()
    ))
    .muted();
    for (id, phase) in &page.resources {
        ui.text(format!("{id:016x}   {phase:?}")).mono().text_sm();
    }
}

#[cfg(test)]
pub(in crate::local) fn exercise_hosts(d: remote::Draft, pin: &str) {
    use crate::tests::{click, visible};
    let base = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(
        &base.path().join("controller"),
        crate::local::tests::Fake::default(),
    )
    .unwrap();
    let (view, server) = UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut client = Client::new(view).unwrap();
    let mut ctx = cpui::Context::new(theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    let mut last = 0;
    client.send(Action::Refresh).unwrap();
    serve(&server, &mut run, 0, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    let local = client.state.generation;
    macro_rules! press {
        ($button:expr) => {{
            assert!(visible(&ctx, $button), "{}", $button);
            click(&mut ctx, &mut target, &mut client, $button);
            serve(&server, &mut run, 0, &mut last).unwrap();
            ctx.frame(&mut target, &mut client);
        }};
    }
    press!("Hosts");
    click(&mut ctx, &mut target, &mut client, "Add SSH host");
    client.targets.edit(0, d);
    ctx.frame(&mut target, &mut client);
    press!("Review host key");
    assert_eq!(client.state.hosts.as_ref().unwrap().pin, pin);
    press!("Confirm verified key");
    press!("Lab   ·   SSH");
    press!("Use host");
    assert_ne!(local, client.state.generation);
    press!("Open sandboxes");
    assert!(visible(&ctx, "SSH sandboxes"));
    assert!(!visible(&ctx, "Credentials"));
    assert!(!visible(&ctx, "Network settings"));
    run.hosts.interrupt();
    notify_disconnect(&server, &mut run).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(client.state.hosts.as_ref().unwrap().stale);
    press!("Lab   ·   Selected");
    press!("Reconnect");
    assert!(!client.state.hosts.as_ref().unwrap().stale);
    press!("All hosts");
    press!("Use Local");
    assert_eq!(local, client.state.generation);
    press!("Lab   ·   SSH");
    click(&mut ctx, &mut target, &mut client, "Edit");
    assert!(client.targets.editing.is_some());
    client.targets.form.alias = "Build".into();
    press!("Review host key");
    press!("Confirm verified key");
    press!("Build   ·   SSH");
    press!("Review removal");
    press!("Remove alias only");
    press!("Build   ·   Removed · Recover");
    press!("Restore alias");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::tests::Fake;
    use crate::tests::{click, visible};

    #[test]
    fn settings_are_explicit_and_context_bound() {
        let base = tempfile::tempdir().unwrap();
        let mut run = Runtime::open(&base.path().join("controller"), Fake::default()).unwrap();
        let (view, server) = UnixDatagram::pair().unwrap();
        let mut client = Client::new(view).unwrap();
        let mut ctx = cpui::Context::new(theme());
        let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
        let mut last = 0;
        client.send(Action::Refresh).unwrap();
        serve(&server, &mut run, 0, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        click(&mut ctx, &mut target, &mut client, "Hosts");
        serve(&server, &mut run, 0, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        click(&mut ctx, &mut target, &mut client, "Add SSH host");
        assert!(!visible(&ctx, "Review host key"));
        // A forged submission must also fail when it skips the form guard.
        client.send(action(Op::Review { id: 0 })).unwrap();
        serve(&server, &mut run, 0, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, hint(Fault::Invalid)));
        click(&mut ctx, &mut target, &mut client, "Cancel");
        serve(&server, &mut run, 0, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        client.targets.active = 99;
        client
            .send(Action::Create {
                profile: 0,
                id: 6,
                name: Workspace::Studio,
                template: Template::Dev,
            })
            .unwrap();
        serve(&server, &mut run, 0, &mut last).unwrap();
        client.receive().unwrap();
        assert!(run.book.items.is_empty());
        assert_eq!(
            client.state.hosts.as_ref().unwrap().fault,
            Some(Fault::Conflict)
        );
        assert_eq!(client.targets.active, 0);
    }

    #[test]
    fn full_host_review_fits_one_datagram() {
        let id = u64::MAX;
        let draft = remote::Draft {
            alias: "a".repeat(18),
            user: "b".repeat(32),
            host: "c".repeat(180),
            port: 65535,
            proxy: format!("http://{l}.{l}.{l}.abc:1234", l = "d".repeat(63)),
        };
        assert_eq!(draft.proxy.len(), 207);
        let hosts = remote::Page {
            active: id,
            alias: draft.alias.clone(),
            selected: id,
            draft: Some(draft),
            resources: vec![(id, Phase::CleanupRequired); 12],
            pin: "e".repeat(50),
            previous: "f".repeat(50),
            token: Some(id),
            ..Default::default()
        };
        let msg = Snapshot {
            hosts: Some(hosts),
            request: id,
            generation: id,
            seq: id,
            done: true,
            ..Default::default()
        };
        let size = serde_json::to_vec(&msg).unwrap().len();
        assert!(size <= 2048, "{size}");
        let (a, b) = UnixDatagram::pair().unwrap();
        ipc::send(&a, &msg).unwrap();
        ipc::receive::<Snapshot>(&b).unwrap();
    }
}
