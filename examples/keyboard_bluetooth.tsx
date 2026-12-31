import { signal, command, fuzzyFilter, exec } from "apanel";
import { Shell, run, q, current, confirmer, flasher } from "./keyboard_ui.tsx";

const STATE = String.raw`
s=$(bluetoothctl show 2>/dev/null)
[ -z "$s" ] && { echo MISSING; exit 0; }
echo "$s" | grep -q "Powered: yes" && echo ON || echo OFF
bluetoothctl devices 2>/dev/null | sed 's/^Device /DEV:/'
bluetoothctl devices Paired 2>/dev/null | sed 's/^Device /PAIR:/'
bluetoothctl devices Trusted 2>/dev/null | sed 's/^Device /TRUST:/'
for d in $(bluetoothctl devices Connected 2>/dev/null | awk '{print $2}'); do
  b=$(bluetoothctl info "$d" 2>/dev/null | sed -n 's/.*Battery Percentage:.*(\([0-9]*\)).*/\1/p')
  echo "CONN:$d $b"
done
`;

interface Dev { mac: string; name: string; connected: boolean; paired: boolean; trusted: boolean; battery: string }

function parse(raw: string) {
  const lines = raw.split("\n");
  const devs = new Map<string, Dev>();
  for (const line of lines) {
    const m = line.match(/^(DEV|PAIR|TRUST|CONN):([0-9A-Fa-f:]{17}) ?(.*)$/);
    if (!m) continue;
    const [, kind, mac, rest] = m;
    const d = devs.get(mac) ?? { mac, name: "", connected: false, paired: false, trusted: false, battery: "" };
    if (kind === "CONN") { d.connected = true; d.battery = rest; }
    else {
      d.name = rest || d.name;
      if (kind === "PAIR") d.paired = true;
      if (kind === "TRUST") d.trusted = true;
    }
    devs.set(mac, d);
  }
  // Hide anonymous neighbours that only advertise an address.
  const list = Array.from(devs.values()).filter((d) =>
    d.paired || d.connected || !/^([0-9A-F]{2}-){5}[0-9A-F]{2}$/i.test(d.name));
  list.sort((a, b) =>
    Number(b.connected) - Number(a.connected) || Number(b.paired) - Number(a.paired) || a.name.localeCompare(b.name));
  return { missing: lines.includes("MISSING"), on: lines.includes("ON"), list };
}

export default function Bluetooth(props: any) {
  const raw = command(STATE, { key: "bt", every: "3s", initial: "" });
  const query = signal("");
  const confirm = confirmer();
  const status = flasher();

  return () => {
    const { missing, on, list } = parse(raw());
    const shown = on ? fuzzyFilter(list, query(), "name") : [];
    const sel = current(shown, props);
    const linked = list.filter((d) => d.connected).length;

    const pick = (mac: string) => {
      const d = list.find((x) => x.mac === mac);
      if (!d) return;
      if (d.connected) {
        run(`bluetoothctl disconnect ${mac}`, "Bluetooth", `Could not disconnect ${d.name}.`);
        status.flash(`Disconnecting ${d.name}…`);
      } else if (d.paired) {
        run(`timeout 20 bluetoothctl connect ${mac}`, "Bluetooth", `Could not connect ${d.name}.`);
        status.flash(`Connecting ${d.name}…`, 6000);
      } else {
        run(`timeout 40 bluetoothctl --agent NoInputNoOutput pair ${mac} && ` +
            `bluetoothctl trust ${mac} && timeout 20 bluetoothctl connect ${mac}`,
            "Bluetooth", `Could not pair ${d.name}. Put it in pairing mode and try again.`);
        status.flash(`Pairing ${d.name}…`, 8000);
      }
    };

    const onKey = (key: string, ctrl: boolean) => {
      if (!ctrl || missing) return;
      if (key === "t") {
        run(on ? "bluetoothctl power off" : "rfkill unblock bluetooth 2>/dev/null; bluetoothctl power on",
            "Bluetooth", "Could not change Bluetooth power.");
        status.flash(on ? "Turning Bluetooth off…" : "Turning Bluetooth on…");
      } else if (key === "r" && on) {
        exec("bluetoothctl --timeout 8 scan on >/dev/null 2>&1");
        status.flash("Scanning for 8 seconds…", 8000);
      } else if (key === "e" && sel?.paired) {
        run(`bluetoothctl ${sel.trusted ? "untrust" : "trust"} ${sel.mac}`, "Bluetooth", "Could not change trust.");
        status.flash(`${sel.trusted ? "Untrusting" : "Trusting"} ${sel.name}`);
      } else if (key === "d" && sel?.paired) {
        const { mac, name } = sel;
        confirm.ask(mac, () => {
          run(`bluetoothctl remove ${mac}`, "Bluetooth", `Could not remove ${name}.`);
          status.flash(`Removed ${name}`);
        });
      }
    };

    const armed = confirm.armed();
    return (
      <Shell
        tab="keyboard_bluetooth"
        value={query()}
        placeholder="Search Bluetooth devices"
        onInput={(v) => query(v)}
        rows={shown.map((d) => ({
          id: d.mac,
          title: d.name || d.mac,
          sub: [d.connected ? "Connected" : d.paired ? "Paired" : "Available", d.trusted ? "Trusted" : ""].filter(Boolean).join(", "),
          live: d.connected,
          accessory: d.battery ? `${d.battery}%` : d.connected ? "✓" : "",
        }))}
        onPick={pick}
        empty={!raw() ? "Looking for devices…" : missing ? "No Bluetooth adapter found" : !on ? "Bluetooth is off. Press Ctrl+T to turn it on." : "No devices. Press Ctrl+R to scan."}
        status={armed ? "Press Ctrl+D again to remove this device" : status.msg() || (!on ? "Off" : linked ? `${linked} connected` : "Not connected")}
        alert={!!armed}
        hints={`Enter ${sel?.connected ? "disconnect" : sel?.paired ? "connect" : "pair"}    Ctrl+D remove    Ctrl+E trust    Ctrl+R scan    Ctrl+T power`}
        onKey={onKey}
      />
    );
  };
}
