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

    #[repr(C)]
    pub struct BrowseInfo {
        pub owner: isize,
        pub root: *const c_void,
        pub display_name: *mut u16,
        pub title: *const u16,
        pub flags: u32,
        pub callback: *const c_void,
        pub param: isize,
        pub image: i32,
    }

    #[link(name = "shell32")]
    extern "system" {
        pub fn SHBrowseForFolderW(info: *mut BrowseInfo) -> *mut c_void;
        pub fn SHGetPathFromIDListW(item: *const c_void, path: *mut u16) -> i32;
    }

    #[link(name = "ole32")]
    extern "system" {
        pub fn CoInitializeEx(reserved: *const c_void, model: u32) -> i32;
        pub fn CoUninitialize();
        pub fn CoTaskMemFree(block: *mut c_void);
    }
}

/// A file type filter: (description, patterns separated by `;`).
pub type Filter<'a> = (&'a str, &'a str);

/// The chosen file, `None` when the dialog was cancelled, or the reason no
/// dialog could be shown.
pub type DialogResult = Result<Option<PathBuf>, String>;

#[cfg(windows)]
fn dialog(save: bool, title: &str, filters: &[Filter], default_name: &str, default_ext: &str) -> DialogResult {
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
        return Ok(None);
    }
    let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Ok(Some(PathBuf::from(String::from_utf16_lossy(&file[..end]))))
}

/// Filter description without the pattern list in brackets.
#[cfg(any(all(not(windows), not(target_os = "macos")), test))]
fn filter_label(desc: &str) -> &str {
    desc.split(" (").next().unwrap_or(desc).trim()
}

/// Patterns of one filter as separate globs; `*.*` becomes `*` so files
/// without an extension are listed too.
#[cfg(any(all(not(windows), not(target_os = "macos")), test))]
fn filter_globs(patterns: &str) -> Vec<&str> {
    patterns.split(';').map(str::trim).filter(|p| !p.is_empty()).map(|p| if p == "*.*" { "*" } else { p }).collect()
}

/// Add the default extension when the chosen save name has none.
#[cfg(any(not(windows), test))]
fn with_default_ext(path: PathBuf, save: bool, default_ext: &str) -> PathBuf {
    if save && !default_ext.is_empty() && path.extension().is_none() {
        path.with_extension(default_ext)
    } else {
        path
    }
}

/// Run a helper program that shows the dialog and prints the chosen path.
/// `Ok(None)` means the helper is not installed.
#[cfg(not(windows))]
fn run_helper(program: &str, args: &[String]) -> Result<Option<std::process::Output>, String> {
    match std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output() {
        Ok(out) => Ok(Some(out)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Could not start {program}: {e}")),
    }
}

/// The path a helper printed, without the trailing line break.
#[cfg(not(windows))]
fn printed_path(out: &std::process::Output) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut bytes = out.stdout.as_slice();
    while let [rest @ .., b'\n' | b'\r'] = bytes {
        bytes = rest;
    }
    if bytes.is_empty() {
        None
    } else {
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
}

/// macOS: the system file panel, shown through `osascript`.
#[cfg(target_os = "macos")]
fn dialog(save: bool, title: &str, _filters: &[Filter], default_name: &str, default_ext: &str) -> DialogResult {
    // Texts are passed as arguments so they need no quoting inside the script.
    let body = if save {
        "POSIX path of (choose file name with prompt (item 1 of argv) default name (item 2 of argv))"
    } else {
        "POSIX path of (choose file with prompt (item 1 of argv))"
    };
    let args: Vec<String> = ["-e", "on run argv", "-e", body, "-e", "end run", title, default_name].iter().map(|s| s.to_string()).collect();
    let out = run_helper("osascript", &args)?.ok_or("The file dialog could not be shown: osascript was not found.")?;
    if out.status.success() {
        return Ok(printed_path(&out).map(|p| with_default_ext(p, save, default_ext)));
    }
    let err = String::from_utf8_lossy(&out.stderr);
    if err.contains("-128") {
        Ok(None) // cancelled
    } else {
        Err(format!("The file dialog failed: {}", err.trim()))
    }
}

/// Linux and other Unix systems: `zenity` or `kdialog`, whichever is
/// installed. KDE sessions try `kdialog` first.
#[cfg(all(not(windows), not(target_os = "macos")))]
fn dialog(save: bool, title: &str, filters: &[Filter], default_name: &str, default_ext: &str) -> DialogResult {
    let zenity = || {
        let mut args = vec!["--file-selection".to_string(), format!("--title={title}")];
        if save {
            args.push("--save".into());
            args.push("--confirm-overwrite".into());
            if !default_name.is_empty() {
                args.push(format!("--filename={default_name}"));
            }
        }
        for (desc, patterns) in filters {
            args.push(format!("--file-filter={} | {}", filter_label(desc), filter_globs(patterns).join(" ")));
        }
        run_helper("zenity", &args)
    };
    let kdialog = || {
        let list: Vec<String> = filters.iter().map(|(desc, patterns)| format!("{}|{}", filter_globs(patterns).join(" "), filter_label(desc))).collect();
        let start = if save && !default_name.is_empty() { default_name } else { "." };
        let args = vec!["--title".to_string(), title.to_string(), if save { "--getsavefilename" } else { "--getopenfilename" }.to_string(), start.to_string(), list.join("\n")];
        run_helper("kdialog", &args)
    };
    let kde = std::env::var("XDG_CURRENT_DESKTOP").map(|d| d.to_ascii_uppercase().contains("KDE")).unwrap_or(false);
    let first = if kde { kdialog()? } else { zenity()? };
    let out = match first {
        Some(out) => out,
        None => match if kde { zenity()? } else { kdialog()? } {
            Some(out) => out,
            None => return Err("No file dialog is available. Install zenity or kdialog and try again.".into()),
        },
    };
    match out.status.code() {
        Some(0) => Ok(printed_path(&out).map(|p| with_default_ext(p, save, default_ext))),
        Some(1) => Ok(None), // cancelled
        _ => Err(format!("The file dialog failed: {}", String::from_utf8_lossy(&out.stderr).trim())),
    }
}

#[cfg(windows)]
fn folder_dialog(title: &str) -> DialogResult {
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let mut name = vec![0u16; 260];
    let mut path = vec![0u16; 32768];
    // The folder window needs the thread set up for the system's component services.
    let ready = unsafe { sys::CoInitializeEx(std::ptr::null(), 2) } >= 0;
    let mut info = sys::BrowseInfo {
        owner: 0,
        root: std::ptr::null(),
        display_name: name.as_mut_ptr(),
        title: title_w.as_ptr(),
        // file system folders only, resizable window with a "new folder" button
        flags: 0x0001 | 0x0040,
        callback: std::ptr::null(),
        param: 0,
        image: 0,
    };
    let item = unsafe { sys::SHBrowseForFolderW(&mut info) };
    let ok = !item.is_null() && unsafe { sys::SHGetPathFromIDListW(item, path.as_mut_ptr()) } != 0;
    unsafe {
        if !item.is_null() {
            sys::CoTaskMemFree(item);
        }
        if ready {
            sys::CoUninitialize();
        }
    }
    if !ok {
        return Ok(None);
    }
    let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    Ok(Some(PathBuf::from(String::from_utf16_lossy(&path[..end]))))
}

#[cfg(target_os = "macos")]
fn folder_dialog(title: &str) -> DialogResult {
    let args: Vec<String> = ["-e", "on run argv", "-e", "POSIX path of (choose folder with prompt (item 1 of argv))", "-e", "end run", title].iter().map(|s| s.to_string()).collect();
    let out = run_helper("osascript", &args)?.ok_or("The folder dialog could not be shown: osascript was not found.")?;
    if out.status.success() {
        return Ok(printed_path(&out));
    }
    let err = String::from_utf8_lossy(&out.stderr);
    if err.contains("-128") {
        Ok(None) // cancelled
    } else {
        Err(format!("The folder dialog failed: {}", err.trim()))
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn folder_dialog(title: &str) -> DialogResult {
    let zenity = || run_helper("zenity", &["--file-selection".to_string(), "--directory".to_string(), format!("--title={title}")]);
    let kdialog = || run_helper("kdialog", &["--title".to_string(), title.to_string(), "--getexistingdirectory".to_string(), ".".to_string()]);
    let kde = std::env::var("XDG_CURRENT_DESKTOP").map(|d| d.to_ascii_uppercase().contains("KDE")).unwrap_or(false);
    let first = if kde { kdialog()? } else { zenity()? };
    let out = match first {
        Some(out) => out,
        None => match if kde { zenity()? } else { kdialog()? } {
            Some(out) => out,
            None => return Err("No folder dialog is available. Install zenity or kdialog and try again.".into()),
        },
    };
    match out.status.code() {
        Some(0) => Ok(printed_path(&out)),
        Some(1) => Ok(None), // cancelled
        _ => Err(format!("The folder dialog failed: {}", String::from_utf8_lossy(&out.stderr).trim())),
    }
}

/// Ask for a folder, on its own thread so the window keeps drawing.
pub fn spawn_folder_dialog(title: String) -> std::sync::mpsc::Receiver<DialogResult> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(folder_dialog(&title));
    });
    rx
}

/// Show a file dialog on its own thread so the window keeps drawing.
pub fn spawn_dialog(save: bool, title: String, filters: Vec<(String, String)>, default_name: String, default_ext: String) -> std::sync::mpsc::Receiver<DialogResult> {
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
    /// Check that the chip answers reliably before each operation.
    pub contact_check: bool,
    /// Save a copy of the chip before erasing or writing it.
    pub auto_backup: bool,
    /// How many times a chip is read before the readings are combined: 1, 3 or 5.
    pub read_passes: u8,
    /// Clock SPI by hand, slowly, for long wires.
    pub slow_spi: bool,
    /// The board notebook folder that was last open.
    pub notebook: Option<PathBuf>,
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
            contact_check: true,
            auto_backup: true,
            read_passes: 1,
            slow_spi: false,
            notebook: None,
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

/// Folder where automatic chip backups are kept.
pub fn backup_dir() -> Option<PathBuf> {
    Some(settings_path()?.parent()?.join("backups"))
}

/// Show a folder in the system's file manager.
pub fn open_folder(dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program).arg(dir).spawn().map(|_| ()).map_err(|e| format!("Cannot open {}: {e}", dir.display()))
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
                "contact_check" => s.contact_check = b,
                "auto_backup" => s.auto_backup = b,
                "read_passes" => s.read_passes = match v.trim() {
                    "3" => 3,
                    "5" => 5,
                    _ => 1,
                },
                "slow_spi" => s.slow_spi = b,
                "notebook" if !v.is_empty() => s.notebook = Some(PathBuf::from(v)),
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
        t += &format!("contact_check={}\nauto_backup={}\n", f(self.contact_check), f(self.auto_backup));
        t += &format!("read_passes={}\nslow_spi={}\n", self.read_passes, f(self.slow_spi));
        if let Some(p) = &self.notebook {
            t += &format!("notebook={}\n", p.display());
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_are_split_for_dialog_helpers() {
        assert_eq!(filter_label("Memory dumps (*.bin;*.hex)"), "Memory dumps");
        assert_eq!(filter_label("All files"), "All files");
        assert_eq!(filter_globs("*.bin;*.hex; *.rom"), ["*.bin", "*.hex", "*.rom"]);
        assert_eq!(filter_globs("*.*"), ["*"]);
    }

    #[test]
    fn save_name_gets_default_extension_only_when_missing() {
        assert_eq!(with_default_ext(PathBuf::from("dump"), true, "bin"), PathBuf::from("dump.bin"));
        assert_eq!(with_default_ext(PathBuf::from("dump.hex"), true, "bin"), PathBuf::from("dump.hex"));
        assert_eq!(with_default_ext(PathBuf::from("dump"), false, "bin"), PathBuf::from("dump"));
    }
}
