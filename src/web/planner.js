// Room planner: a top-down editor for one room's plan. The page carries the
// starting plan in `data-plan`; saving POSTs the whole plan back as JSON.
// Seats keep their id when moved, so the server moves their occupant along.
(() => {
  "use strict";

  const root = document.getElementById("planner");
  if (!root) return;

  const boot = JSON.parse(root.dataset.plan);
  const ROOM = boot.id;
  const MAX = boot.max_grid;
  const MAX_ITEMS = boot.max_items;
  /** Pixels per cell at 100% zoom. */
  const BASE = 40;
  const LAYER = { zone: 0, text: 2, seat: 3 };
  /** Furniture the seat brush does not paint over. */
  const SOLID = new Set(["table", "round", "stage", "screen", "wall", "pillar", "plant", "window"]);
  const SEAT_LABEL_MAX = 8;
  const LABEL_MAX = 40;
  const HISTORY = 200;

  const $ = (id) => document.getElementById(id);
  const scroll = $("pl-scroll");
  const canvas = $("pl-canvas");
  const inspector = $("pl-inspector");
  const hintEl = $("pl-hint");
  const statusEl = $("pl-status");
  const nameInput = $("pl-name");
  const widthInput = $("pl-width");
  const heightInput = $("pl-height");
  widthInput.max = heightInput.max = String(MAX);

  /** kind -> { name, w, h }, read from the palette. */
  const KINDS = {};
  for (const b of root.querySelectorAll(".palette-item")) {
    KINDS[b.dataset.kind] = { name: b.textContent.trim(), w: +b.dataset.w, h: +b.dataset.h };
  }

  // ---------- State ----------

  const norm = (it) => ({
    id: it.id,
    kind: it.kind,
    x: it.x,
    y: it.y,
    w: it.w ?? 1,
    h: it.h ?? 1,
    label: it.label ?? "",
  });

  let plan = {
    name: boot.name,
    width: boot.layout.width,
    height: boot.layout.height,
    items: boot.layout.items.map(norm),
  };
  let savedText = "";
  /** "x,y" -> seat id, and back, as last saved. Occupants are reported by saved cell. */
  let savedSeatAt = new Map();
  let savedCellOf = new Map();
  /** seat id -> occupant name */
  let occupants = new Map();
  let liveVersion = 0;
  let selection = new Set();
  let tool = "select";
  /** The kind placed on click while the stamp tool is armed. */
  let stamp = null;
  let zoom = 1;
  const undoStack = [];
  const redoStack = [];
  let clipboard = null;
  let nextId = plan.items.reduce((m, i) => Math.max(m, i.id), 0) + 1;
  /** The pointer gesture in progress. */
  let drag = null;
  let spaceDown = false;
  /** Pointer position in cells while over the plan. */
  let hover = null;
  let saving = false;
  const els = new Map();

  // ---------- Helpers ----------

  const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
  const key = (x, y) => `${x},${y}`;
  const isSeat = (it) => it.kind === "seat";
  const byId = (id) => plan.items.find((i) => i.id === id);
  const selectedItems = () => plan.items.filter((i) => selection.has(i.id));
  const kindName = (kind) => KINDS[kind]?.name ?? kind;
  const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;

  function rowLetters(n) {
    let s = "";
    for (;;) {
      s = String.fromCharCode(65 + (n % 26)) + s;
      n = Math.floor(n / 26) - 1;
      if (n < 0) return s;
    }
  }

  /** Same default as the server: row letter and column number. */
  const defaultSeatLabel = (it) => rowLetters(it.y) + (it.x + 1);
  const seatLabel = (it) => it.label || defaultSeatLabel(it);

  function bbox(items) {
    if (!items.length) return null;
    let x = Infinity, y = Infinity, x2 = -Infinity, y2 = -Infinity;
    for (const i of items) {
      x = Math.min(x, i.x);
      y = Math.min(y, i.y);
      x2 = Math.max(x2, i.x + i.w);
      y2 = Math.max(y2, i.y + i.h);
    }
    return { x, y, x2, y2, w: x2 - x, h: y2 - y };
  }

  const inBounds = (it) => it.x >= 0 && it.y >= 0 && it.x + it.w <= plan.width && it.y + it.h <= plan.height;

  /** Do any of `items` put a seat where another seat is (ignoring seats in `ignore`)? */
  function seatsClash(items, ignore) {
    const taken = new Set();
    for (const it of plan.items) if (isSeat(it) && !ignore.has(it.id)) taken.add(key(it.x, it.y));
    for (const it of items) {
      if (!isSeat(it)) continue;
      const k = key(it.x, it.y);
      if (taken.has(k)) return true;
      taken.add(k);
    }
    return false;
  }

  const fits = (items, ignore) => items.every(inBounds) && !seatsClash(items, ignore);

  const serialize = () =>
    JSON.stringify({
      name: plan.name.trim(),
      layout: { width: plan.width, height: plan.height, items: plan.items },
    });
  const dirty = () => serialize() !== savedText;

  function rememberSaved() {
    savedText = serialize();
    savedSeatAt = new Map();
    savedCellOf = new Map();
    for (const s of plan.items) {
      if (!isSeat(s)) continue;
      savedSeatAt.set(key(s.x, s.y), s.id);
      savedCellOf.set(s.id, { x: s.x, y: s.y });
    }
  }

  function applyLive(live) {
    liveVersion = live.version;
    occupants = new Map();
    for (const s of live.seats) {
      const id = savedSeatAt.get(key(s.col, s.row));
      if (id !== undefined) occupants.set(id, s.name);
    }
    render();
  }

  // ---------- Status ----------

  let sayTimer = 0;
  function say(message, kind = "info") {
    statusEl.textContent = message;
    statusEl.className = `planner-status is-${kind}`;
    clearTimeout(sayTimer);
    sayTimer = setTimeout(() => {
      sayTimer = 0;
      renderBar();
    }, 4000);
  }

  // ---------- History ----------

  const snapshot = () => JSON.stringify(plan);

  function commit(before) {
    if (before === snapshot()) return;
    undoStack.push(before);
    if (undoStack.length > HISTORY) undoStack.shift();
    redoStack.length = 0;
  }

  /** Runs `fn` as one undoable step. */
  function change(fn) {
    const before = snapshot();
    fn();
    commit(before);
    render();
  }

  function restore(text) {
    plan = JSON.parse(text);
    const ids = new Set(plan.items.map((i) => i.id));
    selection = new Set([...selection].filter((id) => ids.has(id)));
    render();
  }

  function undo() {
    if (!undoStack.length) return;
    redoStack.push(snapshot());
    restore(undoStack.pop());
  }

  function redo() {
    if (!redoStack.length) return;
    undoStack.push(snapshot());
    restore(redoStack.pop());
  }

  // ---------- Rendering ----------

  const overlay = document.createElement("div");
  overlay.className = "pl-overlay";
  overlay.hidden = true;
  canvas.append(overlay);

  function render() {
    canvas.style.setProperty("--cell", `${BASE * zoom}px`);
    canvas.style.setProperty("--cols", plan.width);
    canvas.style.setProperty("--rows", plan.height);
    const invalid = drag?.invalid ? drag.ids : null;
    const seen = new Set();
    for (const it of plan.items) {
      let el = els.get(it.id);
      if (!el) {
        el = document.createElement("div");
        el.dataset.id = it.id;
        canvas.append(el);
        els.set(it.id, el);
      }
      seen.add(it.id);
      const selected = selection.has(it.id);
      const name = isSeat(it) ? occupants.get(it.id) : undefined;
      let cls = `pl-item fx fx-${it.kind}`;
      if (isSeat(it)) cls += name ? " pl-taken" : " pl-free";
      if (selected) cls += " is-selected";
      if (invalid?.has(it.id)) cls += " is-invalid";
      if (el.className !== cls) el.className = cls;
      const style = `--x:${it.x};--y:${it.y};--w:${it.w};--h:${it.h};z-index:${(LAYER[it.kind] ?? 1) + (selected ? 10 : 0)}`;
      if (el._style !== style) {
        el.style.cssText = style;
        el._style = style;
      }
      const text = isSeat(it) ? `${seatLabel(it)}\n${name ?? ""}` : it.label;
      if (el._text !== text) {
        el._text = text;
        el.replaceChildren();
        if (isSeat(it)) {
          const l = document.createElement("span");
          l.className = "pl-seat-label";
          l.textContent = seatLabel(it);
          el.append(l);
          if (name) {
            const n = document.createElement("span");
            n.className = "pl-seat-name";
            n.textContent = name;
            el.append(n);
          }
          el.title = name ? `${seatLabel(it)}: ${name}` : `${seatLabel(it)}: free`;
        } else {
          const l = document.createElement("span");
          l.className = it.label ? "fx-label" : "fx-label pl-placeholder";
          l.textContent = it.label || (it.kind === "text" ? "Text" : "");
          el.append(l);
          el.title = it.label ? `${kindName(it.kind)}: ${it.label}` : kindName(it.kind);
        }
      }
    }
    for (const [id, el] of els) {
      if (!seen.has(id)) {
        el.remove();
        els.delete(id);
      }
    }

    // Resize handles on a single selected piece of furniture.
    for (const h of canvas.querySelectorAll(".pl-handle")) h.remove();
    const one = selection.size === 1 ? byId([...selection][0]) : null;
    if (one && !isSeat(one) && drag?.type !== "move") {
      const el = els.get(one.id);
      for (const dir of ["n", "s", "e", "w", "ne", "nw", "se", "sw"]) {
        const h = document.createElement("div");
        h.className = `pl-handle pl-h-${dir}`;
        h.dataset.dir = dir;
        el.append(h);
      }
    }

    scroll.classList.toggle("tool-pan", tool === "pan" || spaceDown);
    scroll.classList.toggle("tool-fill", tool === "fill");
    scroll.classList.toggle("tool-stamp", tool === "stamp");
    renderOverlay();
    renderInspector();
    renderBar();
  }

  function showOverlay(cls, x, y, w, h) {
    overlay.hidden = false;
    overlay.className = `pl-overlay ${cls}`;
    overlay.style.cssText = `--ox:${x};--oy:${y};--ow:${w};--oh:${h}`;
  }

  function renderOverlay() {
    if (drag?.type === "marquee") {
      const r = marqueeRect();
      showOverlay("is-marquee", r.x, r.y, r.w, r.h);
    } else if (drag?.type === "fill") {
      const r = fillRect();
      showOverlay(drag.erase ? "is-brush is-erase" : "is-brush", r.x, r.y, r.w, r.h);
    } else if (drag?.type === "palette" && drag.ghost) {
      const g = drag.ghost;
      showOverlay(`is-ghost fx fx-${g.kind}${g.ok ? "" : " is-bad"}`, g.x, g.y, g.w, g.h);
    } else if (tool === "stamp" && hover && !drag) {
      const g = ghostAt(stamp, hover);
      if (g) showOverlay(`is-ghost fx fx-${g.kind}${g.ok ? "" : " is-bad"}`, g.x, g.y, g.w, g.h);
      else overlay.hidden = true;
    } else {
      overlay.hidden = true;
    }
  }

  function renderBar() {
    const isDirty = dirty();
    const save = $("pl-save");
    save.disabled = saving || !isDirty;
    save.textContent = saving ? "Saving..." : isDirty ? "Save" : "Saved";
    $("pl-undo").disabled = !undoStack.length;
    $("pl-redo").disabled = !redoStack.length;
    $("pl-zoom").textContent = `${Math.round(zoom * 100)}%`;
    if (document.activeElement !== nameInput) nameInput.value = plan.name;
    if (document.activeElement !== widthInput) widthInput.value = plan.width;
    if (document.activeElement !== heightInput) heightInput.value = plan.height;
    for (const b of root.querySelectorAll(".tool")) b.setAttribute("aria-checked", String(b.dataset.tool === tool));
    for (const b of root.querySelectorAll(".palette-item")) b.classList.toggle("is-armed", tool === "stamp" && b.dataset.kind === stamp);
    if (!sayTimer) {
      statusEl.textContent = isDirty ? "Unsaved changes" : "";
      statusEl.className = `planner-status${isDirty ? " is-dirty" : ""}`;
    }
    renderHint();
  }

  function renderHint() {
    const where = hover ? `${rowLetters(Math.floor(hover.y))}${Math.floor(hover.x) + 1} · ` : "";
    let text;
    if (drag?.type === "fill") text = drag.erase ? "Release to clear the seats in the area." : "Release to fill the area with seats.";
    else if (tool === "stamp") text = `Click to place a ${kindName(stamp).toLowerCase()}. Esc to stop.`;
    else if (tool === "fill") text = "Drag over the plan to fill it with seats. Hold Alt to clear seats instead.";
    else if (tool === "pan") text = "Drag to move the view. Ctrl+scroll zooms.";
    else if (selection.size) text = "Drag to move, Alt+drag to copy. Arrows nudge, R rotates, Del deletes.";
    else text = "Drag from the left to place things. Drag on empty space to select several. Space+drag pans.";
    hintEl.textContent = where + text;
  }

  // ---------- Inspector ----------

  let inspectorKey = null;
  let editBefore = null;

  function renderInspector() {
    const sel = selectedItems();
    const k = sel.length === 0 ? "room" : sel.length === 1 ? `one:${sel[0].id}:${sel[0].kind}` : `many:${sel.length}`;
    if (k !== inspectorKey) {
      inspectorKey = k;
      buildInspector(sel);
    }
    syncInspector(sel);
  }

  const h = (tag, attrs = {}, ...children) => {
    const el = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (v === false || v == null) continue;
      if (k === "class") el.className = v;
      else if (k === "text") el.textContent = v;
      else el.setAttribute(k, v === true ? "" : v);
    }
    el.append(...children);
    return el;
  };

  const field = (label, input) => h("label", { class: "field" }, h("span", { class: "field-label", text: label }), input);
  const numInput = (name, min, max) =>
    h("input", { class: "input input-sm w-full", type: "number", "data-field": name, min, max, step: 1 });
  const btn = (label, action, extra = "") =>
    h("button", { class: `btn btn-sm ${extra}`, type: "button", "data-action": action, text: label });

  const SHORTCUTS = [
    ["Ctrl+S", "Save"],
    ["Ctrl+Z / Ctrl+Shift+Z", "Undo / redo"],
    ["Ctrl+C / X / V", "Copy / cut / paste"],
    ["Ctrl+D", "Duplicate"],
    ["Ctrl+A", "Select all"],
    ["Del", "Delete"],
    ["Arrows", "Nudge (Shift: 5)"],
    ["R", "Rotate"],
    ["Alt+drag", "Copy while dragging"],
    ["V / S / H", "Select / seat brush / pan"],
    ["Space+drag", "Pan"],
    ["Ctrl+scroll, + / - / 0", "Zoom / fit"],
  ];

  function buildInspector(sel) {
    inspector.replaceChildren();
    if (sel.length === 0) {
      inspector.append(
        h("h3", { text: "Room" }),
        h("dl", { class: "insp-stats", "data-stats": "" }),
        h("div", { class: "insp-actions" }, btn("Number seats", "number"), btn("Reset seat labels", "clear-labels")),
        h("p", { class: "field-hint", text: "Numbering goes row by row: A1, A2, ... then B1. Select some seats first to number only those." }),
        h("h3", { text: "Shortcuts" }),
        h(
          "dl",
          { class: "kbd-list" },
          ...SHORTCUTS.flatMap(([k, v]) => [h("dt", {}, h("kbd", { text: k })), h("dd", { text: v })]),
        ),
      );
      return;
    }
    if (sel.length === 1) {
      const it = sel[0];
      const seat = isSeat(it);
      inspector.append(
        h("h3", { text: kindName(it.kind) }),
        field(
          seat ? "Seat label" : "Label",
          h("input", {
            class: "input input-sm w-full",
            "data-field": "label",
            maxlength: seat ? SEAT_LABEL_MAX : LABEL_MAX,
            autocomplete: "off",
          }),
        ),
      );
      if (seat) inspector.append(h("div", { class: "insp-occupant", "data-occupant": "" }));
      inspector.append(
        h(
          "div",
          { class: "insp-grid" },
          field("X", numInput("x", 1, MAX)),
          field("Y", numInput("y", 1, MAX)),
          field("Width", numInput("w", 1, MAX)),
          field("Depth", numInput("h", 1, MAX)),
        ),
        h(
          "div",
          { class: "insp-actions" },
          seat ? "" : btn("Rotate", "rotate"),
          btn("Duplicate", "duplicate"),
          btn("Delete", "delete", "btn-error"),
        ),
      );
      if (seat) inspector.append(h("p", { class: "field-hint", text: "Leave the label empty to use the row letter and column number." }));
      return;
    }
    inspector.append(
      h("h3", { "data-title": "" }),
      h("p", { class: "muted", "data-breakdown": "" }),
      h(
        "div",
        { class: "insp-actions" },
        btn("Number seats", "number"),
        btn("Rotate", "rotate"),
        btn("Flip", "flip-h"),
        btn("Flip vertical", "flip-v"),
        btn("Duplicate", "duplicate"),
        btn("Delete", "delete", "btn-error"),
      ),
      h("p", { class: "field-hint", text: "Drag any of them to move the group. Arrows nudge it." }),
    );
  }

  function setValue(input, value) {
    if (input && document.activeElement !== input && input.value !== String(value)) input.value = value;
  }

  function syncInspector(sel) {
    if (sel.length === 0) {
      const stats = inspector.querySelector("[data-stats]");
      const seats = plan.items.filter(isSeat);
      const taken = seats.filter((s) => occupants.has(s.id)).length;
      stats.replaceChildren(
        h("dt", { text: "Seats" }), h("dd", { text: String(seats.length) }),
        h("dt", { text: "Taken" }), h("dd", { text: String(taken) }),
        h("dt", { text: "Things" }), h("dd", { text: `${plan.items.length} / ${MAX_ITEMS}` }),
        h("dt", { text: "Size" }), h("dd", { text: `${plan.width} x ${plan.height}` }),
      );
      return;
    }
    if (sel.length === 1) {
      const it = sel[0];
      const f = (name) => inspector.querySelector(`[data-field="${name}"]`);
      setValue(f("label"), it.label);
      if (isSeat(it)) f("label").placeholder = defaultSeatLabel(it);
      setValue(f("x"), it.x + 1);
      setValue(f("y"), it.y + 1);
      setValue(f("w"), it.w);
      setValue(f("h"), it.h);
      f("x").max = plan.width - it.w + 1;
      f("y").max = plan.height - it.h + 1;
      f("w").max = plan.width - it.x;
      f("h").max = plan.height - it.y;
      f("w").disabled = f("h").disabled = isSeat(it);
      const occ = inspector.querySelector("[data-occupant]");
      if (occ) {
        const name = occupants.get(it.id);
        const k = name ?? "";
        if (occ._k !== k) {
          occ._k = k;
          occ.replaceChildren(
            ...(name
              ? [h("span", {}, "Taken by ", h("strong", { text: name })), btn("Remove person", "kick", "btn-warning")]
              : [h("span", { class: "muted", text: savedCellOf.has(it.id) ? "Free" : "New seat (not saved yet)" })]),
          );
        }
      }
      return;
    }
    const counts = new Map();
    for (const it of sel) counts.set(it.kind, (counts.get(it.kind) ?? 0) + 1);
    inspector.querySelector("[data-title]").textContent = `${sel.length} selected`;
    inspector.querySelector("[data-breakdown]").textContent = [...counts]
      .map(([k, n]) => `${n} ${kindName(k).toLowerCase()}${n === 1 ? "" : "s"}`)
      .join(", ");
  }

  inspector.addEventListener("focusin", (e) => {
    if (e.target.matches("[data-field]")) editBefore = snapshot();
  });

  inspector.addEventListener("input", (e) => {
    const input = e.target.closest("[data-field]");
    const it = selection.size === 1 ? byId([...selection][0]) : null;
    if (!input || !it) return;
    const field = input.dataset.field;
    if (field === "label") {
      it.label = input.value.slice(0, isSeat(it) ? SEAT_LABEL_MAX : LABEL_MAX);
      render();
      return;
    }
    const v = Number.parseInt(input.value, 10);
    if (Number.isNaN(v)) return;
    const next = { ...it };
    if (field === "x") next.x = v - 1;
    if (field === "y") next.y = v - 1;
    if (field === "w") next.w = v;
    if (field === "h") next.h = v;
    if (next.w < 1 || next.h < 1 || !fits([next], new Set([it.id]))) {
      input.classList.add("input-error");
      return;
    }
    input.classList.remove("input-error");
    Object.assign(it, next);
    render();
  });

  inspector.addEventListener("change", (e) => {
    const input = e.target.closest("[data-field]");
    if (!input) return;
    input.classList.remove("input-error");
    if (editBefore) commit(editBefore);
    editBefore = snapshot();
    // Show the value actually in effect, also after an invalid entry.
    const it = selection.size === 1 ? byId([...selection][0]) : null;
    if (it) {
      const value = { label: it.label, x: it.x + 1, y: it.y + 1, w: it.w, h: it.h }[input.dataset.field];
      input.value = value;
    }
    render();
  });

  inspector.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && e.target.matches("input")) e.target.blur();
  });

  inspector.addEventListener("click", (e) => {
    const b = e.target.closest("[data-action]");
    if (!b) return;
    const action = b.dataset.action;
    if (action === "number") numberSeats();
    if (action === "clear-labels") resetSeatLabels();
    if (action === "rotate") transform("rotate");
    if (action === "flip-h") transform("flip-h");
    if (action === "flip-v") transform("flip-v");
    if (action === "duplicate") duplicate();
    if (action === "delete") removeSelected();
    if (action === "kick") kick();
  });

  // ---------- Editing ----------

  function newItem(kind, x, y, w, h, label = "") {
    return { id: nextId++, kind, x, y, w, h, label };
  }

  function room(n) {
    if (plan.items.length + n > MAX_ITEMS) {
      say(`A room can hold at most ${MAX_ITEMS} things.`, "error");
      return false;
    }
    return true;
  }

  /** Where an item of `kind` lands when dropped with the pointer at `p` (cells). */
  function ghostAt(kind, p) {
    const k = KINDS[kind];
    const w = Math.min(k.w, plan.width);
    const hh = Math.min(k.h, plan.height);
    const x = clamp(Math.round(p.x - w / 2), 0, plan.width - w);
    const y = clamp(Math.round(p.y - hh / 2), 0, plan.height - hh);
    const g = { kind, x, y, w, h: hh };
    g.ok = fits([g], new Set());
    return g;
  }

  function place(kind, p) {
    const g = ghostAt(kind, p);
    if (!g.ok) {
      say("There is already a seat there.", "error");
      return;
    }
    if (!room(1)) return;
    const it = newItem(kind, g.x, g.y, g.w, g.h, kind === "text" ? "Label" : "");
    change(() => {
      plan.items.push(it);
      selection = new Set([it.id]);
    });
  }

  /** Adds `kind` somewhere visible: the middle of the view, or the first free cell for a seat. */
  function addSomewhere(kind) {
    const r = scroll.getBoundingClientRect();
    const c = canvas.getBoundingClientRect();
    const cell = BASE * zoom;
    const mid = {
      x: clamp((r.left + r.width / 2 - c.left) / cell, 0, plan.width),
      y: clamp((r.top + r.height / 2 - c.top) / cell, 0, plan.height),
    };
    let g = ghostAt(kind, mid);
    if (!g.ok) {
      for (let y = 0; y < plan.height && !g.ok; y++)
        for (let x = 0; x < plan.width && !g.ok; x++) g = ghostAt(kind, { x: x + 0.5, y: y + 0.5 });
    }
    if (!g.ok) {
      say("No free spot left for a seat.", "error");
      return;
    }
    place(kind, { x: g.x + g.w / 2, y: g.y + g.h / 2 });
  }

  function removeSelected() {
    if (!selection.size) return;
    const leaving = selectedItems().filter((i) => occupants.has(i.id)).map((i) => occupants.get(i.id));
    change(() => {
      plan.items = plan.items.filter((i) => !selection.has(i.id));
      selection = new Set();
    });
    if (leaving.length) say(`${leaving.join(", ")} will lose their seat when you save.`, "warn");
  }

  /** Copies of `items` moved by (dx, dy), with new ids. */
  const copies = (items, dx, dy) => items.map((i) => ({ ...i, id: nextId++, x: i.x + dx, y: i.y + dy }));

  /** Places copies of `items` at the first offset where they fit. */
  function pasteNear(items, offsets) {
    if (!items.length || !room(items.length)) return;
    for (const [dx, dy] of offsets) {
      const moved = items.map((i) => ({ ...i, x: i.x + dx, y: i.y + dy }));
      if (fits(moved, new Set())) {
        const added = copies(items, dx, dy);
        change(() => {
          plan.items.push(...added);
          selection = new Set(added.map((i) => i.id));
        });
        return;
      }
    }
    say("No free space to put the copy.", "error");
  }

  function offsetsAround(box) {
    const near = [
      [box.w, 0], [0, box.h], [-box.w, 0], [0, -box.h],
      [1, 1], [1, 0], [0, 1], [-1, 0], [0, -1],
    ];
    // Then anywhere in the room, row by row.
    for (let y = 0; y + box.h <= plan.height; y++)
      for (let x = 0; x + box.w <= plan.width; x++) near.push([x - box.x, y - box.y]);
    return near;
  }

  function duplicate() {
    const items = selectedItems();
    if (items.length) pasteNear(items, offsetsAround(bbox(items)));
  }

  function copy() {
    const items = selectedItems();
    if (!items.length) return false;
    clipboard = items.map((i) => ({ ...i }));
    say(`Copied ${plural(items.length, "thing", "things")}.`);
    return true;
  }

  function paste() {
    if (!clipboard) return;
    const box = bbox(clipboard);
    const offsets = [];
    if (hover) offsets.push([Math.floor(hover.x) - box.x, Math.floor(hover.y) - box.y]);
    offsets.push([0, 0], ...offsetsAround(box));
    pasteNear(clipboard, offsets);
  }

  /** Moves the selection by (dx, dy) if it fits. */
  function nudge(dx, dy) {
    const items = selectedItems();
    if (!items.length) return;
    const moved = items.map((i) => ({ ...i, x: i.x + dx, y: i.y + dy }));
    if (!fits(moved, selection)) return;
    change(() => {
      for (const i of items) {
        i.x += dx;
        i.y += dy;
      }
    });
  }

  /** Rotates (90° clockwise) or flips the selection within its bounding box. */
  function transform(kind) {
    const items = selectedItems();
    if (!items.length) return;
    const b = bbox(items);
    const out = items.map((i) => {
      const n = { ...i };
      if (kind === "rotate") {
        n.x = b.x + (b.y2 - (i.y + i.h));
        n.y = b.y + (i.x - b.x);
        n.w = i.h;
        n.h = i.w;
      } else if (kind === "flip-h") {
        n.x = b.x + (b.x2 - (i.x + i.w));
      } else {
        n.y = b.y + (b.y2 - (i.y + i.h));
      }
      return n;
    });
    if (kind === "rotate") {
      // Turn around the middle, then pull back inside the room.
      const shiftX = Math.floor((b.w - b.h) / 2);
      const shiftY = Math.floor((b.h - b.w) / 2);
      const nb = { x: b.x + shiftX, y: b.y + shiftY, w: b.h, h: b.w };
      const fx = clamp(nb.x, 0, Math.max(0, plan.width - nb.w)) - b.x;
      const fy = clamp(nb.y, 0, Math.max(0, plan.height - nb.h)) - b.y;
      for (const n of out) {
        n.x += fx;
        n.y += fy;
      }
    }
    if (!fits(out, selection)) {
      say("It does not fit like that. Make room first.", "error");
      return;
    }
    change(() => {
      for (const n of out) Object.assign(byId(n.id), n);
    });
  }

  function numberSeats() {
    let seats = selectedItems().filter(isSeat);
    if (!seats.length) seats = plan.items.filter(isSeat);
    if (!seats.length) return;
    seats.sort((a, b) => a.y - b.y || a.x - b.x);
    change(() => {
      let row = -1;
      let lastY = null;
      let n = 0;
      for (const s of seats) {
        if (s.y !== lastY) {
          row++;
          lastY = s.y;
          n = 0;
        }
        n++;
        s.label = `${rowLetters(row)}${n}`;
      }
    });
    say(`Numbered ${plural(seats.length, "seat", "seats")}.`, "ok");
  }

  function resetSeatLabels() {
    let seats = selectedItems().filter(isSeat);
    if (!seats.length) seats = plan.items.filter(isSeat);
    change(() => {
      for (const s of seats) s.label = "";
    });
  }

  function selectAll() {
    selection = new Set(plan.items.map((i) => i.id));
    render();
  }

  function setTool(next, kind = null) {
    tool = next;
    stamp = next === "stamp" ? kind : null;
    render();
  }

  function setSize(w, hh) {
    const box = bbox(plan.items);
    const minW = box ? box.x2 : 1;
    const minH = box ? box.y2 : 1;
    const nw = clamp(w, minW, MAX);
    const nh = clamp(hh, minH, MAX);
    if (nw > w || nh > hh) say("Things are in the way. Move them first, or use Trim.", "error");
    if (nw !== plan.width || nh !== plan.height) {
      change(() => {
        plan.width = nw;
        plan.height = nh;
      });
    } else {
      render();
    }
  }

  function trim() {
    const box = bbox(plan.items);
    if (!box) return;
    change(() => {
      for (const i of plan.items) {
        i.x -= box.x;
        i.y -= box.y;
      }
      plan.width = box.w;
      plan.height = box.h;
    });
  }

  // ---------- Pointer gestures on the plan ----------

  function pointCell(e) {
    const r = canvas.getBoundingClientRect();
    const cell = BASE * zoom;
    return { x: (e.clientX - r.left) / cell, y: (e.clientY - r.top) / cell };
  }

  const overPlan = (p) => p.x >= 0 && p.y >= 0 && p.x < plan.width && p.y < plan.height;

  function marqueeRect(d = drag) {
    const a = d.start;
    const b = d.cur;
    return { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), w: Math.abs(a.x - b.x), h: Math.abs(a.y - b.y) };
  }

  function fillRect(d = drag) {
    const { a, b } = d;
    return {
      x: Math.min(a.x, b.x),
      y: Math.min(a.y, b.y),
      w: Math.abs(a.x - b.x) + 1,
      h: Math.abs(a.y - b.y) + 1,
    };
  }

  const cellOf = (p) => ({ x: clamp(Math.floor(p.x), 0, plan.width - 1), y: clamp(Math.floor(p.y), 0, plan.height - 1) });

  /** Scrolls the view while dragging near its edge. */
  function edgeScroll(e) {
    const r = scroll.getBoundingClientRect();
    const edge = 32;
    const step = 14;
    if (e.clientX < r.left + edge) scroll.scrollLeft -= step;
    else if (e.clientX > r.right - edge) scroll.scrollLeft += step;
    if (e.clientY < r.top + edge) scroll.scrollTop -= step;
    else if (e.clientY > r.bottom - edge) scroll.scrollTop += step;
  }

  scroll.addEventListener("pointerdown", (e) => {
    if (drag || e.button === 2) return;
    if (document.activeElement !== scroll) scroll.focus({ preventScroll: true });
    const p = pointCell(e);
    hover = p;

    if (e.button === 1 || tool === "pan" || spaceDown) {
      e.preventDefault();
      drag = { type: "pan", sx: e.clientX, sy: e.clientY, sl: scroll.scrollLeft, st: scroll.scrollTop };
      scroll.classList.add("is-panning");
      scroll.setPointerCapture(e.pointerId);
      return;
    }
    if (e.button !== 0) return;
    e.preventDefault();

    if (tool === "stamp") {
      if (overPlan(p)) place(stamp, p);
      return;
    }
    if (tool === "fill") {
      if (!overPlan(p)) return;
      const c = cellOf(p);
      drag = { type: "fill", a: c, b: c, erase: e.altKey };
      scroll.setPointerCapture(e.pointerId);
      render();
      return;
    }

    const handle = e.target.closest(".pl-handle");
    const itemEl = e.target.closest(".pl-item");
    if (handle && itemEl) {
      const it = byId(+itemEl.dataset.id);
      drag = { type: "resize", id: it.id, dir: handle.dataset.dir, start: p, orig: { ...it }, before: snapshot() };
    } else if (itemEl) {
      const id = +itemEl.dataset.id;
      const additive = e.shiftKey || e.ctrlKey || e.metaKey;
      if (additive && selection.has(id)) {
        selection.delete(id);
        render();
        return;
      }
      if (additive) selection.add(id);
      else if (!selection.has(id)) selection = new Set([id]);
      const before = snapshot();
      let items = selectedItems();
      let dup = false;
      if (e.altKey) {
        if (!room(items.length)) return;
        const added = copies(items, 0, 0);
        plan.items.push(...added);
        selection = new Set(added.map((i) => i.id));
        items = added;
        dup = true;
      }
      drag = {
        type: "move",
        start: p,
        sx: e.clientX,
        sy: e.clientY,
        before,
        ids: new Set(selection),
        orig: new Map(items.map((i) => [i.id, { x: i.x, y: i.y }])),
        box: bbox(items),
        dup,
        clickId: id,
        additive,
        movedPx: false,
        invalid: false,
      };
    } else {
      const additive = e.shiftKey || e.ctrlKey || e.metaKey;
      drag = { type: "marquee", start: p, cur: p, base: additive ? new Set(selection) : new Set(), additive };
    }
    scroll.setPointerCapture(e.pointerId);
    render();
  });

  scroll.addEventListener("pointermove", (e) => {
    const p = pointCell(e);
    hover = overPlan(p) ? p : null;
    if (!drag) {
      if (tool === "stamp") renderOverlay();
      renderHint();
      return;
    }
    if (drag.type === "pan") {
      scroll.scrollLeft = drag.sl - (e.clientX - drag.sx);
      scroll.scrollTop = drag.st - (e.clientY - drag.sy);
      return;
    }
    if (drag.type === "palette") return;
    edgeScroll(e);

    if (drag.type === "move") {
      if (Math.hypot(e.clientX - drag.sx, e.clientY - drag.sy) > 3) drag.movedPx = true;
      const b = drag.box;
      const dx = clamp(Math.round(p.x - drag.start.x), -b.x, plan.width - b.x2);
      const dy = clamp(Math.round(p.y - drag.start.y), -b.y, plan.height - b.y2);
      const moved = [];
      for (const [id, o] of drag.orig) {
        const it = byId(id);
        it.x = o.x + dx;
        it.y = o.y + dy;
        moved.push(it);
      }
      drag.invalid = seatsClash(moved, drag.ids);
      render();
    } else if (drag.type === "resize") {
      const o = drag.orig;
      const it = byId(drag.id);
      const dx = Math.round(p.x - drag.start.x);
      const dy = Math.round(p.y - drag.start.y);
      let { x, y, w, h: hh } = o;
      if (drag.dir.includes("e")) w = clamp(o.w + dx, 1, plan.width - o.x);
      if (drag.dir.includes("s")) hh = clamp(o.h + dy, 1, plan.height - o.y);
      if (drag.dir.includes("w")) {
        x = clamp(o.x + dx, 0, o.x + o.w - 1);
        w = o.x + o.w - x;
      }
      if (drag.dir.includes("n")) {
        y = clamp(o.y + dy, 0, o.y + o.h - 1);
        hh = o.y + o.h - y;
      }
      Object.assign(it, { x, y, w, h: hh });
      render();
    } else if (drag.type === "marquee") {
      drag.cur = p;
      const r = marqueeRect();
      selection = new Set(drag.base);
      for (const i of plan.items) {
        if (i.x < r.x + r.w && i.x + i.w > r.x && i.y < r.y + r.h && i.y + i.h > r.y) selection.add(i.id);
      }
      render();
    } else if (drag.type === "fill") {
      drag.b = cellOf(p);
      drag.erase = e.altKey;
      render();
    }
  });

  function endGesture(e, cancelled) {
    if (!drag || drag.type === "palette") return;
    const d = drag;
    drag = null;
    scroll.classList.remove("is-panning");
    if (e.pointerId !== undefined && scroll.hasPointerCapture(e.pointerId)) scroll.releasePointerCapture(e.pointerId);

    if (d.type === "move") {
      if (cancelled || d.invalid) {
        restore(d.before);
        if (d.dup) selection = new Set();
        if (d.invalid) say("Seats cannot sit on top of each other.", "error");
      } else {
        if (!d.movedPx && !d.additive) selection = new Set([d.clickId]);
        commit(d.before);
      }
    } else if (d.type === "resize") {
      if (cancelled) restore(d.before);
      else commit(d.before);
    } else if (d.type === "marquee") {
      const r = marqueeRect(d);
      if (r.w < 0.1 && r.h < 0.1 && !d.additive) selection = new Set();
    } else if (d.type === "fill" && !cancelled) {
      fill(fillRect(d), d.erase);
    }
    render();
  }

  scroll.addEventListener("pointerup", (e) => endGesture(e, false));
  scroll.addEventListener("pointercancel", (e) => endGesture(e, true));
  scroll.addEventListener("pointerleave", () => {
    if (drag) return;
    hover = null;
    renderOverlay();
    renderHint();
  });

  scroll.addEventListener("dblclick", (e) => {
    if (!e.target.closest(".pl-item")) return;
    const label = inspector.querySelector('[data-field="label"]');
    if (label) {
      label.focus();
      label.select();
    }
  });

  function fill(r, erase) {
    const inRect = (i) => i.x >= r.x && i.x < r.x + r.w && i.y >= r.y && i.y < r.y + r.h;
    if (erase) {
      change(() => {
        plan.items = plan.items.filter((i) => !(isSeat(i) && inRect(i)));
      });
      return;
    }
    const seats = new Set(plan.items.filter(isSeat).map((s) => key(s.x, s.y)));
    const blocked = plan.items.filter((i) => SOLID.has(i.kind));
    const covered = (x, y) => blocked.some((b) => x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + b.h);
    const added = [];
    for (let y = r.y; y < r.y + r.h; y++) {
      for (let x = r.x; x < r.x + r.w; x++) {
        if (seats.has(key(x, y)) || covered(x, y)) continue;
        if (plan.items.length + added.length >= MAX_ITEMS) {
          say(`A room can hold at most ${MAX_ITEMS} things.`, "error");
          break;
        }
        added.push(newItem("seat", x, y, 1, 1));
      }
    }
    if (!added.length) return;
    change(() => {
      plan.items.push(...added);
      selection = new Set(added.map((i) => i.id));
    });
  }

  // Ctrl+scroll zooms around the pointer.
  scroll.addEventListener(
    "wheel",
    (e) => {
      if (!e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      setZoom(zoom * (e.deltaY < 0 ? 1.15 : 1 / 1.15), e.clientX, e.clientY);
    },
    { passive: false },
  );

  // ---------- Dragging from the palette ----------

  const floatGhost = document.createElement("div");
  floatGhost.className = "pl-float";
  floatGhost.hidden = true;
  document.body.append(floatGhost);

  for (const b of root.querySelectorAll(".palette-item")) {
    const kind = b.dataset.kind;
    b.addEventListener("pointerdown", (e) => {
      if (e.button !== 0 || drag) return;
      e.preventDefault();
      b.setPointerCapture(e.pointerId);
      drag = { type: "palette", kind, sx: e.clientX, sy: e.clientY, started: false, ghost: null };
    });
    b.addEventListener("pointermove", (e) => {
      if (drag?.type !== "palette") return;
      if (!drag.started && Math.hypot(e.clientX - drag.sx, e.clientY - drag.sy) > 5) drag.started = true;
      if (!drag.started) return;
      const p = pointCell(e);
      const sr = scroll.getBoundingClientRect();
      const inside = e.clientX >= sr.left && e.clientX <= sr.right && e.clientY >= sr.top && e.clientY <= sr.bottom && overPlan(p);
      const k = KINDS[kind];
      const cell = BASE * zoom;
      if (inside) {
        drag.ghost = ghostAt(kind, p);
        hover = p;
        floatGhost.hidden = true;
      } else {
        drag.ghost = null;
        floatGhost.hidden = false;
        floatGhost.className = `pl-float fx fx-${kind}`;
        floatGhost.style.cssText = `left:${e.clientX - (k.w * cell) / 2}px;top:${e.clientY - (k.h * cell) / 2}px;width:${k.w * cell}px;height:${k.h * cell}px`;
      }
      renderOverlay();
      renderHint();
    });
    const finish = (e, cancelled) => {
      if (drag?.type !== "palette") return;
      const d = drag;
      drag = null;
      floatGhost.hidden = true;
      if (b.hasPointerCapture(e.pointerId)) b.releasePointerCapture(e.pointerId);
      if (cancelled) {
        render();
      } else if (!d.started) {
        // A click arms the stamp; clicking it again disarms.
        setTool(tool === "stamp" && stamp === kind ? "select" : "stamp", kind);
      } else if (d.ghost) {
        place(kind, { x: d.ghost.x + d.ghost.w / 2, y: d.ghost.y + d.ghost.h / 2 });
      } else {
        render();
      }
    };
    b.addEventListener("pointerup", (e) => finish(e, false));
    b.addEventListener("pointercancel", (e) => finish(e, true));
    // Keyboard: Enter or Space adds one somewhere visible.
    b.addEventListener("click", (e) => {
      if (e.detail === 0) addSomewhere(kind);
    });
  }

  for (const b of root.querySelectorAll(".tool")) {
    b.addEventListener("click", () => setTool(b.dataset.tool));
  }

  // ---------- Zoom ----------

  function setZoom(z, cx, cy) {
    z = clamp(z, 0.25, 3);
    if (Math.abs(z - zoom) < 0.001) return;
    const sr = scroll.getBoundingClientRect();
    if (cx === undefined) {
      cx = sr.left + sr.width / 2;
      cy = sr.top + sr.height / 2;
    }
    const before = canvas.getBoundingClientRect();
    const px = (cx - before.left) / (BASE * zoom);
    const py = (cy - before.top) / (BASE * zoom);
    zoom = z;
    render();
    const after = canvas.getBoundingClientRect();
    scroll.scrollLeft += after.left + px * BASE * zoom - cx;
    scroll.scrollTop += after.top + py * BASE * zoom - cy;
  }

  function fitZoom() {
    const pad = 72;
    const z = Math.min((scroll.clientWidth - pad) / (plan.width * BASE), (scroll.clientHeight - pad) / (plan.height * BASE));
    zoom = clamp(Math.floor(z * 20) / 20, 0.25, 2);
    render();
  }

  $("pl-zoom-in").addEventListener("click", () => setZoom(zoom * 1.25));
  $("pl-zoom-out").addEventListener("click", () => setZoom(zoom / 1.25));
  $("pl-zoom-fit").addEventListener("click", fitZoom);
  $("pl-undo").addEventListener("click", undo);
  $("pl-redo").addEventListener("click", redo);
  $("pl-fit-room").addEventListener("click", trim);
  $("pl-save").addEventListener("click", save);

  // ---------- Room name and size ----------

  let nameBefore = null;
  nameInput.addEventListener("focus", () => (nameBefore = snapshot()));
  nameInput.addEventListener("input", () => {
    plan.name = nameInput.value;
    renderBar();
  });
  nameInput.addEventListener("change", () => {
    if (nameBefore) commit(nameBefore);
    nameBefore = snapshot();
    renderBar();
  });
  for (const input of [widthInput, heightInput]) {
    input.addEventListener("change", () => {
      const w = Number.parseInt(widthInput.value, 10);
      const hh = Number.parseInt(heightInput.value, 10);
      if (Number.isNaN(w) || Number.isNaN(hh)) {
        render();
        return;
      }
      setSize(w, hh);
    });
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") input.blur();
    });
  }

  // ---------- Keyboard ----------

  document.addEventListener("keydown", (e) => {
    const mod = e.ctrlKey || e.metaKey;
    const k = e.key.toLowerCase();
    if (mod && k === "s") {
      e.preventDefault();
      if (document.activeElement instanceof HTMLInputElement) document.activeElement.blur();
      save();
      return;
    }
    if (e.target.closest?.("input, textarea, select")) {
      if (e.key === "Escape") e.target.blur();
      return;
    }
    if (mod) {
      if (k === "z" && e.shiftKey) redo();
      else if (k === "z") undo();
      else if (k === "y") redo();
      else if (k === "a") selectAll();
      else if (k === "c") copy();
      else if (k === "x") {
        if (copy()) removeSelected();
      } else if (k === "v") paste();
      else if (k === "d") duplicate();
      else return;
      e.preventDefault();
      return;
    }
    if (e.altKey) return;
    const step = e.shiftKey ? 5 : 1;
    switch (e.key) {
      case "Delete":
      case "Backspace":
        removeSelected();
        break;
      case "Escape":
        if (drag && drag.type !== "palette") {
          endGesture(e, true);
        } else if (tool !== "select") {
          setTool("select");
        } else {
          selection = new Set();
          render();
        }
        break;
      case "ArrowLeft":
        nudge(-step, 0);
        break;
      case "ArrowRight":
        nudge(step, 0);
        break;
      case "ArrowUp":
        nudge(0, -step);
        break;
      case "ArrowDown":
        nudge(0, step);
        break;
      case "r":
      case "R":
        transform("rotate");
        break;
      case "v":
        setTool("select");
        break;
      case "s":
        setTool("fill");
        break;
      case "h":
        setTool("pan");
        break;
      case "+":
      case "=":
        setZoom(zoom * 1.25);
        break;
      case "-":
        setZoom(zoom / 1.25);
        break;
      case "0":
        fitZoom();
        break;
      case " ":
        if (!spaceDown) {
          spaceDown = true;
          render();
        }
        break;
      default:
        return;
    }
    e.preventDefault();
  });

  document.addEventListener("keyup", (e) => {
    if (e.key === " " && spaceDown) {
      spaceDown = false;
      if (!e.target.closest?.("input, textarea, select")) e.preventDefault();
      render();
    }
  });

  window.addEventListener("blur", () => {
    if (spaceDown) {
      spaceDown = false;
      render();
    }
  });

  // ---------- Talking to the server ----------

  /** The message of an error response: the server answers with a toast. */
  async function errorText(res) {
    const text = await res.text();
    const doc = new DOMParser().parseFromString(text, "text/html");
    const msg = doc.querySelector(".toast-item")?.textContent?.trim() || doc.body.textContent.trim();
    return msg || `The server answered ${res.status}.`;
  }

  async function save() {
    if (saving || !dirty()) return;
    if (!plan.name.trim()) {
      say("The room needs a name.", "error");
      nameInput.focus();
      return;
    }
    const ids = new Set(plan.items.filter(isSeat).map((s) => s.id));
    const losing = [...occupants].filter(([id]) => !ids.has(id)).map(([, n]) => n);
    if (losing.length && !confirm(`${losing.join(", ")} will lose their seat. Save anyway?`)) return;

    const body = serialize();
    saving = true;
    renderBar();
    try {
      const res = await fetch(`/admin/rooms/${ROOM}/plan`, {
        method: "POST",
        headers: { "Content-Type": "application/json", Accept: "application/json" },
        body,
      });
      if (res.status === 401) {
        location.href = "/login";
        return;
      }
      if (!res.ok) {
        say(await errorText(res), "error");
        return;
      }
      const data = await res.json();
      // Only what was sent counts as saved; edits made meanwhile stay unsaved.
      const now = plan;
      plan = JSON.parse(body).layout;
      plan.name = JSON.parse(body).name;
      rememberSaved();
      plan = now;
      applyLive(data.live);
      say(
        data.evicted ? `Saved. ${plural(data.evicted, "person", "people")} lost their seat.` : "Saved.",
        data.evicted ? "warn" : "ok",
      );
    } catch {
      say("Could not reach the server. Try again.", "error");
    } finally {
      saving = false;
      renderBar();
    }
  }

  async function kick() {
    const it = selection.size === 1 ? byId([...selection][0]) : null;
    const name = it && occupants.get(it.id);
    const cell = it && savedCellOf.get(it.id);
    if (!name || !cell) return;
    if (!confirm(`Remove ${name} from ${seatLabel(it)}?`)) return;
    try {
      const res = await fetch(`/admin/rooms/${ROOM}/seats/${cell.y}/${cell.x}/clear`, {
        method: "POST",
        headers: { Accept: "application/json" },
      });
      if (!res.ok) {
        say(await errorText(res), "error");
        return;
      }
      applyLive(await res.json());
      say(`${name} no longer sits there.`, "ok");
    } catch {
      say("Could not reach the server. Try again.", "error");
    }
  }

  async function poll() {
    if (document.hidden || saving) return;
    try {
      const res = await fetch(`/admin/rooms/${ROOM}/plan/live?v=${liveVersion}`, {
        headers: { Accept: "application/json" },
      });
      if (res.status === 401) location.href = "/login";
      else if (res.status === 200 && !saving) applyLive(await res.json());
    } catch {
      // Offline for a moment; the next poll tries again.
    }
  }

  window.addEventListener("beforeunload", (e) => {
    if (dirty()) {
      e.preventDefault();
      e.returnValue = "";
    }
  });

  // ---------- Start ----------

  rememberSaved();
  applyLive(boot.live);
  requestAnimationFrame(fitZoom);
  setInterval(poll, 3000);
})();
