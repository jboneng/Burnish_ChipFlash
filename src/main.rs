#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod archive;
mod jffs2;
mod squashfs;
mod backup;
mod bus;
mod ch341;
mod chipdb;
mod checksum;
mod codec;
mod compare;
mod extract;
mod fileio;
#[cfg(test)]
mod fs_samples;
mod fwmap;
mod hexview;
mod icons;
mod json;
mod layout;
mod mcp;
mod notebook;
mod notes;
mod ops;
mod partitions;
mod pixels;
mod platform;
mod sfdp;
mod secrets;
mod serial;
mod sizeprobe;
mod transform;
mod strings;
mod unpack;
mod vote;

use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mut screenshot = None;
    // A file named on the command line is opened at start; `--tab` picks the first view.
    let mut open_file: Option<PathBuf> = None;
    let mut tab: Option<String> = None;
    let mut extract_to: Option<PathBuf> = None;
    let mut pixels: Option<String> = None;
    let mut compare: Option<PathBuf> = None;
    // `--mcp` serves AI agents over standard input and output instead of
    // opening a window; `--allow-write` lets them change chips as well.
    if args.iter().any(|a| a == "--mcp") {
        mcp::serve(args.iter().any(|a| a == "--allow-write"));
        return Ok(());
    }
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--tab" {
            tab = args.get(i + 1).cloned();
            i += 1;
        } else if args[i] == "--pixels" {
            pixels = args.get(i + 1).cloned();
            i += 1;
        } else if args[i] == "--compare" {
            compare = args.get(i + 1).map(PathBuf::from);
            i += 1;
        } else if args[i] == "--extract" {
            extract_to = args.get(i + 1).map(PathBuf::from);
            i += 1;
        } else if !args[i].starts_with("--") {
            open_file = Some(PathBuf::from(&args[i]));
        } else if args[i] == "--screenshot" {
            let path = args.get(i + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("screenshot.png"));
            screenshot = Some(app::ScreenshotPlan { path, frames: 120, done: Arc::new(AtomicBool::new(false)), requested: false });
            i += 1;
        }
        i += 1;
    }

    // `--extract <folder>` writes everything the firmware map finds in the
    // file into a new folder there, without opening a window.
    if let Some(parent) = extract_to {
        let done = open_file.ok_or("name the file to extract from".to_string()).and_then(|file| {
            let data = fileio::load(&file)?;
            let map = fwmap::analyse(&data);
            let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "buffer".into());
            extract::save_all(&data, &map.regions, &parent, &name)
        });
        match done {
            Ok(summary) => {
                println!("Saved {} items, {} unpacked copies and {} files from archives and file systems to {}", summary.saved, summary.unpacked, summary.files, summary.folder.display());
                summary.problems.iter().for_each(|p| eprintln!("Problem: {p}"));
                return Ok(());
            }
            Err(e) => {
                eprintln!("Extraction failed: {e}");
                std::process::exit(1);
            }
        }
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Burnish ChipFlash")
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([900.0, 560.0]);
    if screenshot.is_some() {
        viewport = viewport.with_active(false);
        #[cfg(windows)]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }
    let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, ..Default::default() };
    eframe::run_native("Burnish ChipFlash", options, Box::new(move |_cc| Ok(Box::new(app::App::new(screenshot, open_file, tab, pixels, compare)))))
}
