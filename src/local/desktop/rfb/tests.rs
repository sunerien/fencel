use super::*;
use std::io::Cursor;

#[derive(Default)]
struct Fixture {
    incoming: Cursor<Vec<u8>>,
    sent: Vec<u8>,
}
impl Read for Fixture {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.incoming.read(buf)
    }
}
impl Write for Fixture {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.sent.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn greeting() -> Vec<u8> {
    let mut hello = b"RFB 003.008\n\x01\x01\0\0\0\0".to_vec();
    hello.extend([
        3, 32, 2, 88, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0,
    ]);
    hello.extend(0_u32.to_be_bytes());
    hello
}
fn start(bytes: Vec<u8>) -> io::Result<Rfb<Fixture>> {
    Rfb::open(
        Fixture {
            incoming: Cursor::new(bytes),
            ..Fixture::default()
        },
        Size::Small,
    )
}
fn rect(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> Vec<u8> {
    let mut out: Vec<_> = [x, y, w, h]
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect();
    out.extend(encoding.to_be_bytes());
    out
}
fn packet(bytes: Vec<u8>) -> Rfb<Fixture> {
    let mut hello = greeting();
    hello.extend(bytes);
    start(hello).unwrap()
}
#[test]
fn only_the_private_raw_profile_and_exact_size_can_negotiate() {
    for (offset, value) in [
        (0, 0),
        (10, b'7'),
        (12, 2),
        (13, 2),
        (17, 1),
        (18, 255),
        (19, 0),
        (20, 0),
        (21, 0),
        (38, 255),
    ] {
        let mut bytes = greeting();
        bytes[offset] = value;
        assert!(start(bytes).is_err(), "offset {offset}");
    }
    let r = start(greeting()).unwrap();
    assert_eq!(&r.stream.sent[..14], b"RFB 003.008\n\x01\0");
    assert_eq!(&r.stream.sent[34..], &[2, 0, 0, 1, 0, 0, 0, 0]);
}
#[test]
fn malformed_rectangles_and_unsolicited_messages_fail_before_payload_reads() {
    for extra in [
        vec![3, 0, 0, 0],
        vec![2],
        vec![1],
        vec![7],
        vec![150],
        vec![248],
        vec![0, 0, 0, 0],
        vec![0, 0, 1, 1],
    ] {
        assert!(packet(extra).frame().is_err());
    }
    for rectangle in [
        rect(0, 0, 0, 1, 0),
        rect(0, 0, 800, 601, 0),
        rect(u16::MAX, 0, 2, 1, 0),
        rect(1, 1, u16::MAX, u16::MAX, 0),
        rect(0, 0, 800, 600, 7),
        rect(0, 0, 800, 600, -223),
    ] {
        let mut wire = vec![0, 0, 0, 1];
        wire.extend(rectangle);
        let end = wire.len() + greeting().len();
        wire.extend(b"clipboard-or-file-canary");
        let mut peer = packet(wire);
        assert!(peer.frame().is_err());
        assert!(peer.stream.incoming.position() as usize <= end);
    }
}
#[test]
fn only_complete_non_overlapping_refreshes_can_replace_pixels() {
    let mut wire = vec![0, 0, 0, 2];
    wire.extend(rect(0, 0, 800, 300, 0));
    wire.extend([0, 248].repeat(800 * 300));
    let mut overlap = wire.clone();
    overlap.extend(rect(0, 299, 800, 300, 0));
    overlap.extend([1, 0].repeat(800 * 300));
    assert!(packet(overlap).frame().is_err());
    wire.extend(rect(0, 300, 800, 300, 0));
    wire.extend([31, 0].repeat(800 * 300));
    let mut peer = packet(wire.clone());
    let frame = peer.frame().unwrap();
    assert_eq!(frame.len(), 800 * 600 * 2);
    assert_eq!(&frame[..2], &[0, 248]);
    assert_eq!(&frame[frame.len() - 2..], &[31, 0]);
    assert_eq!(&peer.stream.sent[42..], &[3, 0, 0, 0, 0, 0, 3, 32, 2, 88]);
    wire.pop();
    assert!(packet(wire).frame().is_err());
}
#[test]
fn input_is_validated_as_a_batch_and_release_clears_the_pointer() {
    let mut peer = packet(vec![]);
    let good = Input::Pointer {
        x: 2,
        y: 1,
        buttons: 1,
    };
    for bad in [
        Input::Pointer {
            x: 800,
            y: 0,
            buttons: 0,
        },
        Input::Pointer {
            x: 0,
            y: 600,
            buttons: 1,
        },
        Input::Pointer {
            x: 0,
            y: 0,
            buttons: 128,
        },
        Input::Key {
            symbol: 0xffeb,
            modifiers: 0,
        },
        Input::Key {
            symbol: 0x0100d800,
            modifiers: 0,
        },
        Input::Key {
            symbol: 65,
            modifiers: 8,
        },
    ] {
        assert!(peer.send(&[good, bad]).is_err());
        assert_eq!(peer.stream.sent.len(), 42);
    }
    peer.send(&[
        good,
        Input::Key {
            symbol: 0xff09,
            modifiers: 4,
        },
    ])
    .unwrap();
    peer.release().unwrap();
    let bytes = &peer.stream.sent[42..];
    assert_eq!(&bytes[..6], &[5, 1, 0, 2, 0, 1]);
    assert_eq!(&bytes[bytes.len() - 6..], &[5, 0, 0, 2, 0, 1]);
    assert_eq!(&bytes[6..14], &[4, 1, 0, 0, 0, 0, 255, 233]);
    assert_eq!(&bytes[30..38], &[4, 0, 0, 0, 0, 0, 255, 233]);
}
