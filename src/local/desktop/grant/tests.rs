use super::*;

fn scope() -> Scope {
    Scope {
        owner: 501,
        target: 0,
        sandbox: 33,
        revision: 73,
        instance: 5,
        session: 12,
    }
}
fn request(after: u64, op: Op) -> Request {
    Request {
        scope: scope(),
        after,
        op,
    }
}
fn first() -> (Access, Stamp) {
    let (mut access, hello) = Access::new(scope()).unwrap();
    let stamp = access
        .accept(
            &request(
                0,
                Op::Open {
                    ticket: hello.ticket,
                },
            ),
            1,
        )
        .unwrap();
    assert!(stamp.input.is_none());
    (access, stamp)
}
fn authorize() -> (Access, Stamp) {
    let (mut access, first) = first();
    let stamp = access
        .accept(
            &request(
                1,
                Op::Acquire {
                    challenge: first.challenge.unwrap(),
                },
            ),
            2,
        )
        .unwrap();
    assert!(stamp.input.is_some());
    (access, stamp)
}
fn send(token: Token) -> Op {
    Op::Input {
        token,
        events: vec![Input::Key {
            symbol: 65,
            modifiers: 0,
        }],
    }
}

#[test]
fn ticket_is_short_lived_single_use_and_scope_bound() {
    let original = scope();
    for changed in [
        Scope {
            owner: 502,
            ..original
        },
        Scope {
            target: 4,
            ..original
        },
        Scope {
            sandbox: 34,
            ..original
        },
        Scope {
            revision: 74,
            ..original
        },
        Scope {
            instance: 6,
            ..original
        },
        Scope {
            session: 13,
            ..original
        },
    ] {
        let (mut access, hello) = Access::new(original).unwrap();
        let mut req = request(
            0,
            Op::Open {
                ticket: hello.ticket,
            },
        );
        req.scope = changed;
        assert!(access.accept(&req, 1).is_err());
    }
    let (mut access, hello) = Access::new(original).unwrap();
    let req = request(
        0,
        Op::Open {
            ticket: hello.ticket,
        },
    );
    assert!(access.accept(&req, OPEN_MS).is_err());
    let (mut access, hello) = Access::new(original).unwrap();
    assert!(
        access
            .accept(
                &request(
                    0,
                    Op::Open {
                        ticket: hello.ticket
                    }
                ),
                1
            )
            .is_ok()
    );
    assert!(
        access
            .accept(
                &request(
                    1,
                    Op::Open {
                        ticket: hello.ticket
                    }
                ),
                2
            )
            .is_err()
    );
    let (mut access, _) = Access::new(original).unwrap();
    assert!(
        access
            .accept(
                &request(
                    0,
                    Op::Open {
                        ticket: hello.ticket
                    }
                ),
                1
            )
            .is_err()
    );
}
#[test]
fn input_is_exclusive_and_not_renewed_by_polling_or_traffic() {
    let (mut access, view) = first();
    assert!(access.accept(&request(1, send([0; 2])), 2).is_err());
    let (mut access, grant) = authorize();
    assert!(
        access
            .accept(
                &request(
                    2,
                    Op::Acquire {
                        challenge: view.challenge.unwrap()
                    }
                ),
                5
            )
            .is_err()
    );
    let (mut access, grant2) = authorize();
    assert!(
        access
            .accept(&request(2, send(grant.input.unwrap())), 9)
            .is_err()
    );
    let (mut access, valid) = authorize();
    let token = valid.input.unwrap();
    assert_ne!(grant2.input, valid.input);
    let req = request(2, send(token));
    assert!(access.accept(&req, 10).is_ok());
    assert!(access.accept(&req, 11).is_err());
    let (mut access, valid) = authorize();
    let after = access
        .accept(&request(2, Op::Poll {}), 2 + INPUT_MS)
        .unwrap();
    assert!(after.input.is_none());
    assert!(
        access
            .accept(&request(3, send(valid.input.unwrap())), INPUT_MS + 3)
            .is_err()
    );
}
#[test]
fn resize_release_expiry_and_reconnect_never_restore_authority() {
    let (mut access, view) = first();
    let challenge = view.challenge.unwrap();
    let stamp = access
        .accept(&request(1, Op::Acquire { challenge }), 2)
        .unwrap();
    assert!(
        access
            .accept(&request(2, Op::Release {}), 3)
            .unwrap()
            .input
            .is_none()
    );
    assert!(
        access
            .accept(&request(3, Op::Acquire { challenge }), 4)
            .is_err()
    );
    let (mut access, another) = authorize();
    let next = access
        .accept(
            &request(
                2,
                Op::Resize {
                    token: another.input.unwrap(),
                    size: Size::Wide,
                },
            ),
            3,
        )
        .unwrap();
    assert!(next.input.is_none());
    assert_eq!(next.size, Size::Wide);
    assert!(
        access
            .accept(&request(3, send(another.input.unwrap())), 5)
            .is_err()
    );
    let (mut access, _) = first();
    assert!(
        access
            .accept(&request(1, send(stamp.input.unwrap())), 2)
            .is_err()
    );
    let (mut access, _) = first();
    assert!(access.accept(&request(1, Op::Poll {}), VIEW_MS).is_err());
}
#[test]
fn data_channels_and_unknown_fields_are_not_commands() {
    for payload in [
        r#"{"op":"Copy","value":"canary"}"#,
        r#"{"op":"Paste"}"#,
        r#"{"op":"Record"}"#,
        r#"{"op":"File","path":"../../path"}"#,
        r#"{"op":"OpenUrl"}"#,
        r#"{"op":"Poll","clipboard":"hidden"}"#,
        r#"{"op":"Input","token":[1,1],"events":[{"event":"Drop"}]}"#,
    ] {
        assert!(serde_json::from_str::<Op>(payload).is_err(), "{payload}");
    }
}
