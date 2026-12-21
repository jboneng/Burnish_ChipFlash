# 6. Use the program with an AI agent

An AI agent can use Burnish ChipFlash as a set of tools: it can open a dump
or read a chip, look at the result the way you would in the window, and
tell you what it found. This tutorial connects the program to an agent and
shows what to ask for.

**You need:** an agent program that supports the
[Model Context Protocol](https://modelcontextprotocol.io) (MCP), such as
Claude Code or Claude Desktop. A programmer is only needed if the agent is
to read a chip.

There are no screenshots: used this way, the program opens no window.

## Step 1: Find the program on your computer

The agent starts the program itself, so it needs the full path of the
program file. On Windows the installer puts it here:

```
C:\Users\<you>\AppData\Local\Programs\Burnish ChipFlash\burnish-chipflash.exe
```

On Linux and macOS, use the path where the program was installed.

## Step 2: Add it to your agent

Most agent programs have a settings file with a list of MCP servers. Add an
entry like this one, with your own path:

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

In Claude Code, one command does the same:

```
claude mcp add burnish-chipflash -- <path to the program> --mcp
```

Restart the agent program. Its list of tools should now include
`burnish-chipflash`.

After installing a newer version of Burnish ChipFlash, nothing has to be
added again as long as the path is the same. Restart the agent program so
it starts the new version.

## Step 3: Ask about a dump

Give the agent the path of a dump and say what you want to know. For
example:

> Open C:\dumps\router.bin and give me an overview of what is in it.

> List the text in the dump that mentions a version number.

> Compare router-before.bin with router-after.bin and tell me which areas
> changed.

> Save everything you can recognise in the dump to a folder next to it.

The agent has the same tools as the window: the firmware map, strings, byte
search, table rows, saving and unpacking items, listing the files in an
archive, comparison, checksums, transforms, drawing bytes as a picture, and
notes. Notes the agent adds are saved next to the dump, so you see them
when you open the dump in the window later.

## Step 4: Let the agent read a chip

With a programmer connected and a chip in it, the agent can also work on
the chip directly:

> Detect the chip in the programmer, read it, and save it as backup.bin in
> my Documents folder.

> Scan the I2C bus and tell me what answers.

Close the program's window first if it is open, so that only one of the two
uses the programmer.

## What the agent may and may not do

**The agent cannot change a chip unless you allow it.** Set up as above, it
can detect, read and verify chips, scan the I2C bus and read registers. The
tools that write or erase a chip, and raw bus commands, are not offered to
it at all.

To offer them, add `--allow-write` after `--mcp`:

```json
"args": ["--mcp", "--allow-write"]
```

A chip is then still backed up before it is written or erased, and the
write is verified. Only do this when you want the agent to write, and take
it out again afterwards.

**Files:** the agent can read any file you could open, and save files where
it chooses, as any program you run can. An existing file is only replaced
when the agent asks for that explicitly.

**Check what it tells you.** The firmware map's guesses are estimates, and
an agent can read too much into them. Ask it for the offset of anything it
reports, and look at that place yourself in the window.

## If it does not work

- **The tools do not appear:** check the path in the settings, including the
  doubled backslashes on Windows, and restart the agent program.
- **The agent says it cannot write:** that is the read-only setting doing
  its job. See above.
- **The agent cannot reach the programmer:** check that the window is
  closed, and see **Help → USB access** in the window for driver notes.

## Back to the start

- [All tutorials](README.md)
