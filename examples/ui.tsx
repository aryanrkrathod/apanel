import { Window, theme, signal, command, exec } from "apanel";

// iOS style: grouped cards, round icon discs, thick sliders, switches.
// Icons and rings are PNG files tinted with your theme colors.

// Window opacity. Lower shows more of the blurred wallpaper.
const GLASS = "bg/72";

export const BENTO_WIDTH = 420;
export const BENTO_HEIGHT = 710;
const PAD = 18;
/** Usable width inside the window. */
export const INNER = BENTO_WIDTH - PAD * 2;

export const icon = (name: string) => `~/.config/apanel/icons/${name}.png`;

/** Blends two #rrggbb colors. Opaque colors let shapes be layered without seams. */
function mix(a: string, b: string, t: number) {
  const part = (i: number) => {
    const x = parseInt(a.slice(i, i + 2), 16);
    const y = parseInt(b.slice(i, i + 2), 16);
    return Math.round(x + (y - x) * t).toString(16).padStart(2, "0");
  };
  return "#" + part(1) + part(3) + part(5);
}

export function palette() {
  const c = theme({ pywal: true });
  // card/raised are glass; solid ones are for lists, whose layers overlap.
  return { card: "fg/8", raised: "fg/13", solid: mix(c.bg, c.fg, 0.07), solidRaised: mix(c.bg, c.fg, 0.12) };
}

export function healthColor(pct: number) {
  if (pct >= 90) return "danger";
  if (pct >= 75) return "warn";
  return "accent";
}

export function BentoWindow({
  name,
  slide = 0,
  onKeyDown,
  height = BENTO_HEIGHT,
  children,
}: {
  name: string;
  height?: number;
  slide?: number;
  onKeyDown?: (e: any) => void;
  children?: any;
}) {
  theme({ pywal: true });
  return (
    <Window
      kind="popup"
      name={name}
      onKeyDown={onKeyDown}
      anchor="top-left"
      margin="14"
      slide={slide}
      dim={0.25}
      blur
      style={{ width: BENTO_WIDTH, height, padding: PAD, gap: 8, borderRadius: 28, backgroundColor: GLASS, border: "1px solid fg/14" }}
    >
      {children}
    </Window>
  );
}

/** Rounded button. `primary` is filled with the accent color. */
export function Pill({
  label,
  primary = false,
  width,
  height = 36,
  onClick,
}: {
  label: string;
  primary?: boolean;
  width?: number;
  height?: number;
  onClick: () => void;
}) {
  return (
    <div style={{ display: "flex", height, ...(width ? { width } : {}) }}>
      <button
        style={{ backgroundColor: primary ? "accent" : "fg/10", color: primary ? "bg" : "fg", fontSize: 12, fontWeight: "600", borderRadius: 14, padding: 0, flexGrow: 1 }}
        hoverBg={primary ? "accent/85" : "fg/18"}
        onClick={onClick}
      >
        {label}
      </button>
    </div>
  );
}

/** Round disc holding an icon (40 px). */
export function Disc({ name, on }: { name: string; on: boolean }) {
  return (
    <div style={{ width: 40, height: 40, borderRadius: 20, backgroundColor: on ? "accent" : "fg/10", paddingTop: 10 }}>
      <img src={icon(name)} size={20} style={{ color: on ? "bg" : "fg" }} />
    </div>
  );
}

/** Control Centre tile. */
export function Tile({
  glyph,
  title,
  sub,
  on,
  faded = false,
  onClick,
}: {
  glyph: string;
  title: string;
  sub: string;
  on: boolean;
  faded?: boolean;
  onClick: () => void;
}) {
  const c = palette();
  return (
    <button
      style={{ display: "flex", backgroundColor: faded ? "fg/2" : c.card, borderRadius: 20, padding: "8px 10px", gap: 10, flexGrow: 1 }}
      hoverBg={c.raised}
      pressBg="fg/18"
      onClick={onClick}
    >
      <Disc name={glyph} on={on && !faded} />
      <div style={{ height: 40, gap: 2, flexGrow: 1, paddingTop: 3 }}>
        <span style={{ fontSize: 12.5, fontWeight: "600", color: faded ? "fg/40" : "fg" }} ellipsize>{title}</span>
        <span style={{ fontSize: 10.5, color: "fg/50" }} ellipsize>{sub}</span>
      </div>
    </button>
  );
}

/** Button that is only an icon. */
export function IconButton({
  name,
  width = 40,
  disc = false,
  onClick,
}: {
  name: string;
  width?: number;
  disc?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      style={{ width, backgroundColor: disc ? "fg/10" : "none", borderRadius: 22, padding: "12px 0" }}
      hoverBg="fg/18"
      onClick={onClick}
    >
      <img src={icon(name)} size={20} style={{ color: "fg" }} />
    </button>
  );
}

/**
 * Thick slider. A negative gap stacks the layers on one spot: track, fill,
 * icon, then an invisible native slider that takes drag and scroll wheel.
 */
export function BigSlider({
  glyph,
  value,
  min = 0,
  max = 100,
  step = 1,
  color = "accent",
  onIconClick,
  onChange,
}: {
  glyph: string;
  value: number;
  min?: number;
  max?: number;
  step?: number;
  color?: string;
  onIconClick?: () => void;
  onChange: (value: number) => void;
}) {
  const c = palette();
  const h = 44;
  const r = 16;
  const pct = Math.min(1, Math.max(0, (value - min) / (max - min)));
  const fill = Math.round(INNER * pct);
  const full = fill > INNER - r;
  return (
    <div style={{ gap: -h }}>
      <div style={{ height: h, backgroundColor: c.card, borderRadius: r }} />
      <div style={{ display: "flex", height: h, gap: 0 }}>
        <div style={{ width: full ? fill : Math.min(fill, r * 2), backgroundColor: color, borderRadius: r }} />
      </div>
      <div style={{ display: "flex", height: h, gap: 0 }}>
        <div style={{ width: r }} />
        <div style={{ width: full ? 0 : Math.max(0, fill - r), backgroundColor: color }} />
      </div>
      <div style={{ display: "flex", height: h, gap: 0 }}>
        <div style={{ width: 48, paddingTop: 12 }}>
          <img src={icon(glyph)} size={20} style={{ color: fill > 36 ? "bg" : "fg" }} />
        </div>
      </div>
      <div style={{ display: "flex", height: h }}>
        <input
          type="range"
          min={min}
          max={max}
          step={step}
          value={value}
          style={{ height: 4, color: "transparent", backgroundColor: "transparent", flexGrow: 1 }}
          onChange={(e) => onChange(Number(e.target.value))}
        />
      </div>
      {onIconClick ? (
        <div style={{ display: "flex", height: h }}>
          <button style={{ width: 48, backgroundColor: "none", borderRadius: r, padding: 0 }} hoverBg="fg/14" onClick={onIconClick} />
        </div>
      ) : null}
    </div>
  );
}

/** Ring gauge card. */
export function Ring({
  label,
  value,
  note,
  pct,
}: {
  label: string;
  value: string;
  note: string;
  pct: number;
}) {
  const c = palette();
  const p = Math.min(100, Math.max(0, Math.round(pct || 0)));
  return (
    <div style={{ display: "flex", flexGrow: 1, height: 60, backgroundColor: c.card, borderRadius: 18, padding: 7, gap: 6 }}>
      <img src={icon(`ring-${p}`)} size={40} style={{ color: healthColor(p) }} />
      <div style={{ flexGrow: 1, gap: 0 }}>
        <span style={{ fontSize: 9, fontWeight: "700", color: "fg/50" }} ellipsize>{label}</span>
        <span style={{ fontSize: 13, fontWeight: "700", color: "fg" }} ellipsize>{value}</span>
        <span style={{ fontSize: 9, color: "fg/50" }} ellipsize>{note}</span>
      </div>
    </div>
  );
}

/** iOS on/off switch. */
export function Switch({ on, onClick }: { on: boolean; onClick: () => void }) {
  return (
    <div style={{ width: 54, gap: 0 }}>
      <div style={{ height: 6 }} />
      <div style={{ display: "flex", height: 32 }}>
        <button
          style={{ display: "flex", backgroundColor: on ? "accent" : "fg/18", borderRadius: 16, padding: 3, gap: 0, flexGrow: 1 }}
          hoverBg={on ? "accent/85" : "fg/26"}
          onClick={onClick}
        >
          {on ? <div style={{ flexGrow: 1 }} /> : null}
          <div style={{ width: 26, height: 26, borderRadius: 13, backgroundColor: "#ffffff" }} />
          {on ? null : <div style={{ flexGrow: 1 }} />}
        </button>
      </div>
    </div>
  );
}

/** Large title with a back chevron and an optional control. */
export function NavHeader({ title, onBack, right }: { title: string; onBack: () => void; right?: any }) {
  return (
    <div style={{ display: "flex", gap: 6, height: 44 }}>
      <button style={{ width: 28, backgroundColor: "none", color: "accent", fontSize: 30, borderRadius: 10, padding: 0 }} hoverBg="fg/10" onClick={onBack}>
        ‹
      </button>
      <span style={{ fontSize: 25, fontWeight: "700", color: "fg", flexGrow: 1 }} ellipsize>{title}</span>
      {right}
    </div>
  );
}

/** Small grey caption above a group. Status messages appear here. */
export function Caption({ text, color = "fg/45" }: { text: string; color?: string }) {
  return (
    <div style={{ height: 18, paddingLeft: 14 }}>
      <span style={{ fontSize: 10.5, fontWeight: "600", color }} ellipsize>{text}</span>
    </div>
  );
}

export function SearchField({
  value,
  placeholder,
  onChange,
}: {
  value: string;
  placeholder: string;
  onChange: (value: string) => void;
}) {
  const c = palette();
  return (
    <input
      var="query"
      value={value}
      placeholder={placeholder}
      autoFocus
      style={{ height: 38, borderRadius: 14, backgroundColor: c.card, borderColor: c.card, focusBorder: "accent", color: "fg", muted: "fg/40" }}
      onChange={(e) => onChange(e.target.value)}
    />
  );
}

/** One slice of a grouped card: only the group's outer corners are rounded. */
export function Segment({
  height,
  first,
  last,
  open = false,
  children,
}: {
  height: number;
  first: boolean;
  last: boolean;
  open?: boolean;
  children?: any;
}) {
  const c = palette();
  // Translucent layers would darken where they overlap, so each row is its own card.
  return (
    <div style={{ gap: -height }}>
      <div style={{ height, gap: 0 }}>
        <div style={{ height: height - 3, backgroundColor: open ? c.raised : c.card, borderRadius: 14 }} />
      </div>
      <div style={{ height, gap: 0 }}>{children}</div>
    </div>
  );
}

/** Title + subtitle row (51 px) with a trailing mark or button. */
export function Row({
  id,
  img,
  title,
  sub,
  trail,
  trailColor = "accent",
  imgSize = 28,
  selected = false,
  onClick,
  onRightClick,
  onDismiss,
}: {
  id: string;
  img?: string;
  imgSize?: number;
  title: string;
  sub?: string;
  trail?: string;
  trailColor?: string;
  selected?: boolean;
  onClick: () => void;
  onRightClick?: () => void;
  onDismiss?: () => void;
}) {
  return (
    <div style={{ display: "flex", height: 51, gap: 0 }}>
      <button
        id={id}
        style={{ display: "flex", backgroundColor: selected ? "fg/5" : "none", borderRadius: 16, padding: "0 14px", gap: 10, flexGrow: 1 }}
        hoverBg="fg/9"
        onClick={onClick}
        onRightClick={onRightClick}
      >
        {img ? <img src={img} size={imgSize} /> : null}
        <div style={{ height: 51, flexGrow: 1, gap: 1, paddingTop: sub ? 9 : 0 }}>
          <span style={{ fontSize: 13, fontWeight: "600", color: "fg", ...(sub ? {} : { flexGrow: 1 }) }} ellipsize>{title}</span>
          {sub ? <span style={{ fontSize: 10.5, color: "fg/50" }} ellipsize>{sub}</span> : null}
        </div>
        {trail ? <span style={{ fontSize: trail.length > 2 ? 12 : 16, color: trailColor, width: 44, textAlign: "right" }}>{trail}</span> : null}
      </button>
      {onDismiss ? (
        <button style={{ width: 44, backgroundColor: "none", color: "accent", fontSize: 18, borderRadius: 14, padding: 0 }} hoverBg="fg/12" onClick={onDismiss}>
          ×
        </button>
      ) : null}
    </div>
  );
}

/** Bottom bar of text buttons. */
export function ActionBar({ children }: { children?: any }) {
  const c = palette();
  return (
    <div style={{ display: "flex", height: 48, backgroundColor: c.card, borderRadius: 18, padding: 4, gap: 4 }}>{children}</div>
  );
}

export function BarButton({ label, on = false, onClick }: { label: string; on?: boolean; onClick: () => void }) {
  return (
    <button
      style={{ flexGrow: 1, backgroundColor: on ? "accent" : "none", color: on ? "bg" : "accent", fontSize: 12, fontWeight: "600", borderRadius: 14, padding: 0 }}
      hoverBg={on ? "accent/85" : "fg/10"}
      onClick={onClick}
    >
      {label}
    </button>
  );
}

export function EmptyNote({ message }: { message: string }) {
  const c = palette();
  return (
    <div style={{ backgroundColor: c.card, borderRadius: 18, padding: 20 }}>
      <span style={{ fontSize: 12, color: "fg/55", textAlign: "center" }}>{message}</span>
    </div>
  );
}

// apanel's transpiler cannot strip a type containing ";" inside <...>, so name it.
interface PendingRun {
  id: string;
  busy: string;
}

/**
 * Runs a slow shell command and reports whether it really worked.
 * `exec` cannot return output, so the command writes its result to a small file
 * that the panel reads every second. Call this once, in a panel's setup.
 */
export function createReporter(tag: string) {
  const file = `"\${XDG_RUNTIME_DIR:-/tmp}/apanel-${tag}.result"`;
  const result = command(`cat ${file} 2>/dev/null`, { every: "1s", initial: "" });
  const pending = signal<PendingRun | null>(null);

  const run = (cmd: string, busy: string, done: string) => {
      const id = String(Date.now());
      pending({ id, busy });
      const ok = done.split("'").join(" ").split("|").join(" ").split("\n").join(" ");
      exec(
        `export LC_ALL=C; if out=$( { ${cmd}; } 2>&1 ) && ! printf %s "$out" | grep -q "Failed to"; ` +
          `then echo '${id}|ok|${ok}' > ${file}; ` +
          `else printf '${id}|err|%s\\n' "$(printf %s "$out" | grep -E 'Error|Failed' | tail -n1)" > ${file}; fi`
      );
  };

  /** Text for the header, or null when nothing has been started. */
  const text = () => {
      const p = pending();
      if (!p) return null;
      const [id, state, ...rest] = String(result()).trim().split("|");
      if (id !== p.id) return p.busy;
      const msg = rest.join("|");
      return state === "ok" ? msg : `Failed: ${msg.replace(/^Error: /, "") || "unknown error"}`;
  };

  return { run, text };
}

/** Height left for the list: window minus header, search, caption, bar and gaps. */
const LIST_SPACE = BENTO_HEIGHT - 224;
const ROW_PITCH = 52;

/**
 * How many list rows fit. apanel cannot measure from a script.
 * `extra` is the height that opened rows and group captions take.
 */
export function listRows(extra = 0) {
  return Math.max(3, Math.floor((LIST_SPACE - extra) / ROW_PITCH));
}
