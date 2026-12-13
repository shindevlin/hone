/* Hone glow map: a dark base map tilted about 45 degrees, activity drawn as a soft teal glow,
 * thin glowing contour rings on top, glowing borders per area in its own colour, upright
 * full-size labels, and the most active areas raised with a lit top rim.
 * Flat, without raised shapes, in battery saver (or ?flat=1).
 *
 * Needs, before this file: maplibre-gl (JS + CSS), d3-array and d3-contour (UMD builds).
 *
 *   const g = HoneGlowMap.create("map", {center: [-89.2, 13.7], zoom: 6});
 *   g.setData([{lng, lat, value, color, ring: [[lng, lat], ...], label, popup}]);
 */
(() => {
  const TEAL = "#36D3A0", BASE = "#0E1420";
  const STYLE = "https://tiles.openfreemap.org/styles/dark"; // keyless, the same base the app uses
  const LEVELS = [0.12, 0.3, 0.55, 0.8]; // contour rings, as shares of the densest point
  const RAISED = 3, LABELS = 5;          // how many areas rise, how many get labels

  // Heat radius in screen pixels by zoom; the contour bandwidth uses the same numbers so rings sit on the glow.
  const RADIUS = [[2, 22], [5, 48], [7, 72], [10, 110], [13, 160]];
  const radiusAt = z => {
    if (z <= RADIUS[0][0]) return RADIUS[0][1];
    for (let i = 1; i < RADIUS.length; i++) {
      const [z1, r1] = RADIUS[i], [z0, r0] = RADIUS[i - 1];
      if (z <= z1) return r0 + (r1 - r0) * (z - z0) / (z1 - z0);
    }
    return RADIUS[RADIUS.length - 1][1];
  };

  async function batterySaver() {
    const q = new URLSearchParams(location.search);
    if (q.get("flat") === "1" || q.get("saver") === "1") return true;
    if (q.get("saver") === "0") return false;
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return true;
    if (navigator.connection && navigator.connection.saveData) return true;
    try { const b = await navigator.getBattery(); return !b.charging && b.level <= 0.2; } catch { return false; }
  }

  const fc = features => ({type: "FeatureCollection", features});
  const closed = ring => (ring.length && ring[0] + "" !== ring[ring.length - 1] + "") ? ring.concat([ring[0]]) : ring;
  const shrink = (ring, k) => {
    const n = ring.length, cx = ring.reduce((a, p) => a + p[0], 0) / n, cy = ring.reduce((a, p) => a + p[1], 0) / n;
    return ring.map(([x, y]) => [cx + (x - cx) * k, cy + (y - cy) * k]);
  };

  // Dim the base map into Hone's dark blue so the glow carries the picture.
  function darken(map) {
    for (const l of map.getStyle().layers) {
      try {
        if (l.type === "background") map.setPaintProperty(l.id, "background-color", BASE);
        else if (l.type === "fill" && /water|ocean/.test(l.id)) map.setPaintProperty(l.id, "fill-color", "#0A0F19");
        else if (l.type === "fill") map.setPaintProperty(l.id, "fill-opacity", 0.35);
        else if (l.type === "line") map.setPaintProperty(l.id, "line-opacity", /boundary|admin/.test(l.id) ? 0.45 : 0.22);
        else if (l.type === "symbol") {
          map.setPaintProperty(l.id, "text-color", "#8A96A8");
          map.setPaintProperty(l.id, "text-halo-color", BASE);
          map.setPaintProperty(l.id, "text-opacity", 0.75);
          map.setPaintProperty(l.id, "icon-opacity", 0.4);
        }
      } catch { /* a layer without that property */ }
    }
  }

  function contours(map, pts) {
    if (!pts.length || !window.d3 || !d3.contourDensity) return fc([]);
    const z = Math.max(0, Math.floor(map.getZoom())), world = 512 * 2 ** z;
    const xy = pts.map(p => { const m = maplibregl.MercatorCoordinate.fromLngLat([p.lng, p.lat]); return [m.x * world, m.y * world, p.w]; });
    const bw = radiusAt(z) / 2.2, pad = bw * 4;
    const minX = Math.min(...xy.map(p => p[0])) - pad, minY = Math.min(...xy.map(p => p[1])) - pad;
    const maxX = Math.max(...xy.map(p => p[0])) + pad, maxY = Math.max(...xy.map(p => p[1])) + pad;
    // ponytail: grid capped at 900 px a side, so rings coarsen when data spans the whole world; fine for a glow.
    const s = Math.min(1, 900 / Math.max(maxX - minX, maxY - minY, 1));
    const dens = th => d3.contourDensity().x(p => (p[0] - minX) * s).y(p => (p[1] - minY) * s).weight(p => p[2])
      .size([Math.ceil((maxX - minX) * s), Math.ceil((maxY - minY) * s)]).bandwidth(Math.max(1, bw * s)).cellSize(2).thresholds(th)(xy);
    const max = Math.max(0, ...dens(40).filter(c => c.coordinates.length).map(c => c.value));
    if (!max) return fc([]);
    const back = ([gx, gy]) => new maplibregl.MercatorCoordinate((gx / s + minX) / world, (gy / s + minY) / world).toLngLat().toArray();
    return fc(dens(LEVELS.map(f => f * max)).map((c, i) => ({
      type: "Feature", properties: {level: i},
      geometry: {type: "MultiLineString", coordinates: c.coordinates.flatMap(poly => poly.map(ring => ring.map(back)))},
    })));
  }

  function create(container, opts = {}) {
    const el = typeof container === "string" ? document.getElementById(container) : container;
    el.style.background = BASE;
    const map = new maplibregl.Map({
      container: el, style: STYLE, center: opts.center || [0, 20], zoom: opts.zoom ?? 2,
      pitch: 0, maxPitch: 60, attributionControl: {compact: true},
      pixelRatio: Math.min(devicePixelRatio || 1, 2), // mid-range phones: no 3x canvases
      fadeDuration: 150,
    });
    map.addControl(new maplibregl.NavigationControl({visualizePitch: true}), "top-right");

    let points = [], current = [], saver = false, lastZ = -1, markers = [], labelled = [], fitted = false;
    const tiltBtn = document.createElement("button");
    tiltBtn.type = "button"; tiltBtn.className = "hgm-tilt";
    const setTilt = (on, animate) => {
      tiltBtn.textContent = on ? "Lay flat" : "Tilt";
      tiltBtn.setAttribute("aria-pressed", String(on));
      map[animate ? "easeTo" : "jumpTo"]({pitch: on ? 45 : 0, ...(animate ? {duration: 600} : {})});
      if (map.getLayer("hgm-raised")) for (const id of ["hgm-raised", "hgm-rim"]) map.setLayoutProperty(id, "visibility", on && !saver ? "visible" : "none");
    };
    tiltBtn.onclick = () => {
      const on = map.getPitch() < 10;
      try { localStorage.setItem("hone-map-tilt", on ? "1" : "0"); } catch {}
      setTilt(on, !saver);
    };
    map.addControl({onAdd: () => { const d = document.createElement("div"); d.className = "maplibregl-ctrl maplibregl-ctrl-group"; d.appendChild(tiltBtn); return d; }, onRemove() {}}, "top-right");

    const ready = new Promise(resolve => map.on("load", async () => {
      darken(map);
      el.querySelectorAll(".maplibregl-compact-show").forEach(a => a.classList.remove("maplibregl-compact-show")); // attribution folded to its (i)
      map.addSource("hgm-pts", {type: "geojson", data: fc([])});
      map.addSource("hgm-areas", {type: "geojson", data: fc([])});
      map.addSource("hgm-top", {type: "geojson", data: fc([])});
      map.addSource("hgm-rim", {type: "geojson", data: fc([])});
      map.addSource("hgm-rings", {type: "geojson", data: fc([])});
      map.addSource("hgm-dots", {type: "geojson", data: fc([])});
      // 2. Glowing heat, brightest where activity is densest.
      map.addLayer({id: "hgm-heat", type: "heatmap", source: "hgm-pts", paint: {
        "heatmap-weight": ["get", "w"],
        "heatmap-intensity": ["interpolate", ["linear"], ["zoom"], 2, 1.4, 10, 2.2],
        "heatmap-radius": ["interpolate", ["linear"], ["zoom"], ...RADIUS.flat()],
        "heatmap-opacity": 0.9,
        "heatmap-color": ["interpolate", ["linear"], ["heatmap-density"],
          0, "rgba(14,20,32,0)", 0.12, "rgba(20,70,70,0.35)", 0.35, "rgba(32,140,118,0.6)",
          0.65, TEAL, 0.9, "#A8F5DA", 1, "#F2FFF9"],
      }});
      // 4. Glowing borders, each area in its own colour: a wide blurred line under a thin bright one.
      map.addLayer({id: "hgm-hit", type: "fill", source: "hgm-areas", paint: {"fill-color": ["get", "color"], "fill-opacity": 0.06}});
      map.addLayer({id: "hgm-border-glow", type: "line", source: "hgm-areas", paint: {
        "line-color": ["get", "color"], "line-width": 7, "line-blur": 6, "line-opacity": 0.55}});
      map.addLayer({id: "hgm-border", type: "line", source: "hgm-areas", paint: {
        "line-color": ["get", "color"], "line-width": 1.1, "line-opacity": 0.95}});
      // 3. Contour rings on top of the glow, like a topographic map.
      map.addLayer({id: "hgm-ring-glow", type: "line", source: "hgm-rings", paint: {
        "line-color": TEAL, "line-width": 4, "line-blur": 3, "line-opacity": ["+", 0.15, ["*", 0.1, ["get", "level"]]]}});
      map.addLayer({id: "hgm-ring", type: "line", source: "hgm-rings", paint: {
        "line-color": ["interpolate", ["linear"], ["get", "level"], 0, "#2A9C80", 3, "#D8FFF0"],
        "line-width": 0.9, "line-opacity": 0.9}});
      // Single places (devices) without an area: a glowing dot in their own colour.
      map.addLayer({id: "hgm-dot-glow", type: "circle", source: "hgm-dots", paint: {
        "circle-color": ["get", "color"], "circle-radius": 14, "circle-blur": 1, "circle-opacity": 0.6}});
      map.addLayer({id: "hgm-dot", type: "circle", source: "hgm-dots", paint: {
        "circle-color": ["get", "color"], "circle-radius": 4.5, "circle-stroke-color": "#EFFFF8", "circle-stroke-width": 1,
        "circle-pitch-alignment": "viewport"}});
      // 6. Raised shapes with a lit top rim (a thin bright band extruded at the very top of the edge).
      map.addLayer({id: "hgm-raised", type: "fill-extrusion", source: "hgm-top", paint: {
        "fill-extrusion-color": ["get", "color"], "fill-extrusion-opacity": 0.55,
        "fill-extrusion-height": ["get", "h"], "fill-extrusion-vertical-gradient": true}});
      map.addLayer({id: "hgm-rim", type: "fill-extrusion", source: "hgm-rim", paint: {
        "fill-extrusion-color": "#E9FFF7", "fill-extrusion-opacity": 0.9,
        "fill-extrusion-base": ["*", ["get", "h"], 0.965], "fill-extrusion-height": ["get", "h"]}});

      // An item's popup is HTML, or a function returning HTML (or a promise of it) for details fetched on click.
      for (const id of ["hgm-hit", "hgm-dot"]) {
        map.on("click", id, async e => {
          const it = e.features[0] && current[e.features[0].properties.idx];
          if (!it || !it.popup) return;
          const pop = new maplibregl.Popup({className: "hgm-popup", maxWidth: "260px"}).setLngLat(e.lngLat)
            .setHTML(typeof it.popup === "function" ? "…" : it.popup).addTo(map);
          if (typeof it.popup === "function") pop.setHTML(await it.popup());
        });
        map.on("mouseenter", id, () => map.getCanvas().style.cursor = "pointer");
        map.on("mouseleave", id, () => map.getCanvas().style.cursor = "");
      }
      map.on("zoomend", () => { if (Math.floor(map.getZoom()) !== lastZ) redrawRings(); });
      map.on("moveend", placeLabels);

      saver = await batterySaver();
      let pref = null; try { pref = localStorage.getItem("hone-map-tilt"); } catch {}
      setTilt(saver ? false : pref !== "0", false);
      resolve(map);
    }));

    function redrawRings() {
      lastZ = Math.floor(map.getZoom());
      map.getSource("hgm-rings").setData(contours(map, points));
    }

    function setData(items) {
      return ready.then(() => {
        current = items;
        const max = Math.max(1, ...items.map(i => i.value || 0));
        points = items.filter(i => i.value > 0).map(i => ({lng: i.lng, lat: i.lat, w: Math.sqrt(i.value / max)}));
        map.getSource("hgm-pts").setData(fc(points.map(p => ({type: "Feature", properties: {w: p.w}, geometry: {type: "Point", coordinates: [p.lng, p.lat]}}))));
        const withRing = items.filter(i => i.ring && i.ring.length > 2);
        map.getSource("hgm-areas").setData(fc(withRing.map(i => ({type: "Feature",
          properties: {color: i.color || TEAL, idx: items.indexOf(i)},
          geometry: {type: "Polygon", coordinates: [closed(i.ring)]}}))));
        map.getSource("hgm-dots").setData(fc(items.filter(i => !i.ring).map(i => ({type: "Feature",
          properties: {color: i.color || TEAL, idx: items.indexOf(i)}, geometry: {type: "Point", coordinates: [i.lng, i.lat]}}))));
        const top = withRing.slice().sort((a, b) => b.value - a.value).slice(0, RAISED);
        // Height in proportion to the area's own width, so it rises "slightly" at every zoom and cell size.
        const h = i => {
          const xs = i.ring.map(p => p[0]), ys = i.ring.map(p => p[1]);
          const w = Math.max((Math.max(...xs) - Math.min(...xs)) * 111320 * Math.cos(i.lat * Math.PI / 180), (Math.max(...ys) - Math.min(...ys)) * 110540);
          return w * (0.25 + 0.75 * Math.sqrt(i.value / max));
        };
        map.getSource("hgm-top").setData(fc(top.map(i => ({type: "Feature", properties: {color: i.color || TEAL, h: h(i)},
          geometry: {type: "Polygon", coordinates: [closed(i.ring)]}}))));
        map.getSource("hgm-rim").setData(fc(top.map(i => ({type: "Feature", properties: {h: h(i)},
          geometry: {type: "Polygon", coordinates: [closed(i.ring), closed(shrink(i.ring, 0.93)).reverse()]}}))));
        redrawRings();
        labelled = items.filter(i => i.label).sort((a, b) => b.value - a.value);
        placeLabels();
        if (!fitted && points.length) {
          fitted = true;
          const b = new maplibregl.LngLatBounds();
          points.forEach(p => b.extend([p.lng, p.lat]));
          map.fitBounds(b, {padding: 60, maxZoom: opts.maxFitZoom || 9, pitch: map.getPitch(), duration: 0});
        }
      });
    }

    // 5. Floating labels: DOM markers stay upright, face the viewer and keep full size when tilted.
    // Biggest first; a label that would sit on top of one already placed is skipped.
    function placeLabels() {
      markers.forEach(m => m.remove()); markers = [];
      const taken = [];
      for (const i of labelled) {
        if (markers.length >= LABELS) break;
        const pt = map.project([i.lng, i.lat]), w = 7.2 * i.label.length + 20; // label width, roughly, at 12px
        if (taken.some(t => Math.abs(t.x - pt.x) < (t.w + w) / 2 + 6 && Math.abs(t.y - pt.y) < 32)) continue;
        taken.push({x: pt.x, y: pt.y, w});
        const d = document.createElement("div"); d.className = "hgm-label"; d.textContent = i.label;
        d.style.setProperty("--c", i.color || TEAL);
        markers.push(new maplibregl.Marker({element: d, anchor: "bottom", offset: [0, -10], pitchAlignment: "viewport", rotationAlignment: "viewport"})
          .setLngLat([i.lng, i.lat]).addTo(map));
      }
    }

    return (window.HoneGlowMap.last = {map, ready, setData, TEAL});
  }

  // Shared look for the controls, labels and popups.
  const css = document.createElement("style");
  css.textContent = `
    .hgm-tilt{width:auto!important;padding:0 10px!important;font:600 12px/29px system-ui,sans-serif;color:#0E1420}
    .hgm-label{pointer-events:none;white-space:nowrap;font:600 12px/1 system-ui,-apple-system,"Segoe UI",sans-serif;
      color:#EFFFF8;padding:5px 8px;border-radius:999px;background:rgba(14,20,32,.78);
      border:1px solid var(--c);box-shadow:0 0 10px var(--c),inset 0 0 6px rgba(54,211,160,.25);text-shadow:0 0 6px var(--c)}
    .hgm-popup .maplibregl-popup-content{background:#141C2B;color:#E6EEF5;border:1px solid #36D3A055;border-radius:10px;
      box-shadow:0 0 18px #36D3A033;font:13px/1.45 system-ui,sans-serif}
    .hgm-popup .maplibregl-popup-tip{border-top-color:#141C2B!important;border-bottom-color:#141C2B!important}
    .hgm-popup .maplibregl-popup-close-button{color:#9AA6B6}`;
  document.head.appendChild(css);

  window.HoneGlowMap = {create, batterySaver};
})();
