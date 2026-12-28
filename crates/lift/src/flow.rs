//! Liveness and similar dataflow problems.
//!
//! Transfer functions have the form `gen | later & keep`, which is closed under composition and join
//! and distributes over joins, so the least fixed point is the exact path solution. The tests check all
//! cases for one bit.

use std::ops::{BitAnd, BitOr};

pub trait Set: Copy + Default + PartialEq + BitOr<Output = Self> + BitAnd<Output = Self> {}
impl<T: Copy + Default + PartialEq + BitOr<Output = T> + BitAnd<Output = T>> Set for T {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flow {
    pub gen: u64,
    /// Not written here: live if live later.
    pub keep: u64,
}

impl Flow {
    pub const NOTHING: Flow = Flow { gen: 0, keep: !0 };
    pub fn new(reads: u64, writes: u64) -> Flow {
        Flow { gen: reads, keep: !writes }
    }
    pub fn then(self, next: Flow) -> Flow {
        Flow { gen: self.gen | next.gen & self.keep, keep: self.keep & next.keep }
    }
    pub fn before(self, later: u64) -> u64 {
        self.gen | later & self.keep
    }
}

pub trait Next {
    fn each(&self) -> impl Iterator<Item = usize>;
}
impl Next for Vec<usize> {
    fn each(&self) -> impl Iterator<Item = usize> {
        self.iter().copied()
    }
}

/// The least solution of `in[x] = f(x, in[s1] | in[s2] | …)` over the successors of `x`. `order`: the
/// nodes to consider, best with predecessors first. `f` must be monotone.
pub fn backward<T: Set, S: Next>(order: &[usize], succ: &[S], mut f: impl FnMut(usize, T, &[T]) -> T) -> Vec<T> {
    let mut v = vec![T::default(); succ.len()];
    loop {
        let mut changed = false;
        for &x in order.iter().rev() {
            let out = succ[x].each().fold(T::default(), |a, s| a | v[s]);
            let new = f(x, out, &v);
            changed |= new != v[x];
            v[x] = new;
        }
        if !changed {
            return v;
        }
    }
}

/// The forward direction: what reaches each node, of which only `wanted` counts.
pub fn forward<T: Set, S: Next>(order: &[usize], succ: &[S], wanted: &[T], mut f: impl FnMut(usize, T) -> T) -> Vec<T> {
    let mut v = vec![T::default(); succ.len()];
    loop {
        let mut changed = false;
        for &x in order {
            let out = f(x, v[x]);
            for s in succ[x].each() {
                let new = v[s] | out & wanted[s];
                changed |= new != v[s];
                v[s] = new;
            }
        }
        if !changed {
            return v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Flow> {
        (0..4).map(|k| Flow { gen: k & 1, keep: !0 << 1 | k >> 1 }).collect()
    }

    #[test]
    fn laws() {
        for a in all() {
            assert_eq!(a.then(Flow::NOTHING), a);
            assert_eq!(Flow::NOTHING.then(a), a);
            for x in 0..2 {
                for y in 0..2 {
                    // Joins may be done before or after.
                    assert_eq!(a.before(x | y), a.before(x) | a.before(y));
                }
                for b in all() {
                    assert_eq!(a.then(b).before(x), a.before(b.before(x)));
                }
            }
            for b in all() {
                for c in all() {
                    assert_eq!(a.then(b).then(c), a.then(b.then(c)));
                }
            }
        }
    }

    /// Exhaustive over graphs of three nodes: live exactly if a path leads to a read without a write in
    /// between.
    #[test]
    fn paths() {
        for edges in 0..1 << 9 {
            let succ: Vec<Vec<usize>> = (0..3).map(|x| (0..3).filter(|y| edges >> (x * 3 + y) & 1 != 0).collect()).collect();
            for what in 0..64 {
                let node = |x: usize| all()[what >> (2 * x) & 3];
                for order in [[0, 1, 2], [2, 1, 0], [1, 0, 2]] {
                    let got = backward(&order, &succ, |x, out, _| node(x).before(out) & 1);
                    let back = forward(&order, &pred(&succ), &[1; 3], |x, v| node(x).before(v) & 1);
                    for x in 0..3 {
                        assert_eq!(got[x] != 0, reads(x, &succ, &node, 0));
                        // Reversed edges give the successors.
                        assert_eq!(back[x], succ[x].iter().fold(0, |a, &s| a | got[s]));
                    }
                }
            }
        }
    }
    fn reads(x: usize, succ: &[Vec<usize>], node: &dyn Fn(usize) -> Flow, seen: u32) -> bool {
        let f = node(x);
        f.gen != 0 || f.keep & 1 != 0 && succ[x].iter().any(|&s| seen >> s & 1 == 0 && reads(s, succ, node, seen | 1 << x))
    }
    fn pred(succ: &[Vec<usize>]) -> Vec<Vec<usize>> {
        (0..succ.len()).map(|x| (0..succ.len()).filter(|&y| succ[y].contains(&x)).collect()).collect()
    }
}
