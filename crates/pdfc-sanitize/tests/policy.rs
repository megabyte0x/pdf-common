//! The default policy and every configuration option, end to end.
#![allow(missing_docs, clippy::unwrap_used)]

use pdfc_sanitize::{Config, Sanitizer, sanitize};

fn with(config: Config, input: &str) -> String {
    Sanitizer::new(config).sanitize(input).unwrap()
}

#[test]
fn removes_scripts_and_handlers() {
    let cases = [
        ("<p onclick=x>a</p>", "<p>a</p>"),
        ("<script>alert(1)</script>b", "b"),
        ("<img src=x onerror=alert(1)>", "<img src=\"x\">"),
        (
            "<svg onload=alert(1)><circle r=1 /></svg>",
            "<svg><circle r=\"1\"></circle></svg>",
        ),
        ("<div><style>p{}</style>c</div>", "<div>c</div>"),
        ("<iframe src=x>y</iframe>z", "z"),
        ("<a href=x onmouseover=y>t</a>", "<a href=\"x\">t</a>"),
    ];
    for (input, expected) in cases {
        assert_eq!(sanitize(input).unwrap(), expected, "{input}");
    }
}

#[test]
fn filters_urls() {
    let cases = [
        ("<a href=\"javascript:alert(1)\">x</a>", "<a>x</a>"),
        ("<a href=\" JaVa&#x09;ScRiPt:alert(1)\">x</a>", "<a>x</a>"),
        ("<a href=\"&#106;avascript:x\">x</a>", "<a>x</a>"),
        ("<a href=\"vbscript:x\">x</a>", "<a>x</a>"),
        ("<a href=\"data:text/html,x\">x</a>", "<a>x</a>"),
        ("<a href=\"ftp://example.com/\">x</a>", "<a>x</a>"),
        (
            "<a href=\"https://example.com/?a=1&amp;b=2\">x</a>",
            "<a href=\"https://example.com/?a=1&amp;b=2\">x</a>",
        ),
        (
            "<a href=\"mailto:a@example.com\">x</a>",
            "<a href=\"mailto:a@example.com\">x</a>",
        ),
        ("<a href=\"tel:+1\">x</a>", "<a href=\"tel:+1\">x</a>"),
        ("<a href=\"/rel/path\">x</a>", "<a href=\"/rel/path\">x</a>"),
        (
            "<img src=\"data:image/png;base64,AAAA\">",
            "<img src=\"data:image/png;base64,AAAA\">",
        ),
        ("<a href=\"data:image/png;base64,AAAA\">x</a>", "<a>x</a>"),
        ("<img srcset=\"a.png 1x, javascript:x 2x\">", "<img>"),
        (
            "<img srcset=\"a.png 1x, b.png 2x\">",
            "<img srcset=\"a.png 1x, b.png 2x\">",
        ),
        (
            "<svg><a xlink:href=\"javascript:x\">t</a></svg>",
            "<svg><a>t</a></svg>",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(sanitize(input).unwrap(), expected, "{input}");
    }
}

#[test]
fn filters_inline_styles() {
    assert_eq!(
        sanitize("<p style=\"color: red\">x</p>").unwrap(),
        "<p style=\"color: red\">x</p>"
    );
    for style in [
        "width: expression(alert(1))",
        "background: url(javascript:alert(1))",
        "background: url('j\\61vascript:alert(1)')",
        "-moz-binding: url(x)",
        "behavior: url(x.htc)",
    ] {
        let input = format!("<p style=\"{style}\">x</p>");
        assert_eq!(sanitize(&input).unwrap(), "<p>x</p>", "{style}");
    }
}

#[test]
fn protects_against_dom_clobbering() {
    assert_eq!(
        sanitize("<form name=getElementById></form>").unwrap(),
        "<form></form>"
    );
    assert_eq!(
        sanitize("<img id=cookie src=x>").unwrap(),
        "<img src=\"x\">"
    );
    assert_eq!(
        sanitize("<p id=intro>x</p>").unwrap(),
        "<p id=\"intro\">x</p>"
    );
    let prefixed = with(
        Config {
            sanitize_named_props: true,
            ..Config::default()
        },
        "<p id=intro>x</p>",
    );
    assert_eq!(prefixed, "<p id=\"user-content-intro\">x</p>");
    let off = with(
        Config {
            sanitize_dom: false,
            ..Config::default()
        },
        "<img id=cookie src=x>",
    );
    assert_eq!(off, "<img id=\"cookie\" src=\"x\">");
}

#[test]
fn handles_hidden_and_template_content() {
    assert_eq!(sanitize("<template><p>x</p></template>y").unwrap(), "y");
    // A leading <noscript> opens in the head (scripting is off), so the <p>
    // lands in the body; its title holds a raw-text closer and goes.
    assert_eq!(
        sanitize("<noscript><p title=\"</noscript><img src=x onerror=a>\"></noscript>").unwrap(),
        "<p></p>"
    );
    assert_eq!(
        sanitize("<p>a<noscript><b>x</b></noscript></p>").unwrap(),
        "<p>a</p>"
    );
    assert_eq!(
        sanitize("<noembed><img src=x onerror=a></noembed>z").unwrap(),
        "z"
    );
    let kept = with(
        Config {
            add_tags: vec!["template".into()],
            ..Config::default()
        },
        "x<template><p onclick=x>a</p><script>b</script></template>",
    );
    assert_eq!(kept, "x<template><p>a</p></template>");
}

#[test]
fn keep_content_option() {
    assert_eq!(
        sanitize("<x-widget><b>bold</b></x-widget>").unwrap(),
        "<b>bold</b>"
    );
    let dropped = with(
        Config {
            keep_content: false,
            ..Config::default()
        },
        "<x-widget><b>bold</b></x-widget>c",
    );
    assert_eq!(dropped, "c");
}

#[test]
fn tag_and_attribute_options() {
    let config = Config {
        add_tags: vec!["x-card".into()],
        forbid_tags: vec!["b".into()],
        add_attributes: vec!["target".into()],
        forbid_attributes: vec!["title".into()],
        ..Config::default()
    };
    let out = with(
        config,
        "<x-card target=_blank title=t><b>x</b><i>y</i></x-card>",
    );
    assert_eq!(out, "<x-card target=\"_blank\">x<i>y</i></x-card>");
    // Event handlers can never be added back.
    let out = with(
        Config {
            add_attributes: vec!["onclick".into()],
            ..Config::default()
        },
        "<p onclick=x>a</p>",
    );
    assert_eq!(out, "<p>a</p>");
}

#[test]
fn data_and_aria_attribute_options() {
    let input = "<p data-id=\"7\" aria-label=\"l\" data-x\"y=\"1\">a</p>";
    assert_eq!(
        sanitize(input).unwrap(),
        "<p data-id=\"7\" aria-label=\"l\">a</p>"
    );
    let off = with(
        Config {
            allow_data_attributes: false,
            allow_aria_attributes: false,
            ..Config::default()
        },
        input,
    );
    assert_eq!(off, "<p>a</p>");
}

#[test]
fn protocol_options() {
    let input = "<a href=\"ftp://example.com/\">x</a><a href=\"javascript:y\">z</a>";
    let out = with(
        Config {
            allow_unknown_protocols: true,
            ..Config::default()
        },
        input,
    );
    assert_eq!(out, "<a href=\"ftp://example.com/\">x</a><a>z</a>");
    let out = with(
        Config {
            add_uri_schemes: vec!["ftp".into()],
            ..Config::default()
        },
        input,
    );
    assert_eq!(out, "<a href=\"ftp://example.com/\">x</a><a>z</a>");
}

#[test]
fn foreign_content_options() {
    let input = "<svg><circle r=1></circle></svg><math><mi>x</mi></math>";
    assert_eq!(
        sanitize(input).unwrap(),
        "<svg><circle r=\"1\"></circle></svg><math><mi>x</mi></math>"
    );
    // Disallowed svg and math go with their content.
    let out = with(
        Config {
            allow_svg: false,
            allow_mathml: false,
            ..Config::default()
        },
        input,
    );
    assert_eq!(out, "");
    // HTML elements inside SVG only where the parser could have put them.
    assert_eq!(
        sanitize("<svg><p>x</p></svg>").unwrap(),
        "<svg></svg><p>x</p>"
    );
    assert_eq!(
        sanitize("<svg><foreignObject><p>x</p></foreignObject></svg>").unwrap(),
        "<svg></svg>"
    );
}

#[test]
fn comment_option() {
    assert_eq!(sanitize("a<!-- c -->b").unwrap(), "ab");
    let out = with(
        Config {
            allow_comments: true,
            ..Config::default()
        },
        "a<!-- c -->b<!-- <img> -->",
    );
    assert_eq!(out, "a<!-- c -->b");
}

#[test]
fn document_options() {
    let whole = with(
        Config {
            whole_document: true,
            ..Config::default()
        },
        "<title>t</title><p>x",
    );
    assert_eq!(whole, "<html><head></head><body><p>x</p></body></html>");
    // By default a leading <style> moves to the head and is lost with it;
    // force_body keeps everything in the body.
    assert_eq!(
        sanitize("<meta charset=utf-8><p>x</p>").unwrap(),
        "<p>x</p>"
    );
    let forced = with(
        Config {
            force_body: true,
            add_tags: vec!["meta".into()],
            ..Config::default()
        },
        "<meta charset=utf-8><p>x</p>",
    );
    assert_eq!(forced, "<meta><p>x</p>");
}

#[test]
fn keeps_leading_whitespace_and_text() {
    assert_eq!(sanitize("  \n<p>x</p>").unwrap(), "  \n<p>x</p>");
    assert_eq!(sanitize("a &lt; b &amp; c").unwrap(), "a &lt; b &amp; c");
    assert_eq!(
        sanitize("<textarea><b>x</b></textarea>").unwrap(),
        "<textarea>&lt;b&gt;x&lt;/b&gt;</textarea>"
    );
    assert_eq!(sanitize("<pre>\n\nx</pre>").unwrap(), "<pre>\n\nx</pre>");
}

#[test]
fn output_is_stable_under_reparsing() {
    // The table inside a paragraph is legal only in quirks mode; the
    // output must be what a no-quirks innerHTML parse builds.
    assert_eq!(
        sanitize("<p><table><tr><td>x</table>").unwrap(),
        "<p></p><table><tbody><tr><td>x</td></tr></tbody></table><p></p>"
    );
    // Removing an element must not let its children reparse elsewhere.
    let out = sanitize("<p><object><div>x</div></object></p>").unwrap();
    assert_eq!(sanitize(&out).unwrap(), out);
    // Mutation-XSS classics.
    for input in [
        "<svg></p><style><a id=\"</style><img src=1 onerror=alert(1)>\">",
        "<math><mtext><table><mglyph><style><img src=x onerror=alert(1)>",
        "<form><math><mtext></form><form><mglyph><style></math><img src onerror=alert(1)>",
        "<svg><style><img src=x onerror=alert(1)></style></svg>",
    ] {
        let out = sanitize(input).unwrap();
        assert!(!out.contains("onerror"), "{input} -> {out}");
        assert_eq!(sanitize(&out).unwrap(), out, "{input}");
    }
}

#[test]
fn sanitizer_is_reusable_and_shareable() {
    let sanitizer = Sanitizer::default();
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let sanitizer = sanitizer.clone();
            std::thread::spawn(move || {
                sanitizer
                    .sanitize(&format!("<b onclick=x>{i}</b>"))
                    .unwrap()
            })
        })
        .collect();
    for (i, handle) in handles.into_iter().enumerate() {
        assert_eq!(handle.join().unwrap(), format!("<b>{i}</b>"));
    }
    assert!(!sanitizer.config().allow_unknown_protocols);
}
