//! A text terminal. Only deliberate user actions can send input or export text.
use super::*;
use execution::{Chunk, Fault, Frame, Op, Outcome, Page, Payload, Spec, State as Status};

#[derive(Default)]
struct Text(String);

fn safe(c: char) -> bool {
    !c.is_control()
        && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200e}'|'\u{200f}')
}

impl vte::Perform for Text {
    fn print(&mut self, c: char) {
        if safe(c) {
            self.0.push(c);
        }
    }
    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => self.0.push('\n'),
            b'\t' => self.0.push_str("    "),
            8 if !self.0.ends_with('\n') => {
                self.0.pop();
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Stream {
    parser: vte::Parser,
    screen: Option<vt100::Parser>,
    text: Text,
    cursor: u64,
    dropped: u64,
    trimmed: bool,
    expanded: bool,
}
impl Stream {
    fn append(&mut self, chunk: &Chunk) {
        let Ok(bytes) = chunk.bytes() else { return };
        if chunk.offset > self.cursor {
            self.dropped += chunk.offset - self.cursor;
            self.parser = vte::Parser::new();
            self.text.0.clear();
            if let Some(screen) = &mut self.screen {
                let (rows, cols) = screen.screen().size();
                *screen = vt100::Parser::new(rows, cols, 0);
            }
            self.cursor = chunk.offset;
        }
        // Mutation acknowledgements may overlap already displayed bytes.
        let Some(fresh) = bytes.get((self.cursor - chunk.offset) as usize..) else {
            return;
        };
        if let Some(screen) = &mut self.screen {
            screen.process(fresh);
            self.text.0 = screen.screen().contents();
            self.text.0.retain(|c| c == '\n' || safe(c));
        } else {
            self.parser.advance(&mut self.text, fresh);
        }
        self.cursor += fresh.len() as u64;
        let s = &mut self.text.0;
        if s.len() > 16384 {
            s.drain(..s.ceil_char_boundary(s.len() - 16384));
            self.trimmed = true;
        }
    }
    fn show(&mut self, ui: &mut Ui<'_>, label: &str, total: u64) {
        ui.row().w_fill().items_center().gap(12).children(|ui| {
            ui.text(label).font_semibold();
            ui.text(format!("{} / {total} bytes", self.cursor))
                .muted()
                .text_sm();
            if self.screen.is_none()
                && ui
                    .button(if self.expanded { "Tail" } else { "History" })
                    .small()
                    .outline()
                    .clicked()
            {
                self.expanded = !self.expanded;
            }
            if self.dropped > 0 || self.trimmed || total > 16384 {
                ui.text(format!("Truncated · {} skipped", self.dropped))
                    .text_sm();
            }
            if ui
                .button(format!("Copy {label}"))
                .small()
                .outline()
                .clicked()
            {
                ui.copy_text(&self.text.0)
            }
        });
        let s = &self.text.0;
        let tail = &s[s.ceil_char_boundary(s.len().saturating_sub(720))..];
        let start = tail.rmatch_indices('\n').nth(6).map_or(0, |(i, _)| i + 1);
        ui.column()
            .w_fill()
            .bg(Color::hex(0x142e32))
            .p(12)
            .children(|ui| {
                ui.text(if s.is_empty() {
                    "…"
                } else if self.screen.is_some() || self.expanded {
                    s
                } else {
                    &tail[start..]
                })
                .mono()
                .text_sm()
                .text_color(Color::hex(0xe0faf3));
            });
    }
}

#[derive(Default)]
pub(super) struct State {
    pub id: u64,
    pub code: bool,
    preference: String,
    pub polling: bool,
    pub payload: Option<Payload>,
    queued: Option<Action>,
    session: Option<u64>,
    out: Stream,
    err: Stream,
    argv: String,
    cwd: String,
    stdin: String,
    input: String,
    pty: bool,
    long: bool,
    warning: bool,
}

fn describe(result: Outcome) -> String {
    match result.state {
        Status::Exited if result.code == Some(0) => "Succeeded · exit 0".into(),
        Status::Exited => format!("Failed · exit {}", result.code.unwrap_or_default()),
        Status::Signalled => format!("Signal {}", result.signal.unwrap_or_default()),
        Status::Cancelled => "Cancelled".into(),
        Status::Missing => "Command not found".into(),
        Status::InvalidCwd => "Invalid working directory".into(),
        Status::Timeout => "Timed out".into(),
        Status::Running => "Running".into(),
        Status::Failed => "Launch failed".into(),
    }
}

impl State {
    pub fn failed(&mut self) {
        *self = Self {
            id: self.id,
            code: self.code,
            ..Default::default()
        };
    }
    pub fn accept(&mut self, page: &Page) {
        if let Page::Session {
            session,
            frame,
            size,
            ..
        } = page
        {
            if self.session != Some(*session) {
                // Never carry staged keystrokes or a queued mutation to
                // a different process, even on the same host.
                self.failed();
                if self.code {
                    self.out.screen = Some(vt100::Parser::default());
                }
                self.session = Some(*session);
            }
            if frame.result.state != Status::Running {
                self.input.clear();
                self.payload = None;
                if !matches!(
                    self.queued,
                    Some(Action::Refresh | Action::Execution { op: Op::List, .. })
                ) {
                    self.queued = None;
                }
            }
            // Use the acknowledged guest size, including on a fresh attachment.
            if let (Some(screen), Some((rows, cols))) = (&mut self.out.screen, *size)
                && let (Ok(rows), Ok(cols)) = (rows.try_into(), cols.try_into())
                && screen.screen().size() != (rows, cols)
            {
                screen.set_size(rows, cols);
            }
            self.out.append(&frame.out);
            self.err.append(&frame.err);
        } else {
            *self = Self {
                id: self.id,
                code: self.code,
                argv: r#"["pwd"]"#.into(),
                cwd: "/workspace".into(),
                ..Default::default()
            };
        }
    }

    fn stage(&mut self, text: String) {
        self.warning =
            text.len() > 800 || !text.chars().all(safe) || self.code && api::credential_like(&text);
        if self.warning {
            self.input.clear()
        } else {
            self.input = text
        }
    }

    fn form(&mut self, ui: &mut Ui<'_>) -> Option<Op> {
        let mut choice = None;
        ui.text("Direct argv · JSON array").font_semibold();
        ui.text_input(&mut self.argv)
            .aria_label("Arguments")
            .max_length(1024);
        ui.row().w_fill().items_center().gap(10).children(|ui| {
            ui.text("Directory");
            ui.text_input(&mut self.cwd)
                .aria_label("Directory")
                .max_length(256);
            if ui
                .button(if self.long { "600 s" } else { "60 s" })
                .outline()
                .small()
                .clicked()
            {
                self.long = !self.long
            }
            if ui
                .button(if self.pty {
                    "PTY · merged"
                } else {
                    "Separate streams"
                })
                .outline()
                .small()
                .clicked()
            {
                self.pty = !self.pty
            }
        });
        if !self.pty {
            ui.text_input(&mut self.stdin)
                .aria_label("Standard input")
                .placeholder("Optional stdin · closes after delivery")
                .max_length(800);
        }
        ui.text("Keep secrets out of commands. Running code disables key checks here.")
            .text_sm()
            .muted();
        ui.row().gap(10).children(|ui| {
            let run = ui.button("Run command").clicked();
            let shell = ui.button("Open shell").outline().clicked();
            if run || shell {
                let argv = if shell {
                    vec!["/bin/sh".into(), "-i".into()]
                } else {
                    serde_json::from_str(&self.argv).unwrap_or_default()
                };
                let pty = self.pty || shell;
                let spec = Spec {
                    argv,
                    pty,
                    rows: 24,
                    cols: 80,
                    cwd: self.cwd.clone(),
                    stdin: if pty {
                        String::new()
                    } else {
                        self.stdin.clone()
                    },
                    timeout: if self.long { 600 } else { 60 },
                };
                if let Ok(session) = random()
                    && spec.validate().is_ok()
                {
                    self.payload = Some(Payload::Start(spec));
                    choice = Some(Op::Start { session });
                } else {
                    self.warning = true;
                }
            }
        });
        choice
    }

    fn session(&mut self, ui: &mut Ui<'_>, session: u64, pty: bool, frame: &Frame) -> Option<Op> {
        let mut op = None;
        let seq = frame.seq.saturating_add(1);
        let running = frame.result.state == Status::Running;
        ui.row().gap(12).items_center().children(|ui| {
            ui.text(format!("{session:016x}")).mono().text_sm();
            ui.text(describe(frame.result)).font_semibold();
            if running && ui.button("Cancel process").small().outline().clicked() {
                op = Some(Op::Cancel { session, seq })
            }
        });
        if self.code {
            ui.text(if running {
                "Paid Code session · Review trust and file prompts. Use Send, then Enter. Only use the temporary key."
            } else {
                "Process status only. Check the terminal for model errors and any partial work."
            }).muted().text_sm();
        }
        if running && pty {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text_input(&mut self.input)
                    .aria_label("Terminal input")
                    .placeholder("Review text before sending")
                    .max_length(800);
                if ui.button("Paste").small().outline().clicked()
                    && let Some(s) = ui.clipboard_text()
                {
                    self.stage(s)
                }
                let send = ui.button("Send").small().outline().clicked();
                let enter = ui
                    .button("Enter")
                    .small()
                    .disabled(self.code && !self.input.is_empty())
                    .clicked();
                if send || enter {
                    if self.input.len() + usize::from(enter) > 800
                        || !self.input.chars().all(safe)
                        || self.code && api::credential_like(&self.input)
                        || (!enter && self.input.is_empty())
                    {
                        self.warning = true;
                    } else {
                        self.warning = false;
                        let mut s = std::mem::take(&mut self.input);
                        if enter {
                            s.push(if self.code { '\r' } else { '\n' })
                        }
                        self.payload = Some(Payload::Input(s));
                        op = Some(Op::Input { session, seq });
                    }
                }
            });
            ui.row().gap(8).children(|ui| {
                for (label, c) in [
                    ("Ctrl-C", "\x03"),
                    ("Ctrl-D", "\x04"),
                    ("Ctrl-L", "\x0c"),
                    ("Tab", "\t"),
                    ("Esc", "\x1b"),
                    ("⌫", "\x7f"),
                    ("↑", "\x1b[A"),
                    ("↓", "\x1b[B"),
                ] {
                    if ui.button(label).small().outline().clicked() {
                        self.payload = Some(Payload::Input(c.into()));
                        op = Some(Op::Input { session, seq });
                    }
                }
            });
            ui.row().gap(8).children(|ui| {
                for (rows, cols) in [(24, 80), (36, 120), (48, 160)] {
                    if ui
                        .button(format!("{cols} × {rows}"))
                        .small()
                        .outline()
                        .clicked()
                    {
                        op = Some(Op::Resize {
                            session,
                            seq,
                            rows,
                            cols,
                        })
                    }
                }
            });
        }
        self.out
            .show(ui, if pty { "PTY" } else { "stdout" }, frame.out.total);
        if !pty {
            self.err.show(ui, "stderr", frame.err.total)
        }
        op
    }

    pub fn panel(
        &mut self,
        ui: &mut Ui<'_>,
        page: &Result<Page, Fault>,
        pending: bool,
        elapsed: Duration,
        disconnected: bool,
    ) -> Option<Action> {
        let mut action = None;
        let id = self.id;
        let exec = |op| Action::Execution { id, op };
        ui.row().w_fill().gap(16).items_center().children(|ui| {
            ui.heading(if self.code { "Claude Code" } else { "Terminal" });
            ui.text(format!("{id:016x}")).mono().text_sm().muted();
            if ui.button("Sessions").outline().small().clicked() {
                action = Some(exec(Op::List))
            }
            if ui.button("Detach").outline().small().clicked() {
                action = Some(Action::Refresh)
            }
        });
        if disconnected {
            ui.text("Connection lost. Inspect sessions before sending more input.");
            self.queued = None;
            self.payload = None;
            return action;
        }
        if pending && !self.polling {
            ui.text("Waiting for the sandbox…");
            return None;
        }
        if !pending && self.queued.is_some() {
            return self.queued.take();
        }
        if self.queued.is_some() {
            ui.text("Waiting for the current request…");
            return None;
        }
        let mut op = None;
        match page {
            Err(fault) => {
                ui.text(match fault {
                    Fault::Key => "Check the workspace Code key and unlock Keychain.",
                    Fault::Installation => {
                        "Check the assistant image, isolation and writable workspace."
                    }
                    Fault::Busy => {
                        "Buffer or session limit reached. Inspect sessions before retrying."
                    }
                    Fault::Conflict => "Sequence conflict. Reopen the session to check what ran.",
                    Fault::Denied => "Check the original running sandbox and its permissions.",
                    Fault::Missing => "Session unavailable. No command was replayed.",
                    Fault::Unavailable => {
                        "Service unavailable. Check sessions or recreate a legacy sandbox."
                    }
                    Fault::Invalid => "Invalid request or response. Nothing was retried.",
                });
            }
            Ok(Page::Code { workspace, review }) => {
                ui.text(format!(
                    "{workspace:?} · Claude Code {} · API key only · No subscription, OAuth or SSH",
                    crate::domain::CATALOG.claude.version
                ))
                .font_semibold();
                ui.text("Fresh HOME · Container isolation only · No nested sandbox or host configuration").text_sm();
                ui.text("Paid access uses the Code key. Workspace tools can send code and results. Never paste a key.").text_sm();
                if let Some((session, language, hash)) = review {
                    ui.text(format!(
                        "Code key {:02x}{:02x}{:02x}{:02x} · Language {language:?}",
                        hash[0], hash[1], hash[2], hash[3]
                    ))
                    .mono();
                    ui.text("Allow the agent and workspace processes to send code and tool results to api.anthropic.com?").font_medium();
                    ui.text(
                        "Up to 8 paid Messages requests in 10 minutes. Model and cost may vary.",
                    )
                    .text_sm();
                    ui.text("Review expires in 30s. Closing the window keeps access active. Cancel or stop to end it.")
                        .text_sm();
                    if ui.button("Approve paid session").primary().clicked() {
                        op = Some(Op::StartCode { session: *session })
                    }
                } else {
                    ui.text(
                        "Optional settings import · Only English or Chinese language is allowed",
                    )
                    .text_sm();
                    ui.text_input(&mut self.preference)
                        .aria_label("Language JSON")
                        .placeholder(r#"{"language":"English"}"#)
                        .max_length(80);
                    if ui.button("Review Claude Code").primary().clicked() {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Settings {
                            language: execution::Language,
                        }
                        let language = if self.preference.is_empty() {
                            Some(execution::Language::Default)
                        } else {
                            serde_json::from_str::<Settings>(&self.preference)
                                .ok()
                                .map(|s| s.language)
                                .filter(|l| *l != execution::Language::Default)
                        };
                        self.warning = language.is_none();
                        op = language.map(|language| Op::ReviewCode { language });
                    }
                }
            }
            Ok(Page::Archive { record }) => {
                ui.text(format!("Session {:016x}", record.session)).mono();
                ui.text(
                    record
                        .result
                        .filter(|r| r.ended.is_some())
                        .map(describe)
                        .unwrap_or("Final status unknown".into()),
                );
                ui.text(format!(
                    "Last recorded bytes {:?} · truncated {:?} · output expired",
                    record.totals, record.truncated
                ));
            }
            Ok(Page::List(running, entries)) => {
                if self.code && *running {
                    ui.text(
                        "One launch per sandbox. Open the existing session to inspect or reattach.",
                    );
                } else if *running {
                    op = self.form(ui);
                } else {
                    ui.text("Sandbox offline · only recorded outcomes are available.");
                }
                if !entries.is_empty() {
                    ui.text("Recent sessions · last observed").font_semibold();
                }
                for &(session, pty, state) in entries {
                    let mode = if pty { "PTY" } else { "Exec" };
                    if ui
                        .button(format!(
                            "{session:016x} · {mode} · {}",
                            state.map_or("Unknown".into(), |s| format!("{s:?}"))
                        ))
                        .outline()
                        .small()
                        .clicked()
                    {
                        op = Some(Op::Read {
                            session,
                            out: 0,
                            err: 0,
                        });
                    }
                }
            }
            Ok(Page::Session {
                session,
                pty,
                frame,
                ..
            }) => {
                op = self.session(ui, *session, *pty, frame);
                if op.is_none()
                    && !pending
                    && (self.out.cursor < frame.out.total || elapsed >= Duration::from_millis(250))
                    && (frame.result.state == Status::Running
                        || self.out.cursor < frame.out.total
                        || self.err.cursor < frame.err.total)
                {
                    op = Some(Op::Read {
                        session: *session,
                        out: self.out.cursor,
                        err: self.err.cursor,
                    });
                }
            }
        }
        if self.warning && matches!(page, Ok(Page::Code { .. })) {
            ui.text("Only a language field with English or Chinese is accepted.");
        } else if self.warning {
            ui.text("Check argv, directory and size. Use one line of input up to 800 bytes.");
        }
        let choice = action.or(op.map(exec));
        if pending {
            self.queued = choice;
            None
        } else {
            choice
        }
    }
}
#[cfg(test)]
pub(in crate::local) fn exercise_terminal(run: &mut Runtime<Docker>) {
    use crate::tests::{click, visible};
    let (view, server) = UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut client = Client::new(view).unwrap();
    client.grant = 91;
    let mut last = 0;
    let mut ctx = cpui::Context::new(theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    client.send(Action::Refresh).unwrap();
    for label in [
        "Terminal",
        "Open shell",
        "120 × 36",
        "Enter",
        "Detach",
        "Terminal",
    ] {
        serve(&server, run, 91, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        if label == "Enter" {
            client
                .terminal
                .stage("stty size; printf '中文'; exit 7".into())
        }
        if label == "Detach" {
            assert!(client.terminal.session.is_some())
        }
        assert!(visible(&ctx, label), "{label}");
        click(&mut ctx, &mut target, &mut client, label);
    }
    serve(&server, run, 91, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    let Some(Ok(Page::List(true, list))) = &client.state.execution else {
        panic!()
    };
    assert_eq!(list.len(), 1);
    let (session, _, status) = list[0];
    click(
        &mut ctx,
        &mut target,
        &mut client,
        &format!("{session:016x} · PTY · {:?}", status.unwrap()),
    );
    serve(&server, run, 91, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(visible(&ctx, "Failed · exit 7"));
    assert!(client.terminal.out.text.0.contains("36 120"));
    assert!(client.terminal.out.text.0.contains("中文"));
    for tab in ["Files", "Events", "Terminal"] {
        click(&mut ctx, &mut target, &mut client, tab);
        serve(&server, run, 91, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
    }
    assert_eq!(client.terminal.session, Some(session));
    assert!(visible(&ctx, "Failed · exit 7"));
    assert!(client.terminal.out.text.0.contains("中文"));
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{click, visible};
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    #[test]
    fn code_composition_and_paste_require_explicit_input_and_follow_the_session() {
        let (view, server) = UnixDatagram::pair().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut client = Client::new(view).unwrap();
        let mut ctx = cpui::Context::new(theme());
        let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
        let session_page = |session, seq| Page::Session {
            session,
            pty: true,
            size: Some((24, 80)),
            frame: Frame {
                result: Outcome {
                    state: Status::Running,
                    started: 1,
                    ended: None,
                    signal: None,
                    code: None,
                },
                seq,
                out: Chunk::default(),
                err: Chunk::default(),
            },
        };
        client.terminal.id = 42;
        client.terminal.code = true;
        let page = session_page(19, 0);
        client.terminal.accept(&page);
        client.state.execution = Some(Ok(page));
        client.clock = Instant::now();
        ctx.frame(&mut target, &mut client);
        click(&mut ctx, &mut target, &mut client, "Terminal input");
        ctx.input.preedit = "zhong".into();
        ctx.input.preedit_cursor = Some((0, 5));
        assert!(ctx.frame(&mut target, &mut client).ime);
        assert!(client.terminal.input.is_empty() && !client.pending);
        ctx.input.preedit.clear();
        ctx.input.preedit_cursor = None;
        ctx.input.text.push_str("中文");
        ctx.frame(&mut target, &mut client);
        assert_eq!(client.terminal.input, "中文");
        assert!(!client.pending);
        click(&mut ctx, &mut target, &mut client, "Send");
        let q = ipc::receive::<Request>(&server).unwrap();
        assert_eq!(
            q.action,
            Action::Execution {
                id: 42,
                op: Op::Input {
                    session: 19,
                    seq: 1
                }
            }
        );
        assert!(matches!(q.payload,Some(Payload::Input(s)) if s=="中文"));
        ipc::send(
            &server,
            &Snapshot {
                request: q.request,
                done: true,
                execution: Some(Ok(session_page(19, 1))),
                ..Default::default()
            },
        )
        .unwrap();
        ctx.frame(&mut target, &mut client);
        click(&mut ctx, &mut target, &mut client, "Ctrl-C");
        let q = ipc::receive::<Request>(&server).unwrap();
        assert_eq!(
            q.action,
            Action::Execution {
                id: 42,
                op: Op::Input {
                    session: 19,
                    seq: 2
                }
            }
        );
        assert!(matches!(q.payload,Some(Payload::Input(s)) if s=="\x03"));
        ipc::send(
            &server,
            &Snapshot {
                request: q.request,
                done: true,
                execution: Some(Ok(session_page(19, 2))),
                ..Default::default()
            },
        )
        .unwrap();
        ctx.frame(&mut target, &mut client);
        click(&mut ctx, &mut target, &mut client, "120 × 36");
        let q = ipc::receive::<Request>(&server).unwrap();
        assert_eq!(
            q.action,
            Action::Execution {
                id: 42,
                op: Op::Resize {
                    session: 19,
                    seq: 3,
                    rows: 36,
                    cols: 120
                }
            }
        );
        assert!(q.payload.is_none());
        client.terminal.stage("paste\u{202e}txt".into());
        assert!(client.terminal.warning && client.terminal.input.is_empty());
        client.terminal.stage("粘贴".into());
        client.terminal.accept(&session_page(21, 0));
        assert!(client.terminal.input.is_empty());
    }

    #[test]
    fn failed_poll_preserves_target_and_discards_queued_input() {
        let (view, server) = UnixDatagram::pair().unwrap();
        let mut client = Client::new(view).unwrap();
        client
            .send(Action::Execution {
                id: 34,
                op: Op::Read {
                    session: 4,
                    out: 0,
                    err: 0,
                },
            })
            .unwrap();
        client.terminal.queued = Some(Action::Execution {
            id: 34,
            op: Op::Input { session: 4, seq: 1 },
        });
        client.terminal.payload = Some(Payload::Input("canary".into()));
        ipc::send(
            &server,
            &Snapshot {
                request: 1,
                done: true,
                execution: Some(Err(Fault::Unavailable)),
                ..Default::default()
            },
        )
        .unwrap();
        client.receive().unwrap();
        assert_eq!(client.terminal.id, 34);
        assert!(client.terminal.queued.is_none() && client.terminal.payload.is_none());
    }

    #[test]
    fn max_streams_fit_mac_datagrams() {
        let full = || Chunk {
            offset: u64::MAX - 384,
            total: u64::MAX,
            data: STANDARD.encode([255; 384]),
        };
        let page = Page::Session {
            session: u64::MAX,
            size: None,
            pty: false,
            frame: Frame {
                seq: u64::MAX,
                out: full(),
                err: full(),
                result: Outcome {
                    state: Status::Signalled,
                    started: u64::MAX,
                    ended: Some(u64::MAX),
                    signal: Some(9),
                    code: None,
                },
            },
        };
        let msg = Snapshot {
            request: u64::MAX,
            seq: u64::MAX,
            generation: u64::MAX,
            execution: Some(Ok(page)),
            done: true,
            ..Default::default()
        };
        assert!(serde_json::to_vec(&msg).unwrap().len() <= 2048);
        let (view, server) = UnixDatagram::pair().unwrap();
        ipc::send(&server, &msg).unwrap();
        ipc::receive::<Snapshot>(&view).unwrap();
    }

    #[test]
    fn split_unicode_and_clipboard_controls_stay_inert() {
        let mut view = Stream::default();
        for (i, byte) in "中文\x1b]52;c;SECRET\x07\x1b[31m!\u{202e}"
            .bytes()
            .enumerate()
        {
            view.append(&Chunk {
                offset: i as u64,
                total: i as u64 + 1,
                data: STANDARD.encode([byte]),
            });
        }
        assert_eq!(view.text.0, "中文!");
        view.append(&Chunk {
            offset: 20_000,
            total: 20_003,
            data: STANDARD.encode("new"),
        });
        assert_eq!(view.text.0, "new");
        assert!(view.dropped > 0);
    }

    #[test]
    fn terminal_input_is_staged_and_detach_does_not_cancel() {
        let (view, server) = UnixDatagram::pair().unwrap();
        let mut client = Client::new(view).unwrap();
        let mut ctx = cpui::Context::new(theme());
        let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        client.terminal.accept(&Page::List(true, vec![]));
        client.state.execution = Some(Ok(Page::List(true, vec![])));
        ctx.frame(&mut target, &mut client);
        click(&mut ctx, &mut target, &mut client, "Open shell");
        let req = ipc::receive::<Request>(&server).unwrap();
        assert!(matches!(req.payload,Some(Payload::Start(s)) if s.pty&&s.argv==["/bin/sh","-i"]));
        let Action::Execution {
            op: Op::Start { session },
            ..
        } = req.action
        else {
            panic!()
        };
        let reply = |request, seq, out| {
            let frame = Frame {
                result: Outcome {
                    state: Status::Running,
                    started: 1,
                    ended: None,
                    signal: None,
                    code: None,
                },
                seq,
                out,
                err: Chunk::default(),
            };
            ipc::send(
                &server,
                &Snapshot {
                    request,
                    done: true,
                    execution: Some(Ok(Page::Session {
                        session,
                        size: None,
                        pty: true,
                        frame,
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        };
        let finish_poll = |seq| {
            let poll = ipc::receive::<Request>(&server).unwrap();
            assert!(matches!(
                poll.action,
                Action::Execution {
                    op: Op::Read {
                        session: actual,
                        out: 6,
                        err: 0
                    },
                    ..
                } if actual==session
            ));
            assert!(poll.payload.is_none());
            reply(
                poll.request,
                seq,
                Chunk {
                    offset: 6,
                    total: 6,
                    data: String::new(),
                },
            );
        };
        let output = || Chunk {
            offset: 0,
            total: 6,
            data: STANDARD.encode("中文"),
        };
        reply(req.request, 4, output());
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, "Ctrl-C"));
        // Exercise a poll during copy even on fast machines. Keep its reply
        // in flight so the clipboard and input guarantees are tested separately.
        client.clock -= Duration::from_secs(1);
        let bounds = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| n.label() == Some("Copy PTY"))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        ctx.input.pointer = Some(((bounds.x0 + 5.) as f32, (bounds.y0 + 5.) as f32));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut client);
        ctx.input.released = true;
        ctx.input.down = false;
        assert_eq!(
            ctx.frame(&mut target, &mut client).clipboard.as_deref(),
            Some("中文")
        );
        assert_eq!(client.terminal.out.text.0, "中文");
        client.terminal.stage("hidden\ncommand".into());
        assert!(client.terminal.warning && client.terminal.input.is_empty());
        client.terminal.stage("粘贴".into());
        assert_eq!(client.terminal.input, "粘贴");
        assert!(client.pending && client.terminal.polling);
        assert!(client.terminal.queued.is_none() && client.terminal.payload.is_none());
        click(&mut ctx, &mut target, &mut client, "Enter");
        finish_poll(4);
        ctx.frame(&mut target, &mut client);
        let req = ipc::receive::<Request>(&server).unwrap();
        assert!(matches!(req.payload,Some(Payload::Input(s)) if s=="粘贴\n"));
        assert!(matches!(
            req.action,
            Action::Execution {
                op: Op::Input { session: actual, seq: 5 },
                ..
            } if actual==session
        ));
        reply(req.request, 5, output());
        ctx.frame(&mut target, &mut client);
        client.clock -= Duration::from_secs(1);
        ctx.frame(&mut target, &mut client);
        click(&mut ctx, &mut target, &mut client, "Detach");
        finish_poll(5);
        ctx.frame(&mut target, &mut client);
        assert_eq!(
            ipc::receive::<Request>(&server).unwrap().action,
            Action::Refresh
        );
    }
}

#[cfg(test)]
mod code_view {
    use super::*;
    use crate::tests::{click, visible};

    #[test]
    fn code_entry_requires_explicit_review_and_filters_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = Runtime::open(
            &dir.path().join("state"),
            crate::local::tests::Fake::default(),
        )
        .unwrap();
        run.code.key = Some(b"synthetic-code-secret".to_vec());
        let (view, server) = UnixDatagram::pair().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut client = Client::new(view).unwrap();
        client.grant = 22;
        let mut last = 0;
        let mut ctx = cpui::Context::new(theme());
        let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
        client.send(Action::Refresh).unwrap();
        for (label, request) in [
            ("Network settings", true),
            ("Direct", true),
            ("Claude Code", false),
            ("Save revision", false),
            ("Use for next sandbox", true),
            ("Assistant", true),
            ("Review sandbox", false),
            ("Create sandbox", true),
            ("Claude Code", true),
            ("Review Claude Code", true),
        ] {
            if request {
                serve(&server, &mut run, 22, &mut last).unwrap();
            }
            ctx.frame(&mut target, &mut client);
            assert!(visible(&ctx, label), "{label}");
            if label == "Review Claude Code" {
                assert!(client.terminal.code);
                assert!(!visible(&ctx, "Open shell") && !visible(&ctx, "Approve paid session"));
                client.terminal.preference = r#"{"language":"Chinese","hooks":{}}"#.into();
                click(&mut ctx, &mut target, &mut client, label);
                assert!(client.terminal.warning && !client.pending);
                client.terminal.preference = r#"{"language":"Chinese"}"#.into();
            }
            click(&mut ctx, &mut target, &mut client, label);
        }
        serve(&server, &mut run, 22, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, "Approve paid session"));
        assert!(matches!(
            client.state.execution,
            Some(Ok(Page::Code {
                review: Some((_, execution::Language::Chinese, _)),
                ..
            }))
        ));
        assert!(
            run.store
                .read_bounded(&execution::filename(client.terminal.id), 1)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn code_screen_keeps_dimensions_across_ring_loss() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        for (rows, cols) in [(36u16, 120u16), (48, 160)] {
            let size = (rows.try_into().unwrap(), cols.try_into().unwrap());
            let mut stream = Stream {
                screen: Some(vt100::Parser::new(size.0, size.1, 0)),
                ..Default::default()
            };
            let bytes = format!("\x1b[{rows};{}HAllow?", cols - 5);
            stream.append(&Chunk {
                offset: 4096,
                total: 20480,
                data: STANDARD.encode(bytes),
            });
            let screen = stream.screen.as_ref().unwrap().screen();
            assert_eq!(screen.size(), size);
            assert!(screen.contents().contains("Allow?"));
        }
    }

    #[test]
    fn code_screen_applies_native_cursor_motion_without_control_effects() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut stream = Stream {
            screen: Some(vt100::Parser::default()),
            ..Default::default()
        };
        let bytes = b"Trust\x1b[7Gfolder?\r\n> No\r\x1b[K> Yes\x1b]52;c;secret\x07";
        stream.append(&Chunk {
            offset: 0,
            total: bytes.len() as u64,
            data: STANDARD.encode(bytes),
        });
        assert_eq!(stream.text.0, "Trust folder?\n> Yes");
    }
}

#[cfg(test)]
pub(in crate::local) fn launch_code_view(run: &mut Runtime<Docker>) -> u64 {
    use crate::tests::{click, visible};
    let (view, server) = UnixDatagram::pair().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut client = Client::new(view).unwrap();
    client.grant = 22;
    let mut last = 0;
    let mut ctx = cpui::Context::new(theme());
    let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
    client.send(Action::Refresh).unwrap();
    for label in ["Claude Code", "Review Claude Code", "Approve paid session"] {
        serve(&server, run, 22, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, label));
        click(&mut ctx, &mut target, &mut client, label);
    }
    serve(&server, run, 22, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(visible(&ctx, "Cancel process"));
    assert!(client.terminal.out.screen.is_some());
    client.terminal.session.unwrap()
}
