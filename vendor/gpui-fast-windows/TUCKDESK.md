# gpui-fast-windows 0.1.22

This local copy is based on the crate published on crates.io, archive SHA-256
9acec2e0b37a3f2368cec3570173e5f70d645d6ac7cd7d5aa4f9bdc88b833878. The normalized manifest, source, README and license are retained.

The following local changes are scoped to the TuckDesk build.

* `src/window.rs` and `src/fast/teardown.rs` share a per-window flag. Both
  deferred close and owner destruction can release a drop target. The first
  call still reports errors and WM_DESTROY skips an already revoked target.
* `src/direct_write.rs` coalesces synchronous system font collection updates
  on a missing family for two seconds after collection creation or refresh.
  GPUI Kit probes a deliberately missing family on startup. This avoids
  scanning the system fonts immediately after loading a fresh collection.
  Existing family lookup, custom fonts, fallback and later refresh remain
  available. A system font installed during this interval may need a later
  lookup or restart.
* `src/fast/popup_host/panel.rs` tolerates a dropped thread-local mouse button
  list when a pooled popup releases capture or receives `WM_NCDESTROY` during
  shutdown. Normal popup input and release handling stay unchanged.

No Cargo registry files are edited. Retire each patch when the pinned upstream
backend supports the corresponding behavior.
