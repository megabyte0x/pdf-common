#!/usr/bin/env python3
"""Turn the public pages in docs/ into site/docs/ for pdfc.megabyte.sh.

Usage:
  python3 -m pip install markdown-it-py
  python3 scripts/build-docs.py            # write site/docs/
  python3 scripts/build-docs.py --check    # fail if site/docs/ is out of date

The site is deployed as it stands in the repo, so commit the result.
"""

import html
import os
import re
import sys
from pathlib import Path

from markdown_it import MarkdownIt

ROOT = Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"
OUT = ROOT / "site" / "docs"
REPO = "https://github.com/megabyte0x/pdf-common"

# (section, [(source in docs/, page name, menu title)])
PAGES = [
    ("Start", [("GETTING-STARTED.md", "index", "Get started")]),
    ("Guides", [
        ("EDITING.md", "edit-and-sign", "Edit, merge and sign"),
        ("READING.md", "reading", "Read and draw pages"),
        ("MEG-117.md", "create-and-convert", "Create, compress and convert"),
        ("ACCESSIBILITY.md", "accessibility", "Accessible PDF"),
    ]),
    ("Reference", [
        ("LIBRARY_MAP.md", "library-map", "Library map"),
        ("TIGERSTYLE.md", "limits", "Safety and limits"),
    ]),
    ("Benchmarks", [
        ("BENCHMARKS.md", "benchmarks", "In plain words"),
        ("benchmarks/RESULTS-x86.md", "results-intel", "Intel results"),
        ("benchmarks/RESULTS-mac.md", "results-apple", "Apple M2 Pro results"),
        ("benchmarks/engines.md", "results-engines", "PDF engine results"),
        ("benchmarks/UPSTREAM.md", "upstream", "On the references' own tests"),
        ("benchmarks/REFERENCES.md", "references", "What we race against"),
        ("WHY-PDF-COMMON.md", "why", "What the speed is worth"),
    ]),
]
SLUGS = {(DOCS / src).resolve(): slug for _, pages in PAGES for src, slug, _ in pages}
TITLES = {slug: title for _, pages in PAGES for _, slug, title in pages} | {"benchmarks": "Benchmarks, in plain words"}
# The heading in this file is a full machine description; the page moves it into its first line.
SHORT_TITLES = {"results-intel": "Intel Xeon results", "results-apple": "Apple M2 Pro results"}

THEME = """<script>
(() => {
  try {
    const saved = localStorage.getItem("pdfc-theme");
    const theme = saved === "dark" || saved === "light"
      ? saved
      : (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");
    document.documentElement.dataset.theme = theme;
    document.documentElement.style.colorScheme = theme;
  } catch (_) {}
})();
</script>"""

# The icon, bar and footer are the ones in races.html, so that every page has the same.
SHELL = (ROOT / "site/races.html").read_text(encoding="utf-8")


def shell(pattern):
    part = re.search(pattern, SHELL, re.S).group(0).replace(' aria-current="page"', "")
    part = re.sub(r'href="(?!https?:|#)', 'href="../', part)
    return part.replace('href="../docs/', 'href="')


NAV = shell(r'<nav class="topbar".*?</nav>').replace('<a class="keep" href="index.html"', '<a class="keep" href="index.html" aria-current="page"')
FOOT = shell(r'<footer class="site-footer">.*?</footer>')
ICON = re.search(r'<link rel="icon"[^\n]*', SHELL).group(0)


def anchor(text, used):
    base = re.sub(r"[^\w\- ]", "", text.lower()).strip().replace(" ", "-")
    slug, n = base, 1
    while slug in used:
        slug, n = f"{base}-{n}", n + 1
    used.add(slug)
    return slug


def link(href, source, images):
    """Point a link in a doc at the hosted page, or at GitHub when it isn't hosted."""
    if re.match(r"[a-z]+:", href) or href.startswith("#"):
        return href
    path, _, frag = href.partition("#")
    frag = f"#{frag}" if frag else ""
    target = Path(os.path.normpath(source.parent / path))
    if target == ROOT / "site/index.html":
        return "../index.html" + frag
    if target in SLUGS:
        return SLUGS[target] + ".html" + frag
    if not target.exists():
        raise SystemExit(f"{source.relative_to(ROOT)}: broken link {href}")
    if target.suffix == ".svg":
        images.add(target)
        return "img/" + target.name
    return f"{REPO}/blob/main/{target.relative_to(ROOT).as_posix()}{frag}"


def render(source, slug, images):
    md = MarkdownIt("commonmark", {"html": False}).enable(["table", "strikethrough"])
    tokens = md.parse(source.read_text(encoding="utf-8"))
    used, contents, title = set(), [], ""
    for i, token in enumerate(tokens):
        if token.type == "heading_open":
            inline = tokens[i + 1]
            text = "".join(c.content for c in inline.children if c.type in ("text", "code_inline"))
            token.attrSet("id", anchor(text, used))
            if token.tag == "h1":
                title = text
            elif token.tag == "h2":
                contents.append((token.attrGet("id"), text))
        children = token.children or []
        for k, child in enumerate(children):
            if child.type == "link_open":
                href = link(child.attrGet("href"), source, images)
                child.attrSet("href", href)
                # A link that only says a file name reads better with the page's title.
                name = href.split("#")[0].removesuffix(".html")
                if children[k + 1].content.endswith(".md") and name in TITLES:
                    children[k + 1].content = TITLES[name]
            elif child.type == "image":
                child.attrSet("src", link(child.attrGet("src"), source, images))
                child.attrSet("loading", "lazy")
    body = md.renderer.render(tokens, md.options, {})
    if slug in SHORT_TITLES:
        lead = re.sub(r"^Results on ", "", title)
        title = SHORT_TITLES[slug]
        body = re.sub(r"<h1[^>]*>.*?</h1>", f"<h1>{html.escape(title)}</h1>\n<p>{html.escape(lead)}.</p>", body, count=1, flags=re.S)
    body = body.replace("<table>", '<div class="doc-table"><table>').replace("</table>", "</table></div>")
    # Crate names in the group table lead to their API pages.
    if slug == "index":
        body = re.sub(r"<code>(pdfc-[a-z0-9]+)</code>(?=[^\n]*</td>)", r'<a href="https://docs.rs/\1"><code>\1</code></a>', body)
    return title, contents, body


def page(slug, title, contents, body, source):
    menu = ""
    for section, pages in PAGES:
        here = {slug: ' aria-current="page"'}
        items = "".join(f'<li><a href="{s}.html"{here.get(s, "")}>{html.escape(t)}</a></li>' for _, s, t in pages)
        menu += f"<p>{section}</p><ul>{items}</ul>"
    toc = "".join(f'<li><a href="#{a}">{html.escape(t)}</a></li>' for a, t in contents)
    toc = f'<nav class="doc-toc" aria-label="On this page"><p>On this page</p><ul>{toc}</ul></nav>' if len(contents) > 1 else ""
    return f"""<!doctype html>
<html lang="en" data-theme="light">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{html.escape(title)} · pdf-common docs</title>
{ICON}
{THEME}
<link rel="preload" href="../fonts/newsreader.woff2" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="../style.css">
</head>
<body class="docs">
<!-- Made by scripts/build-docs.py from {source}. Edit that file, not this one. -->
<a class="skip" href="#doc">Skip to the page</a>
{NAV}
<div class="wrap doc-layout">
  <details class="doc-menu" open><summary>All guides</summary><nav aria-label="Docs">{menu}</nav></details>
  <main class="doc-body" id="doc">
{body}
<p class="doc-source"><a href="{REPO}/blob/main/{source}">Edit this page on GitHub</a></p>
  </main>
  {toc}
</div>
{FOOT}
<script src="docs.js"></script>
</body>
</html>
"""


SCRIPT = """// Theme switch, copy buttons, the small-screen menu and the reading place for the docs pages.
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
    if (pre.classList.contains("one")) code.innerHTML = code.innerHTML.replace(/--[\\w-]+/g, (m) => `<span class="nb">${m}</span>`);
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
"""


def main():
    images, files = set(), {OUT / "docs.js": SCRIPT}
    for _, pages in PAGES:
        for src, slug, _ in pages:
            source = DOCS / src
            title, contents, body = render(source, slug, images)
            files[OUT / f"{slug}.html"] = page(slug, title, contents, body, source.relative_to(ROOT).as_posix())
    for image in images:
        files[OUT / "img" / image.name] = image.read_text(encoding="utf-8")

    have = {p for p in OUT.rglob("*") if p.is_file()} if OUT.exists() else set()
    if "--check" in sys.argv[1:]:
        stale = [p for p, text in files.items() if p not in have or p.read_text(encoding="utf-8") != text]
        stale += have - set(files)
        for p in stale:
            print(f"out of date: {p.relative_to(ROOT)}")
        sys.exit(1 if stale else 0)
    for path in have - set(files):
        path.unlink()
    for path, text in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    print(f"site/docs: {len(files)} files")


if __name__ == "__main__":
    main()
