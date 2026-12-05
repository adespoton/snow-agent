# Continuation Note: wayshare Integration for `--viewer`

## Where we are

The Snow emulator now has `--headless` and `--viewer` CLI flags implemented.

- **`--headless`**: Runs the emulator directly via `EmulatorState::init_from_rom()` with no eframe/egui window. The emulator runs in its own thread; the main thread waits for Ctrl+C via tokio signal handling.
- **`--viewer`**: Implies `--headless`. Starts a wayshare RFB server serving the emulator's first display framebuffer, then launches Apple Remote Desktop via `open vnc://snow:snow@localhost:<port>` (DH auth credentials embedded).
- **`--extension-rom PATH`**: Optional extension ROM path (e.g. video ROM for Mac II). For Mac II family models, used as the NuBus video card ROM (DisplayCard824).
- **`--offscreen [<PATH>]`**: Starts a JSON-lines agent control socket on the given path (default: `/tmp/snow-agent.sock`) for remote control of the headless emulator. Accepts `EmulatorCommand` JSON objects (mouse, keyboard, media, quit, reset, SetSpeed, etc.) and `action: "status"` for querying emulator state. Works with `--headless` and `--viewer`.

**Speed control**: Headless mode defaults to `EmulatorSpeed::Uncapped` (full speed). Agents can change speed at runtime via the agent socket by sending `EmulatorCommand::SetSpeed`:
- `{"command": {"SetSpeed": "Uncapped"}}` — full speed (default)
- `{"command": {"SetSpeed": "Accurate"}}` — 1x real-time speed (for timing-related testing)
- `{"command": {"SetSpeed": "Dynamic"}}` — accurate speed when sound plays, uncapped otherwise
- `{"command": {"SetSpeed": "Video"}}` — sync to 60 FPS, sound disabled
- `{"command": {"SetSpeed": {"FastForward": 10}}}` — capped fast-forward (10x max)

### Files changed (uncommitted)

| File | Change |
|------|--------|
| `frontend_egui/src/main.rs` | `--headless`/`--viewer`/`--extension-rom`/`--offscreen` clap args; `run_headless()` bypasses eframe; calls `start_wayshare_server()`; passes `extension_rom_path` to `init_from_rom()`; detects model from ROM and adds default NuBus video card (DisplayCard824) for Mac II family models; starts agent socket for `--offscreen`; polls agent requests in main loop; Ctrl+C and Quit-command shutdown via tokio signal |
| `frontend_egui/src/headless.rs` | **Rewritten**: wayshare `FrameSource` adapter (`SnowFrameSource`), `start_wayshare_server()`, `launch_ard()`, `find_free_port()`; `SnowCursorSource` with shared cursor position tracking; `CursorInputSink` for RFB pointer events; DH auth (`StaticPassword("snow","snow")`) |
| `frontend_egui/src/app.rs` | Added `SnowGui::display_receivers()` getter (currently unused, `#[allow(dead_code)]`) |
| `frontend_egui/src/widgets/framebuffer.rs` | `frame_recv` changed from private to `pub(crate)` |
| `frontend_egui/Cargo.toml` | Added `wayshare` (git dep) and `tokio` direct dependency |

### Build status

```
cargo build --release -p snow_frontend_egui  # PASSES
```

### Runtime verification (last successful run)

```
[2026-12-04T18:12:28Z INFO  snowemu] Starting Snow in headless mode with ROM: .../342-0441-Interleaved.rom
[2026-12-04T18:12:28Z INFO  snowemu::headless] Launched Apple Remote Desktop -> vnc://localhost:58679
[2026-12-04T18:12:28Z INFO  snowemu] Snow headless viewer: wayshare RFB server on localhost:58679, Apple Remote Desktop launched
[2026-12-04T18:12:28Z INFO  snowemu] Snow headless running. Press Ctrl+C to exit.
```

The wayshare RFB server started and Apple Remote Desktop launched. The emulator boots the ROM headless (no visible window).

---

## What's next: verification

**Definition of done**: Booting the ROM produces **matching screens** on all three:
1. **egui** (normal windowed mode) — already works
2. **Remote Desktop** (Apple Screen Sharing connecting to wayshare RFB) — ✅ Verified (DH auth configured, ESTABLISHED connection)
3. **Headless** (frames consumed directly by you, never displayed to screen) — the `SnowFrameSource` adapter already reads frames from `FrameReceiver` without ever showing them

The key code path for headless frame consumption is `SnowFrameSource::advance()` in `headless.rs`, which non-blockingly takes the latest frame from `FrameReceiver`, converts `RRGGBBAA` → `0x00RRGGBB`, and caches it for wayshare to serve. No window is created.

---

## Architecture details

### `SnowFrameSource` (headless.rs)

Implements `wayshare::source::FrameSource`:

- `size()` — returns the last frame's dimensions
- `advance()` — non-blocking `take()` from `FrameReceiver`; returns `false` if no new frame
- `frame()` — returns the cached `wayshare::source::Frame` (pixels: `Vec<u32>`, `0x00RRGGBB`)

### Pixel format conversion

Snow's `DisplayBuffer` is **RRGGBBAA** (4 bytes per pixel: R, G, B, A). wayshare's `Frame` expects **`0x00RRGGBB`** as `Vec<u32>` (big-endian conceptual: alpha byte is 0). Conversion in `display_buffer_to_wayshare_frame()`:

```rust
let r = buf[offset] as u32;
let g = buf[offset + 1] as u32;
let b = buf[offset + 2] as u32;
pixels.push((r << 16) | (g << 8) | b);  // 0x00RRGGBB
```

Alpha is dropped (wayshare's pixel format has alpha=0).

### How `--viewer` starts the server

`run_headless()` in `main.rs`:
1. Calls `EmulatorState::init_from_rom()` — this starts the emulator thread and produces `DisplayHandle`s with `FrameReceiver`s
2. Takes the first `FrameReceiver`
3. Calls `start_wayshare_server(port, receiver)` which spawns a thread running a tokio runtime + `wayshare::rfb::serve()`
4. Calls `launch_ard("localhost", port)` → `open vnc://snow:snow@localhost:<port>`
5. Main thread waits for Ctrl+C via `tokio::signal::ctrl_c()`, then shuts down cleanly

### `wayshare::rfb::Config`

The `Config` is built with DH auth (`StaticPassword("snow", "snow")`) then fields overridden:
- `frame_source`: `Arc<dyn Fn() -> Result<Box<dyn FrameSource>>>` — creates a `SnowFrameSource` per session
- `cursor_source`: `SnowCursorSource` — static arrow cursor with shared position tracking
- `input`: `Option<InputFactory>` — creates a `CursorInputSink` per session that updates shared cursor position on RFB pointer events
- `auth`: `AuthConfig { dh: Some(StaticPassword("snow", "snow")), srp: None }` — DH authentication required for Apple Screen Sharing compatibility

`wayshare::rfb::serve(listen_addr, cfg, shutdown)` is async and runs until `shutdown` resolves (Ctrl+C).

---

## Known issues / TODOs

1. **RFB cursor/keyboard input not wired**: `SnowCursorSource` tracks pointer position from RFB events (the Snow cursor moves with the mouse on screen), but RFB pointer events are not injected into the emulator — `CursorInputSink` logs them but doesn't forward them. Use the agent socket (`--offscreen`) for mouse/keyboard control instead: `MouseUpdateAbsolute`, `MouseUpdateRelative`, `KeyEvent`.

2. **Single display only**: `run_headless()` takes `receivers.into_iter().next().unwrap()` — only the first display is served. Multi-display machines need iteration over all receivers.

3. **Mac II needs NuBus video card**: Fixed -- Mac II family models now get a default DisplayCard824 NuBus video card in slot 9 when no video device is specified. The card needs its ROM file, which can be passed via `--extension-rom` (e.g. `/Volumes/Macs OS/Custom/341-0868 Apple Computer, Inc. 1986-1991 W5.BIN`). Without a video card ROM, the card logs "needs its ROM file" but the machine still has no screen.

   Example:
   ```
   ./target/release/snowemu --viewer --extension-rom "/Volumes/Macs OS/Custom/341-0868 Apple Computer, Inc. 1986-1991 W5.BIN" "/Volumes/Macs OS/Custom/MacII.ROM"
   ```

4. **`display_receivers()` is dead code**: `SnowGui::display_receivers()` in `app.rs` is no longer called (headless mode bypasses eframe/SnowGui entirely). It may be useful if the next agent wants to integrate wayshare into the egui path instead of bypassing it.

5. **Port is dynamic**: `find_free_port()` binds to port 0 and reads the assigned port. The port changes each run. Apple Remote Desktop is launched with the correct port, so this works, but it's not a fixed port like 5900.

6. **Auth fix applied**: `AuthConfig::default()` had no auth methods, causing the RFB handshake to abort before security types were offered. Fixed by configuring DH auth with `StaticPassword("snow", "snow")` and embedding credentials in the VNC URL: `vnc://snow:snow@localhost:<port>`.

7. **RFB 3.8 support reverted**: An earlier attempt added code to `wayshare::rfb::handshake` to accept RFB 3.8 (standard VNC/RealVNC) clients alongside Apple RFB 3.888/3.889. That code was reverted — it did not work reliably (RealVNC Viewer connection reported an error) and is not needed for screen sharing. wayshare now serves only Apple RFB 3.888/3.889 clients with DH authentication (`StaticPassword("snow","snow")`), which is what Apple Remote Desktop / Screen Sharing uses.

8. **Clean shutdown fixed**: `--viewer`/`--headless` now responds to Ctrl+C via `tokio::signal::ctrl_c()` in the main thread. The `Quit` emulator command via the agent socket also triggers clean shutdown. Previously the main thread slept forever in `loop { thread::sleep(...) }` and ignored SIGINT.

9. **Unused imports/warnings**: `wait_for_frame`, `read_frame`, `display_receivers` generate dead-code warnings but are harmless.

---

## Testing commands

```bash
# Build
cargo build --release -p snow_frontend_egui

# Run headless viewer (Apple Remote Desktop) - Mac Plus ROM
./target/release/snowemu --viewer ~/Downloads/MacPlusROMv4/342-0441-Interleaved.rom

# Run headless viewer - Mac Classic ROM from /Volumes/Macs OS
./target/release/snowemu --viewer "/Volumes/Macs OS/1992  Macintosh System 6.0.8L (HighBit).app/Contents/mnvm_dat/Classic.rom"

# Run headless viewer - Mac 128K ROM
./target/release/snowemu --viewer "/Volumes/Macs OS/Custom/Mac128K.ROM"

# Run headless viewer - vmac.ROM (Mac Plus/SE)
./target/release/snowemu --viewer "/Volumes/Macs OS/1986 System Software 1.1 (3.2:5.3).app/Contents/mnvm_dat/vmac.ROM"

# Run headless viewer - Mac II with video ROM (NOTE: Mac II needs NuBus video card; extension ROM alone isn't sufficient)
./target/release/snowemu --viewer --extension-rom "/Volumes/Macs OS/Custom/341-0868 Apple Computer, Inc. 1986-1991 W5.BIN" "/Volumes/Macs OS/Custom/MacII.ROM"

# Run headless only (no viewer)
./target/release/snowemu --headless ~/Downloads/MacPlusROMv4/342-0441-Interleaved.rom

# Normal windowed mode (egui)
./target/release/snowemu ~/Downloads/MacPlusROMv4/342-0441-Interleaved.rom

# Kill any lingering snowemu processes
pkill -f snowemu

# Agent socket control (--offscreen)
# Start headless with agent socket:
./target/release/snowemu --headless --offscreen /tmp/snow-agent.sock "/Volumes/Macs OS/1992  Macintosh System 6.0.8L (HighBit).app/Contents/mnvm_dat/Classic.rom"

# Query status:
echo '{"action": "status"}' | socat - UNIX-CONNECT:/tmp/snow-agent.sock

# Move mouse and click:
echo '{"command": {"MouseUpdateAbsolute": {"x": 256, "y": 171, "display": 0}}}' | socat - UNIX-CONNECT:/tmp/snow-agent.sock
echo '{"command": {"MouseUpdateRelative": {"relx": 0, "rely": 0, "btn": true}}}' | socat - UNIX-CONNECT:/tmp/snow-agent.sock
echo '{"command": {"MouseUpdateRelative": {"relx": 0, "rely": 0, "btn": false}}}' | socat - UNIX-CONNECT:/tmp/snow-agent.sock

# Quit the emulator cleanly:
echo '{"command": {"Quit": null}}' | socat - UNIX-CONNECT:/tmp/snow-agent.sock

# Viewer + agent socket together:
./target/release/snowemu --viewer --offscreen /tmp/snow-agent.sock "/Volumes/Macs OS/1992  Macintosh System 6.0.8L (HighBit).app/Contents/mnvm_dat/Classic.rom"
```

## Agent socket command reference

The `--offscreen` flag starts a JSON-lines Unix socket control plane. Every `EmulatorCommand` variant is mappable via JSON. Send one JSON object per line, read one response per line.

### Control commands
| Command | JSON example |
|---------|-------------|
| `Quit` | `{"command": {"Quit": null}}` |
| `Run` | `{"command": {"Run": null}}` |
| `Stop` | `{"command": {"Stop": null}}` |
| `Reset` | `{"command": {"Reset": null}}` |
| `Step` | `{"command": {"Step": null}}` |
| `StepOut` | `{"command": {"StepOut": null}}` |
| `StepOver` | `{"command": {"StepOver": null}}` |
| `ProgKey` | `{"command": {"ProgKey": null}}` |
| `ReleaseAllInputs` | `{"command": {"ReleaseAllInputs": null}}` |

### Speed control (headless defaults to `Uncapped`)
| Speed | JSON |
|-------|------|
| `Uncapped` (full speed, default) | `{"command": {"SetSpeed": "Uncapped"}}` |
| `Accurate` (1x real-time) | `{"command": {"SetSpeed": "Accurate"}}` |
| `Dynamic` | `{"command": {"SetSpeed": "Dynamic"}}` |
| `Video` (60 FPS sync) | `{"command": {"SetSpeed": "Video"}}` |
| `FastForward(10)` | `{"command": {"SetSpeed": {"FastForward": 10}}}` |

### Mouse
| Command | JSON |
|---------|------|
| `MouseUpdateAbsolute` | `{"command": {"MouseUpdateAbsolute": {"x": 256, "y": 171, "display": 0}}}` |
| `MouseUpdateRelative` | `{"command": {"MouseUpdateRelative": {"relx": 10, "rely": 0, "btn": true}}}` |

### Keyboard
| Command | JSON |
|---------|------|
| `KeyEvent` | `{"command": {"KeyEvent": {"KeyDown": [65, "Universal"]}}}` |

### Media
| Command | JSON |
|---------|------|
| `LoadMedia` | `{"command": {"LoadMedia": ["SWIM", "1", "/path/to/image.dsk", false]}}` |
| `EjectMedia` | `{"command": {"EjectMedia": ["SWIM", "1"]}}` |
| `SaveFloppy` | `{"command": {"SaveFloppy": ["SWIM", "1", "/path/to/save.dsk"]}}` |
| `SetFloppyWriteback` | `{"command": {"SetFloppyWriteback": ["SWIM", "1", true]}}` |
| `SetFloppyRpmAdjustment` | `{"command": {"SetFloppyRpmAdjustment": ["SWIM", "1", 0]}}` |
| `BranchDisk` | `{"command": {"BranchDisk": ["SCSI", "0", "/path/to/image.dsk"]}}` |
| `CdromSetFolder` | `{"command": {"CdromSetFolder": ["SCSI", "0", "/path/to/cd/folder"]}}` |
| `SetFloppyWeakBitsSeed` | `{"command": {"SetFloppyWeakBitsSeed": null}}` |

### Device management
| Command | JSON |
|---------|------|
| `AddDevice` | `{"command": {"AddDevice": {"bus": "SCSI", "slot": "0", "model": "ScsiHardDisk", "rom": null, "function": {"HardDisk": {"media": "/path/to/image.dsk"}}, "name": null}}}` |
| `RemoveDevice` | `{"command": {"RemoveDevice": ["SCSI", "0"]}}` |

### Ethernet
| Command | JSON |
|---------|------|
| `EthernetSetLink` | `{"command": {"EthernetSetLink": ["en0", "0", "Auto"]}}` |
| `EthernetStartCapture` | `{"command": {"EthernetStartCapture": ["en0", "0", "/path/to/capture.pcap"]}}` |
| `EthernetStopCapture` | `{"command": {"EthernetStopCapture": ["en0", "0"]}}` |

### Serial bridge
| Command | JSON |
|---------|------|
| `SerialBridgeEnable` | `{"command": {"SerialBridgeEnable": ["A", "Pty"]}}` |
| `SerialBridgeDisable` | `{"command": {"SerialBridgeDisable": ["A"]}}` |

### CPU / debug / trace
| Command | JSON |
|---------|------|
| `CpuSetPC` | `{"command": {"CpuSetPC": 4194304}}` |
| `WriteRegister` | `{"command": {"WriteRegister": ["Dn", 0, 12345]}}` |
| `ToggleBreakpoint` | `{"command": {"ToggleBreakpoint": {"address": 4194304, "kind": "Execute", "size": 4}}}` |
| `InspectWrite` | `{"command": {"InspectWrite": {"addr": 4194304, "data": [0, 1, 2, 3], "phys": false}}}` |
| `MemoryNotifierSet` | `{"command": {"MemoryNotifierSet": [1, {"addr": 4194304, "len": 256, "view": "Physical", "follow_pc": false}]}}` |
| `MemoryNotifierRemove` | `{"command": {"MemoryNotifierRemove": 1}}` |
| `ReadScrapText` | `{"command": {"ReadScrapText": null}}` |
| `MemorySearch` | `{"command": {"MemorySearch": {"start": 0, "needle": [66, 79, 84, 70], "view": "Physical"}}}` |
| `MemoryExport` | `{"command": {"MemoryExport": {"path": "/tmp/dump.bin", "start": 0, "len": 65536, "view": "Physical"}}}` |
| `SetInstructionHistory` | `{"command": {"SetInstructionHistory": true}}` |
| `SetSystrapHistory` | `{"command": {"SetSystrapHistory": true}}` |
| `SetPeripheralDebug` | `{"command": {"SetPeripheralDebug": true}}` |
| `SetDebugFramebuffers` | `{"command": {"SetDebugFramebuffers": true}}` |

### Miscellaneous
| Command | JSON |
|---------|------|
| `SetOverclock` | `{"command": {"SetOverclock": null}}` |
| `SetCacheFlushWorkaround` | `{"command": {"SetCacheFlushWorkaround": true}}` |
| `SetVmPflushWorkaround` | `{"command": {"SetVmPflushWorkaround": true}}` |
| `StartRecordingInput` | `{"command": {"StartRecordingInput": null}}` |
| `EndRecordingInput` | `{"command": {"EndRecordingInput": null}}` |
| `ReplayInputRecording` | `{"command": {"ReplayInputRecording": [[[0, "Run", null]], true]}}` |
| `SetSharedDir` | `{"command": {"SetSharedDir": "/path/to/shared"}}` |
| `SetDefaultPrintDir` | `{"command": {"SetDefaultPrintDir": "/path/to/print"}}` |
| `SaveState` | `{"command": {"SaveState": ["/path/to/state.sav", null]}}` |
| `SetMouseMode` | `{"command": {"SetMouseMode": "Absolute"}}` |

### Status query
| Action | JSON |
|--------|------|
| `status` | `{"action": "status"}` → returns `initialized`, `running`, `cycles`, `model`, `pc`, `ram_size`, `mouse_mode` |


---

## ROM path

`~/Downloads/MacPlusROMv4/342-0441-Interleaved.rom` — Macintosh Plus ROM, used for all testing.

---

## Device-control lock

The app-execution-permission skill lock may be held at:
`~/.agents/skills/app-execution-permission/.device-control.lock`

If you need to run the emulator (which launches Apple Remote Desktop), acquire the lock first:
```sh
~/.agents/skills/app-execution-permission/scripts/acquire-lock.sh
```
And release when done:
```sh
~/.agents/skills/app-execution-permission/scripts/release-lock.sh
```

Note: The skill's `SKILL.md` now states that execution permission is only required when the executed app steals window focus. Running headless does not require this permission, but launching Apple Remote Desktop (`open vnc://...`) does.

---

## 2026-12-05 updates

### VNC address: 127.0.0.1 only

The wayshare RFB server binds to `127.0.0.1:<port>` (see `start_wayshare_server`
in `frontend_egui/src/headless.rs`). The Apple Remote Desktop / Screen Sharing
URL now uses `127.0.0.1` rather than `localhost`:
`vnc://snow:snow@127.0.0.1:<port>` (see `launch_ard` call in `main.rs`).

### RFB keyboard input wired

`CursorInputSink::key()` in `frontend_egui/src/headless.rs` now translates the
X11/RFB keysym to a Snow universal scancode and injects a `KeyEvent` command.
The translation lives in `frontend_egui/src/keymap.rs::map_rfb_keysym` and
covers fixed keys (arrows, function keys, modifiers, keypad) and printable
ASCII via `char_to_keystroke`. Shift/command/option state is handled by the
core from the separate modifier key events the viewer sends.

### Virtual volume device in the main GUI

The Devices menu on each empty SCSI slot now offers "Load HFS volume image
(virtual disk)...". Selecting a `.dsk`/`.hfv` HFS volume image attaches it as a
ScsiHardDisk with `HardDiskConfig::virtual_volume = true`, so the emulator
synthesizes the Apple partition map and SCSI driver. The "Load HDD disk image..."
menu item remains for raw device images.

`ScsiTargetDisk` now remembers the `virtual_volume` flag so it round-trips
through workspace save/load (`config()` reports it, `status()` reports it for
the menu label `(volume)` suffix). The volume picker also skips the "volume
image is not supported" sanity-check warning.

### CLI SCSI devices + virtual volume images

New CLI flags:
```
--scsi <id>=<path>              Load a full device image at SCSI target <id>
--scsi <id>=volume:<path>       Load a Mini vMac-style HFS volume image as a
                                virtual bootable SCSI disk
```
`--scsi` can be repeated to add multiple devices. The `volume:` prefix makes
`VolumeDiskImage` synthesize an Apple partition map + embedded Apple_Driver43
so a bare HFS volume (with no boot partition) is presented as a bootable device.
The synthetic layout matches `djjr convert to-device`: 96 blocks of prefix
(boot block + 3 partition map entries + driver) followed by the raw volume.

Core changes:
- `core/src/mac/scsi/disk_image.rs`: `VolumeDiskImage` implementation.
- `core/src/mac/scsi/data/apple_driver43.bin`: embedded 16 KB Apple_Driver43.
- `core/src/devices/function.rs`: `HardDiskConfig::virtual_volume` flag.
- `core/src/mac/scsi/disk.rs`: `ScsiTargetDisk::new(media, virtual_volume)`.

### Boot bit fix (RESOLVED)

The original synthesis omitted critical partition-map fields. The user diagnosed
that the HFS partition was not marked bootable. Comparison with `djjr convert
to-device` output showed our map was missing:
- Partition status flags (the bootable bit `0x02` in the HFS entry's status `0xb7`)
- Logical byte offset/length fields
- Boot code start/length fields
- The Driver Descriptor Map in block 0 (only "ER" was written)

Fix: embed djjr's exact first 3 blocks (DDM + partition map entries 1 and 2) as a
template (`core/src/mac/scsi/data/partition_prefix.bin`), patch the device block
count, and synthesize entry 3 with status `0xb7` (bootable + has boot code) and
the volume name read from the HFS MDB. The result is **byte-for-byte identical**
to `djjr convert to-device` output (verified with `cmp`).

Verified: Mac II (Terminator MacII.ROM) + DisplayCard824 boots System 6.0.8
from the virtual volume via `--scsi 0=volume:<image>` — Finder loads with
desktop windows. The bus-error addresses (`$F1..$FEFFFFFF`) are normal NuBus
slot probes during boot, not a hang.

---

## Workspace files (added 2026-12-05)

Four Mac workspaces were created for agent testing:

| Workspace | Model | ROM | OS | Boot disk |
|-----------|-------|-----|-----|-----------|
| `Mac128K_System0.97.snoww` | Mac 128K | Mac128K.ROM | System 0.97 | Floppy: `1984 Mac System Software (MFS) (0.97:1.0)` |
| `MacPlus_System2.0.1.snoww` | Mac Plus | Plus ROM (vmac.ROM) | System 2.0.1 | Floppy: `1987 System Software 2.0.1` |
| `MacII_System6.0.8.snoww` | Mac II | MacII.ROM | System 6.0.8 | SCSI: `1991 System Software 6.0.8 (Terminator)` + DisplayCard824 |
| `MacII_System7.1.snoww` | Mac II | MacII.ROM | System 7.1 | SCSI: `System 7.1.dsk` + DisplayCard824 |

**System 7.5.3 is NOT available** as a 68k disk image — only PPC bundles exist in `/Volumes/Macs OS/`. System 7.1 (extracted from `1992 Macintosh System 7.1 (I Tripoli).app`) is the latest 68k system available and was converted from `.image` to a bootable device image via `djjr convert to-device`, then copied to `/Volumes/Macs OS/Custom/System 7.1.dsk`.

All workspaces are stored in `/Volumes/Macs OS/Custom/` with paths relative to that directory (ROMs and disk images referenced as `../...` from the workspace's perspective).

Copies are also in `/Users/ludgates/Downloads/*.snoww`.

All 4 workspaces were verified to boot successfully via the headless agent socket. Snow.app (`/Users/ludgates/Downloads/Snow.app`) was updated with `CFBundleDocumentTypes` and `UTExportedTypeDeclarations` so `.snoww` files open as "Snow Workspace Document" documents with the AppIcon.

---

## Snow.app build (added 2026-12-05)

Built `/Applications/Snow.app` from the compiled binary, replacing the Downloads app's executable:

1. Copied `/Users/ludgates/Downloads/Snow.app` to `/Applications/Snow.app`
2. Replaced executable with `target/release/snowemu` (compiled binary with all changes)
3. Removed stale code signature (`_CodeSignature/`, extended attributes)
4. Updated `Info.plist` with `CFBundleDocumentTypes` and `UTExportedTypeDeclarations` so `.snoww` files open as "Snow Workspace Document" with AppIcon
5. Registered with LaunchServices (`lsregister -f /Applications/Snow.app`)

Verified:
- Binary launches standalone (`/Applications/Snow.app/Contents/MacOS/Snow --help`)
- App bundle launches via `open -a "/Applications/Snow.app"` and via `open "/Applications/Snow.app"`
- Opens `.snoww` workspaces via `open -a "/Applications/Snow.app" <file.snoww>`
- Quits cleanly via AppleScript (`tell application "Snow" to quit`)

---

## VNC Client Compatibility

**Apple Remote Desktop / Screen Sharing** — Connects via RFB 3.889 with DH authentication (`StaticPassword("snow","snow")`). Launch via:
```sh
open "vnc://snow:snow@127.0.0.1:<port>"
```
Verified working: displays System 6.0.8 with Finder and "About System 6.0.8" window open.

**RealVNC Viewer** — An earlier attempt modified `wayshare::rfb::handshake` to accept RFB 3.8 (standard VNC) clients (`SERVER_VERSION_STANDARD` `RFB 003.008`, security types `None`/`VNC Auth`). Those changes were **reverted**: the RealVNC connection did not work (user reported an error) and RFB 3.8 support is not needed for Apple screen sharing. wayshare now sends only the `RFB 003.889` greeting (`SERVER_VERSION`) and requires DH authentication, matching Apple Remote Desktop / Screen Sharing.

See item 7 in Known issues / TODOs.
