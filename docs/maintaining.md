# Maintaining apanel

This file maps the codebase and notes where common changes live.

## Architecture

One-shot execution pipeline (no daemon, no socket):

```
main.rs -> tsx.rs (TSX/TS -> JS) -> runtime.rs (QuickJS -> ui.rs) -> render.rs (layout/draw) -> wayland.rs (layer-shell)
```

For binaries built with `apanel build`, `bundle.rs` skips `tsx.rs` and loads
precompiled QuickJS bytecode directly from the executable's `APNLBC01` trailer.

## Code map (`src/`)

| File | Responsibility |
| --- | --- |
| `main.rs` | CLI parsing (`open`, `toggle`, `build`, `pick`, `run`, `render`, `check`, `init`, `types`, `list-sources`), data loading, top-level dispatch |
| `spec.rs` | `WindowSpec` types (`kind`, `layer`, `anchor`, `margin`, `focus`, `dim`, `slide`, `cornerStyle`, ...) and CLI/`<Window>` parsers |
| `state.rs` | JSON state store with dot/index path lookup, template interpolation, and scoped bindings |
| `theme.rs` | Built-in theme tokens, optional pywal loading (`~/.cache/wal/colors.json`), and color parsing (`#hex`, `rgb()`, `rgba()`, `token/alpha`) |
| `sys.rs` | Lazy zero-spawn system stats (`/proc`, `/sys`, `statvfs`) and XDG `drun` desktop-entry scanner |
| `source.rs` | Non-blocking async `command()` runner using `sh -c` and stdout pipes inside `poll(2)`; kills child process groups on drop |
| `tsx.rs` | TypeScript/JSX -> ES2023 JavaScript transpiler and relative-import bundler |
| `jsx_shim.js` | Embedded Plain JSX + Signals runtime (`signal`, `derived`, `h`, `Fragment`, `Window`, ...) |
| `runtime.rs` | QuickJS FFI wrapper, CSS-in-JS and HTML-to-`ResolvedNode` lowering, `select` pagination/scrollbar, `readFile`/`writeFile` |
| `ui.rs` | Core `ResolvedNode`, `WindowDef`, and `SelectInfo` types consumed by `render.rs` |
| `render.rs` | Box/flex layout, hit regions (`HitKind`), cursor regions, and software drawing |
| `cursor.rs` | CSS `cursor` name parser and innermost-match lookup (`cursor_at`) |
| `ffi.rs` | Pure-Rust 2D software canvas (`tiny-skia` + `ab_glyph` + `png`), font pack (`APANEL_FONT` + fallbacks), basic `<b>` markup decoding, and `xkbcommon` FFI |
| `shm.rs` | Zero-copy `memfd_create` shared-memory buffer backed by `wl_shm` |
| `wayland.rs` | One-shot `wlr-layer-shell` window, output selection, fractional scaling, `ext-background-effect-v1` blur, `cursor-shape-v1`, slide animation, keyboard/pointer handling |
| `event_loop.rs` | Single-threaded `poll(2)` loop with signal self-pipe and extra fds (command pipes, `run` protocol stdin) |
| `lock.rs` | Lock-file instance guard under `$XDG_RUNTIME_DIR/apanel/<key>.lock` for `open`/`toggle` |
| `action.rs` | Detached `exec`, `print`, `close`, `set`, `open` execution with `;` chaining and icon path resolution |
| `pick.rs` | Subsequence fuzzy matcher, `apanel pick` stdin parser, and default picker template |
| `protocol.rs` | JSON-lines protocol (`layout`, `set`, `close` / `click`, `change`, `select`, `key`) for `apanel run` |
| `bundle.rs` | Standalone binary packer and loader (`APNLBC01` trailer with QuickJS bytecode for the shim, entry, extras, and sibling `open(...)` targets) |
| `types.rs` | Embedded `apanel.d.ts`, `tsconfig.json`, and `demo.tsx` used by `apanel types` and `apanel init` |

Native C code lives in `third_party/`:

- `third_party/quickjs/`: vendored QuickJS engine
- `third_party/qjs_shim.c`: C bridge exposing QuickJS helpers compiled by `build.rs`

## Rendering and Wayland notes

- **No Cairo or GTK**: `render.rs` draws through `ffi::CairoCanvas`, which is a
  historical name for the pure-Rust `tiny-skia` + `ab_glyph` + `png` canvas.
- **Fonts**: `ffi.rs` loads `APANEL_FONT` first or falls back to hard-coded system
  paths (no Fontconfig/HarfBuzz).
- **Images**: PNG only (`src/action.rs` resolves `file://`, `~/`, and icon names
  across `/usr/share/pixmaps`, `hicolor` dirs in `$XDG_DATA_DIRS`, Flatpak, and
  Nix). Missing icons fall back to a rounded square with the first alphanumeric
  character.
- **Cursor**: `runtime.rs` parses `style={{ cursor }}` via `Cursor::parse`,
  `render.rs` records `CursorRegion`s parent-first (defaulting buttons/sliders to
  `pointer` and inputs to `text`), and `wayland.rs` applies `cursor_at` through
  `cursor-shape-v1`. If the compositor lacks `cursor-shape-v1`, cursor changes
  are skipped silently.
- **Blur**: requested via `ext-background-effect-v1` when `<Window blur>` or
  `--blur` is set, if supported by the compositor.

## Bytecode bundles (`bundle.rs`)

`apanel build <entry.tsx> [more.tsx...] [-o out]` compiles `jsx_shim.js`, the
entry module, any extra files passed on the CLI, and any sibling `.tsx`/`.jsx`/
`.ts`/`.js` files referenced by string literals in `open("...")` into QuickJS
bytecode, then appends:

```
<payload bytes><u64 LE payload length><"APNLBC01">
```

to a stripped copy of the current `apanel` binary (stripping any existing trailer
first).

## Where to make changes

- **New JSX element or style property**: lower it in `src/runtime.rs`
  (`lower_node`, `lower_box`, `lower_text`, `lower_button`, ...), add any needed
  fields in `src/ui.rs`, draw/measure in `src/render.rs`, and update `src/types.rs`
  plus `docs/reference.md`. Then regenerate `examples/apanel.d.ts`:
  ```sh
  cargo run -- types > examples/apanel.d.ts
  ```
- **New `system()` source**: register and sample it in `src/sys.rs`
  (`BuiltinUsage::register`, `needs_tick`, `tick_ms`), document it in
  `cmd_list_sources()` in `src/main.rs`, and update `docs/reference.md`.
- **New CLI flag or `<Window>` prop**: update `src/spec.rs`, `usage()` and arg
  parsing in `src/main.rs`, `lower_window_def()` in `src/runtime.rs`,
  `src/types.rs`, `docs/reference.md`, and `man/apanel.1`.

## Build, test, and install

```sh
cargo build --release --locked   # target/release/apanel (opt-level="z", LTO, stripped, panic="abort")
cargo test                       # unit tests
cargo run -- check examples/control_centre.tsx
cargo run -- render examples/launcher.tsx /tmp/launcher.png
./install.sh                     # installs to /usr/local (or --prefix DIR)
./install.sh --with-examples     # also copies examples/*.tsx, apanel.d.ts, tsconfig.json
./uninstall.sh [--purge]         # removes binary and man page (and config with --purge)
```
