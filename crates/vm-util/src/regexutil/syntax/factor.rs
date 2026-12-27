//! Factoring of common prefixes out of alternations, e.g. `ABC|ABD|AEF|BCX|BCY` becomes
//! `A(B[CD]|EF)|BC[XY]`.
use super::parse::{MAX_HEIGHT, Parser, clean_alt, is_char_class, merge_char_class};
use super::{ERR_NESTING_DEPTH, Error, Op, Regexp, err, flags};

impl Parser<'_> {
    /// Applies `op` to `subs`, hoisting up the nested nodes with the same op.
    pub(super) fn collapse(&mut self, mut subs: Vec<Regexp>, op: Op) -> Result<Regexp, Error> {
        if subs.len() == 1 {
            return Ok(subs.pop().expect("one item"));
        }
        let mut re = Regexp::new(op);
        for mut sub in subs {
            if sub.op == op {
                re.sub.append(&mut sub.sub);
            } else {
                re.sub.push(sub);
            }
        }
        if op == Op::Alternate {
            re.sub = self.factor(re.sub)?;
            if re.sub.len() == 1 {
                return Ok(re.sub.pop().expect("one item"));
            }
        }
        Ok(re)
    }

    fn factor(&mut self, sub: Vec<Regexp>) -> Result<Vec<Regexp>, Error> {
        if sub.len() < 2 {
            return Ok(sub);
        }
        // Every level adds a concatenation to the tree. Go finds out that the tree is too high only once it
        // is complete, but the stack is limited here.
        if self.factor_depth > MAX_HEIGHT {
            return err(ERR_NESTING_DEPTH, self.whole_regexp);
        }
        self.factor_depth += 1;
        let sub = self.factor_literal_prefixes(sub)?;
        let sub = self.factor_regexp_prefixes(sub)?;
        self.factor_depth -= 1;
        let mut sub = merge_single_chars(sub);
        // Collapse runs of empty matches.
        sub.dedup_by(|a, b| a.op == Op::EmptyMatch && b.op == Op::EmptyMatch);
        Ok(sub)
    }

    /// Round 1: factors out common literal prefixes.
    fn factor_literal_prefixes(&mut self, sub: Vec<Regexp>) -> Result<Vec<Regexp>, Error> {
        let mut out = Vec::with_capacity(sub.len());
        let mut run: Vec<Regexp> = Vec::new();
        // The common prefix of the regexps in `run`.
        let mut str: Vec<u32> = Vec::new();
        let mut str_flags = 0;
        for re in sub {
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
            self.flush_literal_run(&mut out, &mut run, &str, str_flags)?;
            run.push(re);
            (str, str_flags) = next;
        }
        self.flush_literal_run(&mut out, &mut run, &str, str_flags)?;
        Ok(out)
    }

    fn flush_literal_run(
        &mut self,
        out: &mut Vec<Regexp>,
        run: &mut Vec<Regexp>,
        str: &[u32],
        str_flags: u16,
    ) -> Result<(), Error> {
        if run.len() < 2 {
            out.append(run);
            return Ok(());
        }
        let mut prefix = Regexp::new(Op::Literal);
        prefix.flags = str_flags;
        prefix.rune = str.to_vec();
        let mut suffixes = Vec::with_capacity(run.len());
        for re in run.drain(..) {
            let mut re = remove_leading_string(re, str.len());
            self.check_limits(&mut re)?;
            suffixes.push(re);
        }
        let suffix = self.collapse(suffixes, Op::Alternate)?;
        let mut re = Regexp::new(Op::Concat);
        re.sub = vec![prefix, suffix];
        out.push(re);
        Ok(())
    }

    /// Round 2: factors out common simple prefixes, the first piece of each concatenation.
    ///
    /// Only char classes and fixed repeats of them are factored: collapsing the distinct automaton
    /// paths of complex subexpressions would affect correctness.
    fn factor_regexp_prefixes(&mut self, sub: Vec<Regexp>) -> Result<Vec<Regexp>, Error> {
        let mut out = Vec::with_capacity(sub.len());
        let mut run: Vec<Regexp> = Vec::new();
        let mut first: Option<Regexp> = None;
        for re in sub {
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
            self.flush_regexp_run(&mut out, &mut run, first.take())?;
            run.push(re);
            first = next;
        }
        self.flush_regexp_run(&mut out, &mut run, first)?;
        Ok(out)
    }

    fn flush_regexp_run(
        &mut self,
        out: &mut Vec<Regexp>,
        run: &mut Vec<Regexp>,
        first: Option<Regexp>,
    ) -> Result<(), Error> {
        let Some(prefix) = first.filter(|_| run.len() >= 2) else {
            out.append(run);
            return Ok(());
        };
        let mut suffixes = Vec::with_capacity(run.len());
        for re in run.drain(..) {
            let mut re = remove_leading_regexp(re);
            self.check_limits(&mut re)?;
            suffixes.push(re);
        }
        let suffix = self.collapse(suffixes, Op::Alternate)?;
        let mut re = Regexp::new(Op::Concat);
        re.sub = vec![prefix, suffix];
        out.push(re);
        Ok(())
    }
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
