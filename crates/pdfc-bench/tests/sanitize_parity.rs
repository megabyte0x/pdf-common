//! pdfc-sanitize against html5ever (tree construction) and ammonia
//! (sanitising).
//!
//! * Tree parity: our parser and html5ever build the same tree, in the
//!   html5lib test format, for hand-written tricky documents and random tag
//!   soup.
//! * Benign parity: on ordinary markup our output keeps the same text and
//!   the same safe elements and links as ammonia configured close to the
//!   default policy of the library pdfc-sanitize replaces. Known policy
//!   differences are listed on `ammonia_like_default_policy`.
//! * Attack corpus: every vector, sanitised, is reparsed by html5ever the
//!   way a browser assigns `innerHTML` (with scripting on and off) and must
//!   hold no script, no event handler and no dangerous URL; html5ever's
//!   tree must also equal ours, so the browser sees what we checked.
#![allow(
    missing_docs,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::doc_markdown
)]

use std::collections::BTreeSet;

use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{LocalName, ParseOpts, QualName, ns};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use pdfc_bench::Rng;
use pdfc_bench::html::{DEVIATING, article_html, hostile_html, tag_soup, xss_vectors};
use pdfc_sanitize::Limits;

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";

fn opts(scripting: bool) -> ParseOpts {
    ParseOpts {
        tree_builder: TreeBuilderOpts {
            scripting_enabled: scripting,
            ..TreeBuilderOpts::default()
        },
        ..ParseOpts::default()
    }
}

fn html5ever_document(input: &str) -> RcDom {
    html5ever::parse_document(RcDom::default(), opts(false)).one(input)
}

/// Parses `input` as `body.innerHTML = input` does.
fn html5ever_body_fragment(input: &str, scripting: bool) -> RcDom {
    let context = QualName::new(None, ns!(html), LocalName::from("body"));
    html5ever::parse_fragment(
        RcDom::default(),
        opts(scripting),
        context,
        Vec::new(),
        false,
    )
    .one(input)
}

fn kids(node: &Handle) -> Vec<Handle> {
    node.children.borrow().clone()
}

fn line(out: &mut String, depth: usize, text: &str) {
    out.push_str("| ");
    out.push_str(&"  ".repeat(depth));
    out.push_str(text);
    out.push('\n');
}

/// html5lib-format dump of `node`'s children, as `Dom::dump_tree` writes it.
fn dump_children(node: &Handle, depth: usize, out: &mut String) {
    for child in kids(node) {
        match &child.data {
            NodeData::Document | NodeData::ProcessingInstruction { .. } => {}
            NodeData::Doctype { name, .. } => line(out, depth, &format!("<!DOCTYPE {name}>")),
            NodeData::Text { contents } => line(out, depth, &format!("\"{}\"", contents.borrow())),
            NodeData::Comment { contents } => line(out, depth, &format!("<!-- {contents} -->")),
            NodeData::Element {
                name,
                attrs,
                template_contents,
                ..
            } => {
                let prefix = match &*name.ns {
                    SVG_NS => "svg ",
                    MATHML_NS => "math ",
                    _ => "",
                };
                line(out, depth, &format!("<{prefix}{}>", name.local));
                let mut list: Vec<String> = attrs
                    .borrow()
                    .iter()
                    .map(|a| {
                        let ns = match &*a.name.ns {
                            "http://www.w3.org/1999/xlink" => "xlink ",
                            "http://www.w3.org/XML/1998/namespace" => "xml ",
                            "http://www.w3.org/2000/xmlns/" => "xmlns ",
                            _ => "",
                        };
                        format!("{ns}{}=\"{}\"", a.name.local, a.value)
                    })
                    .collect();
                list.sort();
                for attr in list {
                    line(out, depth + 1, &attr);
                }
                if let Some(contents) = &*template_contents.borrow() {
                    line(out, depth + 1, "content");
                    dump_children(contents, depth + 2, out);
                }
                dump_children(&child, depth + 1, out);
            }
        }
    }
}

fn html5ever_dump(input: &str) -> String {
    let dom = html5ever_document(input);
    let mut out = String::new();
    dump_children(&dom.document, 0, &mut out);
    out
}

fn our_dump(input: &str) -> String {
    pdfc_sanitize::parse_document(input, &Limits::default())
        .expect("parse")
        .dump_tree()
}

/// Documents that exercise the tree-construction corner cases.
fn tricky_documents() -> Vec<String> {
    let fixed = [
        "",
        "<!DOCTYPE html><p>x",
        "<!doctype html public \"-//W3C//DTD HTML 4.01 Transitional//EN\"><p><table>",
        "<p><table><tr><td>a</table>",
        "<b><i>x</b>y</i>z",
        "<a href=1><p>x<a href=2>y</a>z</p>",
        "<b>1<p>2</b>3</p>",
        "<b><b><b><b>x</b></b></b></b><p>y",
        "<p><b class=x><b class=x><b class=x><b class=x>x</p>y",
        "<table><tr><td>a<td>b<tr><td>c</table>",
        "<table>x<tr>y<td>z</td>w</tr></table>",
        "<table><caption>c<table></table></caption><colgroup><col></table>",
        "<table><form><input type=hidden><tr></table>",
        "<table><tbody><select><option>x</select></tbody></table>",
        "<select><option>a<optgroup><option>b</select>",
        "<select><input>x",
        "<ul><li>a<li>b<ul><li>c</ul></ul>",
        "<dl><dt>a<dd>b<dt>c</dl>",
        "<h1>a<h2>b</h1>c",
        "<pre>\n\nx</pre><listing>\ny</listing><textarea>\nz</textarea>",
        "<svg><circle r=1 /><foreignObject><p>x</p></foreignObject><desc><b>y</b></desc></svg>",
        "<svg viewbox=\"0 0 1 1\"><clippath><path d=\"\"/></clippath><feGaussianBlur/></svg>",
        "<svg><a xlink:href=\"#x\" xml:lang=en xmlns:xlink=\"http://www.w3.org/1999/xlink\"/></svg>",
        "<math><mi>x</mi><mtext><b>t</b></mtext><annotation-xml encoding=text/html><p>q</p></annotation-xml></math>",
        "<math><mtext><table><mglyph><style><img src=x></style>",
        "<svg><p>breaks out</p>",
        "<svg><font color=red>x</font></svg>",
        "<svg><![CDATA[a<b]]></svg><![CDATA[c]]>",
        "<template><tr><td>x</td></tr></template><template><col></template>",
        "<table><template><td>x</td></template></table>",
        "<head><template><p>x</template></head><body>",
        "<title>a<b></title><style>p{}</style><script>if(a<b)x</script>",
        "<noscript><p>x</p></noscript>",
        "<frameset><frame></frameset>",
        "<body a=1><body b=2>x</body><html c=3>",
        "<form><form><input></form>x</form>",
        "<button><button>x</button>",
        "<nobr>a<nobr>b</nobr>",
        "<ruby>a<rb>b<rt>c<rp>d</ruby>",
        "<image src=x><isindex><keygen>",
        "<!-- a --><!--> b --><!-- c --!> d <!---->",
        "<?php x ?><!x>",
        "a&amp;b&lt;&notit;&notin;&#x41;&#65;&#x110000;&#128;&#0;&ampx",
        "<a title=\"&notit;\" href=\"?a=1&lang=2&amp=3\">x</a>",
        "<p>\0x\r\ny\rz</p>",
        "<div><p>a</div>b</p>",
        "</p></br></x>",
        "<marquee><p>x</marquee>",
        "<object><p>x</object>",
        "<plaintext><b>x",
        "<xmp><b></xmp><iframe><b></iframe><noembed><b></noembed>",
        "<table><td><svg><desc><td>x",
        "<p><svg><foreignObject><p>x</p></foreignObject></svg></p>",
        "<math><mo>x<svg><desc>y",
        "<a><table><a>x</a></table>",
        "<table><a>1<td>2</td></a></table>",
        "<div><table><tr><td><div></table>x",
        "<html><head></head>  <body>x</body>  </html>  <!--y-->",
        "<script><!--<script></script>--></script>x",
        "<template><template><p>x</template>y</template>",
    ];
    let mut out: Vec<String> = fixed.iter().map(|s| (*s).to_owned()).collect();
    out.extend(xss_vectors().iter().map(|s| (*s).to_owned()));
    out.push(article_html(8_000));
    out
}

#[test]
fn tree_construction_matches_html5ever() {
    for input in tricky_documents() {
        assert_eq!(our_dump(&input), html5ever_dump(&input), "input {input:?}");
    }
}

#[test]
#[ignore = "debugging aid"]
fn minimise() {
    let input = std::env::var("SOUP").unwrap();
    let mut parts: Vec<String> = Vec::new();
    let mut rest = input.as_str();
    while !rest.is_empty() {
        let end = if rest.starts_with('<') {
            rest.find('>').map_or(rest.len(), |i| i + 1)
        } else {
            rest.find('<').unwrap_or(rest.len())
        };
        parts.push(rest[..end].to_owned());
        rest = &rest[end..];
    }
    let differs = |p: &[String]| {
        let s = p.concat();
        our_dump(&s) != html5ever_dump(&s)
    };
    assert!(differs(&parts));
    let mut i = 0;
    while i < parts.len() {
        let mut trial = parts.clone();
        trial.remove(i);
        if differs(&trial) {
            parts = trial;
        } else {
            i += 1;
        }
    }
    let s = parts.concat();
    panic!(
        "{s}\nours\n{}\nhtml5ever\n{}",
        our_dump(&s),
        html5ever_dump(&s)
    );
}

#[test]
fn random_tag_soup_matches_html5ever() {
    let mut rng = Rng::new(0x7a65_5011);
    for _ in 0..5000 {
        let pieces = 1 + (rng.next_u64() % 60) as usize;
        let input = tag_soup(&mut rng, pieces, false);
        assert_eq!(our_dump(&input), html5ever_dump(&input), "input {input:?}");
    }
}

/// Where html5ever 0.40 departs from the specification, and we follow the
/// specification:
///
/// * Its "special" set leaves out the SVG and MathML members (section
///   13.2.4.2: `foreignObject`, `desc`, `title`, `mi` to `mtext`,
///   `annotation-xml`), so its `li`/`dd`/`dt` loop, "any other end tag"
///   and adoption agency walk past them.
/// * Its "in table" rule for character tokens leaves `template` out of the
///   list of current nodes that start "in table text", so it reconstructs
///   formatting elements for whitespace in template contents.
/// * A stray DOCTYPE token does not end "in table text" in html5ever, so
///   pending whitespace is fostered along with the text after it.
///
/// Random soup including those pieces may differ only on inputs that
/// contain them.
#[test]
fn soup_differs_only_where_html5ever_deviates() {
    let ours = our_dump("<li><svg><desc><li>");
    assert!(
        ours.ends_with("|         <svg desc>\n|           <li>\n"),
        "{ours}"
    );
    let ours = our_dump("<template><tr><b></tr> <tr>");
    assert!(ours.contains("|         <b>\n|         \" \"\n"), "{ours}");
    let ours = our_dump("<table> <!doctype html>x");
    assert!(
        ours.ends_with("|     \"x\"\n|     <table>\n|       \" \"\n"),
        "{ours}"
    );
    let mut rng = Rng::new(0x051e_c1a1);
    let mut differing = 0;
    for _ in 0..2000 {
        let pieces = 1 + (rng.next_u64() % 40) as usize;
        let input = tag_soup(&mut rng, pieces, true);
        if our_dump(&input) != html5ever_dump(&input) {
            assert!(
                DEVIATING.iter().any(|t| input.contains(t)),
                "input {input:?}"
            );
            differing += 1;
        }
    }
    assert!(differing < 600, "{differing} of 2000 differ");
}

// ---------------------------------------------------------------------------
// Benign corpus against ammonia.

/// Elements both policies keep.
const SHARED_TAGS: [&str; 44] = [
    "a",
    "abbr",
    "b",
    "bdi",
    "bdo",
    "blockquote",
    "br",
    "caption",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "ol",
    "p",
    "pre",
    "q",
    "s",
    "small",
    "span",
    "strong",
    "sub",
    "sup",
    "table",
];
const SHARED_TABLE_TAGS: [&str; 6] = ["tbody", "td", "tfoot", "th", "thead", "tr"];

/// ammonia set up close to the default policy of the library
/// pdfc-sanitize replaces. Differences that remain, by design:
///
/// * ammonia parses a fragment in a body context; we parse a whole
///   document (quirks mode without a doctype), as `DOMParser` does, so
///   `<p><table>` keeps the table inside the paragraph until our stability
///   pass moves it. The benign corpus avoids that shape.
/// * ammonia drops all SVG and MathML; we keep the safe subset.
/// * ammonia keeps no `style`; we keep inline styles that pass our checks.
/// * ammonia allows fewer attributes (no `loading`, `aria-*`, `data-*`).
fn ammonia_like_default_policy() -> ammonia::Builder<'static> {
    let mut builder = ammonia::Builder::default();
    builder
        .link_rel(None)
        .url_schemes(["http", "https", "mailto", "tel"].into_iter().collect())
        .add_generic_attributes(["class", "id", "dir"])
        .add_tags(SHARED_TAGS)
        .add_tags(SHARED_TABLE_TAGS)
        .strip_comments(true);
    builder
}

/// The text, the kept shared elements and their link targets, in order.
fn summary(html: &str) -> (String, Vec<String>) {
    let dom = html5ever_body_fragment(html, false);
    let mut text = String::new();
    let mut elements = Vec::new();
    let shared: BTreeSet<&str> = SHARED_TAGS
        .iter()
        .chain(&SHARED_TABLE_TAGS)
        .copied()
        .collect();
    let mut stack = vec![dom.document.clone()];
    while let Some(node) = stack.pop() {
        match &node.data {
            NodeData::Text { contents } => text.push_str(&contents.borrow()),
            NodeData::Element { name, attrs, .. } if shared.contains(&*name.local) => {
                let mut entry = name.local.to_string();
                for attr in attrs.borrow().iter() {
                    if matches!(&*attr.name.local, "href" | "src" | "alt" | "title") {
                        entry = format!("{entry} {}={}", attr.name.local, attr.value);
                    }
                }
                elements.push(entry);
            }
            _ => {}
        }
        let children = kids(&node);
        stack.extend(children.into_iter().rev());
    }
    (text, elements)
}

fn benign_documents() -> Vec<String> {
    let fixed = [
        "<p>Hello <b>world</b> &amp; <i>friends</i>.</p>",
        "<p>Unclosed <b>bold <i>both</b> italic</i> plain",
        "<ul><li>one<li>two<ol><li>three</ol></ul>",
        "<dl><dt>term<dd>definition</dl>",
        "<table><thead><tr><th>h</th></tr></thead><tr><td>1<td>2</table>",
        "<blockquote cite=\"https://example.com/q\">quote <q>inner</q></blockquote>",
        "<pre><code>fn main() {\n    x &lt; y\n}</code></pre>",
        "<p>Link to <a href=\"https://example.com/a?b=c&amp;d=e\" title=\"t\">site</a> and \
         <a href=\"mailto:someone@example.com\">mail</a> and <a href=\"/relative/path\">rel</a>.</p>",
        "<figure><img src=\"/img.png\" alt=\"pic\"><figcaption>cap</figcaption></figure>",
        "<h1>Title</h1><h2>Sub</h2><p>x<sub>2</sub> y<sup>3</sup> <small>s</small></p><hr>",
        "<div class=\"wrap\" id=\"main-content\"><span dir=\"rtl\">x</span></div>",
        "<p>Entities: &copy; &eacute; &#8212; &nbsp; &lt;tag&gt;</p>",
        "<p>a<br>b<br/>c</p>",
        "<del>old</del><ins>new</ins><abbr title=\"abbreviation\">abbr</abbr><kbd>Ctrl</kbd>",
        "<div><p>para one<p>para two</div>",
        "<a href=\"https://example.com\"><strong>bold link</strong></a>",
    ];
    let mut out: Vec<String> = fixed.iter().map(|s| (*s).to_owned()).collect();
    out.push(article_html(30_000));
    out
}

#[test]
fn benign_output_keeps_ammonias_text_and_structure() {
    let ours = pdfc_sanitize::Sanitizer::default();
    let reference = ammonia_like_default_policy();
    for input in benign_documents() {
        let a = ours.sanitize(&input).expect("sanitize");
        let b = reference.clean(&input).to_string();
        assert_eq!(
            summary(&a),
            summary(&b),
            "input {input:?}\nours {a}\nammonia {b}"
        );
    }
}

// ---------------------------------------------------------------------------
// Attack corpus.

fn compact_url(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .flat_map(char::to_lowercase)
        .collect()
}

fn url_is_dangerous(element: &str, attr: &str, value: &str) -> bool {
    let compact = compact_url(value);
    let candidates: Vec<&str> = if attr == "srcset" {
        compact.split(',').collect()
    } else {
        vec![compact.as_str()]
    };
    candidates.iter().any(|url| {
        url.starts_with("javascript:")
            || url.starts_with("vbscript:")
            || (url.starts_with("data:")
                && !(matches!(element, "img" | "source" | "image" | "feimage" | "video")
                    && url.starts_with("data:image/")))
    })
}

const URL_ATTRS: [&str; 12] = [
    "href",
    "src",
    "srcset",
    "action",
    "formaction",
    "data",
    "poster",
    "background",
    "xlink:href",
    "codebase",
    "cite",
    "lowsrc",
];

/// Every reason `html` (as a browser parses it into a body) is unsafe.
fn problems(html: &str, scripting: bool) -> Vec<String> {
    let dom = html5ever_body_fragment(html, scripting);
    let mut found = Vec::new();
    let mut stack = vec![dom.document.clone()];
    while let Some(node) = stack.pop() {
        if let NodeData::Element {
            name,
            attrs,
            template_contents,
            ..
        } = &node.data
        {
            let local = name.local.to_string().to_ascii_lowercase();
            if matches!(
                local.as_str(),
                "script" | "iframe" | "object" | "embed" | "base" | "meta" | "link" | "frame"
            ) {
                found.push(format!("element {local}"));
            }
            for attr in attrs.borrow().iter() {
                let attr_name = attr.name.local.to_string().to_ascii_lowercase();
                if attr_name.starts_with("on") {
                    found.push(format!("handler {attr_name}"));
                }
                if URL_ATTRS.contains(&attr_name.as_str())
                    && url_is_dangerous(&local, &attr_name, &attr.value)
                {
                    found.push(format!("url {attr_name}={}", attr.value));
                }
                if attr_name == "style" {
                    let css = compact_url(&attr.value);
                    if css.contains("javascript:")
                        || css.contains("expression(")
                        || css.contains("@import")
                    {
                        found.push(format!("style {}", attr.value));
                    }
                }
            }
            if let Some(contents) = &*template_contents.borrow() {
                stack.push(contents.clone());
            }
        }
        stack.extend(kids(&node));
    }
    found
}

fn body_fragment_dump(html: &str) -> String {
    let dom = html5ever_body_fragment(html, false);
    let mut out = String::new();
    // Document > html > children.
    for root in kids(&dom.document) {
        dump_children(&root, 0, &mut out);
    }
    out
}

fn our_body_fragment_dump(html: &str) -> String {
    let dom = pdfc_sanitize::parse_fragment(html, &Limits::default()).expect("parse");
    let full = dom.dump_tree();
    // Our fragment lives in html > body; keep the body's subtree, outdented.
    let mut out = String::new();
    let mut in_body = false;
    for line in full.lines() {
        if line == "|   <body>" {
            in_body = true;
            continue;
        }
        if !in_body {
            continue;
        }
        match line.strip_prefix("|     ") {
            Some(rest) => {
                out.push_str("| ");
                out.push_str(rest);
            }
            // A sibling of the body ends it; other lines continue text.
            None if line.starts_with("| ") => break,
            None => out.push_str(line),
        }
        out.push('\n');
    }
    out
}

fn attack_inputs() -> Vec<String> {
    let mut inputs: Vec<String> = xss_vectors().iter().map(|s| (*s).to_owned()).collect();
    // Vectors nested in every context a browser treats differently.
    let wrappers = [
        ("<table><tr><td>", ""),
        ("<svg>", ""),
        ("<math><mtext>", ""),
        ("<select>", ""),
        ("<template>", ""),
        ("<p><b><i>", "</b>"),
        ("<svg><foreignObject>", ""),
        ("<math><annotation-xml encoding=text/html>", ""),
    ];
    for vector in xss_vectors() {
        for (open, close) in wrappers {
            inputs.push(format!("{open}{vector}{close}"));
        }
    }
    let hostile = hostile_html(200_000);
    let mut start = 0;
    while start < hostile.len() {
        let mut end = (start + 4096).min(hostile.len());
        while !hostile.is_char_boundary(end) {
            end += 1;
        }
        inputs.push(hostile[start..end].to_owned());
        start = end;
    }
    inputs
}

#[test]
fn attack_corpus_is_neutralised_and_parses_as_we_checked() {
    let sanitizer = pdfc_sanitize::Sanitizer::default();
    for input in attack_inputs() {
        let out = sanitizer.sanitize(&input).expect("sanitize");
        for scripting in [false, true] {
            let issues = problems(&out, scripting);
            assert!(
                issues.is_empty(),
                "input {input:?}\noutput {out:?}\nscripting {scripting}: {issues:?}"
            );
        }
        assert_eq!(
            our_body_fragment_dump(&out),
            body_fragment_dump(&out),
            "input {input:?}\noutput {out:?}"
        );
        // Sanitising is idempotent.
        assert_eq!(
            sanitizer.sanitize(&out).expect("sanitize"),
            out,
            "input {input:?}"
        );
    }
}

#[test]
fn attack_corpus_is_safe_under_a_permissive_config() {
    let sanitizer = pdfc_sanitize::Sanitizer::new(pdfc_sanitize::Config {
        allow_comments: true,
        keep_content: false,
        allow_unknown_protocols: true,
        sanitize_named_props: true,
        ..pdfc_sanitize::Config::default()
    });
    for input in attack_inputs() {
        let out = sanitizer.sanitize(&input).expect("sanitize");
        for scripting in [false, true] {
            let issues = problems(&out, scripting);
            assert!(
                issues.is_empty(),
                "input {input:?}\noutput {out:?}: {issues:?}"
            );
        }
    }
}
