import { signal, system, fuzzyFilter, readFile, writeFile, exec, close } from "apanel";
import { Shell, q } from "./keyboard_ui.tsx";

const RECENT = "~/.cache/apanel/recent-apps.json";

export default function Launcher() {
  const apps = system<any[]>("drun", []);
  const query = signal("");
  let recent: string[] = [];
  try { recent = JSON.parse(readFile(RECENT) ?? "[]"); } catch (_) {}

  const launch = (name: string) => {
    const app = (apps() ?? []).find((a) => a.name === name);
    if (!app?.exec) return;
    let cmd = app.exec;
    if (app.term) {
      cmd = `for t in "$TERMINAL" kitty foot alacritty wezterm xterm; do ` +
            `command -v "$t" >/dev/null 2>&1 && exec "$t" -e sh -c ${q(app.exec)}; done`;
    }
    if (app.path) cmd = `cd ${q(app.path)} && ${cmd}`;
    writeFile(RECENT, JSON.stringify([name, ...recent.filter((n) => n !== name)].slice(0, 8)));
    exec(cmd);
    close(0);
  };

  return () => {
    const all = (apps() ?? []).filter((a) => a && a.name && a.exec);
    const rank = (a: any) => { const i = recent.indexOf(a.name); return i < 0 ? 99 : i; };
    const list = query().trim()
      ? fuzzyFilter(all, query(), (a: any) => `${a.name} ${a.desc ?? ""} ${a.keywords ?? ""}`)
      : all.slice().sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name));

    return (
      <Shell
        tab="keyboard_launcher"
        value={query()}
        placeholder="Search apps"
        onInput={(v) => query(v)}
        rows={list.map((a) => ({
          id: a.name,
          title: a.name,
          sub: a.desc || "",
          icon: a.icon || a.name,
          accessory: !query() && recent.includes(a.name) ? "Recent" : a.term ? "Terminal" : "",
        }))}
        onPick={launch}
        empty={all.length ? "No app matches that search" : "No desktop applications found"}
        status={`${list.length} apps`}
        hints="Enter open    ↑↓ move"
      />
    );
  };
}
