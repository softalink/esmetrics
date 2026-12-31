//! Factoring of common prefixes out of alternations, e.g. `ABC|ABD|AEF|BCX|BCY` becomes
//! `A(B[CD]|EF)|BC[XY]`.
use super::parse::{MAX_HEIGHT, Parser, clean_alt, is_char_class, merge_char_class};
use super::{ERR_NESTING_DEPTH, Error, Op, Regexp, err, flags};

/// Items of an alternation.
struct Group {
    /// The common prefix, which has been removed from the items. Without it, they stay as they are.
    prefix: Option<Regexp>,
    items: Vec<Regexp>,
}

/// An alternation which is being factored.
struct Level {
    is_literal_round: bool,
    /// The groups of the current round which haven't been processed yet.
    groups: std::vec::IntoIter<Group>,
    /// The prefix of the group whose items are factored by the next level.
    prefix: Option<Regexp>,
    /// The results of the current round.
    out: Vec<Regexp>,
}

impl Level {
    fn new(groups: Vec<Group>) -> Self {
        Self { is_literal_round: true, groups: groups.into_iter(), prefix: None, out: Vec::new() }
    }
}

/// Joins `subs` with `op`, hoisting up the nested nodes with the same op.
fn flatten(subs: Vec<Regexp>, op: Op) -> Vec<Regexp> {
    let mut flat = Vec::with_capacity(subs.len());
    for mut sub in subs {
        if sub.op == op {
            flat.append(&mut sub.sub);
        } else {
            flat.push(sub);
        }
    }
    flat
}

/// Adds `items` with the common `prefix` to `groups`.
fn push_group(groups: &mut Vec<Group>, prefix: Option<Regexp>, mut items: Vec<Regexp>) {
    match groups.last_mut() {
        Some(last) if prefix.is_none() && last.prefix.is_none() => last.items.append(&mut items),
        _ => groups.push(Group { prefix, items }),
    }
}

impl Parser<'_> {
    /// Applies `op` to `subs`, hoisting up the nested nodes with the same op.
    pub(super) fn collapse(&mut self, mut subs: Vec<Regexp>, op: Op) -> Result<Regexp, Error> {
        if subs.len() == 1 {
            return Ok(subs.pop().expect("one item"));
        }
        let subs = flatten(subs, op);
        if op == Op::Alternate {
            return self.factor(subs);
        }
        let mut re = Regexp::new(op);
        re.sub = subs;
        Ok(re)
    }

    /// Returns the alternation of `subs` with factored prefixes.
    ///
    /// Go uses recursion for the items which follow a prefix. Here they are kept in a list, since the stack is limited.
    fn factor(&mut self, subs: Vec<Regexp>) -> Result<Regexp, Error> {
        let mut levels = vec![Level::new(self.group_by_literal(subs)?)];
        loop {
            let depth = levels.len();
            let level = levels.last_mut().expect("the first level is removed only at the end");
            if let Some(Group { prefix, items }) = level.groups.next() {
                if prefix.is_none() {
                    level.out.extend(items);
                    continue;
                }
                // Every level adds a concatenation to the tree. Go finds out that the tree is too high only once
                // it is complete. So if such an expression is also too large, Go reports only the latter.
                if depth > MAX_HEIGHT as usize {
                    return err(ERR_NESTING_DEPTH, self.whole_regexp);
                }
                level.prefix = prefix;
                levels.push(Level::new(self.group_by_literal(flatten(items, Op::Alternate))?));
                continue;
            }
            let subs = std::mem::take(&mut level.out);
            if level.is_literal_round {
                level.is_literal_round = false;
                level.groups = self.group_by_regexp(subs)?.into_iter();
                continue;
            }
            let suffix = alternation(subs);
            levels.pop();
            let Some(parent) = levels.last_mut() else {
                return Ok(suffix);
            };
            let mut re = Regexp::new(Op::Concat);
            re.sub.extend(parent.prefix.take());
            re.sub.push(suffix);
            parent.out.push(re);
        }
    }

    /// Round 1: finds common literal prefixes.
    fn group_by_literal(&mut self, subs: Vec<Regexp>) -> Result<Vec<Group>, Error> {
        let mut groups = Vec::new();
        let mut run: Vec<Regexp> = Vec::new();
        // The common prefix of the regexps in `run`.
        let mut str: Vec<u32> = Vec::new();
        let mut str_flags = 0;
        for re in subs {
            let (istr, iflags) = leading_string(&re);
            if iflags == str_flags {
                let same = str.iter().zip(istr).take_while(|(a, b)| a == b).count();
                if same > 0 {
                    str.truncate(same);
                    run.push(re);
                    continue;
                }
            }
            let next = (istr.to_vec(), iflags);
            self.flush_literal_run(&mut groups, &mut run, &str, str_flags)?;
            run.push(re);
            (str, str_flags) = next;
        }
        self.flush_literal_run(&mut groups, &mut run, &str, str_flags)?;
        Ok(groups)
    }

    fn flush_literal_run(
        &mut self,
        groups: &mut Vec<Group>,
        run: &mut Vec<Regexp>,
        str: &[u32],
        str_flags: u16,
    ) -> Result<(), Error> {
        let mut items = std::mem::take(run);
        if items.len() < 2 {
            push_group(groups, None, items);
            return Ok(());
        }
        let mut prefix = Regexp::new(Op::Literal);
        prefix.flags = str_flags;
        prefix.rune = str.to_vec();
        items = items.into_iter().map(|re| remove_leading_string(re, str.len())).collect();
        items.iter_mut().try_for_each(|re| self.check_limits(re))?;
        push_group(groups, Some(prefix), items);
        Ok(())
    }

    /// Round 2: finds common simple prefixes, the first piece of each concatenation.
    ///
    /// Only char classes and fixed repeats of them are factored: collapsing the distinct automaton
    /// paths of complex subexpressions would affect correctness.
    fn group_by_regexp(&mut self, subs: Vec<Regexp>) -> Result<Vec<Group>, Error> {
        let mut groups = Vec::new();
        let mut run: Vec<Regexp> = Vec::new();
        let mut first: Option<Regexp> = None;
        for re in subs {
            let ifirst = leading_regexp(&re);
            if let (Some(first), Some(ifirst)) = (&first, ifirst)
                && first.equal(ifirst)
                && (is_char_class(first)
                    || (first.op == Op::Repeat && first.min == first.max && is_char_class(&first.sub[0])))
            {
                run.push(re);
                continue;
            }
            let next = ifirst.cloned();
            self.flush_regexp_run(&mut groups, &mut run, first.take())?;
            run.push(re);
            first = next;
        }
        self.flush_regexp_run(&mut groups, &mut run, first)?;
        Ok(groups)
    }

    fn flush_regexp_run(
        &mut self,
        groups: &mut Vec<Group>,
        run: &mut Vec<Regexp>,
        first: Option<Regexp>,
    ) -> Result<(), Error> {
        let mut items = std::mem::take(run);
        let prefix = first.filter(|_| items.len() >= 2);
        if prefix.is_some() {
            items = items.into_iter().map(remove_leading_regexp).collect();
            items.iter_mut().try_for_each(|re| self.check_limits(re))?;
        }
        push_group(groups, prefix, items);
        Ok(())
    }
}

/// Finishes an alternation after both rounds.
fn alternation(subs: Vec<Regexp>) -> Regexp {
    let mut subs = merge_single_chars(subs);
    // Collapse runs of empty matches.
    subs.dedup_by(|a, b| a.op == Op::EmptyMatch && b.op == Op::EmptyMatch);
    if subs.len() == 1 {
        return subs.pop().expect("one item");
    }
    let mut re = Regexp::new(Op::Alternate);
    re.sub = subs;
    re
}

/// Round 3: collapses runs of single literals and classes into one class.
fn merge_single_chars(sub: Vec<Regexp>) -> Vec<Regexp> {
    let mut out = Vec::with_capacity(sub.len());
    let mut run: Vec<Regexp> = Vec::new();
    let flush = |out: &mut Vec<Regexp>, run: &mut Vec<Regexp>| {
        if run.len() < 2 {
            out.append(run);
            return;
        }
        // Start with the most complex regexp of the run.
        let mut max = 0;
        for j in 1..run.len() {
            if (run[max].op, run[max].rune.len()) < (run[j].op, run[j].rune.len()) {
                max = j;
            }
        }
        run.swap(0, max);
        let mut rest = run.drain(..);
        let mut dst = rest.next().expect("the run has at least two items");
        for src in rest {
            merge_char_class(&mut dst, &src);
        }
        clean_alt(&mut dst);
        out.push(dst);
    };
    for re in sub {
        if is_char_class(&re) {
            run.push(re);
            continue;
        }
        flush(&mut out, &mut run);
        out.push(re);
    }
    flush(&mut out, &mut run);
    out
}

/// The literal string which `re` begins with and its case folding flag.
fn leading_string(re: &Regexp) -> (&[u32], u16) {
    let re = match re.sub.first() {
        Some(first) if re.op == Op::Concat => first,
        _ => re,
    };
    if re.op != Op::Literal {
        return (&[], 0);
    }
    (&re.rune, re.flags & flags::FOLD_CASE)
}

/// Removes the first `n` runes of the leading string of `re`.
fn remove_leading_string(mut re: Regexp, n: usize) -> Regexp {
    // The cached size is outdated once the string is shorter.
    re.size = 0;
    if re.op == Op::Concat && !re.sub.is_empty() {
        let sub = remove_leading_string(re.sub.remove(0), n);
        if sub.op != Op::EmptyMatch {
            re.sub.insert(0, sub);
        } else if re.sub.len() == 1 {
            return re.sub.pop().expect("one item");
        }
        return re;
    }
    if re.op == Op::Literal {
        re.rune.drain(..n.min(re.rune.len()));
        if re.rune.is_empty() {
            re.op = Op::EmptyMatch;
        }
    }
    re
}

/// The regexp which `re` begins with.
fn leading_regexp(re: &Regexp) -> Option<&Regexp> {
    if re.op == Op::EmptyMatch {
        return None;
    }
    if re.op == Op::Concat
        && let Some(sub) = re.sub.first()
    {
        return (sub.op != Op::EmptyMatch).then_some(sub);
    }
    Some(re)
}

fn remove_leading_regexp(mut re: Regexp) -> Regexp {
    re.size = 0;
    if re.op == Op::Concat && !re.sub.is_empty() {
        re.sub.remove(0);
        match re.sub.len() {
            0 => re.op = Op::EmptyMatch,
            1 => return re.sub.pop().expect("one item"),
            _ => {}
        }
        return re;
    }
    Regexp::new(Op::EmptyMatch)
}
