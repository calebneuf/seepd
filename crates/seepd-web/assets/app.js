// Small touches for the edge page. Everything works without this script
// (plain links and forms); it only saves pressing reload and adds sums.
//
// 1. Live regions: any element with data-live="/url" re-fetches that
//    fragment every few seconds and is patched in place. Patching rather
//    than replacing matters: buttons and links stay the same elements, so a
//    tap that lands mid-refresh is not lost, focus stays put, and progress
//    bars glide to their new width via CSS transitions.
// 2. The picker on "Get more" pages: select all, and a running total of
//    size and arrival time that follows the chosen quality.

(() => {
  "use strict";

  // ---- live regions ------------------------------------------------------

  const live = document.querySelector("[data-live]");
  if (live) {
    const url = live.dataset.live;
    const EVERY_MS = 3000;
    let busy = false;

    // Don't touch the page while someone is typing into it.
    const typing = () => {
      const el = document.activeElement;
      return el && live.contains(el) && el.matches("input, textarea, select");
    };

    // Make `a` look like `b`, reusing nodes wherever the shape matches.
    const patch = (a, b) => {
      if (a.nodeType !== b.nodeType || a.nodeName !== b.nodeName) {
        a.replaceWith(b.cloneNode(true));
        return;
      }
      if (a.nodeType === Node.TEXT_NODE) {
        if (a.nodeValue !== b.nodeValue) a.nodeValue = b.nodeValue;
        return;
      }
      if (a.nodeType === Node.ELEMENT_NODE) {
        for (const { name, value } of b.attributes) {
          if (a.getAttribute(name) !== value) a.setAttribute(name, value);
        }
        for (const { name } of [...a.attributes]) {
          if (!b.hasAttribute(name)) a.removeAttribute(name);
        }
      }
      patchChildren(a, b);
    };

    // Template whitespace differs between the full page and the fragment;
    // it must not count as a change in shape.
    const significant = (node) =>
      node.nodeType !== Node.TEXT_NODE || node.nodeValue.trim() !== "";

    const patchChildren = (a, b) => {
      const old = [...a.childNodes].filter(significant);
      const next = [...b.childNodes].filter(significant);
      if (old.length !== next.length) {
        a.replaceChildren(...next.map((n) => n.cloneNode(true)));
        return;
      }
      old.forEach((node, i) => patch(node, next[i]));
    };

    const refresh = async () => {
      if (busy || document.hidden || typing()) return;
      busy = true;
      try {
        const response = await fetch(url, { cache: "no-store" });
        // Logged out (password set or changed elsewhere): reload to log in.
        if (response.status === 401) {
          location.reload();
          return;
        }
        if (!response.ok) return;
        const next = document.createElement("main");
        next.innerHTML = await response.text();
        patchChildren(live, next);
      } catch {
        // Offline or the edge is restarting: try again next tick.
      } finally {
        busy = false;
      }
    };

    setInterval(refresh, EVERY_MS);
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) refresh();
    });
  }

  // ---- corner speed --------------------------------------------------------

  const speedNow = document.querySelector("[data-speed-now]");
  if (speedNow) {
    const rate = (bps) => {
      if (bps >= 1e9) return `${(bps / 1e9).toFixed(1)} Gbps`;
      if (bps >= 1e6) return `${(bps / 1e6).toFixed(1)} Mbps`;
      if (bps >= 1e3) return `${Math.round(bps / 1e3)} kbps`;
      return `${bps} bps`;
    };
    // Same wording as view::speed_now on the server.
    const show = (s) => {
      const link = s.link && s.now - s.link.updated_at <= 15 ? s.link : null;
      let text;
      let mood;
      if (!s.hub) [text, mood] = ["Not paired", "stopped"];
      else if (!link) [text, mood] = ["Not running", "stopped"];
      else if (link.state === "offline") [text, mood] = ["Offline", "offline"];
      else if (link.state === "paused") [text, mood] = ["Paused", "paused"];
      else if (link.state === "seeping") [text, mood] = [`↓ ${rate(link.throughput_bps)}`, "seeping"];
      else [text, mood] = ["Idle", "idle"];
      if (speedNow.textContent !== text) speedNow.textContent = text;
      speedNow.dataset.mood = mood;
    };
    const tick = async () => {
      if (document.hidden) return;
      try {
        const r = await fetch("/api/status", { cache: "no-store" });
        if (r.ok) show(await r.json());
      } catch {
        // Try again next tick.
      }
    };
    setInterval(tick, 3000);
  }

  // Forms that ask first (delete buttons).
  for (const form of document.querySelectorAll("form[data-confirm]")) {
    form.addEventListener("submit", (event) => {
      if (!window.confirm(form.dataset.confirm)) event.preventDefault();
    });
  }

  // ---- picker ------------------------------------------------------------

  const picker = document.getElementById("picker");
  if (picker) {
    const rate = Number(picker.dataset.rate) || 0; // bits per second
    const profile = picker.querySelector("[data-profile]");
    const all = picker.querySelector("[data-all]");
    const sum = picker.querySelector("[data-sum]");
    const submit = picker.querySelector("[data-submit]");
    const boxes = [...picker.querySelectorAll('input[name="pick"]:not(:disabled)')];

    const bytes = (n) => {
      const units = ["B", "kB", "MB", "GB", "TB"];
      let i = 0;
      while (n >= 1000 && i < units.length - 1) {
        n /= 1000;
        i += 1;
      }
      return i === 0 ? `${n} B` : `${n.toFixed(1)} ${units[i]}`;
    };
    const span = (secs) => {
      if (secs < 60) return "under a minute";
      const d = Math.floor(secs / 86400);
      const h = Math.floor((secs % 86400) / 3600);
      const m = Math.floor((secs % 3600) / 60);
      if (d > 0) return `about ${d}d ${h}h`;
      if (h > 0) return `about ${h}h ${m}m`;
      return `about ${m}m`;
    };

    // Same rule as the server: duration × bitrate, never above the original;
    // "original" (or a profile without a bitrate) uses the original size.
    const estimate = (box) => {
      const opt = profile && profile.selectedOptions[0];
      const original = !opt || opt.value === "none";
      const kbps = opt ? Number(opt.dataset.kbps) || 0 : 0;
      const size = Number(box.dataset.size) || 0;
      const secs = Number(box.dataset.duration) || 0;
      if (original || (opt.value === "" && kbps === 0)) return size || null;
      if (!kbps || !secs) return null;
      const shrunk = Math.round((secs * kbps * 1000) / 8);
      return size ? Math.min(size, shrunk) : shrunk;
    };

    const describe = (n) => {
      if (n == null) return "";
      const eta = rate > 0 ? `, ${span(n / (rate / 8))}` : "";
      return `≈ ${bytes(n)}${eta}`;
    };

    const update = () => {
      let total = 0;
      let unknown = 0;
      let picked = 0;
      for (const box of boxes) {
        const n = estimate(box);
        const label = box.closest("li").querySelector("[data-est]");
        if (label) label.textContent = describe(n);
        if (box.checked) {
          picked += 1;
          if (n == null) unknown += 1;
          else total += n;
        }
      }
      if (all) all.checked = picked > 0 && picked === boxes.length;
      if (submit) {
        submit.disabled = picked === 0;
        submit.textContent = picked > 1 ? `Queue ${picked}` : "Queue";
      }
      if (sum) {
        sum.textContent =
          picked === 0
            ? ""
            : `${describe(total)}${unknown ? ` + ${unknown} unknown` : ""}`;
      }
    };

    if (all) {
      all.addEventListener("change", () => {
        for (const box of boxes) box.checked = all.checked;
        update();
      });
    }
    picker.addEventListener("change", (event) => {
      if (event.target !== all) update();
    });
    update();
  }
})();
