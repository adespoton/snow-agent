# Architecture

## Relevant components

- `core/src/emulator/comm.rs`: canonical `EmulatorCommand` and
  `EmulatorEvent` protocol.
- `frontend_egui/src/emulator.rs`: owns the emulator worker, exposes safe
  frontend methods, and now exposes `send_command`.
- `frontend_egui/src/agent.rs`: local JSON-lines Unix socket and request
  queue. It never mutates emulator state directly.
- `frontend_egui/src/app.rs`: polls agent requests once per frame and returns
  acknowledgements or status.
- `frontend_egui/src/main.rs`: parses `--offscreen`, creates the hidden
  viewport, and filters physical input in the winit wrapper.

## Request lifecycle

1. An agent writes one JSON object and newline to the Unix socket.
2. `agent.rs` deserializes `command` into `EmulatorCommand` or recognizes an
   action such as `status`.
3. A crossbeam channel transfers the request to `SnowGui`.
4. `SnowGui::poll_agent` dispatches the command via `EmulatorState`.
5. A one-line JSON response is sent back on the same connection.

## Why the API is command-based

The GUI already translates every supported operation into the core command
protocol. Reusing that protocol avoids a second implementation that can drift
from GUI behavior and makes new core commands automatically easy to expose.
Commands that carry non-serializable runtime objects (for example an in-memory
floppy image or audio provider) remain GUI/internal-only; agents should use
file-backed equivalents.
