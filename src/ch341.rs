//! Talks to a CH341A USB adapter and offers SPI, I2C and pin-level
//! (Microwire) primitives. Three ways to reach the adapter are supported:
//! the chip maker's Windows driver, the WinUSB driver built into Windows,
//! and libusb-1.0 (loaded at run time when it is present). No vendor DLL
//! and no extra crates are needed.

#![allow(clippy::upper_case_acronyms)]

use std::ffi::c_void;

pub type Result<T> = std::result::Result<T, String>;

/// Largest buffer sent in one request.
const MAX_TRANSFER: usize = 0x1000;
const PACKET: usize = 32;

/// USB identity and bulk endpoints of the adapter.
const USB_VID: u16 = 0x1A86;
const USB_PID: u16 = 0x5512;
const EP_OUT: u8 = 0x02;
const EP_IN: u8 = 0x82;
const USB_TIMEOUT_MS: u32 = 1000;

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Guid {
        pub d1: u32,
        pub d2: u16,
        pub d3: u16,
        pub d4: [u8; 8],
    }

    #[repr(C)]
    pub struct InterfaceData {
        pub cb_size: u32,
        pub class: Guid,
        pub flags: u32,
        pub reserved: usize,
    }

    pub const INVALID: isize = -1;
    pub const DIGCF_PRESENT: u32 = 0x02;
    pub const DIGCF_DEVICEINTERFACE: u32 = 0x10;
    pub const GENERIC_RW: u32 = 0x8000_0000 | 0x4000_0000;
    pub const SHARE_RW: u32 = 3;
    pub const OPEN_EXISTING: u32 = 3;
    pub const ATTR_NORMAL: u32 = 0x80;
    pub const FLAG_OVERLAPPED: u32 = 0x4000_0000;
    pub const ERROR_SEM_TIMEOUT: u32 = 121;

    #[link(name = "setupapi")]
    extern "system" {
        pub fn SetupDiGetClassDevsW(class: *const Guid, enumerator: *const u16, parent: isize, flags: u32) -> isize;
        pub fn SetupDiEnumDeviceInterfaces(set: isize, info: *const c_void, class: *const Guid, index: u32, data: *mut InterfaceData) -> i32;
        pub fn SetupDiGetDeviceInterfaceDetailW(set: isize, data: *const InterfaceData, detail: *mut u8, size: u32, required: *mut u32, info: *mut c_void) -> i32;
        pub fn SetupDiDestroyDeviceInfoList(set: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateFileW(name: *const u16, access: u32, share: u32, sec: *const c_void, disposition: u32, flags: u32, template: isize) -> isize;
        pub fn DeviceIoControl(h: isize, code: u32, inb: *const c_void, insz: u32, outb: *mut c_void, outsz: u32, ret: *mut u32, ov: *mut c_void) -> i32;
        pub fn CloseHandle(h: isize) -> i32;
        pub fn GetLastError() -> u32;
        pub fn LoadLibraryW(name: *const u16) -> isize;
        pub fn GetProcAddress(module: isize, name: *const u8) -> *mut c_void;
    }

    #[link(name = "winusb", kind = "raw-dylib")]
    extern "system" {
        pub fn WinUsb_Initialize(device: isize, handle: *mut isize) -> i32;
        pub fn WinUsb_Free(handle: isize) -> i32;
        pub fn WinUsb_SetPipePolicy(handle: isize, pipe: u8, policy: u32, len: u32, value: *const c_void) -> i32;
        pub fn WinUsb_WritePipe(handle: isize, pipe: u8, buf: *const u8, len: u32, done: *mut u32, ov: *mut c_void) -> i32;
        pub fn WinUsb_ReadPipe(handle: isize, pipe: u8, buf: *mut u8, len: u32, done: *mut u32, ov: *mut c_void) -> i32;
    }

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn last_error() -> u32 {
        unsafe { GetLastError() }
    }
}

/// Device interface class the chip maker's CH341 driver registers.
#[cfg(windows)]
const CH341_INTERFACE: sys::Guid = sys::Guid { d1: 0x5446F048, d2: 0x98B4, d3: 0x4EF0, d4: [0x96, 0xE8, 0x27, 0x99, 0x4B, 0xAC, 0x0D, 0x00] };

/// Device interface class Windows registers for every USB device.
#[cfg(windows)]
const USB_DEVICE_INTERFACE: sys::Guid = sys::Guid { d1: 0xA5DCBF10, d2: 0x6530, d3: 0x11D2, d4: [0x90, 0x1F, 0x00, 0xC0, 0x4F, 0xB9, 0x51, 0xED] };

/// Driver request code for all bulk traffic through the chip maker's driver.
const IOCTL_BULK: u32 = 0x0022_3CD0;
const REQ_WRITE: u32 = 7;
const REQ_WRITE_READ: u32 = 0x14;

// Command bytes understood by the chip.
const CMD_SPI_STREAM: u8 = 0xA8;
const CMD_I2C_STREAM: u8 = 0xAA;
const CMD_UIO_STREAM: u8 = 0xAB;
const I2C_STA: u8 = 0x74;
const I2C_STO: u8 = 0x75;
const I2C_OUT: u8 = 0x80;
const I2C_IN: u8 = 0xC0;
const I2C_SET: u8 = 0x60;
const I2C_END: u8 = 0x00;
const UIO_IN: u8 = 0x00;
const UIO_DIR: u8 = 0x40;
const UIO_OUT: u8 = 0x80;
const UIO_US: u8 = 0xC0;
const UIO_END: u8 = 0x20;

/// Pin directions/levels while in SPI mode: D0 chip select, D3 clock, D5 data out.
const SPI_DIR: u8 = 0x29;
const SPI_IDLE: u8 = 0x21;
const SPI_PARK: u8 = 0x01;
// Pin levels while SPI is clocked by hand: chip selected and clock low, and the clock pin.
const SLOW_SPI_SELECTED: u8 = 0x16;
const SLOW_SPI_CLOCK: u8 = 0x08;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum I2cSpeed {
    K20,
    K100,
    K400,
    K750,
}

impl I2cSpeed {
    pub fn bits(self) -> u8 {
        match self {
            I2cSpeed::K20 => 0,
            I2cSpeed::K100 => 1,
            I2cSpeed::K400 => 2,
            I2cSpeed::K750 => 3,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            I2cSpeed::K20 => "20 kHz",
            I2cSpeed::K100 => "100 kHz",
            I2cSpeed::K400 => "400 kHz",
            I2cSpeed::K750 => "750 kHz",
        }
    }
    pub const ALL: [I2cSpeed; 4] = [I2cSpeed::K20, I2cSpeed::K100, I2cSpeed::K400, I2cSpeed::K750];
}

/// How the app reaches the adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbAccess {
    /// Try the chip maker's driver, then WinUSB, then libusb.
    Auto,
    /// The chip maker's Windows driver (CH341PAR).
    Vendor,
    /// Raw USB through the WinUSB driver built into Windows.
    WinUsb,
    /// Raw USB through libusb-1.0.
    Libusb,
}

impl UsbAccess {
    pub const ALL: [UsbAccess; 4] = [UsbAccess::Auto, UsbAccess::Vendor, UsbAccess::WinUsb, UsbAccess::Libusb];
    pub fn label(self) -> &'static str {
        match self {
            UsbAccess::Auto => "Automatic",
            UsbAccess::Vendor => "Chip maker's driver (CH341PAR)",
            UsbAccess::WinUsb => "Raw USB: WinUSB",
            UsbAccess::Libusb => "Raw USB: libusb-1.0",
        }
    }
    pub fn code(self) -> u8 {
        match self {
            UsbAccess::Auto => 0,
            UsbAccess::Vendor => 1,
            UsbAccess::WinUsb => 2,
            UsbAccess::Libusb => 3,
        }
    }
    pub fn from_code(c: u8) -> UsbAccess {
        match c {
            1 => UsbAccess::Vendor,
            2 => UsbAccess::WinUsb,
            3 => UsbAccess::Libusb,
            _ => UsbAccess::Auto,
        }
    }
}

/// What the background check sees on the USB bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    Absent,
    /// Plugged in and owned by the chip maker's driver.
    VendorDriver,
    /// Plugged in; reachable as a plain USB device (WinUSB or libusb).
    RawUsb,
}

// ---------------------------------------------------------------- Windows device lists

#[cfg(windows)]
fn interface_paths(class: &sys::Guid) -> Vec<String> {
    let mut paths = Vec::new();
    unsafe {
        let set = sys::SetupDiGetClassDevsW(class, std::ptr::null(), 0, sys::DIGCF_PRESENT | sys::DIGCF_DEVICEINTERFACE);
        if set == sys::INVALID {
            return paths;
        }
        let mut index = 0;
        loop {
            let mut data = sys::InterfaceData { cb_size: std::mem::size_of::<sys::InterfaceData>() as u32, class: *class, flags: 0, reserved: 0 };
            if sys::SetupDiEnumDeviceInterfaces(set, std::ptr::null(), class, index, &mut data) == 0 {
                break;
            }
            let mut required = 0u32;
            sys::SetupDiGetDeviceInterfaceDetailW(set, &data, std::ptr::null_mut(), 0, &mut required, std::ptr::null_mut());
            if required > 8 {
                // Buffer of u32 so the header field is aligned.
                let mut buf = vec![0u32; required as usize / 4 + 2];
                let header = if cfg!(target_pointer_width = "64") { 8 } else { 6 };
                buf[0] = header;
                if sys::SetupDiGetDeviceInterfaceDetailW(set, &data, buf.as_mut_ptr() as *mut u8, required, std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
                    let bytes = std::slice::from_raw_parts(buf.as_ptr() as *const u16, required as usize / 2);
                    let wide = &bytes[2..];
                    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
                    paths.push(String::from_utf16_lossy(&wide[..end]));
                }
            }
            index += 1;
        }
        sys::SetupDiDestroyDeviceInfoList(set);
    }
    paths
}

/// Device paths of adapters owned by the chip maker's driver.
#[cfg(windows)]
fn vendor_paths() -> Vec<String> {
    interface_paths(&CH341_INTERFACE)
}

/// Device paths of every plugged-in adapter, whatever driver it uses.
#[cfg(windows)]
fn usb_paths() -> Vec<String> {
    let id = format!("vid_{:04x}&pid_{:04x}", USB_VID, USB_PID);
    interface_paths(&USB_DEVICE_INTERFACE).into_iter().filter(|p| p.to_ascii_lowercase().contains(&id)).collect()
}

/// Check whether an adapter is plugged in, without opening it.
#[cfg(windows)]
pub fn presence() -> Presence {
    if !vendor_paths().is_empty() {
        Presence::VendorDriver
    } else if !usb_paths().is_empty() {
        Presence::RawUsb
    } else {
        Presence::Absent
    }
}

#[cfg(not(windows))]
pub fn presence() -> Presence {
    if libusb::device_present() {
        Presence::RawUsb
    } else {
        Presence::Absent
    }
}

// ---------------------------------------------------------------- chip maker's driver

#[cfg(windows)]
struct VendorLink {
    handle: isize,
}

#[cfg(windows)]
impl VendorLink {
    fn open() -> Result<VendorLink> {
        let devices = vendor_paths();
        let path = devices.first().ok_or("No programmer found through the chip maker's CH341 driver.")?;
        let wide = sys::wide(path);
        let handle = unsafe { sys::CreateFileW(wide.as_ptr(), sys::GENERIC_RW, sys::SHARE_RW, std::ptr::null(), sys::OPEN_EXISTING, sys::ATTR_NORMAL, 0) };
        if handle == sys::INVALID || handle == 0 {
            return Err(format!("The programmer was found but could not be opened (error {}). Is another program using it?", sys::last_error()));
        }
        Ok(VendorLink { handle })
    }

    fn ioctl(&self, input: &[u8], out_len: usize) -> Result<Vec<u8>> {
        let mut out = vec![0u8; out_len.max(8)];
        let mut ret = 0u32;
        let ok = unsafe {
            sys::DeviceIoControl(self.handle, IOCTL_BULK, input.as_ptr() as *const _, input.len() as u32, out.as_mut_ptr() as *mut _, out.len() as u32, &mut ret, std::ptr::null_mut())
        };
        if ok == 0 {
            return Err(format!("USB transfer failed (error {}). The programmer may have been unplugged.", sys::last_error()));
        }
        out.truncate(ret as usize);
        Ok(out)
    }

    fn header(cmd: u32, len: u32) -> Vec<u8> {
        let mut v = Vec::with_capacity(len as usize + 16);
        v.extend_from_slice(&cmd.to_le_bytes());
        v.extend_from_slice(&len.to_le_bytes());
        v
    }

    fn write(&self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(MAX_TRANSFER) {
            let mut buf = Self::header(REQ_WRITE, chunk.len() as u32);
            buf.extend_from_slice(chunk);
            let out = self.ioctl(&buf, 8)?;
            let written = out.get(4..8).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
            if written as usize != chunk.len() {
                return Err("The programmer did not accept all data.".into());
            }
        }
        Ok(())
    }

    fn write_read(&self, data: &[u8], step: usize, times: usize) -> Result<Vec<u8>> {
        let mut buf = Self::header(REQ_WRITE_READ, data.len() as u32 + 8);
        buf.extend_from_slice(data);
        buf.extend_from_slice(&(step as u32).to_le_bytes());
        buf.extend_from_slice(&(times as u32).to_le_bytes());
        let out = self.ioctl(&buf, step * times + 8)?;
        if out.len() < 8 {
            return Err("Short answer from the programmer.".into());
        }
        let n = u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize;
        let n = n.min(out.len() - 8);
        Ok(out[8..8 + n].to_vec())
    }
}

#[cfg(windows)]
impl Drop for VendorLink {
    fn drop(&mut self) {
        unsafe {
            sys::CloseHandle(self.handle);
        }
    }
}

// ---------------------------------------------------------------- WinUSB

#[cfg(windows)]
struct WinUsbLink {
    file: isize,
    usb: isize,
}

#[cfg(windows)]
impl WinUsbLink {
    fn open() -> Result<WinUsbLink> {
        let paths = usb_paths();
        if paths.is_empty() {
            return Err("No programmer is plugged in.".into());
        }
        let mut last = String::new();
        for path in &paths {
            let wide = sys::wide(path);
            let file = unsafe { sys::CreateFileW(wide.as_ptr(), sys::GENERIC_RW, sys::SHARE_RW, std::ptr::null(), sys::OPEN_EXISTING, sys::ATTR_NORMAL | sys::FLAG_OVERLAPPED, 0) };
            if file == sys::INVALID || file == 0 {
                last = format!("could not open the USB device (error {})", sys::last_error());
                continue;
            }
            let mut usb = 0isize;
            if unsafe { sys::WinUsb_Initialize(file, &mut usb) } == 0 {
                last = format!("the programmer is not using the WinUSB driver (error {})", sys::last_error());
                unsafe { sys::CloseHandle(file) };
                continue;
            }
            const PIPE_TRANSFER_TIMEOUT: u32 = 0x03;
            let timeout = USB_TIMEOUT_MS;
            for pipe in [EP_OUT, EP_IN] {
                unsafe { sys::WinUsb_SetPipePolicy(usb, pipe, PIPE_TRANSFER_TIMEOUT, 4, &timeout as *const u32 as *const c_void) };
            }
            return Ok(WinUsbLink { file, usb });
        }
        Err(format!("WinUSB: {last}."))
    }

    fn bulk_out(&self, data: &[u8]) -> Result<()> {
        let mut done = 0u32;
        let ok = unsafe { sys::WinUsb_WritePipe(self.usb, EP_OUT, data.as_ptr(), data.len() as u32, &mut done, std::ptr::null_mut()) };
        if ok == 0 {
            return Err(format!("USB write failed (error {}). The programmer may have been unplugged.", sys::last_error()));
        }
        if done as usize != data.len() {
            return Err("The programmer did not accept all data.".into());
        }
        Ok(())
    }

    fn bulk_in(&self, buf: &mut [u8]) -> Result<usize> {
        let mut done = 0u32;
        let ok = unsafe { sys::WinUsb_ReadPipe(self.usb, EP_IN, buf.as_mut_ptr(), buf.len() as u32, &mut done, std::ptr::null_mut()) };
        if ok == 0 {
            let e = sys::last_error();
            if e == sys::ERROR_SEM_TIMEOUT {
                return Ok(done as usize);
            }
            return Err(format!("USB read failed (error {e}). The programmer may have been unplugged."));
        }
        Ok(done as usize)
    }
}

#[cfg(windows)]
impl Drop for WinUsbLink {
    fn drop(&mut self) {
        unsafe {
            sys::WinUsb_Free(self.usb);
            sys::CloseHandle(self.file);
        }
    }
}

// ---------------------------------------------------------------- libusb-1.0 (loaded at run time)

mod libusb {
    use super::Result;
    use std::ffi::c_void;
    use std::sync::OnceLock;

    type Ctx = *mut c_void;
    type Handle = *mut c_void;

    const ERROR_TIMEOUT: i32 = -7;

    struct Api {
        ctx: usize,
        open_vid_pid: unsafe extern "system" fn(Ctx, u16, u16) -> Handle,
        close: unsafe extern "system" fn(Handle),
        claim: unsafe extern "system" fn(Handle, i32) -> i32,
        release: unsafe extern "system" fn(Handle, i32) -> i32,
        auto_detach: Option<unsafe extern "system" fn(Handle, i32) -> i32>,
        bulk: unsafe extern "system" fn(Handle, u8, *mut u8, i32, *mut i32, u32) -> i32,
        device_list: unsafe extern "system" fn(Ctx, *mut *mut *mut c_void) -> isize,
        free_list: unsafe extern "system" fn(*mut *mut c_void, i32),
        descriptor: unsafe extern "system" fn(*mut c_void, *mut u8) -> i32,
    }

    static API: OnceLock<std::result::Result<Api, String>> = OnceLock::new();

    #[cfg(windows)]
    unsafe fn load_library() -> Option<Box<dyn Fn(&str) -> *mut c_void>> {
        let mut candidates = Vec::new();
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            candidates.push(dir.join("libusb-1.0.dll").to_string_lossy().into_owned());
        }
        candidates.push("libusb-1.0.dll".to_string());
        for name in candidates {
            let wide = super::sys::wide(&name);
            let module = super::sys::LoadLibraryW(wide.as_ptr());
            if module != 0 {
                return Some(Box::new(move |sym: &str| {
                    let c: Vec<u8> = sym.bytes().chain(std::iter::once(0)).collect();
                    super::sys::GetProcAddress(module, c.as_ptr())
                }));
            }
        }
        None
    }

    #[cfg(not(windows))]
    unsafe fn load_library() -> Option<Box<dyn Fn(&str) -> *mut c_void>> {
        #[cfg_attr(target_os = "linux", link(name = "dl"))]
        extern "C" {
            fn dlopen(name: *const u8, flags: i32) -> *mut c_void;
            fn dlsym(module: *mut c_void, name: *const u8) -> *mut c_void;
        }
        const RTLD_NOW: i32 = 2;
        let candidates = ["libusb-1.0.so.0", "libusb-1.0.so", "libusb-1.0.0.dylib", "/opt/homebrew/lib/libusb-1.0.0.dylib", "/usr/local/lib/libusb-1.0.0.dylib"];
        for name in candidates {
            let c: Vec<u8> = name.bytes().chain(std::iter::once(0)).collect();
            let module = dlopen(c.as_ptr(), RTLD_NOW);
            if !module.is_null() {
                let module = module as usize;
                return Some(Box::new(move |sym: &str| {
                    let c: Vec<u8> = sym.bytes().chain(std::iter::once(0)).collect();
                    dlsym(module as *mut c_void, c.as_ptr())
                }));
            }
        }
        None
    }

    fn api() -> Result<&'static Api> {
        API.get_or_init(|| unsafe {
            let find = load_library().ok_or_else(|| "libusb-1.0 was not found. Put libusb-1.0.dll next to this app (or install libusb).".to_string())?;
            macro_rules! sym {
                ($name:literal) => {{
                    let p = find($name);
                    if p.is_null() {
                        return Err(format!("libusb-1.0 is missing the function {}.", $name));
                    }
                    std::mem::transmute::<*mut c_void, _>(p)
                }};
            }
            let init: unsafe extern "system" fn(*mut Ctx) -> i32 = sym!("libusb_init");
            let auto = find("libusb_set_auto_detach_kernel_driver");
            let api = Api {
                ctx: 0,
                open_vid_pid: sym!("libusb_open_device_with_vid_pid"),
                close: sym!("libusb_close"),
                claim: sym!("libusb_claim_interface"),
                release: sym!("libusb_release_interface"),
                auto_detach: if auto.is_null() { None } else { Some(std::mem::transmute::<*mut c_void, unsafe extern "system" fn(Handle, i32) -> i32>(auto)) },
                bulk: sym!("libusb_bulk_transfer"),
                device_list: sym!("libusb_get_device_list"),
                free_list: sym!("libusb_free_device_list"),
                descriptor: sym!("libusb_get_device_descriptor"),
            };
            let mut ctx: Ctx = std::ptr::null_mut();
            let rc = init(&mut ctx);
            if rc != 0 {
                return Err(format!("libusb could not start (error {rc})."));
            }
            Ok(Api { ctx: ctx as usize, ..api })
        })
        .as_ref()
        .map_err(|e| e.clone())
    }

    /// True when libusb can see an adapter on the bus.
    #[allow(dead_code)]
    pub fn device_present() -> bool {
        let Ok(api) = api() else { return false };
        unsafe {
            let mut list: *mut *mut c_void = std::ptr::null_mut();
            let n = (api.device_list)(api.ctx as Ctx, &mut list);
            if n < 0 || list.is_null() {
                return false;
            }
            let mut found = false;
            for i in 0..n as usize {
                let dev = *list.add(i);
                let mut desc = [0u8; 18];
                if (api.descriptor)(dev, desc.as_mut_ptr()) == 0 {
                    let vid = u16::from_le_bytes([desc[8], desc[9]]);
                    let pid = u16::from_le_bytes([desc[10], desc[11]]);
                    if vid == super::USB_VID && pid == super::USB_PID {
                        found = true;
                        break;
                    }
                }
            }
            (api.free_list)(list, 1);
            found
        }
    }

    pub struct Link {
        api: &'static Api,
        handle: usize,
    }

    impl Link {
        pub fn open() -> Result<Link> {
            let api = api()?;
            unsafe {
                let handle = (api.open_vid_pid)(api.ctx as Ctx, super::USB_VID, super::USB_PID);
                if handle.is_null() {
                    return Err(if cfg!(windows) {
                        "libusb could not open the programmer. On Windows it must use the WinUSB or libusb driver (for example installed with Zadig).".into()
                    } else {
                        "libusb could not open the programmer. Is it plugged in, and may this user access USB devices?".into()
                    });
                }
                if let Some(auto) = api.auto_detach {
                    auto(handle, 1);
                }
                let rc = (api.claim)(handle, 0);
                if rc != 0 {
                    (api.close)(handle);
                    return Err(format!("libusb could not claim the programmer (error {rc}). Is another program using it?"));
                }
                Ok(Link { api, handle: handle as usize })
            }
        }

        pub fn bulk_out(&self, data: &[u8]) -> Result<()> {
            let mut done = 0i32;
            let rc = unsafe { (self.api.bulk)(self.handle as Handle, super::EP_OUT, data.as_ptr() as *mut u8, data.len() as i32, &mut done, super::USB_TIMEOUT_MS) };
            if rc != 0 {
                return Err(format!("USB write failed (libusb error {rc}). The programmer may have been unplugged."));
            }
            if done as usize != data.len() {
                return Err("The programmer did not accept all data.".into());
            }
            Ok(())
        }

        pub fn bulk_in(&self, buf: &mut [u8]) -> Result<usize> {
            let mut done = 0i32;
            let rc = unsafe { (self.api.bulk)(self.handle as Handle, super::EP_IN, buf.as_mut_ptr(), buf.len() as i32, &mut done, super::USB_TIMEOUT_MS) };
            if rc != 0 && rc != ERROR_TIMEOUT {
                return Err(format!("USB read failed (libusb error {rc}). The programmer may have been unplugged."));
            }
            Ok(done.max(0) as usize)
        }
    }

    impl Drop for Link {
        fn drop(&mut self) {
            unsafe {
                (self.api.release)(self.handle as Handle, 0);
                (self.api.close)(self.handle as Handle);
            }
        }
    }
}

// ---------------------------------------------------------------- transport

enum Link {
    #[cfg(windows)]
    Vendor(VendorLink),
    #[cfg(windows)]
    WinUsb(WinUsbLink),
    Libusb(libusb::Link),
}

impl Link {
    fn name(&self) -> &'static str {
        match self {
            #[cfg(windows)]
            Link::Vendor(_) => "the chip maker's CH341 driver",
            #[cfg(windows)]
            Link::WinUsb(_) => "raw USB (WinUSB)",
            Link::Libusb(_) => "raw USB (libusb-1.0)",
        }
    }

    fn bulk_out(&self, data: &[u8]) -> Result<()> {
        match self {
            #[cfg(windows)]
            Link::Vendor(v) => v.write(data),
            #[cfg(windows)]
            Link::WinUsb(w) => w.bulk_out(data),
            Link::Libusb(l) => l.bulk_out(data),
        }
    }

    fn bulk_in(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            #[cfg(windows)]
            Link::Vendor(_) => Err("not used".into()),
            #[cfg(windows)]
            Link::WinUsb(w) => w.bulk_in(buf),
            Link::Libusb(l) => l.bulk_in(buf),
        }
    }

    /// Raw USB: send `data` while collecting `times` answers of up to
    /// `step` bytes, like the chip maker's driver does in one request.
    fn raw_write_read(&self, data: &[u8], step: usize, times: usize) -> Result<Vec<u8>> {
        let read_all = || -> Result<Vec<u8>> {
            let size = step.max(1).div_ceil(PACKET) * PACKET;
            let mut buf = vec![0u8; size];
            let mut result = Vec::with_capacity(step * times);
            for _ in 0..times {
                let n = self.bulk_in(&mut buf)?;
                if n == 0 {
                    break;
                }
                result.extend_from_slice(&buf[..n.min(step)]);
            }
            Ok(result)
        };
        if data.len() <= 2 * PACKET {
            // Small requests fit the adapter's buffers: send, then read.
            self.bulk_out(data)?;
            return read_all();
        }
        // Larger requests: read while sending so the adapter never stalls.
        std::thread::scope(|s| {
            let writer = s.spawn(|| {
                for chunk in data.chunks(MAX_TRANSFER) {
                    self.bulk_out(chunk)?;
                }
                Ok::<(), String>(())
            });
            let read = read_all();
            let wrote = writer.join().unwrap_or_else(|_| Err("USB write stopped unexpectedly.".into()));
            wrote?;
            read
        })
    }
}

// libusb handles are plain addresses used from one job at a time; the
// library itself is safe to call from several threads.
unsafe impl Send for libusb::Link {}
unsafe impl Sync for libusb::Link {}

pub struct Ch341 {
    link: Link,
    i2c_speed: I2cSpeed,
    /// Clock SPI by hand, pin by pin: far slower, for long wires and boards
    /// where the normal clock gives unreliable answers.
    pub slow_spi: bool,
}

impl Ch341 {
    /// Open the first connected adapter the chosen way.
    pub fn open(i2c_speed: I2cSpeed, access: UsbAccess) -> Result<Ch341> {
        let link = Self::connect(access)?;
        let dev = Ch341 { link, i2c_speed, slow_spi: false };
        dev.set_stream(0x80 | i2c_speed.bits())?;
        Ok(dev)
    }

    fn connect(access: UsbAccess) -> Result<Link> {
        match access {
            #[cfg(windows)]
            UsbAccess::Vendor => VendorLink::open().map(Link::Vendor),
            #[cfg(windows)]
            UsbAccess::WinUsb => WinUsbLink::open().map(Link::WinUsb),
            #[cfg(not(windows))]
            UsbAccess::Vendor | UsbAccess::WinUsb => Err("This way of reaching the programmer only exists on Windows. Choose libusb in Options > USB access.".into()),
            UsbAccess::Libusb => libusb::Link::open().map(Link::Libusb),
            UsbAccess::Auto => {
                let mut errors: Vec<String> = Vec::new();
                #[cfg(windows)]
                {
                    match presence() {
                        Presence::Absent => return Err("No CH341A programmer found. Check the USB cable.".into()),
                        Presence::VendorDriver => match VendorLink::open() {
                            Ok(v) => return Ok(Link::Vendor(v)),
                            Err(e) => errors.push(e),
                        },
                        Presence::RawUsb => {}
                    }
                    match WinUsbLink::open() {
                        Ok(w) => return Ok(Link::WinUsb(w)),
                        Err(e) => errors.push(e),
                    }
                }
                match libusb::Link::open() {
                    Ok(l) => return Ok(Link::Libusb(l)),
                    Err(e) => errors.push(e),
                }
                Err(format!(
                    "The programmer could not be opened. Install the chip maker's CH341 driver, or the WinUSB driver (for example with Zadig), or put libusb-1.0.dll next to this app.\n{}",
                    errors.join("\n")
                ))
            }
        }
    }

    /// How the adapter is being reached, for the log.
    pub fn access_name(&self) -> &'static str {
        self.link.name()
    }

    /// Send raw bytes to the adapter.
    pub fn write(&self, data: &[u8]) -> Result<()> {
        match &self.link {
            #[cfg(windows)]
            Link::Vendor(v) => v.write(data),
            link => {
                for chunk in data.chunks(MAX_TRANSFER) {
                    link.bulk_out(chunk)?;
                }
                Ok(())
            }
        }
    }

    /// Send bytes, then collect `times` answers of up to `step` bytes each.
    pub fn write_read(&self, data: &[u8], step: usize, times: usize) -> Result<Vec<u8>> {
        match &self.link {
            #[cfg(windows)]
            Link::Vendor(v) => v.write_read(data, step, times),
            link => link.raw_write_read(data, step, times),
        }
    }


    pub fn set_stream(&self, mode: u8) -> Result<()> {
        self.write(&[CMD_I2C_STREAM, I2C_SET | (mode & 0x0F), I2C_END])
    }

    pub fn set_pins(&self, out: u8, dir: u8) -> Result<()> {
        self.write(&[CMD_UIO_STREAM, UIO_OUT | (out & 0x3F), UIO_DIR | (dir & 0x3F), UIO_END])
    }

    pub fn spi_begin(&self) -> Result<()> {
        self.set_stream(0x80 | self.i2c_speed.bits())?;
        self.set_pins(SPI_IDLE, SPI_DIR)?;
        self.cs_release()
    }

    pub fn spi_end(&self) -> Result<()> {
        self.set_stream(0x80 | self.i2c_speed.bits())?;
        self.set_pins(SPI_PARK, SPI_DIR)
    }

    fn cs_assert(&self) -> Result<()> {
        let mut p = vec![CMD_UIO_STREAM, UIO_OUT | 0x36, UIO_DIR | 0x3F, UIO_END];
        p.resize(PACKET, 0);
        self.write(&p)
    }

    fn cs_release(&self) -> Result<()> {
        self.write(&[CMD_UIO_STREAM, UIO_OUT | 0x37, UIO_END])
    }

    // ------------------------------------------------------------ SPI

    /// Clock bytes through the SPI bus and return what came back.
    fn spi_exchange(&self, data: &[u8]) -> Result<Vec<u8>> {
        if self.slow_spi {
            return self.spi_exchange_slow(data);
        }
        const PER_PACKET: usize = PACKET - 1;
        const PACKETS_PER_CALL: usize = 32;
        let mut result = Vec::with_capacity(data.len());
        for group in data.chunks(PER_PACKET * PACKETS_PER_CALL) {
            let mut buf = Vec::with_capacity(group.len() + PACKETS_PER_CALL);
            let packets = group.chunks(PER_PACKET).count();
            for chunk in group.chunks(PER_PACKET) {
                buf.push(CMD_SPI_STREAM);
                buf.extend(chunk.iter().map(|b| b.reverse_bits()));
            }
            let back = self.write_read(&buf, PER_PACKET, packets)?;
            if back.len() != group.len() {
                return Err("SPI transfer returned the wrong amount of data.".into());
            }
            result.extend(back.iter().map(|b| b.reverse_bits()));
        }
        Ok(result)
    }

    /// The same exchange with the clock driven pin by pin. Data changes while
    /// the clock is low and is sampled while it is high.
    fn spi_exchange_slow(&self, data: &[u8]) -> Result<Vec<u8>> {
        let mut result = Vec::with_capacity(data.len());
        for group in data.chunks(64) {
            let mut steps = Vec::with_capacity(group.len() * 24 + 1);
            for &byte in group {
                for bit in (0..8).rev() {
                    let level = SLOW_SPI_SELECTED | (((byte >> bit) & 1) << 5);
                    steps.push(PinStep::Out(level));
                    steps.push(PinStep::Out(level | SLOW_SPI_CLOCK));
                    steps.push(PinStep::Sample);
                }
            }
            steps.push(PinStep::Out(SLOW_SPI_SELECTED | 0x20));
            let back = self.pins_run(&steps)?;
            if back.len() != group.len() * 8 {
                return Err("SPI transfer returned the wrong amount of data.".into());
            }
            result.extend(back.chunks(8).map(|bits| bits.iter().fold(0u8, |acc, b| (acc << 1) | (b >> 7))));
        }
        Ok(result)
    }

    /// One chip-select framed transaction: send `cmd`, then read `read_len` bytes.
    pub fn spi_transfer(&self, cmd: &[u8], read_len: usize) -> Result<Vec<u8>> {
        self.cs_assert()?;
        let mut frame = cmd.to_vec();
        frame.resize(cmd.len() + read_len, 0xFF);
        let res = self.spi_exchange(&frame);
        let rel = self.cs_release();
        let back = res?;
        rel?;
        Ok(back[cmd.len()..].to_vec())
    }

    /// Long read under one chip select, reporting progress through `progress`.
    pub fn spi_read_long(&self, cmd: &[u8], out: &mut [u8], mut progress: impl FnMut(usize) -> bool) -> Result<bool> {
        self.cs_assert()?;
        let result: Result<bool> = (|| {
            self.spi_exchange(cmd)?;
            let mut done = 0;
            let block = 31 * 32;
            while done < out.len() {
                let n = block.min(out.len() - done);
                let back = self.spi_exchange(&vec![0xFF; n])?;
                out[done..done + n].copy_from_slice(&back);
                done += n;
                if !progress(done) {
                    return Ok(false);
                }
            }
            Ok(true)
        })();
        let rel = self.cs_release();
        let r = result?;
        rel?;
        Ok(r)
    }

    // ------------------------------------------------------------ I2C

    fn i2c_packets(cmds: &[Vec<u8>]) -> Vec<u8> {
        // Each command group becomes one 32-byte packet.
        let mut buf = Vec::new();
        let count = cmds.len();
        for (i, c) in cmds.iter().enumerate() {
            let mut p = vec![CMD_I2C_STREAM];
            p.extend_from_slice(c);
            p.push(I2C_END);
            if i + 1 < count {
                p.resize(PACKET, 0);
            }
            buf.extend_from_slice(&p);
        }
        buf
    }

    /// Address the device; true when it acknowledged.
    pub fn i2c_probe(&self, dev7: u8) -> Result<bool> {
        let buf = Self::i2c_packets(&[vec![I2C_STA, I2C_OUT, dev7 << 1, I2C_STO]]);
        let back = self.write_read(&buf, 1, 1)?;
        Ok(back.first().is_some_and(|b| b & 1 == 0))
    }

    /// Write `addr` bytes followed by `data` in one bus transaction.
    pub fn i2c_write(&self, dev7: u8, addr: &[u8], data: &[u8]) -> Result<()> {
        let mut bytes = vec![dev7 << 1];
        bytes.extend_from_slice(addr);
        bytes.extend_from_slice(data);
        let mut cmds = Vec::new();
        let mut first = true;
        for chunk in bytes.chunks(PACKET - 6) {
            let mut c = Vec::new();
            if first {
                c.push(I2C_STA);
                first = false;
            }
            c.push(I2C_OUT | chunk.len() as u8);
            c.extend_from_slice(chunk);
            cmds.push(c);
        }
        cmds.last_mut().unwrap().push(I2C_STO);
        self.write(&Self::i2c_packets(&cmds))
    }

    /// Set the address pointer and read `len` bytes (1..=4096).
    pub fn i2c_read(&self, dev7: u8, addr: &[u8], len: usize) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut cmds = Vec::new();
        let mut c = vec![I2C_STA];
        if !addr.is_empty() {
            c.push(I2C_OUT | (addr.len() as u8 + 1));
            c.push(dev7 << 1);
            c.extend_from_slice(addr);
            c.push(I2C_STA);
        }
        c.push(I2C_OUT | 1);
        c.push((dev7 << 1) | 1);
        cmds.push(c);
        let mut reads = 0;
        let mut left = len - 1;
        while left > 0 {
            let n = left.min(PACKET);
            cmds.push(vec![I2C_IN | n as u8]);
            left -= n;
            reads += 1;
        }
        cmds.push(vec![I2C_IN, I2C_STO]);
        reads += 1;
        let buf = Self::i2c_packets(&cmds);
        let back = self.write_read(&buf, PACKET, reads)?;
        if back.len() < len {
            return Err("I2C read returned too little data. Is the chip seated correctly?".into());
        }
        Ok(back[..len].to_vec())
    }

    // ------------------------------------------------------------ pins (Microwire)

    /// Run a pin program: each entry is either an output level or an input
    /// sample. Returns the sampled pin bytes.
    pub fn pins_run(&self, steps: &[PinStep]) -> Result<Vec<u8>> {
        let mut result = Vec::new();
        for group in steps.chunks(PACKET - 3) {
            let mut p = vec![CMD_UIO_STREAM];
            let mut reads = 0;
            for s in group {
                match *s {
                    PinStep::Out(v) => p.push(UIO_OUT | (v & 0x3F)),
                    PinStep::Dir(v) => p.push(UIO_DIR | (v & 0x3F)),
                    PinStep::Sample => {
                        p.push(UIO_IN);
                        reads += 1;
                    }
                    PinStep::DelayUs(us) => p.push(UIO_US | us.min(0x3F)),
                }
            }
            p.push(UIO_END);
            if reads > 0 {
                let back = self.write_read(&p, reads, 1)?;
                if back.len() < reads {
                    return Err("Pin read returned too little data.".into());
                }
                result.extend_from_slice(&back[..reads]);
            } else {
                self.write(&p)?;
            }
        }
        Ok(result)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum PinStep {
    Out(u8),
    Dir(u8),
    Sample,
    DelayUs(u8),
}

impl Drop for Ch341 {
    fn drop(&mut self) {
        // Leave the pins parked; the link closes itself afterwards.
        let _ = self.spi_end();
    }
}
