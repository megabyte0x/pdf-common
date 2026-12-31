// Theme switch, copy buttons and the small-screen menu for the docs pages.
(() => {
  "use strict";
  const root = document.documentElement;
  const btn = document.getElementById("theme-toggle");
  const label = () => { btn.textContent = root.dataset.theme === "dark" ? "[LIGHT]" : "[DARK]"; };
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
        setTimeout(() => { copy.textContent = "[COPY]"; }, 1200);
      } catch (_) {}
    });
    code.parentElement.prepend(copy);
  });
})();
