# Burnish ChipFlash

A desktop tool for reading, writing, erasing and verifying memory chips with a
CH341A USB programmer. Written in Rust with [egui](https://github.com/emilk/egui).

![Burnish ChipFlash main window with a Puya P25Q64H flash chip selected](docs/screenshot.png)

## What it supports

| Chip family | Examples |
|---|---|
| SPI NOR flash | 25xx series (Winbond, Macronix, GigaDevice, Puya and many more) |
| SPI EEPROM and F-RAM | 25010 – 25512 |
| I2C EEPROM, F-RAM and SPD | 24C00 – 24C2048 |
| Microwire EEPROM | 93C46 – 93C86 |

Other families in the chip list (SPI NAND, 45-series DataFlash, AVR and other
microcontrollers) are shown in search results but marked "not yet supported".

## Features

- Detect an SPI flash chip by its ID, or pick one from the searchable chip list
- Read, write, erase, blank-check and verify
- Hex editor with find, fill and go-to
- Opens binary and Intel HEX files; saves either format
- Status register view and write for SPI flash
- Wiring help for the selected chip
- Light and dark themes

## Chip list

A full chip list is built into the program, so no extra files are needed.
To use a different one, choose **Chip → Load chip list file...** and pick
either an encrypted `chiplist.dat` (the format used by NeoProgrammer) or a
plain XML chip list. The program remembers the file you load.

## USB access

The program talks to the CH341A in one of three ways and picks the first that
works:

1. the chip maker's Windows driver
2. the WinUSB driver built into Windows
3. libusb-1.0, if it is installed

No vendor DLL is required. The method can be fixed under
**Options → USB access**.

## Building

Requires a recent stable [Rust toolchain](https://rustup.rs). Windows is the
main target and the only system the program has been run on so far.

```
cargo build --release
```

The program is written to `target/release/burnish-chipflash.exe`.

Run the tests with `cargo test`.

### macOS and Linux

The code compiles for macOS and Linux, but has not been tested on either yet.
Both reach the programmer through libusb-1.0, which must be installed.

- **macOS:** install libusb, for example with `brew install libusb`.
- **Linux:** install libusb-1.0 and either `zenity` or `kdialog`, which the
  program uses for its Open and Save dialogs. Access to the USB device
  usually needs a udev rule or running as root.

## Caution

Writing or erasing a chip is permanent. Read the chip and save a backup
before changing it, and check the chip's supply voltage: a plain CH341A
board supplies 3.3 V, so 1.8 V parts need a level-shifting adapter.

## License

Copyright (C) 2026 jboneng

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version.

This program is distributed in the hope that it will be useful, but WITHOUT
ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS
FOR A PARTICULAR PURPOSE. See the [LICENSE](LICENSE) file for the full text.
