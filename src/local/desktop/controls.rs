//! Translate physical key events and the painted viewport only. CPUI's text
//! field also contains platform paste and IME commits. Never inspect it.
use super::rfb::{Input, MAX_INPUT, Size};
use cpui::{Key, KeyCode, Rect, Shortcut};

pub(super) fn key(symbol: u32, modifiers: u8) -> Input {
    Input::Key { symbol, modifiers }
}

fn chord(Shortcut { mods, key: code }: Shortcut) -> Option<Input> {
    if mods.cmd {
        return None;
    }
    let modifiers = u8::from(mods.shift) | u8::from(mods.ctrl) << 1 | u8::from(mods.alt) << 2;
    let symbol = match code {
        KeyCode::Char(c) if !c.is_control() => {
            let c = if mods.shift {
                let plain = b"`1234567890-=[]\\;',./";
                let shifted = b"~!@#$%^&*()_+{}|:\"<>?";
                plain
                    .iter()
                    .position(|&k| char::from(k) == c)
                    .map_or_else(|| c.to_ascii_uppercase(), |i| char::from(shifted[i]))
            } else {
                c
            };
            if c as u32 > 0xff {
                0x01000000 | c as u32
            } else {
                c as u32
            }
        }
        KeyCode::Named(k) => match k {
            Key::Space => 32,
            Key::Backspace => 0xff08,
            Key::Tab => 0xff09,
            Key::Enter => 0xff0d,
            Key::Home => 0xff50,
            Key::Left => 0xff51,
            Key::Up => 0xff52,
            Key::Right => 0xff53,
            Key::Down => 0xff54,
            Key::PageUp => 0xff55,
            Key::PageDown => 0xff56,
            Key::End => 0xff57,
            Key::Delete => 0xffff,
            Key::F1 => 0xffbe,
            Key::F2 => 0xffbf,
            Key::F3 => 0xffc0,
            Key::F4 => 0xffc1,
            Key::F5 => 0xffc2,
            Key::F6 => 0xffc3,
            Key::F7 => 0xffc4,
            Key::F8 => 0xffc5,
            Key::F9 => 0xffc6,
            Key::F10 => 0xffc7,
            Key::F11 => 0xffc8,
            Key::F12 => 0xffc9,
            _ => return None,
        },
        _ => return None,
    };
    Some(key(symbol, modifiers))
}

fn point(input: &cpui::Input, r: Rect, size: Size) -> Option<(u16, u16)> {
    let (x, y) = input.pointer?;
    let (w, h) = size.dimensions();
    let axis = |p: f32, start: f32, span: f32, limit: u16| {
        let delta = (p - start) / span;
        (span > 0. && (0.0..1.).contains(&delta))
            .then(|| ((delta * f32::from(limit)) as u16).min(limit - 1))
    };
    Some((axis(x, r.x, r.w, w)?, axis(y, r.y, r.h, h)?))
}

#[derive(Default)]
pub(super) struct Controls {
    last: Option<(u16, u16)>,
    pressed: bool,
}
impl Controls {
    fn up(&mut self, out: &mut Vec<Input>) {
        if self.pressed
            && let Some((x, y)) = self.last
        {
            out.push(Input::Pointer { x, y, buttons: 0 })
        }
        *self = Self::default();
    }
    pub fn read(&mut self, raw: &cpui::Input, rect: Rect, size: Size) -> Result<Vec<Input>, ()> {
        let mut events = Vec::new();
        if raw.cancel || raw.file_hover || !raw.dropped.is_empty() || !raw.preedit.is_empty() {
            self.up(&mut events);
            return Ok(events);
        }
        if raw.shortcuts.len() > MAX_INPUT {
            return Err(());
        }
        events.extend(raw.shortcuts.iter().copied().filter_map(chord));
        if let Some((x, y)) = point(raw, rect, size) {
            let mut push = |buttons| events.push(Input::Pointer { x, y, buttons });
            if raw.pressed {
                self.pressed = true;
                push(1);
            } else if self.pressed && self.last != Some((x, y)) {
                push(1);
            } else if !self.pressed && (raw.down || raw.released) {
                // A press outside the guest cannot become a drag into it.
                return Ok(events);
            } else if !self.pressed && self.last != Some((x, y)) && !raw.secondary {
                push(0);
            }
            self.last = Some((x, y));
            if self.pressed && (raw.released || !raw.down) {
                push(0);
                self.pressed = false;
            } else if !self.pressed && raw.secondary {
                push(4);
                push(0);
            } else if !self.pressed && raw.scroll.is_finite() && raw.scroll != 0. {
                push(if raw.scroll > 0. { 16 } else { 8 });
            }
        } else {
            self.up(&mut events);
        }
        if events.len() > MAX_INPUT {
            return Err(());
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{Mods, Shortcut};

    fn field() -> Rect {
        Rect::new(20., 98., 512., 320.)
    }
    fn sample(state: &mut Controls, raw: &cpui::Input) -> Vec<Input> {
        state.read(raw, field(), Size::Standard).unwrap()
    }
    #[test]
    fn keyboard_only_accepts_explicit_shortcuts_not_paste_drops_or_composed_text() {
        let mut state = Controls::default();
        let mut raw = cpui::Input::default();
        raw.text = "synthetic-host-clipboard".into();
        raw.shortcuts.push(Shortcut::command('v'));
        raw.keys.push(Key::Copy);
        assert!(sample(&mut state, &raw).is_empty());
        raw.shortcuts.clear();
        assert!(sample(&mut state, &raw).is_empty());
        raw.shortcuts.push(Shortcut::new('k'));
        raw.dropped.push("/tmp/synthetic-host-file".into());
        assert!(sample(&mut state, &raw).is_empty());
        raw.dropped.clear();
        raw.file_hover = true;
        assert!(sample(&mut state, &raw).is_empty());
        raw.file_hover = false;
        raw.preedit = "pending".into();
        assert!(sample(&mut state, &raw).is_empty());
        raw.preedit.clear();
        raw.shortcuts = vec![Shortcut::new(Key::Escape)];
        assert!(sample(&mut state, &raw).is_empty());
    }
    #[test]
    fn maps_layout_and_pairs_modifiers_but_never_forwards_command() {
        let mut raw = cpui::Input::default();
        raw.shortcuts.extend([
            Shortcut::new('1').shift(),
            Shortcut::new('c').ctrl(),
            Shortcut::new(Key::Tab).alt(),
            Shortcut::new(Key::Left).shift(),
            Shortcut::new(Key::Enter),
            Shortcut {
                key: KeyCode::Char('t'),
                mods: Mods {
                    cmd: true,
                    ..Default::default()
                },
            },
        ]);
        let keys = sample(&mut Controls::default(), &raw);
        assert!(
            keys == [
                key(33, 1),
                key(99, 2),
                key(0xff09, 4),
                key(0xff51, 1),
                key(0xff0d, 0)
            ]
        );
        raw.shortcuts = vec![Shortcut::new('a'); MAX_INPUT + 1];
        assert!(Controls::default().read(&raw, field(), Size::Wide).is_err());
    }
    #[test]
    fn scale_clip_scroll_drag_and_release_are_matched_to_the_painted_region() {
        let mut state = Controls::default();
        let mut raw = cpui::Input::default();
        raw.pointer = Some((19., 98.));
        raw.pressed = true;
        raw.down = true;
        assert!(sample(&mut state, &raw).is_empty());
        raw.pointer = Some((276., 258.));
        raw.pressed = false;
        assert!(sample(&mut state, &raw).is_empty());
        raw.pressed = true;
        assert!(
            sample(&mut state, &raw)
                == [Input::Pointer {
                    x: 512,
                    y: 320,
                    buttons: 1
                }]
        );
        raw.pressed = false;
        raw.pointer = Some((531.9, 417.95));
        assert!(
            sample(&mut state, &raw)
                == [Input::Pointer {
                    x: 1023,
                    y: 639,
                    buttons: 1
                }]
        );
        raw.pointer = Some((532., 418.));
        assert!(
            sample(&mut state, &raw)
                == [Input::Pointer {
                    x: 1023,
                    y: 639,
                    buttons: 0
                }]
        );
        raw.down = false;
        raw.pointer = Some((20., 98.));
        raw.scroll = 1.;
        assert!(
            sample(&mut state, &raw).last()
                == Some(&Input::Pointer {
                    x: 0,
                    y: 0,
                    buttons: 16
                })
        );
        raw.scroll = -1.;
        assert!(
            sample(&mut state, &raw).last()
                == Some(&Input::Pointer {
                    x: 0,
                    y: 0,
                    buttons: 8
                })
        );
        raw.scroll = 0.;
        raw.secondary = true;
        assert!(
            sample(&mut state, &raw)
                == [
                    Input::Pointer {
                        x: 0,
                        y: 0,
                        buttons: 4
                    },
                    Input::Pointer {
                        x: 0,
                        y: 0,
                        buttons: 0
                    }
                ]
        );
        raw.pointer = Some((f32::NAN, 0.));
        assert!(sample(&mut state, &raw).is_empty());
    }
}
