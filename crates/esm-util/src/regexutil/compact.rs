//! A matcher for the regexps which are too big for the `regex` crate.
//!
//! That crate builds a UTF-8 automaton for every copy of a class, so e.g. `\pL{1000}` takes
//! hundreds of megabytes. As in Go, the program here has one instruction per copy, the copies share
//! the table of the class, and matching simulates the NFA: it is slower, but small.
use std::collections::HashMap;

use super::syntax::{Op, Regexp, flags, fold_range};

#[derive(Debug)]
enum Inst {
    /// Consumes a char of the table with this index.
    Class(u32),
    /// Passes if the zero-width assertion holds.
    Assert(Op),
    Split(u32, u32),
    Jmp(u32),
    Match,
}

#[derive(Debug, Default)]
pub(super) struct Program {
    insts: Vec<Inst>,
    /// Sorted range pairs.
    classes: Vec<Box<[u32]>>,
}

#[derive(Default)]
struct Compiler {
    prog: Program,
    class_ids: HashMap<Box<[u32]>, u32>,
}

impl Compiler {
    fn pc(&self) -> u32 {
        // The parser limits the size of a program to a few million instructions.
        self.prog.insts.len() as u32
    }

    fn push(&mut self, inst: Inst) -> u32 {
        let pc = self.pc();
        self.prog.insts.push(inst);
        pc
    }

    fn class(&mut self, ranges: &[u32]) {
        let id = match self.class_ids.get(ranges) {
            Some(&id) => id,
            None => {
                let id = self.prog.classes.len() as u32;
                self.prog.classes.push(ranges.into());
                self.class_ids.insert(ranges.into(), id);
                id
            }
        };
        self.push(Inst::Class(id));
    }

    fn emit(&mut self, re: &Regexp) {
        match re.op {
            Op::NoMatch => self.class(&[]),
            Op::Literal => {
                for &r in &re.rune {
                    if re.flags & flags::FOLD_CASE != 0 {
                        let orbit: Vec<u32> = fold_range(r, r).into_iter().flat_map(|(lo, hi)| [lo, hi]).collect();
                        self.class(&orbit);
                    } else {
                        self.class(&[r, r]);
                    }
                }
            }
            Op::CharClass => self.class(&re.rune),
            Op::AnyCharNotNL => self.class(&[0, 9, 11, 0x10FFFF]),
            Op::AnyChar => self.class(&[0, 0x10FFFF]),
            Op::BeginLine | Op::EndLine | Op::BeginText | Op::EndText | Op::WordBoundary | Op::NoWordBoundary => {
                self.push(Inst::Assert(re.op));
            }
            Op::Capture => self.emit(&re.sub[0]),
            Op::Star => self.star(&re.sub[0]),
            Op::Plus => {
                let start = self.pc();
                self.emit(&re.sub[0]);
                let next = self.pc() + 1;
                self.push(Inst::Split(start, next));
            }
            Op::Quest => self.optional(&re.sub[0], 1),
            Op::Repeat => {
                for _ in 0..re.min {
                    self.emit(&re.sub[0]);
                }
                if re.max < 0 {
                    self.star(&re.sub[0]);
                } else {
                    self.optional(&re.sub[0], re.max - re.min);
                }
            }
            Op::Concat => re.sub.iter().for_each(|sub| self.emit(sub)),
            Op::Alternate => self.alternate(&re.sub),
            // The parser never leaves pseudo operators in a tree.
            Op::EmptyMatch | Op::LeftParen | Op::VerticalBar => {}
        }
    }

    fn star(&mut self, sub: &Regexp) {
        let split = self.push(Inst::Match);
        self.emit(sub);
        self.push(Inst::Jmp(split));
        self.prog.insts[split as usize] = Inst::Split(split + 1, self.pc());
    }

    /// Up to `n` copies of `sub`; skipping one skips all the following ones.
    fn optional(&mut self, sub: &Regexp, n: i32) {
        let splits: Vec<u32> = (0..n)
            .map(|_| {
                let split = self.push(Inst::Match);
                self.emit(sub);
                split
            })
            .collect();
        let end = self.pc();
        for split in splits {
            self.prog.insts[split as usize] = Inst::Split(split + 1, end);
        }
    }

    fn alternate(&mut self, subs: &[Regexp]) {
        let mut jumps = Vec::new();
        for (i, sub) in subs.iter().enumerate() {
            if i + 1 == subs.len() {
                self.emit(sub);
                break;
            }
            let split = self.push(Inst::Match);
            self.emit(sub);
            jumps.push(self.push(Inst::Jmp(0)));
            self.prog.insts[split as usize] = Inst::Split(split + 1, self.pc());
        }
        let end = self.pc();
        for jump in jumps {
            self.prog.insts[jump as usize] = Inst::Jmp(end);
        }
    }
}

/// The threads waiting for the next char.
#[derive(Default)]
struct Threads {
    pcs: Vec<u32>,
    /// One past the position at which every instruction was last visited, zero if never.
    visited: Vec<usize>,
    stack: Vec<u32>,
}

/// Go's `\b` and `\B` only know ASCII word chars.
fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn holds(op: Op, before: Option<char>, after: Option<char>) -> bool {
    match op {
        Op::BeginText => before.is_none(),
        Op::EndText => after.is_none(),
        Op::BeginLine => before.is_none_or(|c| c == '\n'),
        Op::EndLine => after.is_none_or(|c| c == '\n'),
        Op::WordBoundary => is_word(before) != is_word(after),
        _ => is_word(before) == is_word(after),
    }
}

fn in_class(ranges: &[u32], r: u32) -> bool {
    let pairs = ranges.as_chunks::<2>().0;
    let n = pairs.partition_point(|p| p[1] < r);
    pairs.get(n).is_some_and(|p| p[0] <= r)
}

impl Program {
    pub(super) fn new(re: &Regexp) -> Self {
        let mut c = Compiler::default();
        c.emit(re);
        c.push(Inst::Match);
        c.prog.insts.shrink_to_fit();
        c.prog
    }

    /// Follows the instructions which consume nothing, from `pc` at the position `pos` between the
    /// chars `before` and `after`. Returns true if the match is reached.
    fn add(&self, t: &mut Threads, pc: u32, pos: usize, before: Option<char>, after: Option<char>) -> bool {
        t.stack.push(pc);
        while let Some(pc) = t.stack.pop() {
            if std::mem::replace(&mut t.visited[pc as usize], pos + 1) == pos + 1 {
                continue;
            }
            match self.insts[pc as usize] {
                Inst::Class(_) => t.pcs.push(pc),
                Inst::Assert(op) if holds(op, before, after) => t.stack.push(pc + 1),
                Inst::Assert(_) => {}
                Inst::Split(a, b) => t.stack.extend([b, a]),
                Inst::Jmp(to) => t.stack.push(to),
                Inst::Match => return true,
            }
        }
        false
    }

    /// Reports whether `s` contains any match.
    pub(super) fn is_match(&self, s: &str) -> bool {
        let anchored = matches!(self.insts.first(), Some(Inst::Assert(Op::BeginText)));
        // Zeroed memory is cheap to allocate, so a failure on the first chars doesn't cost the size of
        // the program.
        let threads = || Threads { visited: vec![0; self.insts.len()], ..Threads::default() };
        let (mut current, mut next) = (threads(), threads());
        let mut chars = s.chars();
        let mut c = chars.next();
        if self.add(&mut current, 0, 0, None, c) {
            return true;
        }
        let mut pos = 0;
        while let Some(consumed) = c {
            c = chars.next();
            pos += 1;
            next.pcs.clear();
            for &pc in &current.pcs {
                let Inst::Class(id) = self.insts[pc as usize] else {
                    continue;
                };
                if in_class(&self.classes[id as usize], u32::from(consumed))
                    && self.add(&mut next, pc + 1, pos, Some(consumed), c)
                {
                    return true;
                }
            }
            // A match may start at any position.
            if self.add(&mut next, 0, pos, Some(consumed), c) {
                return true;
            }
            std::mem::swap(&mut current, &mut next);
            if anchored && current.pcs.is_empty() {
                return false;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests;
