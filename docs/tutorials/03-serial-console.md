# 3. Use the serial console

Many boards have a debug port: a few pins that print the boot log and often
accept commands. This tutorial connects to such a port, watches the board
start, keeps the log, and loads a memory dump the board prints into the
buffer.

**You need:** a USB-to-serial adapter (a CH341 board in UART mode works, as
does any other adapter) and three jumper wires.

The Serial tab has not been tried against real hardware yet. Treat this
tutorial as a description of how it is meant to work.

![The Serial tab before a port is chosen](img/serial.png)

## Step 1: Wire the port

A debug port has at least three pins: ground, transmit (TX) and receive (RX).

1. Find the voltage of the port. Most are 3.3 V; some are 1.8 V. An adapter
   set to a higher voltage than the board can damage it.
2. Connect ground to ground.
3. Connect the board's TX to the adapter's RX, and the board's RX to the
   adapter's TX.
4. Leave the power pin unconnected. The board runs from its own supply.

A CH341A programmer board has to be switched to UART mode first, usually
with a jumper; see the board's own instructions. It then appears to the
computer as a serial port, not as a programmer.

## Step 2: Connect

1. Open the **Serial** tab.
2. Press **Refresh** and pick the port.
3. Pick the speed. 115200 baud is the most common for a debug port.
4. Press **Connect**.
5. Switch the board on. Its boot log appears as it starts.

If the text is unreadable, the speed is wrong: **Disconnect**, pick another
and try again. If nothing appears at all, swap the TX and RX wires.

## Step 3: Send commands

Type a line in **Send** and press Enter. The box beside it sets the line
ending that is added; if the board does not react to commands, try another
one.

What you send is shown in the log too, so the log reads as a transcript.

## Step 4: Keep the log

**Save log...** writes everything received so far to a text file. **Clear**
empties the log.

## Step 5: Load a memory dump the board prints

Some boot loaders can print memory as rows of hex, for example with a
command named `md`. The program gathers such rows as they arrive:

```
00000000: 27051956 a1b2c3d4 5f0e1a2b 00400000    '..V...._..+.@..
```

1. Ask the board to print the area you want.
2. Wait until it has finished. The line under the log says how many bytes
   have been seen so far.
3. Press **Dump to buffer**. The bytes are loaded into the buffer and the
   **Memory** tab opens.
4. Save the buffer with **Save**.

Things to know:

- The rows are gathered as they arrive, so the dump can be much longer than
  the log on screen. The limit is 64 MB.
- If the board printed several separate dumps, the largest is used.
  **Clear** forgets what has been gathered, so press it before a new dump.
- A dump prints each word as a number, so on some devices the bytes of a
  word come out reversed. **Byte order: automatic** works this out from the
  text column beside the hex. A dump without a text column is taken as
  printed, and the log says so. If the text in the **Strings** tab then
  looks scrambled, choose "words reversed" and press **Dump to buffer**
  again.
- A serial line has no error checking. For a dump that matters, print it
  twice, save both, and compare them in the **Compare** tab.

## Next

- [Talk to a chip with the bus console](04-bus-console.md)
