# 1. Read and back up a chip

This tutorial takes a memory chip from "in my hand" to "saved as a file I can
trust". Do this before anything else you plan to do with a chip: a good
backup is what lets you undo a mistake later.

**You need:** a CH341A programmer and an SPI flash chip (a 25-series part) or
an I2C or Microwire EEPROM.

![The main window with a chip selected and its contents in the Memory tab](img/memory.png)

The screenshots show a made-up sample file.

## Step 1: Connect the chip

1. Check the chip's supply voltage in its datasheet. A plain CH341A supplies
   3.3 V; a 1.8 V chip needs a level-shifting adapter.
2. Put the chip in the socket, or clip onto it, with the power off.
3. Plug the programmer into the computer and start the program.

The **Wiring** tab shows which pin goes where for the selected chip, and
which side of the socket to use.

![The Wiring tab showing the pins of an 8-pin SPI flash chip](img/wiring.png)

If the program cannot reach the programmer, see **Help → USB access**. On
Windows the CH341A needs either the chip maker's driver or WinUSB.

## Step 2: Tell the program which chip it is

- For SPI flash, press **Detect**. The program reads the chip's ID and
  selects the matching entry in its chip list. The panel on the left then
  shows the type, maker, size and voltage.
- For other chips, or if you know the part number, press **Search** and type
  part of the name.

A chip that is not in the list can still work: for SPI flash the program
reads the size the chip reports about itself, and shows it as "Unlisted".
The voltage is not part of that, so check the datasheet.

If Detect finds nothing, the usual causes are a clip that is not seated, the
chip turned the wrong way round, or a 1.8 V chip without an adapter.

## Step 3: Read it

Press **Read**. Before reading an SPI flash chip the program checks the
connection: it asks for the ID several times and reads a few samples twice.
If the answers differ it stops and asks you to reseat the clip, which is
better than a bad reading you do not notice.

When the read finishes, the **Memory** tab shows the contents and the log at
the bottom says how it went.

## Step 4: Make sure the reading is right

A reading can look fine and still be wrong. Two quick checks:

- Press **Verify**. It compares the chip with what is in the buffer.
- Look at the **Map** tab. A real reading usually shows recognisable items,
  and some text in the **Strings** tab. A buffer that is all `FF` or all `00`
  usually means the chip was not read at all.

For a chip that is still soldered to its board, readings are less reliable
because the board shares the chip's pins. **Help → Reading a chip on its
board** lists what to try. **Options → Read the chip → 3 times** reads
several times and keeps the most common value of each byte; the log lists
any areas that were not the same every time. (Reading several times has not
been tried on a real chip yet.)

## Step 5: Save it

Press **Save** and choose a name. Binary is the usual choice; Intel HEX is
also offered. Keep this file somewhere safe and do not edit it: work on a
copy.

## Optional: keep everything for one device together

The **Notebook** tab keeps one folder per device: your notes, a list of the
chips on the board, and every reading. Choose a folder, and while it is open
every chip you read is also saved there under a dated name.

![The Notebook tab with notes, a chip list and saved files](img/notebook.png)

## Next

- [Write a chip safely](02-write-a-chip-safely.md)
