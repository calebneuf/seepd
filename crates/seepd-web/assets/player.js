// The player page: our own video controls (big play button, a bar that
// fades while you watch, a seek bar with times, skip, volume, speed, next,
// full screen), resume where you left off, progress saved for every device,
// keyboard keys, and "Up next" with a countdown.
//
// Settings come from data-* attributes on #stage, rendered from the edge's
// saved preferences. The <video> keeps the browser's own controls in the
// HTML, so the page still works without this script; we swap them out.

(() => {
  "use strict";

  const stage = document.getElementById("stage");
  const media = stage && stage.querySelector("video, audio");
  if (!media) return;

  const d = stage.dataset;
  const id = d.item;
  const isVideo = media.tagName === "VIDEO";
  const resumeAt = Number(d.resume) || 0;
  const mode = d.resumeMode || "ask";
  const next = d.next || "";
  const nextTitle = d.nextTitle || "";
  const autoplayNext = d.autoplayNext === "1";
  const countdown = Number(d.countdown) || 0;
  const back = Number(d.skipBack) || 10;
  const forward = Number(d.skipForward) || 30;
  const SPEEDS = ["0.75", "1", "1.25", "1.5", "1.75", "2"];
  const overlay = stage.querySelector(".overlay");
  const wantsAutoplay = new URLSearchParams(location.search).has("autoplay");

  // Per-device conveniences. Storage may be unavailable; that's fine.
  const store = {
    get(area, key) {
      try {
        return window[area].getItem(key);
      } catch {
        return null;
      }
    },
    set(area, key, value) {
      try {
        window[area].setItem(key, value);
      } catch {
        // ignore
      }
    },
  };

  const clock = (secs) => {
    if (!Number.isFinite(secs)) return "0:00";
    const s = Math.max(0, Math.floor(secs));
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const ss = String(s % 60).padStart(2, "0");
    return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
  };

  const play = () => media.play().catch(() => {});
  const toggle = () => (media.paused ? play() : media.pause());
  const skip = (secs) => {
    const end = Number.isFinite(media.duration) ? media.duration : Infinity;
    media.currentTime = Math.min(end, Math.max(0, media.currentTime + secs));
  };
  const fullscreen = () => {
    if (document.fullscreenElement) {
      document.exitFullscreen().catch(() => {});
    } else if (stage.requestFullscreen) {
      stage.requestFullscreen().catch(() => {});
    } else if (media.webkitEnterFullscreen) {
      media.webkitEnterFullscreen(); // iPhone Safari
    }
  };

  // ---- speed and volume --------------------------------------------------

  const speedListeners = [];
  let speed = store.get("sessionStorage", "seepd.speed") || d.speed || "1";
  const setSpeed = (value, remember) => {
    speed = value;
    media.playbackRate = Number(value) || 1;
    for (const f of speedListeners) f(value);
    if (remember) store.set("sessionStorage", "seepd.speed", value);
  };
  // Browsers reset the rate when a source loads.
  media.addEventListener("loadedmetadata", () => setSpeed(speed, false));

  const volume = Number(store.get("localStorage", "seepd.volume"));
  if (volume > 0 && volume <= 1) media.volume = volume;
  media.addEventListener("volumechange", () => {
    if (!media.muted) store.set("localStorage", "seepd.volume", String(media.volume));
  });

  // Audio keeps the simple deck under it.
  const deckSpeed = document.querySelector(".deck [data-speed]");
  if (deckSpeed) {
    speedListeners.push((v) => {
      deckSpeed.value = v;
    });
    deckSpeed.addEventListener("change", () => setSpeed(deckSpeed.value, true));
  }
  for (const b of document.querySelectorAll(".deck [data-skip]")) {
    b.addEventListener("click", () => skip(Number(b.dataset.skip) || 0));
  }

  // ---- custom video controls ---------------------------------------------

  const svg = (path, filled) =>
    `<svg viewBox="0 0 24 24" aria-hidden="true"${filled ? ' class="fill"' : ""}><path d="${path}"/></svg>`;
  const ICON = {
    play: svg("M7 4.5v15l12.5-7.5z", true),
    pause: svg("M6.5 4.5h4v15h-4zM13.5 4.5h4v15h-4z", true),
    back: svg("M4 12a8 8 0 1 0 2.3-5.6M4 4v4h4"),
    forward: svg("M20 12a8 8 0 1 1-2.3-5.6M20 4v4h-4"),
    next: svg("M5 5l10 7-10 7zM16.5 5h2.5v14h-2.5z", true),
    volume: svg("M4 9h4l5-4v14l-5-4H4zM16 9a4 4 0 0 1 0 6M18.5 6.5a8 8 0 0 1 0 11"),
    mute: svg("M4 9h4l5-4v14l-5-4H4zM16.5 9.5l5 5M21.5 9.5l-5 5"),
    full: svg("M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"),
    exitFull: svg("M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5"),
    pip: svg("M3 5h18v14H3zM12 12h7v5h-7z"),
  };

  const el = (tag, cls, html) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (html != null) e.innerHTML = html;
    return e;
  };
  const iconButton = (icon, label, onClick) => {
    const b = el("button", "pc-btn", icon);
    b.type = "button";
    b.setAttribute("aria-label", label);
    b.title = label;
    b.addEventListener("click", (e) => {
      e.stopPropagation();
      onClick(b);
    });
    return b;
  };

  let showChrome = () => {};
  if (isVideo) {
    media.controls = false;
    stage.classList.add("custom");

    const chrome = el("div", "chrome");
    const top = el("div", "chrome-top");
    top.append(el("span", "chrome-title", ""));
    top.firstChild.textContent = d.title || "";

    const bigPlay = iconButton(ICON.play, "Play", toggle);
    bigPlay.classList.add("big-play");
    const spinner = el("div", "spinner");
    spinner.hidden = true;

    // Seek bar.
    const seek = el("div", "seek");
    seek.tabIndex = 0;
    seek.setAttribute("role", "slider");
    seek.setAttribute("aria-label", "Seek");
    seek.setAttribute("aria-valuemin", "0");
    const track = el("div", "seek-track");
    const buffered = el("div", "seek-buffer");
    const played = el("div", "seek-played");
    const thumb = el("div", "seek-thumb");
    track.append(buffered, played, thumb);
    const tip = el("div", "seek-tip");
    tip.hidden = true;
    seek.append(track, tip);

    // Bar buttons.
    const playBtn = iconButton(ICON.play, "Play (K)", toggle);
    const backBtn = iconButton(ICON.back, `Back ${back} seconds (J)`, () => skip(-back));
    backBtn.append(el("span", "pc-num", String(back)));
    const fwdBtn = iconButton(ICON.forward, `Forward ${forward} seconds (L)`, () => skip(forward));
    fwdBtn.append(el("span", "pc-num", String(forward)));
    const left = el("div", "pc-group");
    left.append(playBtn, backBtn, fwdBtn);
    if (next) {
      left.append(
        iconButton(ICON.next, `Next: ${nextTitle}`, () => {
          location.href = `${next}?autoplay=1`;
        }),
      );
    }
    const muteBtn = iconButton(ICON.volume, "Mute (M)", () => {
      media.muted = !media.muted;
    });
    const vol = el("input", "pc-volume");
    vol.type = "range";
    vol.min = "0";
    vol.max = "1";
    vol.step = "0.05";
    vol.setAttribute("aria-label", "Volume");
    vol.addEventListener("input", () => {
      media.volume = Number(vol.value);
      media.muted = media.volume === 0;
    });
    vol.addEventListener("click", (e) => e.stopPropagation());
    const volBox = el("div", "pc-vol");
    volBox.append(muteBtn, vol);
    const time = el("span", "pc-time", "0:00 / 0:00");
    left.append(volBox, time);

    // Speed menu.
    const speedWrap = el("div", "pc-speed");
    const speedBtn = el("button", "pc-btn pc-text", "1×");
    speedBtn.type = "button";
    speedBtn.setAttribute("aria-haspopup", "menu");
    speedBtn.setAttribute("aria-expanded", "false");
    speedBtn.title = "Playback speed";
    const menu = el("div", "pc-menu");
    menu.setAttribute("role", "menu");
    menu.hidden = true;
    for (const s of SPEEDS) {
      const item = el("button", "pc-menu-item", `${s}×`);
      item.type = "button";
      item.setAttribute("role", "menuitemradio");
      item.dataset.value = s;
      item.addEventListener("click", (e) => {
        e.stopPropagation();
        setSpeed(s, true);
        closeMenu();
      });
      menu.append(item);
    }
    const closeMenu = () => {
      menu.hidden = true;
      speedBtn.setAttribute("aria-expanded", "false");
    };
    speedBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      menu.hidden = !menu.hidden;
      speedBtn.setAttribute("aria-expanded", String(!menu.hidden));
      if (!menu.hidden) {
        (menu.querySelector('[aria-checked="true"]') || menu.firstChild).focus();
      }
    });
    document.addEventListener("click", closeMenu);
    speedWrap.append(speedBtn, menu);
    speedListeners.push((v) => {
      speedBtn.textContent = `${v}×`;
      for (const item of menu.children) {
        item.setAttribute("aria-checked", String(item.dataset.value === v));
      }
    });

    const right = el("div", "pc-group");
    right.append(speedWrap);
    if (document.pictureInPictureEnabled && !media.disablePictureInPicture) {
      right.append(
        iconButton(ICON.pip, "Picture in picture", () => {
          if (document.pictureInPictureElement) document.exitPictureInPicture().catch(() => {});
          else media.requestPictureInPicture().catch(() => {});
        }),
      );
    }
    const fullBtn = iconButton(ICON.full, "Full screen (F)", fullscreen);
    right.append(fullBtn);

    const bar = el("div", "pc-bar");
    bar.append(left, right);
    const bottom = el("div", "chrome-bottom");
    bottom.append(seek, bar);
    chrome.append(top, bigPlay, spinner, bottom);
    stage.insertBefore(chrome, overlay);

    // State → UI.
    const sync = () => {
      const paused = media.paused;
      playBtn.innerHTML = paused ? ICON.play : ICON.pause;
      playBtn.setAttribute("aria-label", paused ? "Play (K)" : "Pause (K)");
      bigPlay.innerHTML = paused ? ICON.play : ICON.pause;
      stage.classList.toggle("playing", !paused);
    };
    const progress = () => {
      const dur = media.duration;
      const t = media.currentTime || 0;
      const share = Number.isFinite(dur) && dur > 0 ? t / dur : 0;
      played.style.width = `${share * 100}%`;
      thumb.style.left = `${share * 100}%`;
      time.textContent = `${clock(t)} / ${clock(dur)}`;
      seek.setAttribute("aria-valuemax", String(Math.floor(dur || 0)));
      seek.setAttribute("aria-valuenow", String(Math.floor(t)));
      seek.setAttribute("aria-valuetext", `${clock(t)} of ${clock(dur)}`);
      let end = 0;
      for (let i = 0; i < media.buffered.length; i += 1) {
        if (media.buffered.start(i) <= t + 0.5) end = Math.max(end, media.buffered.end(i));
      }
      buffered.style.width = Number.isFinite(dur) && dur > 0 ? `${(end / dur) * 100}%` : "0";
    };
    const volSync = () => {
      const silent = media.muted || media.volume === 0;
      muteBtn.innerHTML = silent ? ICON.mute : ICON.volume;
      muteBtn.setAttribute("aria-label", silent ? "Unmute (M)" : "Mute (M)");
      vol.value = media.muted ? "0" : String(media.volume);
    };
    for (const ev of ["play", "pause", "ended"]) media.addEventListener(ev, sync);
    for (const ev of ["timeupdate", "durationchange", "progress", "loadedmetadata", "seeking"]) {
      media.addEventListener(ev, progress);
    }
    media.addEventListener("volumechange", volSync);
    media.addEventListener("waiting", () => {
      spinner.hidden = false;
    });
    for (const ev of ["playing", "canplay", "pause"]) {
      media.addEventListener(ev, () => {
        spinner.hidden = true;
      });
    }
    document.addEventListener("fullscreenchange", () => {
      const on = document.fullscreenElement === stage;
      fullBtn.innerHTML = on ? ICON.exitFull : ICON.full;
      fullBtn.setAttribute("aria-label", on ? "Exit full screen (F)" : "Full screen (F)");
      stage.classList.toggle("is-full", on);
    });
    sync();
    progress();
    volSync();

    // Seeking by pointer, with a time tip on hover.
    const at = (clientX) => {
      const r = track.getBoundingClientRect();
      const share = Math.min(1, Math.max(0, (clientX - r.left) / r.width));
      return { share, secs: share * (media.duration || 0), x: clientX - r.left };
    };
    let dragging = false;
    seek.addEventListener("pointerdown", (e) => {
      if (!Number.isFinite(media.duration)) return;
      dragging = true;
      seek.setPointerCapture(e.pointerId);
      seek.classList.add("dragging");
      media.currentTime = at(e.clientX).secs;
      e.stopPropagation();
    });
    seek.addEventListener("pointermove", (e) => {
      const p = at(e.clientX);
      tip.hidden = false;
      tip.textContent = clock(p.secs);
      tip.style.left = `${p.x}px`;
      if (dragging) {
        played.style.width = `${p.share * 100}%`;
        thumb.style.left = `${p.share * 100}%`;
        media.currentTime = p.secs;
      }
    });
    const endDrag = () => {
      dragging = false;
      seek.classList.remove("dragging");
    };
    seek.addEventListener("pointerup", endDrag);
    seek.addEventListener("pointercancel", endDrag);
    seek.addEventListener("pointerleave", () => {
      if (!dragging) tip.hidden = true;
    });
    seek.addEventListener("click", (e) => e.stopPropagation());

    // Show the controls on movement; fade them while playing.
    let hideTimer = 0;
    showChrome = () => {
      stage.classList.remove("idle");
      clearTimeout(hideTimer);
      hideTimer = setTimeout(() => {
        const busy = !menu.hidden || dragging || bottom.matches(":hover");
        if (!media.paused && !busy) stage.classList.add("idle");
      }, 2800);
    };
    stage.addEventListener("pointermove", (e) => {
      if (e.pointerType === "mouse") showChrome();
    });
    stage.addEventListener("focusin", showChrome);
    media.addEventListener("pause", showChrome);
    media.addEventListener("play", showChrome);

    // Click the picture to play or pause; on touch, the first tap only
    // brings the controls back. Double-click for full screen.
    stage.addEventListener("pointerup", (e) => {
      if (e.target !== media && e.target !== chrome && e.target !== top) return;
      if (e.pointerType !== "mouse" && stage.classList.contains("idle")) {
        showChrome();
        return;
      }
      toggle();
      showChrome();
    });
    media.addEventListener("dblclick", fullscreen);
    chrome.addEventListener("dblclick", (e) => {
      if (e.target === chrome) fullscreen();
    });
  }
  setSpeed(speed, false);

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

  const button = (label, primary, onClick) => {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = label;
    if (primary) b.className = "act";
    b.addEventListener("click", (e) => {
      e.stopPropagation();
      onClick();
    });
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
    stage.classList.add("asking");
    buttons[0].focus({ preventScroll: true });
  };
  const hide = () => {
    overlay.hidden = true;
    overlay.replaceChildren();
    stage.classList.remove("asking");
  };
  overlay.addEventListener("pointerup", (e) => e.stopPropagation());

  // ---- resume ------------------------------------------------------------

  const start = () => {
    if (resumeAt > 0 && mode === "always") {
      media.currentTime = resumeAt;
      if (wantsAutoplay) play();
    } else if (resumeAt > 0 && mode === "ask") {
      const label = d.resumeLabel || clock(resumeAt);
      show(`You stopped at ${label}.`, "", [
        button(`Resume from ${label}`, true, () => {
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

  // ---- keys --------------------------------------------------------------

  document.addEventListener("keydown", (event) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const t = event.target;
    if (t && t.closest && t.closest("input, select, textarea, [contenteditable]")) return;
    // Space and Enter press a focused button or link.
    if ((event.key === " " || event.key === "Enter") && t && t.closest && t.closest("button, a")) {
      return;
    }
    switch (event.key) {
      case " ":
      case "k":
      case "K":
        toggle();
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
      case "ArrowUp":
        if (!isVideo) return;
        media.volume = Math.min(1, media.volume + 0.1);
        media.muted = false;
        break;
      case "ArrowDown":
        if (!isVideo) return;
        media.volume = Math.max(0, media.volume - 0.1);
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
    showChrome();
    event.preventDefault();
  });
  // Under the player: what the file really is (resolution, bitrate),
  // beside the hub profile that made it.
  const quality = document.getElementById("quality");
  const qualityText = quality && quality.querySelector("[data-quality-text]");
  const showQuality = () => {
    if (!qualityText) return;
    const parts = [];
    const w = media.videoWidth;
    const h = media.videoHeight;
    if (isVideo && w && h) parts.push(`${Math.min(w, h)}p (${w}×${h})`);
    const size = Number(quality.dataset.size) || 0;
    if (size && Number.isFinite(media.duration) && media.duration > 0) {
      const kbps = (size * 8) / media.duration / 1000;
      parts.push(kbps >= 1000 ? `${(kbps / 1000).toFixed(1)} Mbit/s` : `${Math.round(kbps)} kbit/s`);
    }
    if (qualityText.dataset.profile) parts.push(qualityText.dataset.profile);
    if (!parts.length) return;
    qualityText.textContent = parts.join(" · ");
    quality.hidden = false;
  };
  if (media.readyState >= 1) showQuality();
  else media.addEventListener("loadedmetadata", showQuality, { once: true });
})();
