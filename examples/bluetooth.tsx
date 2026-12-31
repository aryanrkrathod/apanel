import { signal, command, fuzzyFilter, exec, open, close } from "apanel";
import { ActionBar, BarButton, BentoWindow, Caption, EmptyNote, NavHeader, Pill, Row, SearchField, Segment, Switch, listRows, createReporter } from "./ui.tsx";

interface BtDevice {
  mac: string;
  name: string;
  connected: boolean;
  paired: boolean;
  trusted?: boolean;
  battery?: number | null;
}

const BT_STATE_CMD = `sh -c '
  show=$(bluetoothctl show 2>/dev/null)
  if [ -z "$show" ]; then echo "MISSING"; exit 0; fi
  echo "$show" | grep -q "Powered: yes" && echo "POWER:1" || echo "POWER:0"
  echo "$show" | grep -q "Discoverable: yes" && echo "DISC:1" || echo "DISC:0"
  command -v blueman-manager >/dev/null 2>&1 && echo "GUI:blueman-manager"
  command -v blueberry >/dev/null 2>&1 && echo "GUI:blueberry"
  for d in $(bluetoothctl devices Connected 2>/dev/null | awk "{print \\$2}"); do
    bat=$(bluetoothctl info "$d" 2>/dev/null | sed -n "s/.*Battery Percentage:.*(\\([0-9]*\\)).*/\\1/p" | head -n1)
    echo "CONN:$d:$bat"
  done
  bluetoothctl devices Paired 2>/dev/null | sed "s/^Device /PAIR:/"
  bluetoothctl devices Trusted 2>/dev/null | sed "s/^Device /TRUST:/"
  bluetoothctl devices 2>/dev/null | sed "s/^Device /DEV:/"
'`;

interface BtState {
  missing: boolean;
  powered: boolean;
  discoverable: boolean;
  gui: string;
  devices: BtDevice[];
}

function isUnnamedMac(name: string): boolean {
  return /^([0-9A-Fa-f]{2}[-:]){5}[0-9A-Fa-f]{2}$/.test(name.trim());
}

function parseBluetooth(rawState: string): BtState {
  const lines = rawState.split("\n");
  let missing = false;
  let powered = false;
  let discoverable = false;
  let gui = "";
  const connBat = new Map<string, number | null>();
  const pairSet = new Set<string>();
  const trustSet = new Set<string>();
  const devMap = new Map<string, string>();

  for (let i = 0; i < lines.length; i++) {
    const l = lines[i].trim();
    if (!l) continue;
    if (l === "MISSING") missing = true;
    else if (l === "POWER:1") powered = true;
    else if (l === "POWER:0") powered = false;
    else if (l === "DISC:1") discoverable = true;
    else if (l === "DISC:0") discoverable = false;
    else if (l.startsWith("GUI:") && !gui) gui = l.slice(4).trim();
    else if (l.startsWith("CONN:")) {
      const rest = l.slice(5);
      const lastColon = rest.lastIndexOf(":");
      const mac = (lastColon > 0 ? rest.slice(0, lastColon) : rest).trim();
      const batRaw = lastColon > 0 ? rest.slice(lastColon + 1).trim() : "";
      const bat = batRaw && /^\d+$/.test(batRaw) ? parseInt(batRaw, 10) : null;
      if (mac) connBat.set(mac, bat);
    } else if (l.startsWith("PAIR:") || l.startsWith("TRUST:") || l.startsWith("DEV:")) {
      const rest = l.slice(l.indexOf(":") + 1);
      const sp = rest.indexOf(" ");
      if (sp > 0) {
        const mac = rest.slice(0, sp).trim();
        const name = rest.slice(sp + 1).trim() || mac;
        if (!devMap.has(mac) || !isUnnamedMac(name)) {
          devMap.set(mac, name);
        }
        if (l.startsWith("PAIR:")) pairSet.add(mac);
        if (l.startsWith("TRUST:")) trustSet.add(mac);
      }
    }
  }

  const devices: BtDevice[] = [];
  devMap.forEach((name, mac) => {
    const connected = connBat.has(mac);
    const paired = pairSet.has(mac);
    if (!connected && !paired && isUnnamedMac(name)) {
      return;
    }
    devices.push({
      mac,
      name,
      connected,
      paired,
      trusted: trustSet.has(mac),
      battery: connBat.get(mac) ?? null,
    });
  });

  devices.sort((a, b) => {
    if (a.connected !== b.connected) return a.connected ? -1 : 1;
    if (a.paired !== b.paired) return a.paired ? -1 : 1;
    return a.name.localeCompare(b.name);
  });

  return { missing, powered, discoverable, gui, devices };
}

export default function Bluetooth(props: { devices?: BtDevice[] }) {
  const rawState = command(BT_STATE_CMD, { every: "3s", initial: "" });
  const query = signal("");
  const powerOverride = signal<boolean | null>(null);
  const discOverride = signal<boolean | null>(null);
  const actionDev = signal<BtDevice | null>(null);
  const report = createReporter("bluetooth");

  const togglePower = (curPowered: boolean) => {
    actionDev(null);
    powerOverride(!curPowered);
    report.run(
      curPowered
        ? "bluetoothctl power off"
        : "command -v rfkill >/dev/null 2>&1 && rfkill unblock bluetooth; sleep 0.5; bluetoothctl power on",
      curPowered ? "Powering Bluetooth off..." : "Powering Bluetooth on...",
      curPowered ? "Bluetooth is off" : "Bluetooth is on"
    );
    setTimeout(() => powerOverride(null), 4000);
  };

  const toggleDiscoverable = (curDisc: boolean) => {
    discOverride(!curDisc);
    report.run(
      `bluetoothctl discoverable ${curDisc ? "off" : "on"}`,
      "Changing visibility...",
      curDisc ? "PC hidden from discovery" : "PC is now discoverable"
    );
    setTimeout(() => discOverride(null), 3000);
  };

  const connectDev = (dev: BtDevice) => {
    actionDev(null);
    report.run(`timeout 25 bluetoothctl connect ${dev.mac}`, `Connecting to ${dev.name}...`, `Connected to ${dev.name}`);
  };

  const disconnectDev = (dev: BtDevice) => {
    actionDev(null);
    report.run(`bluetoothctl disconnect ${dev.mac}`, `Disconnecting ${dev.name}...`, `Disconnected ${dev.name}`);
  };

  const toggleTrustDev = (dev: BtDevice) => {
    const nxt = !dev.trusted;
    actionDev({ ...dev, trusted: nxt });
    report.run(
      `bluetoothctl ${nxt ? "trust" : "untrust"} ${dev.mac}`,
      "Saving...",
      nxt ? `Trusted ${dev.name}` : `Untrusted ${dev.name}`
    );
  };

  const unpairDev = (dev: BtDevice) => {
    actionDev(null);
    report.run(`bluetoothctl remove ${dev.mac}`, `Unpairing ${dev.name}...`, `Unpaired ${dev.name}`);
  };

  const handleSelect = (dev: BtDevice) => {
    if (!dev) return;
    if (dev.connected || dev.paired) {
      actionDev(dev);
      return;
    }
    // Scanning again keeps a just-discovered device known while pairing.
    report.run(
      `bluetoothctl --timeout 4 scan on >/dev/null 2>&1; ` +
        `timeout 40 bluetoothctl --agent NoInputNoOutput pair ${dev.mac} && ` +
        `bluetoothctl trust ${dev.mac} && timeout 25 bluetoothctl connect ${dev.mac}`,
      `Pairing ${dev.name}...`,
      `Paired and connected ${dev.name}`
    );
  };

  return () => {
    const parsed =
      Array.isArray(props.devices) && props.devices.length > 0
        ? {
            missing: false,
            powered: true,
            discoverable: false,
            gui: "",
            devices: props.devices,
          }
        : parseBluetooth(rawState());

    const powered = powerOverride() ?? parsed.powered;
    const discoverable = discOverride() ?? parsed.discoverable;
    const q = query();
    const filtered = fuzzyFilter(parsed.devices, q, ["name", "mac"]);
    const status = report.text();
    const actTarget = actionDev();

    const caption =
      status ??
      (parsed.missing
        ? "NO BLUETOOTH ADAPTER"
        : !powered
        ? "BLUETOOTH IS OFF"
        : discoverable
        ? "DISCOVERABLE"
        : "");

    const mine = (d: BtDevice) => d.connected || d.paired;

    const deviceRow = (item: BtDevice, selected: boolean) => {
      const group = q ? filtered : filtered.filter((d) => mine(d) === mine(item));
      const index = group.findIndex((d) => d.mac === item.mac);
      const opened = actTarget?.mac === item.mac;
      const battery = item.battery != null ? ` · ${item.battery}%` : "";
      return (
        <div style={{ gap: 0 }}>
          {!q && index === 0 ? (
            <div style={{ paddingTop: mine(item) ? 0 : 10 }}>
              <Caption text={mine(item) ? "MY DEVICES" : "NEARBY"} />
            </div>
          ) : null}
          <Segment height={opened ? 100 : 52} first={index === 0} last={index === group.length - 1} open={opened}>
            <Row
              id={item.mac}
              title={item.name}
              sub={
                opened
                  ? `${item.mac}${actTarget?.trusted ? " · Trusted" : ""}${battery}`
                  : item.connected
                  ? `Connected${battery}`
                  : item.paired
                  ? item.trusted
                    ? "Paired · Trusted"
                    : "Paired"
                  : item.mac
              }
              trail={opened ? "×" : item.connected ? "✓" : item.paired ? "›" : "Pair"}
              selected={selected && !opened}
              onClick={() => (opened ? actionDev(null) : handleSelect(item))}
              onRightClick={() => actionDev(item)}
            />
            {opened && actTarget ? (
              <div style={{ display: "flex", height: 40, paddingHorizontal: 10, gap: 8 }}>
                <div style={{ flexGrow: 1 }} />
                <Pill label={actTarget.trusted ? "Untrust" : "Trust"} width={78} onClick={() => toggleTrustDev(actTarget)} />
                <Pill label="Forget" width={70} onClick={() => unpairDev(actTarget)} />
                {actTarget.connected ? (
                  <Pill label="Disconnect" primary width={108} onClick={() => disconnectDev(actTarget)} />
                ) : (
                  <Pill label="Connect" primary width={96} onClick={() => connectDev(actTarget)} />
                )}
              </div>
            ) : null}
          </Segment>
        </div>
      );
    };

    return (
      <BentoWindow name="bluetooth" slide={0}>
        <NavHeader title="Bluetooth" onBack={() => open("control_centre")} right={<Switch on={powered} onClick={() => togglePower(powered)} />} />

        <SearchField value={q} placeholder="Search" onChange={(v) => query(v)} />

        {caption ? <Caption text={caption} color={status ? "accent" : "fg/45"} /> : null}

        <select items={parsed.devices} filter={q} fields="name,mac" gap={0} max={listRows((actTarget ? 48 : 0) + 46)} onSelect={handleSelect}>
          {deviceRow}
        </select>

        {filtered.length === 0 ? (
          <EmptyNote message={powered ? "No devices found (click Scan below)" : "Turn Bluetooth on to list devices"} />
        ) : null}

        <div style={{ flexGrow: 1 }} />
        <ActionBar>
          <BarButton
            label="Scan"
            onClick={() => {
              report.run("bluetoothctl --timeout 8 scan on >/dev/null", "Scanning for 8s...", "Scan finished");
            }}
          />
          <BarButton label="Discoverable" on={discoverable} onClick={() => toggleDiscoverable(discoverable)} />
          {parsed.gui ? (
            <BarButton
              label="Advanced"
              onClick={() => {
                exec(parsed.gui);
                close(0);
              }}
            />
          ) : null}
        </ActionBar>
      </BentoWindow>
    );
  };
}
