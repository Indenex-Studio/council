# Cloud first

On by default. Settings → Workers → Cloud first (`cloud_first`). Code: [projects/placement.rs](../src-tauri/src/projects/placement.rs), called from `spawn_worker` in [mcp/tools.rs](../src-tauri/src/mcp/tools.rs).

The coordinator's new work runs as a **Codex cloud task** unless it needs this computer. Local
worker slots are kept for work that only a desktop or laptop can do.

## How Council decides

`spawn_worker` places a worker in this order; the first rule that applies wins.

1. **`cloud` in the request.** `cloud=true` or `cloud=false` is always followed.
2. **The project's setting.** If the project runs the chosen backend's workers in the cloud by
   default (Project → Settings), that still applies, unchanged.
3. **Cloud first** (this setting). The work goes to a Codex cloud task, unless one of these keeps
   it local:
   - **Graphical work** (`visual=true`).
   - **Reviews and read-only work** (`review_of`, a review `task_kind`, `permission_profile=read_only`):
     a read-only sandbox can't be verified remotely.
   - **A local `task_kind`:** `gpu`, `art`, `artwork`, `visual`, `asset`, `assets`, `hardware`,
     `desktop` or `local`.
   - **The title or task names something only this computer has**, matched on whole words,
     case-insensitively:
     - a GPU: *gpu, cuda, cudnn, rocm, opencl, tensorrt, nvidia, vram*;
     - artwork and desktop art software: *artwork, concept art, Blender, Gaea, Cascadeur, Tripo,
       Substance Painter/Designer, Photoshop, Krita, GIMP, Aseprite, ZBrush, Houdini, Maya,
       Unreal/Unity/Godot editor, texture painting*;
     - local software or hardware: *Xcode, iOS simulator, Android emulator, adb, USB, Bluetooth,
       serial port, webcam, microphone, gamepad, game controller, Ollama, LM Studio,
       this computer, this machine, local machine, my desktop, my laptop*.
   - **Explicit choices the cloud can't honor:** a `device`, `start_from_branch`, `model`,
     `effort` or `speed`; or a Claude backend or account named in the request.
   - **The project isn't on GitHub** (no GitHub repo or no local repository), or **its base has
     commits GitHub doesn't have** (the local base isn't contained in `origin/<base>`): the cloud
     task would start without them.
   - **No Codex account can take it:** each account takes up to `cloud_overflow_limit` (default 2)
     cloud tasks starting, running or waiting, must not be at a usage limit or have an exhausted
     window, and routing policy must allow the cloud route without an effort override. The
     routed account is tried first if it's a Codex account, then the least busy one. If the
     request named a Codex account, only that one is tried.

A false keyword match only keeps work on this computer, which is always safe. The coordinator is
told to set `cloud=false` for local-only work the list misses.

The reply's `placement` says where the work went and why (`cloud: cloud first`,
`local: it needs a GPU ("cuda")`, …), and the worker's thread gets a one-line note.

## Why Codex cloud

Codex cloud tasks report when a turn ends, so [autonomous handoffs](orchestration-contract.md#autonomous-handoffs)
review and complete them by themselves (the reviewer runs on this computer, on the commit fetched
from GitHub). Claude Code on the web has no reliable end-of-turn signal yet, so Council never
picks it by itself; it is still used when the project's Claude cloud setting is on or a request
says `backend=claude, cloud=true`, and those workers are handed off by hand.

## What doesn't change

- Work already queued or running stays where it is.
- Work the user starts from New thread follows the project's settings as before.
- [Cloud overflow](cloud-overflow.md) stays opt-in. It moves waiting local work when every local
  slot is busy, and now also leaves work that needs this computer (the same rules) where it is.
