//! `goto` into a loop or a branch, which is how a coroutine of Goose's goes on where it stopped.
//!
//! Rust only goes out of things. So the function gets a variable for the way to go. A jump sets it and
//! goes to in front of the statement its label is somewhere in; loops and branches on the way there
//! are entered whatever their condition says; and each list of statements in them starts with a jump
//! over what comes before the way goes on. At the label the variable is cleared.

use super::parse::{Expr, Name, Stmt};
use super::Res;
use std::collections::HashMap;

/// What a condition on the way says while the variable is set.
#[derive(Clone, Copy, Debug)]
pub enum Way {
    /// True for this label's number, and as it was otherwise.
    In(u32),
    /// False for it.
    Past(u32),
    /// What a `switch` is on: for this label's number, this value.
    Case(u32, i64),
}

/// In which statement of a list, and in which list of that.
type Step = (usize, usize);

struct Found {
    labels: HashMap<Name, (Vec<Step>, usize)>,
    gotos: Vec<(Name, Vec<Step>, usize)>,
}

fn lists(s: &mut Stmt) -> Vec<&mut Vec<Stmt>> {
    match s {
        Stmt::Block(b) | Stmt::While(_, b) | Stmt::DoWhile(b, _) | Stmt::For(_, _, _, b) | Stmt::Switch(_, b) => vec![b],
        Stmt::If(_, a, b) => vec![a, b],
        _ => vec![],
    }
}

fn find(list: &mut [Stmt], path: &mut Vec<Step>, f: &mut Found) {
    for (i, s) in list.iter_mut().enumerate() {
        match s {
            Stmt::Label(n) => drop(f.labels.insert(n.clone(), (path.clone(), i))),
            Stmt::Goto(n) => f.gotos.push((n.clone(), path.clone(), i)),
            _ => {}
        }
        for (k, l) in lists(s).into_iter().enumerate() {
            path.push((i, k));
            find(l, path, f);
            path.pop();
        }
    }
}

/// Rewrites the jumps that need it. Whether there were any.
pub fn structure(body: &mut Vec<Stmt>) -> Res<bool> {
    for id in 1.. {
        let mut f = Found { labels: HashMap::new(), gotos: vec![] };
        find(body, &mut vec![], &mut f);
        let into = |(n, path, _): &&(Name, Vec<Step>, usize)| f.labels.get(n).is_some_and(|l| !path.starts_with(&l.0));
        let Some((name, ..)) = f.gotos.iter().find(into) else { return Ok(id > 1) };
        let (path, last) = &f.labels[name];
        // The innermost list around the label and all the jumps to it.
        let mine: Vec<_> = f.gotos.iter().filter(into).filter(|g| g.0 == *name).collect();
        let shared = mine.iter().map(|g| g.1.iter().zip(path).take_while(|(a, b)| a == b).count()).min().unwrap();
        let k = path[shared].0;
        if mine.iter().any(|g| g.1.get(shared).map_or(g.2, |s| s.0) >= k) {
            return Err(format!("a goto to {name} goes backwards into a statement"));
        }
        let (name, path, last) = (name.clone(), path.clone(), *last);
        let stop: Name = format!("{name}@{id}").into();
        redirect(body, &name, id, &stop, &mut vec![], &path);
        let mut at = &mut *body;
        for &(i, l) in &path[..shared] {
            at = lists(&mut at[i]).swap_remove(l);
        }
        enter(&mut at[k], path[shared].1, &path[shared + 1..], last, id, &stop, 1)?;
        at.insert(k, Stmt::Label(stop));
    }
    unreachable!()
}

fn redirect(list: &mut [Stmt], name: &Name, id: u32, stop: &Name, path: &mut Vec<Step>, label: &[Step]) {
    for (i, s) in list.iter_mut().enumerate() {
        if matches!(s, Stmt::Goto(n) if n == name) && !path.starts_with(label) {
            *s = Stmt::GotoInto(id, stop.clone());
        }
        for (k, l) in lists(s).into_iter().enumerate() {
            path.push((i, k));
            redirect(l, name, id, stop, path, label);
            path.pop();
        }
    }
}

fn enter(s: &mut Stmt, which: usize, rest: &[Step], last: usize, id: u32, stop: &Name, depth: u32) -> Res<()> {
    let list = match s {
        Stmt::Switch(e, b) => {
            // A case of its own, in front of the statement the way goes on in.
            let value = i32::MIN as i64 + id as i64;
            *e = Expr::Into(Way::Case(id, value), Some(Box::new(e.clone())));
            let at = match rest.split_first() {
                Some((&(i, l), rest)) => {
                    enter(&mut b[i], l, rest, last, id, stop, depth + 1)?;
                    i
                }
                None => {
                    b.insert(last + 1, Stmt::Arrived);
                    last
                }
            };
            let case = Expr::Unary("-", Box::new(Expr::Int(value.unsigned_abs(), super::parse::Int::Long)));
            b.insert(at, Stmt::Case(case));
            return Ok(());
        }
        Stmt::For(Some(_), ..) => {
            let Stmt::For(init, c, next, body) = std::mem::replace(s, Stmt::Block(vec![])) else { unreachable!() };
            let over: Name = format!("{stop}@{depth}for").into();
            let Stmt::Block(b) = s else { unreachable!() };
            b.extend([Stmt::IfInto(id, over.clone()), *init.unwrap(), Stmt::Label(over), Stmt::For(None, c, next, body)]);
            return enter(&mut b[3], which, rest, last, id, stop, depth);
        }
        Stmt::For(_, c, _, b) => {
            if let Some(e) = c.take() {
                *c = Some(Expr::Into(Way::In(id), Some(Box::new(e))));
            }
            b
        }
        Stmt::While(c, b) => {
            *c = Expr::Into(Way::In(id), Some(Box::new(c.clone())));
            b
        }
        Stmt::If(c, a, b) => {
            let way = if which == 0 { Way::In(id) } else { Way::Past(id) };
            *c = Expr::Into(way, Some(Box::new(c.clone())));
            if which == 0 { a } else { b }
        }
        Stmt::Block(b) | Stmt::DoWhile(b, _) => b,
        _ => unreachable!(),
    };
    let here: Name = format!("{stop}@{depth}").into();
    let at = match rest.split_first() {
        Some((&(i, l), rest)) => {
            enter(&mut list[i], l, rest, last, id, stop, depth + 1)?;
            i
        }
        None => {
            list.insert(last + 1, Stmt::Arrived);
            last
        }
    };
    list.insert(at, Stmt::Label(here.clone()));
    list.insert(0, Stmt::IfInto(id, here));
    Ok(())
}
