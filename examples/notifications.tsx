import { signal, system, readFile, writeFile, fuzzyFilter, exec, open, close } from "apanel";
import { ActionBar, BarButton, BentoWindow, Caption, EmptyNote, NavHeader, Pill, Row, SearchField, Segment, listRows } from "./ui.tsx";

// ── Notification History Config (easy to edit in JSX) ───────────────────────
// Supports JSON (`{ notifications: [...] }` or `[...]`), JSONL (one JSON per line),
// or plain text lines (`App | Title | Body | Time` or plain text).
export const NOTIF_HISTORY_FILE = "~/.local/state/apill/notifications.json";

// apill rewrites its history file from memory and has no "remove one" command,
// so single dismissals are remembered here and filtered out of the list.
const HIDDEN_FILE = "~/.local/state/apill/panel-dismissed.json";

function readHidden(): string[] {
  try {
    const list = JSON.parse(readFile(HIDDEN_FILE) || "[]");
    return Array.isArray(list) ? list : [];
  } catch (_) {
    return [];
  }
}

export interface NotifItem {
  id: string;
  app: string;
  title: string;
  body: string;
  icon: string;
  time: string;
  urgency: number;
  raw?: any;
}

interface ParsedHistory {
  items: NotifItem[];
  shape: "dms" | "array" | "lines";
  rootObj?: Record<string, any>;
}

function formatNotifTime(ts: any): string {
  if (ts === undefined || ts === null || ts === "") return "";
  if (typeof ts === "string" && !/^\d+$/.test(ts.trim())) return ts.trim();
  const n = Number(ts);
  if (!Number.isFinite(n) || n <= 0) return "";
  const ms = n < 1e12 ? n * 1000 : n;
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return "";
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

function stripTags(s: string): string {
  return String(s || "").replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim();
}

function toNotifItem(entry: any, idx: number): NotifItem {
  if (typeof entry === "string") {
    const parts = entry.includes("|")
      ? entry.split("|").map((s) => s.trim())
      : entry.includes("\t")
      ? entry.split("\t").map((s) => s.trim())
      : [entry.trim()];
    if (parts.length >= 3) {
      return {
        id: `line-${idx}`,
        app: parts[0] || "Notification",
        title: parts[1] || parts[0] || "Notification",
        body: parts[2] || "",
        icon: "",
        time: parts[3] || "",
        urgency: 1,
      };
    }
    return {
      id: `line-${idx}`,
      app: "Notification",
      title: parts[0] || "Notification",
      body: parts[1] || "",
      icon: "",
      time: "",
      urgency: 1,
    };
  }
  const app = String(entry.appName || entry.app || entry.application || "Notification").trim();
  const summary = stripTags(String(entry.summary || entry.title || ""));
  const body = stripTags(String(entry.body || entry.message || entry.text || ""));
  const icon = String(entry.image || entry.appIcon || entry.icon || "").trim();
  const time = formatNotifTime(entry.timestamp ?? entry.time ?? entry.date);
  return {
    // apill entries have no id; their position changes as new ones arrive.
    id: String(entry.id ?? entry.sourceNotificationId ?? (entry.timestamp ? `${entry.timestamp}|${app}|${summary}` : idx)),
    app: app || "Notification",
    title: summary || app || "Notification",
    body,
    icon,
    time,
    urgency: Number(entry.urgency ?? 1),
    raw: entry,
  };
}

export function parseNotifHistory(rawText: string | null): ParsedHistory {
  const txt = (rawText || "").trim();
  if (!txt) return { items: [], shape: "dms", rootObj: { notifications: [] } };

  if (txt.startsWith("{") || txt.startsWith("[")) {
    try {
      const parsed = JSON.parse(txt);
      if (Array.isArray(parsed)) {
        return {
          items: parsed.map((e, i) => toNotifItem(e, i)),
          shape: "array",
        };
      }
      if (parsed && typeof parsed === "object") {
        const list = Array.isArray(parsed.notifications)
          ? parsed.notifications
          : Array.isArray(parsed.history)
          ? parsed.history
          : Array.isArray(parsed.data)
          ? parsed.data
          : [];
        return {
          items: list.map((e: any, i: number) => toNotifItem(e, i)),
          shape: "dms",
          rootObj: parsed,
        };
      }
    } catch (_) {}
  }

  const lines = txt.split("\n").map((l) => l.trim()).filter(Boolean);
  const items: NotifItem[] = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (line.startsWith("{")) {
      try {
        items.push(toNotifItem(JSON.parse(line), i));
        continue;
      } catch (_) {}
    }
    items.push(toNotifItem(line, i));
  }
  return { items, shape: "lines" };
}

export function countNotifHistory(filePath = NOTIF_HISTORY_FILE): number {
  const hidden = readHidden();
  return parseNotifHistory(readFile(filePath)).items.filter((n) => !hidden.includes(n.id)).length;
}

function serializeHistory(parsed: ParsedHistory, remaining: NotifItem[]): string {
  if (parsed.shape === "lines") {
    return remaining
      .map((n) => (n.raw ? JSON.stringify(n.raw) : [n.app, n.title, n.body, n.time].join(" | ")))
      .join("\n") + (remaining.length > 0 ? "\n" : "");
  }
  const rawItems = remaining.map((n) => n.raw ?? n);
  if (parsed.shape === "array") {
    return JSON.stringify(rawItems, null, 2) + "\n";
  }
  const root = Object.assign({}, parsed.rootObj || {}, { notifications: rawItems });
  return JSON.stringify(root, null, 2) + "\n";
}

/** apanel text does not wrap, so break a long body into a few lines. */
function wrapText(text: string, width: number, maxLines: number): string[] {
  const lines: string[] = [];
  let line = "";
  for (const word of text.split(" ").filter(Boolean)) {
    if (line && (line + " " + word).length > width) {
      lines.push(line);
      line = word;
    } else {
      line = line ? line + " " + word : word;
    }
  }
  if (line) lines.push(line);
  if (lines.length > maxLines) {
    lines.length = maxLines;
    lines[maxLines - 1] += "…";
  }
  return lines;
}

export default function Notifications(props: { notifications?: any[] }) {
  const time = system("time", "--:--");
  const query = signal("");
  const tick = signal(0);
  const detailItem = signal<NotifItem | null>(null);
  const statusMsg = signal<string | null>(null);
  const clearArmed = signal(false);

  // Refresh file periodically while open (no external subprocess spawned)
  setInterval(() => tick((n) => n + 1), 2000);

  const flashStatus = (msg: string, ms = 2500) => {
    statusMsg(msg);
    setTimeout(() => {
      if (statusMsg() === msg) statusMsg(null);
    }, ms);
  };

  const dismissOne = (item: NotifItem, parsed: ParsedHistory) => {
    // Keep the newest 200 ids; apill's history is capped well below that by default.
    const hidden = readHidden().concat(item.id).slice(-200);
    if (writeFile(HIDDEN_FILE, JSON.stringify(hidden))) {
      if (detailItem()?.id === item.id) detailItem(null);
      tick((n) => n + 1);
      flashStatus(`Dismissed ${item.app}`);
    }
  };

  const clearAll = (parsed: ParsedHistory) => {
    // Empties apill's in-memory copy; the write below covers a stopped daemon.
    exec("apill notifications clear >/dev/null 2>&1");
    writeFile(HIDDEN_FILE, "[]");
    if (writeFile(NOTIF_HISTORY_FILE, serializeHistory(parsed, []))) {
      detailItem(null);
      tick((n) => n + 1);
      flashStatus("Cleared notification history");
    }
  };

  const fileLabel = NOTIF_HISTORY_FILE.split("/").pop() || NOTIF_HISTORY_FILE;

  return () => {
    tick();
    const hasPropOverride = Array.isArray(props.notifications) && props.notifications.length > 0;
    const parsed: ParsedHistory = hasPropOverride
      ? { items: (props.notifications as any[]).map((e, i) => toNotifItem(e, i)), shape: "array" }
      : parseNotifHistory(readFile(NOTIF_HISTORY_FILE));

    const hidden = readHidden();
    parsed.items = parsed.items.filter((n) => !hidden.includes(n.id));

    const q = query();
    const filtered = fuzzyFilter(parsed.items, q, ["title", "body", "app", "time"]);
    const detail = detailItem();
    const status = statusMsg();
    const urgentCount = parsed.items.filter((n) => n.urgency >= 2).length;
    const toggle = (item: NotifItem) => detailItem(detail?.id === item.id ? null : item);
    const opened = detail ? wrapText(detail.body, 56, 4).length * 17 + 46 : 0;

    const clearClick = () => {
      if (!clearArmed()) {
        clearArmed(true);
        setTimeout(() => clearArmed(false), 3000);
        return;
      }
      clearArmed(false);
      clearAll(parsed);
    };

    const notifRow = (item: NotifItem, selected: boolean) => {
      const index = filtered.findIndex((n) => n.id === item.id);
      const isOpen = detail?.id === item.id;
      const lines = isOpen ? wrapText(item.body, 56, 4) : [];
      const meta = `${item.app}${item.time ? ` · ${item.time}` : ""}`;
      return (
        <Segment height={isOpen ? 52 + lines.length * 17 + 46 : 52} first={index === 0} last={index === filtered.length - 1} open={isOpen}>
          <Row
            id={item.id}
            img={item.icon || undefined}
            title={item.title}
            sub={isOpen || !item.body ? meta : `${meta} · ${item.body}`}
            trail={isOpen ? item.time : item.urgency >= 2 ? "●" : undefined}
            trailColor={item.urgency >= 2 ? "danger" : "accent"}
            selected={selected && !isOpen}
            onClick={() => toggle(item)}
            onDismiss={isOpen ? undefined : () => dismissOne(item, parsed)}
          />
          {isOpen ? (
            <div style={{ paddingHorizontal: 14, gap: 0 }}>
              {lines.map((line) => (
                <div style={{ height: 17 }}>
                  <span style={{ fontSize: 11.5, color: "fg/75" }} ellipsize>{line}</span>
                </div>
              ))}
              <div style={{ display: "flex", height: 42, paddingTop: 4, gap: 0 }}>
                <div style={{ flexGrow: 1 }} />
                <Pill label="Dismiss" primary width={96} onClick={() => dismissOne(item, parsed)} />
              </div>
            </div>
          ) : null}
        </Segment>
      );
    };

    return (
      <BentoWindow name="notifications" slide={0}>
        <NavHeader
          title="Notifications"
          onBack={() => open("control_centre")}
          right={
            parsed.items.length > 0 ? (
              <div style={{ width: 80, gap: 0, paddingTop: 6 }}>
                <Pill label={clearArmed() ? "Sure?" : "Clear All"} primary={clearArmed()} height={32} onClick={clearClick} />
              </div>
            ) : null
          }
        />

        <SearchField value={q} placeholder="Search" onChange={(v) => query(v)} />

        <Caption
          text={
            status ??
            (parsed.items.length === 0
              ? `ALL CLEAR · ${time()}`
              : `${filtered.length} OF ${parsed.items.length}${urgentCount > 0 ? ` · ${urgentCount} URGENT` : ""} · ${time()}`)
          }
          color={status ? "accent" : urgentCount > 0 ? "warn" : "fg/45"}
        />

        <select items={parsed.items} filter={q} fields="title,body,app,time" gap={0} max={listRows(opened)} onSelect={toggle}>
          {notifRow}
        </select>

        {filtered.length === 0 ? (
          <EmptyNote message={parsed.items.length === 0 ? `No saved notifications in ${fileLabel}` : "No matching notifications"} />
        ) : null}

        <div style={{ flexGrow: 1 }} />
        <ActionBar>
          <BarButton
            label={`Reload ${fileLabel}`}
            onClick={() => {
              tick((n) => n + 1);
              flashStatus(`Reloaded ${fileLabel}`);
            }}
          />
        </ActionBar>
      </BentoWindow>
    );
  };
}
