# 5. Explore a dump

A dump is the contents of a memory chip saved as a file. This tutorial opens
one and works out what is in it: which parts hold what, what text it
contains, which files can be taken out, and what changed between two dumps.

**You need:** a dump file. No programmer is needed. To make a dump of your
own chip, see [Read and back up a chip](01-read-and-back-up-a-chip.md).

The screenshots show made-up sample files. Work on a copy of your dump and
keep the original untouched.

## Step 1: Open the dump

Press **Open** and choose the file. Its bytes appear in the **Memory** tab.
Nothing is sent to a chip, so it does not matter which chip is selected.

## Step 2: Get the overview in the Map tab

![The Map tab with a coloured strip and a list of recognised items](img/map.png)

The **Map** tab scans the buffer and shows two things.

**The strip** at the top is the whole buffer from left to right. Dark grey is
empty (all `FF` or `00`). The shade of blue shows how mixed the bytes are:
dark for text and repeating data, medium for program code and data, pale for
compressed or encrypted data. Click the strip to go to that place in Memory.

**The list** below holds what was recognised, in order: boot loaders,
compressed data, file systems, pictures and more. Each row has the offset,
the size, the type and a few details. Click an offset to see the bytes.

Rows in grey were not recognised by a signature, but worked out from the
shape of the data:

- **Unidentified data** says what a section looks like: text, program code
  (with the likely processor), a table, or compressed or encrypted data.
- **Offset table** is a list of numbers that point to places in the buffer,
  which is how many devices list their files. The pieces it points to are
  listed as table entries.

Treat the grey rows as a starting point. Their edges can be off, and some
real tables are missed.

**Partitions.** If the firmware describes how it divides the chip, a band
under the strip names the partitions (boot loader, kernel, file system,
settings and so on), a table above the list gives their offsets and sizes,
and each row says which partition it lies in. This only lines up for a dump
of the whole chip. Many devices keep the layout in program code, and then no
partitions are shown.

## Step 3: Take items out

- **Save...** on a row writes that item to its own file.
- **Unpack...** appears on compressed items the program can unpack, and
  saves the unpacked contents. Open the unpacked file to map what is inside
  it; firmware is often packed in several layers.
- **Save all...** writes every item to a new folder, with unpacked copies
  and an `index.txt` that lists what is where.

For any other range, select the bytes in Memory and use **Buffer → Save
selection to file**.

## Step 4: Look inside a file system or archive

![The window listing the files inside a made-up archive](img/archive.png)

A row named **SquashFS file system**, **JFFS2 file system**, **cpio archive**
or **tar archive** holds files. **More → List files** on that row opens a
window with each file's permissions, size, type and name. Press **Save...**
to write a file out. On a router or camera this is where the programs,
settings and web pages are.

**Save all...** in the Map tab writes every file of each of them into a
folder, which is the quickest way to look through a whole root file system.

If the archive is compressed, unpack it first, open the result and list
that. An archive that is cut off part-way still lists the files before that
point, and says so.

## Step 5: Read the text

![The Strings tab listing text found in the dump](img/strings.png)

The **Strings** tab lists the readable text in the buffer. Version numbers,
file paths and messages show up here even when the format around them is
unknown, and they often say what the device runs.

- Type in **Filter** to narrow the list. The words under it are common
  starting points.
- **Shortest** sets the minimum length. Lower it to catch short settings;
  raise it to cut clutter.
- **Words only** and **No repeats** hide strings that are probably chance
  bytes. Untick them to see everything.
- Click an offset to select the string in Memory.
- **Save list...** writes the strings shown to a text file.

The **Secrets** tab is a shorter list of the same kind: it gathers keys,
certificates, password settings, network addresses and the tables that show
which algorithms the firmware uses. These are matched by shape, so each one
is a lead to check, not a fact. A dump may hold none.

## Step 6: Look for pictures

Pictures are often stored as bare pixels with no file format around them, so
the Map tab cannot find them. The **Pixels** tab draws any part of the
buffer as a picture.

1. Set **Start** to where you want to look, or select a place in Memory and
   press **From cursor**.
2. Press **Guess width**. At a wrong width a picture shows as slanted
   stripes.
3. Try the choices in **Format** until the colours look right.
4. Use **Earlier** and **Later** to page through the buffer.
5. **Save PNG** saves what is shown.

Only unpacked pictures show up this way.

## Step 7: Compare two dumps

![The Compare tab with two dumps side by side](img/compare.png)

Comparing a dump taken before a change with one taken after is the quickest
way to find where a device keeps a setting.

1. Open the first dump.
2. Choose **File → Compare with file** and pick the second.

The **Compare** tab lists the areas that differ on the left. On the right it
shows both dumps side by side with the differing bytes coloured; rows that
are the same are left out. **Next difference** steps through them.

To compare with a chip instead of a file, press **Keep the buffer as it is
now**, then read the chip again.

## Step 8: Write down what you find

The **Notes** tab keeps what you work out, so you do not have to find it
twice.

- Select bytes in Memory and press **Note the selection** to name them.
- **Bookmark the cursor** marks a single place.
- **More → Add a note** in the Map tab notes a listed item.

Each note has a colour, a name and free text, and its bytes are shown in
that colour in Memory. Notes are saved next to the dump, as
`dump.bin.notes.txt`, and loaded again when the dump is opened.

## Where to go from here

[Change a dump](07-change-a-dump.md) covers editing: replacing an item,
checksums, and undoing simple scrambling with **Buffer → Transform a
range**. The main [README](../../README.md) describes every feature.

- Next: [Use the program with an AI agent](06-use-with-an-ai-agent.md)
