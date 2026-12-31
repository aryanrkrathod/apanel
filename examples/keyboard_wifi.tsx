import { signal, command, fuzzyFilter, exec } from "apanel";
import { Shell, run, q, current, confirmer, flasher } from "./keyboard_ui.tsx";

const STATE = String.raw`
echo "RADIO:$(nmcli radio wifi 2>/dev/null)"
nmcli -t --escape no -f NAME,TYPE connection show 2>/dev/null | sed -n 's/:802-11-wireless$//p' | sed 's/^/SAVED:/'
nmcli -t --escape no -f IN-USE,SIGNAL,SECURITY,SSID device wifi list 2>/dev/null | sed 's/^/SCAN:/'
`;

interface Net { ssid: string; strength: number; security: string; active: boolean; saved: boolean }

function parse(raw: string) {
  let radio = true;
  const saved = new Set<string>();
  const nets = new Map<string, Net>();
  for (const line of raw.split("\n")) {
    if (line.startsWith("RADIO:")) radio = line.slice(6) !== "disabled";
    else if (line.startsWith("SAVED:")) saved.add(line.slice(6));
    else if (line.startsWith("SCAN:")) {
      const [use, sig, sec, ...rest] = line.slice(5).split(":");
      const ssid = rest.join(":");
      if (!ssid) continue;
      const n = { ssid, strength: Number(sig) || 0, security: sec === "--" ? "" : sec, active: use === "*", saved: false };
      const old = nets.get(ssid);
      if (!old || n.active || (!old.active && n.strength > old.strength)) nets.set(ssid, n);
    }
  }
  // Order by name inside each group so rows do not jump as signal changes.
  const list = Array.from(nets.values()).map((n) => ({ ...n, saved: saved.has(n.ssid) }));
  list.sort((a, b) =>
    Number(b.active) - Number(a.active) || Number(b.saved) - Number(a.saved) || a.ssid.localeCompare(b.ssid));
  return { radio, list };
}

export default function Wifi(props: any) {
  const raw = command(STATE, { key: "wifi", every: "3s", initial: "" });
  const query = signal("");
  const target = signal("");   // SSID waiting for a password
  const password = signal("");
  const confirm = confirmer();
  const status = flasher();

  const askPassword = (ssid: string) => { target(ssid); password(""); query(""); };

  const join = (pw: string) => {
    const ssid = target();
    if (!ssid || !password()) return;
    run(`nmcli -w 25 device wifi connect ${q(ssid)} password ${q(password())} || ` +
        `{ nmcli connection delete id ${q(ssid)}; false; }`,
        "Wi-Fi", `Could not join ${ssid}. Check the password.`);
    status.flash(`Joining ${ssid}…`, 6000);
    target("");
    password("");
  };

  return () => {
    const { radio, list } = parse(raw());
    const shown = radio ? fuzzyFilter(list, query(), "ssid") : [];
    const sel = current(shown, props);
    const active = list.find((n) => n.active);

    const pick = (ssid: string) => {
      const n = list.find((x) => x.ssid === ssid);
      if (!n) return;
      if (n.active) {
        run(`nmcli connection down id ${q(ssid)}`, "Wi-Fi", `Could not disconnect from ${ssid}.`);
        status.flash(`Disconnecting ${ssid}…`);
      } else if (n.saved || !n.security) {
        run(`nmcli -w 20 connection up id ${q(ssid)} || nmcli -w 20 device wifi connect ${q(ssid)}`,
            "Wi-Fi", `Could not join ${ssid}.`);
        status.flash(`Joining ${ssid}…`, 6000);
      } else askPassword(ssid);
    };

    const onKey = (key: string, ctrl: boolean) => {
      if (!ctrl) return;
      if (key === "t") {
        run(`nmcli radio wifi ${radio ? "off" : "on"}`, "Wi-Fi", "Could not change the Wi-Fi radio.");
        status.flash(radio ? "Turning Wi-Fi off…" : "Turning Wi-Fi on…");
      } else if (key === "r") {
        exec("nmcli device wifi rescan >/dev/null 2>&1");
        status.flash("Scanning…");
      } else if (key === "d" && sel?.saved) {
        const ssid = sel.ssid;
        confirm.ask(ssid, () => {
          run(`nmcli connection delete id ${q(ssid)}`, "Wi-Fi", `Could not forget ${ssid}.`);
          status.flash(`Forgot ${ssid}`);
        });
      }
    };

    // Password mode. The field shows dots; the real text stays in `password`.
    if (target()) {
      const dots = "•".repeat(password().length);
      return (
        <Shell
          tab="keyboard_wifi"
          value={dots}
          placeholder={`Password for ${target()}`}
          onInput={(v) => {
            if (!v && !password()) { target(""); return; }
            password(v.length < dots.length ? password().slice(0, v.length) : password() + v.slice(dots.length));
          }}
          onSubmit={join}
          rows={[]} onPick={() => {}} empty=""
          status={`Joining ${target()}`}
          hints="Enter join    Ctrl+U clear    Backspace on empty goes back"
          body={<div style={{ padding: 28 }}>
            <span style={{ fontSize: 13, color: "fg/50", textAlign: "center" }}>
              Type the password, then press Enter
            </span>
          </div>}
        />
      );
    }

    const armed = confirm.armed();
    return (
      <Shell
        tab="keyboard_wifi"
        value={query()}
        placeholder="Search Wi-Fi networks"
        onInput={(v) => query(v)}
        rows={shown.map((n) => ({
          id: n.ssid,
          title: n.ssid,
          sub: [n.active ? "Connected" : n.saved ? "Saved" : "", n.security || "Open"].filter(Boolean).join(", "),
          glyph: String(n.strength),
          live: n.active,
          accessory: n.active ? "✓" : "",
        }))}
        onPick={pick}
        empty={!raw() ? "Scanning…" : !radio ? "Wi-Fi is off. Press Ctrl+T to turn it on." : "No networks. Press Ctrl+R to scan."}
        status={armed ? `Press Ctrl+D again to forget ${armed}` : status.msg() || (active ? `Connected to ${active.ssid}` : radio ? "Not connected" : "Off")}
        alert={!!armed}
        hints={`Enter ${sel?.active ? "disconnect" : "join"}    Ctrl+D forget    Ctrl+R scan    Ctrl+T radio`}
        onKey={onKey}
      />
    );
  };
}
