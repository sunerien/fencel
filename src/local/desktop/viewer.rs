//! Dedicated CPUI window. The controller retains the engine and authority.
mod link;
#[cfg(test)]
mod tests;
use super::{
    controls::{Controls, key},
    grant::{Op, Stamp},
    rfb::{Input, MAX_INPUT, Size},
    wire::Frame,
};
use cpui::{App, Bitmap, Color, Key, KeyCode, Rect, Ui};
use link::Link;
use std::{
    io,
    os::{fd::AsFd, unix::net::UnixStream},
    process::ExitCode,
    time::{Duration, Instant},
};

struct Screen {
    stamp: Stamp,
    bitmap: Bitmap,
    at: Instant,
}
impl Screen {
    fn decode(Frame { stamp, pixels }: Frame) -> io::Result<Self> {
        let at = Instant::now();
        let (w, h) = stamp.size.dimensions();
        if pixels.len() != stamp.size.bytes() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut rgba = vec![0; pixels.len() * 2];
        for (p, q) in pixels
            .as_chunks::<2>()
            .0
            .iter()
            .zip(rgba.as_chunks_mut::<4>().0)
        {
            let r = p[1] >> 3;
            let g = ((p[1] & 7) << 3) | (p[0] >> 5);
            let b = p[0] & 31;
            q.copy_from_slice(&[
                (r << 3) | (r >> 2),
                (g << 2) | (g >> 4),
                (b << 3) | (b >> 2),
                255,
            ]);
        }
        let bitmap =
            Bitmap::from_rgba(w.into(), h.into(), rgba).ok_or(io::ErrorKind::InvalidData)?;
        Ok(Self { stamp, bitmap, at })
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Choice {
    Allow,
    Release,
    Detach,
    Resize(Size),
    Chord(Input),
}

pub(super) struct Viewer {
    boot: Option<UnixStream>,
    link: Option<Link>,
    screen: Option<Screen>,
    focus: fn() -> bool,
    wanted: bool,
    controls: Controls,
    press: Option<Choice>,
    pending: Option<Op>,
    overflow: bool,
}
impl Viewer {
    pub(super) fn new(side: UnixStream, focus: fn() -> bool) -> Self {
        Self {
            boot: Some(side),
            link: None,
            screen: None,
            focus,
            wanted: false,
            controls: Controls::default(),
            press: None,
            pending: None,
            overflow: false,
        }
    }
    fn disconnect(&mut self) {
        self.link = None;
        self.screen = None;
        self.pending = None;
        self.press = None;
        self.wanted = false;
        self.controls = Controls::default();
        self.overflow = false;
    }
    fn reset(&mut self, op: Op) {
        self.wanted = false;
        self.controls = Controls::default();
        self.press = None;
        self.pending = Some(op);
    }
    fn append(&mut self, stamp: Stamp, more: Vec<Input>) {
        if !self.wanted || more.is_empty() {
            return;
        }
        let Some(token) = stamp.input else { return };
        let Some(Op::Input {
            token: previous,
            events,
        }) = self.pending.as_mut()
        else {
            if self.pending.is_none() {
                self.pending = Some(Op::Input {
                    token,
                    events: more,
                })
            }
            return;
        };
        if *previous == token && events.len() + more.len() <= MAX_INPUT {
            events.extend(more)
        } else {
            self.overflow = true;
            self.reset(Op::Release {});
        }
    }
    fn receive(&mut self, ui: &Ui<'_>) -> Result<(), ()> {
        if let Some(side) = self.boot.take() {
            self.link = Some(Link::start(side, ui.waker()).map_err(|_| ())?);
        }
        if let Some(link) = &mut self.link
            && let Some(frame) = link.next()?
        {
            if frame.stamp.input.is_none()
                && self
                    .screen
                    .as_ref()
                    .is_some_and(|s| s.stamp.input.is_some())
            {
                self.pending = None;
                self.wanted = false;
                self.controls = Controls::default();
            }
            self.screen = Some(frame);
        }
        Ok(())
    }
    fn submit(&mut self) -> Result<(), ()> {
        if let Some(link) = &mut self.link
            && !link.busy
            && let Some(screen) = &self.screen
        {
            if let Some(op) = self.pending.take() {
                link.send(op)?;
            } else if screen.at.elapsed() >= link::POLL {
                link.send(Op::Poll {})?;
            }
        }
        Ok(())
    }

    fn display(&mut self, ui: &mut Ui<'_>) {
        let Some(screen) = &self.screen else {
            ui.column().fill().items_center().justify_center().gap(14).children(|ui|{
                if self.link.is_some(){
                    ui.heading("Connecting to Linux desktop");
                    ui.text("Checking the private display on this Mac…").muted();
                }else{
                    ui.heading("Desktop disconnected");
                    ui.text("Open a new read-only view from the sandbox overview. No input will be replayed.").muted();
                }
                if ui.button("Close").outline().clicked(){self.disconnect();ui.quit()}
            });
            return;
        };
        let stamp = screen.stamp;
        let age = screen.at.elapsed().as_millis() as u64;
        let bitmap = screen.bitmap.clone();
        let focused = (self.focus)();
        let raw = ui.input();
        let escape = raw.keys.contains(&Key::Escape)
            || raw
                .shortcuts
                .iter()
                .any(|s| s.key == KeyCode::Named(Key::Escape));
        if !focused || escape || raw.cancel || raw.file_hover || !raw.dropped.is_empty() {
            self.press = None;
        }
        if self.wanted
            && (!focused || escape || stamp.input.is_some() && age >= stamp.input_remaining)
        {
            self.reset(Op::Release {});
        }
        let active = self.wanted && stamp.input.is_some();
        let mut choice = None;
        let mut viewport = Rect::new(0., 0., 0., 0.);
        let (width, height) = ui.window_size();
        ui.column().fill().bg(Color::hex(0xf4f7f6)).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .p(12)
                .bg(Color::hex(0xffffff))
                .children(|ui| {
                    ui.row().gap(10).items_center().children(|ui| {
                        ui.text("This Mac").font_semibold();
                        ui.text(format!("{:016x}", stamp.scope.sandbox))
                            .mono()
                            .text_sm();
                        let secs = stamp.remaining.saturating_sub(age).div_ceil(1000);
                        ui.text(format!("View {}∶{:02}", secs / 60, secs % 60))
                            .muted()
                            .text_sm();
                    });
                    ui.row().gap(10).items_center().children(|ui| {
                        if active {
                            let left = stamp.input_remaining.saturating_sub(age).div_ceil(1000);
                            ui.text(format!("Input · {left}s"))
                                .text_color(Color::hex(0x974415))
                                .font_semibold();
                            self.button(ui, "Release input", Choice::Release, true, &mut choice);
                        } else if self.wanted || stamp.input.is_some() || self.pending.is_some() {
                            ui.text("Updating access…").muted();
                        } else {
                            ui.text("Read only")
                                .text_color(Color::hex(0x11695d))
                                .font_semibold();
                            self.button(ui, "Allow input", Choice::Allow, true, &mut choice);
                        }
                        self.button(ui, "Detach", Choice::Detach, true, &mut choice);
                    });
                });
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .px(12)
                .py(7)
                .children(|ui| {
                    ui.row().items_center().gap(6).children(|ui| {
                        for preset in [Size::Small, Size::Standard, Size::Wide] {
                            self.button(
                                ui,
                                &preset.label(),
                                Choice::Resize(preset),
                                active && stamp.size != preset,
                                &mut choice,
                            );
                        }
                    });
                    ui.row().items_center().gap(6).children(|ui| {
                        for (label, input) in [
                            ("Alt+Tab", key(0xff09, 4)),
                            ("Ctrl+C", key(99, 2)),
                            ("Guest Esc", key(0xff1b, 0)),
                        ] {
                            self.button(ui, label, Choice::Chord(input), active, &mut choice);
                        }
                    });
                });
            ui.column()
                .fill()
                .items_center()
                .justify_center()
                .bg(Color::hex(0x10262a))
                .children(|ui| {
                    let (w, h) = stamp.size.dimensions();
                    let (w, h) = (f32::from(w), f32::from(h));
                    let scale = ((width - 16.) / w).min((height - 154.) / h).max(0.01);
                    viewport = ui
                        .image(&bitmap)
                        .alt("Linux desktop")
                        .size((scale * w).floor(), (scale * h).floor())
                        .response()
                        .rect();
                });
            ui.row()
                .items_center()
                .w_fill()
                .justify_between()
                .px(14)
                .py(9)
                .children(|ui| {
                    ui.text(if self.overflow {
                        "Input paused · Approve again"
                    } else if active {
                        "Esc releases input · Resize returns to read only"
                    } else {
                        "Input lasts up to 60 seconds"
                    })
                    .font_medium()
                    .text_sm();
                    ui.text("Clipboard, file sharing and recording off")
                        .muted()
                        .text_sm();
                });
        });
        if ui.input().released {
            self.press = None
        }
        if !focused || escape {
            return;
        }
        match choice {
            Some(Choice::Detach) => {
                self.disconnect();
                ui.quit()
            }
            Some(Choice::Release) => self.reset(Op::Release {}),
            Some(Choice::Allow) => {
                if let Some(challenge) = stamp.challenge {
                    self.wanted = true;
                    self.overflow = false;
                    self.pending = Some(Op::Acquire { challenge });
                }
            }
            Some(Choice::Resize(size)) => {
                if let Some(token) = stamp.input {
                    self.reset(Op::Resize { token, size });
                }
            }
            Some(Choice::Chord(event)) => self.append(stamp, vec![event]),
            None if active => match self.controls.read(ui.input(), viewport, stamp.size) {
                Ok(events) => self.append(stamp, events),
                Err(()) => {
                    self.overflow = true;
                    self.reset(Op::Release {})
                }
            },
            _ => {}
        }
    }

    // Do not let guest Enter/Space activate a focused host widget. Only a
    // matching pointer press AND release in the same trusted control counts.
    fn button(
        &mut self,
        ui: &mut Ui<'_>,
        label: &str,
        action: Choice,
        enabled: bool,
        choice: &mut Option<Choice>,
    ) {
        let button = ui.button(label).small().disabled(!enabled);
        let rect = if matches!(action, Choice::Allow | Choice::Release) {
            button.primary()
        } else {
            button.outline()
        }
        .response()
        .rect();
        let raw = ui.input();
        if enabled
            && !raw.cancel
            && !raw.file_hover
            && raw.dropped.is_empty()
            && raw.pointer.is_some_and(|(x, y)| {
                x >= rect.x && y >= rect.y && x < rect.right() && y < rect.y + rect.h
            })
        {
            if raw.pressed {
                self.press = Some(action)
            }
            if raw.released && self.press == Some(action) {
                *choice = Some(action)
            }
        }
    }
}

impl App for Viewer {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if self.receive(ui).is_err() {
            self.disconnect()
        }
        self.display(ui);
        if self.submit().is_err() {
            self.disconnect();
            ui.request_repaint()
        }
    }
}

fn foreground() -> bool {
    let Some(marker) = objc2::MainThreadMarker::new() else {
        return false;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(marker);
    app.isActive()
        && app.keyWindow().is_some_and(|key| {
            app.mainWindow()
                .is_some_and(|main| std::ptr::eq(&*key, &*main))
        })
}
pub(crate) fn view() -> ExitCode {
    let Ok(fd) = io::stdin().as_fd().try_clone_to_owned() else {
        return ExitCode::FAILURE;
    };
    let socket = UnixStream::from(fd);
    if socket.peer_addr().is_err() {
        return ExitCode::FAILURE;
    }
    let options = cpui::Options::new("Fencel · Linux desktop")
        .size(1056, 808)
        .min_size(800, 640)
        .theme(crate::view::theme());
    if cpui::run(options, Viewer::new(socket, foreground)).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
