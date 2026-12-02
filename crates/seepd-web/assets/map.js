// Offline map viewer: shows a .pmtiles region from this edge with MapLibre
// and the Protomaps style. Everything (viewer, style, fonts, map data)
// comes from the edge itself, so it works with no internet.

(() => {
  "use strict";

  const el = document.getElementById("map");
  if (!el || !window.maplibregl || !window.pmtiles || !window.basemaps) return;

  const protocol = new pmtiles.Protocol();
  maplibregl.addProtocol("pmtiles", protocol.tile);
  const url = new URL(el.dataset.src, location.href).href;
  const archive = new pmtiles.PMTiles(url);
  protocol.add(archive);

  const dark = window.matchMedia("(prefers-color-scheme: dark)").matches;

  archive
    .getHeader()
    .then((h) => {
      const map = new maplibregl.Map({
        container: el,
        style: {
          version: 8,
          glyphs: `${location.origin}/static/fonts/{fontstack}/{range}.pbf`,
          sources: {
            protomaps: {
              type: "vector",
              url: `pmtiles://${url}`,
              attribution:
                '© <a href="https://www.openstreetmap.org/copyright">OpenStreetMap</a> · Protomaps',
            },
          },
          layers: basemaps.layers("protomaps", basemaps.namedFlavor(dark ? "dark" : "light"), {
            lang: "en",
          }),
        },
        bounds: [
          [h.minLon, h.minLat],
          [h.maxLon, h.maxLat],
        ],
        // A little past the data's detail still reads fine; far past is mush.
        maxZoom: Math.min(22, (h.maxZoom || 14) + 3),
        attributionControl: { compact: true },
      });
      map.addControl(new maplibregl.NavigationControl(), "top-right");
      map.addControl(new maplibregl.ScaleControl({ unit: "metric" }), "bottom-left");
      map.addControl(new maplibregl.FullscreenControl(), "top-right");
      // The style names point-of-interest icons we don't ship; draw them
      // as nothing so their labels still show.
      map.on("styleimagemissing", (e) => {
        if (!map.hasImage(e.id)) {
          map.addImage(e.id, { width: 1, height: 1, data: new Uint8Array(4) });
        }
      });
    })
    .catch(() => {
      el.textContent = "This map file couldn't be read.";
    });
})();
