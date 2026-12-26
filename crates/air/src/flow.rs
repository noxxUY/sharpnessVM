//! The paths through a function, for a language that wants every branch to say where its sides meet again.
//!
//! A block that only one other leads to is written inside the branch that leads to it. The others are *placed*: written
//! once, after everything their dominator leads to, and run only if some branch asked for them, unless every path does.

use std::collections::BTreeSet;

use crate::module::{CodeBlock, Label};

#[derive(Debug, Default)]
pub struct Flow {
    /// For each block, the placed ones it dominates directly, in the order they are written.
    pub placed: Vec<Vec<Label>>,
    /// Those of a loop's first block that go after the loop.
    pub after: Vec<Vec<Label>>,
    /// Blocks written inside the only branch that leads to them.
    pub inside: Vec<bool>,
    /// Placed blocks that some path avoids.
    pub guarded: Vec<bool>,
    /// First blocks of loops.
    pub heads: Vec<bool>,
    /// Edges that go back to the head of a loop.
    back: BTreeSet<(Label, Label)>,
    /// A loop that can be entered at more than one place: none of the above holds.
    pub tangled: bool,
}

/// `parents[b]`: the block every path from `root` to `b` goes through last. `order`: from the root on, each block after
/// those that lead to it, except by loops.
fn dominators(order: &[Label], from: &[Vec<Label>]) -> Vec<Label> {
    let mut place = vec![usize::MAX; from.len()];
    order.iter().enumerate().for_each(|(i, &b)| place[b] = i);
    let mut parent = vec![usize::MAX; from.len()];
    let Some(&root) = order.first() else { return parent };
    parent[root] = root;
    let mut changed = true;
    while std::mem::take(&mut changed) {
        for &b in &order[1..] {
            let mut new = usize::MAX;
            for &p in from[b].iter().filter(|&&p| parent[p] != usize::MAX) {
                let (mut a, mut c) = (p, if new == usize::MAX { p } else { new });
                while a != c {
                    if place[a] > place[c] { a = parent[a] } else { c = parent[c] }
                }
                new = a;
            }
            if parent[b] != new {
                parent[b] = new;
                changed = true;
            }
        }
    }
    parent
}

/// Whether `a` is on the way from the root to `b`.
fn dominates(parent: &[Label], a: Label, mut b: Label) -> bool {
    while b != a {
        if parent[b] == usize::MAX || parent[b] == b {
            return false;
        }
        b = parent[b];
    }
    true
}

/// Every block reached from `root`, each before those it leads to, except by loops.
fn visit(next: &[Vec<Label>], root: Label) -> Vec<Label> {
    let (mut seen, mut order, mut stack) = (vec![false; next.len()], Vec::new(), vec![(root, 0)]);
    seen[root] = true;
    while let Some((b, i)) = stack.last_mut() {
        if let Some(&n) = next[*b].get(*i) {
            *i += 1;
            if !std::mem::replace(&mut seen[n], true) {
                stack.push((n, 0));
            }
        } else {
            order.push(*b);
            stack.pop();
        }
    }
    order.reverse();
    order
}

fn turned(next: &[Vec<Label>]) -> Vec<Vec<Label>> {
    let mut from = vec![Vec::new(); next.len()];
    for (b, all) in next.iter().enumerate() {
        all.iter().for_each(|&n| from[n].push(b));
    }
    from
}

impl Flow {
    pub fn new(blocks: &[CodeBlock]) -> Self {
        let count = blocks.len();
        let mut next: Vec<Vec<Label>> = blocks.iter().map(|b| b.end.targets()).collect();
        for n in &mut next {
            n.sort_unstable();
            n.dedup();
        }
        let order = visit(&next, 0);
        let mut place = vec![usize::MAX; count];
        order.iter().enumerate().for_each(|(i, &b)| place[b] = i);
        // Blocks nobody reaches do not count.
        (0..count).filter(|&b| place[b] == usize::MAX).for_each(|b| next[b].clear());
        let from = turned(&next);
        let parent = dominators(&order, &from);

        let mut r = Self {
            placed: vec![Vec::new(); count],
            after: vec![Vec::new(); count],
            inside: vec![false; count],
            guarded: vec![false; count],
            heads: vec![false; count],
            ..Self::default()
        };
        for &b in &order {
            for &n in next[b].iter().filter(|&&n| place[n] <= place[b]) {
                if !dominates(&parent, n, b) {
                    r.tangled = true;
                    return r;
                }
                r.back.insert((b, n));
                r.heads[n] = true;
            }
        }
        // Which paths meet for sure, with the end of a turn of a loop as one more way out.
        let mut onward: Vec<Vec<Label>> = next
            .iter()
            .enumerate()
            .map(|(b, all)| {
                let mut all: Vec<Label> = all.iter().map(|&n| if r.back.contains(&(b, n)) { count } else { n }).collect();
                if all.is_empty() {
                    all.push(count);
                }
                all
            })
            .collect();
        onward.push(Vec::new());
        let backwards = turned(&onward);
        let meets = dominators(&visit(&backwards, count), &onward);
        for &b in &order[1..] {
            let above = parent[b];
            let ways = from[b].iter().filter(|&&p| !r.back.contains(&(p, b))).count();
            let outside = r.heads[above] && !r.in_loop(&from, above, b);
            if outside {
                r.after[above].push(b);
                r.guarded[b] = true;
            } else if ways == 1 {
                r.inside[b] = true;
            } else {
                r.placed[above].push(b);
                r.guarded[b] = !dominates(&meets, b, above);
            }
        }
        r
    }

    /// Whether the loop that starts at `head` can go around again from `b`.
    fn in_loop(&self, from: &[Vec<Label>], head: Label, b: Label) -> bool {
        let mut seen = BTreeSet::new();
        let mut left: Vec<Label> = self.back.iter().filter(|e| e.1 == head).map(|e| e.0).collect();
        while let Some(n) = left.pop() {
            if n == b {
                return true;
            }
            if n != head && seen.insert(n) {
                left.extend(&from[n]);
            }
        }
        false
    }

    pub fn goes_back(&self, from: Label, to: Label) -> bool {
        self.back.contains(&(from, to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::End;

    fn flow(ends: Vec<End>) -> Flow {
        Flow::new(&ends.into_iter().map(|end| CodeBlock { code: vec![], end }).collect::<Vec<_>>())
    }

    #[test]
    fn sides_meet_where_every_path_goes() {
        // 0 -> 1 | 2; 1 -> 3 | 2; 2 -> 3; 3 returns.
        let f = flow(vec![End::Branch(0, 1, 2), End::Branch(0, 3, 2), End::Jump(3), End::Return(None)]);
        assert_eq!(f.placed[0], [2, 3]);
        assert_eq!((f.inside, f.guarded), (vec![false, true, false, false], vec![false, false, true, false]));
    }

    #[test]
    fn a_loop_and_what_follows_it() {
        // 0 -> 1; 1 -> 1 | 2; 2 returns.
        let f = flow(vec![End::Jump(1), End::Branch(0, 1, 2), End::Return(None)]);
        assert!(f.heads[1] && f.inside[1] && f.goes_back(1, 1) && !f.tangled);
        assert_eq!(f.after[1], [2]);
    }

    #[test]
    fn a_loop_with_two_entrances_is_tangled() {
        assert!(flow(vec![End::Branch(0, 1, 2), End::Jump(2), End::Branch(0, 1, 3), End::Return(None)]).tangled);
    }
}
