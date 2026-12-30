//! Real Docker transport and GUI acceptance. Emit timings and counts only.
use super::{
    super::*,
    grant::{Hello, Op, Request, Scope, Stamp},
    rfb::Size,
    wire::{Frame, Pipe, WAIT},
};
use std::time::{Duration, Instant};

pub(super) fn fixture(test: impl FnOnce(&mut Runtime<Docker>, u64)) {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Runtime::open(&dir.path().join("state"), Docker::selected().unwrap()).unwrap();
    let id = random().unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run.apply(Action::Create {
            profile: 0,
            id,
            name: Workspace::Studio,
            template: Template::Desktop,
        })
        .unwrap();
        test(&mut run, id);
    }));
    if let Ok(r) = run.book.get(id) {
        if matches!(r.phase, Phase::Running | Phase::Restarted) {
            run.apply(Action::Stop { id }).unwrap();
        }
        run.apply(Action::Remove { id }).unwrap();
        let confirm = run.preview(id).unwrap();
        run.apply(Action::Purge { id, confirm }).unwrap();
    }
    if let Err(e) = result {
        std::panic::resume_unwind(e)
    }
}

pub(super) fn exec(run: &Runtime<Docker>, id: u64, code: &str) -> String {
    let cid = run.book.get(id).unwrap().container.as_deref().unwrap();
    run.engine
        .command(&[
            "exec",
            "-e",
            "DISPLAY=:93",
            "-e",
            "XAUTHORITY=/tmp/fencel-display/xauth",
            cid,
            "/bin/sh",
            "-ec",
            code,
        ])
        .unwrap()
}
fn update(peer: &mut Pipe, scope: Scope, after: u64, op: Op, size: Size) -> std::io::Result<Frame> {
    peer.limit(WAIT + Duration::from_secs(3));
    peer.send(&Request { scope, after, op })?;
    peer.frame(scope, after + 1, size)
}
fn connect(run: &mut Runtime<Docker>, id: u64) -> (Pipe, Stamp) {
    let mut peer = Pipe::new(run.bind_desktop(id).unwrap());
    let Hello { scope, ticket } = peer.receive().unwrap();
    let image = update(&mut peer, scope, 0, Op::Open { ticket }, Size::Standard).unwrap();
    assert!(image.stamp.input.is_none());
    assert!(
        image
            .pixels
            .as_chunks::<2>()
            .0
            .iter()
            .any(|p| p != &image.pixels[..2])
    );
    (peer, image.stamp)
}
pub(super) fn wait_detach(run: &mut Runtime<Docker>) {
    let start = Instant::now();
    while run.display.busy() {
        assert!(start.elapsed() < Duration::from_secs(6));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "disposable local Linux ARM64 Docker and verified Desktop template"]
fn live_private_display_transport() {
    fixture(|run, id| {
        let now = Instant::now();
        let (mut peer, first) = connect(run, id);
        eprintln!("First fresh desktop frame {} ms", now.elapsed().as_millis());
        assert!(matches!(run.bind_desktop(id), Err(Code::Conflict)));
        let scope = first.scope;
        let active = update(
            &mut peer,
            scope,
            1,
            Op::Acquire {
                challenge: first.challenge.unwrap(),
            },
            first.size,
        )
        .unwrap()
        .stamp;
        let token = active.input.unwrap();
        let wid = exec(
            run,
            id,
            "timeout 2 xdotool search --sync --onlyvisible --name 'Fencel workspace' | head -1",
        );
        assert!(!wid.is_empty());
        exec(
            run,
            id,
            "printf guest-only > /workspace/keep; test ! -e /var/run/docker.sock",
        );
        std::thread::sleep(Duration::from_millis(1170));
        let idle_before = run.engine.measure(run.book.get(id).unwrap()).unwrap().idle;
        assert!(idle_before < 300);
        let input = Op::Input {
            token,
            events: vec![super::rfb::Input::Pointer {
                x: 500,
                y: 160,
                buttons: 0,
            }],
        };
        update(&mut peer, scope, 2, input, first.size).unwrap();
        let idle_after = run.engine.measure(run.book.get(id).unwrap()).unwrap().idle;
        assert!(idle_after > idle_before);
        let resized = update(
            &mut peer,
            scope,
            3,
            Op::Resize {
                token,
                size: Size::Small,
            },
            Size::Small,
        )
        .unwrap();
        assert!(resized.stamp.input.is_none());
        assert_eq!(
            wid,
            exec(
                run,
                id,
                "xdotool search --onlyvisible --name 'Fencel workspace' | head -1"
            )
        );
        assert!(
            update(
                &mut peer,
                scope,
                4,
                Op::Resize {
                    token,
                    size: Size::Wide
                },
                Size::Wide
            )
            .is_err()
        );
        wait_detach(run);
        let (mut fresh, second) = connect(run, id);
        assert!(second.scope != scope);
        assert!(update(&mut fresh, scope, 1, Op::Poll {}, Size::Standard).is_err());
        wait_detach(run);
        assert_eq!("guest-only", exec(run, id, "cat /workspace/keep"));
        let (mut last, end) = connect(run, id);
        run.apply(Action::Stop { id }).unwrap();
        assert!(update(&mut last, end.scope, 1, Op::Poll {}, end.size).is_err());
        assert!(run.bind_desktop(id).is_err());
        assert!(run.engine.volume(run.book.get(id).unwrap()).unwrap());
    });
}

#[test]
#[ignore = "isolated ARM64 display measurements and termination of its own guest X server"]
fn live_desktop_samples_and_display_loss() {
    fixture(|run, id| {
        let (mut peer, mut stamp) = connect(run, id);
        exec(
            run,
            id,
            "timeout 2 xdotool search --sync --onlyvisible --name 'Fencel workspace' >/dev/null; printf saved > /workspace/kept",
        );
        for size in [Size::Standard, Size::Small, Size::Wide] {
            if stamp.size != size {
                stamp = update(
                    &mut peer,
                    stamp.scope,
                    stamp.frame,
                    Op::Acquire {
                        challenge: stamp.challenge.unwrap(),
                    },
                    stamp.size,
                )
                .unwrap()
                .stamp;
                stamp = update(
                    &mut peer,
                    stamp.scope,
                    stamp.frame,
                    Op::Resize {
                        token: stamp.input.unwrap(),
                        size,
                    },
                    size,
                )
                .unwrap()
                .stamp;
                assert!(stamp.input.is_none());
            }
            let mut samples = Vec::new();
            for _ in 0..21 {
                let now = Instant::now();
                let frame = update(&mut peer, stamp.scope, stamp.frame, Op::Poll {}, size).unwrap();
                samples.push(now.elapsed().as_micros());
                assert_eq!(frame.pixels.len(), size.bytes());
                stamp = frame.stamp;
            }
            samples.sort_unstable();
            let current = exec(run, id, "cat /sys/fs/cgroup/memory.current")
                .parse::<u64>()
                .unwrap();
            let peak = exec(run, id, "cat /sys/fs/cgroup/memory.peak")
                .parse::<u64>()
                .unwrap();
            eprintln!(
                "{} n={} p50_us={} p95_us={} max_us={} memory_current={} memory_peak={}",
                size.label(),
                samples.len(),
                samples[10],
                samples[19],
                samples[20],
                current,
                peak
            );
        }
        // Terminate only the display in our newly allocated, private sandbox.
        exec(
            run,
            id,
            "pkill -TERM -x Xvnc; timeout 2 sh -c 'while pgrep -x Xvnc >/dev/null; do sleep 0.05; done'",
        );
        assert!(update(&mut peer, stamp.scope, stamp.frame, Op::Poll {}, stamp.size).is_err());
        wait_detach(run);
        let (side, again) = connect(run, id);
        assert!(again.scope != stamp.scope && again.input.is_none());
        assert_eq!("saved", exec(run, id, "cat /workspace/kept"));
        drop(side);
        wait_detach(run);
    });
}
