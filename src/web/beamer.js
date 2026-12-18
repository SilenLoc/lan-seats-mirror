// Beamer: zoom and pan the seat plan, and drag the divider between the seat
// plan and the messages to resize them.
//
// The board polls and htmx swaps the whole #board every few seconds, so nothing
// is kept on the swapped elements: the sizes and the zoom live on <body> as CSS
// variables, and each new board gets its scroll position back before it paints.
// Both are remembered per browser, the zoom per room.
(() => {
  "use strict";

  const MIN_ZOOM = 1;
  const MAX_ZOOM = 8;
  const STEP = 1.25;
  /** Share of the width the seat plan may take, side by side. */
  const MIN_SPLIT = 0.25;
  const MAX_SPLIT = 0.85;
  const DEFAULT_SPLIT = 1.75 / 2.75;
  const MIN_ROOM_H = 200;
  const KEY = "seats.beamer";

  const body = document.body;
  const narrow = matchMedia("(max-width: 900px)");

  // ---------- Saved state ----------

  /** @type {{ split?: number, roomH?: number, rooms: Record<string, { z: number, fx: number, fy: number }> }} */
  let saved = { rooms: {} };
  try {
    const parsed = JSON.parse(localStorage.getItem(KEY) || "{}");
    if (parsed && typeof parsed === "object") saved = { ...parsed, rooms: parsed.rooms || {} };
  } catch {
    // Private window or blocked storage: start fresh.
  }

  let saveTimer = 0;
  const save = () => {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      try {
        localStorage.setItem(KEY, JSON.stringify(saved));
      } catch {
        // Not remembered, still works.
      }
    }, 200);
  };

  const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

  // ---------- Elements (re-read every time: the board gets replaced) ----------

  const parts = () => {
    const area = document.querySelector(".beamer-room-area");
    const scroller = area?.querySelector(".seat-scroll");
    const grid = scroller?.querySelector(".seat-grid");
    const room = area?.dataset.room;
    return scroller && grid && room ? { area, scroller, grid, room } : null;
  };

  const viewOf = (room) => saved.rooms[room] || { z: 1, fx: 0.5, fy: 0.5 };

  /** The middle of what the scroller shows, in client coordinates. */
  const middle = (scroller) => {
    const r = scroller.getBoundingClientRect();
    return {
      x: r.left + scroller.clientLeft + scroller.clientWidth / 2,
      y: r.top + scroller.clientTop + scroller.clientHeight / 2,
    };
  };

  /** Where a client point falls on the grid, as fractions of its size. */
  const fractionAt = (grid, x, y) => {
    const g = grid.getBoundingClientRect();
    return { fx: (x - g.left) / g.width, fy: (y - g.top) / g.height };
  };

  /** Scroll so that grid fraction (fx, fy) sits under client point (x, y). */
  const pin = (p, fx, fy, x, y) => {
    const g = p.grid.getBoundingClientRect();
    p.scroller.scrollLeft += g.left + fx * g.width - x;
    p.scroller.scrollTop += g.top + fy * g.height - y;
  };

  /** Remember which part of the grid is in the middle of the view. */
  const remember = (p, z) => {
    const m = middle(p.scroller);
    const { fx, fy } = fractionAt(p.grid, m.x, m.y);
    if (z <= MIN_ZOOM) delete saved.rooms[p.room];
    else saved.rooms[p.room] = { z, fx: clamp(fx, 0, 1), fy: clamp(fy, 0, 1) };
    save();
  };

  const setZoomVars = (z) => {
    body.style.setProperty("--zoom", String(z));
    body.classList.toggle("beamer-zoomed", z > MIN_ZOOM);
    const label = document.querySelector(".zoom-level");
    const text = `${Math.round(z * 100)}%`;
    if (label && label.textContent !== text) label.textContent = text;
    const area = document.querySelector(".beamer-room-area");
    area?.classList.toggle("zoomed", z > MIN_ZOOM);
  };

  // ---------- Zoom and pan ----------

  /** Zoom to `z`, keeping the grid point under client (x, y) where it is. */
  const zoomTo = (z, x, y) => {
    const p = parts();
    if (!p) return;
    const before = viewOf(p.room).z;
    z = clamp(z, MIN_ZOOM, MAX_ZOOM);
    if (Math.abs(z - before) < 1e-3) return;
    if (x === undefined) ({ x, y } = middle(p.scroller));
    const { fx, fy } = fractionAt(p.grid, x, y);
    setZoomVars(z);
    pin(p, fx, fy, x, y);
    remember(p, z);
  };

  const panBy = (dx, dy) => {
    const p = parts();
    if (!p) return;
    p.scroller.scrollLeft -= dx;
    p.scroller.scrollTop -= dy;
    remember(p, viewOf(p.room).z);
  };

  const zoomBy = (factor, x, y) => {
    const p = parts();
    if (p) zoomTo(viewOf(p.room).z * factor, x, y);
  };

  const fit = () => {
    const p = parts();
    if (!p) return;
    delete saved.rooms[p.room];
    save();
    lastScroller = null;
    sync();
  };

  /** Bring a fresh board in line with the saved zoom and scroll position. */
  let lastScroller = null;
  const sync = () => {
    applySplit();
    const p = parts();
    if (!p) {
      setZoomVars(1);
      lastScroller = null;
      return;
    }
    const v = viewOf(p.room);
    setZoomVars(v.z);
    p.scroller.classList.toggle("panning", pointers.size > 0);
    if (p.scroller === lastScroller) return;
    lastScroller = p.scroller;
    const m = middle(p.scroller);
    pin(p, v.fx, v.fy, m.x, m.y);
  };

  // Each poll replaces #board: fix it up before the browser paints it.
  new MutationObserver(sync).observe(body, { childList: true, subtree: true });

  addEventListener("resize", () => {
    lastScroller = null;
    sync();
  });

  document.addEventListener(
    "wheel",
    (e) => {
      if (!e.target.closest?.(".beamer .seat-scroll")) return;
      e.preventDefault();
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? innerHeight : 1;
      // Trackpad pinches arrive as ctrl+wheel with small deltas.
      const k = e.ctrlKey ? 0.01 : 0.0015;
      zoomBy(Math.exp(-e.deltaY * unit * k), e.clientX, e.clientY);
    },
    { passive: false },
  );

  document.addEventListener("dblclick", (e) => {
    if (e.target.closest?.(".beamer-split")) {
      resetSplit();
      return;
    }
    if (!e.target.closest?.(".beamer .seat-scroll")) return;
    const p = parts();
    if (!p) return;
    if (viewOf(p.room).z > MIN_ZOOM) fit();
    else zoomTo(2.5, e.clientX, e.clientY);
  });

  document.addEventListener("click", (e) => {
    const btn = e.target.closest?.("[data-zoom]");
    if (!btn) return;
    const what = btn.dataset.zoom;
    if (what === "in") zoomBy(STEP);
    else if (what === "out") zoomBy(1 / STEP);
    else fit();
  });

  document.addEventListener("keydown", (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.target.closest?.("input, textarea, select, [contenteditable]")) return;
    if (e.target.closest?.(".beamer-split")) {
      splitKey(e);
      return;
    }
    if (e.key === "+" || e.key === "=") zoomBy(STEP);
    else if (e.key === "-" || e.key === "_") zoomBy(1 / STEP);
    else if (e.key === "0") fit();
    else return;
    e.preventDefault();
  });

  // Drag to pan, two fingers to pinch. Listeners sit on window, so a gesture
  // carries on when a poll swaps the board underneath it.
  const pointers = new Map();
  let pinch = null;

  const pinchState = () => {
    const [a, b] = [...pointers.values()];
    return { d: Math.hypot(a.x - b.x, a.y - b.y) || 1, x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
  };

  document.addEventListener("pointerdown", (e) => {
    const scroller = e.target.closest?.(".beamer .seat-scroll");
    if (!scroller || (e.pointerType === "mouse" && e.button !== 0)) return;
    e.preventDefault();
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    scroller.classList.add("panning");
    pinch = pointers.size === 2 ? pinchState() : null;
  });

  addEventListener("pointermove", (e) => {
    const last = pointers.get(e.pointerId);
    if (!last) return;
    const dx = e.clientX - last.x;
    const dy = e.clientY - last.y;
    last.x = e.clientX;
    last.y = e.clientY;
    if (pointers.size === 1) {
      panBy(dx, dy);
    } else if (pinch && pointers.size === 2) {
      const now = pinchState();
      zoomBy(now.d / pinch.d, now.x, now.y);
      panBy(now.x - pinch.x, now.y - pinch.y);
      pinch = now;
    }
  });

  const pointerEnd = (e) => {
    if (!pointers.delete(e.pointerId)) return;
    pinch = pointers.size === 2 ? pinchState() : null;
    if (pointers.size === 0) {
      document.querySelector(".beamer .seat-scroll")?.classList.remove("panning");
    }
  };
  addEventListener("pointerup", pointerEnd);
  addEventListener("pointercancel", pointerEnd);

  // ---------- Divider ----------

  function applySplit() {
    if (saved.split) {
      const room = saved.split * 100;
      body.style.setProperty("--beamer-room", `${room}fr`);
      body.style.setProperty("--beamer-msgs", `${100 - room}fr`);
    } else {
      body.style.removeProperty("--beamer-room");
      body.style.removeProperty("--beamer-msgs");
    }
    if (saved.roomH) body.style.setProperty("--beamer-room-h", `${saved.roomH}px`);
    else body.style.removeProperty("--beamer-room-h");

    const split = document.querySelector(".beamer-split");
    if (!split) return;
    split.classList.toggle("dragging", splitting !== null);
    const value = narrow.matches
      ? String(Math.round(document.querySelector(".beamer-room")?.offsetHeight || 0))
      : String(Math.round((saved.split || DEFAULT_SPLIT) * 100));
    if (split.getAttribute("aria-valuenow") !== value) {
      split.setAttribute("aria-orientation", narrow.matches ? "horizontal" : "vertical");
      split.setAttribute("aria-valuemin", narrow.matches ? String(MIN_ROOM_H) : String(MIN_SPLIT * 100));
      split.setAttribute("aria-valuemax", narrow.matches ? String(Math.round(innerHeight)) : String(MAX_SPLIT * 100));
      split.setAttribute("aria-valuenow", value);
    }
  }

  /** Lay out for a new split, keeping the middle of the zoomed plan in view. */
  const resized = () => {
    save();
    lastScroller = null;
    sync();
  };

  const splitTo = (clientX, clientY) => {
    if (narrow.matches) {
      const room = document.querySelector(".beamer-room");
      if (!room) return;
      const top = room.getBoundingClientRect().top;
      saved.roomH = Math.round(clamp(clientY - top, MIN_ROOM_H, innerHeight * 0.95));
    } else {
      const board = document.getElementById("board");
      const split = document.querySelector(".beamer-split");
      if (!board || !split) return;
      const style = getComputedStyle(board);
      const r = board.getBoundingClientRect();
      const left = r.left + parseFloat(style.paddingLeft);
      const width = r.width - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight) - split.offsetWidth;
      saved.split = clamp((clientX - left - split.offsetWidth / 2) / width, MIN_SPLIT, MAX_SPLIT);
    }
    resized();
  };

  function resetSplit() {
    if (narrow.matches) delete saved.roomH;
    else delete saved.split;
    resized();
  }

  function splitKey(e) {
    const grow = narrow.matches ? "ArrowDown" : "ArrowRight";
    const shrink = narrow.matches ? "ArrowUp" : "ArrowLeft";
    if (e.key !== grow && e.key !== shrink) return;
    e.preventDefault();
    const sign = e.key === grow ? 1 : -1;
    if (narrow.matches) {
      const h = saved.roomH || document.querySelector(".beamer-room")?.offsetHeight || 0;
      saved.roomH = Math.round(clamp(h + sign * 24, MIN_ROOM_H, innerHeight * 0.95));
    } else {
      saved.split = clamp((saved.split || DEFAULT_SPLIT) + sign * 0.02, MIN_SPLIT, MAX_SPLIT);
    }
    resized();
  }

  let splitting = null;

  document.addEventListener("pointerdown", (e) => {
    const split = e.target.closest?.(".beamer-split");
    if (!split || (e.pointerType === "mouse" && e.button !== 0)) return;
    e.preventDefault();
    splitting = e.pointerId;
    split.classList.add("dragging");
    body.classList.add("beamer-resizing");
  });

  addEventListener("pointermove", (e) => {
    if (e.pointerId === splitting) splitTo(e.clientX, e.clientY);
  });

  const splitEnd = (e) => {
    if (e.pointerId !== splitting) return;
    splitting = null;
    document.querySelector(".beamer-split")?.classList.remove("dragging");
    body.classList.remove("beamer-resizing");
  };
  addEventListener("pointerup", splitEnd);
  addEventListener("pointercancel", splitEnd);

  narrow.addEventListener("change", resized);

  sync();
})();
