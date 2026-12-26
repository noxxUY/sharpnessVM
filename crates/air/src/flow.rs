//! The paths through a function, for a language that wants every branch to say where its sides meet again.

use crate::module::{CodeBlock, End, Label};

pub struct Flow {
    /// The first block every path from this one goes through. One past those of the function is the end that every
    /// return leads to.
    pub meets: Vec<Label>,
    pub loops: bool,
}

impl Flow {
    pub fn new(blocks: &[CodeBlock]) -> Self {
        let exit = blocks.len();
        let mut next: Vec<Vec<Label>> = blocks
            .iter()
            .map(|b| if matches!(b.end, End::Return(_) | End::Unreachable) { vec![exit] } else { b.end.targets() })
            .collect();
        next.push(Vec::new());
        let (order, loops) = visit(&next);
        let mut meets = vec![exit; exit + 1];
        if !loops {
            // Each block comes after all it leads to, so one pass is enough.
            let mut place = vec![usize::MAX; exit + 1];
            for (i, &b) in order.iter().enumerate() {
                place[b] = i;
                let mut meet = next[b].first().copied().unwrap_or(exit);
                for &other in next[b].iter().skip(1) {
                    let mut o = other;
                    while meet != o {
                        // The one that comes earlier in the function has the longer way to go.
                        if place[meet] > place[o] { meet = meets[meet] } else { o = meets[o] }
                    }
                }
                meets[b] = meet;
            }
        }
        Self { meets, loops }
    }
}

/// Blocks with those they lead to first, and whether there is a loop.
fn visit(next: &[Vec<Label>]) -> (Vec<Label>, bool) {
    let (mut state, mut order, mut loops) = (vec![0u8; next.len()], Vec::new(), false);
    let mut stack = vec![(0, 0)];
    state[0] = 1;
    while let Some((b, i)) = stack.last_mut() {
        let b = *b;
        if let Some(&n) = next[b].get(*i) {
            *i += 1;
            match state[n] {
                0 => {
                    state[n] = 1;
                    stack.push((n, 0));
                }
                1 => loops = true,
                _ => {}
            }
        } else {
            state[b] = 2;
            order.push(b);
            stack.pop();
        }
    }
    (order, loops)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(ends: Vec<End>) -> Flow {
        Flow::new(&ends.into_iter().map(|end| CodeBlock { code: vec![], end }).collect::<Vec<_>>())
    }

    #[test]
    fn sides_meet_where_every_path_goes() {
        // 0 -> 1 | 2; 1 -> 3 | 2; 2 -> 3; 3 returns.
        let f = flow(vec![End::Branch(0, 1, 2), End::Branch(0, 3, 2), End::Jump(3), End::Return(None)]);
        assert_eq!((f.meets, f.loops), (vec![3, 3, 3, 4, 4], false));
        assert!(flow(vec![End::Jump(1), End::Branch(0, 1, 2), End::Return(None)]).loops);
    }
}
