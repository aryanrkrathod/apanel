// Lightweight Plain JSX + Signals runtime evaluated inside QuickJS.
// Zero React hooks, zero virtual-DOM reconciliation: components execute setup once
// and return either static JSX or a render closure `() => <JSX />`.

(function () {
  const __Fragment = Symbol.for("apanel.fragment");
  globalThis.__Fragment = __Fragment;

  let renderProps = {};
  const propsProxy = new Proxy(
    {},
    {
      get(_, key) {
        return renderProps[key];
      },
      has(_, key) {
        return key in renderProps;
      },
      ownKeys() {
        return Reflect.ownKeys(renderProps);
      },
      getOwnPropertyDescriptor(_, key) {
        return Object.getOwnPropertyDescriptor(renderProps, key);
      },
    }
  );

  let dirty = false;
  let mountedComp = null;
  let mountedTarget = null;
  let mountedRender = null;

  let nextCbId = 1;
  let cbMap = new Map();

  let nextTimerId = 1;
  const timerMap = new Map();

  function host(op, arg) {
    return globalThis.__host(op, arg === undefined ? "null" : JSON.stringify(arg));
  }

  function formatArgs(args) {
    return args
      .map((a) => {
        if (typeof a === "string") return a;
        try {
          return JSON.stringify(a);
        } catch (_) {
          return String(a);
        }
      })
      .join(" ");
  }

  globalThis.console = {
    log: (...args) => host("log", { level: "info", msg: formatArgs(args) }),
    info: (...args) => host("log", { level: "info", msg: formatArgs(args) }),
    warn: (...args) => host("log", { level: "warn", msg: formatArgs(args) }),
    error: (...args) => host("log", { level: "error", msg: formatArgs(args) }),
  };

  function flattenChildren(list, out) {
    for (let i = 0; i < list.length; i++) {
      const c = list[i];
      if (Array.isArray(c)) {
        flattenChildren(c, out);
      } else if (typeof c === "function" && c.__isSignal) {
        const v = c();
        if (Array.isArray(v)) {
          flattenChildren(v, out);
        } else if (v !== null && v !== undefined && typeof v !== "boolean") {
          out.push(v);
        }
      } else if (c !== null && c !== undefined && typeof c !== "boolean") {
        out.push(c);
      }
    }
    return out;
  }

  function h(type, props, ...children) {
    const p = props ? Object.assign({}, props) : {};
    const flat = flattenChildren(children, []);
    if (flat.length === 1) {
      p.children = flat[0];
    } else if (flat.length > 1) {
      p.children = flat;
    } else if (p.children !== undefined) {
      const existing = flattenChildren(Array.isArray(p.children) ? p.children : [p.children], []);
      if (existing.length > 0) flat.push(...existing);
    }
    return {
      $$vnode: true,
      type,
      props: p,
      children: flat,
    };
  }
  globalThis.__h = h;

  // Fine-grained reactive signal: call `s()` to read, `s(next)` or `s.set(next)` to update.
  function signal(initial) {
    let val = typeof initial === "function" ? initial() : initial;
    function sig(next) {
      if (arguments.length === 0) return val;
      const resolved = typeof next === "function" ? next(val) : next;
      if (!Object.is(val, resolved)) {
        val = resolved;
        dirty = true;
      }
      return val;
    }
    sig.set = (next) => {
      const resolved = typeof next === "function" ? next(val) : next;
      if (!Object.is(val, resolved)) {
        val = resolved;
        dirty = true;
      }
    };
    sig.peek = () => val;
    sig.__isSignal = true;
    return sig;
  }

  function derived(fn) {
    const d = () => fn();
    d.__isSignal = true;
    return d;
  }

  // ---- Timers wired to host single-threaded poll(2) loop ----
  function scheduleTimer(fn, ms, repeat) {
    if (typeof fn !== "function") return 0;
    const id = nextTimerId++;
    const delay = Math.max(0, Number(ms) || 0);
    timerMap.set(id, { fn, delay, repeat });
    host("timer_add", { id, ms: delay, repeat: !!repeat });
    return id;
  }

  function cancelTimer(id) {
    const num = Number(id) || 0;
    if (timerMap.delete(num)) {
      host("timer_clear", { id: num });
    }
  }

  globalThis.setTimeout = (fn, ms) => scheduleTimer(fn, ms, false);
  globalThis.setInterval = (fn, ms) => scheduleTimer(fn, Math.max(10, Number(ms) || 0), true);
  globalThis.clearTimeout = cancelTimer;
  globalThis.clearInterval = cancelTimer;

  // ---- Zero-ceremony system & shell signal helpers ----
  function system(name, fallback) {
    const key = String(name || "");
    const read = () => {
      const val = host("use_source", key);
      return val === null || val === undefined ? (fallback !== undefined ? fallback : null) : val;
    };
    read.__isSignal = true;
    // Register & sample eagerly once so timers / /proc watchers start on mount.
    read();
    return read;
  }

  function parseEveryMs(v) {
    if (v === undefined || v === null) return null;
    if (typeof v === "number") return v > 0 ? Math.round(v) : null;
    const s = String(v).trim().toLowerCase();
    if (!s) return null;
    if (s.endsWith("ms")) return Math.max(1, parseInt(s.slice(0, -2), 10) || 0);
    if (s.endsWith("s")) return Math.max(1, Math.round((parseFloat(s.slice(0, -1)) || 0) * 1000));
    if (s.endsWith("m")) return Math.max(1, Math.round((parseFloat(s.slice(0, -1)) || 0) * 60000));
    const n = parseInt(s, 10);
    return Number.isFinite(n) && n > 0 ? n : null;
  }

  function command(cmdOrName, optsOrCmd, maybeOpts) {
    let name;
    let cmd;
    let o;
    if (typeof optsOrCmd === "string") {
      name = String(cmdOrName);
      cmd = optsOrCmd;
      o = maybeOpts && typeof maybeOpts === "object" ? maybeOpts : {};
    } else {
      cmd = String(cmdOrName || "");
      o = optsOrCmd && typeof optsOrCmd === "object" ? optsOrCmd : {};
      name = o.key ? String(o.key) : "__cmd_" + cmd;
    }
    const spec = {
      name,
      cmd,
      parse: o.parse ? String(o.parse) : "text",
      every_ms: parseEveryMs(o.every),
      path: o.path ? String(o.path) : null,
      default: o.initial !== undefined ? o.initial : (o.default !== undefined ? o.default : null),
    };
    const read = () => host("use_command", spec);
    read.__isSignal = true;
    // Register hook immediately on mount so async spawn begins on first frame.
    read();
    return read;
  }

  function theme(overrides) {
    return host("use_theme", overrides && typeof overrides === "object" ? overrides : null);
  }

  function exec(cmd) {
    host("exec", String(cmd || ""));
  }

  function close(val) {
    host("close", val === undefined ? null : val);
  }

  function print(text) {
    host("print", text === undefined || text === null ? "" : String(text));
  }

  function open(target) {
    host("open", String(target || ""));
  }

  function readFile(path) {
    const res = host("read_file", String(path || ""));
    return typeof res === "string" ? res : null;
  }

  function writeFile(path, content) {
    const ok = host("write_file", {
      path: String(path || ""),
      content: content === undefined || content === null ? "" : String(content),
    });
    if (ok) dirty = true;
    return !!ok;
  }

  // VSCode/fzf-style subsequence fuzzy matcher for lists, pickers, and launchers
  function fuzzyScore(hay, needle) {
    const n = needle.toLowerCase();
    if (!n) return 1;
    const h = String(hay || "").toLowerCase();
    if (!h) return null;
    let hi = 0;
    let score = 0;
    let run = 0;
    let firstMatch = -1;
    for (let ni = 0; ni < n.length; ni++) {
      const nc = n[ni];
      let found = -1;
      for (; hi < h.length; hi++) {
        if (h[hi] === nc) {
          found = hi;
          break;
        }
      }
      if (found < 0) return null;
      if (firstMatch < 0) firstMatch = found;
      if (found === 0 || " /_-.:".includes(h[found - 1])) {
        score += 12;
      }
      run = hi > 0 && h[found - 1] === n[ni - 1] ? run + 1 : 1;
      score += 4 + run * 3;
      hi = found + 1;
    }
    score -= Math.floor(h.length / 8);
    if (firstMatch >= 0) score -= Math.min(firstMatch, 15);
    return score;
  }

  function fuzzyFilter(items, query, keyOrFn) {
    if (!Array.isArray(items)) return [];
    const q = String(query || "").trim();
    if (!q) return items.slice();
    const getText =
      typeof keyOrFn === "function"
        ? keyOrFn
        : typeof keyOrFn === "string"
        ? (item) => (item && typeof item === "object" ? item[keyOrFn] : item)
        : (item) => {
            if (typeof item === "string") return item;
            if (item && typeof item === "object") {
              return item.label || item.name || item.title || item.text || JSON.stringify(item);
            }
            return String(item);
          };
    const scored = [];
    for (let i = 0; i < items.length; i++) {
      const it = items[i];
      const s = fuzzyScore(getText(it), q);
      if (s !== null) {
        scored.push({ it, s, i });
      }
    }
    scored.sort((a, b) => (b.s !== a.s ? b.s - a.s : a.i - b.i));
    return scored.map((x) => x.it);
  }

  function Window(props) {
    const p = Object.assign({}, props);
    const children = p.children;
    delete p.children;
    return h("__window__", p, children);
  }

  const exportsObj = {
    h,
    Fragment: __Fragment,
    Window,
    signal,
    derived,
    system,
    command,
    theme,
    exec,
    sh: exec,
    close,
    exit: close,
    print,
    open,
    readFile,
    writeFile,
    fuzzyFilter,
  };

  globalThis.__apanel = exportsObj;
  Object.assign(globalThis, {
    h,
    Fragment: __Fragment,
    Window,
    signal,
    derived,
    system,
    command,
    theme,
    exec,
    sh: exec,
    close,
    exit: close,
    print,
    open,
    readFile,
    writeFile,
    fuzzyFilter,
  });

  function registerCb(fn) {
    if (typeof fn !== "function") return undefined;
    const id = nextCbId++;
    cbMap.set(id, fn);
    return id;
  }

  function serializeProps(rawProps) {
    const out = {};
    const keys = Object.keys(rawProps);
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      if (k === "children" || k === "key") continue;
      const v = rawProps[k];
      if (v === undefined) continue;
      if (typeof v === "function") {
        if (v.__isSignal) {
          out[k] = v();
        } else {
          out[k] = { __cb: registerCb(v) };
        }
      } else {
        out[k] = v;
      }
    }
    return out;
  }

  function expandVNode(node, out) {
    if (node === null || node === undefined || typeof node === "boolean") {
      return;
    }
    if (Array.isArray(node)) {
      for (let i = 0; i < node.length; i++) {
        expandVNode(node[i], out);
      }
      return;
    }
    if (typeof node === "function") {
      if (node.__isSignal) {
        expandVNode(node(), out);
      }
      return;
    }
    if (typeof node === "string" || typeof node === "number" || typeof node === "bigint") {
      out.push(String(node));
      return;
    }
    if (!node || !node.$$vnode) {
      out.push(String(node));
      return;
    }
    if (node.type === __Fragment) {
      for (let i = 0; i < node.children.length; i++) {
        expandVNode(node.children[i], out);
      }
      return;
    }
    if (typeof node.type === "function") {
      const rendered = node.type(node.props || {});
      expandVNode(typeof rendered === "function" ? rendered(node.props || {}) : rendered, out);
      return;
    }

    // Support `<select items={...} filter={q} fields="a,b" max={8} onSelect={...}>{(item, sel) => ...}</select>`
    if (node.type === "select" && node.props && Array.isArray(node.props.items)) {
      const p = Object.assign({}, node.props);
      const query = String(typeof p.filter === "function" ? p.filter() : (p.filter || ""));
      const fields = p.fields ? String(p.fields).split(",").map((s) => s.trim()).filter(Boolean) : undefined;
      const filtered = query
        ? fuzzyFilter(p.items, query, (it) => {
            if (!fields || typeof it !== "object" || !it) return String(it);
            return fields.map((f) => it[f] || "").join(" ");
          })
        : p.items;
      const maxVis = Math.max(1, Number(p.max || p.maxVisible || 8));
      const maxScroll = Math.max(0, filtered.length - maxVis);
      const selIdx = Math.min(
        Math.max(0, Number(renderProps._selected ?? p.selected ?? 0)),
        Math.max(0, filtered.length - 1)
      );
      let start = Number(renderProps._scroll);
      if (!Number.isFinite(start)) {
        start = selIdx >= maxVis ? selIdx + 1 - maxVis : 0;
      }
      start = Math.min(Math.max(0, Math.floor(start)), maxScroll);
      const end = Math.min(filtered.length, start + maxVis);
      const renderFn = node.children.find((c) => typeof c === "function" && !c.__isSignal);
      p.items = filtered;
      p.selected = selIdx;
      p.scroll = start;
      if (renderFn) {
        const renderedRows = [];
        for (let i = start; i < end; i++) {
          const v = renderFn(filtered[i], i === selIdx);
          expandVNode(v, renderedRows);
        }
        p.__renderedRows = renderedRows;
      }
      out.push({
        tag: "select",
        props: serializeProps(p),
        children: [],
      });
      return;
    }

    const serChildren = [];
    for (let i = 0; i < node.children.length; i++) {
      expandVNode(node.children[i], serChildren);
    }
    out.push({
      tag: String(node.type),
      props: serializeProps(node.props || {}),
      children: joinText(serChildren),
    });
  }

  // As in a browser, neighbouring text is one run: `CPU: {n}%` is a single line.
  function joinText(list) {
    const out = [];
    for (const item of list) {
      if (typeof item === "string" && typeof out[out.length - 1] === "string") {
        out[out.length - 1] += item;
      } else {
        out.push(item);
      }
    }
    return out;
  }

  function resolveRootComponent(targetWin) {
    const root = globalThis.__apanel_root;
    if (!root) throw new Error("No module loaded");
    if (targetWin) {
      if (root.named && typeof root.named[targetWin] === "function") {
        return root.named[targetWin];
      }
      if (typeof root.default === "function" && root.default.name === targetWin) {
        return root.default;
      }
      throw new Error("window component `" + targetWin + "` not found");
    }
    if (typeof root.default === "function") return root.default;
    if (root.named) {
      const keys = Object.keys(root.named);
      for (let i = 0; i < keys.length; i++) {
        if (typeof root.named[keys[i]] === "function") {
          return root.named[keys[i]];
        }
      }
    }
    throw new Error("No default component or PascalCase function component exported");
  }

  globalThis.__renderApp = function (propsObj, targetWin) {
    renderProps = propsObj && typeof propsObj === "object" ? propsObj : {};
    const key = targetWin || null;
    const comp = resolveRootComponent(key);

    nextCbId = 1;
    cbMap = new Map();
    dirty = false;

    let vnode;
    if (mountedComp !== comp || mountedTarget !== key) {
      mountedComp = comp;
      mountedTarget = key;
      const first = comp(propsProxy);
      if (typeof first === "function" && !first.__isSignal) {
        mountedRender = first;
        vnode = mountedRender(propsProxy);
      } else {
        mountedRender = null;
        vnode = first;
      }
    } else if (mountedRender) {
      vnode = mountedRender(propsProxy);
    } else {
      vnode = comp(propsProxy);
    }

    const out = [];
    expandVNode(vnode, out);
    return { nodes: out };
  };

  function makeInputEvent(rawVal) {
    return {
      target: {
        value: rawVal,
        valueAsNumber: Number(rawVal),
      },
      currentTarget: {
        value: rawVal,
        valueAsNumber: Number(rawVal),
      },
      preventDefault() {},
      stopPropagation() {},
      valueOf() {
        return rawVal;
      },
      toString() {
        return String(rawVal);
      },
    };
  }

  globalThis.__invokeCb = function (cbId, eventArg) {
    dirty = false;
    const fn = cbMap.get(Number(cbId));
    if (typeof fn !== "function") {
      return { dirty: false };
    }
    let arg = eventArg;
    if (eventArg && typeof eventArg === "object" && eventArg.__inputEvent) {
      arg = makeInputEvent(eventArg.value);
    } else if (eventArg && typeof eventArg === "object" && (eventArg.__clickEvent || eventArg.__keyEvent)) {
      arg = Object.assign({ preventDefault() {}, stopPropagation() {} }, eventArg);
    }
    fn(arg);
    return { dirty };
  };

  globalThis.__fireTimer = function (id) {
    dirty = false;
    const entry = timerMap.get(Number(id));
    if (!entry) return { dirty: false };
    if (!entry.repeat) {
      timerMap.delete(Number(id));
    }
    entry.fn();
    return { dirty };
  };
})();
