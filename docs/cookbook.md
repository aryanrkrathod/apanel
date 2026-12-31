# Cookbook

## Compositor keybinds

```ini
# Hyprland
bind = SUPER, Space, exec, apanel toggle launcher
# Sway
bindsym $mod+space exec apanel toggle launcher
```

If your compositor does not find `apanel`, use the full path `~/.local/bin/apanel`.

## Hot corners

The layer behind a window (dimming and click-outside) covers your hot corner.
Turn it off so the corner can toggle the window closed:

```sh
apanel toggle launcher --no-click-outside --dim 0
```

## Two-click confirmation

```tsx
import { signal, exec, close } from "apanel";

export default function Reboot() {
  const armed = signal(false);
  const click = () => {
    if (!armed()) {
      armed(true);
      setTimeout(() => armed(false), 3000);
      return;
    }
    exec("systemctl reboot");
    close(0);
  };
  return () => (
    <button onClick={click} style={{ backgroundColor: armed() ? "danger" : "surface" }}>
      {armed() ? "Sure?" : "Reboot"}
    </button>
  );
}
```

## Volume slider

```tsx
import { signal, exec } from "apanel";

export default function Volume() {
  const vol = signal(50);
  return () => (
    <input
      type="range"
      min={0}
      max={100}
      value={vol()}
      onChange={(e) => {
        vol(e.target.valueAsNumber);
        exec(`wpctl set-volume @DEFAULT_AUDIO_SINK@ ${vol()}%`);
      }}
    />
  );
}
```

## Command output

```tsx
import { command } from "apanel";

export default function Kernel() {
  const kernel = command("uname -r", { initial: "..." });
  return () => <span>{kernel()}</span>;
}
```

## Data from a shell script

```sh
apanel open card.tsx --var title=Audio
echo '{"items":[{"name":"one"}]}' | apanel open list.tsx --stdin-json
```

The values are available as the component's `props`.

## Check and preview without opening a window

```sh
apanel check launcher.tsx
apanel render launcher.tsx /tmp/preview.png --scale 1.25
```

## Ship a layout as one binary

```sh
apanel build launcher.tsx -o my-launcher
./my-launcher toggle
```

Sibling files referenced by string literals in `open("...")` (for example
`open("wifi")`) are auto-bundled into the same executable. A built binary
contains the `apanel` that made it, so rebuild it after upgrading.

## Custom mouse cursor

```tsx
<div style={{ display: "flex", gap: 8, cursor: "grab" }}>
  <span style={{ cursor: "help" }}>Hover for help</span>
  <button style={{ cursor: "not-allowed" }}>Disabled</button>
</div>
```

Requires compositor support for `cursor-shape-v1`.

## Custom knobless slider (overlapping layers)

Setting `color: "transparent"` on a slider hides the default track knob, and a
negative `gap` stacks the interactive slider directly over your custom bar:

```tsx
<div style={{ height: 34, gap: -34 }}>
  <div style={{ height: 34, borderRadius: 12, backgroundColor: "fg/12" }}>
    <div style={{ height: 34, width: Math.round(pct * 2.4), borderRadius: 12, backgroundColor: "accent" }} />
  </div>
  <input
    type="range" min={0} max={100} value={pct}
    style={{ height: 34, color: "transparent", track: "transparent" }}
    onChange={(e) => setPct(e.target.valueAsNumber)}
  />
</div>
```

## PNG icons for app launchers

`apanel` draws PNG images only. Run the helper script (requires `rsvg-convert`
from `librsvg`) to rasterize SVG app icons into `~/.local/share/icons/hicolor/64x64/apps`:

```sh
./examples/make-icons.sh
```

Re-run it after installing new desktop applications.

## Example configuration pointers

- **Notification history**: edit `NOTIF_HISTORY_FILE` at the top of
  `examples/notifications.tsx` (defaults to `~/.local/state/apill/notifications.json`).
  Single dismissals are tracked in `~/.local/state/apill/panel-dismissed.json`.
- **Control centre tiles**: tile order and hidden tiles are saved to
  `~/.config/apanel/control_centre_tiles.json` (see `examples/control_centre_tiles.json`).
- **Keyboard-first Spotlight suite**: copy `examples/keyboard_*.tsx` into
  `~/.config/apanel/` and run `apanel toggle keyboard_launcher`. Switch tabs with
  `Ctrl+1`–`Ctrl+4`. Recent apps are stored in `~/.cache/apanel/recent-apps.json`.
