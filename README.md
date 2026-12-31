# apanel

**Small Wayland Window Panel written in JSX/TSX.**

You write a component, `apanel` opens it as a layer-shell window, handles mouse
and keyboard, and exits. No daemon, no Node, no browser, no GTK: nothing runs
while it is closed. JavaScript runs on an embedded QuickJS engine.

Project status: **feature complete, maintenance only.** Bug reports and small
fixes are welcome.

| Control Centre | App Launcher | Spotlight (keyboard-first) |
| :---: | :---: | :---: |
| ![Control Centre](docs/images/control_centre.png) | ![App Launcher](docs/images/launcher.png) | ![Spotlight](docs/images/spotlight.png) |

## Why apanel?

- **Zero idle cost:** one-shot process — opens on demand, exits when closed, 0 MB resident while hidden.
- **Familiar syntax without React overhead:** JSX/TSX with lightweight signals (`signal`, `derived`, `system`, `command`) instead of hooks or a virtual DOM.
- **Tiny self-contained stack:** Rust + embedded QuickJS + pure-Rust software rendering (`tiny-skia`, `ab_glyph`, `png`). No Node, Electron, GTK, Cairo, or Fontconfig.
- **Single-binary shipping:** `apanel build` compiles your layouts (and sibling `open("...")` targets) to QuickJS bytecode inside one executable.

## Install

Runtime requires a Wayland compositor with `wlr-layer-shell` (Hyprland, Sway,
niri, ...). Optional: `librsvg` (`rsvg-convert`) if you run
`examples/make-icons.sh` to rasterize SVG app icons to PNG.

Build dependencies:

```sh
# Fedora
sudo dnf install gcc pkgconf-pkg-config libxkbcommon-devel

# Arch
sudo pacman -S base-devel libxkbcommon

# Debian / Ubuntu
sudo apt install build-essential pkg-config libxkbcommon-dev
```

You also need Rust (`cargo`, via [rustup.rs](https://rustup.rs) or your distro).

Then build and install:

```sh
./install.sh --with-examples    # installs to /usr/local (asks for sudo if needed)
apanel toggle launcher          # open an example
```

User-local: `./install.sh --prefix ~/.local --with-examples` (no root needed).
Run `./install.sh --help` for all options.

Uninstall with `./uninstall.sh` (keeps your layouts) or `./uninstall.sh --purge`
(deletes `~/.config/apanel` too, after asking).

## Your first window

```sh
apanel init                                   # editor typings + demo.tsx
apanel open ~/.config/apanel/demo.tsx
```

```tsx
import { Window, signal, system, close } from "apanel";

export default function App() {
  const cpu = system("cpu", 0);        // live value, read it with cpu()
  const count = signal(0);             // state: count() reads, count(1) writes

  return () => (                       // return a function so it can re-render
    <Window kind="popup" style={{ width: 340, padding: 18, gap: 10 }}>
      <h2>CPU: {cpu()}%</h2>
      <progress value={cpu()} max={100} />
      <button onClick={() => count((c) => c + 1)}>Clicked {count()} times</button>
      <span style={{ cursor: "help" }}>Hover me</span>
      <button onClick={() => close(0)}>Close</button>
    </Window>
  );
}
```

This is JSX, **not React**: there are no `useState` / `useEffect` hooks. A
component runs once to create its signals, and the function it returns runs again
whenever something changes.

## Mouse cursor

Set `style={{ cursor: "..." }}` on any element or on `<Window>`, using the CSS
names (`pointer`, `text`, `grab`, `not-allowed`, `none`, ...). Without it,
buttons, clickable boxes and sliders show a hand, inputs show an I-beam, and
everything else shows the arrow. Custom cursor images are not supported.
Your compositor needs the `cursor-shape-v1` protocol; without it `apanel` runs
normally and leaves the cursor alone.

## Examples

### Bento suite (mouse-first, `420×710` side panels)

| Layout | What it does | External tools used |
| --- | --- | --- |
| `launcher.tsx` | Application launcher (`drun`) | none (`make-icons.sh` optional for SVG icons) |
| `control_centre.tsx` | Quick settings, reorderable tiles, sliders, media, vitals (`420×696`) | `wpctl`, `brightnessctl`, `playerctl`, `hyprctl`, ... |
| `wifi.tsx` | Wi-Fi picker (saved profiles, hidden join, password entry) | `nmcli` |
| `bluetooth.tsx` | Bluetooth devices (pair, trust, forget, scan, discoverable) | `bluetoothctl` |
| `notifications.tsx` | Notification history (`~/.local/state/apill/notifications.json`) | `apill` (optional, for clear-all) |
| `ui.tsx` | Shared Bento components, palette, icons (`~/.config/apanel/icons/`) | none |

### Spotlight suite (keyboard-first, `580×424` centered popups)

Switch tabs with `Ctrl+1`–`Ctrl+4`.

| Layout | What it does | External tools used |
| --- | --- | --- |
| `keyboard_launcher.tsx` | App launcher with recents (`~/.cache/apanel/recent-apps.json`) | none |
| `keyboard_wifi.tsx` | Wi-Fi switcher (`Ctrl+T` radio, `Ctrl+R` scan, `Ctrl+D` forget) | `nmcli` |
| `keyboard_clipboard.tsx` | Clipboard history front end (`Ctrl+X` clear all) | `apill clipboard` |
| `keyboard_bluetooth.tsx` | Bluetooth switcher (`Ctrl+T` power, `Ctrl+R` scan, `Ctrl+E` trust, `Ctrl+D` remove) | `bluetoothctl` |
| `keyboard_ui.tsx` | Shared Spotlight shell, tab bar, key hints, pywal colors | none |

### Example assets

- `examples/icons/`: PNG icon pack (including `ring-0.png`–`ring-100.png`) used by `ui.tsx`.
- `examples/make-icons.sh`: rasterizes SVG app icons to PNGs in `~/.local/share/icons/hicolor/64x64/apps` (needs `rsvg-convert` from `librsvg`).
- `examples/control_centre_tiles.json`: sample saved tile order/visibility for `control_centre.tsx`.

Note: `./install.sh --with-examples` copies `examples/*.tsx`, `examples/apanel.d.ts`, and
`examples/tsconfig.json` into `~/.config/apanel`. Copy `examples/icons` to
`~/.config/apanel/icons` manually if you use the Bento suite.

## The Rust project

| | |
| --- | --- |
| Language | Rust 2021, plus the vendored QuickJS engine in C |
| Crate | `apanel` 0.1.0, one binary, MIT |
| Wayland | `wayland-client`, `wayland-protocols`, `wayland-protocols-wlr` |
| Drawing | `tiny-skia`, `ab_glyph`, `png` (no Cairo or GTK) |
| Other | `serde_json`, `libc`; `cc` and `pkg-config` at build time |
| System library | `libxkbcommon` |

```sh
cargo build --release      # binary in target/release/apanel
cargo test                 # unit tests
cargo run -- check examples/launcher.tsx
```

`build.rs` compiles QuickJS and `third_party/qjs_shim.c`. The release profile is
tuned for size (`opt-level = "z"`, full LTO, stripped, `panic = "abort"`).
`unsafe` code is used for the QuickJS and xkbcommon bindings, shared memory and
system calls. The code map is in [Maintaining](docs/maintaining.md).

## Documentation

Organized following [Diátaxis](https://diataxis.fr/):

- **Tutorial:** [Write your first window](docs/guide.md) — start here
- **How-to:** [Cookbook](docs/cookbook.md) — keybinds, sliders, icons, and common patterns
- **Reference:** [Reference](docs/reference.md) — commands, elements, styles, functions (`man apanel` for CLI overview)
- **Explanation / internals:** [Maintaining](docs/maintaining.md) — architecture, code map, and how to make changes

## License

`apanel` is released under the [MIT License](LICENSE). The vendored QuickJS
engine is under its own license in [third_party/quickjs/LICENSE](third_party/quickjs/LICENSE).
