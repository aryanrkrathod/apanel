// Shared Spotlight shell: one look, one set of keys, pywal colors.
import { Window, theme, signal, exec, open, close } from "apanel";

const TABS = [
  ["keyboard_launcher", "Apps"],
  ["keyboard_wifi", "Wi-Fi"],
  ["keyboard_clipboard", "Clipboard"],
  ["keyboard_bluetooth", "Bluetooth"],
];

export const ROWS = 6;

export function q(s: string): string {
  return "'" + String(s).replace(/'/g, "'\\''") + "'";
}

/** Run detached; a failure becomes a desktop notification (apill shows it). */
export function run(cmd: string, title: string, failure: string) {
  exec(`{ ${cmd}; } >/dev/null 2>&1 || notify-send -a ${q(title)} ${q(title)} ${q(failure)}`);
}

/** The highlighted item. apanel keeps the list index in props._selected. */
export function current<T>(items: T[], props: any): T | undefined {
  const i = Number(props._selected ?? 0);
  return items[Math.max(0, Math.min(i, items.length - 1))];
}

/** "Press again to confirm" for destructive keys. Call once, during setup. */
export function confirmer() {
  const armed = signal("");
  const ask = (id: string, action: () => void) => {
    if (armed() === id) {
      armed("");
      action();
      return;
    }
    armed(id);
    setTimeout(() => { if (armed() === id) armed(""); }, 3000);
  };
  return { armed, ask };
}

/** A short status line that clears itself. Call once, during setup. */
export function flasher() {
  const msg = signal("");
  const flash = (text: string, ms = 3500) => {
    msg(text);
    setTimeout(() => { if (msg() === text) msg(""); }, ms);
  };
  return { msg, flash };
}

function luminance(hex: string): number {
  const n = parseInt(String(hex).slice(1), 16);
  const ch = (v: number) => Math.pow(v / 255, 2.2);
  return 0.2126 * ch((n >> 16) & 255) + 0.7152 * ch((n >> 8) & 255) + 0.0722 * ch(n & 255);
}

/** Whichever of the wal bg/fg reads better on the accent fill. */
function onAccent(c: Record<string, string>): string {
  const ratio = (a: string, b: string) => {
    const x = luminance(a), y = luminance(b);
    return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
  };
  return ratio(c.accent, c.bg) >= ratio(c.accent, c.fg) ? "bg" : "fg";
}

export interface Row {
  id: string;
  title: string;
  sub?: string;
  icon?: string;   // image name or path
  glyph?: string;  // 1-3 characters, used when there is no icon
  swatch?: string; // a color to preview
  live?: boolean;  // connected / current
  accessory?: string;
}

function ListRow({ row, selected, ink, onClick }: {
  row: Row; selected: boolean; ink: string; onClick: () => void;
}) {
  const main = selected ? ink : "fg";
  const soft = selected ? ink + "/75" : "fg/50";
  return (
    <button
      id={row.id}
      selected={selected}
      bg={selected ? "accent" : "transparent"}
      selectedBg="accent"
      hoverBg={selected ? "accent" : "fg/8"}
      style={{ display: "flex", flexDirection: "row", alignItems: "center", gap: 9,
               borderRadius: 9, padding: "4px 8px" }}
      onClick={onClick}
    >
      {row.icon ? (
        <img src={row.icon} size={28} />
      ) : (
        <div style={{ width: 30, borderRadius: 7, padding: "8px 0",
                      backgroundColor: row.swatch ?? (selected ? ink + "/20" : row.live ? "accent/30" : "fg/10") }}>
          <span style={{ fontSize: 10, fontWeight: "700", color: main, textAlign: "center" }}>
            {row.swatch ? "" : row.glyph ?? row.title.slice(0, 1).toUpperCase()}
          </span>
        </div>
      )}
      <div style={{ gap: 1, flexGrow: 1 }}>
        <span style={{ fontSize: 12, fontWeight: "500", color: main }} ellipsize>{row.title}</span>
        {row.sub ? <span style={{ fontSize: 9.5, color: soft }} ellipsize>{row.sub}</span> : null}
      </div>
      {row.accessory ? (
        <span style={{ fontSize: 11, color: soft, width: 100, textAlign: "right" }}>{row.accessory}</span>
      ) : null}
    </button>
  );
}

export function Shell(p: {
  tab: string;
  value: string;
  placeholder: string;
  onInput: (v: string) => void;
  onSubmit?: (v: string) => void;
  rows: Row[];
  onPick: (id: string) => void;
  empty: string;
  status?: string;
  alert?: boolean;
  hints: string;
  body?: any; // replaces the list (password entry)
  onKey?: (key: string, ctrl: boolean) => void;
}) {
  const colors = theme({ pywal: true }) as any;
  const ink = onAccent(colors);

  const onKeyDown = (e: any) => {
    const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    const n = e.ctrlKey ? Number(key) : 0;
    if (n >= 1 && n <= TABS.length) {
      if (TABS[n - 1][0] !== p.tab) open(TABS[n - 1][0]);
      return;
    }
    p.onKey?.(key, e.ctrlKey);
  };

  return (
    <Window
      kind="popup" anchor="center" name="spotlight" focus="exclusive" slide={0} dim={0.2} blur
      onKeyDown={onKeyDown}
      style={{ width: 580, height: 424, padding: 10, gap: 6, borderRadius: 18,
               backgroundColor: "bg/86", border: "1px solid fg/18" }}
    >
      <input
        var="query" autoFocus value={p.value} placeholder={p.placeholder}
        style={{ height: 36, fontSize: 16, backgroundColor: "transparent",
                 borderColor: "transparent", focusBorder: "transparent",
                 color: "fg", muted: "fg/40" }}
        onChange={(e) => p.onInput(e.target.value)}
        onSubmit={p.onSubmit ? (e) => p.onSubmit!(e.target.value) : undefined}
      />
      <hr />
      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
        {TABS.map(([id, label]) => (
          <button
            style={{ width: 78, padding: "4px 0", borderRadius: 13, fontSize: 11,
                     fontWeight: "600", color: id === p.tab ? "fg" : "fg/55",
                     backgroundColor: id === p.tab ? "fg/16" : "transparent" }}
            hoverBg="fg/12"
            onClick={() => { if (id !== p.tab) open(id); }}
          >
            {label}
          </button>
        ))}
        <span style={{ fontSize: 11, flexGrow: 1, textAlign: "right",
                       color: p.alert ? "danger" : "fg/55" }} ellipsize>
          {p.status ?? ""}
        </span>
      </div>

      {p.body ? p.body : p.rows.length === 0 ? (
        <div style={{ padding: 18 }}>
          <span style={{ fontSize: 13, color: "fg/50", textAlign: "center" }}>{p.empty}</span>
        </div>
      ) : (
        <select items={p.rows} max={ROWS} gap={2} onSelect={(r: Row) => r && p.onPick(r.id)}>
          {(row: Row, selected: boolean) => (
            <ListRow row={row} selected={selected} ink={ink} onClick={() => p.onPick(row.id)} />
          )}
        </select>
      )}

      <spacer style={{ flexGrow: 1 }} />
      <hr />
      <div style={{ display: "flex", gap: 8 }}>
        <span style={{ fontSize: 10.5, color: "fg/45", flexGrow: 1 }} ellipsize>{p.hints}</span>
        <span style={{ fontSize: 10.5, color: "fg/45" }}>Ctrl+1–4 switch    Esc close</span>
      </div>
    </Window>
  );
}
