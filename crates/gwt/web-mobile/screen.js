// Runs the computer's own web pages inside the phone's page (Issue #6476). It
// gets their files and everything they show from the page around it, over one
// port, and has nothing else: see `screen.html`. It holds no secret, and the
// page around it believes nothing it says without looking at it.

"use strict";

(() => {
  // Anybody can show this page in a frame of theirs. Only a frame without an
  // origin is far from the phone's keys, so nothing is run anywhere else.
  if (self.origin !== "null") return;

  /// The names under which the modules ask for each other.
  const NAME = "gwt:";
  const ASKS_FOR = /(\bfrom\s*|\bimport\s*\(\s*|\bimport\s*)(["'])((?:\/|\.\.?\/)[^"'\n]+?\.m?js)\2/g;
  /// A page without an origin may not change its address, so the pages find
  /// theirs at `gwtPlace`.
  const ADDRESS = /\b(window|win|view|defaultView|globalThis)(\??)\.location\b/g;

  let port;
  /// Opens one of the computer's screens, once its pages are there.
  let open;
  /// The one that was chosen before that.
  let chosen = null;
  /// The files that are on their way to the computer.
  const sending = new Map();
  /// The connections of the pages, while each lives. gwt's pages connect twice:
  /// for their project, and for the whole computer, which a phone does not get.
  let project = null;

  addEventListener("message", event => {
    // And only the phone's own page, from the same place, may start it.
    if (event.source !== parent || event.origin !== new URL(location.href).origin || port || !event.ports[0]) return;
    port = event.ports[0];
    port.onmessage = ({ data }) => receive(data);
    start(event.data).catch(error => port.postMessage({ failed: String(error?.message ?? error) }));
  });

  function receive({ open: opened, text, closed, screen, file }) {
    if (screen) return open ? open(screen) : void (chosen = screen);
    if (file) return told(file);
    if (!project) return;
    if (opened) project.opened();
    else if (closed) project.ended();
    else if (typeof text === "string") project.dispatchEvent(new MessageEvent("message", { data: text }));
  }

  /// What the page around says of one of those files.
  function told({ id, written, kept, problem }) {
    const waiting = sending.get(id);
    if (written !== undefined) return waiting?.onProgress?.({ loaded: written, total: waiting.file.size });
    sending.delete(id);
    if (kept) waiting?.resolve({ upload_id: kept, filename: waiting.file.name || "file", mime_type: waiting.file.type || null, size: waiting.file.size });
    else waiting?.reject(new Error(problem));
  }

  /// What the person wrote or chose in the pages and that did not go yet. It is
  /// lost with this page, so the page around keeps it. A page empties or closes
  /// a field once its words went, but also when it shows another task and keeps
  /// them, and no event tells of either. So the fields are looked at, and only
  /// what the person sent or took out before is over. Everything else counts
  /// until this page goes.
  const unsent = new Set();
  const FIELDS = 'textarea, input[type="text"], input:not([type])';
  const LOOK_MS = 1_000;
  let looking = null;
  let isTold = false;

  function tell() {
    if (Boolean(unsent.size) !== isTold) port.postMessage({ writes: (isTold = !isTold) });
    if (isTold) looking ??= setInterval(look, LOOK_MS);
    else looking = clearInterval(looking) ?? null;
  }

  /// Where these words or this file are on the page now. Words that come back
  /// may stand in a field that was made anew.
  function nodeOf({ node, words, file }) {
    if (file) return [...document.querySelectorAll("form [data-file]")].find(row => row.dataset.file === file);
    const has = field => field?.isConnected && field.value === words;
    if (has(node)) return node;
    const taken = new Set([...unsent].map(one => one.node));
    return [...document.querySelectorAll(FIELDS)].find(field => has(field) && !taken.has(field));
  }

  const isBusy = node => node.readOnly || node.disabled || Boolean(node.querySelector("button:disabled"));

  function look() {
    for (const one of unsent) {
      const node = nodeOf(one);
      if (!node && one.goes) unsent.delete(one);
      // What the computer did not take stands there again.
      else Object.assign(one, { node: node ?? null, goes: one.goes && isBusy(node) });
    }
    tell();
  }

  /// The person sends or takes out what stands in here.
  function goes(has) {
    look();
    for (const one of unsent) if (one.node && has(one.node)) one.goes = true;
  }

  function wrote({ target }) {
    if (!target.matches?.(FIELDS)) return;
    let one = [...unsent].find(({ node }) => node === target);
    if (!target.value.trim()) unsent.delete(one);
    else {
      if (!one) unsent.add((one = { node: target }));
      Object.assign(one, { words: target.value, goes: false });
    }
    tell();
  }

  function followFields() {
    // Before the first letter for another task, whose field may be the same one.
    addEventListener("beforeinput", look, true);
    addEventListener("input", wrote, true);
    addEventListener("submit", ({ target }) => goes(node => target.contains(node)), true);
    // gwt sends by this key without the form.
    addEventListener("keydown", ({ key, target }) => key === "Enter" && goes(node => node === target), true);
    addEventListener("click", ({ target }) => goes(node => node.matches("[data-file]") && node.contains(target.closest?.("button"))), true);
  }

  /// In place of gwt's own way over HTTP: see `attachment-upload.js`.
  const upload = ({ file, onProgress, signal }) => new Promise((resolve, reject) => {
    const id = crypto.randomUUID();
    const name = file.name || "file";
    // A page may try the same one again.
    if (![...unsent].some(one => one.file === name)) unsent.add({ file: name });
    tell();
    sending.set(id, { file, onProgress, resolve, reject });
    signal?.addEventListener("abort", () => {
      port.postMessage({ takeBack: id });
      told({ id, problem: "upload aborted" });
    });
    port.postMessage({ upload: file, name, id });
  });

  class Connection extends EventTarget {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;

    constructor(url) {
      super();
      Object.assign(this, { url: String(url), readyState: 0, bufferedAmount: 0, binaryType: "blob", protocol: "", extensions: "" });
      for (const kind of ["open", "message", "close", "error"]) this.addEventListener(kind, event => this[`on${kind}`]?.(event));
      if (new URL(url).searchParams.has("repo_hash")) {
        project?.ended();
        project = this;
        port.postMessage({ connect: true });
      } else setTimeout(() => this.opened());
    }

    opened() {
      if (this.readyState) return;
      this.readyState = 1;
      this.dispatchEvent(new Event("open"));
    }

    send(text) {
      if (this.readyState === 1 && this === project && typeof text === "string") port.postMessage({ ask: text });
    }

    close() {
      if (this === project) port.postMessage({ disconnect: true });
      this.ended();
    }

    ended() {
      if (this.readyState === 3) return;
      this.readyState = 3;
      if (this === project) project = null;
      setTimeout(() => this.dispatchEvent(new CloseEvent("close", { code: 1006 })));
    }
  }
  for (const name of ["CONNECTING", "OPEN", "CLOSING", "CLOSED"]) Connection.prototype[name] = Connection[name];

  /// What a page keeps lasts as long as the frame: it has no storage of its own.
  function storage() {
    const kept = new Map();
    return {
      get length() { return kept.size; },
      key: index => [...kept.keys()][index] ?? null,
      getItem: key => kept.get(String(key)) ?? null,
      setItem: (key, value) => void kept.set(String(key), String(value)),
      removeItem: key => void kept.delete(String(key)),
      clear: () => kept.clear(),
    };
  }

  /// Another page than this one: the page around starts it, or says that the
  /// phone has none such.
  const go = address => {
    const url = new URL(address, gwtPlace.href);
    port.postMessage(url.origin === gwtPlace.origin ? { go: url.pathname + url.search } : { link: url.href });
  };

  function keepPlace(start) {
    let at = new URL(start, location.href);
    const place = { assign: go, replace: go, reload: () => go(at.href), toString: () => at.href };
    for (const part of ["href", "origin", "protocol", "host", "hostname", "port", "pathname", "search", "hash"]) {
      Object.defineProperty(place, part, { get: () => at[part], set: part === "href" ? go : undefined });
    }
    window.gwtPlace = place;
    // The browser's own history keeps each address beside what a page keeps.
    for (const name of ["pushState", "replaceState"]) {
      const change = history[name].bind(history);
      history[name] = (state, title, url) => {
        if (url != null) at = new URL(url, at);
        change({ ...state, gwtHref: at.href }, "");
      };
    }
    history.replaceState(null, "", at.href);
    addEventListener("popstate", event => {
      if (event.state?.gwtHref) at = new URL(event.state.gwtHref);
    });
  }

  const pathFrom = (specifier, path) => new URL(specifier, `https://gwt${path}`).pathname;

  /// One address for each module. They ask for each other by name, since some
  /// do so in a circle and an address is only known once its text is.
  function modulesOf(files) {
    const imports = {};
    const scripts = Object.keys(files).filter(path => /\.m?js$/.test(path));
    for (const path of scripts) {
      const text = files[path].replace(ASKS_FOR, (all, how, quote, specifier) => {
        const asked = pathFrom(specifier, path);
        return asked in files ? `${how}${quote}${NAME}${asked}${quote}` : all;
      }).replace(ADDRESS, "$1$2.gwtPlace");
      imports[NAME + path] = URL.createObjectURL(new Blob([text], { type: "text/javascript" }));
    }
    return imports;
  }

  async function start({ files, place, dark, screens }) {
    keepPlace(place);
    for (const name of ["localStorage", "sessionStorage"]) Object.defineProperty(window, name, { value: storage() });
    window.WebSocket = Connection;
    window.__gwtAttachmentUploader = upload;
    // What only the page around can do for these pages.
    window.gwtPhone = Object.freeze({
      mayShow: screen => {
        const may = screens.includes(screen);
        port.postMessage(may ? { shows: screen } : screen === "needs" ? { questions: true } : { later: true });
        return may;
      },
      onOpen: act => {
        open = act;
        if (chosen) open(chosen);
      },
      openTerminal: id => port.postMessage({ terminal: String(id) }),
    });

    const imports = modulesOf(files);
    const map = document.createElement("script");
    Object.assign(map, { type: "importmap", nonce: "modules", textContent: JSON.stringify({ imports }) });
    document.head.append(map);
    // gwt adds one of its modules as an element.
    const { set, get } = Object.getOwnPropertyDescriptor(HTMLScriptElement.prototype, "src");
    Object.defineProperty(HTMLScriptElement.prototype, "src", {
      get,
      set(address) {
        set.call(this, imports[NAME + address] ?? address);
      },
    });

    const page = new DOMParser().parseFromString(files["/"], "text/html");
    const root = document.documentElement;
    for (const { name, value } of page.documentElement.attributes) root.setAttribute(name, value);
    root.dataset.theme = dark ? "dark" : "light";
    root.dataset.phone = "";
    for (const link of page.querySelectorAll('link[rel="stylesheet"]')) {
      const text = files[link.getAttribute("href")];
      if (text === undefined) continue;
      const style = document.createElement("style");
      style.textContent = text;
      document.head.append(style);
    }
    for (const script of page.body.querySelectorAll("script")) script.remove();
    document.body.replaceWith(document.importNode(page.body, true));

    // A page opens a link in a window of its own, which the page around does.
    document.addEventListener("click", event => {
      const link = event.target.closest?.("a[href]");
      if (!link || new URL(link.href).origin === gwtPlace.origin) return;
      event.preventDefault();
      go(link.href);
    }, true);
    addEventListener("click", event => {
      const link = event.target.closest?.("a[href]");
      if (!link || event.defaultPrevented || link.hash) return;
      event.preventDefault();
      go(link.href);
    });
    window.open = address => {
      go(address);
      return null;
    };
    followFields();
    // Some browsers tell a page without `allow-forms` nothing of a form that is
    // sent. No form leaves this page, so its own code may as well hear of it.
    addEventListener("click", event => {
      const button = event.target.closest?.("button, input[type=submit]");
      if (event.defaultPrevented || button?.type !== "submit" || !button.form || button.disabled) return;
      event.preventDefault();
      const { form } = button;
      if (form.noValidate || form.reportValidity()) form.dispatchEvent(new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter: button }));
    });
    await import(`${NAME}/frontend-bootstrap.js`);
    port.postMessage({ started: true });
  }
})();
