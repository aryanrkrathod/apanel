import { signal, command, fuzzyFilter, exec, open, close } from "apanel";
import { ActionBar, BarButton, BentoWindow, Caption, EmptyNote, NavHeader, Pill, Row, SearchField, Segment, Switch, listRows, createReporter, palette } from "./ui.tsx";

interface WifiNet {
  ssid: string;
  signal: number;
  security: string;
  active: boolean;
  saved: boolean;
  inRange?: boolean;
  /** NetworkManager profile ids for this SSID (a profile name can differ). */
  uuids?: string[];
}

// Plain shell script; `command()` already runs it with `sh -c`.
const WIFI_STATE_CMD = `
  export LC_ALL=C
  echo "RADIO:$(nmcli radio wifi 2>/dev/null || echo enabled)"
  echo "DEV:$(nmcli -t -f DEVICE,TYPE dev 2>/dev/null | awk -F: '$2=="wifi"{print $1; exit}')"
  command -v nm-connection-editor >/dev/null 2>&1 && echo "EDITOR:1" || echo "EDITOR:0"
  nmcli -t -f UUID,TYPE connection show 2>/dev/null | awk -F: '$2=="802-11-wireless"{print $1}' |
    while read -r u; do
      printf 'SAVED:%s:%s\\n' "$u" "$(nmcli --escape no -g 802-11-wireless.ssid connection show uuid "$u" 2>/dev/null)"
    done
  nmcli -t --escape no -f IN-USE,SIGNAL,SECURITY,SSID dev wifi list 2>/dev/null | sed "s/^/SCAN:/"
`;

interface WifiState {
  radioEnabled: boolean;
  dev: string;
  hasEditor: boolean;
  networks: WifiNet[];
  savedOnly: WifiNet[];
}

function parseWifiState(raw: string): WifiState {
  let radioEnabled = true;
  let dev = "";
  let hasEditor = false;
  const savedList: string[] = [];
  const savedSet = new Set<string>();
  const uuidsBySsid = new Map<string, string[]>();
  const bySsid = new Map<string, WifiNet>();

  const lines = raw.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (!line) continue;
    if (line.startsWith("RADIO:")) {
      radioEnabled = line.slice(6).trim() === "enabled";
    } else if (line.startsWith("DEV:")) {
      dev = line.slice(4).trim();
    } else if (line.startsWith("EDITOR:")) {
      hasEditor = line.slice(7).trim() === "1";
    } else if (line.startsWith("SAVED:")) {
      const rest = line.slice(6);
      const sep = rest.indexOf(":");
      const uuid = rest.slice(0, sep);
      const name = rest.slice(sep + 1).trim();
      if (sep > 0 && name) {
        uuidsBySsid.set(name, [...(uuidsBySsid.get(name) ?? []), uuid]);
        if (!savedSet.has(name)) {
          savedSet.add(name);
          savedList.push(name);
        }
      }
    } else if (line.startsWith("SCAN:")) {
      const payload = line.slice(5);
      const firstColon = payload.indexOf(":");
      if (firstColon < 0) continue;
      const inUse = payload.slice(0, firstColon).trim() === "*";
      const rest1 = payload.slice(firstColon + 1);
      const secondColon = rest1.indexOf(":");
      if (secondColon < 0) continue;
      const sig = parseInt(rest1.slice(0, secondColon), 10) || 0;
      const rest2 = rest1.slice(secondColon + 1);
      const thirdColon = rest2.indexOf(":");
      if (thirdColon < 0) continue;
      const sec = rest2.slice(0, thirdColon).trim() || "Open";
      const ssid = rest2.slice(thirdColon + 1).trim();
      if (!ssid) continue;
      const prev = bySsid.get(ssid);
      if (!prev || inUse || (!prev.active && sig > prev.signal)) {
        bySsid.set(ssid, {
          ssid,
          signal: sig,
          security: sec === "--" ? "Open" : sec,
          active: inUse,
          saved: savedSet.has(ssid),
          inRange: true,
        });
      }
    }
  }

  bySsid.forEach((v) => {
    if (savedSet.has(v.ssid)) v.saved = true;
  });

  bySsid.forEach((v) => (v.uuids = uuidsBySsid.get(v.ssid)));

  const networks = Array.from(bySsid.values());
  networks.sort((a, b) => {
    if (a.active !== b.active) return a.active ? -1 : 1;
    if (a.saved !== b.saved) return a.saved ? -1 : 1;
    return b.signal - a.signal;
  });

  const savedOnly: WifiNet[] = savedList.map((ssid) => {
    const live = bySsid.get(ssid);
    if (live) return live;
    return {
      ssid,
      signal: 0,
      security: "Saved profile",
      active: false,
      saved: true,
      inRange: false,
      uuids: uuidsBySsid.get(ssid),
    };
  });
  savedOnly.sort((a, b) => {
    if (a.active !== b.active) return a.active ? -1 : 1;
    if ((a.inRange ?? false) !== (b.inRange ?? false)) return a.inRange ? -1 : 1;
    return a.ssid.localeCompare(b.ssid);
  });

  return { radioEnabled, dev, hasEditor, networks, savedOnly };
}

function shQuote(s: string): string {
  return "'" + s.replace(/'/g, "'\\''") + "'";
}

/** The "join a network" form: first the name (hidden networks only), then the password. */
interface JoinForm {
  step: "name" | "password";
  ssid: string;
  hidden: boolean;
}

interface KeyPress {
  key: string;
  ctrlKey: boolean;
}

/** apanel reports key names, not characters; this maps the printable ASCII ones. */
const KEY_CHARS: Record<string, string> = {
  space: " ", exclam: "!", at: "@", numbersign: "#", dollar: "$", percent: "%",
  asciicircum: "^", ampersand: "&", asterisk: "*", parenleft: "(", parenright: ")",
  minus: "-", underscore: "_", equal: "=", plus: "+", bracketleft: "[", bracketright: "]",
  braceleft: "{", braceright: "}", backslash: "\\", bar: "|", semicolon: ";", colon: ":",
  apostrophe: "'", quotedbl: '"', comma: ",", less: "<", period: ".", greater: ">",
  slash: "/", question: "?", grave: "`", asciitilde: "~",
};

export default function Wifi(props: { networks?: WifiNet[] }) {
  const rawState = command(WIFI_STATE_CMD, { every: "3s", initial: "" });
  const report = createReporter("wifi");

  const query = signal("");
  const radioOverride = signal<boolean | null>(null);
  const showSaved = signal(false);
  const actionNet = signal<WifiNet | null>(null);
  const form = signal<JoinForm | null>(null);
  const typed = signal(""); // the hidden network's name, or the password
  const reveal = signal(false);
  const note = signal<string | null>(null);

  const closeCards = () => {
    actionNet(null);
    form(null);
    typed("");
    note(null);
  };

  const toggleRadio = (curEnabled: boolean) => {
    closeCards();
    radioOverride(!curEnabled);
    report.run(
      `nmcli radio wifi ${curEnabled ? "off" : "on"}`,
      curEnabled ? "Turning Wi-Fi off..." : "Turning Wi-Fi on...",
      curEnabled ? "Wi-Fi is off" : "Wi-Fi is on"
    );
    setTimeout(() => radioOverride(null), 4000);
  };

  const connectSaved = (net: WifiNet) => {
    const up = net.uuids?.length
      ? `nmcli -w 30 connection up uuid ${shQuote(net.uuids[0])}`
      : `nmcli -w 30 dev wifi connect ${shQuote(net.ssid)}`;
    closeCards();
    report.run(up, `Connecting to ${net.ssid}...`, `Connected to ${net.ssid}`);
  };

  const disconnectNet = (ssid: string, dev: string) => {
    closeCards();
    const cmd = dev
      ? `nmcli dev disconnect ${shQuote(dev)}`
      : `nmcli connection down id ${shQuote(ssid)}`;
    report.run(cmd, `Disconnecting...`, `Disconnected from ${ssid}`);
  };

  const forgetNet = (net: WifiNet) => {
    closeCards();
    const cmd = net.uuids?.length
      ? `nmcli connection delete ${net.uuids.map((u) => `uuid ${shQuote(u)}`).join(" ")}`
      : `nmcli connection delete id ${shQuote(net.ssid)}`;
    report.run(cmd, `Forgetting ${net.ssid}...`, `Forgot ${net.ssid}`);
  };

  /** Joins a network that has no saved profile. A wrong password leaves nothing behind. */
  const join = (ssid: string, password: string, hidden: boolean) => {
    const q = shQuote(ssid);
    const args = (password ? ` password ${shQuote(password)}` : "") + (hidden ? " hidden yes" : "");
    closeCards();
    report.run(
      `nmcli -w 30 dev wifi connect ${q}${args} || { nmcli connection delete id ${q} >/dev/null 2>&1; false; }`,
      `Connecting to ${ssid}...`,
      `Connected to ${ssid}`
    );
  };

  const openForm = (next: JoinForm) => {
    closeCards();
    query("");
    form(next);
  };

  const handleSelect = (net: WifiNet) => {
    if (!net) return;
    if (net.active || net.saved) {
      closeCards();
      actionNet(net);
    } else if (net.security.includes("802.1X")) {
      note("Enterprise network: set it up with Adv (nm-connection-editor)");
    } else if (net.security === "Open") {
      join(net.ssid, "", false);
    } else {
      openForm({ step: "password", ssid: net.ssid, hidden: false });
    }
  };

  const submitForm = () => {
    const f = form();
    const value = typed();
    if (!f) return;
    if (f.step === "name") {
      if (!value) return note("Type the network name first");
      form({ step: "password", ssid: value, hidden: true });
      typed("");
      note(null);
      return;
    }
    // WPA passwords are at least 8 characters. Empty means an open hidden network.
    if (value.length < 8 && !(f.hidden && value === "")) {
      return note("Password needs at least 8 characters");
    }
    join(f.ssid, value, f.hidden);
  };

  const masked = () => form()?.step === "password" && !reveal();
  const shown = () => (masked() ? "•".repeat(typed().length) : typed());

  // The box holds dots while masked, so work out what was added or removed.
  const editTyped = (next: string) => {
    const before = shown();
    if (!masked()) typed(next);
    else if (next.startsWith(before)) typed(typed() + next.slice(before.length));
    else typed(typed().slice(0, next.length));
  };

  // Clicking a row takes focus away from the text box; keep typing working anyway.
  const onKey = (e: KeyPress) => {
    if (!form() || e.ctrlKey) return;
    if (e.key === "Return" || e.key === "KP_Enter") submitForm();
    else if (e.key === "BackSpace") typed(typed().slice(0, -1));
    else {
      const ch = e.key.length === 1 ? e.key : KEY_CHARS[e.key];
      if (ch) typed(typed() + ch);
    }
  };

  return () => {
    const parsed = parseWifiState(rawState());
    const hasOverrideNets = Array.isArray(props.networks) && props.networks.length > 0;
    const allNetworks = hasOverrideNets ? (props.networks as WifiNet[]) : parsed.networks;
    const savedNetworks = hasOverrideNets
      ? allNetworks.filter((n) => n.saved || n.active)
      : parsed.savedOnly;

    const radioEnabled = radioOverride() ?? parsed.radioEnabled;
    const savedMode = showSaved();
    const sourceList = savedMode ? savedNetworks : allNetworks;
    const q = query();
    const joining = form();
    const filtered = fuzzyFilter(sourceList, joining ? "" : q, ["ssid", "security"]);
    const status = note() ?? report.text();
    const actTarget = actionNet();
    const c = palette();

    const caption =
      status ??
      (!rawState() && !hasOverrideNets
        ? "SCANNING..."
        : !parsed.dev && !hasOverrideNets
        ? "NO WI-FI ADAPTER FOUND"
        : !radioEnabled
        ? "WI-FI IS OFF"
        : savedMode
        ? "SAVED NETWORKS"
        : "NETWORKS");

    const describe = (n: WifiNet) =>
      n.inRange === false
        ? "Saved · Not in range"
        : n.active
        ? `Connected · ${n.signal}%`
        : n.saved
        ? `Saved · ${n.signal}%`
        : `${n.security} · ${n.signal}%`;

    const passwordField = () => (
      <div style={{ display: "flex", height: 44, paddingHorizontal: 10, gap: 6 }}>
        <input
          var="query"
          value={shown()}
          autoFocus
          placeholder={joining?.step === "name" ? "Network name" : "Password"}
          style={{ height: 38, borderRadius: 14, backgroundColor: "bg", borderColor: "bg", focusBorder: "accent", color: "fg", muted: "fg/40" }}
          onChange={(e) => editTyped(e.target.value)}
          onSubmit={submitForm}
        />
        {joining?.step === "password" ? <Pill label={reveal() ? "Hide" : "Show"} width={54} height={38} onClick={() => reveal(!reveal())} /> : null}
        <Pill label={joining?.step === "name" ? "Next" : "Join"} primary width={66} height={38} onClick={submitForm} />
      </div>
    );

    const netRow = (item: WifiNet, selected: boolean) => {
      const index = filtered.findIndex((n) => n.ssid === item.ssid);
      const joinHere = joining && !joining.hidden && joining.ssid === item.ssid;
      const openHere = !joining && actTarget?.ssid === item.ssid;
      const opened = joinHere || openHere;
      return (
        <Segment height={opened ? 100 : 52} first={index === 0} last={index === filtered.length - 1} open={Boolean(opened)}>
          <Row
            id={item.ssid}
            title={item.ssid}
            sub={describe(item)}
            trail={opened ? "×" : item.active ? "✓" : "›"}
            selected={selected && !joining && !opened}
            onClick={() => (opened ? closeCards() : handleSelect(item))}
          />
          {joinHere ? passwordField() : null}
          {openHere && actTarget ? (
            <div style={{ display: "flex", height: 40, paddingHorizontal: 10, gap: 8 }}>
              <div style={{ flexGrow: 1 }} />
              <Pill label="Forget" width={76} onClick={() => forgetNet(actTarget)} />
              {actTarget.active ? (
                <Pill label="Disconnect" primary width={108} onClick={() => disconnectNet(actTarget.ssid, parsed.dev)} />
              ) : actTarget.inRange !== false ? (
                <Pill label="Connect" primary width={96} onClick={() => connectSaved(actTarget)} />
              ) : null}
            </div>
          ) : null}
        </Segment>
      );
    };

    // While joining, the list is drawn by hand so that <select> does not take Enter.
    let around: WifiNet[] = [];
    if (joining && !joining.hidden) {
      const at = Math.max(0, filtered.findIndex((n) => n.ssid === joining.ssid));
      around = filtered.slice(Math.max(0, at - 3), Math.max(0, at - 3) + 7);
    }

    return (
      <BentoWindow name="wifi" slide={0} onKeyDown={onKey}>
        <NavHeader title="Wi-Fi" onBack={() => open("control_centre")} right={<Switch on={radioEnabled} onClick={() => toggleRadio(radioEnabled)} />} />

        {!joining ? <SearchField value={q} placeholder="Search" onChange={(v) => query(v)} /> : null}

        <Caption text={caption} color={status ? "accent" : "fg/45"} />

        {joining?.hidden ? (
          <div style={{ backgroundColor: c.raised, borderRadius: 18, paddingVertical: 10, gap: 8 }}>
            <div style={{ display: "flex", height: 30, paddingHorizontal: 14, gap: 8 }}>
              <span style={{ fontSize: 13, fontWeight: "600", color: "fg", flexGrow: 1 }} ellipsize>
                {joining.step === "name" ? "Hidden network" : joining.ssid}
              </span>
              <Pill label="Cancel" width={66} height={30} onClick={closeCards} />
            </div>
            {passwordField()}
          </div>
        ) : joining ? (
          <div style={{ gap: 0 }}>{around.map((n) => netRow(n, false))}</div>
        ) : (
          <select items={sourceList} filter={q} fields="ssid,security" gap={0} max={listRows(actTarget ? 48 : 0)} onSelect={handleSelect}>
            {netRow}
          </select>
        )}

        {!joining && filtered.length === 0 ? (
          <EmptyNote message={savedMode ? "No saved Wi-Fi networks" : radioEnabled ? "No Wi-Fi networks found" : "Turn Wi-Fi on to scan networks"} />
        ) : null}

        <div style={{ flexGrow: 1 }} />
        <ActionBar>
          <BarButton
            label="Rescan"
            onClick={() => {
              note(null);
              report.run("nmcli dev wifi list --rescan yes >/dev/null", "Rescanning...", "Scan finished");
            }}
          />
          <BarButton
            label={`Saved (${savedNetworks.length})`}
            on={savedMode}
            onClick={() => {
              closeCards();
              showSaved(!savedMode);
            }}
          />
          <BarButton label="Hidden" onClick={() => openForm({ step: "name", ssid: "", hidden: true })} />
          {parsed.hasEditor ? (
            <BarButton
              label="Advanced"
              onClick={() => {
                exec("nm-connection-editor");
                close(0);
              }}
            />
          ) : null}
        </ActionBar>
      </BentoWindow>
    );
  };
}
