# Agent protocol

## Envelope

Requests are newline-delimited JSON:

```json
{"action":"status"}
{"command":"Run"}
{"command":{"Reset":null}}
```

Responses are newline-delimited JSON:

```json
{"ok":true}
{"ok":false,"error":"..."}
```

The current status response includes `initialized`, `running`, `cycles`,
`model`, `pc`, `ram_size`, and `mouse_mode`.

## Useful commands

The enum uses serde's externally tagged representation. Examples:

```json
{"command":"Run"}
{"command":"Stop"}
{"command":"Reset"}
{"command":"Step"}
{"command":{"CpuSetPC":4096}}
{"command":{"LoadMedia":["scsi","6","/tmp/disk.img",false]}}
{"command":{"EjectMedia":["scsi","6"]}}
{"command":{"SaveFloppy":["floppy","internal","/tmp/out.moof"]}}
{"command":{"ReleaseAllInputs":null}}
```

Exact bus and slot IDs depend on the selected Mac model. Query the existing
GUI or inspect `EmulatorEvent::Buses` when adding a richer event stream.

## Non-serializable internal commands

The core enum deliberately skips commands containing runtime handles or
in-memory objects, including `InsertFloppyImage`, `ReplaceAudioProvider`, and
some frontend-only bridge/speed helpers. Use `LoadMedia`, file-backed save
states, and the regular CLI options for those workflows. Adding a new
agent-visible operation should prefer a serializable value/path command in
`core/src/emulator/comm.rs`.
