//! A small Jinja of HomeSM's own (`docs/modules/mqtt.md#templates`): the
//! part of Jinja that Home Assistant's discovery configs use, run sandboxed.
//!
//! Text, `{{ … }}`, `{% if %}`/`{% elif %}`/`{% else %}`, `{% for %}` (with
//! `{% else %}`), `{% set %}`, `{# … #}` and the whitespace marks `-`.
//! Expressions: numbers, strings, `true`, `false`, `none`, lists `[…]`, maps
//! `{k: v}`, names, `.name`, `[i]`, `+ - * / // % **`, `~`, comparisons,
//! `in`, `not in`, `and`, `or`, `not`, `is` with a test, `a if b else c`,
//! filters and the functions `float`, `int`, `bool`, `iif`, `min`, `max`,
//! `range`. Every step costs fuel, and so does every KiB a value holds, which
//! bounds the memory a template takes; a template that runs out, nests too
//! deeply, grows too long or uses what is not here fails, and gives nothing.

/// Steps a template may take; nesting it may have; text it may write.
const FUEL: u32 = 20_000;
const DEPTH: u32 = 48;
/// Operators, filters and fields one expression may have: each is a step
/// deeper when it runs (`1 + 1 + 1` is a sum of a sum).
const CHAIN: u32 = 200;
const MAX_TEXT: usize = 16 * 1024;
/// A list `range` may make, at most.
const MAX_RANGE: i64 = 1000;

/// A value while a template runs.
#[derive(Debug, Clone, PartialEq)]
pub enum V {
    Undefined,
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<V>),
    Map(Vec<(V, V)>),
}

impl V {
    pub fn from_json(v: &serde_json::Value) -> V {
        use serde_json::Value as J;
        match v {
            J::Null => V::None,
            J::Bool(b) => V::Bool(*b),
            J::Number(n) => match n.as_i64() {
                Some(i) => V::Int(i),
                None => V::Float(n.as_f64().unwrap_or(f64::NAN)),
            },
            J::String(s) => V::Str(s.clone()),
            J::Array(a) => V::List(a.iter().map(V::from_json).collect()),
            J::Object(o) => V::Map(
                o.iter()
                    .map(|(k, v)| (V::Str(k.clone()), V::from_json(v)))
                    .collect(),
            ),
        }
    }

    fn truthy(&self) -> bool {
        match self {
            V::Undefined | V::None => false,
            V::Bool(b) => *b,
            V::Int(i) => *i != 0,
            V::Float(f) => *f != 0.0,
            V::Str(s) => !s.is_empty(),
            V::List(l) => !l.is_empty(),
            V::Map(m) => !m.is_empty(),
        }
    }

    fn num(&self) -> Option<f64> {
        match self {
            V::Int(i) => Some(*i as f64),
            V::Float(f) => Some(*f),
            V::Bool(b) => Some(f64::from(u8::from(*b))),
            _ => None,
        }
    }

    /// As Jinja writes it: `21`, `21.0`, `21.4`, `True`, `None`, text as is.
    pub fn text(&self) -> String {
        match self {
            V::Undefined => String::new(),
            V::None => "None".into(),
            V::Bool(true) => "True".into(),
            V::Bool(false) => "False".into(),
            V::Int(i) => i.to_string(),
            V::Float(f) => float_text(*f),
            V::Str(s) => s.clone(),
            V::List(_) | V::Map(_) => self.json(),
        }
    }

    /// About the bytes it holds.
    fn size(&self) -> usize {
        let own = std::mem::size_of::<V>();
        match self {
            V::Str(s) => own + s.len(),
            V::List(l) => own + l.iter().map(V::size).sum::<usize>(),
            V::Map(m) => own + m.iter().map(|(k, v)| k.size() + v.size()).sum::<usize>(),
            _ => own,
        }
    }

    fn json(&self) -> String {
        match self {
            V::Undefined | V::None => "null".into(),
            V::Bool(b) => b.to_string(),
            V::Int(i) => i.to_string(),
            V::Float(f) if f.is_finite() => float_text(*f),
            V::Float(_) => "null".into(),
            V::Str(s) => serde_json::Value::String(s.clone()).to_string(),
            V::List(l) => format!("[{}]", l.iter().map(V::json).collect::<Vec<_>>().join(", ")),
            V::Map(m) => format!(
                "{{{}}}",
                m.iter()
                    .map(|(k, v)| format!("{}: {}", serde_json::Value::String(k.text()), v.json()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

fn float_text(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e16 {
        format!("{f:.1}")
    } else {
        format!("{f}")
    }
}

fn eq(a: &V, b: &V) -> bool {
    match (a.num(), b.num()) {
        (Some(x), Some(y)) if !matches!(a, V::Bool(_)) && !matches!(b, V::Bool(_)) => x == y,
        _ => a == b,
    }
}

// ---------------------------------------------------------------- the lexer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    Int(i64),
    Float(f64),
    Str(String),
    Op(&'static str),
}

const OPS: &[&str] = &[
    "**", "//", "==", "!=", "<=", ">=", "(", ")", "[", "]", "{", "}", ",", ":", ".", "|", "~", "+", "-", "*",
    "/", "%", "<", ">", "=",
];

fn lex(src: &str) -> Option<Vec<Tok>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_') {
                i += 1;
            }
            let mut float = false;
            if i + 1 < b.len() && b[i] == b'.' && b[i + 1].is_ascii_digit() {
                float = true;
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                float = true;
                i += 1;
                if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
                    i += 1;
                }
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let t: String = src.get(start..i)?.chars().filter(|c| *c != '_').collect();
            out.push(if float {
                Tok::Float(t.parse().ok()?)
            } else {
                Tok::Int(t.parse().ok()?)
            });
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Name(src.get(start..i)?.to_owned()));
        } else if c == '\'' || c == '"' {
            let mut s = String::new();
            i += 1;
            let mut chars = src.get(i..)?.char_indices();
            let mut closed = false;
            while let Some((k, ch)) = chars.next() {
                if ch == c {
                    i += k + 1;
                    closed = true;
                    break;
                }
                if ch == '\\' {
                    let (_, e) = chars.next()?;
                    s.push(match e {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        other => other,
                    });
                } else {
                    s.push(ch);
                }
            }
            if !closed {
                return None;
            }
            out.push(Tok::Str(s));
        } else {
            let rest = src.get(i..)?;
            let op = OPS.iter().find(|o| rest.starts_with(**o))?;
            out.push(Tok::Op(op));
            i += op.len();
        }
    }
    Some(out)
}

// ------------------------------------------------------------- expressions

#[derive(Debug, Clone)]
enum Expr {
    Lit(V),
    Name(String),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Attr(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Filter(Box<Expr>, String, Vec<Expr>),
    Test(Box<Expr>, String, bool),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Bin(&'static str, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    If(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
}

struct Parser {
    toks: Vec<Tok>,
    at: usize,
    depth: u32,
    chain: u32,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }
    fn op(&mut self, o: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Op(x)) if *x == o) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn word(&mut self, w: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Name(x)) if x == w) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, o: &str) -> Option<()> {
        self.op(o).then_some(())
    }
    fn name(&mut self) -> Option<String> {
        match self.peek()? {
            Tok::Name(n) => {
                let n = n.clone();
                self.at += 1;
                Some(n)
            }
            _ => None,
        }
    }
    fn deeper(&mut self) -> Option<()> {
        self.depth += 1;
        (self.depth <= DEPTH).then_some(())
    }
    fn longer(&mut self) -> Option<()> {
        self.chain += 1;
        (self.chain <= CHAIN).then_some(())
    }

    fn expr(&mut self) -> Option<Expr> {
        self.deeper()?;
        let e = self.or()?;
        let e = if self.word("if") {
            let cond = self.or()?;
            let other = if self.word("else") {
                Some(Box::new(self.expr()?))
            } else {
                None
            };
            Expr::If(Box::new(cond), Box::new(e), other)
        } else {
            e
        };
        self.depth -= 1;
        Some(e)
    }
    fn or(&mut self) -> Option<Expr> {
        let mut l = self.and()?;
        while self.word("or") {
            self.longer()?;
            l = Expr::Or(Box::new(l), Box::new(self.and()?));
        }
        Some(l)
    }
    fn and(&mut self) -> Option<Expr> {
        let mut l = self.not()?;
        while self.word("and") {
            self.longer()?;
            l = Expr::And(Box::new(l), Box::new(self.not()?));
        }
        Some(l)
    }
    fn not(&mut self) -> Option<Expr> {
        if self.word("not") {
            self.deeper()?;
            let e = Expr::Not(Box::new(self.not()?));
            self.depth -= 1;
            return Some(e);
        }
        self.compare()
    }
    fn compare(&mut self) -> Option<Expr> {
        let mut l = self.concat()?;
        loop {
            let next = self.peek().cloned();
            let after_in = matches!(self.toks.get(self.at + 1), Some(Tok::Name(x)) if x == "in");
            let op: &'static str = match next {
                Some(Tok::Op(o)) if matches!(o, "==" | "!=" | "<" | "<=" | ">" | ">=") => o,
                Some(Tok::Name(n)) if n == "in" => "in",
                Some(Tok::Name(n)) if n == "not" && after_in => {
                    self.at += 1;
                    "not in"
                }
                Some(Tok::Name(n)) if n == "is" => {
                    self.at += 1;
                    let negate = self.word("not");
                    let test = self.name()?;
                    self.longer()?;
                    l = Expr::Test(Box::new(l), test, negate);
                    continue;
                }
                _ => return Some(l),
            };
            self.at += 1;
            self.longer()?;
            l = Expr::Bin(op, Box::new(l), Box::new(self.concat()?));
        }
    }
    fn concat(&mut self) -> Option<Expr> {
        let mut l = self.sum()?;
        while self.op("~") {
            self.longer()?;
            l = Expr::Bin("~", Box::new(l), Box::new(self.sum()?));
        }
        Some(l)
    }
    fn sum(&mut self) -> Option<Expr> {
        let mut l = self.product()?;
        loop {
            let op = if self.op("+") {
                "+"
            } else if self.op("-") {
                "-"
            } else {
                return Some(l);
            };
            self.longer()?;
            l = Expr::Bin(op, Box::new(l), Box::new(self.product()?));
        }
    }
    fn product(&mut self) -> Option<Expr> {
        let mut l = self.unary()?;
        loop {
            let op = ["**", "//", "*", "/", "%"].into_iter().find(|o| self.op(o));
            let Some(op) = op else { return Some(l) };
            self.longer()?;
            l = Expr::Bin(op, Box::new(l), Box::new(self.unary()?));
        }
    }
    fn unary(&mut self) -> Option<Expr> {
        if self.op("-") {
            self.deeper()?;
            let e = Expr::Neg(Box::new(self.unary()?));
            self.depth -= 1;
            return Some(e);
        }
        if self.op("+") {
            self.deeper()?;
            let e = self.unary()?;
            self.depth -= 1;
            return Some(e);
        }
        self.postfix()
    }
    fn postfix(&mut self) -> Option<Expr> {
        let mut e = self.atom()?;
        loop {
            if self.op(".") {
                let n = match self.peek()? {
                    Tok::Name(n) => n.clone(),
                    Tok::Int(i) => i.to_string(),
                    _ => return None,
                };
                self.at += 1;
                self.longer()?;
                e = Expr::Attr(Box::new(e), n);
            } else if self.op("[") {
                let i = self.expr()?;
                self.expect("]")?;
                self.longer()?;
                e = Expr::Index(Box::new(e), Box::new(i));
            } else if self.op("|") {
                let name = self.name()?;
                let args = if self.op("(") { self.args(")")? } else { Vec::new() };
                self.longer()?;
                e = Expr::Filter(Box::new(e), name, args);
            } else {
                return Some(e);
            }
        }
    }
    fn args(&mut self, close: &str) -> Option<Vec<Expr>> {
        let mut out = Vec::new();
        if self.op(close) {
            return Some(out);
        }
        loop {
            // A keyword argument (`default(0, true)` is written positionally
            // by most; `round(1, method='floor')` is read by its value).
            if matches!(self.peek(), Some(Tok::Name(_)))
                && matches!(self.toks.get(self.at + 1), Some(Tok::Op("=")))
            {
                self.at += 2;
            }
            out.push(self.expr()?);
            if self.op(close) {
                return Some(out);
            }
            self.expect(",")?;
        }
    }
    fn atom(&mut self) -> Option<Expr> {
        let t = self.peek()?.clone();
        self.at += 1;
        Some(match t {
            Tok::Int(i) => Expr::Lit(V::Int(i)),
            Tok::Float(f) => Expr::Lit(V::Float(f)),
            Tok::Str(s) => Expr::Lit(V::Str(s)),
            Tok::Name(n) => {
                let lit = match n.as_str() {
                    "true" | "True" => Some(V::Bool(true)),
                    "false" | "False" => Some(V::Bool(false)),
                    "none" | "None" => Some(V::None),
                    _ => None,
                };
                match lit {
                    Some(v) => Expr::Lit(v),
                    None if self.op("(") => Expr::Call(n, self.args(")")?),
                    None => Expr::Name(n),
                }
            }
            Tok::Op("(") => {
                let e = self.expr()?;
                self.expect(")")?;
                e
            }
            Tok::Op("[") => Expr::List(self.args("]")?),
            Tok::Op("{") => {
                let mut pairs = Vec::new();
                if !self.op("}") {
                    loop {
                        let k = self.expr()?;
                        self.expect(":")?;
                        pairs.push((k, self.expr()?));
                        if self.op("}") {
                            break;
                        }
                        self.expect(",")?;
                    }
                }
                Expr::Map(pairs)
            }
            Tok::Op(_) => return None,
        })
    }
}

fn parse_expr(src: &str) -> Option<Expr> {
    let mut p = Parser {
        toks: lex(src)?,
        at: 0,
        depth: 0,
        chain: 0,
    };
    let e = p.expr()?;
    (p.at == p.toks.len()).then_some(e)
}

// -------------------------------------------------------------- templates

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Out(Expr),
    If(Vec<(Expr, Vec<Node>)>, Vec<Node>),
    For(String, Expr, Vec<Node>, Vec<Node>),
    Set(String, Expr),
}

enum Piece {
    Text(String),
    Out(String),
    Tag(String),
}

/// The template cut into text, `{{ }}` and `{% %}`, with `-` trimming.
fn pieces(src: &str) -> Option<Vec<Piece>> {
    let mut out: Vec<Piece> = Vec::new();
    let mut rest = src;
    let mut trim_next = false;
    while !rest.is_empty() {
        let next = ["{{", "{%", "{#"]
            .iter()
            .filter_map(|m| rest.find(m).map(|i| (i, *m)))
            .min();
        let Some((i, open)) = next else {
            let t = if trim_next { rest.trim_start() } else { rest };
            out.push(Piece::Text(t.to_owned()));
            break;
        };
        let mut text = rest.get(..i)?.to_owned();
        if trim_next {
            text = text.trim_start().to_owned();
        }
        let body_start = i + 2;
        let close = match open {
            "{{" => "}}",
            "{%" => "%}",
            _ => "#}",
        };
        let end = rest.get(body_start..)?.find(close)? + body_start;
        let mut body = rest.get(body_start..end)?;
        if body.starts_with('-') {
            text = text.trim_end().to_owned();
            body = &body[1..];
        }
        trim_next = body.ends_with('-');
        if trim_next {
            body = &body[..body.len() - 1];
        }
        if !text.is_empty() {
            out.push(Piece::Text(text));
        }
        match open {
            "{{" => out.push(Piece::Out(body.trim().to_owned())),
            "{%" => out.push(Piece::Tag(body.trim().to_owned())),
            _ => {}
        }
        rest = rest.get(end + 2..)?;
    }
    Some(out)
}

/// Parses nodes until one of `stops` (a tag's first word); the stop found.
fn nodes(
    ps: &mut std::iter::Peekable<std::vec::IntoIter<Piece>>,
    stops: &[&str],
    depth: u32,
) -> Option<(Vec<Node>, Option<String>)> {
    if depth > DEPTH {
        return None;
    }
    let mut out = Vec::new();
    while let Some(p) = ps.next() {
        match p {
            Piece::Text(t) => out.push(Node::Text(t)),
            Piece::Out(e) => out.push(Node::Out(parse_expr(&e)?)),
            Piece::Tag(t) => {
                let (word, rest) = t.split_once(char::is_whitespace).unwrap_or((t.as_str(), ""));
                if stops.contains(&word) {
                    return Some((out, Some(t)));
                }
                match word {
                    "if" => {
                        let mut arms = vec![];
                        let mut cond = parse_expr(rest)?;
                        let mut other = Vec::new();
                        loop {
                            let (body, stop) = nodes(ps, &["elif", "else", "endif"], depth + 1)?;
                            arms.push((cond, body));
                            let stop = stop?;
                            let (sw, srest) = stop
                                .split_once(char::is_whitespace)
                                .unwrap_or((stop.as_str(), ""));
                            match sw {
                                "elif" => cond = parse_expr(srest)?,
                                "else" => {
                                    let (body, stop) = nodes(ps, &["endif"], depth + 1)?;
                                    stop?;
                                    other = body;
                                    break;
                                }
                                _ => break,
                            }
                        }
                        out.push(Node::If(arms, other));
                    }
                    "for" => {
                        let (var, iter) = rest.split_once(" in ")?;
                        let var = var.trim();
                        if !var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                            return None;
                        }
                        let iter = parse_expr(iter)?;
                        let (body, stop) = nodes(ps, &["else", "endfor"], depth + 1)?;
                        let other = if stop?.starts_with("else") {
                            let (b, s) = nodes(ps, &["endfor"], depth + 1)?;
                            s?;
                            b
                        } else {
                            Vec::new()
                        };
                        out.push(Node::For(var.to_owned(), iter, body, other));
                    }
                    "set" => {
                        let (name, e) = rest.split_once('=')?;
                        let name = name.trim();
                        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                            return None;
                        }
                        out.push(Node::Set(name.to_owned(), parse_expr(e)?));
                    }
                    _ => return None,
                }
            }
        }
    }
    stops.is_empty().then_some((out, None))
}

// -------------------------------------------------------------- running

struct Run {
    fuel: u32,
    vars: Vec<(String, V)>,
    out: String,
}

impl Run {
    fn burn(&mut self) -> Option<()> {
        self.fuel = self.fuel.checked_sub(1)?;
        Some(())
    }

    /// The fuel for a value of about `size` bytes.
    fn hold(&mut self, size: usize) -> Option<()> {
        self.fuel = self.fuel.checked_sub(u32::try_from(size / 1024).ok()?)?;
        Some(())
    }

    fn get(&self, name: &str) -> V {
        self.vars
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .unwrap_or(V::Undefined)
    }

    fn eval(&mut self, e: &Expr) -> Option<V> {
        self.burn()?;
        let v = match e {
            Expr::Lit(v) => v.clone(),
            Expr::Name(n) => self.get(n),
            Expr::List(l) => V::List(l.iter().map(|x| self.eval(x)).collect::<Option<_>>()?),
            Expr::Map(m) => V::Map(
                m.iter()
                    .map(|(k, v)| Some((self.eval(k)?, self.eval(v)?)))
                    .collect::<Option<_>>()?,
            ),
            Expr::Attr(x, name) => {
                let v = self.eval(x)?;
                // `list.0` is its first item; `map.name` its entry.
                match (&v, name.parse::<i64>()) {
                    (V::List(_) | V::Str(_), Ok(i)) => lookup(&v, &V::Int(i))?,
                    _ => lookup(&v, &V::Str(name.clone()))?,
                }
            }
            Expr::Index(x, i) => {
                let v = self.eval(x)?;
                let i = self.eval(i)?;
                lookup(&v, &i)?
            }
            Expr::Call(name, args) => {
                let args: Vec<V> = args.iter().map(|a| self.eval(a)).collect::<Option<_>>()?;
                call(name, &args)?
            }
            Expr::Filter(x, name, args) => {
                let v = self.eval(x)?;
                let args: Vec<V> = args.iter().map(|a| self.eval(a)).collect::<Option<_>>()?;
                // These two make much of little: told before it is made.
                match (name.as_str(), args.as_slice()) {
                    ("replace", [from, to, ..]) => {
                        let n = v.text().matches(&from.text()).count();
                        self.hold(n.saturating_mul(to.size()))?;
                    }
                    ("join", [sep, ..]) => {
                        if let V::List(l) = &v {
                            self.hold(l.len().saturating_mul(sep.size()))?;
                        }
                    }
                    _ => {}
                }
                filter(name, v, &args)?
            }
            Expr::Test(x, name, negate) => {
                let v = self.eval(x)?;
                let r = match name.as_str() {
                    "defined" => !matches!(v, V::Undefined),
                    "undefined" => matches!(v, V::Undefined),
                    "none" => matches!(v, V::None),
                    "number" => matches!(v, V::Int(_) | V::Float(_)),
                    "integer" => matches!(v, V::Int(_)),
                    "float" => matches!(v, V::Float(_)),
                    "string" => matches!(v, V::Str(_)),
                    "mapping" => matches!(v, V::Map(_)),
                    "sequence" | "iterable" => matches!(v, V::List(_) | V::Str(_)),
                    "boolean" => matches!(v, V::Bool(_)),
                    "true" => v == V::Bool(true),
                    "false" => v == V::Bool(false),
                    _ => return None,
                };
                V::Bool(r != *negate)
            }
            Expr::Not(x) => V::Bool(!self.eval(x)?.truthy()),
            Expr::Neg(x) => match self.eval(x)? {
                V::Int(i) => V::Int(i.checked_neg()?),
                V::Float(f) => V::Float(-f),
                _ => return None,
            },
            Expr::And(a, b) => {
                let l = self.eval(a)?;
                if l.truthy() { self.eval(b)? } else { l }
            }
            Expr::Or(a, b) => {
                let l = self.eval(a)?;
                if l.truthy() { l } else { self.eval(b)? }
            }
            Expr::If(cond, then, other) => {
                if self.eval(cond)?.truthy() {
                    self.eval(then)?
                } else {
                    match other {
                        Some(o) => self.eval(o)?,
                        None => V::Undefined,
                    }
                }
            }
            Expr::Bin(op, a, b) => {
                let (l, r) = (self.eval(a)?, self.eval(b)?);
                binary(op, &l, &r)?
            }
        };
        self.hold(v.size())?;
        Some(v)
    }

    fn run(&mut self, nodes: &[Node]) -> Option<()> {
        for n in nodes {
            self.burn()?;
            match n {
                Node::Text(t) => self.out.push_str(t),
                Node::Out(e) => {
                    let v = self.eval(e)?;
                    self.out.push_str(&v.text());
                }
                Node::If(arms, other) => {
                    let mut done = false;
                    for (cond, body) in arms {
                        if self.eval(cond)?.truthy() {
                            self.run(body)?;
                            done = true;
                            break;
                        }
                    }
                    if !done {
                        self.run(other)?;
                    }
                }
                Node::For(var, iter, body, other) => {
                    let items = match self.eval(iter)? {
                        V::List(l) => l,
                        V::Map(m) => m.into_iter().map(|(k, _)| k).collect(),
                        V::Str(s) => s.chars().map(|c| V::Str(c.to_string())).collect(),
                        V::Undefined | V::None => Vec::new(),
                        _ => return None,
                    };
                    if items.is_empty() {
                        self.run(other)?;
                    }
                    for it in items {
                        self.vars.push((var.clone(), it));
                        let r = self.run(body);
                        self.vars.pop();
                        r?;
                    }
                }
                Node::Set(name, e) => {
                    let v = self.eval(e)?;
                    self.vars.push((name.clone(), v));
                }
            }
            if self.out.len() > MAX_TEXT {
                return None;
            }
        }
        Some(())
    }
}

/// `v[key]` or `v.key`: a map's entry or a list's item, undefined when it
/// is not there; nothing can be read of an undefined value or none.
fn lookup(v: &V, key: &V) -> Option<V> {
    match v {
        V::Map(m) => Some(
            m.iter()
                .find(|(k, _)| eq(k, key))
                .map(|(_, x)| x.clone())
                .unwrap_or(V::Undefined),
        ),
        V::List(l) => {
            let V::Int(i) = key else { return Some(V::Undefined) };
            let i = if *i < 0 { l.len() as i64 + i } else { *i };
            Some(
                usize::try_from(i)
                    .ok()
                    .and_then(|i| l.get(i))
                    .cloned()
                    .unwrap_or(V::Undefined),
            )
        }
        V::Str(s) => {
            let V::Int(i) = key else { return Some(V::Undefined) };
            Some(
                usize::try_from(*i)
                    .ok()
                    .and_then(|i| s.chars().nth(i))
                    .map(|c| V::Str(c.to_string()))
                    .unwrap_or(V::Undefined),
            )
        }
        _ => None,
    }
}

fn binary(op: &str, l: &V, r: &V) -> Option<V> {
    let ints = match (l, r) {
        (V::Int(a), V::Int(b)) => Some((*a, *b)),
        _ => None,
    };
    Some(match op {
        "==" => V::Bool(eq(l, r)),
        "!=" => V::Bool(!eq(l, r)),
        "<" | "<=" | ">" | ">=" => {
            let ord = match (l, r) {
                (V::Str(a), V::Str(b)) => a.cmp(b),
                _ => l.num()?.partial_cmp(&r.num()?)?,
            };
            V::Bool(match op {
                "<" => ord.is_lt(),
                "<=" => ord.is_le(),
                ">" => ord.is_gt(),
                _ => ord.is_ge(),
            })
        }
        "in" | "not in" => {
            let found = match r {
                V::Str(s) => s.contains(&l.text()),
                V::List(items) => items.iter().any(|x| eq(x, l)),
                V::Map(m) => m.iter().any(|(k, _)| eq(k, l)),
                _ => return None,
            };
            V::Bool(found == (op == "in"))
        }
        "~" => V::Str(format!("{}{}", l.text(), r.text())),
        "+" => match (l, r) {
            (V::Str(a), V::Str(b)) => V::Str(format!("{a}{b}")),
            (V::List(a), V::List(b)) => V::List(a.iter().chain(b).cloned().collect()),
            _ => match ints {
                Some((a, b)) => V::Int(a.checked_add(b)?),
                None => V::Float(l.num()? + r.num()?),
            },
        },
        "-" => match ints {
            Some((a, b)) => V::Int(a.checked_sub(b)?),
            None => V::Float(l.num()? - r.num()?),
        },
        "*" => match ints {
            Some((a, b)) => V::Int(a.checked_mul(b)?),
            None => V::Float(l.num()? * r.num()?),
        },
        "/" => {
            let d = r.num()?;
            if d == 0.0 {
                return None;
            }
            V::Float(l.num()? / d)
        }
        "//" => match ints {
            Some((a, b)) => V::Int(a.checked_div_euclid(b)?),
            None => {
                let d = r.num()?;
                if d == 0.0 {
                    return None;
                }
                V::Float((l.num()? / d).floor())
            }
        },
        "%" => match ints {
            Some((a, b)) => V::Int(a.checked_rem_euclid(b)?),
            None => {
                let d = r.num()?;
                if d == 0.0 {
                    return None;
                }
                V::Float(l.num()?.rem_euclid(d))
            }
        },
        "**" => match ints {
            Some((a, b)) if (0..=63).contains(&b) => V::Int(a.checked_pow(u32::try_from(b).ok()?)?),
            _ => V::Float(l.num()?.powf(r.num()?)),
        },
        _ => return None,
    })
}

fn to_float(v: &V) -> Option<f64> {
    match v {
        V::Str(s) => s.trim().parse().ok(),
        other => other.num(),
    }
}

fn arg(args: &[V], i: usize) -> Option<&V> {
    args.get(i)
}

fn call(name: &str, args: &[V]) -> Option<V> {
    Some(match name {
        "float" => V::Float(to_float(arg(args, 0)?).or_else(|| arg(args, 1).and_then(to_float))?),
        "int" => V::Int(
            to_float(arg(args, 0)?)
                .map(|f| f.trunc() as i64)
                .or_else(|| arg(args, 1).and_then(to_float).map(|f| f as i64))?,
        ),
        "bool" => V::Bool(arg(args, 0)?.truthy()),
        "iif" => {
            if arg(args, 0)?.truthy() {
                arg(args, 1).cloned().unwrap_or(V::Bool(true))
            } else {
                arg(args, 2).cloned().unwrap_or(V::Bool(false))
            }
        }
        "min" | "max" => {
            let items: Vec<V> = match args {
                [V::List(l)] => l.clone(),
                a => a.to_vec(),
            };
            let mut best: Option<(f64, V)> = None;
            for it in items {
                let n = it.num()?;
                if best
                    .as_ref()
                    .is_none_or(|(b, _)| if name == "min" { n < *b } else { n > *b })
                {
                    best = Some((n, it));
                }
            }
            best?.1
        }
        "range" => {
            let n: Vec<i64> = args
                .iter()
                .map(|a| match a {
                    V::Int(i) => Some(*i),
                    _ => None,
                })
                .collect::<Option<_>>()?;
            let (start, stop, step) = match n.as_slice() {
                [stop] => (0, *stop, 1),
                [start, stop] => (*start, *stop, 1),
                [start, stop, step] if *step != 0 => (*start, *stop, *step),
                _ => return None,
            };
            let count = stop.checked_sub(start)?.checked_div(step)?.max(0);
            if count > MAX_RANGE {
                return None;
            }
            V::List(
                (0..count)
                    .map(|k| V::Int(start.saturating_add(k.saturating_mul(step))))
                    .collect(),
            )
        }
        _ => return None,
    })
}

fn filter(name: &str, v: V, args: &[V]) -> Option<V> {
    Some(match name {
        "float" => match to_float(&v) {
            Some(f) => V::Float(f),
            None => V::Float(to_float(arg(args, 0)?)?),
        },
        "int" => match to_float(&v) {
            Some(f) => V::Int(f.trunc() as i64),
            None => V::Int(to_float(arg(args, 0)?)? as i64),
        },
        "round" => {
            let n = match arg(args, 0) {
                Some(V::Int(n)) if (0..=10).contains(n) => *n as i32,
                Some(_) => return None,
                None => 0,
            };
            let x = to_float(&v)?;
            let p = 10f64.powi(n);
            let method = arg(args, 1).map(V::text).unwrap_or_default();
            let r = match method.as_str() {
                "floor" => (x * p).floor() / p,
                "ceil" => (x * p).ceil() / p,
                _ => (x * p).round() / p,
            };
            V::Float(r)
        }
        "abs" => match v {
            V::Int(i) => V::Int(i.checked_abs()?),
            other => V::Float(to_float(&other)?.abs()),
        },
        "multiply" => V::Float(to_float(&v)? * to_float(arg(args, 0)?)?),
        "lower" => V::Str(v.text().to_lowercase()),
        "upper" => V::Str(v.text().to_uppercase()),
        "capitalize" => {
            let t = v.text().to_lowercase();
            let mut c = t.chars();
            V::Str(
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default(),
            )
        }
        "title" => V::Str(
            v.text()
                .split(' ')
                .map(|w| {
                    let mut c = w.chars();
                    c.next()
                        .map(|f| {
                            f.to_uppercase()
                                .chain(c.flat_map(char::to_lowercase))
                                .collect::<String>()
                        })
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(" "),
        ),
        "trim" => V::Str(v.text().trim().to_owned()),
        "string" => V::Str(v.text()),
        "replace" => V::Str(v.text().replace(&arg(args, 0)?.text(), &arg(args, 1)?.text())),
        "default" | "d" => {
            let boolean = arg(args, 1).is_some_and(V::truthy);
            if matches!(v, V::Undefined) || (boolean && !v.truthy()) {
                arg(args, 0).cloned().unwrap_or(V::Str(String::new()))
            } else {
                v
            }
        }
        "is_defined" => {
            if matches!(v, V::Undefined) {
                return None;
            }
            v
        }
        "bool" => V::Bool(match &v {
            V::Str(s) => matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "true" | "yes" | "on" | "1" | "enable"
            ),
            other => other.truthy(),
        }),
        "length" | "count" => {
            let n = match &v {
                V::Str(s) => s.chars().count(),
                V::List(l) => l.len(),
                V::Map(m) => m.len(),
                _ => return None,
            };
            V::Int(i64::try_from(n).ok()?)
        }
        "first" => match v {
            V::List(l) => l.into_iter().next().unwrap_or(V::Undefined),
            V::Str(s) => s
                .chars()
                .next()
                .map(|c| V::Str(c.to_string()))
                .unwrap_or(V::Undefined),
            _ => return None,
        },
        "last" => match v {
            V::List(l) => l.into_iter().next_back().unwrap_or(V::Undefined),
            V::Str(s) => s
                .chars()
                .next_back()
                .map(|c| V::Str(c.to_string()))
                .unwrap_or(V::Undefined),
            _ => return None,
        },
        "join" => {
            let sep = arg(args, 0).map(V::text).unwrap_or_default();
            match v {
                V::List(l) => V::Str(l.iter().map(V::text).collect::<Vec<_>>().join(&sep)),
                _ => return None,
            }
        }
        "list" => match v {
            V::List(l) => V::List(l),
            V::Str(s) => V::List(s.chars().map(|c| V::Str(c.to_string())).collect()),
            V::Map(m) => V::List(m.into_iter().map(|(k, _)| k).collect()),
            _ => return None,
        },
        "tojson" | "to_json" => V::Str(v.json()),
        "from_json" => V::from_json(&serde_json::from_str(&v.text()).ok()?),
        _ => return None,
    })
}

/// Runs a template with its variables (`value`, `value_json`); its text, or
/// none when it fails.
pub fn render(src: &str, vars: Vec<(String, V)>) -> Option<String> {
    let ps = pieces(src)?;
    let mut it = ps.into_iter().peekable();
    let (tree, _) = nodes(&mut it, &[], 0)?;
    let mut run = Run {
        fuel: FUEL,
        vars,
        out: String::new(),
    };
    run.run(&tree)?;
    Some(run.out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn r(src: &str, j: serde_json::Value) -> Option<String> {
        render(
            src,
            vec![
                ("value".into(), V::Str(j.to_string())),
                ("value_json".into(), V::from_json(&j)),
            ],
        )
    }

    #[test]
    fn what_real_configs_write() {
        let j = json!({"value": 255, "tempc": 21.37, "state": "ON", "ENERGY": {"Power": 12}, "list": [1, 2, 3], "battery": "88"});
        for (src, want) in [
            // Z-Wave JS UI's value maps.
            (
                "{{ {0: 'closed', 255: 'open'}[value_json.value] | default('unknown') }}",
                "open",
            ),
            (
                "{{ {0: 'closed'}[value_json.value] | default('unknown') }}",
                "unknown",
            ),
            // OpenMQTTGateway's.
            (
                "{% if value_json.tempc is defined %}{{ value_json.tempc | round(1) }}{% endif %}",
                "21.4",
            ),
            ("{{ value_json.tempc | is_defined }}", "21.37"),
            // rtl_433's and others' arithmetic.
            ("{{ (float(value_json.tempc) * 9 / 5 + 32) | round(1) }}", "70.5"),
            ("{{ value_json.battery | int > 50 }}", "True"),
            ("{{ 'on' if value_json.state == 'ON' else 'off' }}", "on"),
            ("{{ iif(value_json.value > 100, 'high', 'low') }}", "high"),
            ("{{ value_json['ENERGY'].Power }}", "12"),
            ("{{ value_json.ENERGY.Power * 1.0 }}", "12.0"),
            ("{{ value_json.list | join(',') }}", "1,2,3"),
            ("{{ value_json.list | length }}", "3"),
            ("{{ value_json.list[-1] }}", "3"),
            ("{{ value_json.state | lower }}", "on"),
            (
                "{{ 7 // 2 }} {{ 7 % 3 }} {{ 2 ** 10 }} {{ 7 / 2 }}",
                "3 1 1024 3.5",
            ),
            ("{{ value_json.missing | default(0) + 1 }}", "1"),
            (
                "{{ 'x' in 'xyz' and 2 in value_json.list and 9 not in value_json.list }}",
                "True",
            ),
            (
                "{%- if value_json.value == 255 -%} full {%- else -%} not {%- endif -%}",
                "full",
            ),
            ("{% set t = value_json.tempc %}{{ t | round(0) | int }}", "21"),
            ("{% for i in value_json.list %}{{ i }}{% endfor %}", "123"),
            ("{% for i in [] %}x{% else %}empty{% endfor %}", "empty"),
            ("{{ value_json.state ~ '!' }}", "ON!"),
            ("{{ none }} {{ true }} {{ value_json.nothing }}", "None True "),
            (
                "{{ value_json | tojson }}",
                r#"{"value": 255, "tempc": 21.37, "state": "ON", "ENERGY": {"Power": 12}, "list": [1, 2, 3], "battery": "88"}"#,
            ),
            ("{# a comment #}{{ 'a' }}", "a"),
        ] {
            assert_eq!(r(src, j.clone()).as_deref(), Some(want), "{src}");
        }
    }

    #[test]
    fn what_fails_gives_nothing() {
        let j = json!({"a": 1});
        for src in [
            "{{ value_json.missing.deeper }}",
            "{{ value_json.a | is_defined }}{{ value_json.b | is_defined }}",
            "{{ 1 / 0 }}",
            "{{ 'x' | float }}",
            "{{ states('sensor.x') }}",
            "{{ value_json.a | nosuchfilter }}",
            "{% if %}",
            "{% if true %}no end",
            "{{ unclosed",
            "{{ 'open string }}",
            "{% for i in range(100000) %}x{% endfor %}",
            "{% macro m() %}{% endmacro %}",
        ] {
            assert_eq!(r(src, j.clone()), None, "{src}");
        }
        assert_eq!(r("{{ 'x' | float(0) }}", j.clone()).as_deref(), Some("0.0"));
    }

    #[test]
    fn nothing_a_template_says_takes_the_stack_or_the_memory() {
        let j = serde_json::json!({"a": "x"});
        let long = |head: &str, piece: &str, tail: &str| {
            format!("{{{{ {head}{}{tail} }}}}", piece.repeat(4000 / piece.len()))
        };
        for t in [
            long("", "+", "1"),
            long("", "-", "1"),
            long("", "not ", "1"),
            long("1", "+1", ""),
            long("1", "*1", ""),
            long("1", "~1", ""),
            long("1", "==1", ""),
            long("1", " or 1", ""),
            long("1", " and 1", ""),
            long("1", " is none", ""),
            long("value_json", ".a", ""),
            long("value_json", "[1]", ""),
            long("1", "|int", ""),
        ] {
            assert_eq!(r(&t, j.clone()), None, "{}", &t[..20]);
        }
        // Twice as long, or twice as many, each time.
        for grow in [
            "a ~ a",
            "a + a",
            "[a, a]",
            "a | replace('x', a)",
            "[a, a] | join(a)",
        ] {
            let t = format!(
                "{{% set a = 'xx' %}}{}{{{{ a | length }}}}",
                format!("{{% set a = {grow} %}}").repeat(100)
            );
            assert_eq!(r(&t, j.clone()), None, "{grow}");
        }
        // As long as the numbers go.
        for range in [
            "-9223372036854775807, 9223372036854775807",
            "0, -9223372036854775807 - 1, -1",
            "9223372036854775806, 9223372036854775807, 1",
        ] {
            r(&format!("{{{{ range({range}) | length }}}}"), j.clone());
        }
    }

    #[test]
    fn its_budget_and_limits_hold() {
        let j = json!({});
        // A loop of loops: runs out of fuel, not of time.
        let src = "{% for a in range(1000) %}{% for b in range(1000) %}x{% endfor %}{% endfor %}";
        assert_eq!(r(src, j.clone()), None);
        // Nesting past its depth.
        let deep = format!("{{{{ {}1{} }}}}", "(".repeat(200), ")".repeat(200));
        assert_eq!(r(&deep, j.clone()), None);
        let neg = format!("{{{{ {}1 }}}}", "-".repeat(200));
        assert_eq!(r(&neg, j.clone()), None);
        // Text past its size.
        let big = "{% for a in range(1000) %}{{ 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx' }}{% endfor %}";
        assert_eq!(r(big, j), None);
    }
}
