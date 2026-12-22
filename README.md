# Burnish ChipFlash

A desktop tool for reading, writing, erasing and verifying memory chips with a
CH341A USB programmer. Written in Rust with [egui](https://github.com/emilk/egui).

![Burnish ChipFlash main window with a Puya P25Q64H flash chip selected](docs/screenshot.png)

## Installing

Download the installer for your system from the
[latest release](https://github.com/jboneng/Burnish_ChipFlash/releases/latest):

| System | File |
|---|---|
| Windows 10/11 (64-bit) | `BurnishChipFlash-<version>-windows-x64-setup.exe` |
| Linux (Debian, Ubuntu and relatives) | `burnish-chipflash_<version>_amd64.deb` |
| macOS 11 or later | `BurnishChipFlash-<version>-macos-universal.dmg` |

The installers are not code-signed, so Windows and macOS warn before running
them. The release notes explain how to get past the warning and what each
system needs. Windows is the only system the program has been run on so far.

New to the program? The [tutorials](docs/tutorials/README.md) walk through
reading a chip, writing one safely, using the serial and bus consoles,
exploring and changing a dump, and working with an AI agent, step by step.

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
- Works with SPI flash chips that are missing from the chip list, by reading
  the size and page size the chip reports about itself (SFDP)
- Connection check before every operation on SPI flash, to catch a loose clip
  before it causes a bad read or write
- Automatic backup of the chip before every write or erase
- Read, write, erase, blank-check and verify
- Firmware map: shows the layout of a dump at a glance and lists the boot
  images, file systems, compressed data and keys found in it
- Carve and extract: save any listed item or hex selection to its own file,
  unpack compressed data, or save everything to a folder in one go
- Best guesses for what the scan does not recognise: section edges, the
  likely processor of program code, tables and their record size
- Pixels view: show any part of a dump as a picture, to find images stored
  without a file format
- Strings browser: lists the readable text in a dump, with a filter
- Secrets view: gathers keys, password hashes, Wi-Fi and login details,
  tokens, addresses and the fingerprints of cryptographic algorithms
- Looks inside file systems and archives: browse and save the files in a
  SquashFS or JFFS2 file system or a cpio or tar image, and write them all
  out when saving everything to a folder
- Serial terminal: a console for a device's debug (UART) port, and a reader
  that turns a boot loader's memory dump in the log into a buffer
- Compare: two dumps side by side, with what differs picked out
- Notes: name and colour areas of a dump and write down what they are
- Changing a dump: replace an item with a file, bring a stored checksum up to
  date, and write only the sectors that changed back to the chip
- Bus console: send raw SPI and I2C commands, scan the I2C bus for devices,
  dump a device's registers, and save command sequences as scripts
- Help for chips still on their board: combine several readings, slow the
  SPI clock, and advice when the board gets in the way
- Board notebook: one folder per device for its dumps, notes and chip list
- Works with AI agents: the program can serve as an MCP server, so an agent
  can analyse dumps and read chips through it
- Hex editor with find, fill and go-to
- Opens binary and Intel HEX files; saves either format
- Status register view and write for SPI flash
- Wiring help for the selected chip
- Light and dark themes

## Firmware map

![The Map tab showing a sample router firmware image](docs/firmware-map.png)

The **Map** tab describes whatever is in the buffer, whether it was read from
a chip or opened from a file. The screenshot shows a made-up sample image.

**Entropy strip.** The whole buffer is drawn as one strip. Grey parts are
empty (all `FF` or all `00`). The rest is shaded by entropy, which is how
random the bytes look: repetitive data and text score low, program code and
tables sit in the middle, and compressed or encrypted data scores highest.
Hover for the address range and value; click to jump there in the Memory tab.

**Recognised formats.** Below the strip is a list of what the scan found, with
offset, size and details. Click an offset to go to it. The scan knows the
common boot images, file systems, compressed data, programs, keys and images
found in firmware; the full list is in
[docs/supported-formats.md](docs/supported-formats.md). After editing the buffer by hand, press
**Rescan**.

**Partitions.** Firmware usually says how it divides the chip: which part is
the boot loader, the kernel, the file system, the settings. Where the dump
holds such a description, the partitions are drawn as a named band under the
strip and listed above the items, each with a **Save** button, and every item
says which partition it lies in. Three descriptions are read:

- the `mtdparts=` setting of a boot loader or kernel command line;
- the partition list of a device tree, also when the tree sits inside a
  packed kernel;
- the partition table of an ESP32 module.

The offsets count from the start of the chip, so they fit a dump of the whole
chip, not a firmware update file. Devices that keep their layout in program
code, as many do, show no partitions.

**Unidentified data.** Whatever the scan does not recognise is still listed,
in grey, so the list covers the whole buffer:

- **Unidentified data** is a section in no known format. The entry says where
  it starts and ends and what it looks like:
  - text;
  - program code, with the likely processor (ARM, ARM Thumb, RISC-V, MIPS,
    PowerPC, x86, 68000, AVR, 8051 or 6502) when its typical instructions
    are frequent enough;
  - a table, with the record size when the bytes repeat at a regular step;
  - compressed or encrypted data. With 64 KB or more, the entry says which
    is more likely: encryption spreads byte values evenly, most compression
    leaves them slightly uneven.

  The first letters are shown when they look like a format's signature.
- **Offset table** is a run of rising numbers that point to places in the
  buffer, which is how most archives list their files. Each piece the table
  points to is listed as a **Table entry** and can be saved on its own.
  When the rows also carry a name or a size, those are read out: entries and
  recognised items the table points to are shown with their names, and
  **More → Show its rows** lists every row of the table.

These entries are worked out from the shape of the data, so treat them as
a starting point: section edges can be off, and a table is only reported when
several signs agree, so some real tables are missed.

**Saving and unpacking.** Each entry has a **Save** button that writes that
region to its own file. When the format states its size, exactly that much is
saved; when it does not, the region is saved up to the next entry, and the
button's tooltip says so. Entries holding compressed data the program can
unpack also have an **Unpack** button that saves the unpacked contents. Open
the unpacked file to map what is inside it.

**Save all** writes every item in the list to a new folder inside the one you
choose, with unpacked copies of the compressed items and an `index.txt` that
lists what is where. The folder is named after the file, and an existing
folder is never written into.

For any other range, select the bytes in the Memory tab and use
**Buffer → Save selection to file**.

You can also open a dump straight into the map from the command line, or
extract everything without opening a window:

```
burnish-chipflash --tab map dump.bin
burnish-chipflash dump.bin --extract output-folder
```

`--tab strings`, `--tab pixels` and `--tab bus` work the same way.

## Comparing dumps

![The Compare tab showing two made-up sample images side by side](docs/compare.png)

The **Compare** tab puts the buffer next to a second dump, to show what a
setting, an update or an edit changed. The screenshot shows made-up samples.

- **File → Compare with file** opens the second dump.
- **Keep the buffer as it is now** remembers the buffer instead. Read the
  chip again, or edit, and the tab shows what changed since.
- The list on the left holds the areas that differ; the rows on the right
  show both sides, with the differing bytes coloured. Rows that are the same
  on both sides are left out.
- Differing bytes are also underlined in the Memory tab.

From the command line: `burnish-chipflash before.bin --compare after.bin`.

## Notes

The **Notes** tab keeps what you work out about a dump. **Note the
selection** names the bytes selected in the Memory tab, **Bookmark the
cursor** marks a single place, and **More → Add a note** in the Map tab notes
a listed item. Each note has a colour, a name and free text, and its bytes are
shown in that colour in the Memory tab.

Notes are saved next to the dump, as `dump.bin.notes.txt`, and loaded again
when the dump is opened. A buffer that has not been saved yet keeps its notes
until it is saved.

## Changing a dump

**Replace an item.** In the Map tab, **More → Replace with a file** puts a
file's contents in place of a listed item. A shorter file leaves the rest of
the item filled with `FF`. A longer one is accepted only when the space after
the item is empty.

**Put a file at an address.** **Buffer → Put a file at an address** copies a
file's bytes over the buffer from the address you type. The buffer keeps its
size, nothing after the file moves, and a file that would run past the end
is refused. Agents have a `put_file` tool for the same job.

**Checksums.** Firmware often stores a checksum of a section, and rejects the
section when it no longer matches. **Buffer → Checksums** (or **More → Find
its checksum** in the Map tab) works out the common checksums of a range and
looks for where one of them is stored. Do this before editing. After the
edit, press **Recalculate**, and **Update** writes the new value in the same
place. A checksum of a kind the program does not try, or one stored inside
the range it covers, is not found.

**Write changes only.** **Chip → Write changes only** reads the chip,
rewrites just the 4 KB sectors that differ from the buffer, and reads those
back to check them. This turns an edit-and-test round from minutes into
seconds. It works for SPI flash chips, and has not yet been tried on a real
chip: use the normal Write if in doubt.

**Transform a range.** Devices often scramble or pack their own data in
simple ways. **Buffer → Transform a range** applies steps to a range and
shows the start of the result: XOR with a key, adding to or rotating each
byte, swapping byte order, and unpacking run-length data. The result can be
saved, or opened as the buffer to look at it in the other tabs. The buffer
itself is not changed.

## Pixels view

![The Pixels tab showing a made-up sample picture](docs/pixels.png)

Pictures in firmware are often stored as bare pixels with no file format
around them, so no scan can find them by signature. The **Pixels** tab draws
any part of the buffer as a picture. The screenshot shows a made-up sample.

- **Start** is the address of the first pixel. **From cursor** takes the
  address selected in the Memory tab.
- **Width** is the number of pixels per row. At a wrong width the picture
  shows as slanted or torn stripes. **Guess width** finds the width at which
  each row most resembles the one above it.
- **Format** is how bytes become pixels: 1 bit, 8 bit grey, 16 bit colour in
  either byte order, or 24 and 32 bit colour with red or blue first. The two
  palette formats pick each pixel's colour from a list of 16 or 256 colours:
  type the address of that list in **Palette at**, or leave it empty to draw
  in shades of grey.
- **Earlier** and **Later** page through the buffer; the row and byte buttons
  shift the start to line a picture up.
- Hover over a pixel for its address; click to go there in the Memory tab.
- **Save PNG** saves what is shown.

Only plain, unpacked pictures show up this way. A packed picture has to be
unpacked first; for simple packing, see **Transform a range** under
[Changing a dump](#changing-a-dump).

## Bus console

The **Bus** tab talks to whatever is wired to the programmer, not only memory
chips. Type a command and press Enter:

| Command | What it does |
|---|---|
| `spi 9F read 3` | One chip-select frame: send `9F`, then read 3 bytes |
| `i2c 50 write 00 10 read 16` | Write `00 10` to the device at address 0x50, then read 16 bytes |
| `i2c 68` | Check whether a device answers at 0x68 |
| `scan` | Try every I2C address from 0x08 to 0x77 and show which ones answer |
| `regs 68` | Read the registers of the I2C device at 0x68, and list what changed since they were last read |
| `size 50` | Work out the size of an unmarked I2C memory by reading it |
| `hidden` | Read an SPI flash chip's IDs, parameter table and security registers |
| `delay 20` | Wait 20 ms (useful in scripts) |
| `help` | Show the command summary |

Bytes are hex (`9F`, `0x9F`, or run together as `9F0000`). I2C addresses are
7-bit. Counts are decimal, or hex with `0x`. Text after `#` is ignored.

- **I2C scan** shows the answering addresses in a grid and suggests what kind
  of part is commonly found at each one. These are guesses: many parts share
  addresses.
- **Registers:** `regs` reads from register 0 on. Run it again after changing
  something on the device to see which registers moved. Reading some
  registers clears them, as with interrupt flags.
- **Size:** `size` finds where the contents of a memory start to repeat. It
  only reads, so a blank memory cannot be sized.
- **Hidden areas:** `hidden` uses the commands most makers share. Chips that
  keep these areas elsewhere show them as empty.
- **History:** the up and down arrows recall earlier commands.
- **Scripts:** *Save as script* writes the commands run so far to a text
  file, one per line; *Run script* runs such a file and stops at the first
  failure.
- **Reply to buffer** puts the bytes of the last reply into the hex editor,
  where they can be saved or inspected in the Map tab.

Commands are sent exactly as typed. The connection check, write protection
handling and automatic backup do not apply in the console, so a typed erase
or write command takes effect immediately.

## Strings browser

![The Strings tab listing text found in a sample firmware image](docs/strings.png)

The **Strings** tab lists the readable text in the buffer: plain text and the
two-byte text PC firmware uses (marked `w`). Version numbers, addresses, file
paths, messages and forgotten passwords tend to show up here even when the
surrounding format is unknown.

- **Filter** narrows the list to strings containing what you type, in any
  letter case. The words under it are common starting points.
- **Shortest** sets the minimum length; lower it to catch short settings,
  raise it to cut clutter.
- **Words only** hides strings that look like chance bytes, and **No
  repeats** hides runs of one repeated character or short pattern. Untick
  them to see everything.
- Click an offset to select that string in the Memory tab. Right-click a
  string to copy it or its offset.
- **Save list** writes the strings shown, with their offsets, to a text file.

## Secrets view

![The Secrets tab grouping finds from a made-up firmware image](docs/secrets.png)

The **Secrets** tab gathers, in one place, the things worth looking at first:

- Private keys and certificates, SSH keys, and OpenSSH or PuTTY key files.
- Unix password hashes (`$1$`, `$5$`, `$6$`, bcrypt, yescrypt).
- Wi-Fi names and keys, login names and password settings.
- Tokens and API keys with a known shape (AWS, GitHub, JWT and others).
- URLs, email addresses, and IP and MAC addresses.
- The lookup tables and magic numbers that reveal which algorithms the
  firmware uses: AES, SHA-256, SHA-1, MD5 and CRC-32.

Chips above the row are grouped by type, with the private key and the
password hashes marked in red. Click an offset to show it in Memory, and
**Save list** writes the finds to a text file. These are leads matched by
shape, not proof; a bare game or appliance dump may hold none, which is not a
sign the search failed. The same search is a `find_secrets` tool for agents.

## Looking inside archives and file systems

A Linux-based device keeps its files in a file system (SquashFS or JFFS2 on
most routers and cameras) or in a cpio or tar archive (the initramfs).
**More → List files** on such a row of the firmware map opens a window with
every file: its permissions, size, type and name. **Save** writes a file out,
unpacking it on the way where the file system packs its files. For a
compressed archive, unpack it first (**Unpack** in the map), open the result,
and list that.

- **SquashFS** version 4 is read with gzip, LZMA, LZO, XZ or LZ4 packing, not
  Zstandard. XZ has been checked against real router firmware; the others
  only against small made-up images.
- **JFFS2** is read in either byte order with zlib, rtime, LZO or LZMA
  packing. It has only been checked against small made-up images.
- An archive that is cut off or damaged part-way still lists the files before
  that point, and says so. A SquashFS image keeps its file list at the end,
  so one that is cut short usually cannot be listed at all.
- In an archive, clicking a name shows the file in Memory. In a file system
  the files are packed, so Memory can only show where the packed data begins.

**Save all** (in the Map tab) goes one level further: where an item is an
archive or file system, or unpacks to one, the files inside it are written
into a subfolder too, so one click can lay out a whole root file system.
Links, device nodes and file owners are not recreated: only the plain files
are written. Agents have
`list_archive` and `extract_file` for the same job.

## Serial terminal

![The Serial tab](docs/serial.png)

A CH341 switched to UART mode, like any USB-to-serial adapter, appears to the
system as a serial port. The **Serial** tab is a plain terminal for a device's
debug console:

- Pick the port and baud rate (115200 is the usual debug speed) and
  **Connect**. Power the board to watch its boot log.
- Type a line and **Send**, choosing the line ending the device expects.
- **Save log** keeps the transcript.
- **Dump to buffer** reads the memory-dump lines a boot loader prints (the
  `md` command and the common `address: hex words` form) and loads the bytes
  into the buffer, so a device whose flash cannot be read in place can still
  be dumped through its console. The rows are gathered as they arrive, so the
  dump can be far longer than the log on screen.
- A dump prints each word as a number, so on a little-endian device the
  bytes of a word come out reversed. **Byte order** is worked out from the
  text column beside the hex when the dump has one; otherwise set it by hand.

This talks to the port through the operating system; it does not use the
programmer's SPI path. It has not been tried against real hardware yet.

## Chips still on their board

A chip that is soldered in shares its pins with the rest of the board, which
makes readings unreliable. **Help → Reading a chip on its board** lists what
to try. Two options help:

- **Options → Read the chip → 3 times** (or 5) reads the chip several times
  and keeps the most common value of each byte. The log lists the areas that
  were not the same every time; a dump with such areas is not to be trusted.
- **Options → Slow SPI clock** clocks SPI chips by hand instead of at full
  speed, for long wires. It is far slower, so it suits small chips and
  checking that a chip answers at all. It has not yet been tried on a real
  chip.

## Board notebook

The **Notebook** tab keeps one folder per device. Choose a folder and it
holds:

- free-form notes (`notes.md`): pin map, test points, what you tried;
- a list of the chips on the board (`chips.tsv`);
- the dumps you save there, under dated names, and any photos or documents
  you copy in. Click a dump to open it; other files open in their own program.

While a notebook is open, every chip read is also saved into it. Untick
**Save every chip read here** to stop that. The notebook that was open is
opened again the next time the program starts.

## Use with AI agents

Started with `--mcp`, the program opens no window. It becomes a
[Model Context Protocol](https://modelcontextprotocol.io) server on standard
input and output, which lets an AI agent open a dump or read a chip and then
analyse it with the same tools the window has: the firmware map, strings,
byte search, table rows, extraction and unpacking, transforms, comparison,
checksums, raw pictures and notes.

Most agent programs take a setting like this one, with the path of the
program on your computer:

```json
{
  "mcpServers": {
    "burnish-chipflash": {
      "command": "C:\\Users\\<you>\\AppData\\Local\\Programs\\Burnish ChipFlash\\burnish-chipflash.exe",
      "args": ["--mcp"]
    }
  }
}
```

In Claude Code the same is done with
`claude mcp add burnish-chipflash -- <path to the program> --mcp`.

**The agent cannot change a chip unless you allow it.** As started above, it
can detect, read and verify chips, scan the I2C bus and read registers, but
the tools that write or erase a chip, and raw bus commands, are not offered.
Add `--allow-write` after `--mcp` to offer them. A chip is then still backed
up before it is written or erased, and the write is verified.

The agent can read any file you could open and save files where it chooses,
as any program you run can. Existing files are only replaced when the agent
asks for that explicitly.

## Safety features

**Connection check.** Before an operation on an SPI flash chip, the program
asks for the chip's ID five times and reads three short samples twice each.
If any answer changes between readings, it stops and asks you to reseat the
clip. It also warns when the chip's ID does not match the selected chip. Turn
it off under **Options** if a chip needs it.

**Automatic backup.** Before a write or an erase, the chip is read and saved
to the backup folder, named after the chip and the time (UTC). If the backup
cannot be read or saved, the chip is left untouched. Empty chips and contents
that are already backed up are not saved again. **File → Load latest backup**
puts the newest backup in the buffer so it can be written back, and
**File → Open backup folder** shows them all. Reading the chip first makes a
write take longer; untick **Back up the chip first** to skip it.

**Unlisted chips.** When Detect finds an SPI flash chip whose ID is not in the
chip list, the program reads the chip's own parameter table and uses the size
and page size it reports. The chip then appears as "Unlisted" followed by its
ID. The supply voltage is not part of that table, so check the chip's
datasheet.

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
