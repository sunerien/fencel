//! Separate paid API flow. No links, Markdown execution, terminal or implicit context.
use super::*;
use api::{Draft, Fault, Op, Page, State};

pub(super) struct View {
    pub id: u64,
    pub draft: Draft,
    session: u64,
    text: String,
    invalid: bool,
    approved: Option<u64>,
    cancelling: bool,
    stop_after_read: Option<u64>,
    section: Option<usize>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            id: 0,
            session: 0,
            text: String::new(),
            invalid: false,
            approved: None,
            cancelling: false,
            stop_after_read: None,
            section: None,
            draft: Draft {
                tokens: 512,
                seconds: 60,
                ..Default::default()
            },
        }
    }
}

fn status(state: State) -> &'static str {
    match state {
        State::Streaming => "Streaming",
        State::Complete => "Complete",
        State::Empty => "Empty response",
        State::Cancelled => "Cancelled",
        State::Timeout => "Deadline reached",
        State::TokenLimit => "Token limit reached",
        State::Authentication => "Authentication failed · Check the API key",
        State::Permission => "Permission denied · Check account access",
        State::Model => "Model unavailable · Check the model ID",
        State::RateLimit => "Rate limited · Wait before a new request",
        State::Server => "Provider unavailable",
        State::Network => "Connection failed",
        State::Tls => "TLS verification or handshake failed",
        State::Rejected => "Request rejected",
        State::TooLarge => "Response limit reached",
        State::Protocol => "Invalid provider stream",
        State::Unsupported => "Unsupported response or stop reason",
        State::Disconnected => "Connection interrupted",
    }
}

fn count(n: Option<u32>) -> String {
    n.map_or("—".into(), |n| n.to_string())
}

impl View {
    /// Keep a retry draft only while inspecting the submission that used
    /// it. History stores responses, never prompts or approval tokens.
    pub fn begin(&mut self, id: u64, op: Op) {
        if self.id != id {
            *self = Self {
                id,
                ..Default::default()
            };
        }
        self.stop_after_read = None;
        match op {
            Op::Send { token } => self.approved = Some(token),
            Op::Review => self.approved = None,
            Op::Cancel { .. } => self.cancelling = true,
            _ => {}
        }
    }

    fn forget_draft(&mut self) {
        self.approved = None;
        self.draft = Self::default().draft;
    }

    pub fn accept(&mut self, page: &Page) -> Result<(), Code> {
        self.invalid = false;
        self.cancelling = false;
        if let Page::Reply(r) = page {
            self.cancelling = r.cancelling;
            if self.approved != Some(r.session) || matches!(r.state, State::Complete | State::Empty)
            {
                self.forget_draft();
            }
            if self.session != r.session || r.offset == 0 {
                self.section = None;
                self.session = r.session;
                self.text.clear();
            }
            if self.text.len() != r.offset as usize
                || r.size > 32768
                || self.text.len() + r.text.len() > r.size as usize
            {
                return Err(Code::InvalidState);
            }
            self.text.push_str(&r.text);
        } else {
            if self.approved.is_some() {
                self.forget_draft();
            }
            self.text.clear();
            self.section = None;
            self.session = 0;
        }
        Ok(())
    }

    fn compose(&mut self, ui: &mut Ui<'_>) -> Option<Op> {
        ui.text(
            "Ready for input · Sending costs money. Review the message and optional file first.",
        )
        .text_sm();
        let d = &mut self.draft;
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.text_input(&mut d.model)
                .max_length(96)
                .aria_label("Model ID")
                .placeholder("Model ID from your API account");
            if ui
                .button(format!("{} tokens", d.tokens))
                .outline()
                .small()
                .clicked()
            {
                d.tokens = match d.tokens {
                    128 => 512,
                    512 => 1024,
                    1024 => 4096,
                    _ => 128,
                }
            }
            if ui
                .button(format!("{} seconds", d.seconds))
                .outline()
                .small()
                .clicked()
            {
                d.seconds = match d.seconds {
                    15 => 60,
                    60 => 120,
                    _ => 15,
                }
            }
        });
        ui.text_input(&mut d.message)
            .multiline(3)
            .max_length(800)
            .aria_label("Message")
            .placeholder("One message · No automatic conversation history");
        ui.text_input(&mut d.file)
            .max_length(64)
            .aria_label("Optional workspace file")
            .placeholder(
                "Optional file in /workspace · notes.txt, .md, .rs or .py · up to 512 bytes",
            );
        ui.text("Only your message and the selected file will be sent. Keep secrets out.")
            .text_sm()
            .muted();
        if ui.button("Review message").primary().clicked() {
            self.invalid = d.validate().is_err();
            if !self.invalid {
                return Some(Op::Review);
            }
        }
        if self.invalid {
            ui.text(
                "Check model ID, message and file name. Remove secrets and stay under 900 bytes.",
            )
            .text_sm();
        }
        None
    }

    fn response(&mut self, ui: &mut Ui<'_>) {
        // Bound layout even for a large unbroken string or thousands of
        // line breaks. Follow the newest fragment until the user pages back.
        let mut parts = Vec::new();
        let mut text = self.text.as_str();
        while !text.is_empty() {
            let end = text.floor_char_boundary(text.len().min(2048));
            let end = text[..end]
                .match_indices('\n')
                .nth(31)
                .map_or(end, |(i, _)| i + 1);
            parts.push(&text[..end]);
            text = &text[end..];
        }
        let last = parts.len() - 1;
        let i = self.section.unwrap_or(last).min(last);
        if last > 0 {
            ui.row().gap(8).items_center().children(|ui| {
                if ui
                    .button("Earlier")
                    .outline()
                    .small()
                    .disabled(i == 0)
                    .clicked()
                {
                    self.section = Some(i.saturating_sub(1))
                }
                ui.text(format!("{} of {}", i + 1, last + 1)).text_sm();
                if ui
                    .button("Later")
                    .outline()
                    .small()
                    .disabled(i == last)
                    .clicked()
                {
                    self.section = Some(i + 1);
                }
                if ui.button("Latest").outline().small().clicked() {
                    self.section = None
                }
            });
        }
        ui.column()
            .w_fill()
            .bg(Color::hex(0xffffff))
            .p(12)
            .children(|ui| {
                ui.text(parts[i]);
            });
    }

    pub fn panel(
        &mut self,
        ui: &mut Ui<'_>,
        page: &Result<Page, Fault>,
        pending: bool,
        elapsed: Duration,
        running: bool,
        polling: bool,
    ) -> Option<Action> {
        let id = self.id;
        let action = |op| Action::Api { id, op };
        let mut choice = None;
        ui.row().w_fill().items_center().gap(12).children(|ui| {
            ui.heading("Claude API");
            ui.text(format!("{id:016x}")).mono().text_sm().muted();
            if !pending && ui.button("Sessions").outline().small().clicked() {
                choice = Some(action(Op::Open))
            }
            if !pending && ui.button("Detach").outline().small().clicked() {
                choice = Some(Action::Refresh)
            }
        });
        if pending && !matches!(page, Ok(Page::Reply(_))) {
            ui.text("Waiting for the controller…");
            return None;
        }
        match page {
            Err(err) => {
                ui.text(match err {
                    Fault::Denied => "Check the original sandbox and its Claude API profile.",
                    Fault::Key => "Unlock Keychain or add the Independent API key in Credentials.",
                    Fault::File => "Check file type, size, permissions or an existing destination.",
                    Fault::Invalid => {
                        "Check the content limit and remove credentials from the message or file."
                    }
                    Fault::Stale => "Review expired or the credential changed. Review again.",
                    Fault::Busy => "One active request and eight saved sessions per sandbox.",
                    Fault::Unavailable => {
                        "Request state uncertain. Check Sessions before retrying."
                    }
                });
            }
            Ok(Page::Home {
                workspace,
                revision,
                running,
                history,
            }) => {
                ui.text(format!(
                    "{workspace:?} · Independent API key · Direct r{revision} · api.anthropic.com"
                ))
                .text_sm()
                .muted();
                if !*running {
                    ui.text("Sandbox offline · Open a saved response to export it from this Mac.")
                        .text_sm();
                } else if history.iter().any(|(_, s)| *s == State::Streaming) {
                    ui.text(
                        "A request is active. Open its session to follow it or stop generation.",
                    )
                    .text_sm();
                }
                if *running
                    && history.len() < 8
                    && !history.iter().any(|(_, s)| *s == State::Streaming)
                {
                    if let Some(op) = self.compose(ui) {
                        choice = Some(action(op))
                    }
                } else if history.len() >= 8 {
                    ui.text("Session limit reached. Create a new sandbox to send more messages.");
                }
                if !history.is_empty() {
                    ui.text("Session history").font_semibold();
                    for &(session, state) in history {
                        if ui
                            .button(format!("{session:016x} · {}", status(state)))
                            .small()
                            .outline()
                            .clicked()
                        {
                            choice = Some(action(Op::Read { session, offset: 0 }));
                        }
                    }
                }
            }
            Ok(Page::Preview {
                token,
                workspace,
                revision,
                model,
                content,
                fingerprint,
                tokens,
                seconds,
            }) => {
                let fingerprint = fingerprint
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                ui.text(format!("{workspace:?} · Independent API key {fingerprint} · Direct r{revision} · api.anthropic.com")).text_sm();
                ui.text(format!(
                    "{model} · Up to {tokens} output tokens · {seconds} seconds"
                ))
                .font_semibold();
                ui.column()
                    .w_fill()
                    .p(12)
                    .bg(Color::hex(0xffffff))
                    .children(|ui| {
                        ui.text(content).mono().text_sm();
                    });
                ui.text("One paid request. Token limits do not cap cost. Stopping can still incur charges.").text_sm();
                ui.text(
                    "Replies stay in private local history. Approval expires after 60 seconds.",
                )
                .muted()
                .text_sm();
                ui.row().gap(10).children(|ui| {
                    if ui.button("Back to edit").outline().clicked() {
                        choice = Some(action(Op::Open))
                    }
                    if ui.button("Send paid request").primary().clicked() {
                        choice = Some(action(Op::Send { token: *token }))
                    }
                });
            }
            Ok(Page::Reply(r)) => {
                let session = r.session;
                let streaming = r.state == State::Streaming;
                // A stop click may land between a read request and its reply.
                // A final result wins. Only a matching live reply can be cancelled.
                if !pending
                    && self.stop_after_read.take() == Some(session)
                    && streaming
                    && !self.cancelling
                {
                    return Some(action(Op::Cancel { session }));
                }
                let stopping = self.cancelling || self.stop_after_read == Some(session);
                let incomplete =
                    !matches!(r.state, State::Streaming | State::Complete | State::Empty);
                ui.text(format!("{session:016x} · {}", r.model))
                    .mono()
                    .text_sm();
                ui.text(if stopping && streaming {
                    "Cancelling · Awaiting confirmation"
                } else {
                    status(r.state)
                })
                .font_semibold();
                if incomplete {
                    ui.text("Incomplete · Partial output only. No automatic retry.")
                        .text_sm();
                }
                ui.text(format!(
                    "Tokens · {} in · {} out · {} cache write · {} cache read",
                    count(r.input),
                    count(r.output),
                    count(r.cache_creation_input),
                    count(r.cache_read_input)
                ))
                .text_sm()
                .muted();
                if let Some(code) = r.http {
                    ui.text(format!("HTTP {code} · {}", r.request))
                        .mono()
                        .text_sm();
                }
                if r.state == State::Disconnected {
                    ui.text("Billing outcome unknown. Check the account before another request.")
                        .text_sm();
                }
                if (!pending || polling)
                    && streaming
                    && !stopping
                    && ui.button("Stop generation").outline().clicked()
                {
                    if pending {
                        self.stop_after_read = Some(session);
                    } else {
                        choice = Some(action(Op::Cancel { session }))
                    }
                }
                let more = self.text.len() < r.size as usize;
                if !pending && !streaming && !more {
                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        if !self.text.is_empty() {
                            if ui.button("Export reply").outline().clicked() {
                                choice = Some(Action::Files {
                                    op: Files::Reply { id, session },
                                });
                            }
                            if running && ui.button("Save to workspace").outline().clicked() {
                                choice = Some(action(Op::Save { session }))
                            }
                        }
                        if incomplete
                            && running
                            && self.approved == Some(session)
                            && ui.button("Review retry").outline().clicked()
                        {
                            choice = Some(action(Op::Review))
                        }
                    });
                }
                if !self.text.is_empty() {
                    self.response(ui);
                }
                if !pending
                    && choice.is_none()
                    && (more || streaming && elapsed >= Duration::from_millis(250))
                {
                    choice = Some(action(Op::Read {
                        session,
                        offset: self.text.len() as u32,
                    }))
                }
            }
            Ok(Page::Saved { session }) => {
                ui.text(format!("Saved /workspace/claude-{session:016x}.txt"))
                    .mono();
            }
        }
        choice
    }
}

#[cfg(test)]
pub(in crate::local) fn exercise_messages(run: &mut Runtime<Docker>, cid: &str) -> u64 {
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
    for label in ["Claude API", "Review message", "Send paid request"] {
        serve(&server, run, 22, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        if label == "Review message" {
            client.messages.draft = Draft {
                model: "example-id".into(),
                message: "private prompt".into(),
                file: "notes.txt".into(),
                tokens: 128,
                seconds: 15,
            };
            ctx.frame(&mut target, &mut client);
        }
        if label == "Send paid request" {
            assert!(visible(&ctx, "private prompt\n\nFile: notes.txt\napproved"));
            run.engine
                .command(&[
                    "exec",
                    cid,
                    "python3",
                    "-I",
                    "-c",
                    "from pathlib import Path;Path('notes.txt').write_text('changed')",
                ])
                .unwrap();
        }
        assert!(visible(&ctx, label), "{label}");
        click(&mut ctx, &mut target, &mut client, label);
    }
    serve(&server, run, 22, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(visible(&ctx, "Streaming"));
    let session = client.messages.session;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(40));
        client.clock = Instant::now() - Duration::from_secs(1);
        ctx.frame(&mut target, &mut client);
        serve(&server, run, 22, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        if !visible(&ctx, "Streaming") {
            break;
        }
    }
    assert!(visible(&ctx, "Complete"));
    assert!(visible(&ctx, "**plain** 中文"));
    click(&mut ctx, &mut target, &mut client, "Save to workspace");
    serve(&server, run, 22, &mut last).unwrap();
    ctx.frame(&mut target, &mut client);
    assert!(visible(
        &ctx,
        &format!("Saved /workspace/claude-{session:016x}.txt")
    ));
    session
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{click, visible};
    #[test]
    fn configure_paid_capability_without_sending_or_reading_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = Runtime::open(
            &dir.path().join("state"),
            crate::local::tests::Fake::default(),
        )
        .unwrap();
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
        for (label, request) in [
            ("Network settings", true),
            ("Direct", true),
            ("Claude API", false),
            ("Save revision", false),
            ("Use for next sandbox", true),
            ("Review sandbox", true),
            ("Create sandbox", true),
            ("Claude API", true),
        ] {
            if request {
                serve(&server, &mut run, 22, &mut last).unwrap();
            }
            ctx.frame(&mut target, &mut client);
            assert!(visible(&ctx, label), "{label}");
            click(&mut ctx, &mut target, &mut client, label);
        }
        serve(&server, &mut run, 22, &mut last).unwrap();
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, "Review message"));
        assert!(!visible(&ctx, "Send paid request"));
        assert_eq!(run.book.profiles[0].egress, network::Egress::MessagesV1);
        assert!(
            run.store
                .response_file(run.book.items[0].id, 0, false)
                .is_err()
        );
    }

    #[test]
    fn explicit_preview_and_paid_send_only() {
        let (view, server) = UnixDatagram::pair().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut client = Client::new(view).unwrap();
        client.messages.id = 11;
        client.messages.draft = Draft {
            model: "example-id".into(),
            message: "Test 中文".into(),
            file: String::new(),
            tokens: 128,
            seconds: 15,
        };
        let mut ctx = cpui::Context::new(theme());
        let mut target = cpui::Offscreen::new(800., 640., 1.).unwrap();
        client.state.api = Some(Ok(Page::Home {
            workspace: Workspace::Studio,
            revision: 2,
            running: true,
            history: vec![],
        }));
        ctx.frame(&mut target, &mut client);
        assert!(!visible(&ctx, "Send paid request"));
        click(&mut ctx, &mut target, &mut client, "Review message");
        let req = ipc::receive::<Request>(&server).unwrap();
        assert_eq!(
            req.action,
            Action::Api {
                id: 11,
                op: Op::Review
            }
        );
        let draft = req.message.unwrap();
        let page = Page::Preview {
            token: 34,
            workspace: Workspace::Studio,
            revision: 2,
            fingerprint: [1, 2, 3, 4],
            model: draft.model,
            content: draft.message,
            tokens: 128,
            seconds: 15,
        };
        ipc::send(
            &server,
            &Snapshot {
                api: Some(Ok(page)),
                done: true,
                request: req.request,
                ..Default::default()
            },
        )
        .unwrap();
        ctx.frame(&mut target, &mut client);
        assert!(visible(&ctx, "Test 中文"));
        click(&mut ctx, &mut target, &mut client, "Send paid request");
        let req = ipc::receive::<Request>(&server).unwrap();
        assert_eq!(
            req.action,
            Action::Api {
                id: 11,
                op: Op::Send { token: 34 }
            }
        );
        assert!(req.message.is_none());
    }
}
