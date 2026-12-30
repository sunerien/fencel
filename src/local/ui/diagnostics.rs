//! Diagnostics use the same private request, context and revision as the dashboard.
use super::*;
use doctor::{Op, Page, Status};
pub(super) fn open(revision: u8) -> Action {
    Action::Doctor {
        op: Op::Check {
            revision,
            deep: false,
        },
    }
}
pub(super) fn clean(req: &Request) -> bool {
    req.message.is_none() && req.payload.is_none() && req.host.is_none() && req.draft.is_none()
}
fn respond(
    socket: &UnixDatagram,
    req: &Request,
    check: impl FnOnce(&mut dyn FnMut() -> bool) -> Result<Page, Code>,
) -> io::Result<()> {
    let timeout = socket.read_timeout()?;
    socket.set_read_timeout(Some(Duration::from_millis(1)))?;
    let result = check(&mut || settings::cancelled(socket, req));
    socket.set_read_timeout(timeout)?;
    let msg = Snapshot {
        generation: req.generation,
        seq: req.after,
        request: req.request,
        done: true,
        diagnostics: Some(result),
        ..Snapshot::default()
    };
    ipc::send(socket, &msg)
}
pub(super) fn reply<E: Engine>(
    socket: &UnixDatagram,
    run: &mut Runtime<E>,
    req: Request,
    stale: bool,
    op: Op,
) -> io::Result<()> {
    clear_reviews(run);
    respond(socket, &req, |cancel| {
        run.diagnostics(req.context, stale, op, cancel)
    })
}

// Never fall back to a different engine, or make lifecycle actions available without a journal.
#[derive(Default)]
pub(super) struct Startup {
    service: doctor::Service,
    store: Option<Store>,
}
impl Startup {
    pub fn serve(
        &mut self,
        socket: &UnixDatagram,
        grant: u64,
        last: &mut u64,
        root: &Path,
        error: Code,
    ) -> io::Result<()> {
        let mut buf = [0; crate::control::MAX_FRAME + 1];
        let n = socket.recv(&mut buf)?;
        if n == buf.len() || !crate::domain::is_object(&buf[..n]) {
            return Ok(());
        }
        let Ok(req) = serde_json::from_slice::<Request>(&buf[..n]) else {
            return Ok(());
        };
        if req.grant != grant
            || req.version != VERSION
            || req.request <= *last
            || req.context != 0
            || req.generation != 0
            || req.after != 0
            || !clean(&req)
        {
            return Ok(());
        }
        *last = req.request;
        respond(socket, &req, |cancel| {
            let op = match req.action {
                Action::Refresh
                | Action::Doctor {
                    op:
                        Op::Check {
                            deep: false,
                            revision: 0,
                        },
                } => {
                    self.service.startup(error, cancel);
                    Op::Check {
                        revision: 0,
                        deep: false,
                    }
                }
                Action::Doctor { op: Op::Preview } => {
                    if self.store.is_none() {
                        self.store = Some(Store::open(root)?)
                    }
                    Op::Preview
                }
                Action::Doctor {
                    op: op @ (Op::Export { .. } | Op::More { .. }),
                } => op,
                _ => return Err(Code::Denied),
            };
            self.service.page(op, self.store.as_ref())
        })
    }
}
pub(super) fn panel(ui: &mut Ui<'_>, page: &Result<Page, Code>) -> Option<Action> {
    ui.heading("Diagnostics");
    let p = match page {
        Ok(p) => p,
        Err(e) => {
            ui.text(format!(
                "{e:?} · Check the private history, disk space and review age. Keep the journal."
            ));
            return ui
                .button("Back")
                .outline()
                .clicked()
                .then_some(Action::Refresh);
        }
    };
    let mut action = None;
    let cmd = |op| Some(Action::Doctor { op });
    if p.startup {
        ui.text("Startup blocked · Reopen Fencel after correcting the problem.");
    }
    if p.exported {
        ui.heading("Report saved");
        ui.text(if p.context == 0 {
            "~/.fencel-local/diagnostics-v1.json".into()
        } else {
            format!(
                "~/.fencel-local/host-{:016x}/diagnostics-v1.json",
                p.context
            )
        })
        .mono();
    }
    if p.deep {
        ui.text("Connection test requested · no model authentication")
            .muted();
    }
    if p.token.is_some() {
        ui.text(format!(
            "Local JSON · {} checks and {} events · replaces the previous report",
            p.checks.0.len(),
            p.total
        ))
        .font_medium();
        ui.text(format!("Excluded · {}", doctor::OMITTED)).muted();
        ui.text("IDs and times can still identify activity. Review before sharing. No upload.")
            .muted();
    }
    ui.row().w_fill().gap(10).children(|ui| {
        if !p.startup && ui.button("Back").outline().clicked() {
            action = Some(Action::Refresh)
        }
        if ui.button("Check again").outline().clicked() {
            action = Some(open(p.revision))
        }
        if let Some(token) = p.token {
            if ui.button("Save locally").primary().clicked() {
                action = cmd(Op::Export { token })
            }
        } else if ui.button("Preview report").primary().clicked() {
            action = cmd(Op::Preview)
        }
    });
    let location = if p.context == 0 {
        "This Mac".to_string()
    } else {
        format!("SSH · {:016x}", p.context)
    };
    let seconds = p.timestamp / 1000;
    ui.text(format!(
        "{location}   /   r{}   /   Checked {:02}:{:02}:{:02} UTC",
        p.revision,
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    ))
    .mono()
    .muted();
    if let Some(id) = p.sandbox {
        ui.text(format!("Sampled sandbox {id:016x}")).mono();
    }
    if let Some(token) = p.token {
        if let Some((a, b)) = p.range {
            ui.text(format!("Events · {a} – {b} UTC ms")).font_medium();
        }
        ui.row().gap(10).children(|ui| {
            let n = doctor::PAGE as u8;
            if p.offset > 0 && ui.button("Newer").outline().clicked() {
                action = cmd(Op::More {
                    token,
                    offset: p.offset.saturating_sub(n),
                })
            }
            if p.offset + n < p.total && ui.button("Older").outline().clicked() {
                action = cmd(Op::More {
                    token,
                    offset: p.offset + n,
                })
            }
        });
        for e in &p.entries {
            ui.text(format!(
                "{}   {:?}   {:?}   {}   {} ms",
                e.timestamp,
                e.event,
                e.outcome,
                e.error_code
                    .map_or_else(|| "OK".to_owned(), |v| format!("{v:?}")),
                e.duration
            ))
            .font_medium();
            ui.text(format!(
                "Context {:016x} · request {} · revision {}",
                e.context_id,
                e.request_id,
                e.revision.map_or_else(|| "—".into(), |v| v.to_string())
            ))
            .muted();
            ui.text(format!(
                "Sandbox {} · session {}",
                e.sandbox_id
                    .map_or_else(|| "—".into(), |v| format!("{v:016x}")),
                e.session_id
                    .map_or_else(|| "—".into(), |v| format!("{v:016x}"))
            ))
            .mono();
        }
    } else if p.context == 0 && !p.startup {
        if p.can_test {
            ui.text("Optional GET api.anthropic.com/v1/models using the saved revision. No key or model call.");
            if ui.button("Test saved connection").outline().clicked() {
                action = cmd(Op::Check {
                    revision: p.revision,
                    deep: true,
                })
            }
        } else if ui
            .button("Choose connection in Network settings")
            .outline()
            .clicked()
        {
            action = Some(NetOp::load(p.revision))
        }
    } else if p.context != 0 && ui.button("Host connection settings").outline().clicked() {
        action = Some(Action::Host {
            op: remote::Op::List,
        })
    }
    let groups = [Status::Fail, Status::Warn, Status::Pass, Status::Skipped];
    ui.row().gap(18).children(|ui| {
        for status in groups {
            let count = p.checks.0.iter().filter(|r| r.status == status).count();
            let color = match status {
                Status::Fail if count != 0 => 0xa93228,
                Status::Warn if count != 0 => 0x86520c,
                Status::Pass if count != 0 => 0x11695d,
                _ => 0x53636a,
            };
            ui.text(format!("{count} {status:?}"))
                .font_semibold()
                .text_color(Color::hex(color));
        }
    });
    for status in groups {
        for r in p.checks.0.iter().filter(|r| r.status == status) {
            ui.column()
                .w_fill()
                .gap(5)
                .p(12)
                .bg(Color::hex(0xffffff))
                .rounded(10)
                .children(|ui| {
                    ui.text(format!(
                        "{:?}   /   {:?}   /   {:?}   ·   {} ms",
                        status, r.location, r.code, r.duration
                    ))
                    .font_medium();
                    ui.text(r.code.hint()).muted();
                });
        }
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn doctor_startup_rejects_mutations_and_supports_private_export() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let mut startup = Startup::default();
        let (server, view) = UnixDatagram::pair().unwrap();
        let mut client = Client::new(view).unwrap();
        let mut last = 0;
        let mut request = |client: &mut Client, action| {
            client.send(action).unwrap();
            startup
                .serve(&server, 0, &mut last, &root, Code::InvalidConfig)
                .unwrap();
            client.receive().unwrap();
        };
        request(&mut client, Action::Refresh);
        assert!(
            client
                .state
                .diagnostics
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .startup
        );
        request(&mut client, Action::Stop { id: 4 });
        assert!(matches!(client.state.diagnostics, Some(Err(Code::Denied))));
        assert!(!root.exists());
        request(&mut client, open(0));
        request(&mut client, Action::Doctor { op: Op::Preview });
        let token = client
            .state
            .diagnostics
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .token
            .unwrap();
        request(
            &mut client,
            Action::Doctor {
                op: Op::Export { token },
            },
        );
        assert!(root.join("diagnostics-v1.json").exists());
        assert!(!root.join("lifecycle.json").exists());
    }

    #[test]
    fn private_channel_accepts_exactly_the_protocol_budget_in_both_directions() {
        let (a, b) = channel().unwrap();
        for (sender, receiver) in [(&a, &b), (&b, &a)] {
            let valid = "x".repeat(crate::control::MAX_FRAME - 2);
            let oversized = format!("{valid}x");
            assert_eq!(
                ipc::send(sender, &oversized).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            ipc::send(sender, &valid).unwrap();
            assert_eq!(ipc::receive::<String>(receiver).unwrap(), valid);
        }
    }

    #[test]
    fn doctor_largest_preview_stays_in_one_datagram() {
        let mut page = Page {
            timestamp: u64::MAX,
            context: u64::MAX,
            token: Some(u64::MAX),
            range: Some((u64::MAX, u64::MAX)),
            sandbox: Some(u64::MAX),
            total: 64,
            ..Default::default()
        };
        page.checks = doctor::Checks::base(0, false);
        while page.checks.0.len() < 26 {
            page.checks.0.push(doctor::Check {
                location: doctor::Location::Engine,
                status: Status::Skipped,
                code: doctor::Finding::CredentialReference,
                duration: u64::MAX,
            })
        }
        page.entries = vec![
            events::Entry {
                context_id: u64::MAX,
                request_id: u64::MAX,
                sandbox_id: Some(u64::MAX),
                session_id: Some(u64::MAX),
                timestamp: u64::MAX,
                duration: u64::MAX,
                revision: Some(24),
                event: Kind::Disconnect,
                outcome: Status::Fail,
                error_code: Some(Reason::Network(network::Problem::ProxyAuthRequired))
            };
            doctor::PAGE
        ];
        let envelope = Snapshot {
            diagnostics: Some(Ok(page)),
            generation: u64::MAX,
            request: u64::MAX,
            seq: u64::MAX,
            ..Default::default()
        };
        let bytes = serde_json::to_vec(&envelope).unwrap();
        assert!(
            bytes.len() <= crate::control::MAX_FRAME,
            "{} bytes",
            bytes.len()
        );
        let (sender, receiver) = channel().unwrap();
        ipc::send(&sender, &envelope).unwrap();
        let result: Snapshot = ipc::receive(&receiver).unwrap();
        let preview = result.diagnostics.unwrap().unwrap();
        assert_eq!(preview.entries.len(), doctor::PAGE);
        assert_eq!(preview.checks.0.len(), 26);
    }
}
