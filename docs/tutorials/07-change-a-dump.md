# 7. Change a dump

This tutorial changes something in a dump and gets it back onto the chip:
edit bytes or replace a whole item, fix the checksum that guards it, and
write only what changed.

**You need:** a dump of your chip, saved and kept safe as in
[Read and back up a chip](01-read-and-back-up-a-chip.md). A programmer is
needed only for the last step.

The screenshots show made-up sample files.

## Before you start

- Work on a copy. Keep the original dump untouched; it is your way back.
- There is no undo for edits in the buffer. Save under a new name as you go.
- A changed dump can stop a device from starting. Be sure you can write the
  original back with the programmer before you try a changed one.

## Step 1: Find what to change

Use the tabs from [Explore a dump](05-explore-a-dump.md): the **Map** tab
for whole items, **Strings** for text, and **Compare** to see where a
setting is kept. Note the offset.

## Step 2: Find the checksum first

Firmware often stores a checksum of a section and rejects the section when
the two no longer match. Find it before you edit, while it still matches.

![The Checksums window listing checksums of a range and where one is stored](img/checksums.png)

1. In the Map tab, choose **More → Find its checksum** on the item you will
   change. For any other range, select the bytes in Memory and choose
   **Buffer → Checksums...**, then **Use the selection**.
2. The window lists the common checksums of that range. Under **Stored in
   the buffer** it shows any place where one of those values was found, and
   says that it matches.
3. Leave the window open.

If nothing is listed under **Stored in the buffer**, the section may have no
checksum, the checksum may be of a kind the program does not try, or it may
be stored inside the range it covers. Try a slightly different range, such
as the item without its header.

## Step 3: Make the change

**To change a few bytes,** click a byte in the **Memory** tab and type its
new value as two hex digits. The cursor moves on to the next byte.

**To replace a whole item,** such as a picture or a file system, choose
**More → Replace with a file...** on its row in the Map tab and pick the new
file.

- A shorter file leaves the rest of the item filled with `FF`.
- A longer file is accepted only when the space after the item is empty.

**To put a file at any other place,** choose **Buffer → Put a file at an
address...**, type the address (or press **From cursor**) and choose the
file. Its bytes replace the bytes from that address on. The buffer keeps
its size and nothing after the file moves; a file that would run past the
end of the buffer is refused.

Keep text the same length. A device usually finds the next thing by its
position, so making one string longer pushes everything after it out of
place. Pad a shorter string with zero bytes.

## Step 4: Fix the checksum

1. In the Checksums window, press **Recalculate**.
2. A stored value that no longer matches now has an **Update** button. Press
   it to write the new value in the same place.

Some formats have a second checksum over a header that holds the first one.
Run **Find its checksum** on the header too, and update the inner one first.

## Step 5: Check the result

- Open the **Map** tab and press **Rescan**. The changed item should still
  be recognised, with sensible details.
- Use **File → Compare with file** against the original. Only the places you
  meant to change, and the checksums, should differ.
- Press **Save** and give the changed dump a new name.

## Step 6: Write it to the chip

Follow [Write a chip safely](02-write-a-chip-safely.md), with **Back up the
chip first** and **Verify after writing** ticked.

**Chip → Write changes only...** rewrites just the 4 KB sectors that differ
from the buffer, which is much faster when a small part of a large chip
changed. It works for SPI flash only and has not been tried on a real chip
yet, so use the normal **Write** if in doubt.

If the device does not start afterwards, write the original dump back.

## Data that is scrambled or packed

A device sometimes stores its data in a simple disguise, so that text and
tables are not readable in the dump. **Buffer → Transform a range...**
applies steps to a range and shows the start of the result.

![The Transform a range window turning scrambled bytes into readable text](img/transform.png)

1. Set the range, or select bytes in Memory and press **Use the selection**.
2. Type one step per line, for example `xor 0x5A`. The list under the box
   names the steps: XOR with a key, adding to or rotating each byte,
   swapping byte order, and unpacking run-length data.
3. Press **Apply** and look at the start of the result.
4. **Save result...** writes it to a file. **Open result as the buffer**
   lets you look at it in the other tabs.

The buffer itself is not changed by this window. To change such data, edit
the result, apply the opposite steps to it, and put it back at the address
it came from with **Buffer → Put a file at an address...**. Unpacking
run-length data has no opposite step in the program.

## Back to the start

- [All tutorials](README.md)
