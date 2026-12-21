//! A serial (UART) terminal for a device's debug port, and a reader that turns
//! a boot loader's memory dump in the log into bytes in the buffer.
//!
//! A CH341 switched to UART mode, like any USB-to-serial adapter, appears to
//! the system as a serial port (COMx on Windows, /dev/tty* on Linux and macOS).
//! This talks to that port through the operating system, which is the ordinary
//! way a debug console is reached; it does not use the programmer's SPI path.
//!
//! The port I/O has not been exercised against real hardware yet. The dump
//! reader below is covered by tests and works on text alone.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Baud rates offered, fastest-common first. 115200 is the usual debug speed.
pub const BAUDS: [u32; 8] = [115200, 57600, 38400, 19200, 9600, 230400, 460800, 921600];

/// The most dump bytes kept from one session.
pub const MAX_DUMP: usize = 64 << 20;

/// The largest hole between two dump rows that is filled rather than taken as
/// the start of a separate dump.
const MAX_GAP: u64 = 4096;

/// How the bytes of a printed word sit in memory. A dump command prints each
/// word as a number, so on a little-endian device the first byte in memory is
/// the last two digits of the word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordOrder {
    /// Work it out from the text column beside the hex, when there is one.
    Auto,
    /// The first two digits of a word are the first byte in memory.
    HighFirst,
    /// The last two digits of a word are the first byte in memory.
    LowFirst,
}

impl WordOrder {
    pub const ALL: [WordOrder; 3] = [WordOrder::Auto, WordOrder::HighFirst, WordOrder::LowFirst];

    pub fn label(self) -> &'static str {
        match self {
            WordOrder::Auto => "Byte order: automatic",
            WordOrder::HighFirst => "Byte order: as printed",
            WordOrder::LowFirst => "Byte order: words reversed",
        }
    }
}

/// A row parsed from a memory-dump listing (U-Boot `md`, `hexdump -C`, `xxd`
/// and the common `addr: hex text` form that many loaders print).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DumpLine {
    pub address: u64,
    /// Bytes in each printed word: 1, 2 or 4.
    pub width: usize,
    /// The bytes in the order the digits were printed.
    pub bytes: Vec<u8>,
    /// The text column, when the row has one with a character for every byte.
    pub text: Option<String>,
}

/// Read one memory-dump row, or `None` if the text is not one. The form is an
/// address, then a colon or space, then two or more hex words of the same
/// size, optionally followed by a text column.
pub fn parse_dump_line(line: &str) -> Option<DumpLine> {
    let line = line.trim_end_matches(['\r', '\n']).trim_start();
    let end = line.find(|c: char| c == ':' || c.is_whitespace())?;
    let addr_text = &line[..end];
    let digits = addr_text.strip_prefix("0x").unwrap_or(addr_text);
    if digits.is_empty() || digits.len() > 16 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let address = u64::from_str_radix(digits, 16).ok()?;
    let mut rest = &line[end..];
    rest = rest.strip_prefix(':').unwrap_or(rest);

    let mut bytes = Vec::new();
    let mut width = 0;
    let mut count = 0;
    loop {
        let token_start = rest.trim_start_matches([' ', '\t']);
        let gap = if rest[..rest.len() - token_start.len()].contains('\t') { 3 } else { rest.len() - token_start.len() };
        if token_start.is_empty() || token_start.starts_with('|') {
            break;
        }
        // A wide gap is the space before the text column. A double space is
        // also how some listings split a row of single bytes in the middle.
        if count > 0 && (gap >= 3 || (gap == 2 && !(width == 1 && count % 8 == 0))) {
            break;
        }
        let token_end = token_start.find(char::is_whitespace).unwrap_or(token_start.len());
        let token = &token_start[..token_end];
        let digits = token.strip_prefix("0x").unwrap_or(token);
        let fits = matches!(digits.len(), 2 | 4 | 8)
            && digits.bytes().all(|b| b.is_ascii_hexdigit())
            && (width == 0 || digits.len() / 2 == width);
        if !fits {
            break;
        }
        width = digits.len() / 2;
        for pair in digits.as_bytes().chunks(2) {
            bytes.push(u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?);
        }
        count += 1;
        rest = &token_start[token_end..];
    }
    // a single value on a line is more likely a register print than a dump row
    if count < 2 {
        return None;
    }
    Some(DumpLine { address, width, text: text_column(rest, bytes.len()), bytes })
}

/// The text column of a row: what follows the hex, if it has exactly one
/// character for each byte.
fn text_column(rest: &str, len: usize) -> Option<String> {
    let trimmed = rest.trim_start_matches([' ', '\t']);
    if let Some(inner) = trimmed.strip_prefix('|') {
        let inner = inner.strip_suffix('|').unwrap_or(inner);
        return (inner.chars().count() == len).then(|| inner.to_string());
    }
    // without bars the column may itself begin with spaces, so count from the end
    let chars: Vec<char> = rest.chars().collect();
    if chars.len() <= len {
        return None;
    }
    let (before, column) = chars.split_at(chars.len() - len);
    before.iter().all(|c| *c == ' ' || *c == '\t').then(|| column.iter().collect())
}

/// How a dump command shows bytes in its text column.
fn shown(bytes: impl Iterator<Item = u8>) -> String {
    bytes.map(|b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect()
}

/// One stretch of dump rows whose addresses follow on from each other.
struct Run {
    start: u64,
    width: usize,
    bytes: Vec<u8>,
    /// Rows whose text column fits the digits as printed, and reversed.
    high: usize,
    low: usize,
    /// The bytes of the last row, and whether a `*` (repeat) line followed it.
    last_row: Vec<u8>,
    repeat: bool,
}

/// A memory dump gathered from the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dump {
    pub start: u64,
    pub bytes: Vec<u8>,
    /// The byte order the words were put in.
    pub order: WordOrder,
    /// False when the order was a guess: words of more than one byte, set to
    /// automatic, and no text column to tell from.
    pub order_known: bool,
    /// How many separate dumps were seen; the largest is the one returned.
    pub runs: usize,
}

/// Gathers dump rows as they arrive, so a long dump does not depend on how
/// much of the log is still kept. Rows are joined only when each one's address
/// follows the one before it, so a stray line that merely looks like a dump
/// row stays on its own and cannot displace the real dump.
#[derive(Default)]
pub struct Collector {
    runs: Vec<Run>,
    size: usize,
    full: bool,
}

impl Collector {
    /// True once the size limit was reached and later rows were left out.
    pub fn full(&self) -> bool {
        self.full
    }

    /// Bytes gathered so far in the largest dump.
    pub fn largest(&self) -> usize {
        self.runs.iter().map(|r| r.bytes.len()).max().unwrap_or(0)
    }

    /// Take one complete line of the log.
    pub fn push_line(&mut self, line: &str) {
        if line.trim() == "*" {
            // the listing left out rows identical to the one before
            if let Some(run) = self.runs.last_mut() {
                run.repeat = true;
            }
            return;
        }
        let Some(row) = parse_dump_line(line) else { return };
        if self.size + row.bytes.len() > MAX_DUMP {
            self.full = true;
            return;
        }
        let joins = self.runs.last().is_some_and(|run| {
            let end = run.start + run.bytes.len() as u64;
            let limit = if run.repeat { (MAX_DUMP - self.size) as u64 } else { MAX_GAP };
            run.width == row.width
                && row.address >= end
                && row.address - end <= limit
                && (row.address - end) % row.width as u64 == 0
        });
        if !joins {
            self.runs.push(Run { start: row.address, width: row.width, bytes: Vec::new(), high: 0, low: 0, last_row: Vec::new(), repeat: false });
        }
        let run = self.runs.last_mut().expect("a run was just made if there was none");
        let gap = (row.address - (run.start + run.bytes.len() as u64)) as usize;
        if gap > 0 {
            if run.repeat && !run.last_row.is_empty() {
                let pattern = run.last_row.clone();
                run.bytes.extend(pattern.iter().cycle().take(gap));
            } else {
                run.bytes.resize(run.bytes.len() + gap, 0xFF);
            }
        }
        run.repeat = false;
        if row.width > 1 {
            if let Some(text) = &row.text {
                let as_printed = shown(row.bytes.iter().copied()) == *text;
                let reversed = shown(row.bytes.chunks(row.width).flat_map(|w| w.iter().rev().copied())) == *text;
                run.high += usize::from(as_printed && !reversed);
                run.low += usize::from(reversed && !as_printed);
            }
        }
        self.size += gap + row.bytes.len();
        run.bytes.extend_from_slice(&row.bytes);
        run.last_row = row.bytes;
    }

    /// The largest dump seen (the latest, of equals), with its words put in
    /// memory order. `None` if no dump rows arrived.
    pub fn best(&self, order: WordOrder) -> Option<Dump> {
        let mut best: Option<&Run> = None;
        for run in &self.runs {
            if best.is_none_or(|b| run.bytes.len() >= b.bytes.len()) {
                best = Some(run);
            }
        }
        let run = best?;
        let (order, order_known) = match order {
            WordOrder::Auto if run.width == 1 => (WordOrder::HighFirst, true),
            WordOrder::Auto if run.low > run.high => (WordOrder::LowFirst, true),
            WordOrder::Auto => (WordOrder::HighFirst, run.high > run.low),
            chosen => (chosen, true),
        };
        let mut bytes = run.bytes.clone();
        if order == WordOrder::LowFirst {
            for word in bytes.chunks_exact_mut(run.width) {
                word.reverse();
            }
        }
        Some(Dump { start: run.start, bytes, order, order_known, runs: self.runs.len() })
    }
}

/// Gather the dump in a block of log text.
#[cfg(test)]
pub fn collect_dump(text: &str, order: WordOrder) -> Option<Dump> {
    let mut collector = Collector::default();
    for line in text.lines() {
        collector.push_line(line);
    }
    collector.best(order)
}

// ----------------------------------------------------------- the live port

/// A message from the reader thread of an open port.
pub enum FromPort {
    /// Bytes received.
    Data(Vec<u8>),
    /// The port closed or failed, with a reason.
    Closed(String),
}

/// An open serial port: a thread reads it and sends bytes back; writes go
/// through the handle. Dropping it, or calling `close`, stops the thread.
pub struct Port {
    name: String,
    writer: Box<dyn PortWrite + Send>,
    stop: Arc<AtomicBool>,
    pub rx: Receiver<FromPort>,
}

trait PortWrite {
    fn write(&self, data: &[u8]) -> Result<(), String>;
}

impl Port {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn send(&self, data: &[u8]) -> Result<(), String> {
        self.writer.write(data)
    }

    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        self.close();
    }
}

/// List the serial ports the system reports.
pub fn ports() -> Vec<String> {
    imp::ports()
}

/// Open a port at a baud rate (8 data bits, no parity, one stop bit).
pub fn open(name: &str, baud: u32) -> Result<Port, String> {
    imp::open_port(name, baud)
}

/// Build a Port from a platform reader/writer pair.
fn spawn(name: String, reader: impl FnMut(&mut [u8]) -> std::io::Result<usize> + Send + 'static, writer: Box<dyn PortWrite + Send>) -> Port {
    let (tx, rx): (Sender<FromPort>, Receiver<FromPort>) = std::sync::mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buf = [0u8; 4096];
        while !stop_thread.load(Ordering::SeqCst) {
            match reader(&mut buf) {
                Ok(0) => std::thread::sleep(std::time::Duration::from_millis(5)),
                Ok(n) => {
                    if tx.send(FromPort::Data(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => {
                    let _ = tx.send(FromPort::Closed(e.to_string()));
                    break;
                }
            }
        }
    });
    Port { name, writer, stop, rx }
}

// ----------------------------------------------------------- Windows

#[cfg(windows)]
mod imp {
    use super::{spawn, Port, PortWrite};
    use std::os::raw::c_void;
    use std::sync::Mutex;

    #[allow(non_snake_case)]
    extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, sec: *const c_void, disp: u32, flags: u32, template: isize) -> isize;
        fn CloseHandle(h: isize) -> i32;
        fn ReadFile(h: isize, buf: *mut u8, len: u32, read: *mut u32, ov: *mut c_void) -> i32;
        fn WriteFile(h: isize, buf: *const u8, len: u32, written: *mut u32, ov: *mut c_void) -> i32;
        fn SetCommState(h: isize, dcb: *const Dcb) -> i32;
        fn SetCommTimeouts(h: isize, t: *const Timeouts) -> i32;
        fn QueryDosDeviceW(name: *const u16, buf: *mut u16, len: u32) -> u32;
    }

    #[repr(C)]
    struct Dcb {
        dcb_length: u32,
        baud_rate: u32,
        flags: u32,
        reserved: u16,
        xon_lim: u16,
        xoff_lim: u16,
        byte_size: u8,
        parity: u8,
        stop_bits: u8,
        xon_char: i8,
        xoff_char: i8,
        error_char: i8,
        eof_char: i8,
        evt_char: i8,
        reserved1: u16,
    }

    #[repr(C)]
    struct Timeouts {
        read_interval: u32,
        read_total_mult: u32,
        read_total_const: u32,
        write_total_mult: u32,
        write_total_const: u32,
    }

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const INVALID: isize = -1;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    pub fn ports() -> Vec<String> {
        let mut out = Vec::new();
        for n in 1..=256u32 {
            let name = format!("COM{n}");
            let mut buf = [0u16; 512];
            let len = unsafe { QueryDosDeviceW(wide(&name).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
            if len > 0 {
                out.push(name);
            }
        }
        out
    }

    struct Handle(isize);
    unsafe impl Send for Handle {}
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    struct Writer(std::sync::Arc<Handle>, Mutex<()>);
    impl PortWrite for Writer {
        fn write(&self, data: &[u8]) -> Result<(), String> {
            let _guard = self.1.lock().unwrap();
            let mut done = 0u32;
            let ok = unsafe { WriteFile(self.0 .0, data.as_ptr(), data.len() as u32, &mut done, std::ptr::null_mut()) };
            if ok == 0 || done as usize != data.len() {
                return Err("could not write to the port".into());
            }
            Ok(())
        }
    }

    pub fn open_port(name: &str, baud: u32) -> Result<Port, String> {
        // \\.\COM10 and higher need the device-namespace prefix
        let path = format!("\\\\.\\{name}");
        let handle = unsafe { CreateFileW(wide(&path).as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, 0, 0) };
        if handle == INVALID || handle == 0 {
            return Err(format!("{name} could not be opened. It may be in use by another program, or not present."));
        }
        let handle = std::sync::Arc::new(Handle(handle));
        let dcb = Dcb {
            dcb_length: std::mem::size_of::<Dcb>() as u32,
            baud_rate: baud,
            // fBinary (bit 0) set; no parity, no flow control
            flags: 0x0001,
            reserved: 0,
            xon_lim: 0,
            xoff_lim: 0,
            byte_size: 8,
            parity: 0,
            stop_bits: 0,
            xon_char: 0,
            xoff_char: 0,
            error_char: 0,
            eof_char: 0,
            evt_char: 0,
            reserved1: 0,
        };
        if unsafe { SetCommState(handle.0, &dcb) } == 0 {
            return Err(format!("{name} opened but the baud rate could not be set."));
        }
        // return from reads quickly so the thread can check the stop flag
        let timeouts = Timeouts { read_interval: u32::MAX, read_total_mult: 0, read_total_const: 0, write_total_mult: 0, write_total_const: 1000 };
        unsafe { SetCommTimeouts(handle.0, &timeouts) };
        let reader_handle = handle.clone();
        let reader = move |buf: &mut [u8]| {
            let mut done = 0u32;
            let ok = unsafe { ReadFile(reader_handle.0, buf.as_mut_ptr(), buf.len() as u32, &mut done, std::ptr::null_mut()) };
            if ok == 0 {
                Err(std::io::Error::other("the port was lost"))
            } else {
                Ok(done as usize)
            }
        };
        Ok(spawn(name.to_string(), reader, Box::new(Writer(handle, Mutex::new(())))))
    }
}

// ----------------------------------------------------------- Unix

#[cfg(not(windows))]
mod imp {
    use super::{spawn, Port, PortWrite};
    use std::os::raw::{c_int, c_void};
    use std::sync::Arc;

    // large enough for the struct on Linux and macOS; extra bytes are ignored
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Termios {
        bytes: [u8; 128],
    }

    // The open flags, the speed type and the speed values differ between
    // Linux and the BSD family, which macOS belongs to.
    #[cfg(target_os = "linux")]
    mod os {
        pub type Speed = std::os::raw::c_uint;
        pub const O_NOCTTY: std::os::raw::c_int = 0x0100;
        pub const O_NONBLOCK: std::os::raw::c_int = 0x0800;

        /// Linux names each speed with a code.
        pub fn speed(baud: u32) -> Option<Speed> {
            Some(match baud {
                9600 => 0o15,
                19200 => 0o16,
                38400 => 0o17,
                57600 => 0o10001,
                115200 => 0o10002,
                230400 => 0o10003,
                460800 => 0o10004,
                921600 => 0o10007,
                _ => return None,
            })
        }
    }

    #[cfg(not(target_os = "linux"))]
    mod os {
        pub type Speed = std::os::raw::c_ulong;
        pub const O_NOCTTY: std::os::raw::c_int = 0x2_0000;
        pub const O_NONBLOCK: std::os::raw::c_int = 0x0004;

        /// Here a speed is simply the rate itself.
        pub fn speed(baud: u32) -> Option<Speed> {
            Some(baud as Speed)
        }
    }

    extern "C" {
        fn open(path: *const std::os::raw::c_char, flags: c_int, ...) -> c_int;
        fn close(fd: c_int) -> c_int;
        fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
        fn tcsetattr(fd: c_int, actions: c_int, termios: *const Termios) -> c_int;
        fn cfsetispeed(termios: *mut Termios, speed: os::Speed) -> c_int;
        fn cfsetospeed(termios: *mut Termios, speed: os::Speed) -> c_int;
        fn cfmakeraw(termios: *mut Termios);
    }

    const O_RDWR: c_int = 0x0002;
    const TCSANOW: c_int = 0;

    /// True for the errors that only mean "nothing right now, try again".
    fn retry(e: &std::io::Error) -> bool {
        matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted)
    }

    pub fn ports() -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/dev") {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("ttyUSB") || name.starts_with("ttyACM") || name.starts_with("tty.") || name.starts_with("cu.") {
                    out.push(format!("/dev/{name}"));
                }
            }
        }
        out.sort();
        out
    }

    struct Fd(c_int);
    unsafe impl Send for Fd {}
    unsafe impl Sync for Fd {}
    impl Drop for Fd {
        fn drop(&mut self) {
            unsafe { close(self.0) };
        }
    }

    struct Writer(Arc<Fd>);
    impl PortWrite for Writer {
        fn write(&self, data: &[u8]) -> Result<(), String> {
            // the port is non-blocking, so a write may take only part at a time
            let mut sent = 0;
            let mut waits = 0;
            while sent < data.len() {
                let n = unsafe { write(self.0 .0, data[sent..].as_ptr() as *const c_void, data.len() - sent) };
                if n > 0 {
                    sent += n as usize;
                    continue;
                }
                let e = std::io::Error::last_os_error();
                waits += 1;
                if (n < 0 && !retry(&e)) || waits > 200 {
                    return Err("could not write to the port".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(())
        }
    }

    pub fn open_port(name: &str, baud: u32) -> Result<Port, String> {
        let speed = os::speed(baud).ok_or_else(|| format!("{baud} baud is not available on this system."))?;
        let path: Vec<u8> = name.bytes().chain([0]).collect();
        let fd = unsafe { open(path.as_ptr() as *const std::os::raw::c_char, O_RDWR | os::O_NOCTTY | os::O_NONBLOCK) };
        if fd < 0 {
            return Err(format!("{name} could not be opened. Check that it exists and that you have permission."));
        }
        let fd = Arc::new(Fd(fd));
        unsafe {
            let mut t = Termios { bytes: [0; 128] };
            if tcgetattr(fd.0, &mut t) != 0 {
                return Err(format!("{name} opened but could not be set up as a serial port."));
            }
            cfmakeraw(&mut t);
            if cfsetispeed(&mut t, speed) != 0 || cfsetospeed(&mut t, speed) != 0 || tcsetattr(fd.0, TCSANOW, &t) != 0 {
                return Err(format!("{name} opened but the baud rate could not be set."));
            }
        }
        let read_fd = fd.clone();
        let reader = move |buf: &mut [u8]| {
            let n = unsafe { read(read_fd.0, buf.as_mut_ptr() as *mut c_void, buf.len()) };
            if n >= 0 {
                return Ok(n as usize);
            }
            // nothing waiting is normal; anything else means the port is gone
            let e = std::io::Error::last_os_error();
            if retry(&e) {
                Ok(0)
            } else {
                Err(e)
            }
        };
        Ok(spawn(name.to_string(), reader, Box::new(Writer(fd))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_u_boot_dump_line_is_read() {
        let line = "1fc00000: 12345678 9abcdef0 deadbeef cafebabe    .4Vx........";
        let got = parse_dump_line(line).unwrap();
        assert_eq!((got.address, got.width), (0x1fc0_0000, 4));
        assert_eq!(got.bytes, [0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0xde, 0xad, 0xbe, 0xef, 0xca, 0xfe, 0xba, 0xbe]);
        assert_eq!(got.text, None); // the column is too short to be one character a byte
        // byte form, with a 0x address and no text column
        let got = parse_dump_line("0x2000  de ad be ef 00 11").unwrap();
        assert_eq!((got.address, got.width, got.bytes.len()), (0x2000, 1, 6));
        // not dump lines
        assert!(parse_dump_line("U-Boot 2016.05 (Jan 01 2020)").is_none());
        assert!(parse_dump_line("ok").is_none());
        assert!(parse_dump_line("reg: deadbeef").is_none()); // a single value
        assert!(parse_dump_line("").is_none());
    }

    #[test]
    fn a_row_split_in_the_middle_is_read_whole() {
        let line = "00000010  7f 45 4c 46 02 01 01 00  00 00 00 00 00 00 00 41  |.ELF...........A|";
        let got = parse_dump_line(line).unwrap();
        assert_eq!((got.address, got.width, got.bytes.len()), (0x10, 1, 16));
        assert_eq!(got.bytes[15], 0x41);
        assert_eq!(got.text.as_deref(), Some(".ELF...........A"));
        // pairs of bytes with the text two spaces away
        let got = parse_dump_line("00000000: 7f45 4c46 0201 0100  .ELF....").unwrap();
        assert_eq!((got.width, got.bytes.len()), (2, 8));
        assert_eq!(got.text.as_deref(), Some(".ELF...."));
    }

    #[test]
    fn a_block_of_dump_lines_becomes_one_run() {
        let log = "=> md 1000 4\n\
                   00001000: 00010203 04050607 08090a0b 0c0d0e0f    ................\n\
                   00001010: 10111213 14151617 18191a1b 1c1d1e1f    ................\n\
                   => \n";
        let dump = collect_dump(log, WordOrder::Auto).unwrap();
        assert_eq!(dump.start, 0x1000);
        assert_eq!(dump.bytes.len(), 32);
        assert_eq!(dump.bytes[0..4], [0, 1, 2, 3]);
        assert_eq!(dump.bytes[16], 0x10);
        assert!(!dump.order_known); // dots only: the text cannot tell
        // a gap between lines is filled so addresses stay aligned
        let log = "1000: 00000000 00000000\n1010: 11111111 11111111\n";
        let dump = collect_dump(log, WordOrder::Auto).unwrap();
        assert_eq!(dump.start, 0x1000);
        assert_eq!(dump.bytes.len(), 24);
        assert_eq!(dump.bytes[8..16], [0xFF; 8]);
        assert_eq!(dump.bytes[16], 0x11);
        assert!(collect_dump("no dump here\njust text\n", WordOrder::Auto).is_none());
    }

    #[test]
    fn the_text_column_tells_the_byte_order() {
        // a little-endian device: memory holds "U-Boot 2", printed as two numbers
        let log = "80000000: 6f422d55 3220746f    U-Boot 2\n";
        let dump = collect_dump(log, WordOrder::Auto).unwrap();
        assert_eq!((dump.order, dump.order_known), (WordOrder::LowFirst, true));
        assert_eq!(dump.bytes, b"U-Boot 2");
        // a big-endian device prints the same memory the other way round
        let log = "80000000: 552d426f 6f742032    U-Boot 2\n";
        let dump = collect_dump(log, WordOrder::Auto).unwrap();
        assert_eq!((dump.order, dump.order_known), (WordOrder::HighFirst, true));
        assert_eq!(dump.bytes, b"U-Boot 2");
        // and the choice can be made by hand
        let dump = collect_dump("0: 6f422d55 3220746f\n", WordOrder::LowFirst).unwrap();
        assert_eq!(dump.bytes, b"U-Boot 2");
    }

    #[test]
    fn a_stray_line_does_not_displace_the_dump() {
        let log = "00000004: dead beef\n\
                   9f000000: 00010203 04050607\n\
                   9f000008: 08090a0b 0c0d0e0f\n\
                   ffff0000: 12 34 bytes read\n";
        let dump = collect_dump(log, WordOrder::HighFirst).unwrap();
        assert_eq!((dump.start, dump.bytes.len(), dump.runs), (0x9f00_0000, 16, 3));
        // running the command again keeps the later copy
        let log = "100: 01 02\n102: 03 04\n100: 0a 0b\n102: 0c 0d\n";
        assert_eq!(collect_dump(log, WordOrder::Auto).unwrap().bytes, [0x0a, 0x0b, 0x0c, 0x0d]);
    }

    #[test]
    fn left_out_repeated_rows_are_put_back() {
        let log = "00000000  aa bb aa bb\n*\n00000010  01 02 03 04\n";
        let dump = collect_dump(log, WordOrder::Auto).unwrap();
        assert_eq!(dump.bytes.len(), 20);
        assert_eq!(dump.bytes[4..16], [0xaa, 0xbb, 0xaa, 0xbb, 0xaa, 0xbb, 0xaa, 0xbb, 0xaa, 0xbb, 0xaa, 0xbb]);
        assert_eq!(dump.bytes[16..], [1, 2, 3, 4]);
    }
}
