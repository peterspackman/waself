//! Structured control flow for arbitrary graphs.
//!
//! Loops with several entries get a dispatch node; then blocks are nested along the dominator tree, as
//! in Ramsey's "Beyond Relooper".

use crate::map::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub to: usize,
    /// Value for the label variable, if `to` is a dispatch node.
    pub label: Option<u32>,
    pub back: bool,
}

impl Edge {
    pub fn new(to: usize) -> Edge {
        Edge { to, label: None, back: false }
    }
}

#[derive(Default)]
pub struct Graph {
    pub succ: Vec<Vec<Edge>>,
    /// Nodes that end in a jump table; their edges cannot carry labels.
    pub multi: Vec<bool>,
    /// Program order, to tell back edges from forward ones.
    pub rank: Vec<u32>,
    next: u32,
    /// Label values that lead to a node through dispatch nodes.
    pub id: Vec<u32>,
    /// For nodes that set the label variable to the target's `id`: the ids of their edges, which can go
    /// to a dispatch node unchanged.
    pub ids: Vec<Vec<u32>>,
    /// A jump table shared by a whole loop, as in an interpreter. It doubles as the loop's dispatch
    /// node.
    pub hub: Vec<bool>,
    /// For such: the label of the first case, and the dispatch node.
    pub first: HashMap<usize, (u32, usize)>,
    /// More labels of dispatch nodes, with the number of the edge.
    pub alias: HashMap<usize, Vec<(u32, usize)>>,
    pub header: Vec<bool>,
    /// Added dispatch nodes choose among their successors by the label variable.
    pub dispatch: Vec<bool>,
    pub rpo: Vec<usize>,
    pub merge: Vec<bool>,
    pub merges: Vec<Vec<usize>>,
}

impl Graph {
    pub fn add(&mut self, succ: Vec<usize>, multi: bool) -> usize {
        self.succ.push(succ.into_iter().map(Edge::new).collect());
        self.multi.push(multi);
        self.id.push(u32::MAX);
        self.ids.push(vec![]);
        self.rank.push(0);
        self.header.push(false);
        self.hub.push(false);
        self.dispatch.push(false);
        self.succ.len() - 1
    }

    /// Strongly connected components of the nodes in `set`, without back edges.
    fn components(&self, set: &[usize], id: &mut [u32], stamp: u32, idx_arr: &mut [u32], low_arr: &mut [u32], on_stack: &mut [bool]) -> Vec<Vec<usize>> {
        for &n in set {
            id[n] = stamp;
            idx_arr[n] = u32::MAX;
            on_stack[n] = false;
        }
        let (mut out, mut stack, mut count) = (vec![], vec![], 0u32);
        let mut work: Vec<(usize, usize)> = vec![];
        for &root in set {
            if idx_arr[root] != u32::MAX {
                continue;
            }
            work.push((root, 0));
            while let Some(&mut (n, ref mut i)) = work.last_mut() {
                if *i == 0 {
                    idx_arr[n] = count;
                    low_arr[n] = count;
                    on_stack[n] = true;
                    count += 1;
                    stack.push(n);
                }
                if let Some(e) = self.succ[n].get(*i) {
                    *i += 1;
                    if e.back || id[e.to] != stamp {
                        continue;
                    }
                    if idx_arr[e.to] == u32::MAX {
                        work.push((e.to, 0));
                    } else if on_stack[e.to] {
                        low_arr[n] = low_arr[n].min(idx_arr[e.to]);
                    }
                    continue;
                }
                work.pop();
                let (idx, low) = (idx_arr[n], low_arr[n]);
                if let Some(&(p, _)) = work.last() {
                    low_arr[p] = low_arr[p].min(low);
                }
                if idx == low {
                    let mut c = vec![];
                    loop {
                        let m = stack.pop().unwrap();
                        on_stack[m] = false;
                        c.push(m);
                        if m == n {
                            break;
                        }
                    }
                    if c.len() > 1 || self.succ[n].iter().any(|e| e.to == n && !e.back) {
                        out.push(c);
                    }
                }
            }
        }
        out
    }

    /// Numbers the loops that nodes are in, from 1; 0 for none.
    pub fn cycles(&self) -> Vec<u32> {
        let n = self.succ.len();
        let all: Vec<usize> = (0..n).collect();
        let mut out = vec![0; n];
        for (i, c) in self.components(&all, &mut vec![0; n], 1, &mut vec![u32::MAX; n], &mut vec![0; n], &mut vec![false; n]).into_iter().enumerate() {
            c.into_iter().for_each(|n| out[n] = i as u32 + 1);
        }
        out
    }

    /// Makes the graph reducible: one entry per loop.
    pub fn reduce(&mut self) {
        self.next = self.id.iter().copied().filter(|&x| x != u32::MAX).max().map_or(0, |m| m + 1);
        let mut pred: Vec<Vec<usize>> = vec![vec![]; self.succ.len()];
        for (n, s) in self.succ.iter().enumerate() {
            for e in s {
                pred[e.to].push(n);
            }
        }
        for p in &mut pred {
            p.sort_unstable();
            p.dedup();
        }
        let n0 = self.succ.len();
        let mut id = vec![0u32; n0];
        let mut idx_arr = vec![u32::MAX; n0];
        let mut low_arr = vec![0u32; n0];
        let mut on_stack = vec![false; n0];
        let mut stamp = 0;
        let mut inside = vec![0u32; n0];
        let mut mark = 0;
        let mut sets: Vec<Vec<usize>> = vec![(0..n0).collect()];
        while let Some(set) = sets.pop() {
            stamp += 1;
            for c in self.components(&set, &mut id, stamp, &mut idx_arr, &mut low_arr, &mut on_stack) {
                mark += 1;
                for &n in &c {
                    inside[n] = mark;
                }
                let mut entries: Vec<usize> = c
                    .iter()
                    .copied()
                    .filter(|&t| t == 0 || pred[t].iter().any(|&p| inside[p] != mark && self.succ[p].iter().any(|e| e.to == t)))
                    .collect();
                entries.sort_unstable();
                if entries.len() == 1 {
                    let h = entries[0];
                    self.header[h] = true;
                    for &p in &pred[h] {
                        if inside[p] == mark {
                            for e in self.succ[p].iter_mut().filter(|e| e.to == h) {
                                e.back = true;
                            }
                        }
                    }
                } else {
                    // The natural header: target of a back edge.
                    let h = entries
                        .iter()
                        .copied()
                        .filter(|&t| pred[t].iter().any(|&p| inside[p] == mark && self.rank[p] >= self.rank[t]))
                        .min_by_key(|&t| self.rank[t])
                        .unwrap_or(entries[0]);
                    // Small components are peeled loop by loop, which keeps inner loops intact. In
                    // large ones, like an interpreter's main loop, that would nest too deeply: all back
                    // edges but those of compact loops share one dispatch node.
                    let mut cut = vec![];
                    if entries.len() >= 16 {
                        let mut seen = vec![0; self.succ.len()];
                        for (k, &t) in c.iter().enumerate() {
                            let back = pred[t].iter().any(|&p| inside[p] == mark && self.rank[p] >= self.rank[t]);
                            if back && !self.compact(&c, t, &pred, &inside, mark, &mut seen, k as u32 + 1) {
                                cut.push(t);
                            }
                        }
                        cut.sort_unstable();
                        let more: Vec<usize> = cut.iter().copied().filter(|t| entries.binary_search(t).is_err()).collect();
                        entries.extend(more);
                    }
                    entries.retain(|&t| t != h);
                    entries.insert(0, h);
                    let hubs: Vec<usize> = c.iter().copied().filter(|p| self.hub[*p] && !self.first.contains_key(p)).collect();
                    let hub_set: HashSet<usize> = hubs.iter().copied().collect();
                    let mut cases: HashSet<usize> = hubs.iter().flat_map(|&p| self.succ[p].iter().map(|e| e.to)).collect();
                    entries.iter().for_each(|t| {
                        cases.remove(t);
                    });
                    let mut more: Vec<usize> = cases.iter().copied().collect();
                    more.sort_unstable();
                    entries.extend(more);
                    for &t in &entries {
                        if self.id[t] == u32::MAX {
                            self.id[t] = self.next;
                            self.next += 1;
                        }
                    }
                    let d = self.add(entries.clone(), true);
                    self.dispatch[d] = true;
                    self.ids[d] = entries.iter().map(|&t| self.id[t]).collect();
                    let place: HashMap<usize, usize> = entries.iter().enumerate().map(|(i, &t)| (t, i)).collect();
                    for &p in &hubs {
                        // Some may lead back to the start of an outer loop.
                        for i in 0..self.succ[p].len() {
                            if self.succ[p][i].back {
                                let to = self.succ[p][i].to;
                                self.succ[d][place[&to]].back = true;
                            }
                        }
                        self.first.insert(p, (self.next, d));
                        let labels: Vec<(u32, usize)> = self.succ[p].iter().enumerate().map(|(i, e)| (self.next + i as u32, place[&e.to])).collect();
                        self.next += labels.len() as u32;
                        self.alias.entry(d).or_default().extend(labels);
                    }
                    let mut stubs: HashMap<(usize, usize), usize> = Default::default();
                    self.header[d] = true;
                    id.push(0);
                    inside.push(0);
                    idx_arr.push(u32::MAX);
                    low_arr.push(0);
                    on_stack.push(false);
                    pred.push(vec![]);
                    let mut pred_d_seen: HashSet<usize> = HashSet::default();
                    for &t in &entries {
                        for p in std::mem::take(&mut pred[t]) {
                            let within = inside[p] == mark;
                            let hub = hub_set.contains(&p);
                            if !hub && (cases.contains(&t) || within && t != h && (self.rank[p] < self.rank[t] || cut.binary_search(&t).is_err())) {
                                pred[t].push(p);
                                continue;
                            }
                            let has_ids = !self.ids[p].is_empty();
                            for i in 0..self.succ[p].len() {
                                if self.succ[p][i].to != t {
                                    continue;
                                }
                                let e = Edge { to: d, label: Some(self.id[t]), back: within };
                                if hub || has_ids {
                                    // Another dispatch node hands on all labels it has for this.
                                    let handed: Vec<(u32, usize)> = self.alias.get(&p).map_or(vec![], |a| a.iter().filter(|x| x.1 == i).map(|x| (x.0, place[&t])).collect());
                                    if !handed.is_empty() {
                                        self.alias.entry(d).or_default().extend(handed);
                                    }
                                    self.succ[p][i] = Edge { label: None, ..e };
                                    if pred_d_seen.insert(p) {
                                        pred[d].push(p);
                                    }
                                } else if self.multi[p] {
                                    if let Some(&tr) = stubs.get(&(p, t)) {
                                        self.succ[p][i] = Edge::new(tr);
                                        continue;
                                    }
                                    let tr = self.add(vec![], false);
                                    self.rank[tr] = self.rank[p];
                                    stubs.insert((p, t), tr);
                                    self.succ[tr].push(e);
                                    self.succ[p][i] = Edge::new(tr);
                                    id.push(0);
                                    inside.push(if within { mark } else { 0 });
                                    idx_arr.push(u32::MAX);
                                    low_arr.push(0);
                                    on_stack.push(false);
                                    pred.push(vec![p]);
                                    if pred_d_seen.insert(tr) {
                                        pred[d].push(tr);
                                    }
                                } else {
                                    self.succ[p][i] = e;
                                    if pred_d_seen.insert(p) {
                                        pred[d].push(p);
                                    }
                                }
                            }
                        }
                        pred[t].push(d);
                    }
                }
                if c.len() > 1 {
                    sets.push(c);
                }
            }
        }
    }

    /// Whether the loop with header `t` is a small part of the component: such loops keep their back
    /// edges.
    fn compact(&self, c: &[usize], t: usize, pred: &[Vec<usize>], inside: &[u32], mark: u32, seen: &mut [u32], stamp: u32) -> bool {
        let mut work: Vec<usize> = pred[t].iter().copied().filter(|&p| inside[p] == mark && self.rank[p] >= self.rank[t]).collect();
        seen[t] = stamp;
        let mut size = 1;
        while let Some(x) = work.pop() {
            if std::mem::replace(&mut seen[x], stamp) != stamp {
                size += 1;
                if size > c.len() / 2 {
                    return false;
                }
                work.extend(pred[x].iter().filter(|&&p| inside[p] == mark));
            }
        }
        true
    }

    /// Reverse postorder and the dominator tree. Node 0 is the entry.
    pub fn nest(&mut self) {
        let n = self.succ.len();
        let mut seen = vec![false; n];
        let mut post = Vec::with_capacity(n);
        let mut work = vec![(0usize, 0usize)];
        seen[0] = true;
        while let Some(&mut (x, ref mut i)) = work.last_mut() {
            // Successors in reverse: the first one ends up closest behind its predecessor.
            let s = &self.succ[x];
            if *i < s.len() {
                let e = s[s.len() - 1 - *i];
                *i += 1;
                if !e.back && !seen[e.to] {
                    seen[e.to] = true;
                    work.push((e.to, 0));
                }
            } else {
                post.push(x);
                work.pop();
            }
        }
        post.reverse();
        let mut order = vec![usize::MAX; n];
        for (i, &x) in post.iter().enumerate() {
            order[x] = i;
        }
        let mut idom = vec![usize::MAX; n];
        let mut count = vec![0u32; n];
        idom[0] = 0;
        for &x in &post {
            for e in &self.succ[x] {
                if e.back {
                    continue;
                }
                assert!(order[e.to] > order[x], "irreducible");
                count[e.to] += if self.multi[x] { 2 } else { 1 };
                idom[e.to] = if idom[e.to] == usize::MAX {
                    x
                } else {
                    let (mut a, mut b) = (idom[e.to], x);
                    while a != b {
                        while order[a] > order[b] {
                            a = idom[a];
                        }
                        while order[b] > order[a] {
                            b = idom[b];
                        }
                    }
                    a
                };
            }
        }
        self.merge = count.iter().map(|&c| c > 1).collect();
        self.merges = vec![vec![]; n];
        for &x in &post[1..] {
            if self.merge[x] {
                self.merges[idom[x]].push(x);
            }
        }
        self.rpo = post;
    }
}
