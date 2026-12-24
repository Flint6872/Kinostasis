Build Phase 0–1 of a lean, offline-first, memory-conscious stop-motion app in Rust using a Cargo workspace with strict per-OS gating.

Targets & UI stack:
- Starter platforms: Windows and Android.
- Skip `gpui-kit` for now to keep compile times fast and avoid duplicate GPUI graphs; pin `gpui = "=0.3.0"` with `default-features = false` across both hosts.
- On Android, consume `gpui-mobile` with `default-features = false` and opt in only to required features (e.g., `path_provider`, `camera`, `permission_handler`, `vibration` if needed)—do NOT enable its full default feature set.
- Keep `ndk` on its baseline `nativewindow` feature set (avoid `api-level-31` direct link traps on older Android devices).
- Keep dependencies minimal: avoid async runtimes (`tokio`), heavy ORMs, CV suites, or monolithic archive crates.
- Enforce clean error handling (no `.unwrap()` or `.expect()` in library/app logic) and avoid unnecessary `.clone()` on frame buffers.

Strict OS-gating rules (mandatory):
- Use `[target.'cfg(target_os = "windows")'.dependencies]` and `[target.'cfg(target_os = "android")'.dependencies]` so platform crates never resolve on the wrong OS.
- Gate all OS-specific modules, FFI/JNI bridges, input hooks, and export paths with `#[cfg(target_os = "...")]` (plus Cargo feature flags where helpful, e.g., `sqlite-store`).
- Keep `motion-core` completely OS-agnostic (no GPUI, Windows APIs, JNI, or export binaries).

Workspace structure:
1. `motion-core`:
   - Folder-backed project model (`project.json` written atomically via temp file + rename), relative paths only, `schema_version`, FPS, takes, ordered frames (`hold_frames`, `rotation_deg`, `deleted`, optional future `key_params` / `mask_path` metadata—no keying execution yet).
   - Synchronous `ProjectStore` trait (`JsonProjectStore` default; `SqliteProjectStore` stub behind a `sqlite-store` feature for post-Android-boot migration).
   - `FramePacket` contract (`width`, `height`, `stride_y`, `stride_uv`, `rotation_deg`, `format`: `Nv12 | Yuy2 | Rgba8 | Bgra8 | Mjpeg`, `data: Arc<[u8]>`).
   - `MemoryBudget` calibrated for an 8 GB RAM baseline (latest-frame mailbox capacity 1, tiny decoded-frame ring of 2–3 frames, capped thumbnail LRU cache).
   - Thin `BackgroundRunner` trait so core manifest/save logic stays testable without a live GPUI window.
2. `motion-camera-win` (`target_os = "windows"`):
   - UVC webcam enumeration, format negotiation (`Nv12` -> `Mjpeg` -> `Yuy2`), latest-frame mailbox handoff (drop stale frames).
3. `motion-camera-and` (`target_os = "android"`):
   - JNI/NDK bridge skeleton for standard Android Camera2/CameraX preview + shutter capture into app-private storage, honoring row stride and sensor rotation.
4. `motion-windows` (desktop host crate, `target_os = "windows"`):
   - Thin `gpui = "=0.3.0"` shell: live viewfinder, onion-skin opacity slider (1 previous frame default), shutter button, horizontal thumbnail strip, FPS toggle, play/pause.
   - Space/Enter shutter shortcut and optional `ffmpeg` CLI export stub.
5. `motion-android` (mobile host crate, `target_os = "android"`):
   - Thin `gpui-mobile` + `gpui = "=0.3.0"` shell matching the same core UI.
   - Volume-key shutter hook and standard Android capture/export path.
6. Shared `MockCamera` / file-watcher backend so the timeline, manifest saves, and onion-skin view can be built and tested before hardware capture is wired.

Executor & concurrency rules:
- Use GPUI's background executor (`background_executor()`) for disk writes, thumbnail generation (`thumbs/<take>/000001.jpg`, 320px wide), atomic `project.json` saves, and export tasks instead of pulling in `tokio` or spawning unbounded threads.
- Keep live camera capture on its own bounded producer/mailbox path (latest-frame overwrite, no backlog), and bound concurrent background encode/save jobs (1–2 permits) to protect 8 GB RAM and frame pacing.
- Save captured frames as `frames/<take>/000001.jpg` (Q92–95) on disk and keep `project.json` relative so project folders remain portable between Windows and Android.

Build profiles & verification:
- Keep fast incremental dev builds (`opt-level = 0`); reserve `lto = "thin"` and `codegen-units = 1` for final release builds only.
- Start by proposing the exact workspace `Cargo.toml` with target gates, pinned `gpui = "=0.3.0"`, and module layout, then implement `motion-core` + `JsonProjectStore` + `MockCamera` with unit tests.
