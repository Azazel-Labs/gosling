//! The tree as Rust, unsafe and close to the C.

use super::jumps::{self, Way};
use super::parse::*;
use super::Res;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

/// How tightly an expression holds together.
const ATOM: u8 = 20;
const UNARY: u8 = 18;
const CAST: u8 = 17;
const PRODUCT: u8 = 16;
const SUM: u8 = 15;
const SHIFT: u8 = 14;
const COMPARE: u8 = 10;
const AND: u8 = 9;
const OR: u8 = 8;
/// Statements and then a value, in braces.
const BLOCK: u8 = 2;
const LOW: u8 = 1;

/// An expression in Rust.
#[derive(Clone)]
struct Value {
    text: String,
    level: u8,
    ty: Ty,
    /// What it is, if it was written out.
    literal: Option<u64>,
    /// The same as a `bool`, if it is 0 or 1.
    test: Option<(String, u8)>,
}

/// Something in memory.
struct Place {
    text: String,
    level: u8,
    ty: Ty,
    is_const: bool,
}

struct Local {
    name: String,
    ty: Ty,
    is_const: bool,
}

enum Exit {
    Loop { label: u32, used: bool, next: u32, continues: bool },
    Switch { label: u32, used: bool },
    /// A block that is left by name, inside which Rust wants loops left by name too.
    Block,
}

pub struct Emitter<'u> {
    unit: &'u Unit,
    functions: HashMap<&'u str, &'u Function>,
    variables: HashMap<&'u str, &'u Var>,
    /// The items that what is being written uses.
    uses: BTreeSet<Name>,
    opaque: HashSet<Name>,
    scopes: Vec<HashMap<Name, Local>>,
    names: HashMap<String, u32>,
    exits: Vec<Exit>,
    ret: Ty,
    /// Statements to go before the one being written.
    before: Vec<String>,
    count: u32,
    /// Variables declared ahead of where C does.
    ahead: HashSet<*const Var>,
}

fn paren(text: &str, level: u8, least: u8) -> String {
    if level < least { format!("({text})") } else { text.to_string() }
}

impl Value {
    fn new(text: String, level: u8, ty: Ty) -> Self {
        Value { text, level, ty, literal: None, test: None }
    }
    /// Between braces that are there already.
    fn inside(&self) -> &str {
        if self.level == BLOCK { &self.text[2..self.text.len() - 2] } else { &self.text }
    }
    fn at(&self, least: u8) -> String {
        paren(&self.text, self.level, least)
    }
}

fn ident(n: &str) -> String {
    match n {
        "self" | "Self" | "super" | "crate" => format!("{n}_0"),
        "as" | "async" | "await" | "box" | "dyn" | "fn" | "gen" | "impl" | "in" | "let" | "loop" | "match" | "mod" | "move" | "mut" | "pub"
        | "ref" | "trait" | "true" | "false" | "try" | "type" | "unsafe" | "use" | "where" | "yield" | "abstract" | "become" | "final"
        | "macro" | "override" | "priv" | "typeof" | "unsized" | "virtual" => format!("r#{n}"),
        _ => n.to_string(),
    }
}

fn int_text(i: Int) -> &'static str {
    match i {
        Int::Bool => "bool",
        Int::Char => "::core::ffi::c_char",
        Int::SChar => "i8",
        Int::UChar => "u8",
        Int::Short => "i16",
        Int::UShort => "u16",
        Int::Int => "::core::ffi::c_int",
        Int::UInt => "::core::ffi::c_uint",
        Int::Long => "i64",
        Int::ULong => "u64",
        Int::LongLong => "::core::ffi::c_longlong",
        Int::ULongLong => "::core::ffi::c_ulonglong",
        Int::I128 => "i128",
        Int::U128 => "u128",
    }
}

fn bits(i: Int) -> u32 {
    match i {
        Int::Bool => 1,
        Int::Char | Int::SChar | Int::UChar => 8,
        Int::Short | Int::UShort => 16,
        Int::Int | Int::UInt => 32,
        Int::Long | Int::ULong | Int::LongLong | Int::ULongLong => 64,
        Int::I128 | Int::U128 => 128,
    }
}

fn unsigned(i: Int) -> bool {
    matches!(i, Int::Bool | Int::UChar | Int::UShort | Int::UInt | Int::ULong | Int::ULongLong | Int::U128)
}

const INT: Ty = Ty::Int(Int::Int);

/// Whether working it out does anything else.
fn acts(e: &Expr) -> bool {
    match e {
        Expr::Int(..) | Expr::Float(..) | Expr::Str(_) | Expr::Id(_) | Expr::SizeOf(_) | Expr::SizeOfValue(_) => false,
        Expr::Unary("++" | "--", _) | Expr::Post(..) | Expr::Assign(..) | Expr::Call(..) => true,
        Expr::Unary(_, a) | Expr::Cast(_, a) | Expr::Field(a, _) => acts(a),
        Expr::Binary(_, a, b) | Expr::Comma(a, b) | Expr::Index(a, b) => acts(a) || acts(b),
        Expr::If(a, b, c) => acts(a) || acts(b) || acts(c),
        Expr::Literal(_, i) => init_acts(i),
        Expr::Into(_, a) => a.as_ref().is_some_and(|a| acts(a)),
    }
}
fn init_acts(i: &Init) -> bool {
    match i {
        Init::One(e) => acts(e),
        Init::List(l) => l.iter().any(|x| init_acts(&x.1)),
    }
}

/// Every name an expression or a statement mentions.
fn mentions(s: &Stmt, out: &mut HashSet<Name>) {
    fn expr(e: &Expr, out: &mut HashSet<Name>) {
        match e {
            Expr::Id(n) => drop(out.insert(n.clone())),
            Expr::Int(..) | Expr::Float(..) | Expr::Str(_) | Expr::SizeOf(_) => {}
            Expr::Unary(_, a) | Expr::Cast(_, a) | Expr::Field(a, _) | Expr::Post(_, a) | Expr::SizeOfValue(a) => expr(a, out),
            Expr::Binary(_, a, b) | Expr::Comma(a, b) | Expr::Index(a, b) | Expr::Assign(_, a, b) => {
                expr(a, out);
                expr(b, out);
            }
            Expr::If(a, b, c) => [a, b, c].into_iter().for_each(|e| expr(e, out)),
            Expr::Literal(_, i) => init(i, out),
            Expr::Call(f, a) => {
                expr(f, out);
                a.iter().for_each(|e| expr(e, out));
            }
            Expr::Into(_, a) => a.iter().for_each(|e| expr(e, out)),
        }
    }
    fn init(i: &Init, out: &mut HashSet<Name>) {
        match i {
            Init::One(e) => expr(e, out),
            Init::List(l) => l.iter().for_each(|x| init(&x.1, out)),
        }
    }
    match s {
        Stmt::Expr(e) | Stmt::Case(e) => expr(e, out),
        Stmt::Return(e) => e.iter().for_each(|e| expr(e, out)),
        Stmt::Decl(v) => v.iter().filter_map(|v| v.init.as_ref()).for_each(|i| init(i, out)),
        Stmt::Block(b) => b.iter().for_each(|s| mentions(s, out)),
        Stmt::If(c, a, b) => {
            expr(c, out);
            a.iter().chain(b).for_each(|s| mentions(s, out));
        }
        Stmt::While(c, b) | Stmt::DoWhile(b, c) | Stmt::Switch(c, b) => {
            expr(c, out);
            b.iter().for_each(|s| mentions(s, out));
        }
        Stmt::For(i, c, n, b) => {
            i.iter().for_each(|s| mentions(s, out));
            c.iter().chain(n).for_each(|e| expr(e, out));
            b.iter().for_each(|s| mentions(s, out));
        }
        _ => {}
    }
}

/// Whether a statement has a jump to the label somewhere in it.
fn goes_to(s: &Stmt, label: &str) -> bool {
    match s {
        Stmt::Goto(n) | Stmt::GotoInto(_, n) | Stmt::IfInto(_, n) => &**n == label,
        Stmt::Block(b) | Stmt::While(_, b) | Stmt::DoWhile(b, _) | Stmt::For(_, _, _, b) | Stmt::Switch(_, b) => b.iter().any(|s| goes_to(s, label)),
        Stmt::If(_, a, b) => a.iter().chain(b).any(|s| goes_to(s, label)),
        _ => false,
    }
}

fn label_text(n: &str) -> String {
    format!("'{}", n.replace('@', "_"))
}

impl<'u> Emitter<'u> {
    pub fn new(unit: &'u Unit) -> Self {
        let mut functions: HashMap<&str, &Function> = HashMap::new();
        for f in &unit.functions {
            let old = functions.get(&*f.name);
            if old.is_none_or(|o| o.body.is_none()) {
                functions.insert(&f.name, f);
            }
        }
        let mut variables: HashMap<&str, &Var> = HashMap::new();
        for v in &unit.variables {
            if variables.get(&*v.name).is_none_or(|o| o.is_extern || o.init.is_none()) {
                variables.insert(&v.name, v);
            }
        }
        Emitter {
            unit,
            functions,
            variables,
            uses: BTreeSet::new(),
            opaque: HashSet::new(),
            scopes: vec![],
            names: HashMap::new(),
            exits: vec![],
            ret: Ty::Void,
            before: vec![],
            count: 0,
            ahead: HashSet::new(),
        }
    }

    /// The whole unit: what other files can see, and what that uses.
    pub fn unit(mut self) -> Res<String> {
        let mut todo: Vec<Name> = vec![];
        for f in &self.unit.functions {
            // A static function may be declared static at its first mention only.
            let hidden = self.unit.functions.iter().any(|g| g.name == f.name && g.is_static);
            if f.body.is_some() && !hidden {
                todo.push(f.name.clone());
            }
        }
        let mut done: HashSet<Name> = todo.iter().cloned().collect();
        // Types and constants, variables, and functions in the order they have in the C.
        let mut place: HashMap<&str, usize> = HashMap::new();
        for (i, f) in self.unit.functions.iter().enumerate() {
            place.insert(&f.name, i + 2);
        }
        self.unit.variables.iter().for_each(|v| _ = place.insert(&v.name, 1));
        let (mut items, mut foreign) = (vec![], String::new());
        while let Some(n) = todo.pop() {
            let item = self.item(&n).map_err(|e| format!("{n}: {e}"))?;
            match item {
                Ok(s) => items.push((place.get(&*n).copied().unwrap_or(0), n, s)),
                Err(s) => foreign += &s,
            }
            for u in std::mem::take(&mut self.uses) {
                if done.insert(u.clone()) {
                    todo.push(u);
                }
            }
        }
        items.sort();
        let out: String = items.into_iter().map(|i| i.2).collect();
        Ok(format!("extern \"C\" {{\n{foreign}}}\n{out}"))
    }

    /// An item, or a declaration of what is elsewhere.
    fn item(&mut self, n: &str) -> Res<Result<String, String>> {
        let mut out = String::new();
        let same = |t: &Ty| matches!(t, Ty::Tag(x) if &**x == n);
        if let Some(t) = self.unit.typedefs.get(n).filter(|t| !same(t)) {
            let ty = self.ty(t);
            writeln!(out, "pub type {} = {ty};", ident(n)).unwrap();
        } else if let Some(r) = self.unit.records.get(n) {
            let kind = if r.union { "union" } else { "struct" };
            let repr = if r.packed { "C, packed" } else { "C" };
            writeln!(out, "#[derive(Copy, Clone)]\n#[repr({repr})]\npub {kind} {} {{", ident(n)).unwrap();
            for (f, t) in &r.fields {
                writeln!(out, "    pub {}: {},", ident(f), self.ty(t)).unwrap();
            }
            out += "}\n";
        } else if let Some(v) = self.unit.constants.get(n) {
            writeln!(out, "pub const {}: ::core::ffi::c_int = {v};", ident(n)).unwrap();
        } else if let Some(v) = self.variables.get(n).copied() {
            let ty = self.ty(&v.ty);
            if v.is_extern && v.init.is_none() {
                return Ok(Err(format!("    static mut {}: {ty};\n", ident(n))));
            }
            if v.is_thread {
                out += "#[thread_local]\n";
            }
            let value = self.initial(v)?;
            writeln!(out, "static mut {}: {ty} = unsafe {{ {value} }};", ident(n)).unwrap();
        } else if let Some(f) = self.functions.get(n).copied() {
            if f.body.is_none() {
                return Ok(Err(self.declaration(f)));
            }
            out = self.function(f)?;
        } else if self.unit.typedefs.contains_key(n) || self.opaque.contains(n) {
            // A struct that is only ever pointed at.
            writeln!(out, "#[derive(Copy, Clone)]\n#[repr(C)]\npub struct {} {{ _unused: [u8; 0] }}", ident(n)).unwrap();
        } else {
            return Err("not declared".into());
        }
        Ok(Ok(out))
    }

    fn never_returns(&self, n: &str) -> bool {
        self.unit.functions.iter().any(|f| &*f.name == n && f.never_returns)
    }

    fn result(&mut self, f: &Function) -> String {
        if self.never_returns(&f.name) {
            " -> !".into()
        } else if self.resolve(&f.sig.ret) == Ty::Void {
            String::new()
        } else {
            format!(" -> {}", self.ty(&f.sig.ret))
        }
    }

    fn declaration(&mut self, f: &Function) -> String {
        let params: Vec<_> = f.params.iter().zip(&f.sig.params).map(|(n, t)| format!("{}: {}", ident(n), self.ty(t))).collect();
        let more = if f.sig.variadic { ", ..." } else { "" };
        format!("    fn {}({}{more}){};\n", ident(&f.name), params.join(", "), self.result(f))
    }

    fn function(&mut self, f: &'u Function) -> Res<String> {
        self.names.clear();
        self.scopes = vec![HashMap::new()];
        self.exits.clear();
        self.ahead.clear();
        self.count = 0;
        self.ret = f.sig.ret.clone();
        let mut params = vec![];
        for (n, t) in f.params.iter().zip(&f.sig.params) {
            let name = self.declare(n, t, false);
            params.push(format!("mut {name}: {}", self.ty(t)));
        }
        let mut body = f.body.clone().unwrap();
        let into = jumps::structure(&mut body)?;
        let mut text = String::new();
        if into {
            text += "let mut way: ::core::ffi::c_int = 0;\n";
        }
        self.scopes.push(HashMap::new());
        if into {
            // Any declaration may be jumped over.
            let mut vars = vec![];
            all_variables(&body, &mut vars);
            // Those in one list are in scope together; two of a name are told apart by their address.
            for v in vars {
                if v.is_static {
                    continue;
                }
                self.ahead.insert(v);
            }
        }
        let hoisted = if into { self.hoist_all(&body)? } else { String::new() };
        let inner = if &*f.name == "gs_div128_u64" { String::new() } else { self.list(&body)? };
        text += &hoisted;
        text += &inner;
        self.scopes.clear();
        if &*f.name == "gs_div128_u64" {
            // One instruction in assembly.
            text = "let n = (hi as u128) << 64;\n*rem = (n % d as u128) as u64;\nreturn (n / d as u128) as u64;\n".into();
        }
        let ends = matches!(body.last(), Some(Stmt::Return(_)));
        if !ends && self.resolve(&f.sig.ret) != Ty::Void && !self.never_returns(&f.name) {
            text += "unreachable!()\n";
        }
        let is_main = &*f.name == "main";
        let is_static = is_main || self.unit.functions.iter().any(|g| g.name == f.name && g.is_static);
        let inline = match f.inline {
            Some(true) => "#[inline(always)]\n",
            Some(false) => "#[inline(never)]\n",
            None => "",
        };
        let outside = if is_static { "" } else { "#[no_mangle]\npub " };
        let name = if is_main { "main_0".into() } else { ident(&f.name) };
        let result = self.result(f);
        let mut out = format!("{inline}{outside}unsafe extern \"C\" fn {name}({}){result} {{\n{text}}}\n", params.join(", "));
        if is_main {
            out += MAIN;
        }
        Ok(out)
    }

    // ---- types ----

    fn resolve(&self, t: &Ty) -> Ty {
        let mut t = t;
        while let Ty::Name(n) = t {
            match self.unit.typedefs.get(n) {
                Some(x) => t = x,
                None => break,
            }
        }
        t.clone()
    }

    fn int(&self, t: &Ty) -> Option<Int> {
        match self.resolve(t) {
            Ty::Int(i) => Some(i),
            _ => None,
        }
    }

    fn pointee(&self, t: &Ty) -> Option<(Ty, bool)> {
        match self.resolve(t) {
            Ty::Ptr(t, c) => Some(((*t).clone(), c)),
            _ => None,
        }
    }

    /// Whether they are one type to Rust.
    fn same(&self, a: &Ty, b: &Ty) -> bool {
        match (self.resolve(a), self.resolve(b)) {
            (Ty::Int(a), Ty::Int(b)) => a == b || (bits(a) == bits(b) && unsigned(a) == unsigned(b) && a != Int::Char && b != Int::Char),
            (Ty::Ptr(a, c), Ty::Ptr(b, d)) => (c == d || matches!(self.resolve(&a), Ty::Fn(_))) && self.same(&a, &b),
            (Ty::Array(a, n), Ty::Array(b, m)) => n == m && self.same(&a, &b),
            (Ty::Fn(a), Ty::Fn(b)) => {
                a.params.len() == b.params.len() && self.same(&a.ret, &b.ret) && a.params.iter().zip(&b.params).all(|(a, b)| self.same(a, b))
            }
            (a, b) => a == b,
        }
    }

    fn ty(&mut self, t: &Ty) -> String {
        match t {
            Ty::Void => "::core::ffi::c_void".into(),
            Ty::Int(i) => int_text(*i).into(),
            Ty::F32 => "::core::ffi::c_float".into(),
            Ty::F64 => "::core::ffi::c_double".into(),
            Ty::Ptr(to, c) => match self.resolve(to) {
                Ty::Fn(s) => format!("Option<{}>", self.fn_type(&s)),
                _ => format!("*{} {}", if *c { "const" } else { "mut" }, self.ty(to)),
            },
            Ty::Array(e, n) => format!("[{}; {n}]", self.ty(e)),
            Ty::Fn(s) => self.fn_type(s),
            Ty::Name(n) | Ty::Tag(n) => {
                if matches!(t, Ty::Tag(_)) && !self.unit.records.contains_key(n) {
                    self.opaque.insert(n.clone());
                }
                self.uses.insert(n.clone());
                ident(n)
            }
        }
    }

    fn fn_type(&mut self, s: &Sig) -> String {
        let params: Vec<_> = s.params.iter().map(|t| self.ty(t)).collect();
        let ret = if self.resolve(&s.ret) == Ty::Void { String::new() } else { format!(" -> {}", self.ty(&s.ret)) };
        format!("unsafe extern \"C\" fn({}){ret}", params.join(", "))
    }

    fn is_vector(n: &str) -> bool {
        n.strip_prefix("__m").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
    }

    fn zero(&mut self, t: &Ty) -> String {
        match self.resolve(t) {
            Ty::Void => "()".into(),
            Ty::Int(Int::Bool) => "false".into(),
            Ty::Int(_) => "0".into(),
            Ty::F32 | Ty::F64 => "0.".into(),
            Ty::Ptr(to, c) => self.null(&to, c),
            Ty::Array(e, n) => format!("[{}; {n}]", self.zero(&e)),
            Ty::Fn(_) | Ty::Name(_) => "::core::mem::zeroed()".into(),
            Ty::Tag(n) => match self.unit.records.get(&n) {
                Some(r) if !Self::is_vector(&n) => {
                    let k = if r.union { 1 } else { r.fields.len() };
                    let fields: Vec<_> = r.fields[..k].iter().map(|(f, t)| format!("{}: {}", ident(f), self.zero(t))).collect();
                    // Named as it is declared.
                    format!("{} {{ {} }}", self.ty(&Ty::Tag(n)), fields.join(", "))
                }
                _ => "::core::mem::zeroed()".into(),
            },
        }
    }

    fn null(&mut self, to: &Ty, c: bool) -> String {
        if matches!(self.resolve(to), Ty::Fn(_)) {
            return "None".into();
        }
        format!("::core::ptr::null{}::<{}>()", if c { "" } else { "_mut" }, self.ty(to))
    }

    // ---- names ----

    fn declare(&mut self, n: &Name, ty: &Ty, is_const: bool) -> String {
        let base = ident(n);
        let k = self.names.entry(base.clone()).or_insert(0);
        *k += 1;
        let name = if *k == 1 { base } else { format!("{}_c{k}", base.trim_start_matches("r#")) };
        self.scopes.last_mut().unwrap().insert(n.clone(), Local { name: name.clone(), ty: ty.clone(), is_const });
        name
    }

    fn fresh(&mut self, what: &str) -> String {
        self.count += 1;
        format!("{what}{}", self.count)
    }

    // ---- expressions ----

    fn literal(&mut self, v: u64, ty: &Ty) -> Value {
        let t = self.ty(ty);
        let text = match self.resolve(ty) {
            Ty::F32 | Ty::F64 => format!("{v}.0 as {t}"),
            _ => format!("{v} as {t}"),
        };
        Value { literal: Some(v), ..Value::new(text, CAST, ty.clone()) }
    }

    fn convert(&mut self, v: Value, to: &Ty) -> Res<Value> {
        let (from, into) = (self.resolve(&v.ty), self.resolve(to));
        if let (Some(n), Ty::Int(i)) = (v.literal, &into) {
            if *i != Int::Bool {
                return Ok(self.literal(n, to));
            }
        }
        if let (Some(n), Ty::F32 | Ty::F64) = (v.literal, &into) {
            return Ok(Value { literal: None, ..self.literal(n, to) });
        }
        if let (Some(0), Ty::Ptr(t, c)) = (v.literal, &into) {
            return Ok(Value { literal: Some(0), ..Value::new(self.null(t, *c), ATOM, to.clone()) });
        }
        if self.same(&from, &into) {
            return Ok(Value { ty: to.clone(), ..v });
        }
        let t = self.ty(to);
        let cast = |v: &Value| Value::new(format!("{} as {t}", v.at(CAST)), CAST, to.clone());
        Ok(match (&from, &into) {
            (_, Ty::Void) => v,
            (_, Ty::Int(Int::Bool)) => {
                let (text, level) = self.test_of(v)?;
                Value { test: Some((text.clone(), level)), ..Value::new(text, level, to.clone()) }
            }
            (Ty::Int(_), Ty::Int(_)) => Value { test: v.test.clone(), ..cast(&v) },
            (Ty::Int(_) | Ty::F32 | Ty::F64, Ty::F32 | Ty::F64) | (Ty::F32 | Ty::F64, Ty::Int(_)) => cast(&v),
            (Ty::Ptr(a, _), Ty::Ptr(b, _)) => match (self.resolve(a), self.resolve(b)) {
                (Ty::Fn(_), _) | (_, Ty::Fn(_)) => {
                    let f = self.ty(&v.ty);
                    Value::new(format!("::core::mem::transmute::<{f}, {t}>({})", v.text), ATOM, to.clone())
                }
                _ => cast(&v),
            },
            (Ty::Ptr(..), Ty::Int(_)) => cast(&v),
            (Ty::Int(_), Ty::Ptr(..)) => Value::new(format!("{} as usize as {t}", v.at(CAST)), CAST, to.clone()),
            _ => return Err(format!("no conversion of {:?} to {:?}", v.ty, to)),
        })
    }

    /// `v` as a condition.
    fn test_of(&mut self, v: Value) -> Res<(String, u8)> {
        if let Some(t) = v.test {
            return Ok(t);
        }
        if let (Some(n), Ty::Int(_)) = (v.literal, self.resolve(&v.ty)) {
            return Ok(((n != 0).to_string(), ATOM));
        }
        Ok(match self.resolve(&v.ty) {
            Ty::Int(Int::Bool) => (v.text, v.level),
            Ty::Int(_) => (format!("{} != 0", v.at(CAST)), COMPARE),
            Ty::F32 | Ty::F64 => (format!("{} != 0.0", v.at(CAST)), COMPARE),
            Ty::Ptr(t, _) => match self.resolve(&t) {
                Ty::Fn(_) => (format!("{}.is_some()", v.at(ATOM)), ATOM),
                _ => (format!("!{}.is_null()", v.at(ATOM)), UNARY),
            },
            t => return Err(format!("a condition of type {t:?}")),
        })
    }

    fn test(&mut self, e: &Expr) -> Res<(String, u8)> {
        Ok(match e {
            Expr::Unary("!", x) => {
                let (t, l) = self.test(x)?;
                match t.strip_prefix('!') {
                    Some(t) if l == UNARY => (t.to_string(), UNARY),
                    _ => (format!("!{}", paren(&t, l, UNARY)), UNARY),
                }
            }
            Expr::Binary(op @ ("&&" | "||"), a, b) => {
                let level = if *op == "&&" { AND } else { OR };
                let ((a, x), (b, y)) = (self.test(a)?, self.test(b)?);
                (format!("{} {op} {}", paren(&a, x, level), paren(&b, y, level + 1)), level)
            }
            Expr::Into(way, x) => {
                let (t, l) = match x {
                    Some(x) => self.test(x)?,
                    None => ("true".into(), ATOM),
                };
                match way {
                    Way::Case(..) => return Err("a switch on a condition".into()),
                    Way::In(id) => (format!("way == {id} || {}", paren(&t, l, OR + 1)), OR),
                    Way::Past(id) => (format!("way != {id} && {}", paren(&t, l, AND + 1)), AND),
                }
            }
            _ => {
                let v = self.value(e)?;
                self.test_of(v)?
            }
        })
    }

    fn from_test(t: (String, u8)) -> Value {
        Value { test: Some(t.clone()), ..Value::new(format!("({}) as ::core::ffi::c_int", t.0), CAST, INT) }
    }

    fn promoted(&self, i: Int) -> Int {
        if bits(i) < 32 { Int::Int } else { i }
    }

    /// The type both sides of an operator become.
    fn common(&mut self, a: &Ty, b: &Ty) -> Res<Ty> {
        Ok(match (self.resolve(a), self.resolve(b)) {
            (Ty::F64, _) => if self.resolve(a) == Ty::F64 { a.clone() } else { Ty::F64 },
            (_, Ty::F64) => b.clone(),
            (Ty::F32, _) => a.clone(),
            (_, Ty::F32) => b.clone(),
            (Ty::Int(x), Ty::Int(y)) => {
                let (p, q) = (self.promoted(x), self.promoted(y));
                let wins = |p: Int, q: Int| bits(p) > bits(q) || (bits(p) == bits(q) && (unsigned(p) || !unsigned(q)));
                // Under the name it already has, if it stays what it is.
                if wins(p, q) {
                    if p == x { a.clone() } else { Ty::Int(p) }
                } else if q == y {
                    b.clone()
                } else {
                    Ty::Int(q)
                }
            }
            (x, y) => return Err(format!("{x:?} with {y:?}")),
        })
    }

    fn offset(&mut self, p: Value, by: Value, back: bool) -> Res<Value> {
        let n = match by.literal {
            Some(n) if back => format!("-{n} as isize"),
            Some(n) => format!("{n} as isize"),
            None if back => format!("-({} as isize)", by.at(CAST)),
            None => format!("{} as isize", by.at(CAST)),
        };
        let (to, c) = self.pointee(&p.ty).ok_or("an offset from no pointer")?;
        if self.resolve(&to) == Ty::Void {
            let t = self.ty(&p.ty);
            let byte = if c { "*const u8" } else { "*mut u8" };
            return Ok(Value::new(format!("({} as {byte}).offset({n}) as {t}", p.at(CAST)), CAST, p.ty));
        }
        Ok(Value::new(format!("{}.offset({n})", p.at(ATOM)), ATOM, p.ty))
    }

    fn binary(&mut self, op: &str, a: Value, b: Value) -> Res<Value> {
        let (x, y) = (self.resolve(&a.ty), self.resolve(&b.ty));
        let (pa, pb) = (matches!(x, Ty::Ptr(..)), matches!(y, Ty::Ptr(..)));
        if matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=") {
            if pa || pb {
                if op == "==" || op == "!=" {
                    for (z, p) in [(&a, &b), (&b, &a)] {
                        if z.literal == Some(0) {
                            let (t, _) = self.test_of(Value { literal: None, ..p.clone() })?;
                            // That is whether it is something.
                            let none = match t.strip_prefix('!') {
                                Some(t) => (t.to_string(), ATOM),
                                None => (format!("!{t}"), UNARY),
                            };
                            let some = (t.clone(), if t.starts_with('!') { UNARY } else { ATOM });
                            return Ok(Self::from_test(if op == "==" { none } else { some }));
                        }
                    }
                }
                let to = if pa { a.ty.clone() } else { b.ty.clone() };
                let (a, b) = (self.convert(a, &to)?, self.convert(b, &to)?);
                return Ok(Self::from_test((format!("{} {op} {}", a.at(CAST + 1), b.at(CAST)), COMPARE)));
            }
            let to = self.common(&a.ty, &b.ty)?;
            let (a, b) = (self.convert(a, &to)?, self.convert(b, &to)?);
            // `a as T < b` is the start of a generic type to Rust.
            let least = if op.starts_with('<') { CAST + 1 } else { CAST };
            let left = if a.level > COMPARE && op.starts_with('<') && a.level <= PRODUCT { format!("({})", a.text) } else { a.at(least.min(ATOM)) };
            return Ok(Self::from_test((format!("{left} {op} {}", b.at(COMPARE + 1)), COMPARE)));
        }
        if pa && pb && op == "-" {
            let a_ty = a.ty.clone();
            let b = self.convert(b, &a_ty)?;
            return Ok(Value::new(format!("{}.offset_from({}) as i64", a.at(ATOM), b.text), CAST, Ty::Int(Int::Long)));
        }
        if pa {
            return self.offset(a, b, op == "-");
        }
        if pb {
            return self.offset(b, a, false);
        }
        if op == "<<" || op == ">>" {
            let i = self.int(&a.ty).ok_or("a shift of no integer")?;
            let to = if bits(i) < 32 { INT } else { a.ty.clone() };
            let a = self.convert(a, &to)?;
            return Ok(Value::new(format!("{} {op} {}", a.at(CAST + 1), b.at(CAST + 1)), SHIFT, to));
        }
        let to = self.common(&a.ty, &b.ty)?;
        let (a, b) = (self.convert(a, &to)?, self.convert(b, &to)?);
        let wraps = self.int(&to).is_some_and(unsigned);
        if let (true, Some(m)) = (wraps, match op {
            "+" => Some("add"),
            "-" => Some("sub"),
            "*" => Some("mul"),
            "/" => Some("div"),
            "%" => Some("rem"),
            _ => None,
        }) {
            return Ok(Value::new(format!("{}.wrapping_{m}({})", a.at(ATOM), b.text), ATOM, to));
        }
        let level = match op {
            "*" | "/" | "%" => PRODUCT,
            "+" | "-" => SUM,
            "&" => 13,
            "^" => 12,
            _ => 11,
        };
        Ok(Value::new(format!("{} {op} {}", a.at(level), b.at(level + 1)), level, to))
    }

    fn read(&mut self, p: Place) -> Value {
        match self.resolve(&p.ty) {
            // An array is where it starts.
            Ty::Array(e, _) => {
                let c = if p.is_const { "const" } else { "mut" };
                let e_text = self.ty(&e);
                Value::new(format!("&raw {c} {} as *{c} {e_text}", paren(&p.text, p.level, UNARY)), CAST, Ty::Ptr(e, p.is_const))
            }
            _ => Value::new(p.text, p.level, p.ty),
        }
    }

    fn place(&mut self, e: &Expr) -> Res<Place> {
        Ok(match e {
            Expr::Id(n) => {
                if let Some(l) = self.scopes.iter().rev().find_map(|s| s.get(n)) {
                    return Ok(Place { text: l.name.clone(), level: ATOM, ty: l.ty.clone(), is_const: l.is_const });
                }
                let Some(v) = self.variables.get(&**n).copied() else { return Err(format!("{n} is not declared")) };
                self.uses.insert(n.clone());
                Place { text: ident(n), level: ATOM, ty: v.ty.clone(), is_const: v.is_const }
            }
            Expr::Unary("*", p) => {
                if let Expr::Unary("&", x) = &**p {
                    return self.place(x);
                }
                let v = self.value(p)?;
                let (to, is_const) = self.pointee(&v.ty).ok_or("* of no pointer")?;
                Place { text: format!("*{}", v.at(UNARY)), level: UNARY, ty: to, is_const }
            }
            Expr::Field(s, f) => {
                let p = self.place(s)?;
                let Ty::Tag(n) = self.resolve(&p.ty) else { return Err(format!(".{f} of no struct")) };
                let Some(ty) = self.unit.records.get(&n).and_then(|r| r.fields.iter().find(|x| x.0 == *f)).map(|x| x.1.clone()) else {
                    return Err(format!("{n} has no {f}"));
                };
                Place { text: format!("{}.{}", paren(&p.text, p.level, ATOM), ident(f)), level: ATOM, ty, is_const: p.is_const }
            }
            Expr::Index(a, i) => {
                let i = self.value(i)?;
                if !matches!(&**a, Expr::Call(..) | Expr::Cast(..) | Expr::Binary(..) | Expr::If(..) | Expr::Str(_)) {
                    let p = self.place(a)?;
                    if let Ty::Array(e, _) = self.resolve(&p.ty) {
                        let at = match i.literal {
                            Some(n) => format!("{n} as usize"),
                            None => format!("{} as usize", i.at(CAST)),
                        };
                        return Ok(Place { text: format!("{}[{at}]", paren(&p.text, p.level, ATOM)), level: ATOM, ty: (*e).clone(), is_const: p.is_const });
                    }
                }
                let a = self.value(a)?;
                let v = self.offset(a, i, false)?;
                let (to, is_const) = self.pointee(&v.ty).ok_or("[] of no pointer")?;
                Place { text: format!("*{}", v.at(UNARY)), level: UNARY, ty: to, is_const }
            }
            Expr::Literal(ty, i) => {
                let n = self.fresh("lvalue_");
                let (t, v) = (self.ty(ty), self.init(ty, i)?);
                self.before.push(format!("let mut {n}: {t} = {v};\n"));
                Place { text: n, level: ATOM, ty: ty.clone(), is_const: false }
            }
            // What a call gives is somewhere too, for as long as it takes to read a field.
            _ => {
                let v = self.value(e)?;
                Place { text: v.text, level: v.level, ty: v.ty, is_const: false }
            }
        })
    }

    fn value(&mut self, e: &Expr) -> Res<Value> {
        Ok(match e {
            Expr::Int(v, i) => self.literal(*v, &Ty::Int(*i)),
            Expr::Float(t, single) => {
                let dot = if t.contains(['.', 'e']) { "" } else { ".0" };
                let zero = if t.ends_with('.') { "0" } else { "" };
                let (suffix, ty) = if *single { ("f32", Ty::F32) } else { ("f64", Ty::F64) };
                let start = if t.starts_with('.') { "0" } else { "" };
                Value::new(format!("{start}{t}{dot}{zero}{suffix}"), ATOM, ty)
            }
            Expr::Str(s) => {
                let text = byte_string(s, s.len() + 1);
                Value::new(format!("{text} as *const u8 as *const ::core::ffi::c_char"), CAST, Ty::Ptr(Rc::new(Ty::Int(Int::Char)), true))
            }
            Expr::Id(n) => {
                if self.scopes.iter().any(|s| s.contains_key(n)) || self.variables.contains_key(&**n) {
                    let p = self.place(e)?;
                    return Ok(self.read(p));
                }
                if self.unit.constants.contains_key(n) {
                    self.uses.insert(n.clone());
                    return Ok(Value::new(ident(n), ATOM, INT));
                }
                if let Some(f) = self.functions.get(&**n).copied() {
                    self.uses.insert(n.clone());
                    let ty = Ty::Fn(f.sig.clone());
                    let t = self.ty(&ty);
                    return Ok(Value::new(format!("Some({} as {t})", ident(n)), ATOM, Ty::Ptr(Rc::new(ty), false)));
                }
                return Err(format!("{n} is not declared"));
            }
            Expr::Unary("&", x) => {
                match &**x {
                    Expr::Unary("*", p) => return self.value(p),
                    Expr::Id(n) if self.functions.contains_key(&**n) && !self.scopes.iter().any(|s| s.contains_key(n)) => return self.value(x),
                    // Not through the array's bounds.
                    Expr::Index(a, i) => {
                        let (a, i) = (self.value(a)?, self.value(i)?);
                        return self.offset(a, i, false);
                    }
                    _ => {}
                }
                let p = self.place(x)?;
                let c = if p.is_const { "const" } else { "mut" };
                Value::new(format!("&raw {c} {}", paren(&p.text, p.level, UNARY)), UNARY, Ty::Ptr(Rc::new(p.ty), p.is_const))
            }
            Expr::Unary("*", _) | Expr::Field(..) | Expr::Index(..) => {
                let p = self.place(e)?;
                if matches!(self.resolve(&p.ty), Ty::Fn(_)) {
                    let Expr::Unary(_, f) = e else { return Err("a function in memory".into()) };
                    return self.value(f);
                }
                self.read(p)
            }
            Expr::Into(Way::Case(id, n), Some(x)) => {
                let v = self.value(x)?;
                let v = self.convert(v, &INT)?;
                Value::new(format!("if way == {id} {{ {n} }} else {{ {} }}", v.text), LOW, INT)
            }
            Expr::Unary("!", _) | Expr::Binary("&&" | "||", ..) | Expr::Into(..) => Self::from_test(self.test(e)?),
            Expr::Unary(op @ ("++" | "--"), x) => self.step(x, *op == "++", false)?,
            Expr::Post(up, x) => self.step(x, *up, true)?,
            Expr::Unary(op, x) => {
                let v = self.value(x)?;
                let ty = match self.int(&v.ty) {
                    Some(i) if bits(i) < 32 => INT,
                    _ => v.ty.clone(),
                };
                let v = self.convert(v, &ty)?;
                match *op {
                    "+" => v,
                    "~" => Value::new(format!("!{}", v.at(UNARY)), UNARY, ty),
                    _ if self.int(&ty).is_some_and(unsigned) => Value::new(format!("{}.wrapping_neg()", v.at(ATOM)), ATOM, ty),
                    _ => Value::new(format!("-{}", v.at(UNARY)), UNARY, ty),
                }
            }
            Expr::Binary(op, a, b) => {
                let (a, b) = (self.value(a)?, self.value(b)?);
                self.binary(op, a, b)?
            }
            Expr::Assign(..) => {
                let Expr::Assign(_, to, _) = e else { unreachable!() };
                if acts(to) {
                    return Err("the value of an assignment to something with an effect".into());
                }
                let s = self.effect(e)?;
                let p = self.place(to)?;
                let r = self.read(p);
                Value::new(format!("{{ {s} {} }}", r.text), LOW, r.ty)
            }
            Expr::If(c, a, b) => {
                // `(t = x) < 0 ? .. : ..`: the assignment by itself.
                let (first, c) = match &**c {
                    Expr::Binary(op, x, y) if matches!(&**x, Expr::Assign(_, to, _) if !acts(to)) && !acts(y) => {
                        let Expr::Assign(_, to, _) = &**x else { unreachable!() };
                        (Some(self.effect(x)?), self.test(&Expr::Binary(op, to.clone(), y.clone()))?.0)
                    }
                    _ => (None, self.test(c)?.0),
                };
                let (a, b) = (self.value(a)?, self.value(b)?);
                let ty = match (self.resolve(&a.ty), self.resolve(&b.ty)) {
                    (Ty::Void, _) | (_, Ty::Void) => Ty::Void,
                    (Ty::Ptr(x, _), Ty::Ptr(y, _)) => {
                        // Null, or void *, takes the other's.
                        let void = a.literal == Some(0) || (self.resolve(&x) == Ty::Void && self.resolve(&y) != Ty::Void && b.literal.is_none());
                        if void { b.ty.clone() } else { a.ty.clone() }
                    }
                    (Ty::Ptr(..), _) => a.ty.clone(),
                    (_, Ty::Ptr(..)) => b.ty.clone(),
                    (Ty::Tag(_), _) => a.ty.clone(),
                    _ => self.common(&a.ty, &b.ty)?,
                };
                let (a, b) = (self.convert(a, &ty)?, self.convert(b, &ty)?);
                let other = if b.level == LOW && b.text.starts_with("if ") { b.text.clone() } else { format!("{{ {} }}", b.inside()) };
                let text = format!("if {c} {{ {} }} else {other}", a.inside());
                match first {
                    Some(s) => Value::new(format!("{{ {s} {text} }}"), BLOCK, ty),
                    None => Value::new(text, LOW, ty),
                }
            }
            Expr::Comma(a, b) => {
                let s = self.effect(a)?;
                let b = self.value(b)?;
                Value::new(format!("{{ {s} {} }}", b.inside()), BLOCK, b.ty)
            }
            Expr::Cast(t, x) => {
                let v = self.value(x)?;
                if self.resolve(t) == Ty::Void {
                    return Ok(Value { ty: Ty::Void, ..v });
                }
                // A null pointer of any type is still 0.
                let null = v.literal == Some(0) && matches!(self.resolve(t), Ty::Ptr(..));
                let v = self.convert(v, t)?;
                if null { Value { literal: Some(0), ..v } } else { v }
            }
            Expr::Literal(ty, i) => {
                if matches!(self.resolve(ty), Ty::Array(..)) {
                    let p = self.place(e)?;
                    return Ok(self.read(p));
                }
                let text = self.init(ty, i)?;
                Value::new(text, ATOM, ty.clone())
            }
            Expr::SizeOf(t) => self.size_of(&t.clone()),
            Expr::SizeOfValue(x) if matches!(&**x, Expr::Str(_)) => {
                let Expr::Str(s) = &**x else { unreachable!() };
                self.literal(s.len() as u64 + 1, &Ty::Int(Int::ULong))
            }
            Expr::SizeOfValue(x) => {
                let (uses, before) = (self.uses.clone(), self.before.len());
                let ty = self.place(x)?.ty;
                self.uses = uses;
                self.before.truncate(before);
                self.size_of(&ty)
            }
            Expr::Call(f, args) => self.call(f, args)?,
        })
    }

    fn size_of(&mut self, t: &Ty) -> Value {
        Value::new(format!("::core::mem::size_of::<{}>() as u64", self.ty(t)), CAST, Ty::Int(Int::ULong))
    }

    fn call(&mut self, f: &Expr, args: &[Expr]) -> Res<Value> {
        let named = match f {
            Expr::Id(n) if !self.scopes.iter().any(|s| s.contains_key(n)) => Some(n),
            _ => None,
        };
        if let Some(n) = named {
            if let Some(v) = self.builtin(n, args)? {
                return Ok(v);
            }
        }
        let (callee, sig) = match named.and_then(|n| self.functions.get(&**n).copied()) {
            Some(f) => {
                self.uses.insert(f.name.clone());
                (ident(&f.name), f.sig.clone())
            }
            None => {
                let v = self.value(f)?;
                let Some(Ty::Fn(s)) = self.pointee(&v.ty).map(|p| self.resolve(&p.0)) else { return Err(format!("a call of {f:?}")) };
                (format!("{}.expect(\"non-null function pointer\")", v.at(ATOM)), s)
            }
        };
        if args.len() < sig.params.len() || (args.len() > sig.params.len() && !sig.variadic) {
            return Err(format!("{callee} takes {} arguments, not {}", sig.params.len(), args.len()));
        }
        let mut list = vec![];
        for (i, a) in args.iter().enumerate() {
            let v = self.value(a)?;
            let v = match sig.params.get(i) {
                Some(t) => self.convert(v, t)?,
                None => v,
            };
            list.push(v.text);
        }
        Ok(Value::new(format!("{callee}({})", list.join(", ")), ATOM, sig.ret.clone()))
    }

    fn builtin(&mut self, n: &str, args: &[Expr]) -> Res<Option<Value>> {
        let Some(b) = n.strip_prefix("__builtin_") else { return Ok(None) };
        let long = Ty::Int(Int::ULongLong);
        let mut on = |to: &Ty, method: &str, gives: Ty| -> Res<Option<Value>> {
            let v = self.value(&args[0])?;
            let v = self.convert(v, to)?;
            let t = self.ty(&gives);
            Ok(Some(Value::new(format!("{}.{method}() as {t}", v.at(ATOM)), CAST, gives)))
        };
        match b {
            "clzll" => on(&long, "leading_zeros", INT),
            "ctzll" => on(&long, "trailing_zeros", INT),
            "popcountll" => on(&long, "count_ones", INT),
            "bswap16" => on(&Ty::Int(Int::UShort), "swap_bytes", Ty::Int(Int::UShort)),
            "bswap32" => on(&Ty::Int(Int::UInt), "swap_bytes", Ty::Int(Int::UInt)),
            "bswap64" => on(&Ty::Int(Int::ULong), "swap_bytes", Ty::Int(Int::ULong)),
            "unreachable" => Ok(Some(Value::new("unreachable!()".into(), ATOM, Ty::Void))),
            "constant_p" => Ok(Some(self.literal(0, &INT))),
            "expect" => self.value(&args[0]).map(Some),
            "inff" => Ok(Some(Value::new("::core::f32::INFINITY".into(), ATOM, Ty::F32))),
            "nanf" => Ok(Some(Value::new("::core::f32::NAN".into(), ATOM, Ty::F32))),
            "isnan" | "isinf" | "isfinite" | "signbit" => {
                let v = self.value(&args[0])?;
                let m = match b {
                    "isnan" => "is_nan",
                    "isinf" => "is_infinite",
                    "isfinite" => "is_finite",
                    _ => "is_sign_negative",
                };
                Ok(Some(Self::from_test((format!("{}.{m}()", v.at(ATOM)), ATOM))))
            }
            "memcpy" => {
                let f = Expr::Id("memcpy".into());
                self.call(&f, args).map(Some)
            }
            _ => Err(format!("{n} is not known")),
        }
    }

    /// `++` and `--` for their value.
    fn step(&mut self, x: &Expr, up: bool, after: bool) -> Res<Value> {
        if acts(x) {
            return Err("++ of something with an effect".into());
        }
        let p = self.place(x)?;
        let old = self.read(p);
        let s = self.stepped(x, up)?;
        if !after {
            return Ok(Value::new(format!("{{ {s} {} }}", old.text), LOW, old.ty));
        }
        let n = self.fresh("fresh");
        Ok(Value::new(format!("{{ let {n} = {}; {s} {n} }}", old.text), LOW, old.ty))
    }

    fn stepped(&mut self, x: &Expr, up: bool) -> Res<String> {
        let one = Expr::Int(1, Int::Int);
        self.effect(&Expr::Assign(if up { "+" } else { "-" }, Box::new(x.clone()), Box::new(one)))
    }

    /// An expression for what it does, as statements.
    fn effect(&mut self, e: &Expr) -> Res<String> {
        Ok(match e {
            Expr::Comma(a, b) => {
                let a = self.effect(a)?;
                a + " " + &self.effect(b)?
            }
            Expr::Cast(t, x) if self.resolve(t) == Ty::Void => {
                if acts(x) { self.effect(x)? } else { String::new() }
            }
            Expr::If(c, a, b) => {
                let (c, _) = self.test(c)?;
                let (a, b) = (self.effect(a)?, self.effect(b)?);
                let other = if b.trim().is_empty() { String::new() } else { format!(" else {{ {b} }}") };
                format!("if {c} {{ {a} }}{other}")
            }
            Expr::Post(up, x) => self.stepped(x, *up)?,
            Expr::Unary(op @ ("++" | "--"), x) => self.stepped(x, *op == "++")?,
            Expr::Assign(op, to, from) => {
                let mut start = String::new();
                let mut p = self.place(to)?;
                if !op.is_empty() && acts(to) {
                    // Worked out once.
                    let n = self.fresh("fresh");
                    start = format!("let {n} = &raw mut {};", paren(&p.text, p.level, UNARY));
                    (p.text, p.level) = (format!("*{n}"), UNARY);
                }
                let (text, ty) = (p.text.clone(), p.ty.clone());
                let from = self.value(from)?;
                if op.is_empty() {
                    // A name for each of two casts in a row is one too many.
                    let v = self.convert(from, &ty)?;
                    return Ok(format!("{text} = {};", v.text));
                }
                let old = Value::new(p.text, p.level, p.ty);
                let i = self.int(&ty);
                let plain = i.is_some_and(|i| bits(i) >= 32 && (!unsigned(i) || matches!(*op, "&" | "|" | "^"))) || matches!(self.resolve(&ty), Ty::F32 | Ty::F64);
                let shift = matches!(*op, "<<" | ">>");
                let s = if shift && i.is_some_and(|i| bits(i) >= 32) {
                    format!("{text} {op}= {};", from.at(LOW))
                } else if plain && !shift && self.common(&ty, &from.ty).is_ok_and(|c| self.same(&c, &ty)) {
                    let v = self.convert(from, &ty)?;
                    format!("{text} {op}= {};", v.text)
                } else {
                    let v = self.binary(op, old, from)?;
                    let v = self.convert(v, &ty)?;
                    format!("{text} = {};", v.text)
                };
                if start.is_empty() { s } else { format!("{{ {start} {s} }}") }
            }
            Expr::Call(..) => {
                let v = self.value(e)?;
                format!("{};", v.text)
            }
            Expr::Id(n) if n.contains(' ') => return Err(n.to_string()),
            _ if !acts(e) => String::new(),
            _ => {
                let v = self.value(e)?;
                format!("let _ = {};", v.text)
            }
        })
    }

    // ---- initial values ----

    fn initial(&mut self, v: &Var) -> Res<String> {
        match &v.init {
            Some(i) => self.init(&v.ty, i),
            None => Ok(self.zero(&v.ty)),
        }
    }

    fn init(&mut self, ty: &Ty, i: &Init) -> Res<String> {
        let t = self.resolve(ty);
        match (&t, i) {
            (Ty::Array(e, n), Init::One(x)) => {
                let Expr::Str(s) = &**x else { return Err("an array from something else".into()) };
                let text = byte_string(s, *n as usize);
                Ok(match self.resolve(e) {
                    Ty::Int(Int::Char) => format!("*::core::mem::transmute::<&[u8; {n}], &[::core::ffi::c_char; {n}]>({text})"),
                    _ => format!("*{text}"),
                })
            }
            (Ty::Array(e, n), Init::List(l)) => {
                let n = *n as usize;
                if l.iter().all(|x| is_zero(&x.1)) {
                    return Ok(format!("[{}; {n}]", self.zero(e)));
                }
                let mut out: Vec<String> = l.iter().map(|x| self.init(e, &x.1)).collect::<Res<_>>()?;
                while out.len() < n {
                    out.push(self.zero(e));
                }
                Ok(format!("[{}]", out.join(", ")))
            }
            (Ty::Tag(n), Init::List(l)) => {
                let Some(r) = self.unit.records.get(n) else { return Err(format!("{n} is not defined")) };
                let mut given: HashMap<&str, &Init> = HashMap::new();
                let mut next = 0;
                for (f, i) in l {
                    if let Some(f) = f {
                        next = r.fields.iter().position(|x| x.0 == *f).ok_or(format!("{n} has no {f}"))?;
                    }
                    let Some(f) = r.fields.get(next) else { return Err(format!("too many values for {n}")) };
                    given.insert(&f.0, i);
                    next += 1;
                }
                let mut fields = vec![];
                for (f, t) in &r.fields {
                    let v = match given.get(&**f) {
                        // `{0}` for all of it, however deep the first number is.
                        Some(i) if matches!(i, Init::One(_)) && is_zero(i) => self.zero(t),
                        Some(i) => self.init(t, i)?,
                        None if r.union => continue,
                        None => self.zero(t),
                    };
                    fields.push(format!("{}: {v}", ident(f)));
                }
                if r.union && fields.is_empty() {
                    return Ok(self.zero(ty));
                }
                let name = self.ty(ty);
                Ok(format!("{name} {{ {} }}", fields.join(", ")))
            }
            (_, Init::List(l)) => match &l[..] {
                [] => Ok(self.zero(ty)),
                [x] => self.init(ty, &x.1),
                _ => Err("several values for one".into()),
            },
            (_, Init::One(e)) => {
                let v = self.value(e)?;
                Ok(self.convert(v, ty)?.text)
            }
        }
    }

    // ---- statements ----

    fn variable(&mut self, v: &Var, out: &mut String) -> Res<()> {
        if self.ahead.contains(&(v as *const Var)) {
            if let Some(i) = &v.init {
                let value = self.init(&v.ty, i)?;
                let to = self.place(&Expr::Id(v.name.clone()))?.text;
                let s = format!("{to} = {value};\n");
                self.flush(out);
                *out += &s;
            }
            return Ok(());
        }
        let value = self.initial(v)?;
        let ty = self.ty(&v.ty);
        let name = self.declare(&v.name, &v.ty, v.is_const);
        self.flush(out);
        if v.is_static {
            writeln!(out, "static mut {name}: {ty} = unsafe {{ {value} }};").unwrap();
        } else {
            writeln!(out, "let mut {name}: {ty} = {value};").unwrap();
        }
        Ok(())
    }

    fn flush(&mut self, out: &mut String) {
        for b in self.before.drain(..) {
            *out += &b;
        }
    }

    /// For a function with jumps into statements: all its variables, at its start.
    fn hoist_all(&mut self, body: &[Stmt]) -> Res<String> {
        let mut vars = vec![];
        all_variables(body, &mut vars);
        let (mut out, mut seen) = (String::new(), HashMap::<Name, Ty>::new());
        for v in vars.into_iter().filter(|v| !v.is_static) {
            match seen.get(&v.name) {
                // Goose gives a name once in such a function, or the same thing again.
                Some(t) if self.same(t, &v.ty) => continue,
                Some(_) => return Err(format!("{} is two things in a function that jumps into statements", v.name)),
                None => drop(seen.insert(v.name.clone(), v.ty.clone())),
            }
            let zero = self.zero(&v.ty);
            let ty = self.ty(&v.ty);
            let name = self.declare(&v.name, &v.ty, false);
            writeln!(out, "let mut {name}: {ty} = {zero};").unwrap();
        }
        Ok(out)
    }

    fn block(&mut self, list: &[Stmt]) -> Res<String> {
        self.scopes.push(HashMap::new());
        let r = self.list(list);
        self.scopes.pop();
        r
    }

    fn list(&mut self, list: &[Stmt]) -> Res<String> {
        let mut out = String::new();
        self.range(list, 0, list.len(), &mut out)?;
        Ok(out)
    }

    /// The statements from `lo` to `hi`. A label that is jumped to from before it ends a block, which
    /// the jump leaves; one that is jumped to from after it starts a loop.
    fn range(&mut self, list: &[Stmt], lo: usize, hi: usize, out: &mut String) -> Res<()> {
        // For each label: where the jumps to it start, and where they end.
        let mut regions = vec![];
        for p in lo..hi {
            let Stmt::Label(n) = &list[p] else { continue };
            if let Some(g) = (lo..p).find(|i| goes_to(&list[*i], n)) {
                regions.push((g, p, n, true));
            }
            if let Some(e) = (p + 1..hi).rev().find(|i| goes_to(&list[*i], n)) {
                regions.push((p, e + 1, n, false));
            }
        }
        // The one that ends last goes around those that reach into it.
        let Some(&(mut from, to, label, forward)) = regions.iter().filter(|r| !(r.0 == lo && r.1 == hi && self.open(r.2))).max_by_key(|r| (r.1, usize::MAX - r.0)) else {
            for s in &list[lo..hi] {
                self.statement(s, out)?;
            }
            return Ok(());
        };
        loop {
            let least = regions.iter().filter(|r| r.0 < from && r.1 > from).map(|r| r.0).min();
            match least {
                Some(l) if forward => from = l,
                Some(_) => return Err(format!("loops around {label} that cross")),
                None => break,
            }
        }
        self.range(list, lo, from, out)?;
        // What is declared inside and used after has to be declared before.
        let mut later = HashSet::new();
        list[to..].iter().for_each(|s| mentions(s, &mut later));
        for s in &list[from..to] {
            let Stmt::Decl(vars) = s else { continue };
            for v in vars {
                if later.contains(&v.name) && !v.is_static && !self.ahead.contains(&(v as *const Var)) {
                    let (zero, ty) = (self.zero(&v.ty), self.ty(&v.ty));
                    let name = self.declare(&v.name, &v.ty, v.is_const);
                    writeln!(out, "let mut {name}: {ty} = {zero};").unwrap();
                    self.ahead.insert(v);
                }
            }
        }
        let l = label_text(label);
        self.exits.push(Exit::Block);
        let mut inner = String::new();
        if forward {
            self.range(list, from, to, &mut inner)?;
            writeln!(out, "{l}: {{\n{inner}}}").unwrap();
        } else {
            // Past the label itself, which this is.
            self.range(list, from + 1, to, &mut inner)?;
            writeln!(out, "{l}_again: loop {{\n{inner}break {l}_again;\n}}").unwrap();
        }
        self.exits.pop();
        self.range(list, to, hi, out)
    }

    fn open(&self, _label: &str) -> bool {
        false
    }

    fn statement(&mut self, s: &Stmt, out: &mut String) -> Res<()> {
        match s {
            Stmt::Expr(e) => {
                let t = self.effect(e)?;
                self.flush(out);
                if !t.trim().is_empty() {
                    *out += &t;
                    out.push('\n');
                }
            }
            Stmt::Decl(vars) => {
                for v in vars {
                    self.variable(v, out)?;
                }
            }
            Stmt::Block(b) => {
                let t = self.block(b)?;
                writeln!(out, "{{\n{t}}}").unwrap();
            }
            Stmt::If(c, a, b) => {
                let (c, _) = self.test(c)?;
                self.flush(out);
                let a = self.block(a)?;
                write!(out, "if {c} {{\n{a}}}").unwrap();
                if !b.is_empty() {
                    let b = self.block(b)?;
                    write!(out, " else {{\n{b}}}").unwrap();
                }
                out.push('\n');
            }
            Stmt::While(c, b) => self.repeat(Some(c), None, b, out)?,
            Stmt::For(init, c, next, b) => {
                self.scopes.push(HashMap::new());
                if let Some(i) = init {
                    self.statement(i, out)?;
                }
                self.repeat(c.as_ref(), next.as_ref(), b, out)?;
                self.scopes.pop();
            }
            Stmt::DoWhile(b, c) => {
                let (label, next) = (self.number(), self.number());
                self.exits.push(Exit::Loop { label, used: false, next, continues: false });
                let mut body = self.block(b)?;
                let Some(Exit::Loop { used, continues, .. }) = self.exits.pop() else { unreachable!() };
                if continues {
                    body = format!("'l{next}: {{\n{body}}}\n");
                }
                let (c, l) = self.test(c)?;
                if !self.before.is_empty() {
                    return Err("a temporary in a loop's condition".into());
                }
                let name = if used { format!("'l{label}: ") } else { String::new() };
                writeln!(out, "{name}loop {{\n{body}if !{} {{ break; }}\n}}", paren(&c, l, UNARY)).unwrap();
            }
            Stmt::Switch(e, b) => self.switch(e, b, out)?,
            Stmt::Case(_) | Stmt::Default => return Err("a case that is not directly in its switch".into()),
            Stmt::Label(_) => {}
            Stmt::Goto(n) => {
                // To an open block if there is one, and back otherwise.
                writeln!(out, "break {};", label_text(n)).unwrap();
            }
            Stmt::GotoInto(id, n) => writeln!(out, "way = {id};\nbreak {};", label_text(n)).unwrap(),
            Stmt::IfInto(id, n) => writeln!(out, "if way == {id} {{ break {}; }}", label_text(n)).unwrap(),
            Stmt::Arrived => *out += "way = 0;\n",
            Stmt::Break => {
                let plain = matches!(self.exits.last(), Some(Exit::Loop { .. }));
                let at = self.exits.iter_mut().rev().find(|e| !matches!(e, Exit::Block));
                let label = match at {
                    Some(Exit::Loop { .. }) if plain => {
                        *out += "break;\n";
                        return Ok(());
                    }
                    Some(Exit::Loop { label, used, .. } | Exit::Switch { label, used }) => {
                        *used = true;
                        *label
                    }
                    _ => return Err("break out of nothing".into()),
                };
                writeln!(out, "break 'l{label};").unwrap();
            }
            Stmt::Continue => {
                let at = self.exits.iter_mut().rev().find_map(|e| match e {
                    Exit::Loop { next, continues, .. } => Some((next, continues)),
                    _ => None,
                });
                let Some((next, continues)) = at else { return Err("continue of nothing".into()) };
                *continues = true;
                writeln!(out, "break 'l{next};").unwrap();
            }
            Stmt::Return(e) => {
                let t = match e {
                    Some(e) => {
                        let v = self.value(e)?;
                        let to = self.ret.clone();
                        format!("return {};\n", self.convert(v, &to)?.text)
                    }
                    None => "return;\n".into(),
                };
                self.flush(out);
                *out += &t;
            }
        }
        Ok(())
    }

    fn number(&mut self) -> u32 {
        self.count += 1;
        self.count
    }

    fn repeat(&mut self, c: Option<&Expr>, next: Option<&Expr>, b: &[Stmt], out: &mut String) -> Res<()> {
        let head = match c {
            None => "loop".to_string(),
            Some(c) => match self.test(c)?.0 {
                t if t == "true" => "loop".into(),
                t => format!("while {t}"),
            },
        };
        if !self.before.is_empty() {
            return Err("a temporary in a loop's condition".into());
        }
        let (label, after) = (self.number(), self.number());
        self.exits.push(Exit::Loop { label, used: false, next: after, continues: false });
        let mut body = self.block(b)?;
        let Some(Exit::Loop { used, continues, .. }) = self.exits.pop() else { unreachable!() };
        if continues {
            // `break` out of this block has to say which loop it means.
            let plain = body.contains("break;");
            if plain {
                self.exits.push(Exit::Loop { label, used: false, next: after, continues: false });
                self.exits.push(Exit::Block);
                let names = self.names.clone();
                body = self.block(b)?;
                self.names = names;
                self.exits.pop();
                self.exits.pop();
            }
            body = format!("'l{after}: {{\n{body}}}\n");
        }
        if let Some(n) = next {
            body += &self.effect(n)?;
            body.push('\n');
        }
        let used = used || body.contains(&format!("break 'l{label};"));
        let name = if used { format!("'l{label}: ") } else { String::new() };
        writeln!(out, "{name}{head} {{\n{body}}}").unwrap();
        Ok(())
    }

    fn switch(&mut self, e: &Expr, b: &[Stmt], out: &mut String) -> Res<()> {
        let v = self.value(e)?;
        let on = match self.int(&v.ty) {
            Some(i) if bits(i) < 32 => self.convert(v, &INT)?,
            _ => v,
        };
        self.flush(out);
        // The cases: the values of each, and where its statements start.
        let mut cases: Vec<(Vec<String>, bool, usize, usize)> = vec![];
        let mut fresh = false;
        for (i, s) in b.iter().enumerate() {
            match s {
                Stmt::Case(_) | Stmt::Default => {
                    if !fresh {
                        cases.push((vec![], false, 0, 0));
                    }
                    let c = cases.last_mut().unwrap();
                    match s {
                        Stmt::Case(e) => match constant(e, self.unit) {
                            Some(v) => c.0.push(v.to_string()),
                            None => return Err("a case that is no constant".into()),
                        },
                        _ => c.1 = true,
                    }
                    (c.2, c.3) = (i + 1, i + 1);
                    fresh = true;
                }
                _ => {
                    let Some(c) = cases.last_mut() else { return Err("a switch that starts without a case".into()) };
                    c.3 = i + 1;
                    fresh = false;
                }
            }
        }
        let label = self.number();
        self.exits.push(Exit::Switch { label, used: false });
        self.scopes.push(HashMap::new());
        let falls = cases.iter().rev().skip(1).any(|c| !ends(&b[c.2..c.3], self.unit));
        let pattern = |c: &(Vec<String>, bool, usize, usize)| if c.1 { "_".to_string() } else { c.0.join(" | ") };
        let has_default = cases.iter().any(|c| c.1);
        let mut text = String::new();
        // Rust takes the first arm that fits.
        let mut order: Vec<usize> = (0..cases.len()).collect();
        order.sort_by_key(|i| cases[*i].1);
        if !falls {
            writeln!(text, "match {} {{", on.text).unwrap();
            for i in order {
                let c = &cases[i];
                let mut list = b[c.2..c.3].to_vec();
                without_break(&mut list);
                let t = self.block(&list)?;
                writeln!(text, "{} => {{\n{t}}}", pattern(c)).unwrap();
            }
            if !has_default {
                text += "_ => {}\n";
            }
            text += "}\n";
        } else {
            // A block for each case, to be left into it.
            let names: Vec<u32> = cases.iter().map(|_| self.number()).collect();
            writeln!(text, "match {} {{", on.text).unwrap();
            for i in order {
                writeln!(text, "{} => break 'l{},", pattern(&cases[i]), names[i]).unwrap();
            }
            if !has_default {
                writeln!(text, "_ => break 'l{label},").unwrap();
                if let Some(Exit::Switch { used, .. }) = self.exits.last_mut() {
                    *used = true;
                }
            }
            text += "}\n";
            for (i, c) in cases.iter().enumerate() {
                let t = self.list(&b[c.2..c.3])?;
                text = format!("'l{}: {{\n{text}}}\n{t}", names[i]);
            }
        }
        self.scopes.pop();
        let Some(Exit::Switch { used, .. }) = self.exits.pop() else { unreachable!() };
        if used {
            writeln!(out, "'l{label}: {{\n{text}}}").unwrap();
        } else {
            *out += &text;
        }
        Ok(())
    }
}

/// Whether what follows a list is only reached by a jump.
fn ends(list: &[Stmt], unit: &Unit) -> bool {
    match list.last() {
        Some(Stmt::Break | Stmt::Continue | Stmt::Goto(_) | Stmt::GotoInto(..) | Stmt::Return(_)) => true,
        Some(Stmt::Block(b)) => ends(b, unit),
        Some(Stmt::If(_, a, b)) => ends(a, unit) && ends(b, unit),
        Some(Stmt::Expr(Expr::Call(f, _))) => {
            matches!(&**f, Expr::Id(n) if &**n == "__builtin_unreachable" || unit.functions.iter().any(|f| f.name == *n && f.never_returns))
        }
        Some(Stmt::For(_, None, _, b)) => !leaves(b),
        _ => false,
    }
}

/// Whether a loop's body has a `break` for the loop.
fn leaves(b: &[Stmt]) -> bool {
    b.iter().any(|s| match s {
        Stmt::Break => true,
        Stmt::Block(b) => leaves(b),
        Stmt::If(_, a, b) => leaves(a) || leaves(b),
        _ => false,
    })
}

fn without_break(list: &mut Vec<Stmt>) {
    match list.last_mut() {
        Some(Stmt::Break) => drop(list.pop()),
        Some(Stmt::Block(b)) => without_break(b),
        _ => {}
    }
}

fn all_variables<'a>(list: &'a [Stmt], out: &mut Vec<&'a Var>) {
    for s in list {
        match s {
            Stmt::Decl(v) => out.extend(v),
            Stmt::Block(b) | Stmt::While(_, b) | Stmt::DoWhile(b, _) | Stmt::Switch(_, b) => all_variables(b, out),
            Stmt::For(i, _, _, b) => {
                if let Some(Stmt::Decl(v)) = i.as_deref() {
                    out.extend(v);
                }
                all_variables(b, out);
            }
            Stmt::If(_, a, b) => {
                all_variables(a, out);
                all_variables(b, out);
            }
            _ => {}
        }
    }
}

fn is_zero(i: &Init) -> bool {
    match i {
        Init::One(e) => matches!(&**e, Expr::Int(0, _)),
        Init::List(l) => l.iter().all(|x| is_zero(&x.1)),
    }
}

/// `b".."`, of `n` bytes.
fn byte_string(s: &[u8], n: usize) -> String {
    let mut out = String::from("b\"");
    for i in 0..n {
        match s.get(i).copied().unwrap_or(0) {
            b'"' => out += "\\\"",
            b'\\' => out += "\\\\",
            b'\n' => out += "\\n",
            0 => out += "\\0",
            c @ 32..=126 => out.push(c as char),
            c => write!(out, "\\x{c:02x}").unwrap(),
        }
    }
    out + "\""
}

const MAIN: &str = r#"pub fn main() {
    let mut args_strings: Vec<Vec<u8>> = ::std::env::args()
        .map(|arg| {
            ::std::ffi::CString::new(arg).expect("Failed to convert argument into CString.").into_bytes_with_nul()
        })
        .collect();
    let mut args_ptrs: Vec<*mut ::core::ffi::c_char> = args_strings
        .iter_mut()
        .map(|arg| arg.as_mut_ptr() as *mut ::core::ffi::c_char)
        .chain(::core::iter::once(::core::ptr::null_mut()))
        .collect();
    unsafe {
        ::std::process::exit(main_0(
            (args_ptrs.len() - 1) as ::core::ffi::c_int,
            args_ptrs.as_mut_ptr() as *mut *mut ::core::ffi::c_char,
        ) as i32)
    }
}
"#;
