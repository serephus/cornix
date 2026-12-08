use core::cell::Cell;
use core::fmt::{self, Write as _};

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_usb::class::cdc_acm::{Receiver, Sender};
use embassy_usb::driver::Driver;

use crate::config::KEY_COUNT;

/// Latest live counters, published by the logic task.
///
/// The export is read-only in this version, so the mutex is only copied from
/// and never held across an await.
pub static SNAPSHOT: Mutex<CriticalSectionRawMutex, Cell<[u32; KEY_COUNT]>> =
    Mutex::new(Cell::new([0; KEY_COUNT]));

pub fn publish(counts: &[u32; KEY_COUNT]) {
    SNAPSHOT.lock(|snapshot| snapshot.set(*counts));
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
    let mut line = [0u8; 32];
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
                    let command = &line[..len];
                    if command == b"dump" || command == b"freq" {
                        dump(&mut tx).await;
                    } else if command == b"help" {
                        write_chunks(&mut tx, b"OK commands: dump help\n").await;
                    } else if !command.is_empty() {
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
