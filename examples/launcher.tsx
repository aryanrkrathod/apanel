import { signal, system, fuzzyFilter, exec, open, close } from "apanel";
import { BentoWindow, Caption, EmptyNote, NavHeader, Row, SearchField, Segment, listRows } from "./ui.tsx";

interface AppEntry {
  name: string;
  desc?: string;
  keywords?: string;
  categories?: string;
  icon?: string;
  exec: string;
  path?: string;
  term?: boolean;
}

/**
 * Icon name to look up. apanel draws PNG only, so an SVG path is reduced to its
 * name, which finds the PNG made by make-icons.sh. Apps without an icon get a letter.
 */
function iconFor(app: AppEntry): string {
  const src = app.icon || app.name;
  return src.endsWith(".svg") ? src.slice(src.lastIndexOf("/") + 1, -4) : src;
}

export default function Launcher(props: { apps?: AppEntry[] }) {
  const time = system("time", "--:--");
  // Native zero-spawn XDG drun scanner (walks ~/.local/share, /usr/share, Flatpak, Nix & subdirs)
  const scannedApps = system<AppEntry[]>("drun", []);
  const query = signal("");

  const launchApp = (app: AppEntry) => {
    if (!app || !app.exec) return;
    let cmd = app.exec;
    if (app.term) {
      // `sh -c` lets the terminal run commands that have arguments.
      const quoted = "'" + cmd.replace(/'/g, "'\\''") + "'";
      cmd = `for t in "$TERMINAL" kitty foot alacritty wezterm xterm; do ` +
        `command -v "$t" >/dev/null 2>&1 && exec "$t" -e sh -c ${quoted}; done`;
    }
    if (app.path) {
      const cwd = app.path.replace(/'/g, "'\\''");
      cmd = `cd '${cwd}' && ${cmd}`;
    }
    exec(cmd);
    close(0);
  };

  return () => {
    const raw = Array.isArray(props.apps) && props.apps.length > 0 ? props.apps : scannedApps();
    const apps: AppEntry[] = [];
    if (Array.isArray(raw)) {
      for (let i = 0; i < raw.length; i++) {
        const a = raw[i];
        if (a && a.name && a.exec) apps.push(a);
      }
    }
    const q = query();
    const filtered = fuzzyFilter(apps, q, ["name", "desc", "keywords", "categories", "exec"]);

    return (
      <BentoWindow name="launcher" slide={0}>
        <NavHeader title="Apps" onBack={() => open("control_centre")} />

        <SearchField value={q} placeholder="Search" onChange={(v) => query(v)} />

        <Caption text={`${filtered.length} OF ${apps.length} APPS · ${time()}`} />

        <select items={apps} filter={q} fields="name,desc,keywords,categories,exec" gap={0} max={listRows(-52)} onSelect={launchApp}>
          {(item: AppEntry, selected: boolean) => {
            const index = filtered.findIndex((a) => a.name === item.name);
            return (
              <Segment height={52} first={index === 0} last={index === filtered.length - 1}>
                <Row
                  id={item.name}
                  img={iconFor(item)}
                  imgSize={34}
                  title={item.name}
                  sub={item.desc || item.categories || ""}
                  trail="›"
                  selected={selected}
                  onClick={() => launchApp(item)}
                />
              </Segment>
            );
          }}
        </select>

        {filtered.length === 0 ? (
          <EmptyNote message={apps.length === 0 ? "No desktop applications found" : "No matching applications"} />
        ) : null}
      </BentoWindow>
    );
  };
}
