# Feature map

| Capability | Agent control path |
|---|---|
| Run/stop/reset/step | `Run`, `Stop`, `Reset`, `Step`, `StepOut`, `StepOver` |
| CPU/debugging | breakpoints, `CpuSetPC`, memory read/write/search/export, histories |
| Floppy/CD/HDD media | `LoadMedia`, `EjectMedia`, `SaveFloppy`, `BranchDisk`, CD folder |
| Devices | `AddDevice`, `RemoveDevice`, Ethernet link/capture |
| Guest keyboard/mouse | `KeyEvent`, `MouseUpdateAbsolute`, `MouseUpdateRelative`, `ReleaseAllInputs` |
| Serial/LocalTalk | CLI bridge setup plus serial bridge commands |
| Shared files/printing | `SetSharedDir`, `SetDefaultPrintDir` |
| State and reproducibility | save state, input recording/replay, weak-bit seed |
| Machine configuration | speed, overclock, cache workarounds, mouse mode |
| Observability | `status`, emulator logs, existing debugger state and histories |

The protocol intentionally controls the emulated machine rather than
simulating desktop clicks. This remains usable in a hidden window and is not
affected by hands-on keyboard activity.
