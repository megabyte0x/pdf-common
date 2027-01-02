// The front page and races.html. Plain DOM and SVG, no dependencies.
(() => {
  "use strict";
  const D = window.PDFC;
  if (!D || !Array.isArray(D.rows)) return;

  const GOAL = 1.5;
  const tier = (v) => (v >= GOAL ? "pass" : v >= 1 ? "mid" : "fail");
  const tierColor = (v) => (v >= GOAL ? "var(--pass)" : v >= 1 ? "var(--near)" : "var(--fail)");
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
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
  const labelTheme = () => {
    const dark = document.documentElement.dataset.theme === "dark";
    themeBtn.textContent = dark ? "[LIGHT]" : "[DARK]";
    themeBtn.setAttribute("aria-label", dark ? "Switch to light colors" : "Switch to dark colors");
  };
  labelTheme();
  themeBtn.addEventListener("click", () => {
    const root = document.documentElement;
    const next = root.dataset.theme === "dark" ? "light" : "dark";
    root.dataset.theme = next;
    root.style.colorScheme = next;
    labelTheme();
    try { localStorage.setItem("pdfc-theme", next); } catch (_) {}
  });

  function wireCopy(root) {
    root.querySelectorAll("[data-copy]").forEach((btn) => {
      let timer = 0;
      btn.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(btn.dataset.copy);
          btn.textContent = "[COPIED]";
        } catch (_) {
          // Without the clipboard, select the command so that a keyboard copy works.
          getSelection().selectAllChildren(btn.parentElement.querySelector("code"));
          btn.textContent = "[SELECTED]";
        }
        clearTimeout(timer);
        timer = setTimeout(() => (btn.textContent = "[COPY]"), 1400);
      });
    });
  }
  wireCopy(document);

  // ---------- install command ----------
  // The groups are the features in crates/pdfc/Cargo.toml.
  const installGroups = {
    pdf: ["Edit PDF files", "Open, repair, merge, split, turn, stamp and save them", "core crypto ops"],
    read: ["Read and draw pages", "Get the text and bookmarks, and turn pages into images", "core content text render raster"],
    create: ["Create PDFs", "With text, drawings, images and fonts", "build"],
    accessibility: ["Accessibility", "Read, add and check the tags that screen readers use", "core ua"],
    signatures: ["Signatures", "Check signatures and timestamps, and sign with a key that stays with you", "core sign"],
    check: ["Check files", "See whether a PDF follows the rules of PDF 2.0", "core check"],
    compress: ["Smaller files", "Shrink PDFs, or convert them to PDF/A to keep for years", "compress"],
    images: ["Images", "JPEG, PNG, WebP, JPEG 2000, JBIG2 and fax images, and color profiles", "jpeg png webp jpx jbig2 ccitt color"],
    fonts: ["Fonts", "Read fonts, and lay out text in many scripts", "font shape encoding"],
    ocr: ["Scans", "Read printed text from images", "ocr"],
    office: ["Office files", "Turn Word, Excel and PowerPoint files into PDF, and write PowerPoint files", "office pptx"],
    archives: ["Archives", "ZIP files, and data packed with DEFLATE, zlib or Brotli", "flate brotli zip"],
    brotli: ["Brotli in PDFs", "A newer way to pack a PDF. Adds to pdf and read", "brotli"],
    web: ["Web", "A small web server, and a cleaner for HTML, SVG and MathML you don't trust", "http sanitize"],
  };
  if ($("#install-groups")) {
  const chosen = new Set(["pdf"]);
  function syncInstall() {
    const picked = Object.keys(installGroups).filter((g) => chosen.has(g));
    const cmd = `cargo add pdfc --features ${picked.join(",")}`;
    $("#install-code").innerHTML = `cargo add pdfc <span class="nb">--features</span> <b>${picked.join(",<wbr>")}</b>`;
    const on = new Set(picked.flatMap((g) => installGroups[g][2].split(" ")));
    let i = 0;
    document.querySelectorAll("#lit span").forEach((c) => {
      const lit = on.has(c.textContent.slice(5));
      c.style.setProperty("--i", lit && !c.classList.contains("on") ? i++ : 0);
      c.classList.toggle("on", lit);
    });
    $("#install-copy").dataset.copy = cmd;
    document.querySelectorAll("#install-groups [data-f]").forEach((c) =>
      c.setAttribute("aria-pressed", String(chosen.has(c.dataset.f)))
    );
  }
  // All 33 crates, in the order the film shows them. The picked parts bring in the lit ones.
  const allCrates = "core crypto ops content text render raster view build compress sign ua check office pptx ocr jpeg png webp jpx jbig2 ccitt color font shape encoding flate brotli zip http sanitize wasm";
  $("#lit").innerHTML = allCrates.split(" ").map((c) => `<span>pdfc-${c}</span>`).join("");
  $("#install-groups").innerHTML = Object.entries(installGroups)
    .map(([g, [title, does]]) => `<button type="button" class="part" data-f="${g}"><strong>${title}</strong><span class="does">${esc(does)}</span></button>`)
    .join("") +
    // pdfc-view is in no group, so it gets its own command.
    `<div class="part alone"><strong>Show any page</strong><span class="does">Draw it the way a viewer does, damaged files included. This part is added by itself</span><div class="cmd"><code>cargo add pdfc-view</code><button type="button" class="bracket-btn" data-copy="cargo add pdfc-view" aria-label="Copy the command for pdfc-view">[COPY]</button></div></div>`;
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

  // ---------- the score, in words ----------
  if ($("#num-lead")) {
    const here = rows.filter((r) => !r.other_only);
    const n = (f) => here.filter((r) => f(r.ratio)).length;
    const met = n((v) => v >= GOAL);
    const won = n((v) => v > 1);
    const crates = [...new Set(rows.map((r) => r.crate))].map((c) => [c, median(rows.filter((r) => r.crate === c).map((r) => r.ratio))]);
    const [weak, at] = crates.sort((a, b) => a[1] - b[1])[0];
    const o = D.meta.other;
    $("#num-lead").innerHTML =
      `On ${esc(D.meta.in_words)}, pdfc was faster in ${won} of ${here.length} races, and at least ${GOAL} times as fast in ${met} of them. ` +
      `It was slower in ${n((v) => v < 1)}.` +
      (o ? ` On ${esc(o.in_words)} it was faster in ${o.faster} of ${o.races}, and at least ${GOAL} times as fast in ${o.met}.` : "") +
      ` The weakest part of pdfc is <span class="nb">${esc(weak)}</span>, at ${x2(at)} the speed of ${D.crates[weak].replaces}.`;
  }
  // Every place that says where and when the races ran.
  document.querySelectorAll("[data-measured]").forEach((el) => (el.textContent = `on ${D.meta.in_words}, ${D.meta.when}`));
  const elsewhere = rows.filter((r) => r.other_only).length;
  document.querySelectorAll("[data-elsewhere]").forEach((el) => {
    el.textContent = elsewhere ? `${elsewhere} races only ran on ${D.meta.other.in_words}, and are shown too. ` : "";
  });
  const legend = [["", "Faster by 1.5\u00d7 or more"], ["mid", "A little faster"], ["fail", "Slower"]]
    .map(([c, t]) => `<span><i class="swatch ${c}"></i>${t}</span>`).join("");

  // ---------- every race as a dot ----------
  function drawHeroSwarm() {
    const narrow = innerWidth < 700;
    const W = narrow ? 480 : 1240, H = narrow ? 320 : 262, padL = 8, padR = 14, top = 6, bot = 40;
    const midY = top + (H - top - bot) / 2;
    const lo = 0.17, hi = 60;
    const X = (v) =>
      padL + ((W - padL - padR) * (Math.log10(Math.min(Math.max(v, lo), hi)) - Math.log10(lo))) /
        (Math.log10(hi) - Math.log10(lo));

    const R = narrow ? 6.4 : 7, minD = R * 2 + 1;
    const placed = [];
    const sorted = rows.map((r, i) => ({ r, i, x: X(r.ratio) })).sort((a, b) => a.x - b.x);
    sorted.forEach((p) => {
      let bestY = midY;
      let found = false;
      for (let step = 0; step <= 70; step++) {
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

    const ticks = narrow
      ? [[1, "same speed"], [3, "3\u00d7"], [10, "10\u00d7"], [60, "60\u00d7+"]]
      : [[0.25, "a quarter"], [0.5, "half as fast"], [1, "same speed"], [1.5, "1.5\u00d7"], [3, "3\u00d7 as fast"], [10, "10\u00d7"], [30, "30\u00d7"], [60, "60\u00d7 or more"]];
    let s = `<svg viewBox="0 0 ${W} ${H}" role="group" aria-label="All ${rows.length} races, from slower on the left to faster on the right">`;
    ticks.forEach(([t, name]) => {
      const xt = X(t).toFixed(1);
      s += `<line x1="${xt}" x2="${xt}" y1="0" y2="${H - bot + 8}" stroke="${t === 1 ? "var(--ink)" : "var(--rule)"}"/>`;
      s += `<text x="${xt}" y="${H - 8}" text-anchor="${t === 60 ? "end" : t === 0.25 ? "start" : "middle"}"${t === 1 ? ' style="fill:var(--ink)"' : ""}>${name}</text>`;
    });
    placed.forEach((p) => {
      const r = p.r;
      s += `<circle class="dot" data-i="${p.i}" cx="${p.x.toFixed(1)}" cy="${p.y.toFixed(1)}" r="${R}" fill="${tierColor(r.ratio)}" style="--d:${Math.round(p.x / W * 900)}ms"/>`;
    });
    s += `</svg>`;
    $("#hero-swarm").innerHTML = s;
    $("#swarm-legend").innerHTML = legend;

    // As in the film, the dots drop into place from left to right.
    const fig = $(".swarm");
    if (!calm.matches && fig.getBoundingClientRect().top > innerHeight) {
      fig.classList.add("wait");
      const io = new IntersectionObserver(([e]) => { if (e.isIntersecting) { io.disconnect(); fig.classList.replace("wait", "run"); } }, { threshold: 0.4 });
      io.observe(fig);
    }

    // The dots are for a pointer; the crate table below and races.html hold the same races for the keyboard.
    $("#hero-swarm").querySelectorAll(".dot").forEach((c) => {
      const r = rows[+c.dataset.i];
      c.addEventListener("mouseenter", (e) => showTip(e, raceTip(r)));
      c.addEventListener("mousemove", moveTip);
      c.addEventListener("mouseleave", hideTip);
      c.addEventListener("click", () => openDetail(r));
    });
  }
  const raceTip = (r) =>
    `<b>${x2(r.ratio)}</b> ${esc((D.crates[r.crate] || {}).job || r.crate)}<br>${esc(r.label)}<br>${time(r.ours_us)}, and ${time(r.ref_us)} for ${esc(r.ref_lib)}`;

  // ---------- three races ----------
  // Both bars grow at the same pace, so each one takes as long as its job did, slowed down.
  const strips = [
    { id: "merge-2x/text-400p/pdfc-ops", title: "Merge two 400-page PDFs", ref: "qpdf" },
    { id: "encrypt-aes256/text-400p/pdfc-ops", title: "Lock 400 pages with a password", ref: "qpdf" },
    { id: "extract/45-lines/pdfc-text", title: "Read the text on a page", ref: "PDFium" },
  ];
  const SLOWEST = 2600; // milliseconds on screen for the slower bar
  function drawStrips() {
    $("#strips").innerHTML = strips
      .map(({ id, title, ref }) => {
        const r = rows.find((x) => x.id === id);
        const slow = Math.max(r.ours_us, r.ref_us);
        const lane = (name, us, cls) =>
          `<div class="lane ${cls}" style="--t:${Math.max(60, (SLOWEST * us) / slow).toFixed(0)}ms"><div class="names"><span>${esc(name)}</span><span class="t">${time(us)}</span></div><div class="bar" style="width:${((100 * us) / slow).toFixed(2)}%"></div></div>`;
        return `<div class="race"><h3>${esc(title).replace("400-page", '<span class="nb">400-page</span>')}</h3><p class="won"><b>${x2(r.ratio)}</b> as fast</p><div class="lanes">${lane("pdfc", r.ours_us, "ours")}${lane(ref, r.ref_us, "ref")}</div></div>`;
      })
      .join("");

    const lanes = [...document.querySelectorAll(".lanes")];
    const run = (el) => { el.classList.remove("wait", "run"); void el.offsetWidth; el.classList.add("run"); };
    if (calm.matches) { $("#replay").hidden = true; return; }
    lanes.forEach((el) => {
      if (el.getBoundingClientRect().top > innerHeight) el.classList.add("wait");
      const io = new IntersectionObserver(([e]) => { if (e.isIntersecting) { io.disconnect(); run(el); } }, { threshold: 0.6 });
      io.observe(el);
    });
    $("#replay").addEventListener("click", () => lanes.forEach(run));
  }

  // ---------- one line per crate ----------
  function drawCards() {
    const lo = 0.17, hi = 60, W = 300;
    const X = (v) => 6 + ((W - 12) * (Math.log10(Math.min(Math.max(v, lo), hi)) - Math.log10(lo))) / (Math.log10(hi) - Math.log10(lo));
    const names = Object.keys(D.crates).filter((n) => rows.some((r) => r.crate === n));
    const order = [...new Set(names.map(crateGroup))];
    $("#cards").innerHTML = order
      .map((g) => `<h4 class="crate-group">${esc(g)}</h4>` + names.filter((n) => crateGroup(n) === g).map((n) => {
        const c = D.crates[n];
        const rs = rows.filter((r) => r.crate === n);
        const med = median(rs.map((r) => r.ratio));
        const dots = rs.map((r) => `<circle cx="${X(r.ratio).toFixed(1)}" cy="11" r="5" fill="${tierColor(r.ratio)}" stroke="var(--bg)"/>`).join("");
        return `<button type="button" class="crate" data-c="${esc(n)}">
          <span class="does">${esc(c.job)}<small>${esc(n)}</small></span>
          <span class="vs">against ${esc(c.replaces)}</span>
          <svg viewBox="0 0 ${W} 22" preserveAspectRatio="xMinYMid meet" aria-hidden="true"><path d="M0 11H${W}" stroke="var(--rule)"/><path d="M${X(1).toFixed(1)} 0V22" stroke="var(--ink)"/>${dots}</svg>
          <span class="med${med < 1 ? " fail" : ""}">${med >= 100 ? "100\u00d7+" : x2(med)}</span>
        </button>`;
      }).join(""))
      .join("");

    $("#cards").addEventListener("click", (e) => {
      const b = e.target.closest(".crate");
      if (b) openDetail(rows.filter((r) => r.crate === b.dataset.c).sort((a, z) => z.ratio - a.ratio)[0]);
    });
  }

  // ---------- nine jobs, one page ----------
  function wireJobs() {
    const stage = $("#stage"), list = $("#job-list");
    const jobs = [...list.querySelectorAll(".job")];
    const scenes = [...stage.querySelectorAll(".scene")];
    new ResizeObserver(([e]) => stage.style.setProperty("--s", e.contentRect.width / 680)).observe(stage);
    const play = (scene) => { scene.classList.remove("play"); void scene.offsetWidth; scene.classList.add("play"); };
    const show = (name, again) => {
      const was = list.querySelector(".job.on").dataset.job;
      if (was === name && !again) return;
      jobs.forEach((j) => {
        const on = j.dataset.job === name;
        j.classList.toggle("on", on);
        j.querySelector("button").setAttribute("aria-expanded", String(on));
      });
      scenes.forEach((s) => {
        const on = s.dataset.scene === name;
        s.classList.toggle("on", on);
        if (on) play(s);
        else s.classList.remove("play");
      });
    };
    list.addEventListener("click", (e) => {
      const b = e.target.closest("button");
      if (b) show(b.parentElement.dataset.job, true);
    });
    const io = new IntersectionObserver(([e]) => { if (e.isIntersecting) { io.disconnect(); play(stage.querySelector(".scene.on")); } }, { threshold: 0.5 });
    io.observe(stage);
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
  document.querySelectorAll(".view-switch button").forEach((btn) => {
    btn.addEventListener("click", () => {
      viewMode = btn.dataset.view;
      document
        .querySelectorAll(".view-switch button")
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
    $("#result-count").textContent = `${vis.length} ${vis.length === 1 ? "race" : "races"}, ${vis.filter((r) => r.ratio >= GOAL).length} of them at 1.5\u00d7 or more`;
    $("#race-legend").innerHTML = legend + `<span><i class="swatch before"></i>${esc(D.meta.before_label)}</span>`;
    drawChart(vis);
    drawTable(vis);
  }

  // Nothing matches: say so, and give a way back.
  function empty(box) {
    box.innerHTML = `<div class="empty-state"><p>No race matches this search.</p><button type="button" class="bracket-btn">[SHOW ALL RACES]</button></div>`;
    box.querySelector("button").addEventListener("click", () => {
      $("#search-input").value = searchQuery = "";
      $("#status-filter").value = statusFilter = "all";
      $("#group-chips .chip").click();
    });
  }

  function drawChart(vis) {
    const box = $("#race-chart");
    if (!vis.length) return empty(box);
    const lo = 0.17, hi = 60;
    const X = (v) => (100 * (Math.log10(Math.min(Math.max(v, lo), hi)) - Math.log10(lo))) / (Math.log10(hi) - Math.log10(lo));
    const one = X(1);
    const over = (r) => (r.ratio > hi ? " over" : "");
    const row = (r) => {
      const i = rows.indexOf(r), t = tier(r.ratio), x = X(r.ratio);
      const was = r.before != null && Math.abs(X(r.before) - x) > 0.7 ? `<i class="was" style="left:${X(r.before).toFixed(2)}%"></i>` : "";
      return `<button type="button" class="row ${t}${over(r)}" data-i="${i}" aria-label="${esc(r.crate)} ${esc(r.label)}: ${x2(r.ratio)}">` +
        `<span class="label">${esc(sortMode === "crate" ? r.label : r.crate + " " + r.label)}</span>` +
        `<span class="track"><i class="bar" style="left:${Math.min(one, x).toFixed(2)}%;width:${Math.max(0.4, Math.abs(x - one)).toFixed(2)}%"></i>${was}</span>` +
        `<span class="val">${x2(r.ratio)}</span></button>`;
    };
    const axis = `<div class="chart-axis" aria-hidden="true"><div>` +
      [[0.5, "half"], [1, "same speed"], [3, "3\u00d7"], [10, "10\u00d7"], [30, "30\u00d7"]].map(([v, n]) => `<i style="left:${X(v).toFixed(2)}%">${n}</i>`).join("") + `</div></div>`;
    let body;
    if (sortMode === "crate") {
      const names = Object.keys(D.crates).filter((n) => vis.some((r) => r.crate === n));
      body = names.map((n) => `<h2>${esc(D.crates[n].job)} <small>${esc(n)}, against ${esc(D.crates[n].replaces)}</small></h2>` +
        vis.filter((r) => r.crate === n).sort((a, b) => b.ratio - a.ratio).map(row).join("")).join("");
    } else body = vis.map(row).join("");
    box.style.setProperty("--one", one.toFixed(2) + "%");
    box.innerHTML = axis + body;
  }
  if ($("#race-chart")) {
    const box = $("#race-chart");
    const at = (e) => { const g = e.target.closest(".row"); return g && rows[+g.dataset.i]; };
    box.addEventListener("click", (e) => { const r = at(e); if (r) openDetail(r); });
    box.addEventListener("mousemove", (e) => { const r = at(e); if (r) showTip(e, raceTip(r)); else hideTip(); });
    box.addEventListener("mouseleave", hideTip);
  }

  function drawTable(vis) {
    if (!vis.length) return empty($("#race-table"));
    $("#race-table").innerHTML =
      `<table><thead><tr><th>Part</th><th>Race</th><th>Against</th><th class="num">pdfc</th><th class="num">The other</th><th class="num">${esc(D.meta.before_label)}</th><th class="num">Speed</th></tr></thead><tbody>` +
      vis
        .map((r) => {
          const i = rows.indexOf(r);
          const t = tier(r.ratio);
          const cls = t === "pass" ? "ratio-good" : t === "mid" ? "ratio-mid" : "ratio-bad";
          return `<tr data-i="${i}" tabindex="0"><td class="mono">${esc(r.crate)}</td><td class="mono">${esc(r.label)}</td><td class="muted mono">${esc(r.ref_lib)}</td><td class="num">${time(r.ours_us)}</td><td class="num">${time(r.ref_us)}</td><td class="num muted">${r.before != null ? x2(r.before) : "\u2013"}</td><td class="num ${cls}">${x2(r.ratio)}</td></tr>`;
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
    const bar = (label, us, cls) =>
      `<div class="barrow"><span>${esc(label)}</span><span><span class="fill ${cls}" style="width:${Math.max(0.6, (100 * us) / maxT)}%"></span></span><span class="val">${time(us)}</span></div>`;
    const t = tier(r.ratio);
    const others = rows.filter((o) => o.crate === r.crate).sort((a, b) => b.ratio - a.ratio);
    const benchCmd = `cargo bench --locked -p pdfc-bench --features industry-refs --bench ${r.bench}`;

    $("#detail-kicker").textContent = c.job || r.crate;
    let html = `<div class="detail">`;
    html += `<h3 id="detail-title">${esc(r.label)}</h3>`;
    html += `<div class="speed-row"><span class="speed${t === "fail" ? " fail" : ""}">${x2(r.ratio)}</span><span>the speed of ${esc(r.ref_lib)}</span></div>`;
    html += `<div class="bars">${bar(r.crate, r.ours_us, "ours")}${bar(r.ref_lib, r.ref_us, "")}</div>`;
    if (r.before != null) html += `<p>It was ${x2(r.before)} in ${esc(D.meta.before_label)}, on the same machine.</p>`;
    if (r.other_only) html += `<p>This race only ran on ${esc(D.meta.other.in_words)}, in ${esc(D.meta.other.when)}.</p>`;
    if (r.other != null) html += `<p>On ${esc(D.meta.other.in_words)} it is ${x2(r.other)}.</p>`;
    if (r.note) html += `<div class="callout"><h4>Note</h4><p>${esc(r.note)}</p></div>`;
    if (r.parked) html += `<div class="callout"><h4>Why under 1.5\u00d7</h4><p>${esc(r.parked)}</p></div>`;
    if (c.how) html += `<h4>What made it faster${c.how_on ? ` on ${esc(c.how_on)}` : ""}</h4><p>${esc(c.how)}</p>`;
    if (c.upstream) html += `<h4>${esc(c.upstream_name ? `Measured with ${c.upstream_name}, on ${c.upstream_on}` : "On its own tests")}</h4><p>${esc(c.upstream)}</p>`;
    if (others.length > 1) {
      html += `<h4>All ${others.length} races of ${esc(r.crate)}</h4><div class="siblings">` +
        others.map((o) => `<a href="#${encodeURIComponent(o.id)}" class="sib-link${o.id === r.id ? " active" : ""}" data-i="${rows.indexOf(o)}"><span>${esc(o.label)}</span><span>${x2(o.ratio)}</span></a>`).join("") +
        `</div>`;
    }
    const addCmd = `cargo add ${r.crate}`;
    html += `<div class="cmd"><code>${esc(addCmd)}</code><button type="button" class="bracket-btn" data-copy="${esc(addCmd)}">[COPY]</button></div>`;
    html += `<div class="cmd"><code>${esc(benchCmd).replace(/--[\w-]+/g, '<span class="nb">$&</span>')}</code><button type="button" class="bracket-btn" data-copy="${esc(benchCmd)}">[COPY]</button></div>`;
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
  // The film always starts by itself, silently, and can be paused.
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
      const me = { wanted: !calm.matches, near: false }; // with reduced motion the film waits for a press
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
          sound.setAttribute("aria-label", video.muted ? "Turn the sound on" : "Turn the sound off");
          if (!video.muted) start(0);
        });
      }
      new IntersectionObserver(([e]) => { me.near = e.isIntersecting; me.sync(); }, { rootMargin: "100px 0px" }).observe(video);
      label();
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
  if ($("#strips")) drawStrips();
  if ($("#stage")) wireJobs();
  if ($("#cards")) drawCards();
  if ($("#race-chart")) renderBenchmarks();
  wirePlayers();

  const hash = decodeURIComponent(location.hash.slice(1));
  const fromHash = rows.find((r) => r.id === hash);
  if (fromHash) openDetail(fromHash);
})();
