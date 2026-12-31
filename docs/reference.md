# Reference

## Commands

| Command | Purpose |
| --- | --- |
| `apanel open <name\|file.tsx[:Component]>` | Open a window. `open` may be omitted |
| `apanel toggle <name\|file.tsx[:Component]>` | Close it if open, otherwise open it |
| `apanel pick` | dmenu mode: choose one of the lines on stdin |
| `apanel run <script> [args...]` | Let a script drive the window (JSON lines) |
| `apanel build <file.tsx> [more...] [-o out]` | Compile into a standalone binary (auto-bundles sibling `open("...")` targets) |
| `apanel render <file.tsx> <out.png>` | Draw to a PNG without a compositor |
| `apanel check <file.tsx>` | Validate a layout |
| `apanel init [dir]` | Write `apanel.d.ts`, `tsconfig.json`, `demo.tsx` |
| `apanel types` | Print the TypeScript definitions |
| `apanel list-sources` | List the `system()` names |

A bare name such as `launcher` means `~/.config/apanel/launcher.tsx` (or
`.jsx`, `.ts`, `.js`). Exit codes: `0` success, `1` dismissed, `2` error.

Data: `--var key=value`, `--var-json key=<json>`, `--stdin-json`. These arrive as
component props. `apanel --help` lists the window options (`--kind`, `--anchor`,
`--width`, `--dim`, `--blur`, `--bench`, ...).

## State and rendering

```tsx
export default function App(props: { title?: string }) {
  const open = signal(false);          // setup: runs once
  return () => (                       // render: runs on every change
    <div>
      <button onClick={() => open(!open())}>{props.title ?? "Toggle"}</button>
      {open() && <span>Visible</span>}
    </div>
  );
}
```

If you return JSX directly instead of a function, the whole component runs again
on each render and its signals are recreated.

## Functions

| Function | Description |
| --- | --- |
| `signal(initial)` | State. `s()` reads, `s(next)`, `s(prev => next)` or `s.set(next)` writes |
| `derived(fn)` | Computed value |
| `system(name, fallback?)` | Built-in system value; returns an accessor |
| `command(cmd, opts?)` | Output of `sh -c cmd`, in the background. Options: `every`, `parse` (`text`, `number`, `json`, `lines`), `path`, `initial` |
| `theme(tokens?)` | Override colors; `{ pywal: true }` loads `~/.cache/wal/colors.json` |
| `exec(cmd)` / `sh(cmd)` | Run a command, detached |
| `print(value)` | Write a line to stdout |
| `close(value?)` / `exit(value?)` | Number: exit code. String: print it and exit 0. Nothing: exit 1 |
| `open(target)` | Open another layout in place of this one |
| `readFile(path)` / `writeFile(path, text)` | Small text files; `~/` works |
| `fuzzyFilter(items, query, fields?)` | Fuzzy search |

`setTimeout`, `setInterval` and `console.log` also work.

`system()` names and tick rates:

- **1s tick**: `time_sec`, `cpu`, `mem`, `mem_used_gb`, `mem_total_gb`, `swap_used_gb`,
  `swap_total_gb`, `net_down`, `net_up`, `net_down_str`, `net_up_str`, `load`.
- **3s tick**: `time`, `uptime`, `battery`, `battery_status`, `battery_eta`, `temp`,
  `top_mem`, `top_mem_str`.
- **10s tick**: `disk`, `disk_used_gb`, `disk_total_gb`.
- **Date / static**: `date`, `date_long`, `weekday` (updated on the active tick loop).
- **One-shot lazy scan**: `drun` (installed desktop applications; scanned once, no timer).

The loop runs at the fastest interval needed by the sources your component reads.

## Elements

| Element | Notes |
| --- | --- |
| `div`, `section`, `header`, `footer`, `main`, `nav`, `aside`, `article`, `ul`, `ol`, `li`, `form`, `box` | Containers, stacked vertically by default. Clickable if given `onClick`, `onRightClick`/`onContextMenu`, or `onMiddleClick` (defaults cursor to `pointer`). Unknown tags with children also act as boxes |
| `span`, `p`, `label`, `h1`–`h4`, `strong`, `b`, `em`, `code`, `small`, `text` | Text. Defaults: `h1` 24/700, `h2` 19/700, `h3` 16/600, `h4` 14/600, `strong`/`b` 13/700, `small` 11/400/`muted`, others 13/400/`fg`. Supports `ellipsize` and `markup` (basic `<b>` and `&amp;` `&lt;` `&gt;` `&quot;` `&apos;` `&nbsp;`) |
| `button` | `onClick`, `onRightClick`/`onContextMenu`, `onMiddleClick`; `selected` |
| `input` | Plain text field (`type="text"` or `"search"`, no password masking): `value`, `defaultValue`, `placeholder`, `onChange(e)`, `onSubmit(e)`, `autoFocus` |
| `input type="range"`, `slider` | `min` (0), `max` (100), `step` (1), `value`, `height` (6), `color`/`accentColor`, `track`/`backgroundColor`, `onChange(e)`. Setting `color: "transparent"` hides the knob so you can draw a custom track/fill behind it |
| `progress`, `bar` | `value`, `min` (0), `max` (100), `height` (6), `width`, `color`/`accentColor`, `track`/`backgroundColor`, `borderRadius` |
| `select` | Scrolling list: `items`, `filter`, `fields`, `max`/`maxVisible`, `gap`, `onSelect`, render-prop child `(item, selected) => ...`. Mouse wheel scrolls the viewport independently of selection (with a 4 px right-side scrollbar when overflowing). `Up`/`Down`/`Tab`/`PageUp`/`PageDown`/`Home`/`End`/`Ctrl+P/K/N/J` move selection and follow with the viewport |
| `img`, `image` | **PNG only** (`file://` stripped, `~/` expanded, icon name lookup across `/usr/share/pixmaps`, `hicolor` dirs in `$XDG_DATA_DIRS`, Flatpak, and Nix). Props: `src`, `size`/`width`/`height` (24), `tint`/`color`. Missing icons fall back to a rounded square with the first alphanumeric character |
| `hr`, `spacer` | Divider (`hr`: `borderColor`/`backgroundColor`/`color`, `height`/`size`) or gap (`spacer`: `size`/`height`/`width`, `line`, `color`, `flexGrow`) |

## Styles

- Layout: `display: "flex"` (makes a row), `flexDirection`, `justifyContent`
  (`space-between` when no child has `flexGrow > 0`, and `flex-end`/`end`),
  `flexGrow` / `flex`, `gap` (**negative values are allowed** to overlap layers),
  `width`, `height`, `padding` (also `paddingTop`, `paddingRight`, `paddingBottom`,
  `paddingLeft`, `paddingHorizontal`/`paddingInline`, `paddingVertical`/`paddingBlock`).
- Box: `backgroundColor`, `border: "1px solid border"`, `borderColor`,
  `borderWidth`, `borderRadius`, `opacity`. Note: `opacity` multiplies only the
  box `backgroundColor` alpha or a text element's `color` alpha — it does not
  apply group opacity to a box's children.
- Text: `fontSize`, `fontWeight`, `color`, `textAlign`, `textOverflow: "ellipsis"`.
- Button states: `hoverBg`, `pressBg`, `selectedBg`.
- Pointer: `cursor` (see below).

Only the properties above do something; other CSS is ignored.

Colors: `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, or a theme name
(`bg`, `surface`, `border`, `fg`, `muted`, `accent`, `track`, `ok`, `warn`,
`danger`, and `color0`–`color15` with pywal). Add opacity as `accent/25`.

Fonts: set `APANEL_FONT=/path/to/font.ttf` to override the default (no Fontconfig).

### `cursor`

`default`, `pointer`, `text`, `vertical-text`, `none`, `help`, `context-menu`,
`progress`, `wait`, `cell`, `crosshair`, `alias`, `copy`, `move`, `no-drop`,
`not-allowed`, `grab`, `grabbing`, `all-scroll`, `zoom-in`, `zoom-out`, and the
`*-resize` names. `auto` or an unknown name keeps the element's default.
Children inherit the cursor unless they have their own.

## `<Window>`

| Prop | Values |
| --- | --- |
| `name` | Instance lock name override for `toggle` / `open` |
| `kind` | `popup` (default), `panel`, `corner` |
| `edge` | `left`, `right`, `top`, `bottom` |
| `anchor` | `center`, `top-left`, `bottom-right`, ... |
| `layer` | `background`, `bottom`, `top`, `overlay` |
| `width`, `height` | pixels, `"33%"`, `"auto"` (also in `style`) |
| `margin`, `exclusive`, `output` | Placement |
| `focus` | `none`, `on-demand`, `exclusive` |
| `dim` | Background dimming, 0 to 1 |
| `clickOutside` | Close on outside click (default true) |
| `slide` | Slide-in duration in ms |
| `blur` | Background blur (`ext-background-effect-v1`), if the compositor supports it |
| `cornerStyle`, `alpha`, `color` | Corner-window appearance (`gradient`/`solid`, opacity, accent color) |
| `onKeyDown` | `(e) => ...` with `{ key, ctrlKey }` (`key` is the XKB keysym name; first handler found wins) |

## `apanel pick`

Each stdin line is `label[<TAB>icon[<TAB>sub[<TAB>id]]]`.

```sh
choice=$(printf 'Lock\nReboot\n' | apanel pick --prompt "Power")
```

Options: `--prompt <text>`, `--lines <n>`, `--layout <file.tsx>`.

## `apanel run` protocol

One JSON object per line. The script writes to stdout:

```json
{"op":"layout","file":"menu.tsx","window":"Power"}
{"op":"layout","tsx":"export default () => <span>Hi</span>"}
{"op":"set","var":"title","value":"Hello"}
{"op":"set","vars":{"a":1,"b":2}}
{"op":"close","result":"done"}
```

and reads from stdin:

```json
{"ev":"click","id":"ok"}
{"ev":"change","id":"volume","value":40}
{"ev":"select","id":"row-2","value":"..."}
{"ev":"key","key":"Return"}
```
