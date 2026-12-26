//! Tokens, and as much of C's preprocessor as Goose's output uses.

use super::{fail, Res};
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Ident,
    Number,
    String,
    Char,
    Punct,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Kind,
    pub text: Rc<str>,
    pub line: u32,
    spaced: bool,
    /// The macros this came out of, which are not expanded in it again.
    hidden: Option<Rc<Hidden>>,
}

#[derive(Debug)]
struct Hidden(Rc<str>, Option<Rc<Hidden>>);

impl Token {
    pub fn is(&self, s: &str) -> bool {
        &*self.text == s && matches!(self.kind, Kind::Punct | Kind::Ident)
    }
    fn hides(&self, name: &str) -> bool {
        let mut h = self.hidden.as_ref();
        while let Some(x) = h {
            if &*x.0 == name {
                return true;
            }
            h = x.1.as_ref();
        }
        false
    }
}

struct Macro {
    /// The parameters, and whether the last takes all the rest.
    params: Option<(Vec<Rc<str>>, bool)>,
    body: Vec<Token>,
}

const PUNCTUATION: [&str; 47] = [
    "...", "<<=", ">>=", "->", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=",
    "|=", "^=", "##", "{", "}", "(", ")", "[", "]", ";", ",", ":", "?", "~", "!", "+", "-", "*", "/", "%", "&", "|", "^", "<",
    ">", "=", ".",
];

fn tokens(line: &str, number: u32, out: &mut Vec<Token>) -> Res<()> {
    let b = line.as_bytes();
    let (mut i, mut spaced) = (0, false);
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            (i, spaced) = (i + 1, true);
            continue;
        }
        let from = i;
        let kind = if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            Kind::Ident
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'.' | b'_') || (matches!(b[i], b'+' | b'-') && matches!(b[i - 1] | 32, b'e' | b'p') && !(line[from..].starts_with("0x") && b[i - 1] | 32 == b'e'))) {
                i += 1;
            }
            Kind::Number
        } else if c == b'"' || c == b'\'' {
            i += 1;
            while i < b.len() && b[i] != c {
                i += 1 + (b[i] == b'\\') as usize;
            }
            i += 1;
            if i > b.len() {
                return fail(number, "a string that does not end");
            }
            if c == b'"' { Kind::String } else { Kind::Char }
        } else if let Some(p) = PUNCTUATION.iter().find(|p| line[i..].starts_with(**p)) {
            i += p.len();
            Kind::Punct
        } else if matches!(c, b'#' | b'\\' | b'@' | b'$' | b'`') {
            i += 1;
            Kind::Punct
        } else {
            return fail(number, &format!("{:?} outside a string", &line[i..].chars().next()));
        };
        out.push(Token { kind, text: line[from..i].into(), line: number, spaced, hidden: None });
        spaced = false;
    }
    Ok(())
}

/// The text without comments, each line with those that continue it, and its number.
fn lines(text: &str) -> Vec<(u32, String)> {
    let b = text.as_bytes();
    let mut out = vec![];
    let (mut line, mut first, mut number) = (vec![], 1, 1);
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' if b.get(i + 1) == Some(&b'\n') => (i, number) = (i + 2, number + 1),
            b'\\' if b.get(i + 1) == Some(&b'\r') && b.get(i + 2) == Some(&b'\n') => (i, number) = (i + 3, number + 1),
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < b.len() && !b[i..].starts_with(b"*/") {
                    number += (b[i] == b'\n') as u32;
                    i += 1;
                }
                i += 2;
                line.push(b' ');
            }
            q @ (b'"' | b'\'') => {
                line.push(q);
                i += 1;
                while i < b.len() && b[i] != q && b[i] != b'\n' {
                    let n = 1 + (b[i] == b'\\') as usize;
                    line.extend_from_slice(&b[i..(i + n).min(b.len())]);
                    i += n;
                }
                if b.get(i) == Some(&q) {
                    line.push(q);
                    i += 1;
                }
            }
            b'\n' => {
                out.push((first, String::from_utf8_lossy(&line).into_owned()));
                line.clear();
                (i, number) = (i + 1, number + 1);
                first = number;
            }
            c => {
                line.push(c);
                i += 1;
            }
        }
    }
    out.push((first, String::from_utf8_lossy(&line).into_owned()));
    out
}

pub struct Preprocessor<'a> {
    macros: HashMap<Rc<str>, Rc<Macro>>,
    headers: &'a dyn Fn(&str) -> Option<Cow<'static, str>>,
    out: Vec<Token>,
}

impl<'a> Preprocessor<'a> {
    pub fn run(text: &str, defines: &[(&str, &str)], headers: &'a dyn Fn(&str) -> Option<Cow<'static, str>>) -> Res<Vec<Token>> {
        let mut p = Preprocessor { macros: HashMap::new(), headers, out: vec![] };
        for (name, value) in defines {
            let mut body = vec![];
            tokens(value, 0, &mut body)?;
            p.macros.insert((*name).into(), Rc::new(Macro { params: None, body }));
        }
        p.text(text)?;
        Ok(p.out)
    }

    fn text(&mut self, text: &str) -> Res<()> {
        // For each #if: whether this part counts, whether one before it did, whether what is around does.
        let mut ifs: Vec<(bool, bool, bool)> = vec![];
        let mut pending: Vec<Token> = vec![];
        for (n, l) in lines(text) {
            let on = ifs.last().is_none_or(|i| i.0);
            let Some(d) = l.trim_start().strip_prefix('#') else {
                if on {
                    tokens(&l, n, &mut pending)?;
                }
                continue;
            };
            if on && !pending.is_empty() {
                let expanded = self.expand(std::mem::take(&mut pending))?;
                self.out.extend(expanded);
            }
            let d = d.trim();
            let (word, rest) = d.split_at(d.find(|c: char| !c.is_alphanumeric()).unwrap_or(d.len()));
            match word {
                "if" => {
                    let v = on && self.condition(rest, n)?;
                    ifs.push((v, v, on));
                }
                "ifdef" | "ifndef" => {
                    let v = on && self.macros.contains_key(rest.trim()) == (word == "ifdef");
                    ifs.push((v, v, on));
                }
                "elif" => {
                    let Some((_, before, around)) = ifs.pop() else { return fail(n, "#elif without #if") };
                    let v = around && !before && self.condition(rest, n)?;
                    ifs.push((v, before || v, around));
                }
                "else" => {
                    let Some((_, before, around)) = ifs.pop() else { return fail(n, "#else without #if") };
                    ifs.push((around && !before, true, around));
                }
                "endif" => drop(ifs.pop()),
                _ if !on => {}
                "define" => self.define(rest, n)?,
                "undef" => drop(self.macros.remove(rest.trim())),
                "include" => {
                    let name = rest.trim().trim_matches(|c| matches!(c, '<' | '>' | '"'));
                    let Some(h) = (self.headers)(name) else { return fail(n, &format!("no header {name}")) };
                    self.text(&h)?;
                }
                "error" => return fail(n, rest.trim()),
                "pragma" if rest.trim().starts_with("pack(") => {
                    let name = if rest.contains("push") { "__pack_push" } else { "__pack_pop" };
                    self.out.push(Token { kind: Kind::Ident, text: name.into(), line: n, spaced: true, hidden: None });
                }
                "pragma" | "" | "line" | "warning" => {}
                _ => return fail(n, &format!("#{word}")),
            }
        }
        let expanded = self.expand(pending)?;
        self.out.extend(expanded);
        Ok(())
    }

    fn define(&mut self, text: &str, line: u32) -> Res<()> {
        let mut t = vec![];
        tokens(text, line, &mut t)?;
        if t.is_empty() {
            return fail(line, "#define of nothing");
        }
        let name = t[0].text.clone();
        let mut at = 1;
        let mut params = None;
        if t.get(1).is_some_and(|p| p.is("(") && !p.spaced) {
            let (mut list, mut rest) = (vec![], false);
            at = 2;
            while !t[at].is(")") {
                match &*t[at].text {
                    "," => {}
                    "..." => {
                        rest = true;
                        list.push("__VA_ARGS__".into());
                    }
                    _ => list.push(t[at].text.clone()),
                }
                at += 1;
            }
            at += 1;
            params = Some((list, rest));
        }
        self.macros.insert(name, Rc::new(Macro { params, body: t.split_off(at.min(t.len())) }));
        Ok(())
    }

    fn expand(&self, input: Vec<Token>) -> Res<Vec<Token>> {
        let mut out = Vec::with_capacity(input.len());
        let mut todo: VecDeque<Token> = input.into();
        while let Some(t) = todo.pop_front() {
            if t.kind != Kind::Ident {
                out.push(t);
                continue;
            }
            let Some(m) = self.macros.get(&t.text).filter(|_| !t.hides(&t.text)).cloned() else {
                out.push(t);
                continue;
            };
            let mut args = vec![];
            if let Some((params, rest)) = &m.params {
                if !todo.front().is_some_and(|n| n.is("(")) {
                    out.push(t);
                    continue;
                }
                todo.pop_front();
                let (mut depth, mut arg) = (0, vec![]);
                loop {
                    let Some(a) = todo.pop_front() else { return fail(t.line, &format!("the arguments of {} do not end", t.text)) };
                    match &*a.text {
                        ")" if depth == 0 && a.kind == Kind::Punct => break,
                        "," if depth == 0 && a.kind == Kind::Punct && !(*rest && args.len() + 1 == params.len()) => {
                            args.push(std::mem::take(&mut arg));
                            continue;
                        }
                        "(" if a.kind == Kind::Punct => depth += 1,
                        ")" if a.kind == Kind::Punct => depth -= 1,
                        _ => {}
                    }
                    arg.push(a);
                }
                if !(params.is_empty() && arg.is_empty()) {
                    args.push(arg);
                }
                while args.len() < params.len() {
                    args.push(vec![]);
                }
                if args.len() > params.len() {
                    return fail(t.line, &format!("too many arguments for {}", t.text));
                }
            }
            let hidden = Some(Rc::new(Hidden(t.text.clone(), t.hidden.clone())));
            for mut b in self.substitute(&m, &args, &t)?.into_iter().rev() {
                // What was hidden in an argument stays so.
                b.hidden = match b.hidden.take() {
                    None => hidden.clone(),
                    Some(h) => Some(Rc::new(Hidden(t.text.clone(), join(Some(h), &t.hidden)))),
                };
                b.line = t.line;
                todo.push_front(b);
            }
        }
        Ok(out)
    }

    fn substitute(&self, m: &Macro, args: &[Vec<Token>], at: &Token) -> Res<Vec<Token>> {
        let none = (vec![], false);
        let params = &m.params.as_ref().unwrap_or(&none).0;
        let which = |t: &Token| params.iter().position(|p| t.kind == Kind::Ident && *p == t.text);
        let mut out: Vec<Token> = Vec::with_capacity(m.body.len());
        let mut full: Vec<Option<Vec<Token>>> = vec![None; args.len()];
        let mut i = 0;
        while i < m.body.len() {
            let t = &m.body[i];
            if t.is("#") && m.params.is_some() {
                if let Some(n) = m.body.get(i + 1).and_then(which) {
                    let mut s = String::new();
                    for (k, a) in args[n].iter().enumerate() {
                        if a.spaced && k > 0 {
                            s.push(' ');
                        }
                        s += &a.text;
                    }
                    let text = format!("{s:?}");
                    out.push(Token { kind: Kind::String, text: text.into(), line: at.line, spaced: t.spaced, hidden: None });
                    i += 2;
                    continue;
                }
            }
            let pastes = |i: usize| m.body.get(i).is_some_and(|t| t.is("##"));
            if t.is("##") {
                let mut right = match m.body.get(i + 1) {
                    Some(r) => which(r).map_or_else(|| vec![r.clone()], |n| args[n].clone()),
                    None => vec![],
                };
                if let (Some(l), false) = (out.pop(), right.is_empty()) {
                    let text = format!("{}{}", l.text, right[0].text);
                    let mut one = vec![];
                    tokens(&text, at.line, &mut one)?;
                    one[0].spaced = l.spaced;
                    out.extend(one);
                    out.extend(right.drain(1..));
                }
                i += 2;
                continue;
            }
            match which(t) {
                // Not expanded beside ##.
                Some(n) if pastes(i + 1) => out.extend(args[n].iter().cloned()),
                Some(n) => {
                    if full[n].is_none() {
                        full[n] = Some(self.expand(args[n].clone())?);
                    }
                    out.extend(full[n].as_ref().unwrap().iter().cloned());
                }
                None => out.push(t.clone()),
            }
            i += 1;
        }
        Ok(out)
    }

    fn condition(&self, text: &str, line: u32) -> Res<bool> {
        let mut t = vec![];
        tokens(text, line, &mut t)?;
        // `defined` is asked before anything is expanded.
        let mut out = vec![];
        let mut i = 0;
        let number = |v: bool, t: &Token| Token { kind: Kind::Number, text: if v { "1" } else { "0" }.into(), ..t.clone() };
        while i < t.len() {
            if t[i].is("defined") {
                let paren = t.get(i + 1).is_some_and(|p| p.is("("));
                let Some(name) = t.get(i + 1 + paren as usize) else { return fail(line, "defined what?") };
                out.push(number(self.macros.contains_key(&name.text) || &*name.text == "__has_builtin", &t[i]));
                i += 2 + 2 * paren as usize;
            } else if t[i].text.starts_with("__has_") {
                // None that `gosling` would have to translate.
                out.push(number(false, &t[i]));
                while i < t.len() && !t[i].is(")") {
                    i += 1;
                }
                i += 1;
            } else {
                out.push(t[i].clone());
                i += 1;
            }
        }
        let t = self.expand(out)?;
        let mut c = Condition { t: &t, at: 0, line };
        let v = c.ternary()?;
        if c.at != t.len() {
            return fail(line, &format!("#if with {:?} left over", t[c.at].text));
        }
        Ok(v != 0)
    }
}

fn join(a: Option<Rc<Hidden>>, b: &Option<Rc<Hidden>>) -> Option<Rc<Hidden>> {
    match a {
        None => b.clone(),
        Some(h) => Some(Rc::new(Hidden(h.0.clone(), join(h.1.clone(), b)))),
    }
}

struct Condition<'a> {
    t: &'a [Token],
    at: usize,
    line: u32,
}

impl Condition<'_> {
    fn take(&mut self, s: &str) -> bool {
        let is = self.t.get(self.at).is_some_and(|t| t.is(s));
        self.at += is as usize;
        is
    }
    fn ternary(&mut self) -> Res<i128> {
        let c = self.binary(0)?;
        if !self.take("?") {
            return Ok(c);
        }
        let a = self.ternary()?;
        if !self.take(":") {
            return fail(self.line, "#if: ? without :");
        }
        let b = self.ternary()?;
        Ok(if c != 0 { a } else { b })
    }
    fn binary(&mut self, min: u8) -> Res<i128> {
        let mut a = self.unary()?;
        while let Some(op) = self.t.get(self.at).map(|t| t.text.clone()) {
            let p = match &*op {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | ">" | "<=" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => break,
            };
            if p <= min {
                break;
            }
            self.at += 1;
            let b = self.binary(p)?;
            a = match &*op {
                "||" => (a != 0 || b != 0) as i128,
                "&&" => (a != 0 && b != 0) as i128,
                "|" => a | b,
                "^" => a ^ b,
                "&" => a & b,
                "==" => (a == b) as i128,
                "!=" => (a != b) as i128,
                "<" => (a < b) as i128,
                ">" => (a > b) as i128,
                "<=" => (a <= b) as i128,
                ">=" => (a >= b) as i128,
                "<<" => a << (b & 63),
                ">>" => a >> (b & 63),
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" => a.checked_div(b).unwrap_or(0),
                _ => a.checked_rem(b).unwrap_or(0),
            };
        }
        Ok(a)
    }
    fn unary(&mut self) -> Res<i128> {
        let Some(t) = self.t.get(self.at) else { return fail(self.line, "#if ends early") };
        self.at += 1;
        match (t.kind, &*t.text) {
            (Kind::Number, n) => match super::parse::integer(n) {
                Some((v, _)) => Ok(v as i128),
                None => fail(self.line, &format!("#if with {n}")),
            },
            // Not a macro, so 0.
            (Kind::Ident, _) => Ok(0),
            (_, "!") => Ok((self.unary()? == 0) as i128),
            (_, "-") => Ok(-self.unary()?),
            (_, "~") => Ok(!self.unary()?),
            (_, "+") => self.unary(),
            (_, "(") => {
                let v = self.ternary()?;
                if !self.take(")") {
                    return fail(self.line, "#if: ( without )");
                }
                Ok(v)
            }
            (_, x) => fail(self.line, &format!("#if with {x}")),
        }
    }
}
