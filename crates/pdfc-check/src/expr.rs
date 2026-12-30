//! The predicate language of the model: `fn:Eval((@R==5) || fn:IsPresent(P))`.
//!
//! A predicate is parsed once, when the model is loaded, and evaluated with
//! three values: true, false and unknown. Unknown means the checker cannot
//! decide (a function it does not implement, a value of the wrong type), and
//! an unknown rule never produces a finding.

/// One step of a path such as `parent::Names` or `trailer::Catalog::@PageMode`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    /// The object that pointed to the current one.
    Parent,
    /// The file trailer.
    Trailer,
    /// A key of a dictionary, or an index of an array when it is a number.
    Key(String),
    /// `*`: any entry.
    Any,
}

/// A path through the document, starting at the object being checked.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Path {
    pub steps: Vec<Step>,
    /// Written with `@`: the path stands for the value it leads to.
    pub value: bool,
}

/// A binary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Mod,
}

/// A parsed predicate.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Expr {
    Number(f64),
    /// Text in single quotes.
    Text(String),
    /// A path, or a bare word that the context reads as a name.
    Path(Path),
    Call(String, Vec<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
    /// Text the parser did not understand; evaluates to unknown.
    Unparsed,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String),
    Quoted(String),
    Function(String),
    Number(f64),
    Open,
    Close,
    Comma,
    Op(Op),
}

const fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'@' | b'.' | b'-' | b':' | b'*' | b'#')
}

fn tokenize(text: &str) -> Option<Vec<Token>> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        let rest = &bytes[at..];
        if byte == b' ' {
            at += 1;
        } else if byte == b'(' {
            tokens.push(Token::Open);
            at += 1;
        } else if byte == b')' {
            tokens.push(Token::Close);
            at += 1;
        } else if byte == b',' {
            tokens.push(Token::Comma);
            at += 1;
        } else if byte == b'\'' {
            let end = at + 1 + rest[1..].iter().position(|byte| *byte == b'\'')?;
            tokens.push(Token::Quoted(text[at + 1..end].to_owned()));
            at = end + 1;
        } else if let Some((op, length)) = operator(rest, tokens.last()) {
            tokens.push(Token::Op(op));
            at += length;
        } else if is_word_byte(byte) {
            let mut end = at;
            while end < bytes.len() && is_word_byte(bytes[end]) {
                // `@Size>0`, `@a<=@b`: a comparison ends the word.
                end += 1;
            }
            let word = &text[at..end];
            at = end;
            if let Some(name) = word.strip_prefix("fn:") {
                tokens.push(Token::Function(name.to_owned()));
            } else if let Ok(number) = word.parse::<f64>() {
                tokens.push(Token::Number(number));
            } else {
                tokens.push(Token::Word(word.to_owned()));
            }
        } else {
            return None;
        }
    }
    Some(tokens)
}

/// An operator at the start of `rest`. A `*` or `-` counts as one only
/// before a space, because both also occur inside words (`AP::N::*`,
/// `SHA3-256`, `-1`).
fn operator(rest: &[u8], previous: Option<&Token>) -> Option<(Op, usize)> {
    let spaced = |symbol: u8| rest.first() == Some(&symbol) && rest.get(1) == Some(&b' ');
    let after_operand = matches!(
        previous,
        Some(Token::Word(_) | Token::Quoted(_) | Token::Number(_) | Token::Close)
    );
    if rest.starts_with(b"||") {
        Some((Op::Or, 2))
    } else if rest.starts_with(b"&&") {
        Some((Op::And, 2))
    } else if rest.starts_with(b"==") {
        Some((Op::Eq, 2))
    } else if rest.starts_with(b"!=") {
        Some((Op::Ne, 2))
    } else if rest.starts_with(b"<=") {
        Some((Op::Le, 2))
    } else if rest.starts_with(b">=") {
        Some((Op::Ge, 2))
    } else if rest.starts_with(b"<") {
        Some((Op::Lt, 1))
    } else if rest.starts_with(b">") {
        Some((Op::Gt, 1))
    } else if rest.starts_with(b"mod ") && after_operand {
        Some((Op::Mod, 3))
    } else if after_operand && spaced(b'*') {
        Some((Op::Mul, 1))
    } else if after_operand && rest.first() == Some(&b'+') {
        Some((Op::Add, 1))
    } else if after_operand && spaced(b'-') {
        Some((Op::Sub, 1))
    } else {
        None
    }
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

/// Nesting allowed in a predicate; the model's deepest is under ten.
const DEPTH_MAX: usize = 32;

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        self.at += 1;
        token
    }

    /// Precedence climbing: `||` binds loosest, then `&&`, comparisons,
    /// `+ -`, and `* mod` tightest.
    fn binary(&mut self, level: u8) -> Option<Expr> {
        if level > 4 {
            return self.atom();
        }
        let mut left = self.binary(level + 1)?;
        while let Some(Token::Op(op)) = self.peek() {
            let op = *op;
            let op_level = match op {
                Op::Or => 0,
                Op::And => 1,
                Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => 2,
                Op::Add | Op::Sub => 3,
                Op::Mul | Op::Mod => 4,
            };
            if op_level != level {
                break;
            }
            self.at += 1;
            let right = self.binary(level + 1)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Some(left)
    }

    fn atom(&mut self) -> Option<Expr> {
        self.depth += 1;
        if self.depth > DEPTH_MAX {
            return None;
        }
        let expr = match self.next()? {
            Token::Number(number) => Expr::Number(number),
            Token::Word(word) => Expr::Path(parse_path(&word)),
            Token::Quoted(text) => Expr::Text(text),
            Token::Open => {
                let inner = self.binary(0)?;
                if self.next()? != Token::Close {
                    return None;
                }
                inner
            }
            Token::Function(name) => {
                if self.next()? != Token::Open {
                    return None;
                }
                let mut args = Vec::new();
                if self.peek() == Some(&Token::Close) {
                    self.at += 1;
                } else {
                    loop {
                        args.push(self.binary(0)?);
                        match self.next()? {
                            Token::Comma => {}
                            Token::Close => break,
                            _ => return None,
                        }
                    }
                }
                Expr::Call(name, args)
            }
            Token::Close | Token::Comma | Token::Op(_) => return None,
        };
        self.depth -= 1;
        Some(expr)
    }
}

/// `parent::@Key`, `trailer::Catalog::Names`, `AP::N::*`, `@Size`, `P`.
pub(crate) fn parse_path(word: &str) -> Path {
    let mut value = false;
    let steps = word
        .split("::")
        .map(|part| {
            let part = part.strip_prefix('@').map_or(part, |rest| {
                value = true;
                rest
            });
            match part {
                "parent" => Step::Parent,
                "trailer" => Step::Trailer,
                "*" => Step::Any,
                key => Step::Key(key.to_owned()),
            }
        })
        .collect();
    Path { steps, value }
}

/// Parses a predicate; text that does not parse becomes [`Expr::Unparsed`].
pub(crate) fn parse(text: &str) -> Expr {
    let Some(tokens) = tokenize(text) else {
        return Expr::Unparsed;
    };
    let mut parser = Parser {
        tokens,
        at: 0,
        depth: 0,
    };
    match parser.binary(0) {
        Some(expr) if parser.at == parser.tokens.len() => expr,
        _ => Expr::Unparsed,
    }
}

/// A value during evaluation.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    /// Cannot be decided.
    Unknown,
    /// The key is not there and has no default.
    Absent,
    Bool(bool),
    Number(f64),
    /// A name, a string or a bare word.
    Text(Vec<u8>),
    /// A list of scalar values.
    List(Vec<Value>),
}

impl Value {
    pub(crate) const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }
}

/// What the evaluator needs from the document.
pub(crate) trait Scope {
    /// `(major, minor)` of the version the file is checked as.
    fn version(&self) -> (u8, u8);
    /// Whether the document declares the named extension.
    fn extension(&self, name: &str) -> bool;
    /// Whether the path leads to an entry.
    fn present(&self, path: &Path) -> bool;
    /// The scalar value at the end of the path (or its default).
    fn value(&self, path: &Path) -> Value;
    /// The length of the array at the end of the path.
    fn array_length(&self, path: &Path) -> Option<usize>;
    /// The length of the string at the end of the path.
    fn string_length(&self, path: &Path) -> Option<usize>;
    /// Width and height of the rectangle at the end of the path.
    fn rectangle(&self, path: &Path) -> Option<(f64, f64)>;
    /// The integer value of the key being checked, for the bit tests.
    fn current_integer(&self) -> Option<i64>;
    /// Whether the font being checked is one of the standard 14.
    fn standard_14_font(&self) -> Option<bool>;
}

/// `1.7` as `(1, 7)`.
pub(crate) fn parse_version(text: &str) -> Option<(u8, u8)> {
    match text.as_bytes() {
        [major @ b'0'..=b'9', b'.', minor @ b'0'..=b'9'] => Some((major - b'0', minor - b'0')),
        _ => None,
    }
}

fn version_of(expr: &Expr) -> Option<(u8, u8)> {
    match expr {
        Expr::Number(number) => parse_version(&format!("{number:.1}")),
        _ => None,
    }
}

fn path_of(expr: &Expr) -> Option<&Path> {
    match expr {
        Expr::Path(path) => Some(path),
        _ => None,
    }
}

fn word_of(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Path(Path {
            steps,
            value: false,
        }) => match steps.as_slice() {
            [Step::Key(key)] => Some(key),
            _ => None,
        },
        _ => None,
    }
}

fn three_or(left: &Value, right: &Value) -> Value {
    match (left.as_bool(), right.as_bool()) {
        (Some(true), _) | (_, Some(true)) => Value::Bool(true),
        (Some(false), Some(false)) => Value::Bool(false),
        _ => Value::Unknown,
    }
}

fn three_and(left: &Value, right: &Value) -> Value {
    match (left.as_bool(), right.as_bool()) {
        (Some(false), _) | (_, Some(false)) => Value::Bool(false),
        (Some(true), Some(true)) => Value::Bool(true),
        _ => Value::Unknown,
    }
}

fn equal(left: &Value, right: &Value) -> Option<bool> {
    match (left, right) {
        (Value::Unknown | Value::List(_), _) | (_, Value::Unknown | Value::List(_)) => None,
        (Value::Bool(a), Value::Bool(b)) => Some(a == b),
        (Value::Number(a), Value::Number(b)) => Some((a - b).abs() < 1e-9),
        (Value::Text(a), Value::Text(b)) => Some(a == b),
        (Value::Bool(flag), Value::Text(text)) | (Value::Text(text), Value::Bool(flag)) => {
            Some(text.as_slice() == if *flag { b"true".as_slice() } else { b"false" })
        }
        (Value::Number(number), Value::Text(text)) | (Value::Text(text), Value::Number(number)) => {
            let parsed = std::str::from_utf8(text)
                .ok()
                .and_then(|text| text.parse::<f64>().ok());
            Some(parsed.is_some_and(|parsed| (parsed - number).abs() < 1e-9))
        }
        // An absent key equals nothing, and a flag is never a number.
        (Value::Absent, _)
        | (_, Value::Absent)
        | (Value::Bool(_), Value::Number(_))
        | (Value::Number(_), Value::Bool(_)) => Some(false),
    }
}

fn numbers(left: &Value, right: &Value) -> Option<(f64, f64)> {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => Some((*a, *b)),
        _ => None,
    }
}

/// Evaluates `expr`.
///
/// `vacuous` is what a rule tied to a version or an extension yields when
/// that version or extension does not apply: `true` for a constraint (it is
/// met), `false` for a condition (it does not hold).
pub(crate) fn evaluate(expr: &Expr, scope: &dyn Scope, vacuous: bool) -> Value {
    match expr {
        Expr::Unparsed => Value::Unknown,
        Expr::Number(number) => Value::Number(*number),
        Expr::Text(text) => Value::Text(text.as_bytes().to_vec()),
        Expr::Path(path) => {
            if path.value {
                scope.value(path)
            } else {
                match word_of(expr) {
                    Some("true") => Value::Bool(true),
                    Some("false") => Value::Bool(false),
                    Some(word) => Value::Text(word.as_bytes().to_vec()),
                    None => Value::Unknown,
                }
            }
        }
        Expr::Binary(op, left, right) => {
            let left = evaluate(left, scope, vacuous);
            let right = evaluate(right, scope, vacuous);
            match op {
                Op::Or => three_or(&left, &right),
                Op::And => three_and(&left, &right),
                Op::Eq => equal(&left, &right).map_or(Value::Unknown, Value::Bool),
                Op::Ne => equal(&left, &right).map_or(Value::Unknown, |same| Value::Bool(!same)),
                Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                    numbers(&left, &right).map_or(Value::Unknown, |(a, b)| {
                        Value::Bool(match op {
                            Op::Lt => a < b,
                            Op::Le => a <= b,
                            Op::Gt => a > b,
                            _ => a >= b,
                        })
                    })
                }
                Op::Add | Op::Sub | Op::Mul | Op::Mod => {
                    numbers(&left, &right).map_or(Value::Unknown, |(a, b)| match op {
                        Op::Add => Value::Number(a + b),
                        Op::Sub => Value::Number(a - b),
                        Op::Mul => Value::Number(a * b),
                        _ if b == 0.0 => Value::Unknown,
                        _ => Value::Number(a % b),
                    })
                }
            }
        }
        Expr::Call(name, args) => call(name, args, scope, vacuous),
    }
}

fn versioned(
    args: &[Expr],
    scope: &dyn Scope,
    vacuous: bool,
    applies: impl Fn((u8, u8), (u8, u8)) -> bool,
) -> Value {
    let Some(version) = args.first().and_then(version_of) else {
        return Value::Unknown;
    };
    let holds = applies(scope.version(), version);
    match args {
        [_] => Value::Bool(holds),
        [_, inner] if holds => evaluate(inner, scope, vacuous),
        [_, _] => Value::Bool(vacuous),
        _ => Value::Unknown,
    }
}

fn bits(args: &[Expr], scope: &dyn Scope, want_set: bool) -> Value {
    let range = match args {
        [Expr::Number(bit)] => Some((*bit, *bit)),
        [Expr::Number(low), Expr::Number(high)] => Some((*low, *high)),
        _ => None,
    };
    let (Some((low, high)), Some(value)) = (range, scope.current_integer()) else {
        return Value::Unknown;
    };
    if !(1.0..=32.0).contains(&low) || !(low..=32.0).contains(&high) {
        return Value::Unknown;
    }
    // Bit 1 is the lowest; a flags word is 32 bits wide.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (low, high, word) = (low as u32, high as u32, value as u32);
    let mask = (u64::MAX >> (64 - (high - low + 1))) << (low - 1);
    #[allow(clippy::cast_possible_truncation)]
    let mask = mask as u32;
    Value::Bool(if want_set {
        word & mask == mask
    } else {
        word & mask == 0
    })
}

fn call(name: &str, args: &[Expr], scope: &dyn Scope, vacuous: bool) -> Value {
    let first_path = args.first().and_then(path_of);
    let number = |value: Option<usize>| {
        #[allow(clippy::cast_precision_loss)]
        value.map_or(Value::Unknown, |length| Value::Number(length as f64))
    };
    match (name, args) {
        ("Not", [inner]) => match evaluate(inner, scope, vacuous).as_bool() {
            Some(value) => Value::Bool(!value),
            None => Value::Unknown,
        },
        // A key the model says to ignore, or that only has meaning in some
        // cases, is never wrong for being there.
        ("Ignore" | "IsMeaningful", _) => Value::Bool(true),
        ("IsPresent", [Expr::Path(path)]) => Value::Bool(scope.present(path)),
        // `fn:IsPresent(@Type==Template)` wraps a test, as `fn:Eval` does.
        ("Eval" | "IsRequired" | "IsPresent", [inner]) => evaluate(inner, scope, vacuous),
        ("SinceVersion", _) => versioned(args, scope, vacuous, |file, rule| file >= rule),
        ("BeforeVersion", _) => versioned(args, scope, vacuous, |file, rule| file < rule),
        ("IsPDFVersion", _) => versioned(args, scope, vacuous, |file, rule| file == rule),
        ("Extension", [extension]) => {
            word_of(extension).map_or(Value::Unknown, |name| Value::Bool(scope.extension(name)))
        }
        ("Extension", [extension, inner]) => match word_of(extension) {
            Some(name) if scope.extension(name) => evaluate(inner, scope, vacuous),
            Some(_) => Value::Bool(vacuous),
            None => Value::Unknown,
        },
        ("ArrayLength", [_]) => number(first_path.and_then(|path| scope.array_length(path))),
        ("StringLength", [_]) => number(first_path.and_then(|path| scope.string_length(path))),
        ("RectWidth", [_]) => first_path
            .and_then(|path| scope.rectangle(path))
            .map_or(Value::Unknown, |(width, _)| Value::Number(width)),
        ("RectHeight", [_]) => first_path
            .and_then(|path| scope.rectangle(path))
            .map_or(Value::Unknown, |(_, height)| Value::Number(height)),
        ("BitClear" | "BitsClear", _) => bits(args, scope, false),
        ("BitSet" | "BitsSet", _) => bits(args, scope, true),
        ("Contains", [haystack, needle]) => {
            let needle = evaluate(needle, scope, vacuous);
            match evaluate(haystack, scope, vacuous) {
                Value::List(items) => {
                    let mut found = Some(false);
                    for item in &items {
                        match equal(item, &needle) {
                            Some(true) => found = Some(true),
                            None if found == Some(false) => found = None,
                            Some(false) | None => {}
                        }
                    }
                    found.map_or(Value::Unknown, Value::Bool)
                }
                Value::Absent => Value::Bool(false),
                single => equal(&single, &needle).map_or(Value::Unknown, Value::Bool),
            }
        }
        ("NotStandard14Font", []) => scope
            .standard_14_font()
            .map_or(Value::Unknown, |standard| Value::Bool(!standard)),
        _ => Value::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;

    impl Scope for Fixed {
        fn version(&self) -> (u8, u8) {
            (1, 7)
        }
        fn extension(&self, name: &str) -> bool {
            name == "ADBE_Extn3"
        }
        fn present(&self, path: &Path) -> bool {
            matches!(path.steps.as_slice(), [Step::Key(key)] if key == "P")
                || matches!(path.steps.as_slice(), [Step::Key(a), Step::Key(_), Step::Any] if a == "AP")
        }
        fn value(&self, path: &Path) -> Value {
            match path.steps.as_slice() {
                [Step::Key(key)] if key == "R" => Value::Number(6.0),
                [Step::Key(key)] if key == "Subtype" => Value::Text(b"Link".to_vec()),
                [Step::Key(key)] if key == "Filter" => Value::List(vec![
                    Value::Text(b"A85".to_vec()),
                    Value::Text(b"JPXDecode".to_vec()),
                ]),
                [Step::Parent, Step::Key(key)] if key == "S" => Value::Text(b"Fly".to_vec()),
                _ => Value::Absent,
            }
        }
        fn array_length(&self, path: &Path) -> Option<usize> {
            matches!(path.steps.as_slice(), [Step::Key(key)] if key == "Domain").then_some(4)
        }
        fn string_length(&self, _: &Path) -> Option<usize> {
            None
        }
        fn rectangle(&self, _: &Path) -> Option<(f64, f64)> {
            Some((10.0, 0.0))
        }
        fn current_integer(&self) -> Option<i64> {
            Some(0b1100)
        }
        fn standard_14_font(&self) -> Option<bool> {
            Some(true)
        }
    }

    fn run(text: &str, vacuous: bool) -> Value {
        evaluate(&parse(text), &Fixed, vacuous)
    }

    #[test]
    fn predicates_of_the_model() {
        let yes = Value::Bool(true);
        let no = Value::Bool(false);
        assert_eq!(run("fn:IsRequired((@R==5) || (@R==6))", false), yes);
        assert_eq!(run("fn:IsRequired(@Subtype==P)", false), no);
        assert_eq!(run("fn:IsRequired((@R==C) && fn:IsPresent(P))", false), no);
        assert_eq!(run("fn:Eval((fn:ArrayLength(Domain) mod 2)==0)", true), yes);
        assert_eq!(
            run("fn:Eval(fn:ArrayLength(Range)==2)", true),
            Value::Unknown
        );
        assert_eq!(
            run(
                "fn:IsRequired(fn:IsPresent(AP::N::*) || fn:IsPresent(AP::R::*))",
                false
            ),
            yes
        );
        assert_eq!(
            run(
                "fn:IsRequired(fn:SinceVersion(2.0) || fn:NotStandard14Font())",
                false
            ),
            no
        );
        assert_eq!(
            run("fn:IsRequired(fn:SinceVersion(2.0,fn:IsPresent(P)))", false),
            no
        );
        assert_eq!(
            run("fn:Eval(fn:SinceVersion(2.0,fn:IsPresent(Q)))", true),
            yes
        );
        assert_eq!(
            run("fn:Eval(fn:BeforeVersion(2.0,fn:IsPresent(Q)))", true),
            no
        );
        assert_eq!(
            run(
                "fn:IsRequired(fn:Not(fn:Contains(@Filter,JPXDecode) || (@ImageMask==true)))",
                false
            ),
            no
        );
        assert_eq!(
            run(
                "fn:Eval(fn:BitsClear(1,2) && fn:BitSet(3) && fn:BitsSet(3,4))",
                true
            ),
            yes
        );
        assert_eq!(run("fn:Eval(fn:BitsClear(3,32))", true), no);
        assert_eq!(run("fn:IsRequired(parent::@S==Fly)", false), yes);
        assert_eq!(
            run(
                "fn:Eval(fn:Extension(ADBE_Extn3) || fn:SinceVersion(2.0))",
                true
            ),
            yes
        );
        assert_eq!(
            run(
                "fn:IsRequired(fn:SinceVersion(2.0,(fn:RectWidth(Rect)>0) || (fn:RectHeight(Rect)>0)))",
                false
            ),
            no
        );
        assert_eq!(
            run(
                "fn:Eval((fn:RectWidth(Rect)>0) || (fn:RectHeight(Rect)>0))",
                true
            ),
            yes
        );
        assert_eq!(run("fn:Eval(@Missing!=List)", true), yes);
        assert_eq!(run("fn:Eval(@Missing>=0)", true), Value::Unknown);
        assert_eq!(run("fn:Eval(fn:AlwaysUnencrypted())", true), Value::Unknown);
        assert_eq!(run("fn:Ignore(@Predictor<=1)", true), yes);
        assert_eq!(run("fn:Eval((@R + 2) * 2 == 16)", true), yes);
        assert_eq!(
            run("fn:Eval(fn:ArrayLength(Domain)==(1+(@R - 3)))", true),
            yes
        );
        assert_eq!(run("fn:Eval((@R==6) && (@Subtype=='Link'))", true), yes);
        assert_eq!(
            run("fn:Eval(@Subtype=='https://example.org/a b')", true),
            no
        );
    }

    #[test]
    fn text_that_does_not_parse_is_unknown() {
        for text in ["fn:Eval(", "fn:Eval(@a==)", "((((", "fn:Eval(@a $ 2)", ""] {
            assert_eq!(run(text, true), Value::Unknown, "{text}");
        }
        let deep = format!("{}1{}", "(".repeat(100), ")".repeat(100));
        assert_eq!(run(&deep, true), Value::Unknown);
    }
}
