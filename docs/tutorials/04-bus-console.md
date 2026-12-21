# 4. Talk to a chip with the bus console

The buttons in the toolbar know how to read and write memory chips. The
**Bus** tab is for everything else: it sends the SPI and I2C commands you
type, and shows what comes back. Use it to check that a chip answers at all,
to find the I2C devices on a board, or to try a command from a datasheet.

**You need:** a CH341A programmer and something wired to it.

![The Bus tab with its quick buttons](img/bus.png)

Commands are sent exactly as typed. The connection check, the write
protection handling and the automatic backup of the toolbar buttons do not
apply here, so a command that writes or erases does so at once. Read the
datasheet before sending anything that is not a read.

## Step 1: Check that an SPI chip answers

Press **SPI ID**. It runs `spi 9F read 3`: send the byte `9F`, then read
three bytes back, which for SPI flash are the maker and the part.

- A reply of `FF FF FF` or `00 00 00` means nothing answered. Check the clip
  and the chip's direction.
- The same reply every time you press it is a good sign that the connection
  is steady.

**SPI status** reads the chip's status register, and **SPI description**
reads the start of the table in which newer chips describe themselves.

## Step 2: Find the I2C devices on a board

Press **I2C scan**, or type `scan`. The program tries every address from
0x08 to 0x77 and shows the ones that answered in a grid, with a note on what
kind of part is commonly found at each. The notes are guesses: many parts
share addresses.

## Step 3: Type your own commands

Type a command in the box and press Enter or **Run**.

| Command | What it does |
|---|---|
| `spi 9F read 3` | Send `9F`, then read 3 bytes, in one chip-select frame |
| `i2c 50 write 00 10 read 16` | Write `00 10` to the device at address 0x50, then read 16 bytes |
| `i2c 68` | Check whether a device answers at 0x68 |
| `regs 68` | Read the registers of the I2C device at 0x68 |
| `size 50` | Work out the size of an unmarked I2C memory by reading it |
| `hidden` | Read an SPI flash chip's IDs, parameter table and security registers |
| `delay 20` | Wait 20 ms |
| `help` | Show the command summary |

- Bytes are hex: `9F`, `0x9F`, or run together as `9F0000`.
- I2C addresses are the 7-bit form. A datasheet that gives two addresses
  for one device, such as A0 and A1, is using the 8-bit form: halve the
  first to get 0x50.
- Counts are decimal, or hex with `0x`.
- Text after `#` is ignored, which is useful for comments in scripts.
- The up and down arrows recall earlier commands.

## Step 4: Watch registers change

`regs 68` reads the registers of a device from register 0 on. Run it again
after changing something on the device, such as pressing a button or moving
a sensor, and it lists the registers that changed since the last time. This
is a quick way to find out which register holds what.

Reading some registers clears them, as with interrupt flags.

## Step 5: Keep what you did

- **Copy** copies the whole transcript.
- **Save as script...** writes the commands run so far to a text file, one
  per line. **Run script...** runs such a file and stops at the first
  command that fails. Use `delay` where the chip needs time between
  commands.
- **Reply to buffer** puts the bytes of the last reply into the buffer and
  opens the **Memory** tab, where they can be saved or looked at in the
  other tabs.

## A worked example: read the first bytes of an SPI flash chip

```
spi 9F read 3              # which chip is it?
spi 03 000000 read 256     # read 256 bytes from address 0
```

`03` is the read command of 25-series SPI flash, followed by a three-byte
address. Press **Reply to buffer** afterwards to see the bytes in the hex
editor. Chips larger than 16 MB may need a four-byte address; the datasheet
says.

## Next

- [Explore a dump](05-explore-a-dump.md)
