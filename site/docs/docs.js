// Theme switch, copy buttons, the small-screen menu and the reading place for the docs pages.
(() => {
  "use strict";
  const root = document.documentElement;
  const btn = document.getElementById("theme-toggle");
  const label = () => {
    const dark = root.dataset.theme === "dark";
    btn.textContent = dark ? "[LIGHT]" : "[DARK]";
    btn.setAttribute("aria-label", dark ? "Switch to light colors" : "Switch to dark colors");
  };
  label();
  btn.addEventListener("click", () => {
    const next = root.dataset.theme === "dark" ? "light" : "dark";
    root.dataset.theme = next;
    root.style.colorScheme = next;
    label();
    try { localStorage.setItem("pdfc-theme", next); } catch (_) {}
  });

  if (matchMedia("(max-width: 960px)").matches) document.querySelector(".doc-menu").open = false;

  document.querySelectorAll("pre > code").forEach((code) => {
    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "bracket-btn";
    copy.textContent = "[COPY]";
    copy.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(code.textContent.trimEnd());
        copy.textContent = "[COPIED]";
        setTimeout(() => { copy.textContent = "[COPY]"; }, 1400);
      } catch (_) {}
    });
    const pre = code.parentElement, box = document.createElement("div");
    box.className = "code";
    pre.classList.toggle("one", !code.textContent.trimEnd().includes(String.fromCharCode(10)));
    if (pre.classList.contains("one")) code.innerHTML = code.innerHTML.replace(/--[\w-]+/g, (m) => `<span class="nb">${m}</span>`);
    pre.replaceWith(box);
    box.append(pre, copy);
  });

  // Mark the section being read in the list on the right.
  const links = [...document.querySelectorAll(".doc-toc a")];
  const heads = links.map((a) => document.getElementById(decodeURIComponent(a.hash.slice(1))));
  let queued = false;
  const mark = () => {
    queued = false;
    let at = -1;
    heads.forEach((h, i) => { if (h && h.getBoundingClientRect().top < 140) at = i; });
    links.forEach((a, i) => { if (i === at) a.setAttribute("aria-current", "true"); else a.removeAttribute("aria-current"); });
  };
  if (links.length) {
    addEventListener("scroll", () => { if (!queued) { queued = true; requestAnimationFrame(mark); } }, { passive: true });
    mark();
  }
})();
