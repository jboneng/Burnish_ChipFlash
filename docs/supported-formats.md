# Formats the firmware map recognises

This is the full list of what the **Map** tab can find in a dump, and what it
can do with each item.

Every listed item has a **Save** button that writes the item to its own file.
The "Size known" column says how much is saved:

- **yes**: the format states its size, so exactly that much is saved.
- **no**: the format does not state a size, so the item is saved up to the
  start of the next item, or to the end of the buffer.

## Compressed data

| Format | Size known | Unpack | Notes |
|---|---|---|---|
| gzip | no | yes | Checked against its stored CRC-32 and length |
| zlib | yes | yes | Listed only when it unpacks completely and its Adler-32 checksum matches |
| LZMA (single stream with 13-byte header) | no | yes | Found when it starts with the byte 5D or 6D, the two settings in common use. Carries no checksum, so damage may go unnoticed |
| XZ | no | yes | Checked against its CRC-32 when it has one. The code filters for x86, PowerPC, ARM, ARM Thumb and SPARC and the delta filter are undone; those for Itanium, ARM64 and RISC-V are not supported |
| bzip2 | no | no | |
| Zstandard | no | no | |
| LZ4 (frame format) | no | no | |
| ZIP archive | no | no | |

Formats without unpacking can still be saved and unpacked with another tool.

Unpacked output is limited to 256 MB.

zlib, XZ and LZMA streams inside a SquashFS, CramFS, JFFS2 or UBI area are not
listed one by one, because such a file system is made of many of them.

## Boot images and settings

| Format | Size known | Notes |
|---|---|---|
| U-Boot image | yes | Header checksum is checked. A gzip- or LZMA-packed payload can be unpacked |
| U-Boot environment | yes | Says whether its checksum is valid |
| U-Boot version text | no | Shown once, with the version |
| Linux kernel version text | no | Shown once, with the version |
| Device tree | yes | |
| TRX firmware image | yes | |
| Android boot image | no | |

## File systems and archives

"List files" means **More → List files** shows the files inside, each can be
saved, and **Save all** writes them all out.

| Format | Size known | List files | Notes |
|---|---|---|---|
| SquashFS, little-endian | yes | yes | Version 4 only. Flags an image that runs past the end of the dump |
| SquashFS, big-endian | no | no | |
| JFFS2 | yes | yes | Either byte order. Reported as one run of nodes |
| UBI | yes | no | Reported as one run of erase blocks |
| CramFS | yes | no | |
| ROMFS | yes | no | Shows the volume name |
| cpio archive (`newc`) | yes | yes | |
| tar archive (`ustar`) | yes | yes | |

How the files inside may be packed:

| File system | Read | Not read |
|---|---|---|
| SquashFS | gzip, LZMA, LZO, XZ, LZ4, and blocks stored unpacked | Zstandard |
| JFFS2 | zlib, rtime, LZO, LZMA, and data stored unpacked | rubin |

Reading SquashFS packed with XZ has been checked against real router
firmware. The other combinations have only been checked against small
made-up images, and JFFS2 with LZMA is the least certain of them: it is not
part of standard JFFS2 and no real image was at hand.

In JFFS2, deleted files stay deleted, a renamed file is listed under its new
name, and records that fail their checksum (as a power cut leaves behind) are
left out and counted.

## Partition descriptions

Where the firmware says how it divides the chip, the Map tab shows the
partitions by name. These descriptions are read:

| Source | Notes |
|---|---|
| `mtdparts=` setting | From a boot loader's settings or a kernel command line. Sizes in decimal or hex with `k`, `m` or `g`, `@offset`, `ro`, and `-` for the rest of the chip |
| Device tree | Nodes with a `label` and a `reg` under a `fixed-partitions` node, a node named `partitions`, or named `partition@...` |
| ESP32 partition table | Shows what each partition is for |

The first six gzip, LZMA or XZ items and U-Boot image payloads are unpacked
(up to 64 MB each) to look for the first two inside, because a kernel often
carries its device tree in its packed image.

The device tree and ESP32 readers have been checked against one real firmware
image each. The `mtdparts=` reader has only been checked against made-up
text.

## PC firmware

| Format | Size known |
|---|---|
| UEFI firmware volume | yes |
| Intel flash descriptor | no |

## Programs

| Format | Size known | Notes |
|---|---|---|
| ELF | no | Shows word size, byte order and processor type |
| PE (Windows or UEFI executable) | no | |

## Other

| Format | Size known | Notes |
|---|---|---|
| PEM text block (keys, certificates) | no | Shows the block's label |
| GPT partition table | no | |
| SQLite database | no | |
| PNG image | no | |
| JPEG image | no | |
| GIF image | no | |
| NES game image | yes | Shows program size, graphics size and mapper number |

## What unpacked data is recognised as

After unpacking, the program looks at the start of the result to describe it
and to choose a file name ending:

| Contents | File ending |
|---|---|
| NES game image | `.nes` |
| ELF program | `.elf` |
| PNG image | `.png` |
| JPEG image | `.jpg` |
| GIF image | `.gif` |
| ZIP archive | `.zip` |
| SquashFS file system | `.squashfs` |
| gzip data | `.gz` |
| Device tree | `.dtb` |
| cpio archive | `.cpio` |
| Plain text | `.txt` |
| Anything else | `.bin` |

## Anything else

Data in a format not listed here is still shown, in grey, as a best guess:

| Entry | What it is |
|---|---|
| Unidentified data | A section in no known format, with a note on what it looks like (see below), and its first letters when they look like a signature |
| Offset table | Rising numbers at regular steps that point to places in the buffer, as in an archive's list of files. Rows of 4 to 64 bytes with 32-bit offsets in either byte order are found |
| Table entry | One piece that an offset table points to. It ends where the next entry begins |

What an unidentified section can be described as:

| Description | How it is told |
|---|---|
| Text | Nine in ten bytes are printable |
| Program code for a named processor | Instructions that end or start nearly every routine are frequent enough. Known: ARM, ARM Thumb, RISC-V, MIPS (either byte order), PowerPC, x86 (32- and 64-bit), 68000, AVR, 8051, 6502 |
| Table with a record size | Bytes repeat at a regular step of 8 to 256 bytes |
| Encrypted or strongly compressed | Random-looking, 64 KB or more, byte values spread evenly |
| Compressed, not encrypted | Random-looking, 64 KB or more, byte values spread unevenly |
| Compressed or encrypted | Random-looking, but too short to tell which |
| Program code or data | None of the above |

A table is reported only when at least two signs agree on what its offsets
count from: the data starts right behind the table, the number of rows is
stored in front of it, the entries start with the same bytes, or the entries
are items the scan recognised.

To save any other range, select the bytes in the Memory tab and use
**Buffer → Save selection to file**.
