---
name: Snow 68k software testing
description: Test 68k Macintosh software with the local Snow build in offscreen agent mode or visible manual mode, using disposable ROM and Mini vMac disk fixtures.
---

# Snow 68k software testing

Use this skill when validating a classic 68k Macintosh application, ROM,
workspace, disk image, emulator behavior, or agent-control workflow against
the Snow checkout at:

```text
the current Snow project checkout
```

## Evidence and safety

- Treat `/Volumes/Macs OS/` as read-only evidence. The user may refer to it
  informally as `/Macs OS/`; on this machine the mounted path is
  `/Volumes/Macs OS/`.
- Never modify ROMs, Mini vMac bundles, or disk images in that volume.
- Make disposable copies under a temporary test directory, preferably
  `${TMPDIR:-/tmp}/snow-68k-test-*`.
- Preserve both forks and Finder metadata when copying classic Macintosh
  applications. Do not use a generic archive or a file copier that loses
  resource forks.
- Before launching Snow or controlling a visible window, load the
  `app-execution-permission` skill and obtain explicit approval for the exact
  Snow binary, mode, fixture copies, duration, and no-network boundary.
- Do not launch Mini vMac, Finder, or another GUI merely to test Snow's
  visible mode. Visible mode is a manual fallback for the owner after
  approval.

## Identify source fixtures

Useful known fixtures include:

```text
/Volumes/Macs OS/Custom/Mac128K.ROM
/Volumes/Macs OS/Custom/MacII.ROM
/Volumes/Macs OS/Custom/vmac.rom
/Volumes/Macs OS/Md68-AllInOne.dsk
```

The volume also contains Mini vMac application bundles whose payloads commonly
look like:

```text
<bundle>.app/Contents/mnvm_dat/disk1.dsk
<bundle>.app/Contents/mnvm_dat/vmac.ROM
<bundle>.app/Contents/mnvm_dat/MacII.ROM
```

Search before selecting a ROM: the ROM must match the machine model expected
by the disk/system. Do not assume `vmac.ROM`, `Mac128K.ROM`, and `MacII.ROM`
are interchangeable.

## Prepare a disposable fixture

Use the bundled helper:

```sh
"scripts/prepare-fixture.sh" \
  /path/to/source.rom /path/to/source.dsk
```

It copies inputs into a unique temporary directory and writes a manifest.
Inspect a disk image before using it:

```sh
djjr --version
djjr analyze /path/to/copy.dsk /path/to/copy.dsk.json -f
```

The installed tool is Disk Jockey Jr 2.1 (May 2024). Prefer `djjr analyze`
for identification and JSON inspection. If a test specifically needs a device
image, convert a disposable copy with the installed 2.1 syntax:

```sh
djjr convert to-device INPUT_VOLUME OUTPUT_DEVICE
```

Do not apply current 2.x-only examples blindly; inspect `djjr -h` and the
subcommand help first.

## Build and offscreen test

Build the exact checkout under test:

```sh
cd the current Snow project checkout
cargo build --release -p snow_frontend_egui
```

After approval, run the helper:

```sh
"scripts/run-offscreen-test.sh" \
  /path/to/disposable.rom /path/to/disposable.dsk
```

The helper:

1. starts `target/release/snowemu` with `--offscreen=<socket>`,
2. loads the ROM and floppy copy,
3. queries `{"action":"status"}`,
4. sends `{"command":"Run"}`,
5. records status/log output,
6. sends `{"command":"Stop"}` and cleans up the Snow process.

For a custom test, send one JSON object per line to the socket:

```sh
printf '%s\n' '{"action":"status"}' | nc -U /tmp/snow-agent.sock
printf '%s\n' '{"command":"Reset"}' | nc -U /tmp/snow-agent.sock
printf '%s\n' '{"command":"Run"}' | nc -U /tmp/snow-agent.sock
```

Use the Snow agent KB at
`the current Snow project checkout/docs/agent-kb/protocol.md` for the
serialized `EmulatorCommand` forms. Offscreen mode filters host keyboard,
mouse, touch, modifier, and raw device events, so hands-on keyboard activity
cannot steer the guest. Agent-generated emulator commands still work.

## Visible/manual fallback

When offscreen testing cannot answer a question involving rendering,
focus, menus, drag-and-drop, or human interaction, use visible mode with
disposable copies:

```sh
cd the current Snow project checkout
target/release/snowemu \
  /path/to/disposable.rom \
  --floppy /path/to/disposable.dsk
```

The visible mode is deliberately not controlled by host automation in this
skill. After the owner confirms the application is frontmost, they can
manually exercise the test. Record the Snow version, ROM checksum, disk
checksum, model, steps, and observed result.

## Result checklist

Report:

- Snow commit and build profile/features.
- Test mode: `offscreen` or `visible/manual`.
- ROM and disk source paths, disposable-copy paths, and SHA-256 hashes.
- `djjr analyze` output or JSON summary for each disk.
- Snow status before and after the test.
- Agent commands or manual steps used.
- Logs, screenshots, or guest-visible behavior.
- Whether the result is a pass, failure, or inconclusive.
