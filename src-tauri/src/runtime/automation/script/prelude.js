// The script API, over the engine's native functions. Every call is synchronous and uses the
// automation API's operation and argument names.

globalThis.AutomationError = class AutomationError extends Error {
  constructor(message, kind, closest) {
    super(message);
    this.name = "AutomationError";
    this.kind = kind;
    this.closest = closest;
  }
};

function call(op, args) {
  return __call(op, JSON.stringify(args ?? {}));
}

function regexSource(regex) {
  return (regex.flags.includes("i") ? "(?i)" : "") + regex.source;
}

// Refs ("@e5"), points ([x, y]) and missing values pass through; selectors have their regular
// expressions turned into the `textMatches` strings the API expects.
function toSelector(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return value;
  }
  const selector = {};
  for (const [field, entry] of Object.entries(value)) {
    if ((field === "text" || field === "textMatches") && entry instanceof RegExp) {
      selector.textMatches = regexSource(entry);
    } else if (field === "within" || field === "near") {
      selector[field] = toSelector(entry);
    } else {
      selector[field] = entry;
    }
  }
  return selector;
}

function describe(value) {
  if (typeof value === "string") {
    return value;
  }
  if (value instanceof Error) {
    return String(value);
  }
  return JSON.stringify(value) ?? String(value);
}

function log(...values) {
  __log(values.map(describe).join(" "));
}

function sleep(ms) {
  __sleep(ms);
}

function rand(min, max) {
  return min + Math.floor(Math.random() * (max - min + 1));
}

const store = {
  get(key, fallback) {
    const json = __store_get(key);
    return json === undefined ? fallback : JSON.parse(json);
  },
  set(key, value) {
    __store_set(key, JSON.stringify(value ?? null));
  },
};

function tap(target) {
  return call("tap", { target: toSelector(target) });
}

function longPress(target, ms) {
  return call("long_press", { target: toSelector(target), ms });
}

function swipe(from, to, ms) {
  return call("swipe", { from, to, ms });
}

function scroll(direction, { target, until, max } = {}) {
  return call("scroll", { direction, target: toSelector(target), until: toSelector(until), max });
}

function type(text, into) {
  return call("type", { text, into: toSelector(into) });
}

function key(name) {
  return call("key", { name });
}

function back() {
  return call("back");
}

function home() {
  return call("home");
}

function recents() {
  return call("recents");
}

function tapBurst(point, count, intervalMs) {
  return call("tap_burst", { point, count, interval_ms: intervalMs });
}

function snapshot({ bounds } = {}) {
  return call("snapshot", { bounds });
}

function find(selector) {
  const text = call("find", { selector: toSelector(selector) });
  return text === "no match" ? [] : text.split("\n");
}

function exists(selector) {
  return find(selector).length > 0;
}

function waitFor(selector, { timeoutMs } = {}) {
  return call("wait_for", { selector: toSelector(selector), timeout_ms: timeoutMs });
}

function waitSettled() {
  return call("wait_settled") === "settled";
}

function deviceState() {
  return call("device_state");
}

function apps() {
  return call("apps");
}

function launch(pkg) {
  return call("launch", { package: pkg });
}

function stopApp(pkg) {
  return call("stop_app", { package: pkg });
}

function openUrl(url) {
  return call("open_url", { url });
}

function watch(name, when, then) {
  return call("watch", { name, when: toSelector(when), then });
}

function unwatch(name) {
  return call("unwatch", { name });
}
