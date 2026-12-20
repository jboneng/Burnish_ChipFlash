//! Native file dialogs and the settings file.

use std::path::PathBuf;

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct OpenFileName {
        pub struct_size: u32,
        pub owner: isize,
        pub instance: isize,
        pub filter: *const u16,
        pub custom_filter: *mut u16,
        pub max_cust_filter: u32,
        pub filter_index: u32,
        pub file: *mut u16,
        pub max_file: u32,
        pub file_title: *mut u16,
        pub max_file_title: u32,
        pub initial_dir: *const u16,
        pub title: *const u16,
        pub flags: u32,
        pub file_offset: u16,
        pub file_extension: u16,
        pub def_ext: *const u16,
        pub cust_data: isize,
        pub hook: *const c_void,
        pub template_name: *const u16,
        pub reserved_ptr: *const c_void,
        pub reserved: u32,
        pub flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        pub fn GetOpenFileNameW(ofn: *mut OpenFileName) -> i32;
        pub fn GetSaveFileNameW(ofn: *mut OpenFileName) -> i32;
    }
}

/// A file type filter: (description, patterns separated by `;`).
pub type Filter<'a> = (&'a str, &'a str);

#[cfg(windows)]
fn dialog(save: bool, title: &str, filters: &[Filter], default_name: &str, default_ext: &str) -> Option<PathBuf> {
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let mut filter: Vec<u16> = Vec::new();
    for (desc, pat) in filters {
        filter.extend(desc.encode_utf16());
        filter.push(0);
        filter.extend(pat.encode_utf16());
        filter.push(0);
    }
    filter.push(0);
    let mut file = vec![0u16; 4096];
    for (i, c) in default_name.encode_utf16().take(4000).enumerate() {
        file[i] = c;
    }
    let title_w = wide(title);
    let ext_w = wide(default_ext);
    let mut ofn = sys::OpenFileName {
        struct_size: std::mem::size_of::<sys::OpenFileName>() as u32,
        owner: 0,
        instance: 0,
        filter: filter.as_ptr(),
        custom_filter: std::ptr::null_mut(),
        max_cust_filter: 0,
        filter_index: 1,
        file: file.as_mut_ptr(),
        max_file: file.len() as u32,
        file_title: std::ptr::null_mut(),
        max_file_title: 0,
        initial_dir: std::ptr::null(),
        title: title_w.as_ptr(),
        // explorer style, no folder change, path must exist, (save: ask before overwrite)
        flags: 0x0008_0000 | 0x0000_0008 | 0x0000_0800 | if save { 0x0000_0002 } else { 0x0000_1000 },
        file_offset: 0,
        file_extension: 0,
        def_ext: if default_ext.is_empty() { std::ptr::null() } else { ext_w.as_ptr() },
        cust_data: 0,
        hook: std::ptr::null(),
        template_name: std::ptr::null(),
        reserved_ptr: std::ptr::null(),
        reserved: 0,
        flags_ex: 0,
    };
    let ok = unsafe { if save { sys::GetSaveFileNameW(&mut ofn) } else { sys::GetOpenFileNameW(&mut ofn) } };
    if ok == 0 {
        return None;
    }
    let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file[..end])))
}

#[cfg(not(windows))]
fn dialog(_save: bool, _title: &str, _filters: &[Filter], _default_name: &str, _default_ext: &str) -> Option<PathBuf> {
    None
}

/// Show a file dialog on its own thread so the window keeps drawing.
pub fn spawn_dialog(save: bool, title: String, filters: Vec<(String, String)>, default_name: String, default_ext: String) -> std::sync::mpsc::Receiver<Option<PathBuf>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let f: Vec<Filter> = filters.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let _ = tx.send(dialog(save, &title, &f, &default_name, &default_ext));
    });
    rx
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Debug)]
pub struct Settings {
    pub chip_list: Option<PathBuf>,
    pub last_chip: Option<String>,
    pub load_last_chip: bool,
    pub skip_ff: bool,
    pub i2c_speed: u8,
    /// How the programmer is reached (see `ch341::UsbAccess`).
    pub usb_access: u8,
    pub dark: bool,
    pub bytes_per_row: usize,
    pub recent: Vec<PathBuf>,
    pub keep_history: bool,
    pub write_unprotect: bool,
    pub write_erase: bool,
    pub write_blank: bool,
    pub write_verify: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            chip_list: None,
            last_chip: None,
            load_last_chip: true,
            skip_ff: true,
            i2c_speed: 1,
            usb_access: 0,
            dark: true,
            bytes_per_row: 16,
            recent: Vec::new(),
            keep_history: true,
            write_unprotect: false,
            write_erase: true,
            write_blank: false,
            write_verify: true,
        }
    }
}

fn settings_file(folder: &str) -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join(folder).join("settings.txt"))
}

fn settings_path() -> Option<PathBuf> {
    settings_file("BurnishChipFlash")
}

/// Settings saved under the program's earlier name, read once so nothing
/// is lost after the rename.
fn old_settings_path() -> Option<PathBuf> {
    settings_file("ChipProgrammer")
}

impl Settings {
    pub fn load() -> Settings {
        let mut s = Settings::default();
        let read = |p: Option<PathBuf>| p.and_then(|p| std::fs::read_to_string(p).ok());
        let Some(text) = read(settings_path()).or_else(|| read(old_settings_path())) else {
            return s;
        };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let b = v.trim() == "1";
            match k.trim() {
                "chip_list" if !v.is_empty() => s.chip_list = Some(PathBuf::from(v)),
                "last_chip" if !v.is_empty() => s.last_chip = Some(v.to_string()),
                "load_last_chip" => s.load_last_chip = b,
                "skip_ff" => s.skip_ff = b,
                "i2c_speed" => s.i2c_speed = v.trim().parse().unwrap_or(1).min(3),
                "usb_access" => s.usb_access = v.trim().parse().unwrap_or(0).min(3),
                "dark" => s.dark = b,
                "bytes_per_row" => s.bytes_per_row = if v.trim() == "32" { 32 } else { 16 },
                "recent" if !v.is_empty() => s.recent.push(PathBuf::from(v)),
                "keep_history" => s.keep_history = b,
                "write_unprotect" => s.write_unprotect = b,
                "write_erase" => s.write_erase = b,
                "write_blank" => s.write_blank = b,
                "write_verify" => s.write_verify = b,
                _ => {}
            }
        }
        s
    }

    pub fn save(&self) {
        let Some(path) = settings_path() else { return };
        let f = |b: bool| if b { "1" } else { "0" };
        let mut t = String::new();
        if let Some(p) = &self.chip_list {
            t += &format!("chip_list={}\n", p.display());
        }
        if let Some(c) = &self.last_chip {
            t += &format!("last_chip={c}\n");
        }
        t += &format!("load_last_chip={}\nskip_ff={}\ni2c_speed={}\ndark={}\nbytes_per_row={}\nkeep_history={}\n", f(self.load_last_chip), f(self.skip_ff), self.i2c_speed, f(self.dark), self.bytes_per_row, f(self.keep_history));
        t += &format!("usb_access={}
", self.usb_access);
        t += &format!("write_unprotect={}\nwrite_erase={}\nwrite_blank={}\nwrite_verify={}\n", f(self.write_unprotect), f(self.write_erase), f(self.write_blank), f(self.write_verify));
        if self.keep_history {
            for r in &self.recent {
                t += &format!("recent={}\n", r.display());
            }
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, t);
    }

    pub fn add_recent(&mut self, p: PathBuf) {
        self.recent.retain(|r| r != &p);
        self.recent.insert(0, p);
        self.recent.truncate(10);
    }
}
