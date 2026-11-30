# Snow agent KB

This is the local, implementation-oriented knowledge base for operating this
checkout with an agent. It complements the user manual in `docs/src/`.

## Quick start

Build the headless-capable frontend:

```sh
cargo build --release -p snow_frontend_egui
```

Start Snow with a ROM or workspace and a local control socket:

```sh
target/release/snowemu --offscreen=/tmp/snow-agent.sock /path/to/Mac.rom
```

The socket is a Unix domain socket and accepts one JSON object per line. It is
local-only; there is no network listener or authentication surface.

```sh
printf '%s\n' '{"action":"status"}' | nc -U /tmp/snow-agent.sock
printf '%s\n' '{"command":"Run"}' | nc -U /tmp/snow-agent.sock
```

The `command` object is the serialized `snow_core::emulator::comm::EmulatorCommand`
enum. The same command protocol powers the GUI, so media, devices, CPU
execution/debugging, memory inspection, serial/network bridges, input,
recording, shared folders, save states, and emulator settings do not need
separate agent implementations.

## Safety and ownership

`--offscreen` makes the viewport invisible and drops host keyboard, mouse,
touch, and modifier events before egui and Snow see them. Agent-generated
`KeyEvent`, mouse, and other emulator commands still work. This means a person
using the same desktop cannot accidentally type into or steer the guest.

All emulator commands are dispatched on the egui/emulator thread. The socket
thread only parses JSON and waits for a response. This preserves Snow's
single-threaded state ownership.

## KB index

- [architecture.md](architecture.md) — control-flow and source map
- [protocol.md](protocol.md) — wire format and command examples
- [feature-map.md](feature-map.md) — existing features and their agent path
- [development.md](development.md) — build, test, and extension notes
