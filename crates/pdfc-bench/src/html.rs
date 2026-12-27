//! Generated HTML inputs for the `pdfc-sanitize` benchmarks and parity tests.
//!
//! Nothing here is copied from a third-party corpus: the articles are built
//! from a small vocabulary, and the attack vectors are written for this crate
//! in the style of the public OWASP XSS filter-evasion cheat sheet.

use crate::Rng;

const WORDS: [&str; 24] = [
    "lorem",
    "ipsum",
    "dolor",
    "sit",
    "amet",
    "consectetur",
    "adipiscing",
    "elit",
    "sed",
    "do",
    "eiusmod",
    "tempor",
    "incididunt",
    "ut",
    "labore",
    "et",
    "dolore",
    "magna",
    "aliqua",
    "enim",
    "minim",
    "veniam",
    "quis",
    "nostrud",
];

fn words(rng: &mut Rng, out: &mut String, count: usize) {
    for i in 0..count {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(WORDS[(rng.next_u64() % WORDS.len() as u64) as usize]);
    }
}

fn paragraph(rng: &mut Rng, out: &mut String) {
    out.push_str("<p class=\"body-text\">");
    let pieces = 3 + rng.next_u64() % 4;
    for _ in 0..pieces {
        let n = 4 + (rng.next_u64() % 10) as usize;
        match rng.next_u64() % 6 {
            0 => {
                out.push_str("<a href=\"https://example.com/articles/");
                out.push_str(&(rng.next_u64() % 10_000).to_string());
                out.push_str("\" title=\"related\">");
                words(rng, out, n);
                out.push_str("</a>");
            }
            1 => {
                out.push_str("<strong>");
                words(rng, out, n);
                out.push_str("</strong>");
            }
            2 => {
                out.push_str("<em>");
                words(rng, out, n);
                out.push_str("</em> &amp; ");
            }
            3 => {
                out.push_str("<code>a &lt; b</code> ");
                words(rng, out, n);
            }
            _ => words(rng, out, n),
        }
        out.push_str(". ");
    }
    out.push_str("</p>\n");
}

fn block(rng: &mut Rng, out: &mut String, index: usize) {
    match index % 9 {
        0 => {
            out.push_str("<h2 id=\"section-");
            out.push_str(&index.to_string());
            out.push_str("\">");
            words(rng, out, 5);
            out.push_str("</h2>\n");
        }
        3 => {
            out.push_str("<ul>\n");
            for _ in 0..4 {
                out.push_str("  <li>");
                words(rng, out, 6);
                out.push_str("</li>\n");
            }
            out.push_str("</ul>\n");
        }
        5 => {
            out.push_str("<figure><img src=\"/media/img-");
            out.push_str(&index.to_string());
            out.push_str(".jpg\" alt=\"figure\" width=\"640\" height=\"480\" loading=\"lazy\">");
            out.push_str("<figcaption>");
            words(rng, out, 7);
            out.push_str("</figcaption></figure>\n");
        }
        7 => {
            out.push_str("<table class=\"data\"><thead><tr><th>Name</th><th>Value</th></tr></thead><tbody>\n");
            for row in 0..3 {
                out.push_str("<tr><td>");
                words(rng, out, 2);
                out.push_str("</td><td>");
                out.push_str(&(row * 17 + index).to_string());
                out.push_str("</td></tr>\n");
            }
            out.push_str("</tbody></table>\n");
        }
        8 => {
            out.push_str("<blockquote><p>");
            words(rng, out, 12);
            out.push_str("</p></blockquote>\n");
        }
        _ => paragraph(rng, out),
    }
}

/// A well-formed article of about `len` bytes: headings, paragraphs with
/// inline markup and links, lists, figures and tables.
#[must_use]
pub fn article_html(len: usize) -> String {
    let mut rng = Rng::new(0x5a17_17e5);
    let mut out = String::with_capacity(len + 1024);
    out.push_str("<article class=\"post\">\n<h1>");
    words(&mut rng, &mut out, 6);
    out.push_str("</h1>\n");
    let mut index = 0;
    while out.len() < len {
        block(&mut rng, &mut out, index);
        index += 1;
    }
    out.push_str("</article>\n");
    out
}

/// Hand-written attack vectors, one per entry. Each must come out of a
/// sanitizer with no script, no event handler and no dangerous URL.
#[must_use]
pub fn xss_vectors() -> Vec<&'static str> {
    vec![
        "<script>alert(1)</script>",
        "<SCRIPT SRC=//evil.example/x.js></SCRIPT>",
        "<img src=x onerror=alert(1)>",
        "<img src=\"x\" ONERROR=\"alert(1)\">",
        "<img src=x onerror\n=alert(1)>",
        "<img/src/onerror=alert(1)>",
        "<svg onload=alert(1)>",
        "<svg><script>alert(1)</script></svg>",
        "<svg><a xlink:href=\"javascript:alert(1)\"><text>x</text></a></svg>",
        "<svg><animate attributeName=href values=javascript:alert(1) /></svg>",
        "<svg><set attributeName=onload to=alert(1) /></svg>",
        "<svg><use href=\"data:image/svg+xml,<svg id='x' onload='alert(1)'/>#x\"/></svg>",
        "<math><mtext><table><mglyph><style><img src=x onerror=alert(1)>",
        "<math><mi xlink:href=\"javascript:alert(1)\">x</mi></math>",
        "<a href=\"javascript:alert(1)\">x</a>",
        "<a href=\"JaVaScRiPt:alert(1)\">x</a>",
        "<a href=\" javascript:alert(1)\">x</a>",
        "<a href=\"java\tscript:alert(1)\">x</a>",
        "<a href=\"java&#x09;script:alert(1)\">x</a>",
        "<a href=\"&#106;&#97;&#118;&#97;&#115;&#99;&#114;&#105;&#112;&#116;&#58;alert(1)\">x</a>",
        "<a href=\"&#x6A&#x61&#x76&#x61&#x73&#x63&#x72&#x69&#x70&#x74&#x3A;alert(1)\">x</a>",
        "<a href=\"javascript&colon;alert(1)\">x</a>",
        "<a href=\"vbscript:msgbox(1)\">x</a>",
        "<a href=\"data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==\">x</a>",
        "<img src=\"data:text/html,<script>alert(1)</script>\">",
        "<iframe src=\"javascript:alert(1)\"></iframe>",
        "<iframe srcdoc=\"<script>alert(1)</script>\"></iframe>",
        "<object data=\"javascript:alert(1)\"></object>",
        "<embed src=\"javascript:alert(1)\">",
        "<form action=\"javascript:alert(1)\"><button>x</button></form>",
        "<button formaction=\"javascript:alert(1)\">x</button>",
        "<input type=image src=x onerror=alert(1)>",
        "<body onload=alert(1)>",
        "<div style=\"background:url(javascript:alert(1))\">x</div>",
        "<div style=\"width:expression(alert(1))\">x</div>",
        "<div style=\"background:url(&quot;j\\61vascript:alert(1)&quot;)\">x</div>",
        "<style>@import 'javascript:alert(1)';</style>",
        "<link rel=stylesheet href=\"javascript:alert(1)\">",
        "<meta http-equiv=\"refresh\" content=\"0;url=javascript:alert(1)\">",
        "<base href=\"javascript:alert(1)//\">",
        "<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\">",
        "<noembed><img title=\"</noembed><img src=x onerror=alert(1)>\"></noembed>",
        "<template><script>alert(1)</script></template>",
        "<template><img src=x onerror=alert(1)></template>",
        "<textarea></textarea><script>alert(1)</script>",
        "<title><img src=x onerror=alert(1)></title>",
        "<xmp><img src=x onerror=alert(1)></xmp>",
        "<!--><img src=x onerror=alert(1)>-->",
        "<!-- --!><img src=x onerror=alert(1)> -->",
        "<![CDATA[<img src=x onerror=alert(1)>]]>",
        "<svg><![CDATA[</svg><img src=x onerror=alert(1)>]]></svg>",
        "<svg></p><style><a id=\"</style><img src=1 onerror=alert(1)>\">",
        "<svg><style><img src=x onerror=alert(1)></style></svg>",
        "<math><style><img src=x onerror=alert(1)></style></math>",
        "<form><math><mtext></form><form><mglyph><style></math><img src onerror=alert(1)>",
        "<svg><foreignObject><img src=x onerror=alert(1)></foreignObject></svg>",
        "<svg><desc><img src=x onerror=alert(1)></desc></svg>",
        "<math><annotation-xml encoding=\"text/html\"><img src=x onerror=alert(1)></annotation-xml></math>",
        "<table><td><img src=x onerror=alert(1)></table>",
        "<table><script>alert(1)</script></table>",
        "<select><script>alert(1)</script></select>",
        "<select><img src=x onerror=alert(1)></select>",
        "<b><i><script>alert(1)</script></b></i>",
        "<a href=x><b>x</a><img src=x onerror=alert(1)>",
        "<p id=\"cookie\">x</p><form name=\"getElementById\"></form>",
        "<img name=\"body\" src=\"x.png\">",
        "<a href=\"#\" target=\"_blank\" onclick=\"alert(1)\">x</a>",
        "<details open ontoggle=alert(1)>",
        "<video><source onerror=alert(1)></video>",
        "<audio src=x onerror=alert(1)>",
        "<marquee onstart=alert(1)>x</marquee>",
        "<isindex action=javascript:alert(1) type=image>",
        "<a href=\"\u{0}javascript:alert(1)\">x</a>",
        "<a href=\"\u{2028}javascript:alert(1)\">x</a>",
        "<a href=\"javascript\u{0}:alert(1)\">x</a>",
        "<img srcset=\"x.png 1x, javascript:alert(1) 2x\">",
        "<img src=\"x\" onerror=\"alert(1)\"",
        "<img src=x onerror=alert(1)//",
        "<scr<script>ipt>alert(1)</script>",
        "<<script>script>alert(1)<</script>/script>",
        "<plaintext><img src=x onerror=alert(1)>",
        "<frameset onload=alert(1)>",
        "<applet code=\"javascript:alert(1)\"></applet>",
        "<svg><a><rect width=10 height=10 /><animate attributeName=\"href\" to=\"javascript:alert(1)\"/></a></svg>",
        "<math href=\"javascript:alert(1)\">x</math>",
        "<math><maction actiontype=statusline xlink:href=\"javascript:alert(1)\">x</maction></math>",
        "<a href=\"javas&#99;ript:alert(1)\">x</a>",
        "<a href=\"&#0000106&#0000097&#0000118&#0000097&#0000115&#0000099&#0000114&#0000105&#0000112&#0000116&#0000058alert(1)\">x</a>",
        "<a href=\"jav&NewLine;ascript:alert(1)\">x</a>",
        "<a href=\"jav&Tab;ascript:alert(1)\">x</a>",
        "<a href=\"javascript&#58alert(1)\">x</a>",
        "<a href=\"data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=\">x</a>",
        "<keygen autofocus onfocus=alert(1)>",
        "<div onpointerover=\"alert(1)\">x</div>",
        "<p>x</p><svg><p><style><img src=x onerror=alert(1)></style>",
        "<noscript><style></noscript><img src=x onerror=alert(1)>",
        "<a id=\"location\" href=\"https://example.com\">x</a>",
    ]
}

const RESET: &str = "\"'>--></script></style></textarea></title></xmp></noscript></noembed>\
</iframe></template></select></table></svg></math>]]>";

/// About `len` bytes of attack markup: the vectors above, shuffled and
/// mutated (case changes, nesting, truncation), joined with benign text.
#[must_use]
pub fn hostile_html(len: usize) -> String {
    let vectors = xss_vectors();
    let mut rng = Rng::new(0x0bad_c0de);
    let mut out = String::with_capacity(len + 4096);
    // `<plaintext>` would turn the rest of the corpus into text, so it is
    // left out of the mix; after each vector a closer for every raw-text,
    // comment and foreign context brings the parser back to normal content.
    let vectors: Vec<&str> = vectors
        .into_iter()
        .filter(|v| !v.contains("plaintext"))
        .collect();
    while out.len() < len {
        let v = vectors[(rng.next_u64() % vectors.len() as u64) as usize];
        match rng.next_u64() % 5 {
            0 => out.push_str(&v.to_uppercase()),
            1 => {
                out.push_str("<div><span>");
                out.push_str(v);
                out.push_str("</span></div>");
            }
            2 => {
                let cut = (rng.next_u64() % v.len() as u64) as usize;
                let cut = (cut..=v.len())
                    .find(|&i| v.is_char_boundary(i))
                    .unwrap_or(v.len());
                out.push_str(&v[..cut]);
                out.push_str("\">");
            }
            _ => out.push_str(v),
        }
        out.push_str(RESET);
        out.push_str("<p>safe text &amp; more</p>\n");
    }
    out
}

/// Soup pieces on which html5ever departs from the specification.
pub const DEVIATING: [&str; 8] = [
    "<foreignObject>",
    "<desc>",
    "<mtext>",
    "<mi>",
    "<annotation-xml>",
    "<template>",
    "</template>",
    "<!doctype html>",
];

/// Random tag soup from a small alphabet of tags, text and stray markup,
/// for differential parsing tests. Without `full`, the pieces on which
/// html5ever is known to deviate from the specification (`template`, and
/// the SVG and `MathML` elements the parser treats as special), listed in
/// [`DEVIATING`], are left out.
#[must_use]
pub fn tag_soup(rng: &mut Rng, pieces: usize, full: bool) -> String {
    const PARTS: [&str; 96] = [
        "<p>",
        "</p>",
        "<b>",
        "</b>",
        "<i>",
        "</i>",
        "<a href=x>",
        "</a>",
        "<table>",
        "</table>",
        "<tr>",
        "</tr>",
        "<td>",
        "</td>",
        "<th>",
        "<caption>",
        "<div>",
        "</div>",
        "<li>",
        "<ul>",
        "</ul>",
        "<select>",
        "<option>",
        "</select>",
        "<svg>",
        "</svg>",
        "<math>",
        "<mtext>",
        "<foreignObject>",
        "<desc>",
        "<template>",
        "</template>",
        "<pre>\n",
        "<textarea>",
        "</textarea>",
        "<form>",
        "</form>",
        "<h1>",
        "<h2>",
        "</h1>",
        "<nobr>",
        "<font color=red>",
        "<br>",
        "</br>",
        "text",
        " ",
        "&amp;",
        "<!-- c -->",
        "<optgroup>",
        "</option>",
        "<hr>",
        "<input>",
        "<input type=hidden>",
        "<button>",
        "</button>",
        "<dd>",
        "<dt>",
        "<dl>",
        "<colgroup>",
        "<col>",
        "<tbody>",
        "</tbody>",
        "<thead>",
        "<body x=1>",
        "</body>",
        "<html y=2>",
        "</html>",
        "<head>",
        "<title>t</title>",
        "<style>s</style>",
        "<script>x</script>",
        "<noscript>",
        "</noscript>",
        "<xmp>x</xmp>",
        "<listing>\n",
        "<image>",
        "<ruby>",
        "<rt>",
        "<rp>",
        "<marquee>",
        "</marquee>",
        "<object>",
        "</object>",
        "<keygen>",
        "<frameset>",
        "<frame>",
        "<!doctype html>",
        "&notin;",
        "\0",
        "\r\n",
        "<mi>",
        "<annotation-xml>",
        "<span>",
        "</span>",
        "<em>",
        "<s>",
    ];
    let mut out = String::new();
    let mut added = 0;
    // Bounded: each round adds a piece or skips a filtered one.
    for _ in 0..pieces * 16 {
        if added == pieces {
            break;
        }
        let part = PARTS[(rng.next_u64() % PARTS.len() as u64) as usize];
        if !full && DEVIATING.contains(&part) {
            continue;
        }
        out.push_str(part);
        added += 1;
    }
    out
}
