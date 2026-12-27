//! Truncated, random and hostile inputs: no panics, bounded work, limits
//! reported as errors.
#![allow(missing_docs, clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use pdfc_sanitize::{Config, Limits, SanitizeError, Sanitizer, parse_document, sanitize};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const SEEDS: [&str; 16] = [
    "<!DOCTYPE html><html><head><title>t</title></head><body><p class=a>x</p></body></html>",
    "<table><caption>c</caption><tr><td>a<td>b<tr><th>c</table>",
    "<svg viewBox=\"0 0 1 1\"><a xlink:href=#x><text>t</text></a><foreignObject><p>h</p></foreignObject></svg>",
    "<math><mi>x</mi><mtext><b>t</b></mtext><annotation-xml encoding=text/html><p>q</annotation-xml></math>",
    "<b><i>x</b>y</i><a href=1><p>z<a href=2>w</a></p>",
    "<template><tr><td>x</td></tr></template><select><option>a<optgroup><option>b</select>",
    "<!-- comment --><![CDATA[x]]><?pi?><!bogus>",
    "<script>if (a < b) { x(\"</scr\" + \"ipt>\") }</script><style>p { color: red }</style>",
    "<textarea>\n<b>&amp;</textarea><title>&lt;</title><xmp><b></xmp><plaintext><b>",
    "<a href=\"&#x6A;avascript&#58;x\" title='&notit; &notin; &#x110000; &#0;'>q</a>",
    "<p>\r\n\0\u{FEFF}\u{2028}x</p>",
    "<form><input name=a><button formaction=b>c</button></form><form><form>",
    "<frameset><frame></frameset><noframes><p>x</noframes>",
    "<ul><li>a<li>b<dl><dt>c<dd>d</dl></ul><h1>e<h2>f</h1>",
    "<img srcset=\"a 1x, b 2x\" src=data:image/png;base64,AA style=\"background:url(x)\">",
    "<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\"></noscript>",
];

/// Every prefix of every seed, cut at each character boundary.
#[test]
fn truncated_inputs_never_panic() {
    let sanitizer = Sanitizer::default();
    for seed in SEEDS {
        for (index, _) in seed.char_indices().chain([(seed.len(), ' ')]) {
            let prefix = &seed[..index];
            let out = sanitizer.sanitize(prefix).expect("sanitize");
            assert!(
                !out.contains("onerror") && !out.contains("javascript:"),
                "{prefix:?}"
            );
            parse_document(prefix, &Limits::default()).expect("parse");
        }
    }
}

/// Random splices of the seeds and random bytes.
#[test]
fn random_inputs_never_panic() {
    let sanitizer = Sanitizer::default();
    let permissive = Sanitizer::new(Config {
        allow_comments: true,
        keep_content: false,
        whole_document: true,
        add_tags: vec!["template".into(), "style".into(), "x-y".into()],
        ..Config::default()
    });
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for _ in 0..3000 {
        let mut input = String::new();
        for _ in 0..=rng.below(6) {
            let seed = SEEDS[rng.below(SEEDS.len())];
            let start = rng.below(seed.len());
            let end = start + rng.below(seed.len() - start + 1);
            if seed.is_char_boundary(start) && seed.is_char_boundary(end) {
                input.push_str(&seed[start..end]);
            }
            if rng.below(4) == 0 {
                let bytes: Vec<u8> = (0..rng.below(24)).map(|_| rng.next() as u8).collect();
                input.push_str(&String::from_utf8_lossy(&bytes));
            }
        }
        let out = sanitizer.sanitize(&input).expect("sanitize");
        assert_eq!(
            sanitizer.sanitize(&out).expect("again"),
            out,
            "not idempotent for {input:?}"
        );
        permissive.sanitize(&input).expect("permissive");
    }
}

fn timed<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = f();
    // Generous: debug builds on a busy machine. Catches quadratic blowups.
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{label} took {:?}",
        start.elapsed()
    );
    value
}

#[test]
fn deep_nesting_is_bounded() {
    let input = "<div>".repeat(50_000);
    let out = timed("divs", || sanitize(&input).expect("sanitize"));
    assert!(out.len() > 50_000);
    // Past the depth limit content continues as siblings, and the result
    // is still a fixed point (no fallback to plain text).
    let input = "<div>x".repeat(2_000);
    let out = timed("deep text", || sanitize(&input).expect("sanitize"));
    assert!(out.starts_with("<div>x<div>x") && out.matches('x').count() == 2_000);
    assert_eq!(sanitize(&out).expect("again"), out);
    let input = "<b><i><u><s><em>".repeat(20_000);
    timed("formatting", || sanitize(&input).expect("sanitize"));
    let input = "<table><tr><td>".repeat(20_000);
    timed("tables", || sanitize(&input).expect("sanitize"));
    let input = "<svg><foreignObject>".repeat(20_000);
    timed("foreign", || sanitize(&input).expect("sanitize"));
    let input = "<template>".repeat(50_000);
    timed("templates", || sanitize(&input).expect("sanitize"));
}

#[test]
fn adversarial_formatting_is_bounded() {
    // Many distinct formatting elements, then paragraphs that each
    // reconstruct them, then links that each search the list.
    let mut input = String::new();
    for i in 0..5_000 {
        input.push_str("<b id=b");
        input.push_str(&i.to_string());
        input.push('>');
    }
    for _ in 0..200 {
        input.push_str("</p><p>x<a>y");
    }
    let result = timed("reconstruction", || sanitize(&input));
    assert!(
        matches!(result, Ok(_) | Err(SanitizeError::TooManyNodes)),
        "{result:?}"
    );
    let input = "<a>x".repeat(100_000);
    timed("links", || sanitize(&input).expect("sanitize"));
    let input = "<b>1<p>2</b>3</p>".repeat(20_000);
    timed("adoption", || sanitize(&input).expect("sanitize"));
    let input = format!("<table>{}", "<b>x".repeat(50_000));
    timed("fostering", || sanitize(&input).expect("sanitize"));
}

#[test]
fn hostile_tokens_are_bounded() {
    let cases = [
        "&".repeat(200_000),
        "&#".repeat(100_000),
        "&#x99999999999999999999999;".repeat(5_000),
        "&notit".repeat(50_000),
        "<!--".repeat(50_000),
        "</".repeat(100_000),
        "<a ".repeat(50_000),
        format!("<p {}>", "a=1 ".repeat(1000)),
        "<script><!--<script>".repeat(20_000),
        "<svg><![CDATA[".repeat(20_000),
        "\0".repeat(100_000),
    ];
    for input in cases {
        timed(&input[..input.len().min(20)], || {
            sanitize(&input).expect("sanitize")
        });
    }
}

#[test]
fn limits_are_errors() {
    let tiny = Limits {
        input_bytes_max: 16,
        ..Limits::default()
    };
    let sanitizer = Sanitizer::new(Config {
        limits: tiny,
        ..Config::default()
    });
    assert_eq!(
        sanitizer.sanitize("<p>0123456789abcdef</p>"),
        Err(SanitizeError::InputTooLarge)
    );

    let nodes = Limits {
        nodes_max: 100,
        ..Limits::default()
    };
    let sanitizer = Sanitizer::new(Config {
        limits: nodes,
        ..Config::default()
    });
    assert_eq!(
        sanitizer.sanitize(&"<i>x</i>".repeat(200)),
        Err(SanitizeError::TooManyNodes)
    );
    assert!(sanitizer.sanitize("<i>x</i>").is_ok());

    let attrs = Limits {
        attributes_per_element_max: 4,
        ..Limits::default()
    };
    let sanitizer = Sanitizer::new(Config {
        limits: attrs,
        ..Config::default()
    });
    assert_eq!(
        sanitizer.sanitize("<p a b c d e>"),
        Err(SanitizeError::TooManyAttributes)
    );
    assert!(sanitizer.sanitize("<p a b c d>").is_ok());

    let depth = Limits {
        depth_max: 16,
        ..Limits::default()
    };
    let dom = parse_document(&"<div>".repeat(100), &depth).expect("parse");
    assert!(
        dom.dump_tree()
            .lines()
            .all(|line| line.len() < 2 + 2 * 20 + 8)
    );
    for error in [
        SanitizeError::InputTooLarge,
        SanitizeError::TooManyNodes,
        SanitizeError::TooManyAttributes,
    ] {
        assert!(error.to_string().len() > 8, "{error}");
    }
}

#[test]
#[should_panic(expected = "depth_max")]
fn unusable_limits_panic_at_construction() {
    let _ = Sanitizer::new(Config {
        limits: Limits {
            depth_max: 1,
            ..Limits::default()
        },
        ..Config::default()
    });
}
