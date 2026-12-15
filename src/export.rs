use core::cell::Cell;
use core::fmt::{self, Write as _};

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_usb::class::cdc_acm::device::{Receiver, Sender};
use embassy_usb::driver::Driver;

use crate::config::KEY_COUNT;
use crate::leds::{self, Color};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Clear,
    Import([u32; KEY_COUNT]),
    RefreshLeds,
}

pub static CONTROL: Channel<CriticalSectionRawMutex, Control, 4> = Channel::new();
pub static CLEAR_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
pub static IMPORT_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

const PRESETS: [(&str, Color); 7] = [
    ("green", (0x00, 0xff, 0x30)),
    ("red", (0xff, 0x00, 0x00)),
    ("blue", (0x00, 0x40, 0xff)),
    ("white", (0xff, 0xff, 0xff)),
    ("amber", (0xff, 0xa0, 0x00)),
    ("cyan", (0x00, 0xff, 0xff)),
    ("off", (0, 0, 0)),
];

/// Latest live counters, published by the logic task.
///
/// The snapshot is copied out under a short critical section and never held
/// across an await.
pub static SNAPSHOT: Mutex<CriticalSectionRawMutex, Cell<[u32; KEY_COUNT]>> =
    Mutex::new(Cell::new([0; KEY_COUNT]));

pub fn publish(counts: &[u32; KEY_COUNT]) {
    SNAPSHOT.lock(|snapshot| snapshot.set(*counts));
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn hex_byte(bytes: &[u8]) -> Option<u8> {
    if bytes.len() != 2 {
        return None;
    }
    Some((hex_nibble(bytes[0])? << 4) | hex_nibble(bytes[1])?)
}

fn parse_color(value: &str) -> Option<Color> {
    for &(name, color) in &PRESETS {
        if value == name {
            return Some(color);
        }
    }

    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 {
        return None;
    }
    let bytes = hex.as_bytes();
    Some((
        hex_byte(&bytes[0..2])?,
        hex_byte(&bytes[2..4])?,
        hex_byte(&bytes[4..6])?,
    ))
}

fn next_color(current: Color) -> Color {
    let index = PRESETS
        .iter()
        .position(|&(_, color)| color == current)
        .map_or(0, |index| (index + 1) % PRESETS.len());
    PRESETS[index].1
}

fn parse_import<'a>(mut args: impl Iterator<Item = &'a str>) -> Option<[u32; KEY_COUNT]> {
    let total = args.next()?.parse::<u64>().ok()?;
    let mut counts = [0u32; KEY_COUNT];
    let mut sum = 0u64;

    for slot in &mut counts {
        let value = args.next()?.parse::<u32>().ok()?;
        *slot = value;
        sum += value as u64;
    }

    if args.next().is_some() || sum != total {
        return None;
    }
    Some(counts)
}

struct FixedBuf<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl fmt::Write for FixedBuf<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        if end > self.buf.len() {
            return Err(fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

async fn write_chunks<'d, D: Driver<'d>>(tx: &mut Sender<'d, D>, data: &[u8]) {
    let max = tx.max_packet_size() as usize;
    for chunk in data.chunks(max) {
        if tx.write_packet(chunk).await.is_err() {
            return;
        }
    }

    // A full-sized final packet is not visible to the host until a short
    // packet (or a zero-length packet) follows it.
    if !data.is_empty() && data.len().is_multiple_of(max) {
        let _ = tx.write_packet(&[]).await;
    }
}

async fn reply_color<'d, D: Driver<'d>>(tx: &mut Sender<'d, D>, color: Color) {
    let mut storage = [0u8; 32];
    let mut out = FixedBuf {
        buf: &mut storage,
        len: 0,
    };
    let _ = writeln!(
        &mut out,
        "OK color #{:02x}{:02x}{:02x}",
        color.0, color.1, color.2
    );

    let len = out.len;
    write_chunks(tx, &storage[..len]).await;
}

async fn dump<'d, D: Driver<'d>>(tx: &mut Sender<'d, D>) {
    let counts = SNAPSHOT.lock(|counts| counts.get());
    let total: u64 = counts.iter().map(|&count| count as u64).sum();

    let mut storage = [0u8; 512];
    let mut out = FixedBuf {
        buf: &mut storage,
        len: 0,
    };

    let _ = write!(&mut out, "OK CORNIX_FREQ 1 {} {}", total, counts[0]);
    for &count in &counts[1..] {
        let _ = write!(&mut out, " {}", count);
    }
    let _ = writeln!(&mut out);

    let len = out.len;
    write_chunks(tx, &storage[..len]).await;
}

pub async fn task<'d, D: Driver<'d>>(mut rx: Receiver<'d, D>, mut tx: Sender<'d, D>) -> ! {
    let mut line = [0u8; 640];
    let mut len = 0usize;
    let mut packet = [0u8; 64];

    loop {
        let n = match rx.read_packet(&mut packet).await {
            Ok(n) => n,
            Err(_) => {
                len = 0;
                rx.wait_connection().await;
                continue;
            }
        };

        for &byte in &packet[..n] {
            match byte {
                b'\r' | b'\n' => {
                    if let Ok(text) = core::str::from_utf8(&line[..len]) {
                        let mut args = text.split_whitespace();
                        match args.next() {
                            Some("dump") | Some("freq") => dump(&mut tx).await,
                            Some("help") => {
                                write_chunks(
                                    &mut tx,
                                    b"OK commands: dump help color [next|green|red|blue|white|amber|cyan|off|RRGGBB] import confirm <total> <42 counts> clear confirm\n",
                                )
                                .await;
                            }
                            Some("color") => match args.next() {
                                None => reply_color(&mut tx, leds::color()).await,
                                Some("next") => {
                                    let color = next_color(leds::color());
                                    leds::set_color(color);
                                    let _ = CONTROL.try_send(Control::RefreshLeds);
                                    reply_color(&mut tx, color).await;
                                }
                                Some(value) => {
                                    if let Some(color) = parse_color(value) {
                                        leds::set_color(color);
                                        let _ = CONTROL.try_send(Control::RefreshLeds);
                                        reply_color(&mut tx, color).await;
                                    } else {
                                        write_chunks(&mut tx, b"ERR bad color\n").await;
                                    }
                                }
                            },
                            Some("import") => {
                                if args.next() == Some("confirm") {
                                    if let Some(counts) = parse_import(args) {
                                        IMPORT_DONE.reset();
                                        CONTROL.send(Control::Import(counts)).await;
                                        IMPORT_DONE.wait().await;
                                        write_chunks(&mut tx, b"OK imported\n").await;
                                    } else {
                                        write_chunks(&mut tx, b"ERR bad import\n").await;
                                    }
                                } else {
                                    write_chunks(
                                        &mut tx,
                                        b"ERR use 'import confirm <total> <42 counts>'\n",
                                    )
                                    .await;
                                }
                            }
                            Some("clear") => {
                                if args.next() == Some("confirm") && args.next().is_none() {
                                    CLEAR_DONE.reset();
                                    CONTROL.send(Control::Clear).await;
                                    CLEAR_DONE.wait().await;
                                    write_chunks(&mut tx, b"OK cleared\n").await;
                                } else {
                                    write_chunks(&mut tx, b"ERR use 'clear confirm'\n").await;
                                }
                            }
                            Some(_) => {
                                write_chunks(&mut tx, b"ERR unknown command\n").await;
                            }
                            None => {}
                        }
                    } else {
                        write_chunks(&mut tx, b"ERR unknown command\n").await;
                    }
                    len = 0;
                }
                _ if len < line.len() => {
                    line[len] = byte;
                    len += 1;
                }
                _ => len = 0,
            }
        }
    }
}
