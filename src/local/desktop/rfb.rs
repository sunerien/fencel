//! A closed RFB 3.8 profile for one guest-side Unix socket. The separate
//! authenticated controller channel is the only way for the view to reach it.
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum Size {
    Small,
    #[default]
    Standard,
    Wide,
}
impl Size {
    pub fn dimensions(self) -> (u16, u16) {
        match self {
            Self::Small => (800, 600),
            Self::Standard => (1024, 640),
            Self::Wide => (1280, 800),
        }
    }
    pub fn bytes(self) -> usize {
        let (w, h) = self.dimensions();
        usize::from(w) * usize::from(h) * 2
    }
    pub fn label(self) -> String {
        let (w, h) = self.dimensions();
        format!("{w}x{h}")
    }
}

pub(super) const MAX_INPUT: usize = 48;

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", deny_unknown_fields)]
pub(super) enum Input {
    Key { symbol: u32, modifiers: u8 },
    Pointer { x: u16, y: u16, buttons: u8 },
}

impl Input {
    fn valid(self, size: Size) -> bool {
        match self {
            Self::Key { symbol, modifiers } => {
                let allowed = match symbol {
                    0x20..=0x7e
                    | 0xa0..=0xff
                    | 0xff08
                    | 0xff09
                    | 0xff0d
                    | 0xff1b
                    | 0xff50..=0xff57
                    | 0xff63
                    | 0xffbe..=0xffc9
                    | 0xffff => true,
                    0x01000100..=0x0110ffff => char::from_u32(symbol - 0x01000000).is_some(),
                    _ => false,
                };
                modifiers <= 7 && allowed
            }
            Self::Pointer { x, y, buttons } => {
                let (w, h) = size.dimensions();
                x < w && y < h && matches!(buttons, 0 | 1 | 2 | 4 | 8 | 16)
            }
        }
    }
}

fn require(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

fn read<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub(super) struct Rfb<T> {
    pub stream: T,
    pub size: Size,
    held: Option<(u16, u16)>,
}

impl<T: Read + Write> Rfb<T> {
    pub fn open(mut stream: T, size: Size) -> io::Result<Self> {
        let banner = b"RFB 003.008\n";
        require(read::<12>(&mut stream)? == *banner)?;
        stream.write_all(banner)?;
        // None is valid only on this container-private descriptor. No VNC
        // password, TLS negotiation or guest-selected extension is supported.
        require(read::<2>(&mut stream)? == [1, 1])?;
        stream.write_all(&[1])?;
        require(read::<4>(&mut stream)? == [0; 4])?;
        stream.write_all(&[0])?;
        let header = read::<24>(&mut stream)?;
        let (w, h) = size.dimensions();
        require(header[..2] == w.to_be_bytes() && header[2..4] == h.to_be_bytes())?;
        require(header[4..8] == [32, 24, 0, 1])?;
        let n = u32::from_be_bytes(header[20..].try_into().unwrap()) as usize;
        let mut discard = [0; 256];
        require(n <= discard.len())?;
        stream.read_exact(&mut discard[..n])?;
        // RGB565, little endian. No compression, cursor, resize, markup,
        // extended clipboard or file encodings. The guest draws its cursor.
        stream.write_all(&[
            0, 0, 0, 0, 16, 16, 0, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0, 0, 0, 0,
        ])?;
        stream.write_all(&[2, 0, 0, 1, 0, 0, 0, 0])?;
        Ok(Self {
            stream,
            size,
            held: None,
        })
    }

    /// A full, fresh update on every request. Never splice pixels from an
    /// earlier session into a new frame, even after a resize or packet loss.
    pub fn frame(&mut self) -> io::Result<Vec<u8>> {
        let (w, h) = self.size.dimensions();
        let [wh, wl] = w.to_be_bytes();
        let [hh, hl] = h.to_be_bytes();
        self.stream.write_all(&[3, 0, 0, 0, 0, 0, wh, wl, hh, hl])?;
        let [message, pad, a, b] = read(&mut self.stream)?;
        let count = u16::from_be_bytes([a, b]);
        require(message == 0 && pad == 0 && (1..=256).contains(&count))?;
        let mut bounds = Vec::with_capacity(count.into());
        let mut pixels = Vec::new();
        let mut used = 0;
        for _ in 0..count {
            let r = read::<12>(&mut self.stream)?;
            let field = |i: usize| usize::from(u16::from_be_bytes([r[i], r[i + 1]]));
            let (x, y, rw, rh) = (field(0), field(2), field(4), field(6));
            let (right, bottom) = (x + rw, y + rh);
            require(
                r[8..] == [0; 4]
                    && rw > 0
                    && rh > 0
                    && right <= usize::from(w)
                    && bottom <= usize::from(h),
            )?;
            require(
                !bounds
                    .iter()
                    .any(|&(a, b, c, d)| x < c && y < d && a < right && b < bottom),
            )?;
            bounds.push((x, y, right, bottom));
            used += rw * rh * 2;
            require(used <= self.size.bytes())?;
            if pixels.is_empty() {
                pixels.resize(self.size.bytes(), 0);
            }
            if rw == usize::from(w) {
                let start = y * rw * 2;
                self.stream
                    .read_exact(&mut pixels[start..start + rw * rh * 2])?;
            } else {
                for line in y..bottom {
                    let start = (line * usize::from(w) + x) * 2;
                    self.stream.read_exact(&mut pixels[start..start + rw * 2])?;
                }
            }
        }
        require(used == self.size.bytes())?;
        Ok(pixels)
    }

    pub fn send(&mut self, events: &[Input]) -> io::Result<()> {
        require(
            !events.is_empty()
                && events.len() <= MAX_INPUT
                && events.iter().all(|e| e.valid(self.size)),
        )?;
        let mut data = Vec::new();
        for &event in events {
            match event {
                Input::Key { symbol, modifiers } => {
                    // Keep modifiers scoped to one chord. Never rely on a later
                    // GUI frame to send a key-up or remember typed text.
                    let mut key = |code: u32, pressed: bool| {
                        data.extend([4, u8::from(pressed), 0, 0]);
                        data.extend(code.to_be_bytes());
                    };
                    let chords = [(1, 0xffe1), (2, 0xffe3), (4, 0xffe9)];
                    for (mask, code) in chords {
                        if modifiers & mask != 0 {
                            key(code, true);
                        }
                    }
                    key(symbol, true);
                    key(symbol, false);
                    for (mask, code) in chords.into_iter().rev() {
                        if modifiers & mask != 0 {
                            key(code, false);
                        }
                    }
                }
                Input::Pointer { x, y, buttons } => {
                    let [a, b] = x.to_be_bytes();
                    let [c, d] = y.to_be_bytes();
                    data.extend([5, buttons, a, b, c, d]);
                    if buttons >= 8 {
                        data.extend([5, 0, a, b, c, d]);
                    }
                    self.held = matches!(buttons, 1 | 2 | 4).then_some((x, y));
                }
            }
        }
        self.stream.write_all(&data)
    }
    pub fn release(&mut self) -> io::Result<()> {
        if let Some((x, y)) = self.held.take() {
            self.send(&[Input::Pointer { x, y, buttons: 0 }])?;
        }
        Ok(())
    }
}
