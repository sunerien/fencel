use super::*;
use crate::{
    local::tests::Fake,
    tests::{click, visible},
};
use cpui::{Context, Key, Offscreen};

struct View {
    ctx: Context,
    target: Offscreen,
    client: Client,
    controller: UnixDatagram,
}

impl View {
    fn new() -> Self {
        let (controller, socket) = UnixDatagram::pair().unwrap();
        controller
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut client = Client::new(socket).unwrap();
        client.grant = 99;
        client.send(Action::Refresh).unwrap();
        Self {
            ctx: Context::new(theme()),
            target: Offscreen::new(800., 640., 1.).unwrap(),
            client,
            controller,
        }
    }

    fn frame(&mut self) {
        self.ctx.frame(&mut self.target, &mut self.client);
    }

    fn see(&self, label: &str) {
        assert!(visible(&self.ctx, label), "missing {label}");
    }

    fn click(&mut self, label: &str) {
        self.see(label);
        click(&mut self.ctx, &mut self.target, &mut self.client, label);
    }

    fn request(&self) -> Request {
        ipc::receive(&self.controller).unwrap()
    }

    fn reply(&mut self, msg: Snapshot) {
        ipc::send(&self.controller, &msg).unwrap();
        self.frame();
    }

    fn key(&mut self, key: Key) {
        self.ctx.input.keys.push(key);
        self.frame();
        self.frame();
    }
}

fn snapshot(request: u64, seq: u64, ids: &[u64]) -> Snapshot {
    Snapshot {
        request,
        seq,
        generation: 7,
        done: true,
        rows: ids
            .iter()
            .map(|&id| Row {
                work: None,
                busy: true,
                id,
                name: Workspace::Studio,
                template: Template::Dev,
                phase: Phase::Running,
                profile: 0,
                gateway: network::Egress::Offline,
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn loading_setup_and_keyboard_settings_use_the_same_private_channel() {
    let mut v = View::new();
    v.frame();
    v.see("Connecting");
    assert!(!visible(&v.ctx, "Create sandbox"));
    assert_eq!(v.request().action, Action::Refresh);
    v.reply(snapshot(1, 0, &[]));
    for label in [
        "This Mac",
        "Connected",
        "Environment setup",
        "No workspaces yet.",
        "Review sandbox",
    ] {
        v.see(label);
    }
    v.key(Key::Tab);
    v.key(Key::Tab);
    v.key(Key::Enter);
    assert_eq!(v.request().action, Action::Refresh);
    v.reply(snapshot(2, 0, &[]));
    v.see("Execution settings");
    v.see("Network settings");
    v.click("Sandboxes");
    assert_eq!(v.request().action, Action::Refresh);
    v.reply(snapshot(3, 0, &[]));
    v.see("Review sandbox");
}

#[test]
fn details_use_ids_through_gaps_expiry_delayed_frames_and_host_changes() {
    let mut v = View::new();
    v.request();
    v.reply(snapshot(1, 9, &[37, 42]));
    v.click("Open 000000000000002a");
    assert_eq!(v.request().action, Action::Refresh);
    v.reply(snapshot(1, 12, &[37]));
    v.reply(snapshot(2, 8, &[37]));
    assert!(v.client.pending);
    v.reply(snapshot(2, 112, &[42, 37]));
    v.see("000000000000002a");
    v.see("History gap · Showing the latest snapshot");
    v.click("Events");
    assert_eq!(v.request().action, Action::Refresh);
    v.reply(snapshot(3, 112, &[37, 42]));
    v.see("Sandbox events");
    v.click("Files");
    assert_eq!(
        v.request().action,
        Action::Files {
            op: Files::Browse {
                id: 42,
                hidden: false
            }
        }
    );
    v.reply(Snapshot {
        file: Some(Page::default()),
        ..snapshot(4, 112, &[])
    });
    v.click("Terminal");
    assert_eq!(
        v.request().action,
        Action::Execution {
            id: 42,
            op: execution::Op::List
        }
    );
    v.reply(Snapshot {
        execution: Some(Ok(execution::Page::List(true, vec![]))),
        ..snapshot(5, 112, &[])
    });
    v.click("Events");
    v.request();
    v.reply(snapshot(6, 113, &[37]));
    v.see("Open 0000000000000025");
    assert!(!visible(&v.ctx, "000000000000002a"));
    v.click("Hosts");
    v.request();
    v.reply(Snapshot {
        hosts: Some(remote::Page {
            active: 3,
            alias: "Mac lab".into(),
            ..Default::default()
        }),
        generation: 3,
        ..snapshot(7, 1, &[])
    });
    v.see("SSH · Mac lab");
    v.click("Open sandboxes");
    let req = v.request();
    assert_eq!((req.context, req.generation, req.after), (3, 3, 1));
    v.reply(Snapshot {
        generation: 3,
        ..snapshot(8, 1, &[])
    });
    v.reply(snapshot(6, 114, &[37]));
    v.see("No workspaces yet.");
    assert!(!visible(&v.ctx, "Open 0000000000000025"));
}

#[test]
fn lost_stop_ack_is_read_only_and_refresh_never_reissues_the_stop() {
    let mut v = View::new();
    v.request();
    v.reply(snapshot(1, 4, &[42]));
    v.click("Open 000000000000002a");
    v.request();
    v.reply(snapshot(2, 4, &[42]));
    v.click("Stop");
    let intent = wizard::Intent::Stop { id: 42 };
    assert_eq!(v.request().action, creation::review(intent));
    v.reply(Snapshot {
        wizard: Some(Ok(wizard::Page {
            id: 42,
            token: 5,
            intent,
            route: network::Route::Offline,
            egress: network::Egress::Offline,
            work: Some([1, 0]),
            project: None,
        })),
        ..snapshot(3, 4, &[])
    });
    v.see("Commands 1 · API streams 0");
    v.click("Confirm stop");
    assert_eq!(
        v.request().action,
        Action::Wizard {
            op: wizard::Op::Confirm { id: 42, token: 5 }
        }
    );
    v.client.clock -= Duration::from_secs(181);
    v.frame();
    v.see("Offline");
    v.see("Stale · Read only");
    v.see("Request 4");
    v.see("000000000000002a");
    v.reply(snapshot(4, 6, &[]));
    for label in [
        "Stop",
        "Terminal",
        "Create sandbox",
        "Review sandbox",
        "Confirm stop",
    ] {
        assert!(!visible(&v.ctx, label));
    }
    v.click("Reconnect");
    let req = v.request();
    assert_eq!((req.request, req.action), (5, Action::Refresh));
    v.reply(snapshot(5, 6, &[]));
    v.see("No workspaces yet.");
    v.see("Connected");
}

#[test]
fn incompatible_controller_and_unauthorized_origin_are_distinct_and_do_not_mutate() {
    let temp = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&temp.path().join("state"), Fake::default()).unwrap();
    for (grant, version, label) in [
        (98, VERSION, "Access denied"),
        (99, VERSION + 1, "Update required"),
    ] {
        let mut v = View::new();
        let mut req = v.request();
        req.version = version;
        req.grant = grant;
        req.action = Action::Create {
            id: 42,
            profile: 0,
            name: Workspace::Studio,
            template: Template::Dev,
        };
        ipc::send(&v.client.socket, &req).unwrap();
        serve(&v.controller, &mut run, 99, &mut 0).unwrap();
        v.frame();
        v.see(label);
        v.see("Request 1");
        assert!(!visible(&v.ctx, "Create sandbox"));
        assert!(run.book.items.is_empty());
    }
}

#[test]
fn refresh_resets_expired_generation_before_accepting_lower_sequence() {
    let mut v = View::new();
    v.request();
    v.reply(snapshot(1, 100, &[42]));
    v.click("Open 000000000000002a");
    v.request();
    v.reply(snapshot(2, 100, &[42]));
    v.click("Stop");
    v.request();
    v.reply(Snapshot {
        generation: 13,
        ..snapshot(3, 1, &[37])
    });
    v.see("Snapshot expired");
    v.see("Stale · Read only");
    v.click("Reconnect");
    assert_eq!(v.request().action, Action::Refresh);
    v.reply(Snapshot {
        generation: 13,
        ..snapshot(4, 1, &[37])
    });
    v.see("Open 0000000000000025");
    assert!(!visible(&v.ctx, "000000000000002a"));
    v.reply(snapshot(3, 101, &[42]));
    assert_eq!((v.client.state.generation, v.client.state.seq), (13, 1));
}

#[test]
fn duplicates_cannot_extend_a_deadline_and_faults_keep_request_context() {
    let mut v = View::new();
    v.request();
    v.reply(snapshot(1, 1, &[21]));
    v.click("Refresh");
    v.request();
    v.reply(Snapshot {
        done: false,
        ..snapshot(2, 2, &[21])
    });
    v.client.clock -= Duration::from_secs(181);
    v.reply(Snapshot {
        done: false,
        ..snapshot(2, 2, &[21])
    });
    v.see("Offline");
    v.click("Reconnect");
    v.request();
    v.reply(Snapshot {
        error: Some(Code::Unavailable),
        ..snapshot(3, 2, &[])
    });
    v.see("Engine unavailable");
    v.see("Request 3");
    v.see("0000000000000015");
    v.click("Refresh");
    v.request();
    v.controller
        .send(b"malformed response with canary")
        .unwrap();
    v.frame();
    v.see("Unexpected reply");
    v.see("Request 4");
    assert!(!visible(&v.ctx, "malformed response with canary"));
}

#[test]
fn ssh_disconnect_discards_task_content_and_keeps_only_same_host_metadata() {
    let mut v = View::new();
    v.request();
    v.reply(snapshot(1, 0, &[]));
    v.click("Hosts");
    v.request();
    let hosts = |stale| {
        Some(remote::Page {
            active: 4,
            alias: "very-long-ssh-host".into(),
            stale,
            ..Default::default()
        })
    };
    v.reply(Snapshot {
        hosts: hosts(false),
        ..snapshot(2, 1, &[])
    });
    v.click("Open sandboxes");
    v.request();
    v.reply(snapshot(3, 2, &[51]));
    v.click("Terminal");
    v.request();
    v.reply(Snapshot {
        execution: Some(Ok(execution::Page::List(true, vec![]))),
        ..snapshot(4, 2, &[])
    });
    v.client.messages.draft.message = "SYNTHETIC-PROMPT".into();
    v.reply(Snapshot {
        hosts: hosts(true),
        ..snapshot(0, 2, &[])
    });
    v.see("Offline");
    v.see("Use Local");
    v.see("Stale · Read only");
    v.see("0000000000000033");
    assert!(v.client.messages.draft.message.is_empty());
    assert!(!visible(&v.ctx, "Open shell"));
    v.click("Use Local");
    assert_eq!(
        v.request().action,
        Action::Host {
            op: remote::Op::Local
        }
    );
    v.reply(Snapshot {
        hosts: Some(remote::Page::default()),
        ..snapshot(5, 0, &[])
    });
    v.see("This Mac");
    v.see("No snapshot yet");
    assert!(!visible(&v.ctx, "0000000000000033"));
}

#[test]
fn untrusted_long_file_content_cannot_displace_global_navigation() {
    for (width, height) in [(800., 640.), (1040., 720.)] {
        let mut v = View::new();
        v.target = Offscreen::new(width, height, 1.).unwrap();
        v.request();
        v.reply(snapshot(1, 0, &(1..=12).collect::<Vec<_>>()));
        v.click("Open 0000000000000001");
        v.request();
        v.reply(snapshot(2, 1, &[1]));
        v.click("Files");
        v.request();
        v.reply(Snapshot {
            file: Some(Page {
                text: "https://example.invalid/".repeat(32),
                names: vec!["<b>untrusted</b>".repeat(10)],
                ..Default::default()
            }),
            ..snapshot(3, 1, &[])
        });
        for label in ["Events", "Terminal", "Settings", "Sandboxes"] {
            let rect = v
                .ctx
                .accessibility()
                .nodes
                .into_iter()
                .find(|(_, n)| n.label() == Some(label))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            assert!(rect.y0 >= 0. && rect.y1 < 125. && rect.x0 >= 0. && rect.x1 <= width as f64);
        }
        v.click("Events");
        assert_eq!(v.request().action, Action::Refresh);
    }
}

fn sessions(gateway: network::Egress) -> View {
    let mut v = View::new();
    v.request();
    let mut msg = snapshot(1, 9, &[42, 71]);
    msg.rows[0].gateway = gateway;
    msg.rows[0].profile = 2;
    msg.rows[0].template = Template::Assistant;
    msg.rows[1].name = Workspace::Scratch;
    v.reply(msg);
    v.click(if gateway == network::Egress::CodeV1 {
        "Claude Code"
    } else {
        "Claude API"
    });
    let q = v.request();
    assert!(matches!(
        q.action,
        Action::Execution { id: 42, .. } | Action::Api { id: 42, .. }
    ));
    v
}

#[test]
fn session_identity_and_credential_recovery_use_the_selected_workspace() {
    for code in [false, true] {
        let mut v = sessions(if code {
            network::Egress::CodeV1
        } else {
            network::Egress::MessagesV1
        });
        let mut msg = snapshot(2, 9, &[]);
        if code {
            msg.execution = Some(Ok(execution::Page::Code {
                workspace: Workspace::Studio,
                review: None,
            }));
        } else {
            msg.api = Some(Ok(api::Page::Home {
                workspace: Workspace::Studio,
                revision: 2,
                running: true,
                history: vec![],
            }));
        }
        v.reply(msg);
        for label in [
            "This Mac",
            "Studio · Running · Profile r2",
            "000000000000002a",
            "Live model access unverified. Subscription login is unavailable.",
            if code {
                "Review Claude Code"
            } else {
                "Review message"
            },
        ] {
            v.see(label)
        }
        if !code {
            v.client.messages.draft.message = "private prompt".into();
            v.client.messages.draft.model = "test".into();
        }
        v.click(if code {
            "Review Claude Code"
        } else {
            "Review message"
        });
        let q = v.request();
        let mut msg = snapshot(q.request, 9, &[]);
        if code {
            msg.execution = Some(Err(execution::Fault::Key));
        } else {
            msg.api = Some(Err(api::Fault::Key));
        }
        v.reply(msg);
        v.click("Manage key");
        let q = v.request();
        let expected = credentials::SecretRef::new(
            Workspace::Studio,
            if code {
                credentials::Purpose::Code
            } else {
                credentials::Purpose::Api
            },
        );
        assert_eq!(
            q.action,
            Action::Credential {
                slot: expected,
                op: credentials::Op::Show
            }
        );
        assert!(q.payload.is_none() && q.message.is_none());
    }
}

fn api_reply(session: u64, state: api::State, text: &str) -> api::Page {
    api::Page::Reply(api::Reply {
        session,
        cancelling: false,
        model: "demo".into(),
        state,
        http: None,
        request: "req_test".into(),
        input: None,
        output: None,
        cache_creation_input: None,
        cache_read_input: None,
        offset: 0,
        size: text.len() as u32,
        text: text.into(),
    })
}

#[test]
fn failed_stream_requires_another_review_and_never_replays_after_reconnect() {
    let mut v = sessions(network::Egress::MessagesV1);
    let next = |v: &mut View, r, page| {
        v.reply(Snapshot {
            api: Some(Ok(page)),
            ..snapshot(r, 9, &[])
        })
    };
    next(
        &mut v,
        2,
        api::Page::Home {
            workspace: Workspace::Studio,
            revision: 2,
            running: true,
            history: vec![],
        },
    );
    v.client.messages.draft.message = "synthetic message".into();
    v.client.messages.draft.model = "demo".into();
    v.click("Review message");
    let q = v.request();
    next(
        &mut v,
        q.request,
        api::Page::Preview {
            token: 99,
            workspace: Workspace::Studio,
            revision: 2,
            fingerprint: [1, 2, 3, 4],
            model: "demo".into(),
            tokens: 512,
            seconds: 60,
            content: "synthetic message".into(),
        },
    );
    v.click("Send paid request");
    let q = v.request();
    assert_eq!(
        q.action,
        Action::Api {
            id: 42,
            op: api::Op::Send { token: 99 }
        }
    );
    let hostile = "<script>bad()</script> [open](file:///tmp/invalid)";
    next(
        &mut v,
        q.request,
        api_reply(99, api::State::Streaming, hostile),
    );
    v.see(hostile);
    v.client.clock -= Duration::from_secs(1);
    v.frame();
    let q = v.request();
    assert_eq!(
        q.action,
        Action::Api {
            id: 42,
            op: api::Op::Read {
                session: 99,
                offset: hostile.len() as u32
            }
        }
    );
    assert!(q.message.is_none());
    next(
        &mut v,
        q.request,
        final_status(99, api::State::RateLimit, hostile),
    );
    v.see("Rate limited · Wait before a new request");
    v.see("Export reply");
    v.see("Incomplete · Partial output only. No automatic retry.");
    assert!(!visible(&v.ctx, "Send paid request"));
    v.click("Review retry");
    let q = v.request();
    assert_eq!(
        q.action,
        Action::Api {
            id: 42,
            op: api::Op::Review
        }
    );
    assert_eq!(q.message.unwrap().message, "synthetic message");
    v.client.interrupted(Code::Unavailable);
    v.frame();
    v.click("Reconnect");
    let q = v.request();
    assert_eq!(q.action, Action::Refresh);
    assert!(q.message.is_none() && v.client.messages.draft.message.is_empty());
}

#[test]
fn lost_key_does_not_redirect_sessions_to_a_different_sandbox() {
    let mut v = sessions(network::Egress::MessagesV1);
    v.reply(Snapshot {
        api: Some(Err(api::Fault::Key)),
        ..snapshot(2, 9, &[])
    });
    v.click("Sessions");
    let q = v.request();
    assert_eq!(
        q.action,
        Action::Api {
            id: 42,
            op: api::Op::Open
        }
    );
    assert!(q.message.is_none());
}

#[test]
fn stopped_code_sandbox_keeps_its_session_type_without_offering_another_launch() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Fake::default()).unwrap();
    let profile = run
        .save_profile(
            0,
            network::Profile {
                mode: network::Mode::Direct,
                egress: network::Egress::CodeV1,
                ..Default::default()
            },
        )
        .unwrap();
    run.apply(Action::Create {
        id: 42,
        profile,
        name: Workspace::Studio,
        template: Template::Assistant,
    })
    .unwrap();
    run.apply(Action::Stop { id: 42 }).unwrap();
    let mut v = View::new();
    v.request();
    let mut msg = Snapshot::at(&run.book, 1);
    msg.done = true;
    v.reply(msg);
    v.click("Claude Code");
    let q = v.request();
    let mut msg = Snapshot::at(&run.book, q.request);
    msg.rows.clear();
    msg.done = true;
    msg.execution = Some(Ok(execution::Page::List(false, vec![])));
    v.reply(msg);
    v.see("Sandbox offline · only recorded outcomes are available.");
    assert!(!visible(&v.ctx, "Review Claude Code") && !visible(&v.ctx, "Open shell"));
}

#[test]
fn cancelling_waits_for_a_final_state_and_preserves_the_partial_response() {
    let (mut v, q) = reopen(55, api::State::Streaming);
    v.reply(Snapshot {
        api: Some(Ok(api_reply(55, api::State::Streaming, "partial"))),
        ..snapshot(q.request, 9, &[])
    });
    v.click("Stop generation");
    let q = v.request();
    assert_eq!(
        q.action,
        Action::Api {
            id: 42,
            op: api::Op::Cancel { session: 55 }
        }
    );
    v.see("Cancelling · Awaiting confirmation");
    let mut reply = api_reply(55, api::State::Streaming, "partial");
    let api::Page::Reply(r) = &mut reply else {
        unreachable!()
    };
    r.cancelling = true;
    v.reply(Snapshot {
        api: Some(Ok(reply)),
        ..snapshot(q.request, 9, &[])
    });
    v.see("Cancelling · Awaiting confirmation");
    assert!(!visible(&v.ctx, "Cancelled") && !visible(&v.ctx, "Stop generation"));
    v.client.clock -= Duration::from_secs(1);
    v.frame();
    let q = v.request();
    assert!(matches!(
        q.action,
        Action::Api {
            op: api::Op::Read { session: 55, .. },
            ..
        }
    ));
    v.reply(Snapshot {
        api: Some(Ok(final_status(55, api::State::Cancelled, "partial"))),
        ..snapshot(q.request, 9, &[])
    });
    v.see("Cancelled");
    v.see("partial");
    assert!(!visible(&v.ctx, "Review retry"));
    v.click("Export reply");
    assert_eq!(
        v.request().action,
        Action::Files {
            op: Files::Reply {
                id: 42,
                session: 55
            }
        }
    );
}

fn final_status(session: u64, state: api::State, previous: &str) -> api::Page {
    let mut page = api_reply(session, state, "");
    let api::Page::Reply(r) = &mut page else {
        unreachable!()
    };
    r.offset = previous.len() as u32;
    r.size = r.offset;
    page
}

fn reopen(session: u64, state: api::State) -> (View, Request) {
    let mut v = sessions(network::Egress::MessagesV1);
    v.reply(Snapshot {
        api: Some(Ok(api::Page::Home {
            workspace: Workspace::Studio,
            revision: 2,
            running: true,
            history: vec![(session, state)],
        })),
        ..snapshot(2, 9, &[])
    });
    let label = v
        .ctx
        .accessibility()
        .nodes
        .into_iter()
        .find_map(|(_, n)| {
            n.label()
                .filter(|label| label.starts_with(&format!("{session:016x} · ")))
                .map(str::to_owned)
        })
        .unwrap();
    v.click(&label);
    let q = v.request();
    assert_eq!(
        q.action,
        Action::Api {
            id: 42,
            op: api::Op::Read { session, offset: 0 }
        }
    );
    (v, q)
}

#[test]
fn another_session_cannot_replace_an_inflight_reply_or_enable_retry() {
    let (mut v, q) = reopen(55, api::State::Streaming);
    v.reply(Snapshot {
        api: Some(Ok(api_reply(56, api::State::Complete, "other session"))),
        ..snapshot(q.request, 9, &[])
    });
    assert!(!visible(&v.ctx, "other session"));
    v.see("Unexpected reply");
    v.click("Reconnect");
    assert_eq!(v.request().action, Action::Refresh);
}

#[test]
fn reply_reader_limits_layout_and_keeps_unicode_and_links_inert() {
    let (mut v, mut q) = reopen(55, api::State::Authentication);
    let text = format!("{}[unsafe](file:///tmp/never-open)", "测".repeat(10800));
    let mut rest = text.as_str();
    let mut pages = 0;
    loop {
        let size = rest.floor_char_boundary(rest.len().min(480));
        let mut page = api_reply(55, api::State::Authentication, &rest[..size]);
        let api::Page::Reply(r) = &mut page else {
            unreachable!()
        };
        r.offset = (text.len() - rest.len()) as u32;
        r.size = text.len() as u32;
        v.reply(Snapshot {
            api: Some(Ok(page)),
            ..snapshot(q.request, 9, &[])
        });
        rest = &rest[size..];
        pages += 1;
        if rest.is_empty() {
            break;
        }
        assert!(!visible(&v.ctx, "Export reply"));
        q = v.request();
        assert!(matches!(
            q.action,
            Action::Api {
                id: 42,
                op: api::Op::Read { session: 55, .. }
            }
        ));
    }
    assert!(pages > 60);
    v.see("Authentication failed · Check the API key");
    v.see("Manage key");
    v.see("Export reply");
    v.see("Earlier");
    assert!(!visible(&v.ctx, "Review retry"));
    let bounds = |v: &View| {
        v.ctx
            .accessibility()
            .nodes
            .into_iter()
            .filter_map(|(_, n)| n.value().map(str::len))
            .max()
            .unwrap_or_default()
    };
    assert!(bounds(&v) <= 2048);
    v.click("Earlier");
    v.click("Latest");
    assert!(!v.client.pending);
}

#[test]
fn a_stop_during_a_read_targets_only_the_same_still_streaming_reply() {
    for final_state in [api::State::Streaming, api::State::Complete] {
        let (mut v, q) = reopen(55, api::State::Streaming);
        v.reply(Snapshot {
            api: Some(Ok(api_reply(55, api::State::Streaming, "partial"))),
            ..snapshot(q.request, 9, &[])
        });
        v.client.clock -= Duration::from_secs(1);
        v.frame();
        let poll = v.request();
        assert!(matches!(
            poll.action,
            Action::Api {
                op: api::Op::Read { session: 55, .. },
                ..
            }
        ));
        v.frame();
        v.click("Stop generation");
        assert!(v.client.pending);
        v.see("Cancelling · Awaiting confirmation");
        v.reply(Snapshot {
            api: Some(Ok(final_status(55, final_state, "partial"))),
            ..snapshot(poll.request, 9, &[])
        });
        if final_state == api::State::Streaming {
            assert_eq!(
                v.request().action,
                Action::Api {
                    id: 42,
                    op: api::Op::Cancel { session: 55 }
                }
            );
        } else {
            v.see("Complete");
            assert!(!v.client.pending && !visible(&v.ctx, "Cancelling · Awaiting confirmation"));
        }
    }
}
