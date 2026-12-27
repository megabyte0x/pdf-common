use super::*;

fn tokens(input: &str) -> Vec<Token<'_>> {
    let mut tokenizer = Tokenizer::new(input, Interner::default(), 64);
    let mut out = Vec::new();
    for _ in 0..10_000 {
        let token = tokenizer.next_token();
        let done = token == Token::Eof;
        out.push(token);
        if done {
            break;
        }
    }
    out
}

#[test]
fn text_and_tags() {
    let toks = tokens("a<b class=x>c</b>");
    assert_eq!(toks.len(), 5);
    assert_eq!(toks[0], Token::Text("a".into()));
    let Token::StartTag(tag) = &toks[1] else {
        panic!("start tag expected");
    };
    assert_eq!(tag.name(), Name::B);
    assert_eq!(tag.attr(Name::CLASS), Some("x"));
}

#[test]
fn character_references() {
    let toks = tokens("&amp;&lt&notit;&#x41;&#65&#0;&#x80;&bogus;");
    let text: String = toks
        .iter()
        .filter_map(|t| match t {
            Token::Text(s) => Some(s.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "&<\u{AC}it;AA\u{FFFD}\u{20AC}&bogus;");
}

#[test]
fn attribute_references_follow_the_historical_rule() {
    let toks = tokens("<a href=\"?a=1&copy=2&copy;\">");
    let Token::StartTag(tag) = &toks[0] else {
        panic!("start tag expected");
    };
    assert_eq!(tag.attr(Name::HREF), Some("?a=1&copy=2\u{A9}"));
}

#[test]
fn comments_and_doctype() {
    let toks = tokens("<!--x--><!DOCTYPE html><!-->");
    assert_eq!(toks[0], Token::Comment("x".into()));
    assert!(matches!(&toks[1], Token::Doctype(d) if d.name.as_deref() == Some("html")));
    assert_eq!(toks[2], Token::Comment(String::new()));
}

#[test]
fn newlines_are_normalised() {
    assert_eq!(normalize_newlines("a\r\nb\rc"), "a\nb\nc");
}
