# StreamXT native client — architecture

A podcast studio for Windows: two local cameras, a remote guest (over the existing StreamXT
web guest page), a shared screen, layouts, live streaming and recording. One crate with a
library (`streamxt`) and two binaries (the GUI `streamxt`, and `streamxt-cli`).

## Layers

Each layer may use only the layers above it in this list. There are no cycles; if you need
to reach "up", move the shared piece down instead.

| # | Module        | What lives there                                                              |
|---|---------------|-------------------------------------------------------------------------------|
| 1 | `activity`    | Log lines for the GUI's activity list and the CLI's status line               |
| 2 | `model`       | Small shared plain types (`Quality`)                                          |
| 3 | `platform`    | OS and tool plumbing: `ffmpeg`, `display`, `paths`, `secrets` (DPAPI), `timing` |
| 4 | `audio`       | Device capture, resampling, mixing for screen-share streams                   |
| 5 | `backend`     | The StreamXT server: `credentials`, REST `api`, Socket.IO client `socketio`   |
| 6 | `studio`      | The studio itself (see below)                                                 |
| 7 | `broadcast`   | Encoding and delivering the studio: `encoder`, `probe`, `transport`, `session` |
| 8 | `settings`    | What the app remembers between runs                                           |
| 9 | `gui`, bins   | The desktop app and the CLI                                                   |

### `studio/`

```
studio/
  mod.rs          Studio facade (what the app drives) + re-exports
  hub.rs          shared state: newest frame per source, scene, gains, taps
  sources/        camera, screen, capture (the FFmpeg → RGBA frame loop they share)
  compositor/     layout (where tiles go), render (drawing), text (name tags), mod (the thread)
  mixer.rs        microphones + desktop + guest → program / return / monitor mixes
  guest/          WebRTC guest: room (signalling), peer, call, media, return_feed
```

### `broadcast/`

```
broadcast/
  encoder/        kind (pipelines), plan (VideoPlan → FFmpeg args), output (FLV/MP4/tee)
  probe/          which pipeline actually works here (mod), cache, bench
  transport/      flv (tag parser), queue (send queue with keyframe-aware dropping)
  session/        mod (options, status, handle), run (the task), studio_feed, uplink
```

### `gui/`

```
gui/
  mod.rs          App state, new(), eframe::App impl, Drop
  prelude.rs      the names nearly every screen imports
  background.rs   collecting results of background tasks (poll_tasks)
  studio_sync.rs  pushes the UI's choices into the running studio
  show.rs         go live / record / begin
  tasks.rs        Task<T> (background job → result on a later frame)
  helpers.rs      small pure helpers
  screens/        login, studio/{top_bar, rail, stage, controls, thumbnails, settings/…}
  theme/          palette + fonts/visuals
  widgets/        buttons, inputs, icons, status, brand
```

## Conventions

- **One responsibility per file; aim for under ~400 lines.** `mod.rs` wires modules and
  re-exports the public surface; real logic goes in named files.
- **Sibling access** uses `pub(super)`; cross-layer API is `pub` and re-exported from the
  layer's `mod.rs`, so callers write `streamxt::studio::Hub`, not `streamxt::studio::hub::Hub`.
- **GUI**: `App`'s fields stay private to `gui`, and every screen is an `impl App` block in
  its own file. New screens go under `gui/screens/`; shared widgets under `gui/widgets/`.
- Threads that must not stall (cpal callbacks, the compositor, the mixer) never take
  long-held locks or allocate in steady state — keep that when changing them.
- `cargo fmt` (see `rustfmt.toml`) and zero warnings before committing.

## Where to add things

| Feature                          | Goes in                                                       |
|----------------------------------|---------------------------------------------------------------|
| A new picture source             | `studio/sources/`, plus a `SourceId` in `studio/hub.rs`        |
| A new layout                     | `studio/compositor/layout.rs` (+ a test), icon in the GUI stage |
| Overlays / lower thirds / logo   | `studio/compositor/` (draw step in `render.rs`)                |
| Per-person (ISO) recordings      | `broadcast/session/` fed from `studio/hub.rs` taps             |
| Another stream destination type  | `broadcast/encoder/output.rs` + `settings.rs`                  |
| New server endpoint              | `backend/api.rs`                                              |
| New settings tab                 | `gui/screens/studio/settings/`                                |

## Later

The layer rule makes a Cargo workspace a mechanical step when it's worth it:
`platform`+`model`+`activity` → `core`, `audio`+`studio` → `studio`, `backend`+`broadcast`+`settings`
→ `engine`, and the bins → `app`.
