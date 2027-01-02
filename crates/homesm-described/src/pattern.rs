//! The `pattern` of a set-up field: a small subset of regular expressions,
//! run without backtracking, so its cost grows only with the length of the
//! text and of the pattern.
//!
//! Supported: literals; `.`; classes `[a-z_-]` and `[^...]`; `\d \w \s` and
//! `\D \W \S`; escaped characters; groups `( )` and `(?: )`; `|`; `* + ?`
//! and `{n}`, `{n,}`, `{n,m}` (up to 100); anchors `^` and `$`. As in JSON
//! Schema, a pattern matches anywhere in the text unless it is anchored. A
//! description whose pattern uses anything else is refused when it is read.

/// The longest compiled pattern, in instructions.
const MAX_PROGRAM: usize = 2000;
/// The longest compiled pattern over what a device announces on the network
/// (an mDNS entry's name or TXT value), in instructions, so that matching
/// the answers of a search stays within [`crate::limits::MATCH_STEPS`].
pub const MDNS_PROGRAM: usize = 200;
/// The largest count in `{n,m}`.
const MAX_REPEAT: u32 = 100;
/// How deeply groups may nest.
const MAX_DEPTH: usize = 16;

#[derive(Debug, Clone)]
struct Class {
    negated: bool,
    ranges: Vec<(char, char)>,
}

impl Class {
    fn matches(&self, c: char) -> bool {
        self.ranges.iter().any(|(a, b)| (*a..=*b).contains(&c)) != self.negated
    }
}

#[derive(Debug, Clone)]
enum Node {
    Char(char),
    Any,
    Class(Class),
    Bol,
    Eol,
    /// Alternatives, each a sequence.
    Group(Vec<Vec<Node>>),
    Repeat(Box<Node>, u32, Option<u32>),
}

#[derive(Debug, Clone, Copy)]
enum Inst {
    Char(char),
    Any,
    Class(usize),
    Split(usize, usize),
    Jmp(usize),
    Bol,
    Eol,
    Match,
}

#[derive(Debug, Clone)]
pub struct Pattern {
    prog: Vec<Inst>,
    classes: Vec<Class>,
}

/// The alternatives at the top of a pattern, parsed.
fn parse(src: &str) -> Result<Vec<Vec<Node>>, String> {
    let mut p = Parser {
        s: src.chars().collect(),
        i: 0,
    };
    let alts = p.alternatives(0)?;
    if p.i < p.s.len() {
        return Err(format!("unexpected '{}' at {}", p.s[p.i], p.i));
    }
    Ok(alts)
}

/// Whether a pattern is anchored as a whole: each of its alternatives at the
/// top begins with `^` and ends with `$` (an escaped `\$` is a character, not
/// the end). `^a|b$` is not: it matches any text that begins with `a`.
pub fn anchored(src: &str) -> Result<bool, String> {
    let alts = parse(src)?;
    Ok(alts
        .iter()
        .all(|seq| matches!(seq.first(), Some(Node::Bol)) && matches!(seq.last(), Some(Node::Eol))))
}

/// The fixed characters each alternative at the top begins with after `^`:
/// `^plug-[0-9]+$|^ep1$` gives `plug-` and `ep1`. A character that may be
/// left out, repeated or one of several ends the fixed part.
pub fn fixed_starts(src: &str) -> Result<Vec<String>, String> {
    let alts = parse(src)?;
    Ok(alts
        .iter()
        .map(|seq| {
            let mut out = String::new();
            for (k, n) in seq.iter().enumerate() {
                match n {
                    Node::Bol if k == 0 => {}
                    Node::Char(c) => out.push(*c),
                    _ => break,
                }
            }
            out
        })
        .collect())
}

impl Pattern {
    pub fn new(src: &str) -> Result<Pattern, String> {
        Pattern::within(src, MAX_PROGRAM)
    }

    /// A pattern of at most `max` instructions.
    pub fn within(src: &str, max: usize) -> Result<Pattern, String> {
        let alts = parse(src)?;
        let mut c = Compiler {
            prog: Vec::new(),
            classes: Vec::new(),
            max: max.min(MAX_PROGRAM),
        };
        c.alternatives(&alts)?;
        c.push(Inst::Match)?;
        Ok(Pattern {
            prog: c.prog,
            classes: c.classes,
        })
    }

    pub fn is_match(&self, text: &str) -> bool {
        let mut budget = u64::MAX;
        self.is_match_within(text, &mut budget).unwrap_or(false)
    }

    /// As [`Pattern::is_match`], counting each step (a thread taken or moved
    /// on) against `budget`: `None`, and no answer, once it is spent.
    pub fn is_match_within(&self, text: &str, budget: &mut u64) -> Option<bool> {
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut seen = vec![usize::MAX; self.prog.len()];
        let mut stack = Vec::new();
        let mut now = Vec::new();
        let mut next = Vec::new();
        for pos in 0..=len {
            // A match may start anywhere.
            if self.add(&mut now, &mut seen, &mut stack, (0, pos, len), budget)? {
                return Some(true);
            }
            let Some(&c) = chars.get(pos) else {
                break;
            };
            next.clear();
            for &pc in &now {
                *budget = budget.checked_sub(1)?;
                let ok = match self.prog[pc] {
                    Inst::Char(x) => x == c,
                    Inst::Any => c != '\n',
                    Inst::Class(i) => self.classes[i].matches(c),
                    _ => false,
                };
                if ok && self.add(&mut next, &mut seen, &mut stack, (pc + 1, pos + 1, len), budget)? {
                    return Some(true);
                }
            }
            std::mem::swap(&mut now, &mut next);
        }
        Some(false)
    }

    /// Adds the thread at `pc` and everything it reaches without reading a
    /// character, at `pos` of a text of `len` characters. Returns true when
    /// that reaches the end of the pattern; `None` once `budget` is spent.
    fn add(
        &self,
        list: &mut Vec<usize>,
        seen: &mut [usize],
        stack: &mut Vec<usize>,
        (pc, pos, len): (usize, usize, usize),
        budget: &mut u64,
    ) -> Option<bool> {
        stack.clear();
        stack.push(pc);
        while let Some(pc) = stack.pop() {
            *budget = budget.checked_sub(1)?;
            if seen[pc] == pos {
                continue;
            }
            seen[pc] = pos;
            match self.prog[pc] {
                Inst::Jmp(x) => stack.push(x),
                Inst::Split(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                Inst::Bol => {
                    if pos == 0 {
                        stack.push(pc + 1);
                    }
                }
                Inst::Eol => {
                    if pos == len {
                        stack.push(pc + 1);
                    }
                }
                Inst::Match => return Some(true),
                Inst::Char(_) | Inst::Any | Inst::Class(_) => list.push(pc),
            }
        }
        Some(false)
    }
}

struct Parser {
    s: Vec<char>,
    i: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn next(&mut self) -> Result<char, String> {
        let c = self.peek().ok_or("the pattern ends too early")?;
        self.i += 1;
        Ok(c)
    }

    fn alternatives(&mut self, depth: usize) -> Result<Vec<Vec<Node>>, String> {
        let mut alts = vec![self.sequence(depth)?];
        while self.peek() == Some('|') {
            self.i += 1;
            alts.push(self.sequence(depth)?);
        }
        Ok(alts)
    }

    fn sequence(&mut self, depth: usize) -> Result<Vec<Node>, String> {
        let mut seq = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom(depth)?;
            seq.push(self.quantifier(atom)?);
        }
        Ok(seq)
    }

    fn atom(&mut self, depth: usize) -> Result<Node, String> {
        match self.next()? {
            '(' => {
                if depth >= MAX_DEPTH {
                    return Err("groups nest too deeply".into());
                }
                if self.peek() == Some('?') {
                    self.i += 1;
                    if self.next()? != ':' {
                        return Err("only (?: ) groups are supported".into());
                    }
                }
                let alts = self.alternatives(depth + 1)?;
                if self.next()? != ')' {
                    return Err("a group is not closed".into());
                }
                Ok(Node::Group(alts))
            }
            '[' => self.class(),
            '.' => Ok(Node::Any),
            '^' => Ok(Node::Bol),
            '$' => Ok(Node::Eol),
            '\\' => self.escape(),
            c @ ('*' | '+' | '?') => Err(format!("'{c}' has nothing to repeat")),
            c => Ok(Node::Char(c)),
        }
    }

    fn quantifier(&mut self, atom: Node) -> Result<Node, String> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.i += 1;
                (0, None)
            }
            Some('+') => {
                self.i += 1;
                (1, None)
            }
            Some('?') => {
                self.i += 1;
                (0, Some(1))
            }
            Some('{') => match self.counts() {
                Some(c) => c,
                None => return Ok(atom),
            },
            _ => return Ok(atom),
        };
        // A lazy quantifier matches the same texts.
        if self.peek() == Some('?') {
            self.i += 1;
        }
        if min > MAX_REPEAT || max.is_some_and(|m| m > MAX_REPEAT || m < min) {
            return Err(format!(
                "a count must be at most {MAX_REPEAT}, and min at most max"
            ));
        }
        if matches!(atom, Node::Bol | Node::Eol) {
            return Err("an anchor cannot be repeated".into());
        }
        Ok(Node::Repeat(Box::new(atom), min, max))
    }

    /// `{n}`, `{n,}` or `{n,m}`; anything else leaves `{` a literal.
    fn counts(&mut self) -> Option<(u32, Option<u32>)> {
        let start = self.i;
        self.i += 1;
        let number = |p: &mut Parser| -> Option<u32> {
            let from = p.i;
            while p.peek().is_some_and(|c| c.is_ascii_digit()) {
                p.i += 1;
            }
            if p.i == from || p.i - from > 4 {
                return None;
            }
            p.s[from..p.i].iter().collect::<String>().parse().ok()
        };
        let parsed = (|| {
            let min = number(self)?;
            match self.peek()? {
                '}' => {
                    self.i += 1;
                    Some((min, Some(min)))
                }
                ',' => {
                    self.i += 1;
                    if self.peek()? == '}' {
                        self.i += 1;
                        return Some((min, None));
                    }
                    let max = number(self)?;
                    (self.peek()? == '}').then(|| {
                        self.i += 1;
                        (min, Some(max))
                    })
                }
                _ => None,
            }
        })();
        if parsed.is_none() {
            self.i = start;
        }
        parsed
    }

    fn escape(&mut self) -> Result<Node, String> {
        let c = self.next()?;
        if let Some(class) = class_escape(c) {
            return Ok(Node::Class(class));
        }
        Ok(Node::Char(escaped_char(c)?))
    }

    fn class(&mut self) -> Result<Node, String> {
        let mut negated = false;
        if self.peek() == Some('^') {
            negated = true;
            self.i += 1;
        }
        let mut ranges = Vec::new();
        let mut first = true;
        loop {
            let c = self.next()?;
            if c == ']' && !first {
                break;
            }
            first = false;
            let lo = if c == '\\' {
                let e = self.next()?;
                if let Some(class) = class_escape(e) {
                    if class.negated {
                        return Err("\\D, \\W and \\S are not supported inside [ ]".into());
                    }
                    ranges.extend(class.ranges);
                    continue;
                }
                escaped_char(e)?
            } else {
                c
            };
            if self.peek() == Some('-') && self.s.get(self.i + 1).is_some_and(|c| *c != ']') {
                self.i += 1;
                let mut hi = self.next()?;
                if hi == '\\' {
                    hi = escaped_char(self.next()?)?;
                }
                if hi < lo {
                    return Err(format!("the range {lo}-{hi} is reversed"));
                }
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        Ok(Node::Class(Class { negated, ranges }))
    }
}

fn class_escape(c: char) -> Option<Class> {
    let digits = vec![('0', '9')];
    let word = vec![('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')];
    let space = vec![
        (' ', ' '),
        ('\t', '\t'),
        ('\n', '\n'),
        ('\r', '\r'),
        ('\u{b}', '\u{c}'),
    ];
    let (negated, ranges) = match c {
        'd' => (false, digits),
        'D' => (true, digits),
        'w' => (false, word),
        'W' => (true, word),
        's' => (false, space),
        'S' => (true, space),
        _ => return None,
    };
    Some(Class { negated, ranges })
}

fn escaped_char(c: char) -> Result<char, String> {
    Ok(match c {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        'f' => '\u{c}',
        'v' => '\u{b}',
        c if c.is_ascii_alphanumeric() => return Err(format!("\\{c} is not supported")),
        c => c,
    })
}

struct Compiler {
    prog: Vec<Inst>,
    classes: Vec<Class>,
    max: usize,
}

impl Compiler {
    fn push(&mut self, inst: Inst) -> Result<usize, String> {
        if self.prog.len() >= self.max {
            return Err("the pattern is too long".into());
        }
        self.prog.push(inst);
        Ok(self.prog.len() - 1)
    }

    fn alternatives(&mut self, alts: &[Vec<Node>]) -> Result<(), String> {
        let mut jumps = Vec::new();
        for (k, seq) in alts.iter().enumerate() {
            if k + 1 < alts.len() {
                let split = self.push(Inst::Split(0, 0))?;
                let start = self.prog.len();
                self.sequence(seq)?;
                jumps.push(self.push(Inst::Jmp(0))?);
                self.prog[split] = Inst::Split(start, self.prog.len());
            } else {
                self.sequence(seq)?;
            }
        }
        let end = self.prog.len();
        for j in jumps {
            self.prog[j] = Inst::Jmp(end);
        }
        Ok(())
    }

    fn sequence(&mut self, seq: &[Node]) -> Result<(), String> {
        seq.iter().try_for_each(|n| self.node(n))
    }

    fn node(&mut self, node: &Node) -> Result<(), String> {
        match node {
            Node::Char(c) => drop(self.push(Inst::Char(*c))?),
            Node::Any => drop(self.push(Inst::Any)?),
            Node::Class(c) => {
                self.classes.push(c.clone());
                self.push(Inst::Class(self.classes.len() - 1))?;
            }
            Node::Bol => drop(self.push(Inst::Bol)?),
            Node::Eol => drop(self.push(Inst::Eol)?),
            Node::Group(alts) => self.alternatives(alts)?,
            Node::Repeat(inner, min, max) => {
                for _ in 0..*min {
                    self.node(inner)?;
                }
                match max {
                    None => {
                        let split = self.push(Inst::Split(0, 0))?;
                        let body = self.prog.len();
                        self.node(inner)?;
                        self.push(Inst::Jmp(split))?;
                        self.prog[split] = Inst::Split(body, self.prog.len());
                    }
                    Some(max) => {
                        for _ in *min..*max {
                            let split = self.push(Inst::Split(0, 0))?;
                            let body = self.prog.len();
                            self.node(inner)?;
                            self.prog[split] = Inst::Split(body, self.prog.len());
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, t: &str) -> bool {
        Pattern::new(p).unwrap().is_match(t)
    }

    #[test]
    fn matches_like_json_schema() {
        assert!(m("^[A-Za-z0-9_-]+$", "kitchen_plug-2"));
        assert!(!m("^[A-Za-z0-9_-]+$", "kitchen/plug"));
        assert!(!m("^[A-Za-z0-9_-]+$", ""));
        assert!(m("ab", "xxabyy"), "unanchored patterns match anywhere");
        assert!(!m("^ab", "xab"));
        assert!(m("^(on|off)$", "off"));
        assert!(!m("^(on|off)$", "of"));
        assert!(m(r"^\d{1,3}(\.\d{1,3}){3}$", "192.168.1.20"));
        assert!(!m(r"^\d{1,3}(\.\d{1,3}){3}$", "192.168.1"));
        assert!(m("^a{2,}$", "aaaa"));
        assert!(!m("^a{2,}$", "a"));
        assert!(m(r"^[^\s]+$", "x.y"));
        assert!(!m(r"^\S+$", "x y"));
        assert!(m("^(?:a|b)*c$", "ababc"));
        assert!(m("x{", "x{"), "a brace that is no count is a literal");
        assert!(m(r"^\w+\.local$", "hub_1.local"));
    }

    #[test]
    fn costs_stay_linear() {
        // The classic case that makes a backtracking engine take forever.
        let p = Pattern::new("^(a+)+$").unwrap();
        let text = format!("{}!", "a".repeat(5000));
        assert!(!p.is_match(&text));
    }

    #[test]
    fn anchored_means_every_alternative_and_a_budget_ends_a_match() {
        assert!(anchored("^example-plug-[0-9a-f]{6}$").unwrap());
        assert!(anchored("^a$|^b$").unwrap());
        assert!(anchored("^(?:a|.*)$").unwrap());
        assert!(
            !anchored("^example|.*$").unwrap(),
            "each alternative half anchored"
        );
        assert!(!anchored("^a|b$").unwrap());
        assert!(!anchored(r"^abc\$").unwrap(), "an escaped $ is a character");
        assert!(!anchored("abc").unwrap());
        assert_eq!(fixed_starts("^plug-[0-9]+$|^ep1$").unwrap(), ["plug-", "ep1"]);
        assert_eq!(fixed_starts("^.*$").unwrap(), [""]);
        assert_eq!(fixed_starts("^ab?c$").unwrap(), ["a"]);
        assert!(Pattern::within("^a{100}$", MDNS_PROGRAM).is_ok());
        assert!(Pattern::within("^a{100}b{100}$", MDNS_PROGRAM).is_err());
        let p = Pattern::new("^(a|b)*c$").unwrap();
        let mut budget = 10;
        assert_eq!(p.is_match_within(&"ab".repeat(50), &mut budget), None);
        let mut budget = 100_000;
        assert_eq!(p.is_match_within("ababc", &mut budget), Some(true));
    }

    #[test]
    fn refuses_what_it_does_not_support() {
        for p in [r"\bword", "(?=x)", "a**", "(", "[z-a]", "a{1,500}", r"[\D]", "*a"] {
            assert!(Pattern::new(p).is_err(), "{p}");
        }
    }
}
