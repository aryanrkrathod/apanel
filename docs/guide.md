# Write your first window

If you know HTML, JavaScript and CSS, this page is all you need.

## 1. Create and open it

```sh
apanel init                          # once: editor autocomplete
$EDITOR ~/.config/apanel/hello.tsx   # write your window
apanel open hello                    # show it (Esc closes)
apanel toggle hello                  # open or close, for keybinds and hot corners
```

The smallest window:

```tsx
export default function Hello() {
  return <div>Hello!</div>;
}
```

A window is a file that `export default`s a function returning JSX.

## 2. Choose where it appears

Wrap everything in `<Window>`. Without it you get a centered popup.

```tsx
import { Window } from "apanel";

export default function Hello() {
  return (
    <Window anchor="top-right" margin="12" style={{ width: 300, padding: 16, gap: 8 }}>
      <h2>Hello</h2>
      <span>Top right corner of the screen.</span>
    </Window>
  );
}
```

| You want | Write |
| --- | --- |
| Centered popup | `<Window>` |
| Popup in a corner | `<Window anchor="top-left" margin="14">` |
| Side panel | `<Window kind="panel" edge="right">` |
| No dimming, no close on outside click | `<Window dim={0} clickOutside={false}>` |

## 3. Make it change

```tsx
import { Window, signal } from "apanel";

export default function Counter() {
  const count = signal(0);             // 1. state, created once

  return () => (                       // 2. return a FUNCTION that returns JSX
    <Window style={{ width: 300, padding: 16, gap: 8 }}>
      {/* 3. read with count() */}
      <h2>Count: {count()}</h2>
      <button onClick={() => count(count() + 1)}>Add one</button>
    </Window>
  );
}
```

Three rules:

1. `const x = signal(value)` creates state. `x()` reads it, `x(newValue)` writes it.
2. If anything on screen changes, return `() => (...)`, not the JSX itself.
3. Create signals in the **default export** (or at the top of the file), never in
   a child component. Child components run again on every update, so their
   signals would reset.

## 4. A complete example

Text input, filtered list, live system value and a shell command.

```tsx
import { Window, signal, system, command, exec, close } from "apanel";

const APPS = ["firefox", "foot", "thunar"];

function Row({ name }: { name: string }) {
  return (
    <button onClick={() => { exec(name); close(0); }}>{name}</button>
  );
}

export default function Run() {
  const query = signal("");
  const time = system("time", "--:--");
  const host = command("uname -n", { initial: "..." });

  return () => (
    <Window style={{ width: 360, padding: 16, gap: 8 }}>
      <div style={{ display: "flex", justifyContent: "space-between" }}>
        <strong>{host()}</strong>
        <span>{time()}</span>
      </div>
      <input
        autoFocus
        placeholder="Search..."
        value={query()}
        onChange={(e) => query(e.target.value)}
      />
      {APPS.filter((a) => a.includes(query())).map((a) => <Row name={a} />)}
    </Window>
  );
}
```

## 5. What works exactly like JSX

- `{expression}`, `{cond && <p/>}`, `{a ? <x/> : <y/>}`, `list.map(...)`
- Components, props, `children`, fragments `<>...</>`, `{...spread}`
- `style={{ ... }}` objects
- `onClick`, `onChange` with `e.target.value`
- Normal JavaScript and TypeScript types, `setTimeout`, `setInterval`, `Date`, `JSON`
- `import` from your own files (`./ui.tsx`)

## 6. What is different

| In React / the browser | In apanel |
| --- | --- |
| `useState`, `useEffect`, other hooks | `signal()`, `derived()`, `setInterval` |
| `onClick={(e) => ...}` | Click handlers get no event object |
| `className`, CSS files, `:hover` | Inline `style` only; buttons have `hoverBg`, `pressBg` |
| `color` / `fontSize` inherited from a `div` | Set them on the text itself (a `button` does pass them to its label) |
| `opacity` on a container `div` | Multiplies only that box's background alpha (or text color alpha), not child elements |
| `alignItems`, `justifyContent: "center"` | Not supported. Center text with `textAlign: "center"` (`space-between` and `flex-end` work on boxes) |
| Element `margin`, `%` sizes | Use `gap` and `padding` (negative `gap` overlaps layers); sizes are pixels (`%` works on `<Window>`) |
| `<b>`, `<em>`, `<code>` | Accepted as standalone text tags (or put them in a flex row). Set `markup` for inline `<b>` inside one text node |
| `onClick` on a `span` | Use a `button` or a `div` (supports `onRightClick`/`onContextMenu` and `onMiddleClick`) |
| `checkbox`, `password` inputs | Only text and `range`. A password type is **not** hidden |
| SVG images | PNG only (`examples/make-icons.sh` converts SVG app icons to PNGs) |
| `document`, `window`, `fetch`, DOM refs | Not available. Use `command("curl ...")` |
| `import` from npm | Only `"apanel"` and relative files |
| TypeScript `enum`, `namespace` | Not supported. Use objects or union types |

CSS that is not listed in the [reference](reference.md#styles) is ignored silently.

## 7. Extras you do not get in plain JSX

| Extra | Use |
| --- | --- |
| `<Window>` | Position, size, dimming |
| `signal`, `derived` | State |
| `system("cpu")` | CPU, memory, battery, time and more |
| `command(cmd, { every: "2s" })` | Live shell output |
| `exec(cmd)` | Run a program |
| `print(text)`, `close(value)` | Return a result to your script |
| `open("other")` | Switch to another window |
| `readFile`, `writeFile`, `fuzzyFilter` | Small helpers |
| `theme({ pywal: true })` | Use your pywal colors |
| `style={{ cursor: "..." }}` | Set mouse pointer shape (`cursor-shape-v1`) |
| `color: "transparent"` on `<slider>` | Hide the default knob to draw custom tracks/fills with negative `gap` |
| `<select>` | List with wheel scrolling, scrollbar, and keyboard navigation |
| `onKeyDown` | Handle `{ key, ctrlKey }` shortcuts (`e.key` is the XKB keysym name) |
| `onRightClick`, `onMiddleClick` | More mouse buttons |

## 8. When something is wrong

```sh
apanel check hello                  # errors, with no window
apanel render ~/.config/apanel/hello.tsx /tmp/hello.png   # screenshot to a file
```

`console.log()` prints to the terminal you started `apanel` from.
