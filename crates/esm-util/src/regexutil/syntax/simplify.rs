//! `Regexp.Simplify()`: rewrites counted repetitions and other constructs.
use super::{Op, Regexp, flags};

impl Regexp {
    /// Returns an equivalent regexp without counted repetitions.
    pub fn simplify(mut self) -> Regexp {
        match self.op {
            Op::Capture | Op::Concat | Op::Alternate => {
                self.sub = std::mem::take(&mut self.sub).into_iter().map(Regexp::simplify).collect();
                self
            }
            Op::Star | Op::Plus | Op::Quest => {
                let sub = self.sub.remove(0).simplify();
                simplify1(self.op, self.flags, sub)
            }
            Op::Repeat => self.simplify_repeat(),
            _ => self,
        }
    }

    fn simplify_repeat(mut self) -> Regexp {
        let (min, max, fl) = (self.min, self.max, self.flags);
        // x{0} matches the empty string and doesn't even need x.
        if min == 0 && max == 0 {
            return Regexp::new(Op::EmptyMatch);
        }
        let sub = self.sub.remove(0).simplify();
        // x{n,} means at least n matches of x.
        if max == -1 {
            match min {
                0 => return simplify1(Op::Star, fl, sub),
                1 => return simplify1(Op::Plus, fl, sub),
                _ => {}
            }
            // x{4,} is xxxx+
            let mut re = Regexp::new(Op::Concat);
            re.sub = vec![sub.clone(); (min - 1) as usize];
            re.sub.push(simplify1(Op::Plus, fl, sub));
            return re;
        }
        if min == 1 && max == 1 {
            return sub;
        }
        // x{n,m} means n copies of x and m-n copies of x?, nested: x{2,5} = xx(x(x(x)?)?)?
        let mut prefix = (min > 0).then(|| {
            let mut re = Regexp::new(Op::Concat);
            re.sub = vec![sub.clone(); min as usize];
            re
        });
        if max > min {
            let mut suffix = simplify1(Op::Quest, fl, sub.clone());
            for _ in min + 1..max {
                let mut re = Regexp::new(Op::Concat);
                re.sub = vec![sub.clone(), suffix];
                suffix = simplify1(Op::Quest, fl, re);
            }
            match &mut prefix {
                None => return suffix,
                Some(p) => p.sub.push(suffix),
            }
        }
        prefix.unwrap_or_else(|| Regexp::new(Op::NoMatch))
    }
}

/// Simplifies `op` applied to the already simple `sub`.
fn simplify1(op: Op, fl: u16, sub: Regexp) -> Regexp {
    // Repeating the empty string still gives the empty string.
    if sub.op == Op::EmptyMatch {
        return sub;
    }
    // The operators are idempotent if the flags match.
    if op == sub.op && fl & flags::NON_GREEDY == sub.flags & flags::NON_GREEDY {
        return sub;
    }
    let mut re = Regexp::new(op);
    re.flags = fl;
    re.sub.push(sub);
    re
}
