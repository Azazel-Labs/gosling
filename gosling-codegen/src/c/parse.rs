//! C as Goose writes it, into a tree.

use super::pre::{Kind, Token};
use super::{fail, Res};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub type Name = Rc<str>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Int {
    Bool,
    Char,
    SChar,
    UChar,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    LongLong,
    ULongLong,
    I128,
    U128,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Ty {
    Void,
    Int(Int),
    F32,
    F64,
    /// What it points at, and whether that is const.
    Ptr(Rc<Ty>, bool),
    Array(Rc<Ty>, u64),
    Fn(Rc<Sig>),
    /// A typedef.
    Name(Name),
    /// A struct or a union.
    Tag(Name),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Sig {
    pub ret: Ty,
    pub params: Vec<Ty>,
    pub variadic: bool,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Int(u64, Int),
    Float(Name, bool),
    Str(Rc<[u8]>),
    Id(Name),
    Unary(&'static str, Box<Expr>),
    /// `x++` and `x--`.
    Post(bool, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    /// The operator is empty for a plain one.
    Assign(&'static str, Box<Expr>, Box<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    Comma(Box<Expr>, Box<Expr>),
    Cast(Ty, Box<Expr>),
    Literal(Ty, Init),
    SizeOf(Ty),
    SizeOfValue(Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Field(Box<Expr>, Name),
    Index(Box<Expr>, Box<Expr>),
    /// A condition on the way to where a `goto` leads: see `jumps`.
    Into(super::jumps::Way, Option<Box<Expr>>),
}

#[derive(Clone, Debug)]
pub enum Init {
    One(Box<Expr>),
    List(Vec<(Option<Name>, Init)>),
}

#[derive(Clone, Debug)]
pub struct Var {
    pub name: Name,
    pub ty: Ty,
    pub init: Option<Init>,
    pub is_static: bool,
    pub is_const: bool,
    pub is_extern: bool,
    pub is_thread: bool,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Expr(Expr),
    Decl(Vec<Var>),
    Block(Vec<Stmt>),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Expr, Vec<Stmt>),
    DoWhile(Vec<Stmt>, Expr),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Vec<Stmt>),
    Switch(Expr, Vec<Stmt>),
    Case(Expr),
    Default,
    Label(Name),
    Goto(Name),
    /// Sets the way to go, and goes to the first stop on it.
    GotoInto(u32, Name),
    /// Goes on to the next stop, if that is the way.
    IfInto(u32, Name),
    Arrived,
    Break,
    Continue,
    Return(Option<Expr>),
}

pub struct Function {
    pub name: Name,
    pub sig: Rc<Sig>,
    pub params: Vec<Name>,
    pub body: Option<Vec<Stmt>>,
    pub is_static: bool,
    pub never_returns: bool,
    /// always_inline, or noinline.
    pub inline: Option<bool>,
}

pub struct Record {
    pub union: bool,
    pub packed: bool,
    pub fields: Vec<(Name, Ty)>,
}

#[derive(Default)]
pub struct Unit {
    pub typedefs: HashMap<Name, Ty>,
    pub records: HashMap<Name, Record>,
    pub constants: HashMap<Name, i64>,
    pub functions: Vec<Function>,
    pub variables: Vec<Var>,
}

impl Unit {
    /// Size and alignment.
    pub fn layout(&self, t: &Ty) -> Option<(u64, u64)> {
        Some(match t {
            Ty::Void | Ty::Fn(_) => return None,
            Ty::Int(i) => {
                let n = match i {
                    Int::Bool | Int::Char | Int::SChar | Int::UChar => 1,
                    Int::Short | Int::UShort => 2,
                    Int::Int | Int::UInt => 4,
                    Int::Long | Int::ULong | Int::LongLong | Int::ULongLong => 8,
                    Int::I128 | Int::U128 => 16,
                };
                (n, n)
            }
            Ty::F32 => (4, 4),
            Ty::F64 | Ty::Ptr(..) => (8, 8),
            Ty::Array(e, n) => self.layout(e).map(|(s, a)| (s * n, a))?,
            Ty::Name(n) => self.layout(self.typedefs.get(n)?)?,
            Ty::Tag(n) => {
                let r = self.records.get(n)?;
                let (mut size, mut align) = (0u64, 1);
                for (_, t) in &r.fields {
                    let (s, a) = self.layout(t)?;
                    let a = if r.packed { 1 } else { a };
                    align = a.max(align);
                    size = if r.union { size.max(s) } else { size.next_multiple_of(a) + s };
                }
                (size.next_multiple_of(align), align)
            }
        })
    }

    /// Where a field is, and its type.
    pub fn offset(&self, t: &Ty, field: &str) -> Option<(u64, Ty)> {
        let mut t = t;
        while let Ty::Name(n) = t {
            t = self.typedefs.get(n)?;
        }
        let Ty::Tag(n) = t else { return None };
        let r = self.records.get(n)?;
        let mut at = 0u64;
        for (n, t) in &r.fields {
            let (s, a) = self.layout(t)?;
            at = at.next_multiple_of(if r.packed { 1 } else { a });
            if &**n == field {
                return Some((at, t.clone()));
            }
            at += if r.union { 0 } else { s };
        }
        None
    }
}

pub struct Parser {
    t: Vec<Token>,
    at: usize,
    unit: Unit,
    unnamed: u32,
    packed: bool,
    /// Names a function uses for something else than the type they are outside.
    hidden: HashSet<Name>,
}

#[derive(Default, Clone)]
struct Spec {
    typedef: bool,
    is_static: bool,
    is_extern: bool,
    is_thread: bool,
    is_const: bool,
    never_returns: bool,
    inline: Option<bool>,
}

/// The value and the type of an integer as written.
pub fn integer(text: &str) -> Option<(u64, Int)> {
    let lower = text.to_ascii_lowercase();
    let digits = lower.trim_end_matches(['u', 'l']);
    let suffix = &lower[digits.len()..];
    let (v, decimal) = if let Some(h) = digits.strip_prefix("0x") {
        (u64::from_str_radix(h, 16).ok()?, false)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (u64::from_str_radix(&digits[1..], 8).ok()?, false)
    } else {
        (digits.parse().ok()?, true)
    };
    let (u, l) = (suffix.contains('u'), suffix.matches('l').count());
    let small = l == 0;
    Some((v, match (u, l) {
        (false, _) if small && v <= i32::MAX as u64 => Int::Int,
        (u, _) if small && (u || !decimal) && v <= u32::MAX as u64 => Int::UInt,
        (false, 0 | 1) if v <= i64::MAX as u64 => Int::Long,
        (false, _) if v <= i64::MAX as u64 => Int::LongLong,
        (_, 2) => Int::ULongLong,
        _ => Int::ULong,
    }))
}

/// The bytes between the quotes.
fn unescape(s: &str) -> Vec<u8> {
    let b = &s.as_bytes()[1..s.len() - 1];
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        i += 1;
        let c = b[i];
        i += 1;
        out.push(match c {
            b'n' => b'\n',
            b't' => b'\t',
            b'r' => b'\r',
            b'a' => 7,
            b'b' => 8,
            b'f' => 12,
            b'v' => 11,
            b'0'..=b'7' => {
                let mut v = (c - b'0') as u32;
                for _ in 0..2 {
                    if i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                        v = v * 8 + (b[i] - b'0') as u32;
                        i += 1;
                    }
                }
                v as u8
            }
            b'x' => {
                let mut v = 0u32;
                while let Some(d) = b.get(i).and_then(|c| (*c as char).to_digit(16)) {
                    v = v * 16 + d;
                    i += 1;
                }
                v as u8
            }
            c => c,
        });
    }
    out
}

impl Parser {
    pub fn run(t: Vec<Token>) -> Res<Unit> {
        let mut p = Parser { t, at: 0, unit: Unit::default(), unnamed: 0, packed: false, hidden: HashSet::new() };
        while p.at < p.t.len() {
            if !p.take(";") {
                p.external()?;
            }
        }
        Ok(p.unit)
    }

    fn peek(&self) -> &str {
        self.t.get(self.at).filter(|t| matches!(t.kind, Kind::Punct | Kind::Ident)).map_or("", |t| &t.text)
    }
    fn peek_at(&self, n: usize) -> &str {
        self.t.get(self.at + n).filter(|t| matches!(t.kind, Kind::Punct | Kind::Ident)).map_or("", |t| &t.text)
    }
    fn take(&mut self, s: &str) -> bool {
        let is = self.peek() == s;
        self.at += is as usize;
        is
    }
    fn line(&self) -> u32 {
        self.t.get(self.at.min(self.t.len().max(1) - 1)).map_or(0, |t| t.line)
    }
    fn need(&mut self, s: &str) -> Res<()> {
        if self.take(s) {
            return Ok(());
        }
        let found = self.t.get(self.at).map_or("the end", |t| &t.text).to_string();
        fail(self.line(), &format!("expected {s:?}, found {found:?}"))
    }
    fn ident(&mut self) -> Res<Name> {
        match self.t.get(self.at) {
            Some(t) if t.kind == Kind::Ident => {
                self.at += 1;
                Ok(t.text.clone())
            }
            t => fail(self.line(), &format!("expected a name, found {:?}", t.map(|t| &t.text))),
        }
    }
    fn unnamed(&mut self) -> Name {
        self.unnamed += 1;
        format!("C2RustUnnamed_{}", self.unnamed).into()
    }

    /// `( .. )` of an attribute, or the like.
    fn skip_parens(&mut self) -> Res<Vec<Name>> {
        self.need("(")?;
        let (mut depth, mut words) = (1, vec![]);
        while depth > 0 {
            let Some(t) = self.t.get(self.at) else { return fail(self.line(), "( without )") };
            self.at += 1;
            match &*t.text {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => words.push(t.text.clone()),
            }
        }
        Ok(words)
    }

    fn attributes(&mut self, s: &mut Spec) -> Res<()> {
        while matches!(self.peek(), "__attribute__" | "__declspec" | "__asm__" | "asm") {
            self.at += 1;
            for w in self.skip_parens()? {
                match w.trim_matches('_') {
                    "noreturn" => s.never_returns = true,
                    "noinline" => s.inline = Some(false),
                    "always_inline" => s.inline = Some(true),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn is_type(&self) -> bool {
        self.is_type_at(0)
    }
    fn is_type_at(&self, n: usize) -> bool {
        match self.peek_at(n) {
            "void" | "char" | "short" | "int" | "long" | "float" | "double" | "signed" | "unsigned" | "_Bool" | "struct" | "union" | "enum"
            | "const" | "volatile" | "static" | "extern" | "typedef" | "register" | "inline" | "__inline" | "__inline__" | "__thread"
            | "_Thread_local" | "__int128" | "__attribute__" | "__extension__" | "restrict" | "__restrict" | "_Noreturn" => true,
            "" => false,
            w => self.unit.typedefs.contains_key(w) && !self.hidden.contains(w),
        }
    }

    fn specifiers(&mut self) -> Res<(Ty, Spec)> {
        let mut s = Spec::default();
        let mut ty = None;
        let (mut signed, mut long, mut short, mut word) = (None, 0, false, "");
        loop {
            match self.peek() {
                "typedef" => s.typedef = true,
                "static" => s.is_static = true,
                "extern" => s.is_extern = true,
                "const" => s.is_const = true,
                "__thread" | "_Thread_local" => s.is_thread = true,
                "_Noreturn" => s.never_returns = true,
                "inline" | "__inline" | "__inline__" | "register" | "volatile" | "restrict" | "__restrict" | "__extension__" => {}
                "__attribute__" | "__declspec" => {
                    self.attributes(&mut s)?;
                    continue;
                }
                "signed" => signed = Some(true),
                "unsigned" => signed = Some(false),
                "long" => long += 1,
                "short" => short = true,
                "int" => word = "int",
                "char" => word = "char",
                "float" => ty = Some(Ty::F32),
                "double" => ty = Some(Ty::F64),
                "void" => ty = Some(Ty::Void),
                "_Bool" => ty = Some(Ty::Int(Int::Bool)),
                "__int128" => word = "i128",
                "struct" | "union" => {
                    ty = Some(self.record()?);
                    continue;
                }
                "enum" => {
                    self.at += 1;
                    self.enumeration()?;
                    ty = Some(Ty::Int(Int::UInt));
                    continue;
                }
                w if ty.is_none() && signed.is_none() && long == 0 && !short && word.is_empty() && self.unit.typedefs.contains_key(w) && !self.hidden.contains(w) => {
                    ty = Some(Ty::Name(self.t[self.at].text.clone()));
                }
                _ => break,
            }
            self.at += 1;
        }
        let ty = match ty {
            Some(t) => t,
            None => {
                let u = signed == Some(false);
                let pick = |a: Int, b: Int| Ty::Int(if u { b } else { a });
                match (word, short, long) {
                    ("char", ..) => match signed {
                        None => Ty::Int(Int::Char),
                        _ => pick(Int::SChar, Int::UChar),
                    },
                    ("i128", ..) => pick(Int::I128, Int::U128),
                    (_, true, _) => pick(Int::Short, Int::UShort),
                    (_, _, 1) => pick(Int::Long, Int::ULong),
                    (_, _, 2) => pick(Int::LongLong, Int::ULongLong),
                    ("", _, 0) if signed.is_none() => {
                        let found = self.t.get(self.at).map(|t| t.text.to_string());
                        return fail(self.line(), &format!("expected a type, found {found:?}"));
                    }
                    _ => pick(Int::Int, Int::UInt),
                }
            }
        };
        Ok((ty, s))
    }

    fn record(&mut self) -> Res<Ty> {
        let union = self.peek() == "union";
        self.at += 1;
        self.attributes(&mut Spec::default())?;
        let name = if self.peek() == "{" { self.unnamed() } else { self.ident()? };
        if self.take("{") {
            let mut fields = vec![];
            while !self.take("}") {
                let (base, spec) = self.specifiers()?;
                loop {
                    let (n, ty) = self.declarator(base.clone(), spec.is_const)?;
                    let Some((n, ..)) = n else { return fail(self.line(), "a field without a name") };
                    fields.push((n, ty));
                    if !self.take(",") {
                        break;
                    }
                }
                self.need(";")?;
            }
            self.attributes(&mut Spec::default())?;
            self.unit.records.insert(name.clone(), Record { union, packed: self.packed, fields });
        }
        Ok(Ty::Tag(name))
    }

    fn enumeration(&mut self) -> Res<()> {
        if self.peek() != "{" {
            self.ident()?;
        }
        if self.take("{") {
            let mut next = 0;
            while !self.take("}") {
                let n = self.ident()?;
                if self.take("=") {
                    let e = self.ternary()?;
                    let Some(v) = self.constant(&e) else { return fail(self.line(), "an enum's value is no constant") };
                    next = v;
                }
                self.unit.constants.insert(n, next);
                next += 1;
                self.take(",");
            }
        }
        Ok(())
    }

    /// The name, if there is one, with the parameters' if it is a function's.
    #[allow(clippy::type_complexity)]
    fn declarator(&mut self, mut ty: Ty, mut is_const: bool) -> Res<(Option<(Name, Option<Vec<Name>>)>, Ty)> {
        while self.take("*") {
            ty = Ty::Ptr(Rc::new(ty), is_const);
            is_const = false;
            while matches!(self.peek(), "const" | "restrict" | "__restrict" | "__restrict__" | "volatile") {
                is_const |= self.peek() == "const";
                self.at += 1;
            }
        }
        // `(*name)(..)`: what is inside applies to what the rest makes of the type.
        if self.peek() == "(" && (self.peek_at(1) == "*" || (self.t.get(self.at + 1).is_some_and(|t| t.kind == Kind::Ident) && !self.is_type_at(1))) {
            self.at += 1;
            let inside = self.at;
            let mut depth = 1;
            while depth > 0 {
                match self.peek() {
                    "(" => depth += 1,
                    ")" => depth -= 1,
                    _ => {}
                }
                self.at += 1;
            }
            let (ty, _) = self.suffix(ty)?;
            let after = std::mem::replace(&mut self.at, inside);
            let r = self.declarator(ty, false)?;
            self.need(")")?;
            self.at = after;
            return Ok(r);
        }
        let name = match self.t.get(self.at) {
            Some(t) if t.kind == Kind::Ident && !matches!(&*t.text, "__attribute__" | "__asm__" | "asm") => {
                self.at += 1;
                Some(t.text.clone())
            }
            _ => None,
        };
        let (ty, params) = self.suffix(ty)?;
        Ok((name.map(|n| (n, params)), ty))
    }

    fn suffix(&mut self, ty: Ty) -> Res<(Ty, Option<Vec<Name>>)> {
        if self.take("(") {
            let (mut params, mut names, mut variadic) = (vec![], vec![], false);
            if self.peek() == "void" && self.peek_at(1) == ")" {
                self.at += 1;
            }
            while !self.take(")") {
                if self.take("...") {
                    variadic = true;
                    continue;
                }
                let (base, spec) = self.specifiers()?;
                let (n, t) = self.declarator(base, spec.is_const)?;
                self.attributes(&mut Spec::default())?;
                params.push(match t {
                    Ty::Array(e, _) => Ty::Ptr(e, spec.is_const),
                    f @ Ty::Fn(_) => Ty::Ptr(Rc::new(f), false),
                    t => t,
                });
                names.push(n.map_or_else(|| format!("__arg{}", names.len()).into(), |n| n.0));
                self.take(",");
            }
            return Ok((Ty::Fn(Rc::new(Sig { ret: ty, params, variadic })), Some(names)));
        }
        if self.take("[") {
            let n = if self.peek() == "]" {
                u64::MAX
            } else {
                let e = self.ternary()?;
                match self.constant(&e) {
                    Some(v) => v as u64,
                    None => return fail(self.line(), "an array's length is no constant"),
                }
            };
            self.need("]")?;
            let (inner, _) = self.suffix(ty)?;
            return Ok((Ty::Array(Rc::new(inner), n), None));
        }
        Ok((ty, None))
    }

    fn external(&mut self) -> Res<()> {
        self.hidden.clear();
        if self.take("__pack_push") {
            self.packed = true;
            return Ok(());
        }
        if self.take("__pack_pop") {
            self.packed = false;
            return Ok(());
        }
        if self.take("_Static_assert") || self.take("__asm__") {
            self.skip_parens()?;
            return Ok(());
        }
        let (base, mut spec) = self.specifiers()?;
        if self.take(";") {
            return Ok(());
        }
        loop {
            let (name, ty) = self.declarator(base.clone(), spec.is_const)?;
            self.attributes(&mut spec)?;
            let Some((name, params)) = name else { return fail(self.line(), "a declaration of nothing") };
            if spec.typedef {
                // An unnamed struct goes by the name of the type.
                let ty = match &ty {
                    Ty::Tag(t) if t.starts_with("C2RustUnnamed_") => {
                        if let Some(r) = self.unit.records.remove(t) {
                            self.unit.records.insert(name.clone(), r);
                        }
                        Ty::Tag(name.clone())
                    }
                    _ => ty,
                };
                self.unit.typedefs.insert(name, ty);
            } else if let Ty::Fn(sig) = ty {
                let mut f = Function {
                    name,
                    sig,
                    params: params.unwrap_or_default(),
                    body: None,
                    is_static: spec.is_static,
                    never_returns: spec.never_returns,
                    inline: spec.inline,
                };
                if self.peek() == "{" {
                    self.hidden = f.params.iter().cloned().collect();
                    f.body = Some(self.block()?);
                    self.unit.functions.push(f);
                    return Ok(());
                }
                self.unit.functions.push(f);
            } else {
                let v = self.variable(name, ty, &spec)?;
                self.unit.variables.push(v);
            }
            if !self.take(",") {
                break;
            }
        }
        self.need(";")
    }

    fn variable(&mut self, name: Name, mut ty: Ty, spec: &Spec) -> Res<Var> {
        let init = if self.take("=") { Some(self.initializer()?) } else { None };
        if let (Ty::Array(e, u64::MAX), Some(i)) = (&ty, &init) {
            let n = match i {
                Init::List(l) => l.len() as u64,
                Init::One(s) => match &**s {
                    Expr::Str(s) => s.len() as u64 + 1,
                    _ => return fail(self.line(), "an array of no known length"),
                },
            };
            ty = Ty::Array(e.clone(), n);
        }
        // A pointer's own const does not matter to anyone.
        let is_const = spec.is_const && !matches!(ty, Ty::Ptr(..));
        Ok(Var { name, ty, init, is_static: spec.is_static, is_const, is_extern: spec.is_extern, is_thread: spec.is_thread })
    }

    fn initializer(&mut self) -> Res<Init> {
        if !self.take("{") {
            return Ok(Init::One(Box::new(self.assignment()?)));
        }
        let mut list = vec![];
        while !self.take("}") {
            let field = if self.take(".") {
                let n = self.ident()?;
                self.need("=")?;
                Some(n)
            } else {
                None
            };
            list.push((field, self.initializer()?));
            self.take(",");
        }
        Ok(Init::List(list))
    }

    /// The statements of a body, whether it has braces or not.
    fn body(&mut self) -> Res<Vec<Stmt>> {
        if self.peek() == "{" {
            return self.block();
        }
        let mut out = vec![];
        self.statement(&mut out)?;
        Ok(out)
    }

    fn block(&mut self) -> Res<Vec<Stmt>> {
        self.need("{")?;
        let mut out = vec![];
        while !self.take("}") {
            self.statement(&mut out)?;
        }
        Ok(out)
    }

    fn declaration(&mut self) -> Res<Stmt> {
        let (base, mut spec) = self.specifiers()?;
        let mut vars = vec![];
        while self.peek() != ";" {
            let (n, ty) = self.declarator(base.clone(), spec.is_const)?;
            self.attributes(&mut spec)?;
            let Some((n, _)) = n else { return fail(self.line(), "a declaration of nothing") };
            if spec.typedef {
                self.unit.typedefs.insert(n, ty);
            } else {
                if self.unit.typedefs.contains_key(&n) {
                    self.hidden.insert(n.clone());
                }
                vars.push(self.variable(n, ty, &spec)?);
            }
            self.take(",");
        }
        self.at += 1;
        Ok(Stmt::Decl(vars))
    }

    fn statement(&mut self, out: &mut Vec<Stmt>) -> Res<()> {
        let s = match self.peek() {
            "{" => Stmt::Block(self.block()?),
            ";" => {
                self.at += 1;
                return Ok(());
            }
            "if" => {
                self.at += 1;
                self.need("(")?;
                let c = self.expression()?;
                self.need(")")?;
                let a = self.body()?;
                let b = if self.take("else") { self.body()? } else { vec![] };
                Stmt::If(c, a, b)
            }
            "while" => {
                self.at += 1;
                self.need("(")?;
                let c = self.expression()?;
                self.need(")")?;
                Stmt::While(c, self.body()?)
            }
            "do" => {
                self.at += 1;
                let b = self.body()?;
                self.need("while")?;
                self.need("(")?;
                let c = self.expression()?;
                self.need(")")?;
                self.need(";")?;
                Stmt::DoWhile(b, c)
            }
            "for" => {
                self.at += 1;
                self.need("(")?;
                let init = if self.take(";") {
                    None
                } else if self.is_type() {
                    Some(Box::new(self.declaration()?))
                } else {
                    let e = self.expression()?;
                    self.need(";")?;
                    Some(Box::new(Stmt::Expr(e)))
                };
                let c = if self.peek() == ";" { None } else { Some(self.expression()?) };
                self.need(";")?;
                let next = if self.peek() == ")" { None } else { Some(self.expression()?) };
                self.need(")")?;
                Stmt::For(init, c, next, self.body()?)
            }
            "switch" => {
                self.at += 1;
                self.need("(")?;
                let e = self.expression()?;
                self.need(")")?;
                Stmt::Switch(e, self.body()?)
            }
            "case" => {
                self.at += 1;
                let e = self.ternary()?;
                self.need(":")?;
                Stmt::Case(e)
            }
            "default" => {
                self.at += 1;
                self.need(":")?;
                Stmt::Default
            }
            "goto" => {
                self.at += 1;
                let n = self.ident()?;
                self.need(";")?;
                Stmt::Goto(n)
            }
            "break" | "continue" => {
                let b = self.peek() == "break";
                self.at += 1;
                self.need(";")?;
                if b { Stmt::Break } else { Stmt::Continue }
            }
            "return" => {
                self.at += 1;
                let e = if self.peek() == ";" { None } else { Some(self.expression()?) };
                self.need(";")?;
                Stmt::Return(e)
            }
            "__asm__" | "asm" => {
                self.at += 1;
                self.take("volatile");
                self.take("__volatile__");
                self.skip_parens()?;
                self.need(";")?;
                // Only in the runtime's functions that `gosling` has its own for. Not known, so an
                // error where one is used after all.
                Stmt::Expr(Expr::Id("inline assembly".into()))
            }
            _ if self.peek_at(1) == ":" && self.t[self.at].kind == Kind::Ident => {
                let n = self.ident()?;
                self.at += 1;
                Stmt::Label(n)
            }
            _ if self.is_type() => self.declaration()?,
            _ => {
                let e = self.expression()?;
                self.need(";")?;
                Stmt::Expr(e)
            }
        };
        out.push(s);
        Ok(())
    }

    fn expression(&mut self) -> Res<Expr> {
        let mut a = self.assignment()?;
        while self.take(",") {
            a = Expr::Comma(Box::new(a), Box::new(self.assignment()?));
        }
        Ok(a)
    }

    fn assignment(&mut self) -> Res<Expr> {
        let a = self.ternary()?;
        let op = match self.peek() {
            "=" => "",
            "+=" => "+",
            "-=" => "-",
            "*=" => "*",
            "/=" => "/",
            "%=" => "%",
            "&=" => "&",
            "|=" => "|",
            "^=" => "^",
            "<<=" => "<<",
            ">>=" => ">>",
            _ => return Ok(a),
        };
        self.at += 1;
        Ok(Expr::Assign(op, Box::new(a), Box::new(self.assignment()?)))
    }

    fn ternary(&mut self) -> Res<Expr> {
        let c = self.binary(0)?;
        if !self.take("?") {
            return Ok(c);
        }
        let a = self.expression()?;
        self.need(":")?;
        let b = self.ternary()?;
        Ok(Expr::If(Box::new(c), Box::new(a), Box::new(b)))
    }

    fn binary(&mut self, min: u8) -> Res<Expr> {
        const OPS: [(&str, u8); 18] = [
            ("||", 1), ("&&", 2), ("|", 3), ("^", 4), ("&", 5), ("==", 6), ("!=", 6), ("<", 7), (">", 7), ("<=", 7), (">=", 7),
            ("<<", 8), (">>", 8), ("+", 9), ("-", 9), ("*", 10), ("/", 10), ("%", 10),
        ];
        let mut a = self.unary()?;
        while let Some(&(op, p)) = OPS.iter().find(|o| o.0 == self.peek()) {
            if p <= min {
                break;
            }
            self.at += 1;
            a = Expr::Binary(op, Box::new(a), Box::new(self.binary(p)?));
        }
        Ok(a)
    }

    fn type_name(&mut self) -> Res<Ty> {
        let (base, spec) = self.specifiers()?;
        let (_, ty) = self.declarator(base, spec.is_const)?;
        self.need(")")?;
        Ok(ty)
    }

    fn unary(&mut self) -> Res<Expr> {
        let op = match self.peek() {
            "-" => "-",
            "+" => "+",
            "!" => "!",
            "~" => "~",
            "*" => "*",
            "&" => "&",
            "++" => "++",
            "--" => "--",
            "__extension__" => {
                self.at += 1;
                return self.unary();
            }
            "sizeof" => {
                self.at += 1;
                if self.peek() == "(" && self.is_type_at(1) {
                    self.at += 1;
                    return Ok(Expr::SizeOf(self.type_name()?));
                }
                return Ok(Expr::SizeOfValue(Box::new(self.unary()?)));
            }
            "(" if self.is_type_at(1) => {
                self.at += 1;
                let ty = self.type_name()?;
                if self.peek() == "{" {
                    let i = self.initializer()?;
                    return self.postfix(Expr::Literal(ty, i));
                }
                return Ok(Expr::Cast(ty, Box::new(self.unary()?)));
            }
            _ => {
                let e = self.primary()?;
                return self.postfix(e);
            }
        };
        self.at += 1;
        Ok(Expr::Unary(op, Box::new(self.unary()?)))
    }

    fn postfix(&mut self, mut e: Expr) -> Res<Expr> {
        loop {
            e = match self.peek() {
                "(" => {
                    self.at += 1;
                    let mut args = vec![];
                    while !self.take(")") {
                        args.push(self.assignment()?);
                        if self.peek() != ")" {
                            self.need(",")?;
                        }
                    }
                    Expr::Call(Box::new(e), args)
                }
                "[" => {
                    self.at += 1;
                    let i = self.expression()?;
                    self.need("]")?;
                    Expr::Index(Box::new(e), Box::new(i))
                }
                "." => {
                    self.at += 1;
                    Expr::Field(Box::new(e), self.ident()?)
                }
                "->" => {
                    self.at += 1;
                    Expr::Field(Box::new(Expr::Unary("*", Box::new(e))), self.ident()?)
                }
                "++" | "--" => {
                    let up = self.peek() == "++";
                    self.at += 1;
                    Expr::Post(up, Box::new(e))
                }
                _ => return Ok(e),
            };
        }
    }

    fn primary(&mut self) -> Res<Expr> {
        let Some(t) = self.t.get(self.at).cloned() else { return fail(self.line(), "an expression is missing") };
        self.at += 1;
        Ok(match t.kind {
            Kind::Ident if &*t.text == "__builtin_offsetof" => {
                self.need("(")?;
                let (ty, _) = self.specifiers()?;
                self.need(",")?;
                let (mut ty, mut at) = (ty, 0);
                loop {
                    let f = self.ident()?;
                    let Some((n, of)) = self.unit.offset(&ty, &f) else { return fail(t.line, &format!("where is {f}?")) };
                    (at, ty) = (at + n, of);
                    if !self.take(".") {
                        break;
                    }
                }
                self.need(")")?;
                Expr::Int(at, Int::ULong)
            }
            Kind::Ident => Expr::Id(t.text),
            Kind::Number => match integer(&t.text) {
                Some((v, ty)) => Expr::Int(v, ty),
                None => {
                    let l = t.text.to_ascii_lowercase();
                    let hex = l.starts_with("0x");
                    let single = l.ends_with('f') && (!hex || l.contains('p'));
                    let digits = l.trim_end_matches(if single { 'f' } else { 'l' });
                    let text: Name = if hex { hex_float(digits).ok_or(()).or_else(|()| fail(t.line, &t.text))?.into() } else { digits.into() };
                    Expr::Float(text, single)
                }
            },
            Kind::Char => Expr::Int(unescape(&t.text)[0] as i8 as i64 as u64, Int::Int),
            Kind::String => {
                let mut s = unescape(&t.text);
                while let Some(n) = self.t.get(self.at).filter(|n| n.kind == Kind::String) {
                    s.extend(unescape(&n.text));
                    self.at += 1;
                }
                Expr::Str(s.into())
            }
            Kind::Punct if &*t.text == "(" => {
                let e = self.expression()?;
                self.need(")")?;
                e
            }
            Kind::Punct => return fail(t.line, &format!("unexpected {:?}", t.text)),
        })
    }

    pub fn constant(&self, e: &Expr) -> Option<i64> {
        constant(e, &self.unit)
    }
}

fn hex_float(s: &str) -> Option<String> {
    let (m, e) = s.strip_prefix("0x")?.split_once('p')?;
    let (whole, part) = m.split_once('.').unwrap_or((m, ""));
    let n = u64::from_str_radix(&format!("{whole}{part}"), 16).ok()?;
    let v = n as f64 * 2f64.powi(e.parse::<i32>().ok()? - 4 * part.len() as i32);
    Some(format!("{v:e}"))
}

pub fn constant(e: &Expr, unit: &Unit) -> Option<i64> {
    Some(match e {
        Expr::Int(v, _) => *v as i64,
        Expr::Id(n) => *unit.constants.get(n)?,
        Expr::Cast(_, e) => constant(e, unit)?,
        Expr::Unary("-", e) => constant(e, unit)?.wrapping_neg(),
        Expr::Unary("~", e) => !constant(e, unit)?,
        Expr::Unary("+", e) => constant(e, unit)?,
        Expr::Binary(op, a, b) => {
            let (a, b) = (constant(a, unit)?, constant(b, unit)?);
            match *op {
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                "/" => a.checked_div(b)?,
                "%" => a.checked_rem(b)?,
                "<<" => a << b,
                ">>" => a >> b,
                "|" => a | b,
                "&" => a & b,
                _ => return None,
            }
        }
        _ => return None,
    })
}
