/* honescan — devices: every sensor on the chain and every batch it committed.
 *
 * Loaded after explorer.js; replaces its sensor list and sensor page.
 *
 * On chain, a device commits one batch per interval: the batch's SHA-256, how
 * many readings it held and one summary value. A quiet interval (no GPS fix, a
 * quiet band, no new mesh packets) is committed too, so the timeline shows every
 * interval and a gap means the device was offline. The batch body itself is kept
 * off-chain; when the node serves it (/api/sensor-batch/:hash) the page checks
 * its SHA-256 against the chain and draws what the device saw.
 *
 * Node endpoints: GET /api/sensors, GET /api/sensor/:id,
 *                 GET /api/sensor-commits?id=&limit=, GET /api/sensor-batch/:hash
 */
"use strict";

(() => {
  const RANGES = { "6h": 6 * 3600e3, "24h": 24 * 3600e3, "7d": 7 * 86400e3 };
  const TYPE_LABEL = { gps: "GPS", sdr: "Radio (SDR)", mesh: "Mesh", lora: "LoRa", other: "Sensor" };
  const state = { sensors: [], filter: { type: "", q: "" }, range: "24h", detailId: null, timer: null };

  // ── Helpers ────────────────────────────────────────────────────────────────

  function kindOf(s) {
    const t = String(s.sensor_type || s.type || "").toLowerCase();
    const id = String(s.sensor_id || s.id || "").toLowerCase();
    if (t === "gps" || t === "gnss" || /-(gps|gnss|hyfix)$/.test(id)) return "gps";
    if (t === "sdr" || /-sdr\d*$/.test(id)) return "sdr";
    if (t === "lora" || /-lora$/.test(id)) return "lora";
    if (/mesh/.test(t) || /\/mesh-/.test(id)) return "mesh";
    return "other";
  }

  function nameOf(id) {
    const i = id.indexOf("/");
    return i < 0 ? { owner: "", name: id } : { owner: id.slice(0, i), name: id.slice(i + 1) };
  }

  function sensorHref(id) { return `#sensor/${encodeURIComponent(id)}`; }

  function commitTime(c, meta) {
    return Date.now() - (meta.now_epoch - c.epoch) * (meta.epoch_ms || 30000);
  }

  // A batch holding one reading and no summary value is (almost always) a quiet
  // interval: the recorder commits {"quiet": true} when nothing came in.
  function isQuiet(c) {
    return (c.epoch_reading_count == null || c.epoch_reading_count <= 1) && c.value == null;
  }

  function fmtValue(kind, v) {
    if (v == null) return "—";
    if (kind === "gps") return `${fmt(v, 1)} (fix mode / sats used)`;
    if (kind === "sdr") return `${fmt(v, 1)} dBFS noise floor`;
    if (kind === "lora") return `${fmt(v, 0)} dBm RSSI`;
    return fmt(v, 3);
  }

  function fmtSpan(ms) {
    const m = Math.round(ms / 60000);
    if (m < 60) return `${m} min`;
    const h = Math.round(m / 6) / 10;
    return h < 48 ? `${h} h` : `${Math.round(h / 24)} d`;
  }

  // Readings posted more than 5 minutes after they were taken are marked, so a backlog never looks live.
  const DELAY_MS = 5 * 60 * 1000;
  function hhmm(ms) { return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }); }
  function takenLabel(observed, posted) {
    if (!observed) return "—";
    return posted && posted - observed > DELAY_MS
      ? `${escHtml(fmtDate(observed))} <span class="dev-bad">delayed (heard ${hhmm(observed)})</span>`
      : escHtml(fmtDate(observed));
  }

  function fmtOffset(ms) {
    const a = Math.abs(ms), sign = ms < 0 ? "−" : "+";
    return a < 1000 ? `${sign}${a} ms` : a < 120000 ? `${sign}${fmt(a / 1000, 1)} s` : `${sign}${fmtSpan(a)}`;
  }
  // How far the device's own clock is from the relaying phone's (time zone split off for Flipper local RTCs).
  function clockLabel(h) {
    const c = h.clock;
    if (!c) return h.device_time != null && h.received_at ? `${fmtOffset(h.device_time - h.received_at)} (one reading)` : null;
    return `${fmtOffset(c.error_ms ?? c.offset_ms)}${c.tz_min != null ? ` (local time, UTC${c.tz_min < 0 ? "−" : "+"}${Math.abs(c.tz_min / 60)})` : ""}` +
      `${c.drift_ms_day != null ? `, drifts ${fmtOffset(c.drift_ms_day)}/day` : ""} · ${fmtInt(c.samples)} samples`;
  }

  // Where the last relaying device heard it. The exact spot is public only once its key is
  // revealed (24 h after it was taken, never inside the owner's home zone); until then the
  // coarse cell is all anyone can read.
  function heardCard(h) {
    if (!h) return "";
    const dev = h.device || {};
    let place;
    if (h.fix) place = `${fmt(h.fix.lat, 5)}, ${fmt(h.fix.lon, 5)} (revealed)`;
    else if (h.no_fix) place = `no GPS fix${h.last_fix_age_s != null ? ` (last fix ${fmtSpan(h.last_fix_age_s * 1000)} earlier)` : ""}`;
    else if (h.fix_enc && h.reveal_after == null) place = "home zone: exact spot never shown";
    else if (h.fix_enc) place = `exact spot shown after ${escHtml(fmtDate(h.reveal_after))}`;
    else place = "area only";
    return `
      <div class="card">
        <div class="card-title">Last heard</div>
        ${kv([
          ["Taken", takenLabel(h.observed_at, h.posted_at)],
          ["Posted", h.posted_at ? escHtml(fmtDate(h.posted_at)) : null],
          ["Through", dev.id ? `${escHtml(dev.model || "")} <span class="mono">${escHtml(dev.id)}</span> over ${escHtml(dev.transport || "")}` : null],
          ["Relayed by", h.gw ? escHtml(h.gw) : null],
          ["Area", h.cell ? `<span class="mono">${escHtml(h.cell)}</span>` : null],
          ["Exact spot", place],
          ["Device clock", clockLabel(h)],
          ["Phone clock", h.phone_time ? `${escHtml(h.phone_time.src || "")}${h.phone_time.gnss_offset_ms != null
            ? `, ${fmtOffset(h.phone_time.gnss_offset_ms)} vs GPS` : ""}` : null],
        ])}
      </div>`;
  }

  async function sha256Hex(buf) {
    if (!(window.crypto && crypto.subtle)) return null;
    const d = await crypto.subtle.digest("SHA-256", buf);
    return [...new Uint8Array(d)].map(b => b.toString(16).padStart(2, "0")).join("");
  }

  // Median gap between commits = the device's interval.
  function intervalOf(commits, meta) {
    const ts = commits.map(c => commitTime(c, meta)).sort((a, b) => a - b);
    const gaps = [];
    for (let i = 1; i < ts.length; i++) if (ts[i] > ts[i - 1]) gaps.push(ts[i] - ts[i - 1]);
    if (!gaps.length) return null;
    gaps.sort((a, b) => a - b);
    return gaps[Math.floor(gaps.length / 2)];
  }

  function liveness(commits, meta) {
    if (!commits.length) return { cls: "dev-off", text: "No batches yet" };
    const last = commitTime(commits[0], meta);
    const every = intervalOf(commits, meta) || 10 * 60e3;
    const age = Date.now() - last;
    if (age <= every * 2.5) return { cls: "dev-live", text: `Live · every ${fmtSpan(every)}` };
    return { cls: "dev-off", text: `Silent for ${fmtSpan(age)}` };
  }

  // ── Sensor list ────────────────────────────────────────────────────────────

  async function loadSensors() {
    loading("sensors-table");
    setHTML("sensor-filters", "");
    try {
      const d = await apiFetch("/api/sensors");
      state.sensors = (d.sensors || []).filter(s => s && (s.sensor_id || s.id));
      state.sensors.sort((a, b) => String(a.sensor_id || a.id).localeCompare(String(b.sensor_id || b.id)));
      buildFilters();
      renderList();
    } catch (err) {
      errMsg("sensors-table", err.message);
    }
  }

  function buildFilters() {
    const counts = {};
    state.sensors.forEach(s => { const k = kindOf(s); counts[k] = (counts[k] || 0) + 1; });
    const chips = ["", ...Object.keys(TYPE_LABEL).filter(k => counts[k])].map(k => {
      const n = k ? counts[k] : state.sensors.length;
      const on = state.filter.type === k ? " on" : "";
      return `<button class="dev-chip${on}" data-type="${k}">${k ? TYPE_LABEL[k] : "All"} <span>${n}</span></button>`;
    }).join("");
    setHTML("sensor-filters", `
      <div class="dev-filters">
        <div class="dev-chips">${chips}</div>
        <input id="dev-search" type="search" placeholder="Search device or owner" value="${escHtml(state.filter.q)}">
      </div>`);
    document.querySelectorAll(".dev-chip").forEach(b => b.addEventListener("click", () => {
      state.filter.type = b.dataset.type; buildFilters(); renderList();
    }));
    el("dev-search").addEventListener("input", e => { state.filter.q = e.target.value; renderList(); });
  }

  function renderList() {
    const q = state.filter.q.toLowerCase();
    const list = state.sensors.filter(s => {
      if (state.filter.type && kindOf(s) !== state.filter.type) return false;
      return !q || `${s.sensor_id || s.id} ${s.owner || ""}`.toLowerCase().includes(q);
    });
    if (!state.sensors.length) {
      empty("sensors-table", "No devices are registered on this chain yet.");
      return;
    }
    if (!list.length) { empty("sensors-table", "No devices match."); return; }
    setHTML("sensors-table", `<div class="dev-grid">${list.map(card).join("")}</div>`);
    list.forEach(s => fillCard(s.sensor_id || s.id));
  }

  function card(s) {
    const id = s.sensor_id || s.id;
    const k = kindOf(s);
    const { owner, name } = nameOf(id);
    const key = encodeURIComponent(id);
    return `
      <a class="dev-card" href="${sensorHref(id)}">
        <div class="dev-card-top">
          <span class="dev-kind dev-k-${k}">${TYPE_LABEL[k]}</span>
          <span class="dev-state" id="dev-state-${key}"></span>
        </div>
        <div class="dev-name mono">${escHtml(name)}</div>
        <div class="dev-owner">${escHtml(owner || s.owner || "")}</div>
        <div class="dev-spark" id="dev-spark-${key}"><span class="spinner"></span></div>
        <div class="dev-foot" id="dev-foot-${key}"></div>
      </a>`;
  }

  async function fillCard(id) {
    const key = encodeURIComponent(id);
    try {
      const d = await apiFetch(`/api/sensor-commits?id=${key}&limit=500`);
      const commits = d.commits || [];
      const live = liveness(commits, d);
      const stEl = el(`dev-state-${key}`);
      if (stEl) { stEl.className = `dev-state ${live.cls}`; stEl.textContent = live.text; }
      setHTML(`dev-spark-${key}`, timelineSvg(commits, d, RANGES["24h"], 120));
      const last = commits[0];
      setHTML(`dev-foot-${key}`, last
        ? `${fmtInt(d.total)} batches · last ${fmtAge(commitTime(last, d))}`
        : "No batches committed yet");
    } catch (_) {
      setHTML(`dev-spark-${key}`, "");
      setHTML(`dev-foot-${key}`, "Timeline needs a newer node");
    }
  }

  // ── Timeline ───────────────────────────────────────────────────────────────

  // One tick per committed batch across the range. Tall coloured tick: the batch
  // held readings; short grey tick: a quiet interval. Empty space: nothing came in.
  function timelineSvg(commits, meta, span, h) {
    const W = 1000, H = h, now = Date.now(), from = now - span;
    const inRange = commits.filter(c => commitTime(c, meta) >= from);
    const maxN = Math.max(1, ...inRange.map(c => c.epoch_reading_count || 1));
    const every = intervalOf(inRange, meta) || span / 300;
    const tw = Math.max(1, Math.min(12, (every / span) * W * 0.6));
    const ticks = inRange.map(c => {
      const x = ((commitTime(c, meta) - from) / span) * W;
      const quiet = isQuiet(c);
      const n = c.epoch_reading_count || 1;
      const th = quiet ? H * 0.22 : H * (0.35 + 0.65 * Math.log(1 + n) / Math.log(1 + maxN));
      return `<rect x="${x.toFixed(1)}" y="${(H - th).toFixed(1)}" width="${tw.toFixed(2)}" height="${th.toFixed(1)}" class="${quiet ? "tk-quiet" : "tk-data"}"><title>${escHtml(fmtDate(commitTime(c, meta)))} · ${quiet ? "quiet interval" : fmtInt(n) + " readings"}</title></rect>`;
    }).join("");
    return `<svg class="dev-tl" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" role="img"
      aria-label="${inRange.length} batches in the last ${fmtSpan(span)}">
      <line x1="0" y1="${H - 0.5}" x2="${W}" y2="${H - 0.5}" class="tk-axis"/>${ticks}</svg>`;
  }

  // ── Device page ────────────────────────────────────────────────────────────

  async function loadSensorDetail(id) {
    clearInterval(state.timer);
    state.detailId = id;
    document.querySelectorAll('#app-nav a.nav-link[data-view="sensors"]').forEach(x => x.classList.add("active"));
    loading("sensor-detail-content");
    let reg = null, d = null;
    try { reg = await apiFetch(`/api/sensor/${encodeURIComponent(id)}`); } catch (_) {}
    try { d = await apiFetch(`/api/sensor-commits?id=${encodeURIComponent(id)}&limit=5000`); } catch (_) {}
    if (state.detailId !== id) return;
    renderDetail(id, reg, d);
    state.timer = setInterval(async () => {
      if (state.detailId !== id || !el("view-sensor-detail").classList.contains("active")) {
        clearInterval(state.timer); return;
      }
      try {
        const nd = await apiFetch(`/api/sensor-commits?id=${encodeURIComponent(id)}&limit=5000`);
        if ((nd.commits || [])[0]?.batch_hash !== (d && d.commits || [])[0]?.batch_hash) {
          d = nd; renderDetail(id, reg, d);
        }
      } catch (_) {}
    }, 30000);
  }

  function renderDetail(id, reg, d) {
    const s = reg || { sensor_id: id };
    const k = kindOf(s);
    const { owner, name } = nameOf(id);
    const commits = (d && d.commits) || [];
    state.meta = d;
    const live = d ? liveness(commits, d) : { cls: "dev-off", text: "Timeline needs a newer node" };
    const span = RANGES[state.range];
    const inRange = d ? commits.filter(c => commitTime(c, d) >= Date.now() - span) : [];
    const quiet = inRange.filter(isQuiet).length;
    const last = commits[0];
    const regNote = reg ? "" : `
      <div class="dev-note">This device is not registered on chain yet. Its recorder holds the
      readings and submits them once the owner's enrollment lands.</div>`;

    setHTML("sensor-detail-content", `
      <button class="back-btn" onclick="navigate('#sensors')">← Devices</button>
      <div class="page-header dev-head">
        <span class="dev-kind dev-k-${k}">${TYPE_LABEL[k]}</span>
        <h2 class="mono">${escHtml(name)}</h2>
        <span class="dev-state ${live.cls}">${escHtml(live.text)}</span>
      </div>
      ${regNote}
      <div class="stat-grid dev-stats">
        <div class="stat-card"><div class="stat-label">Last batch</div>
          <div class="stat-value">${last ? fmtAge(commitTime(last, d)) : "—"}</div></div>
        <div class="stat-card"><div class="stat-label">Batches on chain</div>
          <div class="stat-value">${d ? fmtInt(d.total) : "—"}</div></div>
        <div class="stat-card"><div class="stat-label">Quiet intervals (${state.range})</div>
          <div class="stat-value">${d ? `${fmtInt(quiet)} of ${fmtInt(inRange.length)}` : "—"}</div></div>
        <div class="stat-card"><div class="stat-label">Owner</div>
          <div class="stat-value dev-small"><a class="link" onclick="navigate('#account/${escHtml(owner || s.owner || "")}')">${escHtml(owner || s.owner || "—")}</a></div></div>
      </div>
      ${heardCard(reg && reg.last_heard)}

      <div class="card">
        <div class="dev-card-title">
          <span class="card-title" style="margin:0">Every interval</span>
          <span class="dev-ranges">${Object.keys(RANGES).map(r =>
            `<button class="dev-chip${r === state.range ? " on" : ""}" data-range="${r}">${r}</button>`).join("")}</span>
        </div>
        ${d ? timelineSvg(commits, d, span, 90) : `<div class="empty-msg">This node does not serve the device timeline yet.</div>`}
        <div class="dev-legend"><span><i class="tk-data"></i>readings</span><span><i class="tk-quiet"></i>quiet interval (still recorded)</span><span><i class="tk-gap"></i>gap: device offline</span></div>
      </div>

      <div class="card" id="dev-batch-card">
        <div class="card-title">What it saw</div>
        <div id="dev-batch">${last ? `<span class="spinner"></span>` : `<div class="empty-msg">No batches yet.</div>`}</div>
      </div>

      ${commits.length ? `
      <div class="card">
        <div class="card-title">Batches</div>
        <div class="tbl-wrap"><table>
          <thead><tr><th>When</th><th>Epoch</th><th>Readings</th><th>Summary value</th><th>Batch hash</th></tr></thead>
          <tbody id="dev-rows">${commits.slice(0, 20).map(c => batchRow(c, d, k)).join("")}
          </tbody></table></div>
        ${commits.length > 20 ? `<button class="dev-chip dev-more" id="dev-more">Show more</button>` : ""}
      </div>` : ""}

      <div class="card">
        <div class="card-title">Registration</div>
        <div class="detail-grid">
          <span class="dk">Device ID</span><span class="dv mono">${escHtml(id)}</span>
          <span class="dk">Type</span><span class="dv">${escHtml(s.sensor_type || "—")}</span>
          <span class="dk">Registered</span><span class="dv">${s.registered_epoch != null ? `epoch <a class="link" onclick="navigate('#block/${s.registered_epoch}')">${fmtInt(s.registered_epoch)}</a>` : "—"}</span>
          <span class="dk">Device key</span><span class="dv mono">${escHtml(truncHash(s.device_pubkey || "", 10))}</span>
        </div>
      </div>
    `);

    let shown = 20;
    const more = el("dev-more");
    if (more) more.addEventListener("click", () => {
      shown += 50;
      el("dev-rows").innerHTML = commits.slice(0, shown).map(c => batchRow(c, d, k)).join("");
      bindBatchLinks();
      if (shown >= commits.length) more.remove();
    });
    document.querySelectorAll("[data-range]").forEach(b => b.addEventListener("click", () => {
      state.range = b.dataset.range; renderDetail(id, reg, d);
    }));
    function bindBatchLinks() {
      document.querySelectorAll("[data-batch]").forEach(a => { a.onclick = () => {
        showBatch(k, a.dataset.batch, commits.find(c => c.batch_hash === a.dataset.batch));
        el("dev-batch-card").scrollIntoView({ behavior: "smooth", block: "start" });
      }; });
    }
    bindBatchLinks();
    if (last) showBatch(k, last.batch_hash, last);
  }

  function batchRow(c, d, k) {
    return `
            <tr class="${isQuiet(c) ? "dev-row-quiet" : ""}">
              <td style="font-size:12px;color:var(--text-dim)">${fmtDate(commitTime(c, d))}</td>
              <td><a class="link" onclick="navigate('#block/${c.epoch}')">${fmtInt(c.epoch)}</a></td>
              <td>${isQuiet(c) ? "quiet" : fmtInt(c.epoch_reading_count)}</td>
              <td class="mono">${escHtml(fmtValue(k, c.value))}</td>
              <td><a class="link mono" data-batch="${escHtml(c.batch_hash)}">${escHtml(truncHash(c.batch_hash, 8))}</a></td>
            </tr>`;
  }

  // ── Batch body ─────────────────────────────────────────────────────────────

  async function fetchBatch(hash) {
    const r = await fetch(`/api/sensor-batch/${hash}`);
    if (!r.ok) return null;
    const buf = await r.arrayBuffer();
    const got = await sha256Hex(buf);
    const body = JSON.parse(new TextDecoder().decode(buf));
    return { body, verified: got === null ? null : got === hash };
  }

  async function showBatch(kind, hash, commit) {
    setHTML("dev-batch", `<span class="spinner"></span>`);
    let b = null;
    try { b = await fetchBatch(hash); } catch (_) {}
    if (!b) {
      setHTML("dev-batch", `
        <div class="dev-note">The chain holds this batch's fingerprint
        <span class="mono">${escHtml(truncHash(hash, 10))}</span>${commit && !isQuiet(commit)
          ? ` (${fmtInt(commit.epoch_reading_count)} readings)` : ""}; the readings themselves are kept by
        the device's recorder and are not published on this node yet.</div>`);
      return;
    }
    const readings = b.body.readings || [];
    const check = b.verified === true
      ? `<span class="dev-ok">✓ matches the hash on chain</span>`
      : b.verified === false ? `<span class="dev-bad">✗ does not match the chain</span>` : "";
    let view;
    try {
      view = kind === "gps" ? gpsView(readings)
        : kind === "sdr" ? sdrView(readings)
        : kind === "mesh" ? meshView(readings)
        : kind === "lora" ? loraView(readings)
        : "";
    } catch (_) { view = ""; }
    const quietOnly = readings.length && readings.every(r => r.quiet);
    const obs = readings.map(r => r.observed_at).filter(Boolean);
    const posted = commit && state.meta ? commitTime(commit, state.meta) : null;
    const lo = Math.min(...obs), hi = Math.max(...obs);
    const taken = obs.length ? `<div class="dev-note">Taken ${lo === hi ? takenLabel(hi, posted)
      : `${escHtml(fmtDate(lo))} to ${takenLabel(hi, posted)}`}</div>` : "";
    setHTML("dev-batch", `
      <div class="dev-batch-head"><span>${fmtInt(readings.length)} reading${readings.length === 1 ? "" : "s"} in batch
        <span class="mono">${escHtml(truncHash(hash, 8))}</span></span>${check}</div>
      ${taken}
      ${quietOnly ? `<div class="dev-note">Quiet interval: the device was up and saw nothing new. Recorded anyway.</div>` : view}
      <details class="dev-raw"><summary>Raw batch</summary>
        <pre>${escHtml(JSON.stringify(b.body, null, 2).slice(0, 200000))}</pre></details>`);
  }

  function kv(rows) {
    return `<div class="detail-grid">${rows.filter(r => r[1] != null && r[1] !== "")
      .map(([k, v]) => `<span class="dk">${escHtml(k)}</span><span class="dv">${v}</span>`).join("")}</div>`;
  }

  // GPS: last position with its fix, satellites, and a link to the map.
  function gpsView(rs) {
    const tpv = rs.filter(r => r.k === "tpv");
    const sky = rs.filter(r => r.k === "sky");
    const fix = [...tpv].reverse().find(r => r.mode >= 2 && r.lat != null);
    const lastT = tpv[tpv.length - 1];
    const lastS = sky[sky.length - 1];
    const modes = { 0: "unknown", 1: "no fix", 2: "2D fix", 3: "3D fix" };
    const fixes = tpv.filter(r => r.mode >= 2).length;
    const pos = fix
      ? `${fix.lat.toFixed(6)}, ${fix.lon.toFixed(6)} · <a class="link" target="_blank" rel="noopener" href="https://www.openstreetmap.org/?mlat=${fix.lat}&mlon=${fix.lon}#map=16/${fix.lat}/${fix.lon}">map</a>`
      : "no fix in this batch";
    return kv([
      ["Fix", escHtml(modes[lastT ? lastT.mode : 0] || String(lastT && lastT.mode))],
      ["Position", pos],
      ["Altitude", fix && fix.altMSL != null ? `${fmt(fix.altMSL, 1)} m` : fix && fix.alt != null ? `${fmt(fix.alt, 1)} m` : null],
      ["Fixes", `${fmtInt(fixes)} of ${fmtInt(tpv.length)} position reports`],
      ["Satellites", lastS ? `${fmtInt(lastS.used)} used of ${fmtInt(lastS.seen)} seen` : null],
    ]) + (lastS && (lastS.satellites || []).length ? satBars(lastS.satellites) : "");
  }

  function satBars(sats) {
    const W = 1000, H = 80, bw = W / Math.max(sats.length, 1);
    const bars = sats.map((s, i) => {
      const ss = Math.max(0, Math.min(50, s.ss || 0)), h = (ss / 50) * (H - 14);
      return `<rect x="${(i * bw + 2).toFixed(1)}" y="${(H - 12 - h).toFixed(1)}" width="${(bw - 4).toFixed(1)}" height="${h.toFixed(1)}" class="${s.used ? "tk-data" : "tk-quiet"}"><title>PRN ${s.PRN} · ${ss} dB-Hz${s.used ? " · used" : ""}</title></rect>`;
    }).join("");
    return `<div class="dev-sub">Signal per satellite (filled = used in the fix)</div>
      <svg class="dev-tl" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none">${bars}</svg>`;
  }

  // SDR: the scan's noise floor and peaks across 24 MHz to 1.7 GHz, plus decodes.
  function sdrView(rs) {
    const scans = rs.filter(r => r.k === "scan" && Array.isArray(r.floor_db));
    const decodes = rs.filter(r => r.k === "decode");
    const down = rs.filter(r => r.k === "down");
    let out = "";
    const sc = scans[scans.length - 1];
    if (sc) {
      const n = sc.floor_db.length;
      const f0 = sc.start_hz - sc.step_hz / 2, f1 = sc.start_hz + (n - 0.5) * sc.step_hz;
      const all = sc.floor_db.concat(sc.peak_db || []);
      const lo = Math.floor(Math.min(...all) / 5) * 5, hi = Math.ceil(Math.max(...all) / 5) * 5;
      const W = 1000, H = 180;
      const y = v => H - 16 - ((v - lo) / Math.max(hi - lo, 1)) * (H - 26);
      const x = i => ((i + 0.5) / n) * W;
      const line = arr => arr.map((v, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(v).toFixed(1)}`).join("");
      const hits = (sc.hits || []).map(([hz, db]) => {
        const xi = ((hz - f0) / (f1 - f0)) * W;
        return `<line x1="${xi.toFixed(1)}" x2="${xi.toFixed(1)}" y1="${y(db).toFixed(1)}" y2="${H - 14}" class="sdr-hit"><title>${fmt(hz / 1e6, 3)} MHz · ${fmt(db, 1)} dBFS</title></line>`;
      }).join("");
      const marks = [100, 400, 800, 1200, 1600].filter(m => m * 1e6 > f0 && m * 1e6 < f0 + 0.92 * (f1 - f0))
        .map(m => [m, ((m * 1e6 - f0) / (f1 - f0)) * W]);
      const ticks = marks.map(([, xi]) => `<line x1="${xi}" y1="0" x2="${xi}" y2="${H - 14}" class="tk-axis"/>`).join("");
      const labels = marks.map(([m, xi]) => `<span style="left:${(xi / W * 100).toFixed(2)}%">${m} MHz</span>`).join("");
      out += `<div class="dev-sub">Power scan ${fmt(f0 / 1e6, 0)}–${fmt(f1 / 1e6, 0)} MHz · ${fmtInt(n)} steps · ${fmtInt((sc.hits || []).length)} signals above the floor</div>
        <svg class="dev-tl dev-spec" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none">
          ${ticks}<path d="${line(sc.peak_db || [])}" class="sdr-peak"/><path d="${line(sc.floor_db)}" class="sdr-floor"/>${hits}</svg>
        <div class="sdr-axis">${labels}</div>
        <div class="dev-legend"><span><i class="sdr-peak-k"></i>peak</span><span><i class="sdr-floor-k"></i>noise floor</span><span><i class="sdr-hit-k"></i>signal</span></div>`;
    }
    if (decodes.length) {
      out += `<div class="dev-sub">Decoded transmissions (${fmtInt(decodes.length)})</div>
        <div class="tbl-wrap"><table><thead><tr><th>Time</th><th>Device</th><th>Freq</th><th>Level</th></tr></thead><tbody>
        ${decodes.slice(-50).reverse().map(r => { const m = r.msg || {}; return `<tr>
          <td style="font-size:12px;color:var(--text-dim)">${r.t ? fmtDate(r.t * 1000) : "—"}</td>
          <td>${escHtml(m.model || "—")}${m.id != null ? ` <span class="mono">#${escHtml(m.id)}</span>` : ""}</td>
          <td>${m.freq != null ? `${fmt(m.freq, 3)} MHz` : "—"}</td>
          <td>${m.rssi != null ? `${fmt(m.rssi, 1)} dB` : "—"}</td></tr>`; }).join("")}
        </tbody></table></div>`;
    }
    if (!sc && !decodes.length) {
      out += `<div class="dev-note">${down.length ? `The radio was unreachable: ${escHtml(down[0].error || "")}` : "No scan finished in this interval."}</div>`;
    }
    return out;
  }

  // Mesh: every packet the board heard and the nodes it knows.
  function meshView(rs) {
    const pk = rs.filter(r => r.packet).map(r => ({ t: r.t, ...r.packet }));
    const nodesR = [...rs].reverse().find(r => Array.isArray(r.nodes));
    const ports = {};
    pk.forEach(p => { const k = (p.decoded && p.decoded.portnum) || "ENCRYPTED"; ports[k] = (ports[k] || 0) + 1; });
    let out = kv([
      ["Packets heard", fmtInt(pk.length)],
      ["By type", Object.entries(ports).sort((a, b) => b[1] - a[1]).map(([k, n]) => `${escHtml(k.replace(/_APP$/, "").toLowerCase())} ${n}`).join(" · ") || "—"],
      ["Nodes known", nodesR ? fmtInt(nodesR.nodes.length) : null],
    ]);
    if (pk.length) {
      out += `<div class="tbl-wrap"><table><thead><tr><th>Time</th><th>From</th><th>Type</th><th>SNR</th><th>RSSI</th><th>Hops</th></tr></thead><tbody>
        ${pk.slice(-50).reverse().map(p => `<tr>
          <td style="font-size:12px;color:var(--text-dim)">${p.t ? fmtDate(p.t * 1000) : "—"}</td>
          <td class="mono">${escHtml(p.fromId || (p.from != null ? "!" + Number(p.from).toString(16).padStart(8, "0") : "—"))}</td>
          <td>${escHtml(((p.decoded && p.decoded.portnum) || "encrypted").replace(/_APP$/, "").toLowerCase())}</td>
          <td>${p.rxSnr != null ? fmt(p.rxSnr, 1) : "—"}</td>
          <td>${p.rxRssi != null ? fmtInt(p.rxRssi) : "—"}</td>
          <td>${p.hopStart != null && p.hopLimit != null ? fmtInt(p.hopStart - p.hopLimit) : "—"}</td></tr>`).join("")}
        </tbody></table></div>`;
    }
    if (nodesR && nodesR.nodes.length) {
      out += `<div class="dev-sub">Nodes</div><div class="tbl-wrap"><table><thead><tr><th>Node</th><th>Name</th><th>Hardware</th><th>Last heard</th><th>Hops</th></tr></thead><tbody>
        ${nodesR.nodes.slice().sort((a, b) => (b.lastHeard || 0) - (a.lastHeard || 0)).slice(0, 100).map(n => `<tr>
          <td class="mono">${escHtml(n.id || "—")}</td><td>${escHtml(n.longName || n.shortName || "—")}</td>
          <td>${escHtml(n.hwModel || "—")}</td><td>${n.lastHeard ? fmtAge(n.lastHeard * 1000) : "—"}</td>
          <td>${n.hopsAway != null ? fmtInt(n.hopsAway) : "—"}</td></tr>`).join("")}
        </tbody></table></div>`;
    }
    return out;
  }

  // LoRa: per-packet metadata from the concentrator (no payloads).
  function loraView(rs) {
    const pk = rs.filter(r => r.k === "rxpk");
    if (!pk.length) return `<div class="dev-note">No LoRa packets in this interval.</div>`;
    const rssi = pk.map(p => p.rssi).filter(v => typeof v === "number");
    return kv([
      ["Packets", fmtInt(pk.length)],
      ["RSSI", rssi.length ? `${fmtInt(Math.min(...rssi))} to ${fmtInt(Math.max(...rssi))} dBm` : null],
    ]) + `<div class="tbl-wrap"><table><thead><tr><th>Time</th><th>Freq</th><th>Rate</th><th>RSSI</th><th>SNR</th><th>Size</th></tr></thead><tbody>
      ${pk.slice(-50).reverse().map(p => `<tr>
        <td style="font-size:12px;color:var(--text-dim)">${p.t ? fmtDate(p.t * 1000) : "—"}</td>
        <td>${p.freq != null ? `${fmt(p.freq, 3)} MHz` : "—"}</td><td>${escHtml(p.datr || "—")}</td>
        <td>${p.rssi != null ? fmtInt(p.rssi) : "—"}</td><td>${p.lsnr != null ? fmt(p.lsnr, 1) : "—"}</td>
        <td>${p.size != null ? fmtInt(p.size) : "—"}</td></tr>`).join("")}
      </tbody></table></div>`;
  }

  // Take over explorer.js's sensor views (it calls these by name).
  window.loadSensors = loadSensors;
  window.loadSensorDetail = loadSensorDetail;
})();
