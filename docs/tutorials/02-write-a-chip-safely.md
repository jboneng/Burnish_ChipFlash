# 2. Write a chip safely

This tutorial puts a file onto a chip and shows how to get the old contents
back if the result is not what you wanted.

Writing and erasing are permanent. The program backs the chip up first, but
read [tutorial 1](01-read-and-back-up-a-chip.md) and keep your own copy too.

**You need:** a CH341A programmer, a chip, and the file to write.

## Step 1: Select the chip and open the file

1. Connect the chip and press **Detect** (or **Search** for the part number),
   as in tutorial 1.
2. Press **Open** and choose the file. Binary and Intel HEX files are both
   read. The **Memory** tab shows what will be written.

The file should be the same size as the chip. The status bar at the bottom
shows the buffer size.

## Step 2: Check the write steps

The **Write steps** panel on the left decides what a write does:

| Step | What it does | Leave it on? |
|---|---|---|
| Back up the chip first | Reads the chip and saves it before changing anything | Yes. It makes the write take longer, and it is what saves you |
| Remove protection first | Clears the chip's write protection before writing | Only if a write fails because the chip is protected |
| Erase before writing | Erases the chip so the new data can be written | Yes, unless the chip is already empty |
| Blank check after erase | Confirms the erase left the chip empty | Optional |
| Verify after writing | Reads the chip back and compares it with the buffer | Yes |

## Step 3: Write

Press **Write** and confirm. The program then:

1. checks the connection (SPI flash), and stops if the answers are not
   steady;
2. backs up the chip, and leaves it untouched if the backup cannot be read
   or saved;
3. erases, writes and verifies, according to the steps you chose.

The log says how each step went. A write that ends with a successful verify
is done.

## If something goes wrong

- **Verify fails.** Reseat the clip and write again. On a chip that is still
  on its board, the board may be interfering; see **Help → Reading a chip on
  its board**.
- **The device no longer starts.** Put the old contents back:
  **File → Load latest backup** puts the newest backup in the buffer, then
  press **Write**. **File → Open backup folder** shows every backup, named
  after the chip and the time.
- **The chip refuses to change.** It may be write-protected. **Status** shows
  the protection bits of an SPI flash chip, and **Unprotect** clears them.

## Erasing only

**Erase** empties the chip (every byte becomes `FF`) and **Blank check**
confirms that it is empty. The chip is backed up before an erase too.

## Changing only part of a chip

**Chip → Write changes only** reads the chip, rewrites just the 4 KB sectors
that differ from the buffer, and reads those back to check them. It is much
faster than a full write when you changed a small part of a large chip. It
works for SPI flash only and has not been tried on a real chip yet, so use
the normal **Write** if in doubt.

## Next

- [Use the serial console](03-serial-console.md)
