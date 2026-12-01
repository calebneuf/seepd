// Keeps the edge page live: re-fetch the live fragment every few seconds and
// patch the page in place. The page works without this (plain links and
// forms); this only saves pressing reload.
//
// Patching rather than replacing matters: buttons and links stay the same
// elements, so a tap that lands mid-refresh is not lost, focus stays put,
// and progress bars glide to their new width via CSS transitions.

(() => {
  "use strict";

  const live = document.getElementById("live");
  if (!live) return;

  const EVERY_MS = 3000;
  let busy = false;

  // Don't touch the page while someone is typing a pairing code.
  const typing = () => {
    const el = document.activeElement;
    return el && live.contains(el) && el.matches("input, textarea");
  };

  // Make `a` look like `b`, reusing nodes wherever the shape matches.
  function patch(a, b) {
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
  }

  // Template whitespace differs between the full page and the fragment; it
  // must not count as a change in shape.
  const significant = (node) =>
    node.nodeType !== Node.TEXT_NODE || node.nodeValue.trim() !== "";

  function patchChildren(a, b) {
    const old = [...a.childNodes].filter(significant);
    const next = [...b.childNodes].filter(significant);
    if (old.length !== next.length) {
      a.replaceChildren(...next.map((n) => n.cloneNode(true)));
      return;
    }
    old.forEach((node, i) => patch(node, next[i]));
  }

  async function refresh() {
    if (busy || document.hidden || typing()) return;
    busy = true;
    try {
      const response = await fetch("/live", { cache: "no-store" });
      // Logged out (password set or changed elsewhere): reload to the login form.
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
  }

  setInterval(refresh, EVERY_MS);
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) refresh();
  });
})();
