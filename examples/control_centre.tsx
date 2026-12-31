import { signal, system, command, exec, open, close, readFile, writeFile } from "apanel";
import { BentoWindow, BigSlider, IconButton, Ring, Tile, palette, INNER } from "./ui.tsx";
import { NOTIF_HISTORY_FILE, countNotifHistory } from "./notifications.tsx";

// Tile order and hidden tiles, set with the Edit button, are remembered here.
const TILES_FILE = "~/.config/apanel/control_centre_tiles.json";
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

function readTiles() {
  try {
    const saved = JSON.parse(readFile(TILES_FILE) || "[]");
    // Older versions saved only the list of hidden tiles.
    if (Array.isArray(saved)) return { hidden: saved, order: [] };
    return { hidden: saved.hidden || [], order: saved.order || [] };
  } catch (_) {
    return { hidden: [], order: [] };
  }
}

export default function ControlCentre() {
  // Zero-spawn live system stats (sampled only while open)
  const time = system("time", "--:--");
  const weekday = system("weekday", "");
  const date = system("date", "");
  const cpu = system("cpu", 0);
  const temp = system("temp");
  const mem = system("mem", 0);
  const memUsed = system("mem_used_gb", 0);
  const memTotal = system("mem_total_gb", 0);
  const disk = system("disk", 0);
  const diskUsed = system("disk_used_gb", 0);
  const diskTotal = system("disk_total_gb", 0);
  const bat = system("battery");
  const batStatus = system("battery_status", "");
  const downStr = system("net_down_str", "0 B/s");
  const upStr = system("net_up_str", "0 B/s");
  const uptime = system("uptime", "...");

  // Desktop environment state
  const activeWs = command("hyprctl activeworkspace -j 2>/dev/null", {
    every: "1s",
    parse: "json",
    initial: null as any,
  });
  const allWs = command("hyprctl workspaces -j 2>/dev/null", {
    every: "1s",
    parse: "json",
    initial: [] as any[],
  });
  const activeWin = command("hyprctl activewindow -j 2>/dev/null", {
    every: "1s",
    parse: "json",
    initial: null as any,
  });
  const volOut = command("wpctl get-volume @DEFAULT_AUDIO_SINK@ 2>/dev/null", {
    every: "1s",
    initial: "",
  });
  const micOut = command("wpctl get-volume @DEFAULT_AUDIO_SOURCE@ 2>/dev/null", {
    every: "1s",
    initial: "",
  });
  const camOut = command(
    "sh -c 'wpctl get-volume @DEFAULT_VIDEO_SOURCE@ 2>/dev/null || (test -e /dev/video0 && echo ON || echo MUTED)'",
    { every: "2s", initial: "ON" }
  );
  const briPct = command("brightnessctl --class=backlight -m 2>/dev/null | cut -d, -f4", {
    every: "1s",
    parse: "number",
    initial: -1,
  });
  const wifiSsid = command(
    "nmcli -t -f ACTIVE,SSID,SIGNAL dev wifi 2>/dev/null | awk -F: '$1==\"yes\"{print $2 \"|\" $3; exit}'",
    { every: "3s", initial: "" }
  );
  const btOut = command(
    "if bluetoothctl show 2>/dev/null | grep -q 'Powered: yes'; then d=$(bluetoothctl devices Connected 2>/dev/null | head -n1 | cut -d' ' -f3-); echo \"${d:-Ready}\"; else echo __OFF__; fi",
    { every: "3s", initial: "__OFF__" }
  );
  const mediaOut = command(
    "playerctl metadata --format '{{status}}|{{artist}}|{{title}}' 2>/dev/null || echo ''",
    { every: "2s", initial: "" }
  );
  const volDrag = signal<number | null>(null);
  const briDrag = signal<number | null>(null);
  const wsOverride = signal<number | null>(null);
  const micOverride = signal<boolean | null>(null);
  const camOverride = signal<boolean | null>(null);
  const spkOverride = signal<boolean | null>(null);
  const signoutArmed = signal(false);
  const rebootArmed = signal(false);
  const powerArmed = signal(false);

  const editing = signal(false);
  const saved = readTiles();
  const hiddenTiles = signal<string[]>(saved.hidden);
  const tileOrder = signal<string[]>(saved.order);
  const picked = signal("");
  const saveTiles = () => writeFile(TILES_FILE, JSON.stringify({ hidden: hiddenTiles(), order: tileOrder() }));
  const toggleHidden = (id: string) => {
    const now = hiddenTiles();
    hiddenTiles(now.includes(id) ? now.filter((x) => x !== id) : [...now, id]);
    saveTiles();
  };
  // First click picks a tile up, the second swaps it with another.
  const pickTile = (id: string, ids: string[]) => {
    const from = picked();
    if (!from) {
      picked(id);
      return;
    }
    if (from !== id) {
      const next = ids.map((x) => (x === from ? id : x === id ? from : x));
      tileOrder(next);
      saveTiles();
    }
    picked("");
  };

  // Show the dragged value briefly, then follow the system again (media keys etc.).
  let lastDrag = 0;
  const holdSlider = (drag: (v: number | null) => void, value: number) => {
    const mine = ++lastDrag;
    drag(value);
    setTimeout(() => {
      if (mine === lastDrag) {
        volDrag(null);
        briDrag(null);
      }
    }, 1500);
  };

  // Optional tools: each button below appears only if its tool is installed.
  const extras = command(
    `export LC_ALL=C
     a=$(apill notifications dnd 2>/dev/null)
     if [ "$a" = on ] || [ "$a" = off ]; then
       echo "dnd=$a"
     elif pgrep -x swaync >/dev/null 2>&1; then
       [ "$(swaync-client -D 2>/dev/null)" = true ] && echo dnd=on || echo dnd=off
     elif command -v makoctl >/dev/null 2>&1; then
       makoctl mode 2>/dev/null | grep -qx do-not-disturb && echo dnd=on || echo dnd=off
     elif command -v dunstctl >/dev/null 2>&1; then
       [ "$(dunstctl is-paused 2>/dev/null)" = true ] && echo dnd=on || echo dnd=off
     fi
     command -v powerprofilesctl >/dev/null 2>&1 && echo "profile=$(powerprofilesctl get 2>/dev/null)"
     command -v grim >/dev/null 2>&1 && command -v slurp >/dev/null 2>&1 && echo shot=1
     if command -v nmcli >/dev/null 2>&1; then
       if [ "$(nmcli radio wifi 2>/dev/null)" = disabled ] && ! bluetoothctl show 2>/dev/null | grep -q "Powered: yes"
       then echo air=on; else echo air=off; fi
     fi`,
    { every: "2s", initial: "" }
  );

  const toggleDnd = () =>
    exec(
      "a=$(apill notifications dnd 2>/dev/null); " +
        "if [ \"$a\" = on ] || [ \"$a\" = off ]; then apill notifications dnd toggle; " +
        "elif pgrep -x swaync >/dev/null 2>&1; then swaync-client -d; " +
        "elif command -v makoctl >/dev/null 2>&1; then makoctl mode -t do-not-disturb; " +
        "else dunstctl set-paused toggle; fi"
    );

  const nextProfile = (current: string) => {
    const next = current === "power-saver" ? "balanced" : current === "balanced" ? "performance" : "power-saver";
    // Some machines have no performance profile: skip to power-saver.
    exec(`powerprofilesctl set ${next} || powerprofilesctl set power-saver`);
  };

  const toggleAirplane = (on: boolean) =>
    exec(on ? "nmcli radio all on; bluetoothctl power on" : "nmcli radio all off; bluetoothctl power off");

  const screenshot = () => {
    // Runs after the panel has closed, so it is not in the picture.
    exec(
      'sleep 0.5; d="${XDG_PICTURES_DIR:-$HOME/Pictures}"; mkdir -p "$d"; g=$(slurp) && grim -g "$g" "$d/shot-$(date +%F-%H%M%S).png"'
    );
    close(0);
  };

  const toggleMic = () => {
    const curMuted = micOverride() ?? micOut().includes("MUTED");
    micOverride(!curMuted);
    exec("wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle");
    setTimeout(() => micOverride(null), 1500);
  };

  const toggleSpeaker = () => {
    const curMuted = spkOverride() ?? volOut().includes("MUTED");
    spkOverride(!curMuted);
    exec("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle");
    setTimeout(() => spkOverride(null), 1500);
  };

  const toggleCamera = () => {
    const curMuted = camOverride() ?? camOut().includes("MUTED");
    camOverride(!curMuted);
    exec(
      "sh -c 'wpctl set-mute @DEFAULT_VIDEO_SOURCE@ toggle 2>/dev/null || pkexec sh -c \"lsmod | grep -q uvcvideo && modprobe -r uvcvideo || modprobe uvcvideo\"'"
    );
    setTimeout(() => camOverride(null), 2500);
  };

  const switchWorkspace = (n: number) => {
    wsOverride(n);
    exec(
      `sh -c 'hyprctl dispatch workspace ${n} >/dev/null 2>&1 || hyprctl dispatch "hl.dsp.focus({ workspace = ${n} })" >/dev/null 2>&1'`
    );
    setTimeout(() => wsOverride(null), 1500);
  };

  return () => {
    const volRaw = volOut();
    const volMuted = spkOverride() ?? volRaw.includes("MUTED");
    const volParsed = Number(volRaw.split(" ")[1] ?? "0.5") * 100;
    const volVal = volDrag() ?? Math.round(Number.isFinite(volParsed) ? volParsed : 50);
    const hasBacklight = briPct() >= 0;
    const briVal = briDrag() ?? Math.max(0, briPct());
    const micMuted = micOverride() ?? micOut().includes("MUTED");
    const camMuted = camOverride() ?? camOut().includes("MUTED");

    const wifiRaw = wifiSsid();
    const [ssidName, ssidSig] = wifiRaw ? wifiRaw.split("|") : ["", ""];
    const wifiConnected = Boolean(ssidName);

    const btRaw = btOut();
    const btOn = btRaw !== "__OFF__" && btRaw !== "";
    const btDevice = btOn ? btRaw : "Off";

    const mediaRaw = mediaOut();
    const [mStatus, mArtist, mTitle] = mediaRaw ? mediaRaw.split("|") : ["", "", ""];
    const isPlaying = mStatus === "Playing";
    const trackLabel = mTitle ? (mArtist ? `${mArtist} — ${mTitle}` : mTitle) : "Nothing playing";

    const allWsVal = allWs();
    const activeId = wsOverride() ?? activeWs()?.id ?? 1;
    const occupiedIds = new Set(
      Array.isArray(allWsVal) ? allWsVal.filter((w) => (w?.windows ?? 0) > 0).map((w) => w.id) : []
    );
    const maxWs = Math.min(10, Math.max(6, activeId, ...Array.from(occupiedIds)));
    const wsNums: number[] = [];
    for (let i = 1; i <= maxWs; i++) wsNums.push(i);

    const shortDate = weekday() ? `${weekday().slice(0, 3)} ${date().slice(5)}` : date();
    const batVal = bat();
    const batBadge =
      batVal != null ? `${batStatus() === "Charging" ? "⚡ " : ""}${batVal}%` : "AC";

    const savedNotifs = countNotifHistory(NOTIF_HISTORY_FILE);
    const notifs = savedNotifs;
    const cpuVal = cpu();
    const memVal = mem();
    const diskVal = disk();
    const tempVal = temp();
    const up = upStr();
    const opt: Record<string, string> = {};
    for (const line of String(extras()).split("\n")) {
      const [k, v] = line.trim().split("=");
      if (k && v) opt[k] = v;
    }

    const lowBat = batVal != null && batVal <= 20;

    const setVolume = (v: number) => {
      holdSlider(volDrag, v);
      exec(`wpctl set-volume @DEFAULT_AUDIO_SINK@ ${v}%`);
    };
    const setBrightness = (v: number) => {
      holdSlider(briDrag, v);
      exec(`brightnessctl --class=backlight set ${v}%`);
    };
    const lock = () => {
      exec("if command -v hyprlock >/dev/null 2>&1; then hyprlock; elif command -v swaylock >/dev/null 2>&1; then swaylock -f; else loginctl lock-session; fi");
      close(0);
    };
    const sleep = () => {
      exec("systemctl suspend");
      close(0);
    };
    // Destructive keys need a second click within 3 seconds.
    const confirm = (armed: any, cmd: string) => () => {
      if (armed()) {
        exec(cmd);
        close(0);
      } else {
        armed(true);
        setTimeout(() => armed(false), 3000);
      }
    };

    const c = palette();
    const [, month, day] = String(date()).split("-");
    const niceDate = weekday() && day ? `${weekday().slice(0, 3)} ${Number(day)} ${MONTHS[Number(month) - 1]}` : shortDate;
    const batText = batVal != null ? `${batStatus() === "Charging" ? "Charging " : ""}${batVal}%` : "AC power";

    const tiles: any[] = [
      { id: "wifi", glyph: "wifi", title: wifiConnected ? ssidName : "Wi-Fi", sub: wifiConnected ? `${ssidSig}% · ↓ ${downStr()} ›` : "Disconnected ›", on: wifiConnected, run: () => open("wifi") },
      { id: "bluetooth", glyph: "bluetooth", title: btOn && btDevice !== "Ready" ? btDevice : "Bluetooth", sub: btOn ? "Bluetooth ›" : "Off ›", on: btOn, run: () => open("bluetooth") },
      opt.dnd ? { id: "dnd", glyph: "moon", title: "Focus", sub: opt.dnd === "on" ? "On" : "Off", on: opt.dnd === "on", run: toggleDnd } : null,
      opt.air ? { id: "air", glyph: "plane", title: "Airplane", sub: opt.air === "on" ? "On" : "Off", on: opt.air === "on", run: () => toggleAirplane(opt.air === "on") } : null,
      { id: "mic", glyph: micMuted ? "mic-off" : "mic", title: "Mic", sub: micMuted ? "Muted" : "On", on: !micMuted, run: toggleMic },
      { id: "camera", glyph: camMuted ? "camera-off" : "camera", title: "Camera", sub: camMuted ? "Off" : "On", on: !camMuted, run: toggleCamera },
      opt.profile ? { id: "profile", glyph: "bolt", title: "Power mode", sub: opt.profile, on: opt.profile === "performance", run: () => nextProfile(opt.profile) } : null,
      opt.shot ? { id: "shot", glyph: "shot", title: "Screenshot", sub: "Area", on: false, run: screenshot } : null,
    ].filter(Boolean);
    // Saved order first; tiles added later keep their default place at the end.
    const place = (t: any) => {
      const i = tileOrder().indexOf(t.id);
      return i < 0 ? 100 : i;
    };
    tiles.sort((x, y) => place(x) - place(y));
    const ids = tiles.map((t) => t.id);
    const pickedTile = tiles.find((t) => t.id === picked());
    const shown = editing() ? tiles : tiles.filter((t) => !hiddenTiles().includes(t.id));
    const tileRows: any[][] = [];
    for (let i = 0; i < shown.length; i += 2) tileRows.push(shown.slice(i, i + 2));

    const signOut = confirm(
      signoutArmed,
      "sh -c 'hyprctl dispatch exit >/dev/null 2>&1 || loginctl terminate-session \"${XDG_SESSION_ID:-}\"'"
    );
    const reboot = confirm(rebootArmed, "systemctl reboot");
    const powerOff = confirm(powerArmed, "systemctl poweroff");

    const disarm = () => {
      signoutArmed(false);
      rebootArmed(false);
      powerArmed(false);
    };
    const pending = powerArmed()
      ? { ask: "Power off?", label: "Power Off", run: powerOff }
      : rebootArmed()
        ? { ask: "Restart?", label: "Restart", run: reboot }
        : signoutArmed()
          ? { ask: "Sign out?", label: "Sign Out", run: signOut }
          : null;

    return (
      <BentoWindow name="control_centre" slide={160} height={696}>
        {/* Clock, date, status, Edit */}
        <div style={{ display: "flex", gap: 10, height: 52 }}>
          <span style={{ fontSize: 36, fontWeight: "700", color: "fg", width: 136 }}>{time()}</span>
          <div style={{ flexGrow: 1, gap: 2, paddingTop: 11 }}>
            <span style={{ fontSize: 11, color: "fg/55" }} ellipsize>
              {niceDate} · up {uptime()}
            </span>
            <span style={{ fontSize: 11, color: lowBat ? "danger" : "fg/55" }} ellipsize>
              {editing() ? "Click two tiles to swap them" : `${batText} · ${activeWin()?.title || "Desktop"}`}
            </span>
          </div>
          <div style={{ width: 58, gap: 0, paddingTop: 10 }}>
            <button
              style={{ backgroundColor: editing() ? "accent" : c.card, color: editing() ? "bg" : "fg", fontSize: 12, fontWeight: "600", borderRadius: 16, padding: "7px 0" }}
              hoverBg={editing() ? "accent/85" : c.raised}
              onClick={() => {
              picked("");
              editing(!editing());
            }}
            >
              {editing() ? "Done" : "Edit"}
            </button>
          </div>
        </div>

        {/* Workspaces (segmented control) */}
        <div style={{ display: "flex", gap: 2, height: 34, backgroundColor: c.card, borderRadius: 14, padding: 3 }}>
          {wsNums.map((n) => {
            const isAct = activeId === n;
            return (
              <button
                key={n}
                style={{
                  backgroundColor: isAct ? "fg/18" : "none",
                  color: isAct || occupiedIds.has(n) ? "fg" : "fg/35",
                  fontSize: 12,
                  fontWeight: isAct ? "700" : "500",
                  borderRadius: 11,
                  padding: 0,
                  flexGrow: 1,
                }}
                hoverBg={isAct ? "fg/22" : "fg/10"}
                onClick={() => switchWorkspace(n)}
              >
                {n}
              </button>
            );
          })}
        </div>

        {/* Tiles */}
        <div style={{ gap: 8 }}>
          {tileRows.map((pair) => (
            <div style={{ display: "flex", gap: 8, height: 56 }}>
              {pair.map((t) => (
                <Tile
                  glyph={t.glyph}
                  title={t.title}
                  sub={editing() ? (picked() === t.id ? "Selected" : hiddenTiles().includes(t.id) ? "Hidden" : "Shown") : t.sub}
                  on={editing() ? picked() === t.id : t.on}
                  faded={hiddenTiles().includes(t.id) && picked() !== t.id}
                  onClick={editing() ? () => pickTile(t.id, ids) : t.run}
                />
              ))}
              {pair.length === 1 ? <div style={{ width: (INNER - 8) / 2 }} /> : null}
            </div>
          ))}
        </div>

        {/* Brightness, then volume. Click the speaker icon to mute. */}
        {hasBacklight ? <BigSlider glyph="sun" value={briVal} min={1} max={100} step={1} onChange={setBrightness} /> : null}
        <BigSlider
          glyph={volMuted ? "volume-off" : "volume"}
          value={volVal}
          min={0}
          max={100}
          step={2}
          color={volMuted ? "danger" : "accent"}
          onIconClick={toggleSpeaker}
          onChange={setVolume}
        />

        {/* Media */}
        <div style={{ display: "flex", height: 60, backgroundColor: c.card, borderRadius: 20, padding: "8px 10px", gap: 4 }}>
          <div style={{ flexGrow: 1, gap: 2, paddingLeft: 6, paddingTop: 4 }}>
            <span style={{ fontSize: 13.5, fontWeight: "600", color: "fg" }} ellipsize>
              {mTitle || "Nothing playing"}
            </span>
            <span style={{ fontSize: 11, color: "fg/50" }} ellipsize>
              {mArtist || mStatus || "Media"}
            </span>
          </div>
          <IconButton name="prev" onClick={() => exec("playerctl previous")} />
          <IconButton name={isPlaying ? "pause" : "play"} onClick={() => exec("playerctl play-pause")} />
          <IconButton name="next" onClick={() => exec("playerctl next")} />
        </div>

        {/* Vitals rings */}
        <div style={{ display: "flex", gap: 8, height: 60 }}>
          <Ring label={tempVal != null ? `CPU · ${tempVal}°` : "CPU"} value={`${Math.round(cpuVal)}%`} note={`↑ ${up}`} pct={cpuVal} />
          <Ring label="RAM" value={`${memUsed()} GB`} note={`of ${memTotal()} GB`} pct={memVal} />
          <Ring label="DISK" value={`${Math.round(diskVal)}%`} note={`${diskUsed()}/${diskTotal()} GB`} pct={diskVal} />
        </div>

        {/* Dock. A power action asks first, using the full width. */}
        {editing() ? (
          <div style={{ display: "flex", height: 60, backgroundColor: c.card, borderRadius: 24, padding: 8, gap: 8 }}>
            <span style={{ fontSize: 12, color: "fg/70", flexGrow: 1, textAlign: "center" }} ellipsize>
              {pickedTile ? `${pickedTile.title}: click a tile to swap` : "Click a tile to select it"}
            </span>
            {pickedTile ? (
              <button
                style={{ width: 96, borderRadius: 22, fontSize: 12, fontWeight: "700", color: "bg", backgroundColor: "accent" }}
                hoverBg="accent/85"
                onClick={() => {
                  toggleHidden(pickedTile.id);
                  picked("");
                }}
              >
                {hiddenTiles().includes(pickedTile.id) ? "Show" : "Hide"}
              </button>
            ) : null}
          </div>
        ) : pending ? (
          <div style={{ display: "flex", height: 60, backgroundColor: c.card, borderRadius: 24, padding: 8, gap: 8 }}>
            <span style={{ fontSize: 13, fontWeight: "600", color: "fg", flexGrow: 1, textAlign: "center" }}>
              {pending.ask}
            </span>
            <button style={{ width: 96, borderRadius: 22, fontSize: 12, color: "fg", backgroundColor: "fg/10" }} hoverBg="fg/18" onClick={disarm}>
              Cancel
            </button>
            <button style={{ width: 120, borderRadius: 22, fontSize: 12, fontWeight: "700", color: "bg", backgroundColor: "danger" }} hoverBg="danger/85" onClick={pending.run}>
              {pending.label}
            </button>
          </div>
        ) : (
          <div style={{ display: "flex", height: 60, backgroundColor: c.card, borderRadius: 24, padding: 8, gap: 0 }}>
            <IconButton name="grid" width={44} disc onClick={() => open("launcher")} />
            <div style={{ flexGrow: 1 }} />
            <button
              style={{ width: 44, backgroundColor: notifs > 0 ? "accent" : "fg/10", borderRadius: 22, padding: "12px 0" }}
              hoverBg={notifs > 0 ? "accent/85" : "fg/18"}
              onClick={() => open("notifications")}
            >
              <img src="~/.config/apanel/icons/bell.png" size={20} style={{ color: notifs > 0 ? "bg" : "fg" }} />
            </button>
            <div style={{ flexGrow: 1 }} />
            <IconButton name="lock" width={44} disc onClick={lock} />
            <div style={{ flexGrow: 1 }} />
            <IconButton name="moon" width={44} disc onClick={sleep} />
            <div style={{ flexGrow: 1 }} />
            <IconButton name="signout" width={44} disc onClick={signOut} />
            <div style={{ flexGrow: 1 }} />
            <IconButton name="reboot" width={44} disc onClick={reboot} />
            <div style={{ flexGrow: 1 }} />
            <IconButton name="power" width={44} disc onClick={powerOff} />
          </div>
        )}
      </BentoWindow>
    );
  };
}
