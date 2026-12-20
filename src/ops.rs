//! Chip operations (detect, read, write, erase, blank check, verify,
//! status register) run on a background thread. Operations on a chip start
//! with a connection check, and a backup is taken before a chip is changed.

use crate::ch341::{Ch341, I2cSpeed, PinStep, UsbAccess};
use crate::chipdb::{Chip, Family, PageMode};
use crate::sfdp;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, Default)]
pub struct WriteSteps {
    pub unprotect: bool,
    pub erase: bool,
    pub blank_check: bool,
    pub write: bool,
    pub verify: bool,
}

#[derive(Clone, Debug)]
pub enum Job {
    Detect,
    Read(Chip),
    Write { chip: Chip, data: Vec<u8>, steps: WriteSteps },
    Erase(Chip),
    BlankCheck(Chip),
    Verify { chip: Chip, data: Vec<u8> },
    ReadStatus,
    WriteStatus(Vec<u8>),
    Unprotect(Chip),
    /// Raw SPI and I2C commands typed in the bus console.
    Bus(Vec<crate::bus::Command>),
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Nothing,
    /// `sfdp` is what the chip reports about itself, when it does.
    Detected { id: Vec<u8>, i2c: Vec<u8>, sfdp: Option<sfdp::Info> },
    Data(Vec<u8>),
    Status(Vec<u8>),
    /// Console transcript lines, and the bytes of the last reply.
    Bus { lines: Vec<crate::bus::Line>, reply: Option<Vec<u8>> },
}

pub enum Msg {
    Log(String),
    Progress(f32, String),
    Done(Result<Outcome>),
}

#[derive(Clone)]
pub struct Context {
    pub tx: Sender<Msg>,
    pub cancel: Arc<AtomicBool>,
    pub skip_ff: bool,
    pub i2c_speed: I2cSpeed,
    /// How to reach the programmer.
    pub usb_access: UsbAccess,
    /// Address pins A2..A0 of an I2C memory (0..7).
    pub i2c_pins: u8,
    /// Check that the chip answers reliably before working on it.
    pub contact_check: bool,
    /// Where to save a copy of the chip before erasing or writing it.
    pub backup_dir: Option<PathBuf>,
}

impl Context {
    fn log(&self, s: impl Into<String>) {
        let _ = self.tx.send(Msg::Log(s.into()));
    }
    fn progress(&self, done: u64, total: u64, what: &str) {
        let f = if total == 0 { 1.0 } else { done as f32 / total as f32 };
        let _ = self.tx.send(Msg::Progress(f, what.to_string()));
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    fn check(&self) -> Result<()> {
        if self.cancelled() {
            Err("Cancelled by user.".into())
        } else {
            Ok(())
        }
    }
}

pub fn run(job: Job, cx: Context) {
    let started = Instant::now();
    let result = (|| {
        let dev = Ch341::open(cx.i2c_speed, cx.usb_access)?;
        cx.log(format!("Programmer opened through {}.", dev.access_name()));
        execute(&dev, job, &cx)
    })();
    if result.is_ok() {
        cx.log(format!("Finished in {:.1} s.", started.elapsed().as_secs_f32()));
    }
    let _ = cx.tx.send(Msg::Done(result));
}

fn execute(dev: &Ch341, job: Job, cx: &Context) -> Result<Outcome> {
    match job {
        Job::Detect => detect(dev, cx),
        Job::Read(chip) => {
            contact_check(dev, &chip, cx)?;
            let data = read_chip(dev, &chip, cx)?;
            cx.log(format!("Read {} bytes.", data.len()));
            Ok(Outcome::Data(data))
        }
        Job::Write { chip, data, steps } => {
            let mut data = data;
            data.resize(chip.size as usize, 0xFF);
            contact_check(dev, &chip, cx)?;
            backup(dev, &chip, cx)?;
            if steps.unprotect && chip.family.is_spi() {
                unprotect(dev, &chip, cx)?;
            }
            if steps.erase {
                erase(dev, &chip, cx)?;
            }
            if steps.blank_check {
                blank_check(dev, &chip, cx)?;
            }
            if steps.write {
                write_chip(dev, &chip, &data, cx, steps.erase)?;
            }
            if steps.verify {
                verify(dev, &chip, &data, cx)?;
            }
            Ok(Outcome::Nothing)
        }
        Job::Erase(chip) => {
            contact_check(dev, &chip, cx)?;
            backup(dev, &chip, cx)?;
            erase(dev, &chip, cx)?;
            Ok(Outcome::Nothing)
        }
        Job::BlankCheck(chip) => {
            contact_check(dev, &chip, cx)?;
            blank_check(dev, &chip, cx)?;
            Ok(Outcome::Nothing)
        }
        Job::Verify { chip, data } => {
            let mut data = data;
            data.resize(chip.size as usize, 0xFF);
            contact_check(dev, &chip, cx)?;
            verify(dev, &chip, &data, cx)?;
            Ok(Outcome::Nothing)
        }
        Job::ReadStatus => {
            dev.spi_begin()?;
            let s = read_status_regs(dev)?;
            dev.spi_end()?;
            cx.log(format!("Status registers: {}", s.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")));
            Ok(Outcome::Status(s))
        }
        Job::WriteStatus(regs) => {
            dev.spi_begin()?;
            spi_cmd(dev, &[0x06])?;
            let mut cmd = vec![0x01];
            cmd.extend_from_slice(&regs);
            spi_cmd(dev, &cmd)?;
            std::thread::sleep(Duration::from_millis(10));
            spi_wait_ready(dev, Duration::from_millis(500), Duration::ZERO)?;
            let s = read_status_regs(dev)?;
            dev.spi_end()?;
            cx.log(format!("Status registers now: {}", s.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")));
            Ok(Outcome::Status(s))
        }
        Job::Unprotect(chip) => {
            contact_check(dev, &chip, cx)?;
            unprotect(dev, &chip, cx)?;
            Ok(Outcome::Nothing)
        }
        Job::Bus(commands) => Ok(bus_console(dev, &commands, cx)),
    }
}

// ================================================================ detect

/// An SPI chip's answer to the ID commands.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SpiId {
    bytes: Vec<u8>,
    /// True when the standard three-byte ID command answered, which is the
    /// form of ID the chip list holds.
    standard: bool,
}

/// Ask an SPI chip for its ID, trying the older commands when the standard
/// one gets no answer. `None` means nothing answered. The bus must be open.
fn read_spi_id(dev: &Ch341) -> Result<Option<SpiId>> {
    let invalid = |v: &[u8]| v.iter().all(|&b| b == 0xFF) || v.iter().all(|&b| b == 0x00);
    let mut id = dev.spi_transfer(&[0x9F], 3)?;
    let standard = !invalid(&id);
    if !standard {
        id = dev.spi_transfer(&[0x90, 0, 0, 0], 2)?;
        if invalid(&id) {
            id = dev.spi_transfer(&[0xAB, 0, 0, 0], 2)?;
        }
        if invalid(&id) {
            id = dev.spi_transfer(&[0x15], 2)?;
            if id.first() == Some(&0x7F) {
                id = dev.spi_transfer(&[0x15], 4)?;
            }
        }
    }
    Ok(if invalid(&id) { None } else { Some(SpiId { bytes: id, standard }) })
}

/// Read the chip's own description. It is read twice and only trusted when
/// both readings agree. The bus must be open.
fn read_self_description(dev: &Ch341, cx: &Context) -> Result<Option<sfdp::Info>> {
    let read = || sfdp::read_parameters(|addr, len| dev.spi_transfer(&sfdp::read_command(addr), len));
    let first = read()?;
    if first.is_some() && read()? != first {
        cx.log("Warning: the chip described itself differently on two readings, so that description is ignored. Check the connection.");
        return Ok(None);
    }
    Ok(first)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn detect(dev: &Ch341, cx: &Context) -> Result<Outcome> {
    dev.spi_begin()?;
    let found = read_spi_id(dev)?;
    let sfdp = if found.is_some() { read_self_description(dev, cx)? } else { None };
    dev.spi_end()?;
    let mut id = found.map(|f| f.bytes).unwrap_or_default();
    let mut i2c = Vec::new();
    if id.is_empty() {
        id.clear();
        cx.log("No SPI flash answered. Looking for I2C memory...");
        for a in 0x50..=0x57u8 {
            if dev.i2c_probe(a)? {
                i2c.push(a);
            }
        }
    } else {
        cx.log(format!("Chip ID: {}", hex(&id)));
    }
    Ok(Outcome::Detected { id, i2c, sfdp })
}

// ================================================================ bus console

/// Run console commands in order. They are sent exactly as given: no
/// connection check, protection handling or backup applies here. The first
/// failure ends the run and is reported as the last transcript line.
fn bus_console(dev: &Ch341, commands: &[crate::bus::Command], cx: &Context) -> Outcome {
    use crate::bus::{Line, LineKind, Op};
    let mut lines: Vec<Line> = Vec::new();
    let mut reply: Option<Vec<u8>> = None;
    let mut spi_open = false;
    let result: Result<()> = (|| {
        for (n, command) in commands.iter().enumerate() {
            cx.check()?;
            cx.progress(n as u64, commands.len() as u64, "Bus commands");
            lines.push(Line::new(LineKind::Command, format!("> {}", command.text)));
            // The SPI pins are driven only while SPI commands run.
            if spi_open && !matches!(command.op, Op::Spi { .. } | Op::Delay(_)) {
                spi_open = false;
                dev.spi_end()?;
            }
            match &command.op {
                Op::Spi { tx, read } => {
                    if !spi_open {
                        dev.spi_begin()?;
                        spi_open = true;
                    }
                    let back = dev.spi_transfer(tx, *read)?;
                    if back.is_empty() {
                        lines.push(Line::new(LineKind::Note, format!("  sent {} byte{}", tx.len(), if tx.len() == 1 { "" } else { "s" })));
                    } else {
                        lines.extend(crate::bus::hex_lines(&back).into_iter().map(|t| Line::new(LineKind::Reply, format!("  {t}"))));
                        reply = Some(back);
                    }
                }
                Op::I2c { addr, write, read } => {
                    if !dev.i2c_probe(*addr)? {
                        return Err(format!("No device answered at I2C address 0x{addr:02X}."));
                    }
                    if *read > 0 {
                        let back = dev.i2c_read(*addr, write, *read)?;
                        lines.extend(crate::bus::hex_lines(&back).into_iter().map(|t| Line::new(LineKind::Reply, format!("  {t}"))));
                        reply = Some(back);
                    } else if !write.is_empty() {
                        dev.i2c_write(*addr, write, &[])?;
                        lines.push(Line::new(LineKind::Note, format!("  wrote {} byte{}", write.len(), if write.len() == 1 { "" } else { "s" })));
                    } else {
                        lines.push(Line::new(LineKind::Note, "  the device answered"));
                    }
                }
                Op::Scan => {
                    let mut found = Vec::new();
                    for addr in crate::bus::SCAN_FIRST..=crate::bus::SCAN_LAST {
                        cx.check()?;
                        if dev.i2c_probe(addr)? {
                            found.push(addr);
                        }
                    }
                    lines.extend(crate::bus::scan_report(&found).into_iter().map(|l| Line::new(l.kind, format!("  {}", l.text))));
                }
                Op::Delay(ms) => {
                    let until = Instant::now() + Duration::from_millis(*ms);
                    while Instant::now() < until {
                        cx.check()?;
                        std::thread::sleep(Duration::from_millis(10).min(until.saturating_duration_since(Instant::now())));
                    }
                }
            }
        }
        Ok(())
    })();
    if spi_open {
        let _ = dev.spi_end();
    }
    if let Err(e) = result {
        lines.push(Line::new(LineKind::Error, format!("  {e}")));
    }
    Outcome::Bus { lines, reply }
}

// ================================================================ safety checks

/// How many times the ID is read during a connection check.
const CONTACT_ID_READS: usize = 5;
/// Bytes read twice at each sample position during a connection check.
const CONTACT_SAMPLE: u64 = 256;

/// Positions sampled by the connection check: start, middle and end of the
/// part of the chip reachable with a three-byte address.
fn contact_sample_offsets(size: u64) -> Vec<u64> {
    let reach = size.min(1 << 24);
    if reach <= CONTACT_SAMPLE {
        return vec![0];
    }
    let last = reach - CONTACT_SAMPLE;
    let mut v = vec![0, (reach / 2).min(last), last];
    v.dedup();
    v
}

/// Make sure an SPI flash chip answers the same way every time before any
/// work is done on it. A loose clip or bad contact shows up as answers that
/// change between readings.
fn contact_check(dev: &Ch341, chip: &Chip, cx: &Context) -> Result<()> {
    if !cx.contact_check || chip.family != Family::SpiNor {
        return Ok(());
    }
    const ADVICE: &str = "Reseat the clip or socket, check pin 1, and try again.";
    dev.spi_begin()?;
    let r: Result<()> = (|| {
        let first = read_spi_id(dev)?;
        for _ in 1..CONTACT_ID_READS {
            if read_spi_id(dev)? != first {
                return Err(format!("Connection check failed: the chip gave a different ID each time it was asked. {ADVICE}"));
            }
        }
        match (&first, &chip.id) {
            (None, Some(_)) => return Err(format!("Connection check failed: the chip did not answer. {ADVICE}")),
            (None, None) => {}
            (Some(found), Some(expected)) if found.standard && !expected.is_empty() => {
                let n = expected.len().min(found.bytes.len());
                if found.bytes[..n] != expected[..n] {
                    cx.log(format!(
                        "Warning: the chip answers with ID {} but {} (ID {}) is selected. Use Detect to make sure the right chip is chosen.",
                        hex(&found.bytes),
                        chip.display_name(),
                        hex(expected)
                    ));
                }
            }
            _ => {}
        }
        for offset in contact_sample_offsets(chip.size) {
            let mut cmd = vec![0x03];
            cmd.extend(addr_bytes(offset, 3));
            let len = CONTACT_SAMPLE.min(chip.size) as usize;
            let a = dev.spi_transfer(&cmd, len)?;
            let b = dev.spi_transfer(&cmd, len)?;
            if a != b {
                return Err(format!("Connection check failed: the same part of the chip read back differently twice. {ADVICE}"));
            }
        }
        Ok(())
    })();
    let _ = dev.spi_end();
    r?;
    cx.log("Connection check passed.");
    Ok(())
}

/// Save a copy of the chip before it is changed. Any failure stops the
/// operation, so the chip is never changed without the copy it was promised.
fn backup(dev: &Ch341, chip: &Chip, cx: &Context) -> Result<()> {
    let Some(dir) = &cx.backup_dir else { return Ok(()) };
    cx.log("Backing up the chip before changing it...");
    let data = read_chip(dev, chip, cx).map_err(|e| format!("The backup could not be read, so the chip was left untouched. {e}"))?;
    if data.iter().all(|&b| b == 0xFF) {
        cx.log("The chip is empty, so there is nothing to back up.");
        return Ok(());
    }
    match crate::backup::store(dir, chip.display_name(), &data, std::time::SystemTime::now()) {
        Ok(crate::backup::Stored::New(path)) => cx.log(format!("Backup saved to {}", path.display())),
        Ok(crate::backup::Stored::AlreadySaved(path)) => cx.log(format!("The chip's contents are already backed up in {}", path.display())),
        Err(e) => return Err(format!("The backup could not be saved, so the chip was left untouched: {e}")),
    }
    Ok(())
}

// ================================================================ dispatch

fn read_chip(dev: &Ch341, chip: &Chip, cx: &Context) -> Result<Vec<u8>> {
    let mut buf = vec![0xFFu8; chip.size as usize];
    match chip.family {
        Family::SpiNor => spi_nor_read(dev, chip, &mut buf, cx)?,
        Family::SpiEeprom | Family::SpiFram => spi_ee_read(dev, chip, &mut buf, cx)?,
        f if f.is_i2c() => i2c_read(dev, chip, &mut buf, cx)?,
        Family::Microwire => mw_read(dev, chip, &mut buf, cx)?,
        _ => return Err(unsupported(chip)),
    }
    Ok(buf)
}

fn write_chip(dev: &Ch341, chip: &Chip, data: &[u8], cx: &Context, erased: bool) -> Result<()> {
    match chip.family {
        Family::SpiNor => spi_nor_write(dev, chip, data, cx, erased || cx.skip_ff),
        Family::SpiEeprom | Family::SpiFram => spi_ee_write(dev, chip, data, cx),
        f if f.is_i2c() => i2c_write(dev, chip, data, cx),
        Family::Microwire => mw_write(dev, chip, data, cx),
        _ => Err(unsupported(chip)),
    }
}

fn erase(dev: &Ch341, chip: &Chip, cx: &Context) -> Result<()> {
    match chip.family {
        Family::SpiNor => spi_nor_erase(dev, chip, cx),
        Family::Microwire => mw_erase(dev, chip, cx),
        _ => {
            cx.log("This chip has no erase command: filling it with FF.");
            let ff = vec![0xFF; chip.size as usize];
            match chip.family {
                Family::SpiEeprom | Family::SpiFram => spi_ee_write(dev, chip, &ff, cx),
                f if f.is_i2c() => i2c_write(dev, chip, &ff, cx),
                _ => Err(unsupported(chip)),
            }
        }
    }
}

fn blank_check(dev: &Ch341, chip: &Chip, cx: &Context) -> Result<()> {
    cx.log("Blank check...");
    let data = read_chip(dev, chip, cx)?;
    match data.iter().position(|&b| b != 0xFF) {
        None => {
            cx.log("The chip is blank.");
            Ok(())
        }
        Some(p) => Err(format!("The chip is not blank: byte at 0x{p:06X} is {:02X}.", data[p])),
    }
}

fn verify(dev: &Ch341, chip: &Chip, data: &[u8], cx: &Context) -> Result<()> {
    cx.log("Verifying...");
    let back = read_chip(dev, chip, cx)?;
    let diffs: Vec<usize> = back.iter().zip(data).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
    if diffs.is_empty() {
        cx.log("Verify OK: the chip matches the buffer.");
        Ok(())
    } else {
        let first = diffs[0];
        Err(format!(
            "Verify failed: {} bytes differ. First at 0x{first:06X}: chip {:02X}, buffer {:02X}.",
            diffs.len(),
            back[first],
            data[first]
        ))
    }
}

fn unprotect(dev: &Ch341, chip: &Chip, cx: &Context) -> Result<()> {
    if !chip.family.is_spi() {
        cx.log("Unprotect applies to SPI chips only.");
        return Ok(());
    }
    dev.spi_begin()?;
    let before = spi_status(dev)?;
    spi_cmd(dev, &[0x06])?;
    spi_cmd(dev, &[0x01, 0x00])?;
    std::thread::sleep(Duration::from_millis(10));
    spi_wait_ready(dev, Duration::from_millis(500), Duration::from_millis(5))?;
    let after = spi_status(dev)?;
    dev.spi_end()?;
    cx.log(format!("Protection removed (status {before:02X} -> {after:02X})."));
    if after & 0x9C != 0 {
        cx.log("Warning: some protection bits are still set. The WP pin may be held low.");
    }
    Ok(())
}

fn unsupported(chip: &Chip) -> String {
    format!("{} ({}) is listed but not yet supported by this version.", chip.display_name(), chip.family.label())
}

// ================================================================ SPI helpers

fn spi_cmd(dev: &Ch341, cmd: &[u8]) -> Result<()> {
    dev.spi_transfer(cmd, 0).map(|_| ())
}

fn spi_status(dev: &Ch341) -> Result<u8> {
    Ok(dev.spi_transfer(&[0x05], 1)?[0])
}

fn read_status_regs(dev: &Ch341) -> Result<Vec<u8>> {
    let mut v = vec![spi_status(dev)?];
    v.push(dev.spi_transfer(&[0x35], 1)?[0]);
    v.push(dev.spi_transfer(&[0x15], 1)?[0]);
    Ok(v)
}

/// Wait until the busy bit clears.
fn spi_wait_ready(dev: &Ch341, timeout: Duration, interval: Duration) -> Result<Duration> {
    let start = Instant::now();
    loop {
        if spi_status(dev)? & 0x01 == 0 {
            return Ok(start.elapsed());
        }
        if start.elapsed() > timeout {
            return Err("The chip stayed busy too long.".into());
        }
        if !interval.is_zero() {
            std::thread::sleep(interval);
        }
    }
}

fn addr_bytes(addr: u64, n: usize) -> Vec<u8> {
    (0..n).rev().map(|i| (addr >> (8 * i)) as u8).collect()
}

/// Split the chip into dies: (die index, start, length).
fn dies(chip: &Chip) -> Vec<(u8, u64, u64)> {
    let n = chip.dies.max(1) as u64;
    let per = chip.size / n;
    (0..n).map(|d| (d as u8, d * per, per)).collect()
}

fn select_die(dev: &Ch341, chip: &Chip, die: u8) -> Result<()> {
    if chip.dies > 1 {
        spi_cmd(dev, &[0xC2, die])?;
    }
    Ok(())
}

fn nor_addr_len(per_die: u64, dev: &Ch341) -> Result<usize> {
    if per_die > 1 << 24 {
        spi_cmd(dev, &[0xB7])?;
        Ok(4)
    } else {
        Ok(3)
    }
}

// ================================================================ SPI NOR

fn spi_nor_read(dev: &Ch341, chip: &Chip, buf: &mut [u8], cx: &Context) -> Result<()> {
    dev.spi_begin()?;
    let total = chip.size;
    let r: Result<()> = (|| {
        for (die, start, len) in dies(chip) {
            select_die(dev, chip, die)?;
            let alen = nor_addr_len(len, dev)?;
            let block = 64 * 1024u64;
            let mut off = 0u64;
            while off < len {
                let n = block.min(len - off);
                let mut cmd = vec![0x03];
                cmd.extend(addr_bytes(off, alen));
                let dst = &mut buf[(start + off) as usize..(start + off + n) as usize];
                let base = start + off;
                let ok = dev.spi_read_long(&cmd, dst, |d| {
                    cx.progress(base + d as u64, total, "Reading");
                    !cx.cancelled()
                })?;
                if !ok {
                    return Err("Cancelled by user.".into());
                }
                off += n;
            }
        }
        Ok(())
    })();
    let _ = dev.spi_end();
    r
}

fn spi_nor_erase(dev: &Ch341, chip: &Chip, cx: &Context) -> Result<()> {
    dev.spi_begin()?;
    let r: Result<()> = (|| {
        for (die, _, _) in dies(chip) {
            select_die(dev, chip, die)?;
            cx.log(if chip.dies > 1 { format!("Erasing die {die}...") } else { "Erasing chip...".into() });
            spi_cmd(dev, &[0x06])?;
            spi_cmd(dev, &[0xC7])?;
            let start = Instant::now();
            let timeout = Duration::from_secs(400);
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let secs = start.elapsed().as_secs_f32();
                let _ = cx.tx.send(Msg::Progress((secs / 60.0).min(0.99), format!("Erasing ({secs:.0} s)")));
                if spi_status(dev)? & 1 == 0 {
                    break;
                }
                cx.check()?;
                if start.elapsed() > timeout {
                    return Err("Erase did not finish in time.".into());
                }
            }
            let took = start.elapsed();
            cx.log(format!("Erase took {:.1} s.", took.as_secs_f32()));
            if took < Duration::from_secs(1) {
                cx.log("Warning: the erase finished very quickly; it probably failed (is the chip protected?).");
            }
        }
        Ok(())
    })();
    let _ = dev.spi_end();
    r
}

fn spi_nor_write(dev: &Ch341, chip: &Chip, data: &[u8], cx: &Context, skip_blank: bool) -> Result<()> {
    dev.spi_begin()?;
    let total = chip.size;
    let r: Result<()> = (|| {
        for (die, start, len) in dies(chip) {
            select_die(dev, chip, die)?;
            let alen = nor_addr_len(len, dev)?;
            let part = &data[start as usize..(start + len) as usize];
            match chip.page {
                PageMode::AaiWord => spi_nor_write_aai(dev, part, alen, start, total, cx)?,
                PageMode::SingleByte => {
                    for (i, &b) in part.iter().enumerate() {
                        if b == 0xFF && skip_blank {
                            continue;
                        }
                        spi_cmd(dev, &[0x06])?;
                        let mut cmd = vec![0x02];
                        cmd.extend(addr_bytes(i as u64, alen));
                        cmd.push(b);
                        spi_cmd(dev, &cmd)?;
                        spi_wait_ready(dev, Duration::from_millis(100), Duration::ZERO)?;
                        if i % 256 == 0 {
                            cx.progress(start + i as u64, total, "Writing");
                            cx.check()?;
                        }
                    }
                    spi_cmd(dev, &[0x04])?;
                }
                PageMode::Bytes(_) => {
                    let page = chip.page_bytes() as usize;
                    for (pi, chunk) in part.chunks(page).enumerate() {
                        if skip_blank && chunk.iter().all(|&b| b == 0xFF) {
                            continue;
                        }
                        let addr = (pi * page) as u64;
                        spi_cmd(dev, &[0x06])?;
                        let mut cmd = vec![0x02];
                        cmd.extend(addr_bytes(addr, alen));
                        cmd.extend_from_slice(chunk);
                        spi_cmd(dev, &cmd)?;
                        spi_wait_ready(dev, Duration::from_millis(200), Duration::ZERO)?;
                        cx.progress(start + addr + chunk.len() as u64, total, "Writing");
                        cx.check()?;
                    }
                }
            }
        }
        Ok(())
    })();
    let _ = dev.spi_end();
    r?;
    cx.log("Write complete.");
    Ok(())
}

fn spi_nor_write_aai(dev: &Ch341, part: &[u8], alen: usize, base: u64, total: u64, cx: &Context) -> Result<()> {
    spi_cmd(dev, &[0x06])?;
    let mut first = true;
    for (i, w) in part.chunks(2).enumerate() {
        let mut cmd = vec![0xAD];
        if first {
            cmd.extend(addr_bytes(0, alen));
            first = false;
        }
        cmd.push(w[0]);
        cmd.push(*w.get(1).unwrap_or(&0xFF));
        spi_cmd(dev, &cmd)?;
        spi_wait_ready(dev, Duration::from_millis(100), Duration::ZERO)?;
        if i % 128 == 0 {
            cx.progress(base + i as u64 * 2, total, "Writing");
            if cx.cancelled() {
                spi_cmd(dev, &[0x04])?;
                return Err("Cancelled by user.".into());
            }
        }
    }
    spi_cmd(dev, &[0x04])?;
    spi_wait_ready(dev, Duration::from_millis(100), Duration::ZERO)?;
    Ok(())
}

// ================================================================ SPI EEPROM / F-RAM

/// Opcode with the ninth address bit folded in for 512-byte parts, plus address bytes.
fn spi_ee_cmd(chip: &Chip, op: u8, addr: u64) -> Vec<u8> {
    if chip.size <= 512 {
        vec![op | (((addr >> 8) as u8 & 1) << 3), addr as u8]
    } else if chip.size <= 65536 {
        let mut v = vec![op];
        v.extend(addr_bytes(addr, 2));
        v
    } else {
        let mut v = vec![op];
        v.extend(addr_bytes(addr, 3));
        v
    }
}

fn spi_ee_read(dev: &Ch341, chip: &Chip, buf: &mut [u8], cx: &Context) -> Result<()> {
    dev.spi_begin()?;
    let total = chip.size;
    let r: Result<()> = (|| {
        // Parts of 512 bytes need the high address bit in the opcode, so read in halves.
        let block = if chip.size <= 512 { 256 } else { 64 * 1024 };
        let mut off = 0u64;
        while off < total {
            let n = (block as u64).min(total - off);
            let cmd = spi_ee_cmd(chip, 0x03, off);
            let base = off;
            let ok = dev.spi_read_long(&cmd, &mut buf[off as usize..(off + n) as usize], |d| {
                cx.progress(base + d as u64, total, "Reading");
                !cx.cancelled()
            })?;
            if !ok {
                return Err("Cancelled by user.".into());
            }
            off += n;
        }
        Ok(())
    })();
    let _ = dev.spi_end();
    r
}

fn spi_ee_write(dev: &Ch341, chip: &Chip, data: &[u8], cx: &Context) -> Result<()> {
    dev.spi_begin()?;
    let fram = chip.family == Family::SpiFram;
    let page = if fram { 256 } else { chip.page_bytes().max(1) as usize };
    let total = chip.size;
    let r: Result<()> = (|| {
        for (pi, chunk) in data[..total as usize].chunks(page).enumerate() {
            let addr = (pi * page) as u64;
            spi_cmd(dev, &[0x06])?;
            let mut cmd = spi_ee_cmd(chip, 0x02, addr);
            cmd.extend_from_slice(chunk);
            spi_cmd(dev, &cmd)?;
            if !fram {
                spi_wait_ready(dev, Duration::from_millis(50), Duration::ZERO)?;
            }
            cx.progress(addr + chunk.len() as u64, total, "Writing");
            cx.check()?;
        }
        Ok(())
    })();
    let _ = dev.spi_end();
    r?;
    cx.log("Write complete.");
    Ok(())
}

// ================================================================ I2C

/// Device address and address bytes for a memory location.
fn i2c_target(chip: &Chip, pins: u8, addr: u64) -> (u8, Vec<u8>) {
    let at = chip.addr_type.unwrap_or(if chip.size > 2048 { 5 } else { 1 });
    let base = 0x50 | (pins & 7);
    match at {
        0 => ((addr & 0x7F) as u8, Vec::new()),
        1 => (base, vec![addr as u8]),
        2 | 3 | 4 => {
            let mask = (1u8 << (at - 1)) - 1;
            let hi = (addr >> 8) as u8 & mask;
            ((base & !mask) | hi, vec![addr as u8])
        }
        6 | 7 => {
            let mask = if at == 6 { 1 } else { 3 };
            let hi = (addr >> 16) as u8 & mask;
            ((base & !mask) | hi, addr_bytes(addr & 0xFFFF, 2))
        }
        _ => (base, addr_bytes(addr & 0xFFFF, 2)),
    }
}

fn i2c_read(dev: &Ch341, chip: &Chip, buf: &mut [u8], cx: &Context) -> Result<()> {
    let total = chip.size;
    let block = if chip.addr_type == Some(0) { 128 } else { 256 };
    let mut off = 0u64;
    while off < total {
        let n = (block as u64).min(total - off);
        let (devaddr, a) = i2c_target(chip, cx.i2c_pins, off);
        let data = dev.i2c_read(devaddr, &a, n as usize)?;
        buf[off as usize..(off + n) as usize].copy_from_slice(&data);
        off += n;
        cx.progress(off, total, "Reading");
        cx.check()?;
    }
    Ok(())
}

fn i2c_write(dev: &Ch341, chip: &Chip, data: &[u8], cx: &Context) -> Result<()> {
    let total = chip.size;
    let fram = chip.family == Family::I2cFram;
    let page = if fram { 64 } else { chip.page_bytes().max(1) as usize };
    for (pi, chunk) in data[..total as usize].chunks(page).enumerate() {
        let addr = (pi * page) as u64;
        let (devaddr, a) = i2c_target(chip, cx.i2c_pins, addr);
        dev.i2c_write(devaddr, &a, chunk)?;
        if !fram {
            // Acknowledge polling: the chip ignores its address while it is busy.
            let start = Instant::now();
            loop {
                if dev.i2c_probe(devaddr)? {
                    break;
                }
                if start.elapsed() > Duration::from_millis(50) {
                    return Err(format!("The chip did not answer after writing address 0x{addr:06X}. Is it write-protected (WP pin)?"));
                }
            }
        }
        cx.progress(addr + chunk.len() as u64, total, "Writing");
        cx.check()?;
    }
    cx.log("Write complete.");
    Ok(())
}

// ================================================================ Microwire

// Pin roles: D0 chip select, D3 clock, D5 data to chip, D7 data from chip.
const MW_DIR: u8 = 0x29;

fn mw_level(selected: bool, clk: bool, di: bool) -> u8 {
    // The 93xx adapter wires chip select straight through: high selects the chip.
    (selected as u8) | ((clk as u8) << 3) | ((di as u8) << 5)
}

fn mw_bits(steps: &mut Vec<PinStep>, value: u32, count: u32) {
    for i in (0..count).rev() {
        let bit = (value >> i) & 1 == 1;
        steps.push(PinStep::Out(mw_level(true, false, bit)));
        steps.push(PinStep::Out(mw_level(true, true, bit)));
    }
    steps.push(PinStep::Out(mw_level(true, false, false)));
}

fn mw_deselect(steps: &mut Vec<PinStep>) {
    steps.push(PinStep::Out(mw_level(false, false, false)));
}

fn mw_begin(dev: &Ch341) -> Result<()> {
    dev.pins_run(&[PinStep::Dir(MW_DIR), PinStep::Out(mw_level(false, false, false))]).map(|_| ())
}

/// Send start bit, two opcode bits and the address/extra bits.
fn mw_command(dev: &Ch341, op: u32, addr: u32, addr_bits: u32, data: Option<(u32, u32)>) -> Result<()> {
    let mut s = vec![PinStep::Out(mw_level(true, false, false))];
    mw_bits(&mut s, (1 << 2) | op, 3);
    s.pop();
    mw_bits(&mut s, addr, addr_bits);
    if let Some((value, bits)) = data {
        s.pop();
        mw_bits(&mut s, value, bits);
    }
    mw_deselect(&mut s);
    dev.pins_run(&s).map(|_| ())
}

/// Wait for the ready signal after a write or erase.
fn mw_wait(dev: &Ch341) -> Result<()> {
    let start = Instant::now();
    loop {
        let back = dev.pins_run(&[PinStep::Out(mw_level(true, false, false)), PinStep::DelayUs(5), PinStep::Sample])?;
        if back.first().is_some_and(|b| b & 0x80 != 0) {
            break;
        }
        if start.elapsed() > Duration::from_millis(50) {
            let _ = dev.pins_run(&[PinStep::Out(mw_level(false, false, false))]);
            return Err("The chip did not finish writing in time.".into());
        }
    }
    dev.pins_run(&[PinStep::Out(mw_level(false, false, false))]).map(|_| ())
}

fn mw_addr_bits(chip: &Chip) -> u32 {
    chip.addr_bits.unwrap_or(7)
}

fn mw_read(dev: &Ch341, chip: &Chip, buf: &mut [u8], cx: &Context) -> Result<()> {
    mw_begin(dev)?;
    let ab = mw_addr_bits(chip);
    let wbits = chip.microwire_word_bits();
    let total_bits = chip.size as usize * 8;
    // READ (10) from address 0, then clock out the whole memory.
    let mut s = vec![PinStep::Out(mw_level(true, false, false))];
    mw_bits(&mut s, 0b110, 3);
    s.pop();
    mw_bits(&mut s, 0, ab);
    dev.pins_run(&s)?;
    let mut bits = Vec::with_capacity(total_bits);
    let chunk = 256;
    while bits.len() < total_bits {
        let n = chunk.min(total_bits - bits.len());
        let mut s = Vec::with_capacity(n * 3);
        for _ in 0..n {
            s.push(PinStep::Out(mw_level(true, true, false)));
            s.push(PinStep::Sample);
            s.push(PinStep::Out(mw_level(true, false, false)));
        }
        let back = dev.pins_run(&s)?;
        bits.extend(back.iter().map(|b| b & 0x80 != 0));
        cx.progress(bits.len() as u64 / 8, chip.size, "Reading");
        if cx.cancelled() {
            let _ = dev.pins_run(&[PinStep::Out(mw_level(false, false, false))]);
            return Err("Cancelled by user.".into());
        }
    }
    dev.pins_run(&[PinStep::Out(mw_level(false, false, false))])?;
    let _ = wbits; // words are stored most significant byte first, which equals bit order
    for (i, byte) in buf.iter_mut().enumerate() {
        *byte = (0..8).fold(0u8, |acc, k| (acc << 1) | bits[i * 8 + k] as u8);
    }
    Ok(())
}

fn mw_enable(dev: &Ch341, ab: u32) -> Result<()> {
    mw_command(dev, 0b00, 0b11 << (ab - 2), ab, None)
}

fn mw_disable(dev: &Ch341, ab: u32) -> Result<()> {
    mw_command(dev, 0b00, 0, ab, None)
}

fn mw_write(dev: &Ch341, chip: &Chip, data: &[u8], cx: &Context) -> Result<()> {
    mw_begin(dev)?;
    let ab = mw_addr_bits(chip);
    let wbytes = (chip.microwire_word_bits() / 8) as usize;
    mw_enable(dev, ab)?;
    let total = chip.size;
    let r: Result<()> = (|| {
        for (i, w) in data[..total as usize].chunks(wbytes).enumerate() {
            let value = w.iter().fold(0u32, |acc, &b| (acc << 8) | b as u32);
            mw_command(dev, 0b01, i as u32, ab, Some((value, chip.microwire_word_bits())))?;
            mw_wait(dev)?;
            if i % 16 == 0 {
                cx.progress((i * wbytes) as u64, total, "Writing");
                cx.check()?;
            }
        }
        Ok(())
    })();
    let _ = mw_disable(dev, ab);
    r?;
    cx.progress(total, total, "Writing");
    cx.log("Write complete.");
    Ok(())
}

fn mw_erase(dev: &Ch341, chip: &Chip, cx: &Context) -> Result<()> {
    mw_begin(dev)?;
    let ab = mw_addr_bits(chip);
    mw_enable(dev, ab)?;
    cx.log("Erasing chip...");
    let r = mw_command(dev, 0b00, 0b10 << (ab - 2), ab, None).and_then(|_| mw_wait(dev));
    let _ = mw_disable(dev, ab);
    r?;
    cx.log("Erase complete.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_samples_stay_inside_the_chip() {
        assert_eq!(contact_sample_offsets(128), [0]);
        assert_eq!(contact_sample_offsets(256), [0]);
        assert_eq!(contact_sample_offsets(8 << 20), [0, 4 << 20, (8 << 20) - 256]);
        // larger chips are sampled within reach of a three-byte address
        assert_eq!(contact_sample_offsets(32 << 20), [0, 8 << 20, (16 << 20) - 256]);
        for size in [300u64, 512, 4096, 1 << 20] {
            assert!(contact_sample_offsets(size).iter().all(|o| o + CONTACT_SAMPLE <= size));
        }
    }
}
