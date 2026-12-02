// The player page: resume where you left off, remember progress, skip and
// speed buttons, keyboard keys, and "Up next" with a countdown.
//
// Settings come from data-* attributes on #stage, rendered from the edge's
// saved preferences. Progress is posted to /api/progress/<id> every few
// seconds while playing and when the page is left, so any device picks up
// where another stopped.

(() => {
  "use strict";

  const stage = document.getElementById("stage");
  const media = stage && stage.querySelector("video, audio");
  if (!media) return;

  const d = stage.dataset;
  const id = d.item;
  const resumeAt = Number(d.resume) || 0;
  const mode = d.resumeMode || "ask";
  const next = d.next || "";
  const nextTitle = d.nextTitle || "";
  const autoplayNext = d.autoplayNext === "1";
  const countdown = Number(d.countdown) || 0;
  const overlay = stage.querySelector(".overlay");
  const speedSelect = document.querySelector("[data-speed]");
  const wantsAutoplay = new URLSearchParams(location.search).has("autoplay");

  // Per-device conveniences. Storage may be unavailable; that's fine.
  const store = {
    get(key) {
      try {
        return localStorage.getItem(key);
      } catch {
        return null;
      }
    },
    set(key, value) {
      try {
        localStorage.setItem(key, value);
      } catch {
        // ignore
      }
    },
  };

  // ---- speed and volume --------------------------------------------------

  const speed = (() => {
    try {
      return sessionStorage.getItem("seepd.speed") || d.speed || "1";
    } catch {
      return d.speed || "1";
    }
  })();
  const applySpeed = (value) => {
    media.playbackRate = Number(value) || 1;
    if (speedSelect) speedSelect.value = value;
  };
  if (speedSelect) {
    speedSelect.addEventListener("change", () => {
      applySpeed(speedSelect.value);
      try {
        sessionStorage.setItem("seepd.speed", speedSelect.value);
      } catch {
        // ignore
      }
    });
  }
  const volume = Number(store.get("seepd.volume"));
  if (volume > 0 && volume <= 1) media.volume = volume;
  media.addEventListener("volumechange", () => {
    if (!media.muted) store.set("seepd.volume", String(media.volume));
  });
  // Browsers reset the rate when a source loads.
  media.addEventListener("loadedmetadata", () => applySpeed(speed));
  applySpeed(speed);

  // ---- progress ----------------------------------------------------------

  const SAVE_EVERY_MS = 10000;
  let lastSaved = 0;
  let lastPosition = -1;

  const body = (position) => {
    const form = new URLSearchParams();
    form.set("position", position.toFixed(1));
    if (Number.isFinite(media.duration)) {
      form.set("duration", media.duration.toFixed(1));
    }
    return form;
  };

  const save = (force) => {
    const position = media.currentTime || 0;
    const now = Date.now();
    if (!force && now - lastSaved < SAVE_EVERY_MS) return;
    if (Math.abs(position - lastPosition) < 1 && !force) return;
    lastSaved = now;
    lastPosition = position;
    fetch(`/api/progress/${id}`, {
      method: "POST",
      body: body(position),
      keepalive: true,
    }).catch(() => {});
  };

  // On the way out: a beacon survives the page closing.
  const saveOnLeave = () => {
    if (!media.currentTime) return;
    const sent =
      navigator.sendBeacon &&
      navigator.sendBeacon(`/api/progress/${id}`, body(media.currentTime));
    if (!sent) save(true);
  };

  media.addEventListener("timeupdate", () => {
    if (!media.paused) save(false);
  });
  media.addEventListener("pause", () => save(true));
  media.addEventListener("seeked", () => {
    lastSaved = 0;
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) saveOnLeave();
  });
  window.addEventListener("pagehide", saveOnLeave);

  // ---- overlay -----------------------------------------------------------

  const clock = (secs) => {
    const s = Math.max(0, Math.floor(secs));
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const ss = String(s % 60).padStart(2, "0");
    return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
  };

  const button = (label, primary, onClick) => {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = label;
    if (primary) b.className = "act";
    b.addEventListener("click", onClick);
    return b;
  };

  const show = (title, detail, buttons) => {
    overlay.replaceChildren();
    const box = document.createElement("div");
    box.className = "overlay-box";
    const h = document.createElement("p");
    h.className = "overlay-title";
    h.textContent = title;
    box.append(h);
    if (detail) {
      const p = document.createElement("p");
      p.className = "overlay-detail";
      p.textContent = detail;
      box.append(p);
    }
    const row = document.createElement("div");
    row.className = "overlay-actions";
    row.append(...buttons);
    box.append(row);
    overlay.append(box);
    overlay.hidden = false;
    buttons[0].focus({ preventScroll: true });
  };
  const hide = () => {
    overlay.hidden = true;
    overlay.replaceChildren();
  };

  const play = () => media.play().catch(() => {});

  // ---- resume ------------------------------------------------------------

  const start = () => {
    if (resumeAt > 0 && mode === "always") {
      media.currentTime = resumeAt;
      if (wantsAutoplay) play();
    } else if (resumeAt > 0 && mode === "ask") {
      show(`You stopped at ${d.resumeLabel || clock(resumeAt)}.`, "", [
        button(`Resume from ${d.resumeLabel || clock(resumeAt)}`, true, () => {
          hide();
          media.currentTime = resumeAt;
          play();
        }),
        button("Start over", false, () => {
          hide();
          media.currentTime = 0;
          play();
        }),
      ]);
    } else if (wantsAutoplay) {
      play();
    }
  };
  if (media.readyState >= 1) start();
  else media.addEventListener("loadedmetadata", start, { once: true });

  // ---- up next -----------------------------------------------------------

  let timer = 0;
  const cancelCountdown = () => {
    clearInterval(timer);
    timer = 0;
  };
  const goNext = () => {
    cancelCountdown();
    location.href = `${next}?autoplay=1`;
  };

  media.addEventListener("ended", () => {
    // Counts as watched to the end.
    lastSaved = 0;
    save(true);
    if (!next) return;
    if (!autoplayNext) {
      show("Up next", nextTitle, [
        button("Play next", true, goNext),
        button("Close", false, hide),
      ]);
      return;
    }
    if (countdown <= 0) {
      goNext();
      return;
    }
    let left = countdown;
    const detail = () => `${nextTitle} · starts in ${left} s`;
    show("Up next", detail(), [
      button("Play now", true, goNext),
      button("Cancel", false, () => {
        cancelCountdown();
        hide();
      }),
    ]);
    timer = setInterval(() => {
      left -= 1;
      const p = overlay.querySelector(".overlay-detail");
      if (p) p.textContent = detail();
      if (left <= 0) goNext();
    }, 1000);
  });
  media.addEventListener("play", () => {
    cancelCountdown();
    if (!overlay.hidden) hide();
  });

  // ---- buttons and keys --------------------------------------------------

  const skip = (secs) => {
    const end = Number.isFinite(media.duration) ? media.duration : Infinity;
    media.currentTime = Math.min(end, Math.max(0, media.currentTime + secs));
  };
  for (const b of document.querySelectorAll("[data-skip]")) {
    b.addEventListener("click", () => skip(Number(b.dataset.skip) || 0));
  }
  const back = Math.abs(Number(document.querySelector("[data-skip^='-']")?.dataset.skip) || 10);
  const forward = Number(document.querySelector("[data-skip]:not([data-skip^='-'])")?.dataset.skip) || 30;

  const fullscreen = () => {
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    else (media.tagName === "VIDEO" ? stage : media).requestFullscreen?.().catch(() => {});
  };

  document.addEventListener("keydown", (event) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const t = event.target;
    if (t && t.closest && t.closest("input, select, textarea, button, a, [contenteditable]")) {
      // Let space and enter press the focused control.
      if (event.key === " " || event.key === "Enter") return;
      if (t.closest("input, select, textarea, [contenteditable]")) return;
    }
    switch (event.key) {
      case " ":
      case "k":
      case "K":
        if (media.paused) play();
        else media.pause();
        break;
      case "j":
      case "J":
        skip(-back);
        break;
      case "l":
      case "L":
        skip(forward);
        break;
      case "ArrowLeft":
        skip(-5);
        break;
      case "ArrowRight":
        skip(5);
        break;
      case "f":
      case "F":
        fullscreen();
        break;
      case "m":
      case "M":
        media.muted = !media.muted;
        break;
      case "Escape":
        if (!overlay.hidden) {
          cancelCountdown();
          hide();
        }
        return;
      default:
        return;
    }
    event.preventDefault();
  });
})();
