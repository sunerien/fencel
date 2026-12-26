//! Offscreen client for the disposable experiment in experiments/adr-0001.
//! The controller owns the runtime. This process receives only a private pipe.
use cpui::{App, Context, Offscreen, Theme, Ui};
use std::io::{self, BufRead, Write};

#[derive(Default)]
struct Panel {
    button: &'static str,
    clicked: bool,
    status: String,
}

impl App for Panel {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column().p(16).gap(12).children(|ui| {
            ui.heading("ADR 0001 / Local execution target");
            self.clicked |= ui.button(self.button).clicked();
            ui.text(&self.status);
        });
    }
}

fn main() {
    // Each line describes a real acknowledgement the controller must produce.
    let first = [
        ("Create", &["Allocated", "Local: running"][..]),
        ("Create", &["Existing operation"][..]),
        ("Import fixture directory", &["Imported"][..]),
        ("Start terminal", &["PTY 80x24"][..]),
        ("Detach", &["View detached"][..]),
    ];
    let second = [
        ("Reconcile", &["Local: running"][..]),
        ("Create", &["Existing operation"][..]),
        ("Attach terminal", &["PTY 80x24"][..]),
        ("Resize", &["PTY 100x36"][..]),
        ("Stress output", &["Backpressure, tail <= 4096"][..]),
        ("Cancel", &["Process exited"][..]),
        ("Export fixture directory", &["Export verified"][..]),
        (
            "Check network",
            &["Local: DNS, CONNECT and TLS verified. Remote: untested"][..],
        ),
        ("Stop", &["Local: stopped"][..]),
    ];
    let flow = match std::env::args().nth(1).as_deref() {
        Some("create") => &first[..],
        Some("recover") => &second[..],
        _ => panic!("Run through experiments/adr-0001/run.py"),
    };
    let mut panel = Panel::default();
    let mut ctx = Context::new(Theme {
        motion: 0.,
        ..Theme::light()
    });
    let mut target = Offscreen::new(800., 640., 1.).unwrap();
    let mut replies = io::stdin().lock().lines();

    let grant = replies.next().expect("missing view grant").unwrap();
    for denied in [
        "external-window Create".to_owned(),
        format!("{grant} HostShell"),
    ] {
        println!("{denied}");
        io::stdout().flush().unwrap();
        assert_eq!(replies.next().unwrap().unwrap(), "Denied");
    }

    for &(button, expected) in flow {
        panel.button = button;
        panel.clicked = false;
        ctx.frame(&mut target, &mut panel);
        let bounds = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some(button))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        ctx.input.pointer = Some((
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        ));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut panel);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut panel);
        assert!(panel.clicked, "button did not activate: {button}");
        println!("{grant} {button}");
        io::stdout().flush().unwrap();

        for &ack in expected {
            panel.status = replies.next().expect("controller disconnected").unwrap();
            ctx.frame(&mut target, &mut panel);
            assert!(
                ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.value() == Some(ack)),
                "missing acknowledgement: {ack}"
            );
        }
    }
}
