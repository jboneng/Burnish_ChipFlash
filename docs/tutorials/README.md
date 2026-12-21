# Tutorials

Step-by-step guides to Burnish ChipFlash. If you are new to the program,
start with the first.

| # | Tutorial | What you will do |
|---|---|---|
| 1 | [Read and back up a chip](01-read-and-back-up-a-chip.md) | Connect a chip, read it, check the reading and save it |
| 2 | [Write a chip safely](02-write-a-chip-safely.md) | Put a file on a chip, and get back to where you started if it goes wrong |
| 3 | [Use the serial console](03-serial-console.md) | Watch a board's boot log, send commands, and load a memory dump it prints |
| 4 | [Talk to a chip with the bus console](04-bus-console.md) | Send SPI and I2C commands by hand and find the I2C devices on a board |
| 5 | [Explore a dump](05-explore-a-dump.md) | Find out what a dump holds, take files out of it, and compare two dumps |
| 6 | [Use the program with an AI agent](06-use-with-an-ai-agent.md) | Connect the program to an agent so it can analyse a dump or read a chip for you |
| 7 | [Change a dump](07-change-a-dump.md) | Edit a dump, fix its checksum, and write the change to the chip |

## Before you start

- Install the program from the
  [latest release](https://github.com/jboneng/Burnish_ChipFlash/releases/latest).
  The release notes say what each system needs.
- You need a CH341A USB programmer.
- A plain CH341A board supplies 3.3 V. A 1.8 V chip needs a level-shifting
  adapter, or it can be damaged.

## What has been tried and what has not

The program has been run on Windows only. Reading a chip several times and
**Write changes only** have not been tried on real hardware yet, and neither
has the Serial tab; the tutorials say so where they come up. Try them first on a chip you can afford
to lose.
