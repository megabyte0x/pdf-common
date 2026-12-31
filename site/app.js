// pdf-common benchmark instrument. Plain DOM + SVG, zero dependencies.
(() => {
  "use strict";
  const D = window.PDFC;
  if (!D || !Array.isArray(D.rows)) return;

  const GOAL = 1.5;
  const tier = (v) => (v >= GOAL ? "pass" : v >= 1 ? "mid" : "fail");
  const tierColor = (v) => (v >= GOAL ? "var(--ink)" : v >= 1 ? "var(--mid)" : "var(--fail)");
  const $ = (s) => document.querySelector(s);
  const esc = (s) =>
    String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
  const x2 = (v) =>
    (v >= 100 ? v.toFixed(0) : v >= 10 ? v.toFixed(1) : v.toFixed(2)) + "\u00d7";
  const time = (us) =>
    us >= 1e6
      ? (us / 1e6).toFixed(2) + " s"
      : us >= 1e3
      ? (us / 1e3).toFixed(2) + " ms"
      : us >= 1
      ? us.toFixed(1) + " \u00b5s"
      : (us * 1e3).toFixed(0) + " ns";
  const median = (xs) => {
    if (!xs.length) return 0;
    const s = [...xs].sort((a, b) => a - b);
    const m = s.length >> 1;
    return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
  };

  const rows = D.rows;
  const crateGroup = (crate) => (D.crates[crate] && D.crates[crate].group) || "Other";
  const groups = ["All", ...new Set(rows.map((r) => crateGroup(r.crate)))];

  let activeGroup = "All";
  let statusFilter = "all";
  let sortMode = "crate";
  let searchQuery = "";
  let viewMode = "chart";

  // ---------- theme ----------
  const themeBtn = $("#theme-toggle");
  function syncThemeLabel() {
    if (!themeBtn) return;
    const isDark = document.documentElement.dataset.theme === "dark";
    themeBtn.textContent = isDark ? "[LIGHT]" : "[DARK]";
  }
  syncThemeLabel();
  if (themeBtn) {
    themeBtn.addEventListener("click", () => {
      const root = document.documentElement;
      const next = root.dataset.theme === "dark" ? "light" : "dark";
      root.dataset.theme = next;
      root.style.colorScheme = next;
      syncThemeLabel();
      try { localStorage.setItem("pdfc-theme", next); } catch (_) {}
    });
  }

  function wireCopy(root) {
    root.querySelectorAll("[data-copy]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(btn.dataset.copy);
          const orig = btn.textContent;
          btn.textContent = "[COPIED]";
          setTimeout(() => (btn.textContent = orig), 1200);
        } catch (_) {}
      });
    });
  }
  wireCopy(document);

  // ---------- install command ----------
  // The groups are the features in crates/pdfc/Cargo.toml.
  const installGroups = {
    pdf: ["Open, repair, decrypt, merge, split, turn, overlay and save PDFs", "core crypto ops"],
    read: ["Extract text and outlines, and turn pages into images", "core content text render raster"],
    create: ["Build new PDFs with text, drawings, images and fonts", "build"],
    accessibility: ["Read a PDF's tags, check it against PDF/UA, and tag a file that has none", "core ua"],
    signatures: ["Check digital signatures and timestamps, and sign with a key that stays with you", "core sign"],
    check: ["Check a PDF against the object model of PDF 2.0", "core check"],
    compress: ["Shrink PDFs and convert them to PDF/A", "compress"],
    images: ["JPEG, PNG, WebP, JPEG 2000, JBIG2 and fax images, and color profiles", "jpeg png webp jpx jbig2 ccitt color"],
    fonts: ["Fonts, text shaping and character encodings", "font shape encoding"],
    ocr: ["Read printed text from images", "ocr"],
    office: ["Convert DOCX, XLSX and PPTX to PDF, and write PowerPoint files", "office pptx"],
    archives: ["DEFLATE, zlib, Brotli and ZIP", "flate brotli zip"],
    brotli: ["Brotli streams inside PDFs. Adds to pdf and read", "brotli"],
    web: ["Small HTTP server and HTML, SVG and MathML sanitizer", "http sanitize"],
  };
  if ($("#install-groups")) {
  const chosen = new Set(["pdf"]);
  function syncInstall() {
    const picked = Object.keys(installGroups).filter((g) => chosen.has(g));
    const cmd = `cargo add pdfc --features ${picked.join(",")}`;
    $("#install-code").textContent = cmd;
    $("#install-copy").dataset.copy = cmd;
    document.querySelectorAll("#install-groups [data-f]").forEach((c) =>
      c.setAttribute("aria-pressed", String(chosen.has(c.dataset.f)))
    );
  }
  $("#install-groups").innerHTML = Object.entries(installGroups)
    .map(([g, [does, crates]]) => `<button type="button" data-f="${g}"><strong>${g}</strong><span>${esc(does)}</span><small>${crates}</small></button>`)
    .join("") +
    // pdfc-view is in no group, so it gets its own command.
    `<div class="alone"><strong>pdfc-view</strong><span>Draw any page the way a viewer does, damaged files included. In no group, so add it by itself</span><small>cargo add pdfc-view</small><button type="button" class="bracket-btn" data-copy="cargo add pdfc-view">[COPY]</button></div>`;
  wireCopy($("#install-groups"));
  $("#install-groups").addEventListener("click", (e) => {
    const b = e.target.closest("button");
    if (!b || !b.dataset.f) return;
    const g = b.dataset.f;
    // At least one part stays picked, since pdfc is empty without any.
    if (!chosen.has(g)) chosen.add(g);
    else if (chosen.size > 1) chosen.delete(g);
    // brotli does nothing without pdf or read.
    if (chosen.has("brotli") && !chosen.has("pdf") && !chosen.has("read")) {
      if (g === "brotli") chosen.add("pdf");
      else chosen.delete("brotli");
      if (!chosen.size) chosen.add(g);
    }
    syncInstall();
  });
  syncInstall();
  }

  // ---------- tooltip ----------
  const tip = $("#tooltip");
  function showTip(ev, html) {
    tip.innerHTML = html;
    tip.hidden = false;
    moveTip(ev);
  }
  function moveTip(ev) {
    const x = Math.min(ev.clientX + 14, innerWidth - 295);
    const y = Math.min(ev.clientY + 14, innerHeight - 100);
    tip.style.left = Math.max(8, x) + "px";
    tip.style.top = Math.max(8, y) + "px";
  }
  function hideTip() { tip.hidden = true; }

  // ---------- hero KPIs ----------
  const met = rows.filter((r) => r.ratio >= GOAL).length;
  const pct = Math.round((100 * met) / rows.length);
  const worked = rows.filter((r) => r.before != null && r.before < GOAL && r.ratio >= GOAL).length;
  const medAll = median(rows.map((r) => r.ratio));

  if ($("#tiles")) $("#tiles").innerHTML = `
    <div class="kpi">
      <div class="val">${met}<span class="sub-val">/${rows.length}</span></div>
      <div class="lbl">&ge;1.5&times; GOAL (${pct}%)</div>
      <div class="kpi-bar" aria-hidden="true"><i style="width:${pct}%"></i></div>
    </div>
    <div class="kpi">
      <div class="val">${esc(x2(medAll))}</div>
      <div class="lbl">MEDIAN SPEEDUP</div>
    </div>
    <div class="kpi">
      <div class="val">+${worked}</div>
      <div class="lbl">CROSSED 1.5&times; THIS ROUND</div>
    </div>
    <div class="kpi">
      <div class="val">0</div>
      <div class="lbl">EXTERNAL DEPS</div>
    </div>
    <div class="kpi">
      <div class="val">380<span class="sub-val"> KB</span></div>
      <div class="lbl">WASM BUNDLE, GZIPPED (0.2.0)</div>
    </div>
  `;

  if ($("#platform")) $("#platform").textContent = `${D.meta.short}, before 0.1.0`;

  // ---------- hero beeswarm ----------
  function drawHeroSwarm() {
    const W = 1120, H = 132, padL = 24, padR = 24, top = 14, bot = 26;
    const midY = top + (H - top - bot) / 2;
    const lo = 0.2, hi = 60;
    const X = (v) =>
      padL + ((W - padL - padR) * (Math.log10(Math.min(Math.max(v, lo), hi)) - Math.log10(lo))) /
        (Math.log10(hi) - Math.log10(lo));

    const R = 4.2, minD = R * 2 + 1.4;
    const placed = [];
    const sorted = rows.map((r, i) => ({ r, i, x: X(r.ratio) })).sort((a, b) => a.x - b.x);
    sorted.forEach((p) => {
      let bestY = midY;
      let found = false;
      for (let step = 0; step <= 44; step++) {
        const offsets = step === 0 ? [0] : [step * 2.2, -step * 2.2];
        for (const dy of offsets) {
          const cy = midY + dy;
          if (cy < top + R || cy > H - bot - R) continue;
          let clash = false;
          for (let j = placed.length - 1; j >= 0; j--) {
            const q = placed[j];
            if (p.x - q.x > minD) break;
            const dx = p.x - q.x, dyy = cy - q.y;
            if (dx * dx + dyy * dyy < minD * minD) { clash = true; break; }
          }
          if (!clash) { bestY = cy; found = true; break; }
        }
        if (found) break;
      }
      placed.push({ ...p, y: bestY });
    });

    const ticks = [0.25, 0.5, 1, 1.5, 3, 10, 30, 60];
    let s = `<svg viewBox="0 0 ${W} ${H}" role="img" aria-label="Distribution of all 149 benchmark speedups">`;
    s += `<rect x="${padL}" y="${top - 4}" width="${Math.max(0, X(1) - padL)}" height="${H - top - bot + 6}" fill="var(--fail-zone)"/>`;
    s += `<rect x="${X(1)}" y="${top - 4}" width="${Math.max(0, X(GOAL) - X(1))}" height="${H - top - bot + 6}" fill="var(--mid-zone)"/>`;
    ticks.forEach((t) => {
      const xt = X(t).toFixed(1);
      const stroke = t === GOAL ? "var(--accent)" : t === 1 ? "var(--ink-3)" : "var(--grid)";
      const dash = t === GOAL ? ' stroke-dasharray="3 3"' : "";
      s += `<line x1="${xt}" x2="${xt}" y1="${top - 4}" y2="${H - bot + 2}" stroke="${stroke}"${dash}/>`;
      s += `<text x="${xt}" y="${H - 7}" text-anchor="middle" fill="${t === GOAL ? "var(--accent)" : "var(--ink-2)"}" font-family="var(--mono)" font-size="10.5" font-weight="${t === GOAL ? "600" : "400"}">${t === 60 ? "60\u00d7+" : t + "\u00d7"}</text>`;
    });
    placed.forEach((p) => {
      const fill = tierColor(p.r.ratio);
      s += `<circle class="dot" data-i="${p.i}" cx="${p.x.toFixed(1)}" cy="${p.y.toFixed(1)}" r="${R}" fill="${fill}" stroke="var(--bg)" stroke-width="1"/>`;
    });
    s += `</svg>`;
    $("#hero-swarm").innerHTML = s;

    $("#hero-swarm").querySelectorAll(".dot").forEach((c) => {
      const r = rows[+c.dataset.i];
      const html = `${esc(r.crate)} / ${esc(r.label)}<br>${x2(r.ratio)} vs ${esc(r.ref_lib)} (${time(r.ours_us)} vs ${time(r.ref_us)})`;
      c.addEventListener("mouseenter", (e) => showTip(e, html));
      c.addEventListener("mousemove", moveTip);
      c.addEventListener("mouseleave", hideTip);
      c.addEventListener("click", () => openDetail(r));
    });
  }

  // ---------- the three races beside the reel ----------
  const reel = [
    { el: "#race-merge", id: "merge-2x/text-400p/pdfc-ops", title: "Merge two 400-page PDFs" },
    { el: "#race-encrypt", id: "encrypt-aes256/text-400p/pdfc-ops", title: "Encrypt 400 pages" },
    { el: "#race-text", id: "extract/45-lines/pdfc-text", title: "Read the text on a page" },
  ];
  function drawReel() {
    reel.forEach(({ el, id, title }) => {
      const r = rows.find((x) => x.id === id);
      const slow = Math.max(r.ours_us, r.ref_us);
      const lane = (name, us, cls) =>
        `<span class="race-lane ${cls}"><span class="race-meta"><span>${esc(name)}</span><span>${time(us)}</span></span><i style="width:${Math.max(1, (100 * us) / slow).toFixed(1)}%"></i></span>`;
      $(el).innerHTML =
        `<span class="race-top"><strong>${esc(title)}</strong><b>${x2(r.ratio)}</b></span>` +
        lane(r.crate, r.ours_us, "ours") + lane(r.ref_lib, r.ref_us, "ref");
    });
  }

  // ---------- architectural crate grid with inline dot strips ----------
  function drawCards() {
    const names = [...new Set(rows.map((r) => r.crate))];
    const lo = 0.2, hi = 40;
    const X = (v) =>
      4 + (172 * (Math.log10(Math.min(Math.max(v, lo), hi)) - Math.log10(lo))) /
        (Math.log10(hi) - Math.log10(lo));
    const xOne = X(1).toFixed(1);
    const xGoal = X(GOAL).toFixed(1);

    $("#cards").innerHTML = names
      .map((n) => {
        const c = D.crates[n] || { replaces: "" };
        const rs = rows.filter((r) => r.crate === n);
        const m = rs.filter((r) => r.ratio >= GOAL).length;
        const med = median(rs.map((r) => r.ratio));
        const medTier = tier(med);
        const dots = rs
          .map((r) => {
            const cx = X(r.ratio).toFixed(1);
            const fill = tierColor(r.ratio);
            return `<circle cx="${cx}" cy="10" r="3" fill="${fill}" stroke="var(--bg)" stroke-width="0.8"/>`;
          })
          .join("");
        const strip =
          `<svg viewBox="0 0 180 20" aria-hidden="true">` +
          `<rect x="4" y="7" width="${Math.max(0, xOne - 4)}" height="6" fill="var(--fail-zone)"/>` +
          `<rect x="${xOne}" y="7" width="${Math.max(0, xGoal - xOne)}" height="6" fill="var(--mid-zone)"/>` +
          `<line x1="4" y1="10" x2="176" y2="10" stroke="var(--grid)" stroke-width="1.5"/>` +
          `<line x1="${xOne}" y1="4" x2="${xOne}" y2="16" stroke="var(--ink-3)" stroke-width="0.9"/>` +
          `<line x1="${xGoal}" y1="2" x2="${xGoal}" y2="18" stroke="var(--accent)" stroke-width="1.1"/>` +
          dots +
          `</svg>`;
        return `<button type="button" class="card" data-c="${esc(n)}">
          <div class="card-top">
            <h3>${esc(n)}</h3>
            <span class="med${medTier === "pass" ? "" : " " + medTier}">${x2(med)}</span>
          </div>
          <div class="sub">
            <span class="vs">vs ${esc(c.replaces)}</span>
            <span>${m}/${rs.length}</span>
          </div>
          <div class="strip">${strip}</div>
        </button>`;
      })
      .join("");

    $("#cards").addEventListener("click", (e) => {
      const b = e.target.closest(".card");
      if (!b) return;
      const n = b.dataset.c;
      const rs = rows.filter((r) => r.crate === n).sort((a, b2) => b2.ratio - a.ratio);
      openDetail(rs[0]);
    });
  }

  // ---------- filters & main chart ----------
  const groupCounts = Object.fromEntries(
    groups.map((g) => [g, g === "All" ? rows.length : rows.filter((r) => crateGroup(r.crate) === g).length])
  );
  if ($("#group-chips")) {
  $("#group-chips").innerHTML = groups
    .map(
      (g) =>
        `<button type="button" class="chip" aria-pressed="${g === activeGroup}" data-g="${esc(g)}">${esc(g)}<span class="c-n">${groupCounts[g]}</span></button>`
    )
    .join("");

  $("#group-chips").addEventListener("click", (e) => {
    const b = e.target.closest(".chip");
    if (!b) return;
    activeGroup = b.dataset.g;
    document
      .querySelectorAll("#group-chips .chip")
      .forEach((c) => c.setAttribute("aria-pressed", String(c.dataset.g === activeGroup)));
    renderBenchmarks();
  });
  $("#search-input").addEventListener("input", (e) => { searchQuery = e.target.value.trim().toLowerCase(); renderBenchmarks(); });
  $("#status-filter").addEventListener("change", (e) => { statusFilter = e.target.value; renderBenchmarks(); });
  $("#sort-select").addEventListener("change", (e) => { sortMode = e.target.value; renderBenchmarks(); });
  document.querySelectorAll(".view-switch .bracket-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      viewMode = btn.dataset.view;
      document
        .querySelectorAll(".view-switch .bracket-btn")
        .forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.view === viewMode)));
      $("#race-chart").hidden = viewMode !== "chart";
      $("#race-table").hidden = viewMode !== "table";
    });
  });

  }

  function visibleRows() {
    const filtered = rows.filter((r) => {
      if (activeGroup !== "All" && crateGroup(r.crate) !== activeGroup) return false;
      if (statusFilter === "pass" && r.ratio < GOAL) return false;
      if (statusFilter === "mid" && !(r.ratio >= 1 && r.ratio < GOAL)) return false;
      if (statusFilter === "slower" && r.ratio >= 1) return false;
      if (statusFilter === "below" && r.ratio >= GOAL) return false;
      if (statusFilter === "moved" && !(r.before != null && r.before < GOAL && r.ratio >= GOAL)) return false;
      if (searchQuery) {
        const hay = `${r.crate} ${r.label} ${r.ref_lib} ${crateGroup(r.crate)}`.toLowerCase();
        if (!hay.includes(searchQuery)) return false;
      }
      return true;
    });
    if (sortMode === "fastest") filtered.sort((a, b) => b.ratio - a.ratio);
    else if (sortMode === "slowest") filtered.sort((a, b) => a.ratio - b.ratio);
    else if (sortMode === "gain") filtered.sort((a, b) => (b.before ? b.ratio / b.before : 1) - (a.before ? a.ratio / a.before : 1));
    return filtered;
  }

  function renderBenchmarks() {
    const vis = visibleRows();
    const visMet = vis.filter((r) => r.ratio >= GOAL).length;
    $("#result-count").textContent = `${vis.length} ROWS / ${visMet} \u22651.5\u00d7`;
    $("#race-legend").innerHTML =
      `<span><i class="swatch pass"></i>NOW \u22651.5\u00d7</span>` +
      `<span><i class="swatch mid"></i>1\u20131.5\u00d7</span>` +
      `<span><i class="swatch fail"></i>&lt;1\u00d7</span>` +
      `<span><i class="swatch before"></i>BEFORE</span>`;
    drawChart(vis);
    drawTable(vis);
  }

  function drawChart(vis) {
    if (!vis.length) {
      $("#race-chart").innerHTML = `<div class="empty-state">NO MATCHING ROWS</div>`;
      return;
    }
    const W = 1100, L = 330, R = 84, rowH = 22, headH = 28, top = 26;
    const grouped = sortMode === "crate";
    let sections;
    if (grouped) {
      const byCrate = new Map();
      vis.forEach((r) => {
        if (!byCrate.has(r.crate)) byCrate.set(r.crate, []);
        byCrate.get(r.crate).push(r);
      });
      sections = [...byCrate.entries()].map(([crate, rs]) => ({
        title: crate,
        meta: (D.crates[crate] && D.crates[crate].replaces) ? `vs ${D.crates[crate].replaces}` : "",
        rows: [...rs].sort((a, b) => b.ratio - a.ratio),
      }));
    } else {
      sections = [{ title: null, meta: "", rows: vis }];
    }

    let h = top;
    sections.forEach((sec) => { if (sec.title) h += headH; h += sec.rows.length * rowH; });
    h += 28;

    const allVals = vis.flatMap((r) => [r.ratio, r.before ?? r.ratio]);
    const lo = 0.1, CAP = 60, hi = Math.min(CAP, Math.max(10, ...allVals) * 1.15);
    const X = (v) =>
      L + ((W - L - R) * (Math.log10(Math.min(Math.max(v, lo), hi)) - Math.log10(lo))) /
        (Math.log10(hi) - Math.log10(lo));
    const ticks = [0.1, 0.25, 0.5, 1, 1.5, 3, 10, 30].filter((t) => t <= hi);

    let s = `<svg viewBox="0 0 ${W} ${h}" role="img" aria-label="Benchmark speedups, log scale">`;
    s += `<rect class="below-zone" x="${X(lo)}" y="${top - 6}" width="${Math.max(0, X(1) - X(lo))}" height="${h - top - 18}"/>`;
    s += `<rect class="mid-zone" x="${X(1)}" y="${top - 6}" width="${Math.max(0, X(GOAL) - X(1))}" height="${h - top - 18}"/>`;
    s += `<g class="axis">`;
    ticks.forEach((t) => {
      const cls = t === GOAL ? "goal" : t === 1 ? "parity" : "gridline";
      const xt = X(t).toFixed(1);
      s += `<line class="${cls}" x1="${xt}" x2="${xt}" y1="${top - 6}" y2="${h - 24}"/>`;
      s += `<text x="${xt}" y="${h - 8}" text-anchor="middle">${t}\u00d7</text>`;
    });
    s += `<text class="goal-label" x="${(X(GOAL) + 5).toFixed(1)}" y="${top - 10}">1.5\u00d7</text></g>`;

    let y = top;
    sections.forEach((sec) => {
      if (sec.title) {
        y += headH;
        s += `<text class="crate-label" x="8" y="${y - 7}">${esc(sec.title)}</text>`;
        if (sec.meta) s += `<text class="crate-meta" x="${L - 12}" y="${y - 7}" text-anchor="end">${esc(sec.meta)}</text>`;
      }
      sec.rows.forEach((r) => {
        const cy = y + rowH / 2;
        const i = rows.indexOf(r);
        const label = grouped ? r.label : `${r.crate} / ${r.label}`;
        const shortLabel = label.length > 42 ? label.slice(0, 40) + "\u2026" : label;
        const xNow = X(r.ratio);
        const t = tier(r.ratio);
        const dotColor = tierColor(r.ratio);
        s += `<g class="row" tabindex="0" data-i="${i}" role="button" aria-label="${esc(r.crate)} ${esc(r.label)}: ${x2(r.ratio)}">`;
        s += `<rect class="hit" x="0" y="${y}" width="${W}" height="${rowH}"/>`;
        s += `<text class="rowlabel" x="${L - 12}" y="${cy + 4}" text-anchor="end">${esc(shortLabel)}</text>`;
        if (r.before != null) {
          const xBef = X(r.before);
          s += `<line x1="${xBef.toFixed(1)}" x2="${xNow.toFixed(1)}" y1="${cy}" y2="${cy}" stroke="var(--ink-3)" stroke-width="1.5"/>`;
          s += `<circle cx="${xBef.toFixed(1)}" cy="${cy}" r="3.6" fill="var(--bg)" stroke="var(--ink-3)" stroke-width="1.5"/>`;
        }
        s += `<circle cx="${xNow.toFixed(1)}" cy="${cy}" r="4.6" fill="${dotColor}" stroke="var(--bg)" stroke-width="1.2"/>`;
        const xMax = Math.max(xNow, r.before != null ? X(r.before) : xNow);
        const tx = Math.min(xMax + 10, W - R + 8);
        s += `<text x="${tx.toFixed(1)}" y="${cy + 4}" class="ratio-text${t === "pass" ? "" : " " + t}">${r.ratio > hi ? "\u2192 " : ""}${x2(r.ratio)}</text>`;
        s += `</g>`;
        y += rowH;
      });
    });
    s += `</svg>`;
    $("#race-chart").innerHTML = s;

    document.querySelectorAll("#race-chart .row").forEach((g) => {
      const r = rows[+g.dataset.i];
      const deltaStr = r.before != null ? `<br>${x2(r.before)} \u2192 ${x2(r.ratio)}` : "";
      const html = `${esc(r.crate)} / ${esc(r.label)}<br>${x2(r.ratio)} vs ${esc(r.ref_lib)} (${time(r.ours_us)} vs ${time(r.ref_us)})${deltaStr}`;
      g.addEventListener("mouseenter", (e) => showTip(e, html));
      g.addEventListener("mousemove", moveTip);
      g.addEventListener("mouseleave", hideTip);
      g.addEventListener("click", () => openDetail(r));
      g.addEventListener("keydown", (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); openDetail(r); } });
    });
  }

  function drawTable(vis) {
    if (!vis.length) {
      $("#race-table").innerHTML = `<div class="empty-state">NO MATCHING ROWS</div>`;
      return;
    }
    $("#race-table").innerHTML =
      `<table><thead><tr><th>Crate</th><th>Race</th><th>Ref</th><th class="num">Ours</th><th class="num">Ref</th><th class="num">Before</th><th class="num">Speedup</th></tr></thead><tbody>` +
      vis
        .map((r) => {
          const i = rows.indexOf(r);
          const t = tier(r.ratio);
          const cls = t === "pass" ? "ratio-good" : t === "mid" ? "ratio-mid" : "ratio-bad";
          return `<tr data-i="${i}" tabindex="0"><td class="crate-cell">${esc(r.crate)}</td><td class="mono">${esc(r.label)}</td><td class="muted mono">${esc(r.ref_lib)}</td><td class="num">${time(r.ours_us)}</td><td class="num">${time(r.ref_us)}</td><td class="num muted">${r.before != null ? x2(r.before) : "\u2013"}</td><td class="num ${cls}">${x2(r.ratio)}</td></tr>`;
        })
        .join("") +
      `</tbody></table>`;

    $("#race-table").querySelectorAll("tbody tr").forEach((tr) => {
      const open = () => openDetail(rows[+tr.dataset.i]);
      tr.addEventListener("click", open);
      tr.addEventListener("keydown", (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); open(); } });
    });
  }

  // ---------- detail dialog ----------
  const dlg = $("#detail");
  function openDetail(r) {
    const c = D.crates[r.crate] || {};
    const maxT = Math.max(r.ours_us, r.ref_us);
    const bar = (label, us, color) =>
      `<div class="barrow"><span>${esc(label)}</span><span class="track"><span class="fill" style="display:block;width:${Math.max(1.5, (100 * us) / maxT)}%;background:${color}"></span></span><span class="val">${time(us)}</span></div>`;
    const t = tier(r.ratio);
    const status =
      t === "pass"
        ? `<span class="tag good">\u2265 1.5\u00d7</span>`
        : t === "mid"
        ? `<span class="tag mid">1\u20131.5\u00d7</span>`
        : `<span class="tag warn">&lt; 1\u00d7</span>`;
    const others = rows.filter((o) => o.crate === r.crate).sort((a, b) => b.ratio - a.ratio);
    const benchCmd = `cargo bench --locked -p pdfc-bench --features industry-refs --bench ${r.bench}`;

    $("#detail-kicker").textContent = `${r.crate.toUpperCase()} / ${(c.job || "").toUpperCase()}`;
    let html = `<div class="detail">`;
    html += `<h3 id="detail-title">${esc(r.label)}</h3>`;
    html += `<div class="speed-row"><span class="speed">${x2(r.ratio)}</span><span class="mono muted">vs ${esc(r.ref_lib)}</span>${status}</div>`;
    html += `<div class="bars">${bar("pdf-common", r.ours_us, "var(--ink)")}${bar(r.ref_lib, r.ref_us, "var(--ink-3)")}</div>`;
    if (r.before != null) html += `<p class="mono" style="font-size:12px">BEFORE: ${x2(r.before)} \u2192 NOW: ${x2(r.ratio)}${r.apple != null ? ` / APPLE M2: ${x2(r.apple)}` : ""}</p>`;
    if (r.note) html += `<div class="callout"><h4 style="margin-top:0">Note</h4><p style="margin-bottom:0">${esc(r.note)}</p></div>`;
    if (r.parked) html += `<div class="callout ${t === "mid" ? "mid" : "warn"}"><h4 style="margin-top:0;color:${t === "mid" ? "var(--mid)" : "var(--fail)"}">Why under 1.5\u00d7</h4><p style="margin-bottom:0">${esc(r.parked)}</p></div>`;
    if (c.how) html += `<h4>Optimization</h4><p>${esc(c.how)}</p>`;
    if (c.upstream) html += `<h4>${esc(c.upstream_name || "Upstream benchmark")}</h4><p>${esc(c.upstream)}</p>`;
    if (others.length > 1) {
      html += `<h4>${esc(r.crate)} (${others.length} races)</h4><div class="siblings">` +
        others.map((o) => `<a href="#${encodeURIComponent(o.id)}" class="sib-link${o.id === r.id ? " active" : ""}" data-i="${rows.indexOf(o)}"><span>${esc(o.label)}</span><span>${x2(o.ratio)}</span></a>`).join("") +
        `</div>`;
    }
    const addCmd = `cargo add ${r.crate}`;
    html += `<div class="cmd-bar"><code>${esc(addCmd)}</code><button type="button" class="bracket-btn" data-copy="${esc(addCmd)}">[COPY]</button></div>`;
    html += `<div class="cmd-bar"><code>${esc(benchCmd)}</code><button type="button" class="bracket-btn" data-copy="${esc(benchCmd)}">[COPY]</button></div>`;
    html += `</div>`;

    $("#detail-body").innerHTML = html;
    $("#detail-body").querySelectorAll("a[data-i]").forEach((a) =>
      a.addEventListener("click", (e) => { e.preventDefault(); openDetail(rows[+a.dataset.i]); })
    );
    wireCopy($("#detail-body"));
    if (!dlg.open) dlg.showModal();
    history.replaceState(null, "", "#" + encodeURIComponent(r.id));
  }
  dlg.addEventListener("close", () => history.replaceState(null, "", location.pathname + location.search));
  dlg.addEventListener("click", (e) => { if (e.target === dlg) dlg.close(); });

  // ---------- video players ----------
  // The film and the race reel always start by themselves, silently, and can be paused.
  // Workers static assets answer Range requests with the whole file, which Safari
  // refuses to play as video, so each file is fetched once and played from a blob.
  function wirePlayers() {
    const players = [...document.querySelectorAll("[data-player]")].map((root) => {
      const video = root.querySelector("video");
      const scenes = [...root.querySelectorAll("[data-t]")];
      const starts = scenes.map((s) => parseFloat(s.dataset.t));
      const toggle = root.querySelector("[data-toggle]");
      const sound = root.querySelector("[data-sound]");
      const small = video.dataset.small && matchMedia("(max-width: 600px)").matches;
      const url = small ? video.dataset.small : video.getAttribute("src");
      const me = { wanted: true, near: false };
      let loading = null;
      let frame = 0;

      video.removeAttribute("src");
      video.controls = false;
      video.muted = true;
      toggle.hidden = false;

      const load = () => (loading = loading || fetch(url)
        .then((r) => { if (!r.ok) throw new Error(r.status); return r.blob(); })
        .then((b) => { video.src = URL.createObjectURL(b); })
        .catch(() => { video.src = url; }));

      // Marks the scene that's playing and fills its bar.
      const mark = () => {
        const t = video.currentTime;
        scenes.forEach((s, i) => {
          const end = i + 1 < starts.length ? starts[i + 1] : video.duration || starts[i] + 1;
          const on = t >= starts[i] && t < end;
          s.style.setProperty("--done", on ? ((t - starts[i]) / (end - starts[i])).toFixed(3) : t >= end ? 1 : 0);
          if (on !== (s.getAttribute("aria-current") === "true")) s.setAttribute("aria-current", String(on));
        });
      };
      const tick = () => { mark(); frame = video.paused ? 0 : requestAnimationFrame(tick); };
      video.addEventListener("play", () => { if (!frame) tick(); });
      video.addEventListener("seeked", mark);

      const label = () => {
        toggle.textContent = me.wanted ? "[PAUSE]" : "[PLAY]";
        toggle.setAttribute("aria-label", toggle.getAttribute("aria-label").replace(/^\w+/, me.wanted ? "Pause" : "Play"));
      };
      me.sync = () => {
        if (!me.wanted || !me.near) { video.pause(); return; }
        load().then(() => {
          if (!me.wanted || !me.near) return;
          const p = video.play();
          if (p) p.catch(() => {});
        });
      };
      const start = (t) => {
        me.wanted = me.near = true;
        label();
        load().then(() => {
          const go = () => { video.currentTime = t; me.sync(); };
          if (video.readyState >= 1) go();
          else video.addEventListener("loadedmetadata", go, { once: true });
        });
      };
      toggle.addEventListener("click", () => { me.wanted = !me.wanted; label(); me.sync(); });
      video.addEventListener("click", () => toggle.click());
      scenes.forEach((s, i) => s.addEventListener("click", () => start(starts[i])));
      if (sound) {
        sound.hidden = false;
        sound.addEventListener("click", () => {
          video.muted = !video.muted;
          sound.textContent = video.muted ? "[SOUND ON]" : "[SOUND OFF]";
          if (!video.muted) start(0);
        });
      }
      new IntersectionObserver(([e]) => { me.near = e.isIntersecting; me.sync(); }, { rootMargin: "100px 0px" }).observe(video);
      mark();
      return me;
    });
    // Some browsers hold even silent video until the visitor does something
    // (iPhones in Low Power Mode, for one), so the first touch, key or click starts it.
    ["pointerup", "touchend", "keydown"].forEach((ev) =>
      addEventListener(ev, (e) => {
        if (!(e.target.closest && e.target.closest("[data-player]"))) players.forEach((p) => p.sync());
      }, { once: true, passive: true })
    );
  }

  // Init
  // The home page and races.html share this file, so draw only what the page holds.
  if ($("#hero-swarm")) drawHeroSwarm();
  if ($("#race-merge")) drawReel();
  if ($("#cards")) drawCards();
  if ($("#race-chart")) renderBenchmarks();
  wirePlayers();

  const hash = decodeURIComponent(location.hash.slice(1));
  const fromHash = rows.find((r) => r.id === hash);
  if (fromHash) openDetail(fromHash);
})();
