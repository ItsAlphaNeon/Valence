# Patched crates

Crates the workspace replaces through `[patch.crates-io]` in `../Cargo.toml`.

| Crate | Why |
|---|---|
| `xattr` 0.2.3 | `libc` no longer defines `ENOATTR` on Linux/Android (it's `ENODATA` there), so 0.2.3 doesn't compile for Linux. gpui 0.2.2 needs it through `gpui_http_client` → `zed-async-tar`. The only change is in `src/sys/mod.rs`. Drop the patch once gpui moves off `xattr` 0.2. |
