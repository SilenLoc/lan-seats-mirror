// Cam room: everyone in the room streams to everyone else over a direct
// browser-to-browser connection (WebRTC, one connection per pair). The server
// only relays the setup messages: this page polls it for the people in the
// room and for messages addressed to it.
//
// Connection setup follows the "perfect negotiation" pattern, so either side
// can add or drop its camera at any time: of each pair, the peer with the
// smaller id is "polite" and gives way when both make an offer at once.
(() => {
  "use strict";

  const root = document.getElementById("cam");
  if (!root) return;

  const ROOM = root.dataset.room;
  const MY_USER = Number(root.dataset.me);
  const ICE = JSON.parse(root.dataset.ice || "[]");
  const POLL_MS = 1000;
  const VIDEO = { width: { ideal: 640 }, height: { ideal: 480 }, frameRate: { ideal: 24 } };

  const $ = (id) => document.getElementById(id);
  const grid = $("cam-grid");
  const statusEl = $("cam-status");
  const joinBox = $("cam-join");
  const controls = $("cam-controls");
  const joinCamBtn = $("join-cam");
  const joinWatchBtn = $("join-watch");
  const videoBtn = $("cam-video");
  const audioBtn = $("cam-audio");
  const leaveBtn = $("cam-leave");

  const canCapture = window.isSecureContext && !!navigator.mediaDevices?.getUserMedia;
  if (!canCapture) {
    joinCamBtn.disabled = true;
    $("cam-insecure").hidden = false;
  }

  /** My peer id while in the room. */
  let me = null;
  /** Newest message received, sent back so the server can forget older ones. */
  let after = 0;
  let pollTimer = null;
  /** My camera and mic; empty while watching. */
  const local = new MediaStream();
  /** peer id -> { info, pc, polite, makingOffer, ignoreOffer, senders, tile } */
  const peers = new Map();
  let selfTile = null;

  // ---------- Status and errors ----------

  /** Until when a warning stays up before the room summary replaces it. */
  let holdUntil = 0;

  function setStatus(text, kind = "") {
    if (kind === "error" || kind === "warn") holdUntil = Date.now() + 6000;
    statusEl.textContent = text;
    statusEl.className = "cam-status" + (kind ? ` is-${kind}` : "");
  }

  /** The text of an error answer (the server sends a small HTML toast). */
  async function errorText(res) {
    try {
      const doc = new DOMParser().parseFromString(await res.text(), "text/html");
      return doc.body.textContent.trim() || `Error ${res.status}`;
    } catch {
      return `Error ${res.status}`;
    }
  }

  function post(url, body, extra = {}) {
    return fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
      ...extra,
    });
  }

  // ---------- Tiles ----------

  function el(tag, className, text) {
    const e = document.createElement(tag);
    if (className) e.className = className;
    if (text != null) e.textContent = text;
    return e;
  }

  function makeTile(name, isSelf) {
    const tile = el("figure", "cam-tile" + (isSelf ? " is-self" : ""));
    const video = el("video");
    video.autoplay = true;
    video.playsInline = true;
    // Never play my own sound back to me.
    if (isSelf) video.muted = true;
    const off = el("div", "cam-off");
    const note = el("span", "cam-note");
    off.append(el("span", "cam-initial", (name.trim()[0] || "?").toUpperCase()), note);
    const bar = el("figcaption", "cam-bar-tile");
    const nameEl = el("span", "cam-name", isSelf ? `${name} (you)` : name);
    const muted = el("span", "cam-muted", "Muted");
    const state = el("span", "cam-conn");
    bar.append(nameEl, muted, state);
    tile.append(video, off, bar);
    grid.append(tile);
    return { tile, video, off, note, muted, state, bar, nameEl };
  }

  function showTile(t, { video, audio, conn }) {
    t.tile.classList.toggle("has-video", video);
    t.off.hidden = video;
    t.note.textContent = audio ? "Camera off" : "Just watching";
    t.muted.hidden = audio;
    t.state.textContent = conn || "";
    t.state.hidden = !conn;
  }

  function refreshSelf() {
    if (!selfTile) return;
    const tracks = local.getVideoTracks();
    selfTile.video.srcObject = tracks.length ? new MediaStream(tracks) : null;
    showTile(selfTile, { video: has("video"), audio: has("audio") });
  }

  function refreshPeer(peer) {
    // Two people who are both just watching have nothing to connect.
    const sending = peer.info.video || peer.info.audio || local.getTracks().length > 0;
    const conn = sending && {
      new: "Connecting...",
      connecting: "Connecting...",
      disconnected: "Reconnecting...",
      failed: "No connection",
    }[peer.pc.connectionState];
    showTile(peer.tile, { video: peer.info.video, audio: peer.info.audio, conn });
  }

  /** Donation shortcut: picks this person in the donation form next to the videos. */
  function addTip(peer) {
    if (peer.info.user_id === MY_USER) return;
    const tip = el("button", "btn btn-xs btn-accent cam-tip", "Donate");
    tip.type = "button";
    tip.title = `Send ${peer.info.name} a donation`;
    tip.addEventListener("click", () => {
      const select = $("donate-to");
      const amount = $("donate-amount");
      if (!select) return;
      select.value = String(peer.info.user_id);
      amount?.focus();
      $("donate-panel")?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    });
    peer.tile.bar.append(tip);
  }

  // ---------- Local camera and mic ----------

  const has = (kind) => local.getTracks().some((t) => t.kind === kind);

  function updateButtons() {
    const video = has("video");
    const audio = has("audio");
    videoBtn.textContent = video ? "Camera off" : "Camera on";
    videoBtn.setAttribute("aria-pressed", String(video));
    videoBtn.classList.toggle("btn-primary", video);
    videoBtn.disabled = !canCapture;
    audioBtn.textContent = audio ? "Mute" : "Unmute";
    audioBtn.setAttribute("aria-pressed", String(audio));
    audioBtn.classList.toggle("btn-primary", audio);
    audioBtn.disabled = !canCapture;
  }

  /** Turns my camera or mic on or off, for every connection at once. */
  async function setLocal(kind, on) {
    if (on) {
      const stream = await navigator.mediaDevices.getUserMedia(
        kind === "video" ? { video: VIDEO } : { audio: true },
      );
      const track = stream.getTracks()[0];
      local.addTrack(track);
      for (const peer of peers.values()) attach(peer, track);
    } else {
      for (const track of local.getTracks()) {
        if (track.kind !== kind) continue;
        // Stopping the track also turns the camera light off.
        track.stop();
        local.removeTrack(track);
      }
      for (const peer of peers.values()) peer.senders[kind]?.replaceTrack(null);
    }
    refreshSelf();
    updateButtons();
  }

  /** Sends a local track to a peer, reusing the slot of an earlier one. */
  function attach(peer, track) {
    const sender = peer.senders[track.kind];
    if (sender) {
      sender.replaceTrack(track).catch((e) => console.warn("replaceTrack", e));
    } else {
      peer.senders[track.kind] = peer.pc.addTrack(track, local);
    }
  }

  async function toggle(kind) {
    const btn = kind === "video" ? videoBtn : audioBtn;
    btn.disabled = true;
    try {
      await setLocal(kind, !has(kind));
    } catch (e) {
      setStatus(`Could not use your ${kind === "video" ? "camera" : "microphone"}: ${e.message}`, "error");
    } finally {
      updateButtons();
    }
  }

  // ---------- Messages to other peers ----------

  let outbox = [];
  let sending = false;

  function send(to, data) {
    outbox.push({ to, data });
    if (!sending) setTimeout(flush, 30);
  }

  /** Sends queued messages in order, one request at a time. */
  async function flush() {
    if (sending) return;
    sending = true;
    try {
      while (outbox.length && me) {
        const batch = outbox.splice(0, 50);
        try {
          await post(`/cams/${ROOM}/signal`, { peer: me, signals: batch });
        } catch (e) {
          console.warn("signal", e);
        }
      }
    } finally {
      sending = false;
    }
  }

  // ---------- Connections ----------

  function connect(info) {
    const pc = new RTCPeerConnection({ iceServers: ICE.length ? [{ urls: ICE }] : [] });
    const peer = {
      info,
      pc,
      polite: me < info.id,
      makingOffer: false,
      ignoreOffer: false,
      senders: {},
      tracks: new Map(),
      tile: makeTile(info.name, false),
    };
    peers.set(info.id, peer);
    addTip(peer);

    pc.onnegotiationneeded = async () => {
      try {
        peer.makingOffer = true;
        await pc.setLocalDescription();
        send(info.id, { description: pc.localDescription });
      } catch (e) {
        console.warn("offer", e);
      } finally {
        peer.makingOffer = false;
      }
    };
    pc.onicecandidate = ({ candidate }) => {
      if (candidate) send(info.id, { candidate });
    };
    pc.ontrack = ({ track }) => {
      peer.tracks.set(track.kind, track);
      // A fresh stream each time, so the element surely picks up the new track.
      peer.tile.video.srcObject = new MediaStream([...peer.tracks.values()]);
      peer.tile.video.play().catch(() => {});
    };
    pc.onconnectionstatechange = () => {
      if (pc.connectionState === "failed") pc.restartIce();
      refreshPeer(peer);
    };

    for (const track of local.getTracks()) attach(peer, track);
    refreshPeer(peer);
    return peer;
  }

  function disconnect(id) {
    const peer = peers.get(id);
    if (!peer) return;
    peer.pc.close();
    peer.tile.tile.remove();
    peers.delete(id);
  }

  async function onSignal(from, data) {
    const peer = peers.get(from);
    if (!peer) return;
    const { pc } = peer;
    try {
      if (data.description) {
        const offerCollision =
          data.description.type === "offer" && (peer.makingOffer || pc.signalingState !== "stable");
        peer.ignoreOffer = !peer.polite && offerCollision;
        if (peer.ignoreOffer) return;
        await pc.setRemoteDescription(data.description);
        if (data.description.type === "offer") {
          await pc.setLocalDescription();
          send(from, { description: pc.localDescription });
        }
      } else if (data.candidate) {
        try {
          await pc.addIceCandidate(data.candidate);
        } catch (e) {
          if (!peer.ignoreOffer) console.warn("candidate", e);
        }
      }
    } catch (e) {
      console.warn("signal from", from, e);
    }
  }

  /** Connects to newcomers and drops whoever left. */
  function sync(list) {
    const present = new Set();
    for (const info of list) {
      if (info.id === me) continue;
      present.add(info.id);
      const peer = peers.get(info.id) || connect(info);
      peer.info = info;
      refreshPeer(peer);
    }
    for (const id of [...peers.keys()]) {
      if (!present.has(id)) disconnect(id);
    }
    const others = new Set(list.filter((p) => p.id !== me).map((p) => p.user_id)).size;
    if (Date.now() < holdUntil) return;
    setStatus(others === 0 ? "Live. Nobody else is here yet." : `Live with ${others} ${others === 1 ? "other" : "others"}`, "ok");
  }

  // ---------- Joining, polling, leaving ----------

  async function enter() {
    const res = await post(`/cams/${ROOM}/join`, { video: has("video"), audio: has("audio") });
    if (!res.ok) throw new Error(await errorText(res));
    ({ peer: me } = await res.json());
    after = 0;
  }

  async function join(withCamera) {
    joinCamBtn.disabled = joinWatchBtn.disabled = true;
    setStatus("Joining...");
    if (withCamera) {
      try {
        const stream = await navigator.mediaDevices.getUserMedia({ video: VIDEO, audio: true });
        for (const track of stream.getTracks()) local.addTrack(track);
      } catch (e) {
        setStatus(`Could not use your camera (${e.message}). Joining to watch.`, "warn");
      }
    }
    try {
      await enter();
    } catch (e) {
      stopLocal();
      setStatus(e.message, "error");
      joinCamBtn.disabled = !canCapture;
      joinWatchBtn.disabled = false;
      return;
    }
    joinBox.hidden = true;
    controls.hidden = false;
    selfTile = makeTile(root.dataset.name || "Me", true);
    refreshSelf();
    updateButtons();
    poll();
  }

  async function poll() {
    pollTimer = null;
    if (!me) return;
    try {
      const q = new URLSearchParams({
        peer: me,
        after: String(after),
        video: has("video") ? "1" : "0",
        audio: has("audio") ? "1" : "0",
      });
      const res = await fetch(`/cams/${ROOM}/poll?${q}`, { cache: "no-store" });
      if (res.status === 410) {
        // The server forgot me (I was away too long, or the room closed): join again.
        for (const id of [...peers.keys()]) disconnect(id);
        try {
          await enter();
        } catch (e) {
          closed(e.message);
          return;
        }
      } else if (res.status === 401) {
        location.href = "/login";
        return;
      } else if (!res.ok) {
        setStatus(await errorText(res), "warn");
      } else {
        const update = await res.json();
        sync(update.peers);
        for (const s of update.signals) {
          after = Math.max(after, s.seq);
          await onSignal(s.from, s.data);
        }
      }
    } catch {
      setStatus("Lost the connection to the server, retrying...", "warn");
    }
    if (me && !pollTimer) pollTimer = setTimeout(poll, POLL_MS);
  }

  function stopLocal() {
    for (const track of local.getTracks()) {
      track.stop();
      local.removeTrack(track);
    }
  }

  /** Leaves the room. Also runs when the page goes away. */
  function leave() {
    if (!me) return;
    const id = me;
    me = null;
    clearTimeout(pollTimer);
    pollTimer = null;
    outbox = [];
    post(`/cams/${ROOM}/leave`, { peer: id }, { keepalive: true }).catch(() => {});
    for (const pid of [...peers.keys()]) disconnect(pid);
    stopLocal();
    selfTile?.tile.remove();
    selfTile = null;
  }

  function closed(message) {
    leave();
    controls.hidden = true;
    joinBox.hidden = true;
    setStatus(message || "This cam room was closed.", "error");
  }

  joinCamBtn.addEventListener("click", () => join(true));
  joinWatchBtn.addEventListener("click", () => join(false));
  videoBtn.addEventListener("click", () => toggle("video"));
  audioBtn.addEventListener("click", () => toggle("audio"));
  leaveBtn.addEventListener("click", () => {
    leave();
    controls.hidden = true;
    joinBox.hidden = false;
    joinCamBtn.disabled = !canCapture;
    joinWatchBtn.disabled = false;
    setStatus("You left the room.");
  });
  window.addEventListener("pagehide", leave);
})();
