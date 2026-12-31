// Front end for apill's clipboard history.
import { signal, command, fuzzyFilter, exec, close } from "apanel";
import { Shell, confirmer } from "./keyboard_ui.tsx";

const STATE = `apill clipboard list 2>&1; echo "\nRC:$?"`;

function kind(text: string) {
  if (/^#([0-9a-f]{6}|[0-9a-f]{3})$/i.test(text)) return { sub: "Color", glyph: "", swatch: text };
  if (/^https?:\/\/\S+$/i.test(text)) return { sub: "Link", glyph: "URL" };
  if (/^(~|\.{1,2})?\/\S+$/.test(text)) return { sub: "Path", glyph: "/" };
  if (/^\S+@\S+\.\S+$/.test(text)) return { sub: "Email", glyph: "@" };
  if (/[{};]|=>|^\$ |^(sudo|git|cd|cargo|npm) /.test(text)) return { sub: "Code", glyph: "<>" };
  return { sub: "Text", glyph: "Aa" };
}

function parse(raw: string) {
  const items: { index: string; text: string }[] = [];
  let problem = "";
  for (const line of raw.split("\n")) {
    const m = line.match(/^(\d+)\t(.*)$/);
    if (m) items.push({ index: m[1], text: m[2] });
    else if (/^(bar is not running|clipboard history is not)/.test(line)) problem = line;
    else if (/^RC:(?!0$)/.test(line)) problem = problem || "Could not run apill";
  }
  return { items, problem };
}

export default function Clipboard(props: any) {
  const raw = command(STATE, { key: "clip", every: "1s", initial: "" });
  const query = signal("");
  const confirm = confirmer();
  return () => {
    const { items, problem } = parse(raw());
    const shown = fuzzyFilter(items, query(), "text");

    const pick = (index: string) => {
      exec(`apill clipboard select ${Number(index)}`);
      close(0);
    };

    const onKey = (key: string, ctrl: boolean) => {
      if (ctrl && key === "x" && items.length) {
        confirm.ask("all", () => exec("apill clipboard clear"));
      }
    };

    return (
      <Shell
        tab="keyboard_clipboard"
        value={query()}
        placeholder="Search clipboard history"
        onInput={(v) => query(v)}
        rows={shown.map((it) => {
          const k = kind(it.text);
          return { id: it.index, title: it.text, sub: k.sub, glyph: k.glyph, swatch: k.swatch,
                   accessory: it.index === "0" ? "Latest" : "" };
        })}
        onPick={pick}
        empty={problem || (!raw() ? "Loading…" : items.length ? "Nothing matches that search" : "Copy something and it appears here")}
        status={confirm.armed() ? "Press Ctrl+X again to clear all" : `${items.length} items`}
        alert={!!confirm.armed()}
        hints="Enter copy    Ctrl+X clear all"
        onKey={onKey}
      />
    );
  };
}
