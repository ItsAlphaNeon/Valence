//! Play queue (port of `src/renderer/audio/queue.ts`): a context (album/playlist/search...) in
//! play order, a user Up Next list that always wins, an optional continuation (autoplay picks)
//! that becomes the context when the context runs out, and a history stack. Pure; the player
//! drives it.

use std::collections::HashMap;

use crate::policy::NextFrom;
use crate::types::{ContextSnapshot, ContinuationSnapshot, Item, QueueSnapshot, QueueSource, RepeatMode};

/// Uniform random numbers in [0, 1).
pub type Rng = Box<dyn FnMut() -> f64 + Send>;

/// A small seedable generator (SplitMix64) so the queue needs no RNG crate.
pub fn seeded_rng(seed: u64) -> Rng {
    let mut s = seed;
    Box::new(move || {
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    })
}

/// Seeded from the clock: a fresh shuffle every run.
pub fn default_rng() -> Rng {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
    seeded_rng(t ^ (std::process::id() as u64) << 32)
}

#[derive(Clone)]
struct Entry {
    item: Item,
    /// Index into the context items, or None for Up Next items.
    idx: Option<usize>,
}

struct Peek {
    e: Entry,
    from: NextFrom,
    /// Taken from the continuation (adopted as the new context on advance).
    cont: bool,
}

pub const PREV_RESTART_MS: u64 = 3000;
const HISTORY_MAX: usize = 500;

pub fn fisher_yates<T>(a: &mut [T], rng: &mut Rng) {
    for i in (1..a.len()).rev() {
        let j = (rng() * (i as f64 + 1.0)).floor() as usize;
        a.swap(i, j.min(i));
    }
}

/// Shuffle key: the artist, case-insensitive.
pub fn artist_key(it: &Item) -> String {
    it.track.artist.trim().to_lowercase()
}

/// Random order that spreads each artist's tracks across the list (spread + local repair).
pub fn spread_by_artist(idx: &[usize], key: &dyn Fn(usize) -> String, rng: &mut Rng) -> Vec<usize> {
    // Groups in first-seen order (the TS Map kept insertion order).
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for &i in idx {
        let k = key(i);
        match at.get(&k) {
            Some(&g) => groups[g].push(i),
            None => {
                at.insert(k, groups.len());
                groups.push(vec![i]);
            }
        }
    }
    let mut placed: Vec<(usize, f64)> = Vec::with_capacity(idx.len());
    for g in &mut groups {
        fisher_yates(g, rng);
        let n = g.len() as f64;
        let off = rng() / n;
        for (k, &i) in g.iter().enumerate() {
            placed.push((i, off + k as f64 / n + ((rng() - 0.5) * 0.2) / n));
        }
    }
    // Stable, like Array.prototype.sort.
    placed.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    placed.into_iter().map(|x| x.0).collect()
}

/// Swaps away adjacent same-key pairs where a swap creates no new pair. Position 0 is fixed.
pub fn repair_adjacent(mut order: Vec<usize>, key: &dyn Fn(usize) -> String) -> Vec<usize> {
    let n = order.len();
    let keys: Vec<String> = order.iter().map(|&i| key(i)).collect();
    let mut keys = keys;
    // `k(p)` of the TS, over the current order.
    let fits = |keys: &[String], val: &str, p: usize, skip: usize| -> bool {
        let left_ok = p == 0 || p - 1 == skip || keys[p - 1] != val;
        let right_ok = p + 1 >= n || p + 1 == skip || keys[p + 1] != val;
        left_ok && right_ok
    };
    for i in 1..n {
        if keys[i] != keys[i - 1] {
            continue;
        }
        let ki = keys[i].clone();
        'search: for d in 1..n {
            for j in [i as isize + d as isize, i as isize - d as isize] {
                if j < 1 || j as usize >= n || j as usize == i {
                    continue;
                }
                let j = j as usize;
                if keys[j] == ki {
                    continue;
                }
                let kj = keys[j].clone();
                if fits(&keys, &kj, i, j) && fits(&keys, &ki, j, i) {
                    order.swap(i, j);
                    keys.swap(i, j);
                    break 'search;
                }
            }
        }
    }
    order
}

/// Adjacent same-artist pairs in a play order (tests and diagnostics).
pub fn adjacent_same_artist(items: &[Item], order: &[usize]) -> usize {
    order.windows(2).filter(|w| artist_key(&items[w[1]]) == artist_key(&items[w[0]])).count()
}

/// Shuffled play order with `first` (if any) at position 0.
pub fn shuffle_order(items: &[Item], first: Option<usize>, rng: &mut Rng) -> Vec<usize> {
    let key = |i: usize| artist_key(&items[i]);
    let rest: Vec<usize> = (0..items.len()).filter(|&i| Some(i) != first).collect();
    let mut order = spread_by_artist(&rest, &key, rng);
    if let Some(f) = first.filter(|&f| f < items.len()) {
        order.insert(0, f);
    }
    repair_adjacent(order, &key)
}

struct Continuation {
    items: Vec<Item>,
    source: Option<QueueSource>,
}

/// What `prev` did: went back to `item`, or restarts the current one.
#[derive(Debug, Clone, PartialEq)]
pub struct PrevResult {
    pub item: Option<Item>,
    pub restart: bool,
}

pub struct PlayQueue {
    items: Vec<Item>,
    order: Vec<usize>,
    /// Play-order position of the last context item that became current; -1 before any.
    ptr: isize,
    cur: Option<Entry>,
    up: Vec<Item>,
    hist: Vec<Entry>,
    cont: Option<Continuation>,
    shuffle: bool,
    repeat: RepeatMode,
    pub source: Option<QueueSource>,
    /// Bumped on every structural change (cheap change detection for snapshots).
    pub version: u64,
    /// Bumped when the context item list itself is replaced or edited (resume bookkeeping).
    pub context_version: u64,
    rng: Rng,
}

impl Default for PlayQueue {
    fn default() -> Self {
        Self::new(default_rng())
    }
}

impl PlayQueue {
    pub fn new(rng: Rng) -> Self {
        Self {
            items: Vec::new(),
            order: Vec::new(),
            ptr: -1,
            cur: None,
            up: Vec::new(),
            hist: Vec::new(),
            cont: None,
            shuffle: false,
            repeat: RepeatMode::Off,
            source: None,
            version: 0,
            context_version: 0,
            rng,
        }
    }

    pub fn current(&self) -> Option<&Item> {
        self.cur.as_ref().map(|e| &e.item)
    }
    pub fn current_from_up_next(&self) -> bool {
        self.cur.as_ref().is_some_and(|e| e.idx.is_none())
    }
    pub fn up_next(&self) -> &[Item] {
        &self.up
    }
    pub fn history(&self) -> Vec<Item> {
        self.hist.iter().map(|e| e.item.clone()).collect()
    }
    pub fn last_history(&self) -> Option<&Item> {
        self.hist.last().map(|e| &e.item)
    }
    pub fn context_items(&self) -> &[Item] {
        &self.items
    }
    /// Context items in play order.
    pub fn play_order(&self) -> Vec<Item> {
        self.order.iter().map(|&i| self.items[i].clone()).collect()
    }
    pub fn position(&self) -> isize {
        self.ptr
    }
    pub fn shuffle(&self) -> bool {
        self.shuffle
    }
    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }
    pub fn continuation(&self) -> Option<(&[Item], Option<&QueueSource>)> {
        self.cont.as_ref().map(|c| (c.items.as_slice(), c.source.as_ref()))
    }
    /// Items still to play before the queue runs out (Up Next, rest of the context,
    /// continuation), ignoring repeat.
    pub fn remaining(&self) -> usize {
        let rest = (self.order.len() as isize - self.ptr - 1).max(0) as usize;
        self.up.len() + rest + self.cont.as_ref().map_or(0, |c| c.items.len())
    }

    fn bump(&mut self) {
        self.version += 1;
    }

    pub fn set_context(&mut self, items: Vec<Item>, start_index: usize, source: Option<QueueSource>) -> Option<Item> {
        self.items = items;
        self.source = source;
        self.hist.clear();
        self.cont = None;
        let start = if self.items.is_empty() { None } else { Some(start_index.min(self.items.len() - 1)) };
        if self.shuffle {
            self.order = shuffle_order(&self.items, start, &mut self.rng);
            self.ptr = if start.is_some() { 0 } else { -1 };
        } else {
            self.order = (0..self.items.len()).collect();
            self.ptr = start.map_or(-1, |s| s as isize);
        }
        self.cur = start.map(|s| Entry { item: self.items[s].clone(), idx: Some(s) });
        self.context_version += 1;
        self.bump();
        self.current().cloned()
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.order.clear();
        self.ptr = -1;
        self.cur = None;
        self.up.clear();
        self.hist.clear();
        self.cont = None;
        self.source = None;
        self.context_version += 1;
        self.bump();
    }

    fn peek_entry(&self, auto: bool) -> Option<Peek> {
        if auto
            && self.repeat == RepeatMode::One
            && let Some(c) = &self.cur
        {
            return Some(Peek { e: c.clone(), from: NextFrom::Repeat, cont: false });
        }
        if let Some(u) = self.up.first() {
            return Some(Peek { e: Entry { item: u.clone(), idx: None }, from: NextFrom::UpNext, cont: false });
        }
        let p = (self.ptr + 1) as usize;
        if p < self.order.len() {
            let i = self.order[p];
            return Some(Peek { e: Entry { item: self.items[i].clone(), idx: Some(i) }, from: NextFrom::Context, cont: false });
        }
        if self.repeat == RepeatMode::All && !self.order.is_empty() {
            let i = self.order[0];
            return Some(Peek { e: Entry { item: self.items[i].clone(), idx: Some(i) }, from: NextFrom::Wrap, cont: false });
        }
        if let Some(c) = &self.cont {
            return Some(Peek { e: Entry { item: c.items[0].clone(), idx: None }, from: NextFrom::Continuation, cont: true });
        }
        None
    }

    /// What `next(true)` would return (for prefetch / gapless).
    pub fn peek_next(&self) -> Option<Item> {
        self.peek_entry(true).map(|p| p.e.item)
    }

    /// Where `next(true)` would take the next item from; None at the end of the queue.
    pub fn peek_from(&self) -> Option<NextFrom> {
        self.peek_entry(true).map(|p| p.from)
    }

    /// Items to continue with once the context runs out (replaces any earlier continuation;
    /// None or empty clears).
    pub fn set_continuation(&mut self, items: Option<Vec<Item>>, source: Option<QueueSource>) {
        let items = items.filter(|v| !v.is_empty());
        if items.is_none() && self.cont.is_none() {
            return;
        }
        self.cont = items.map(|items| Continuation { items, source });
        self.bump();
    }

    /// Appends to the end of the context (shuffled among themselves when shuffle is on).
    pub fn append_context(&mut self, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let base = self.items.len();
        let n = items.len();
        self.items.extend(items);
        let idx: Vec<usize> = (base..base + n).collect();
        let added = if self.shuffle {
            let all = &self.items;
            let key = |i: usize| artist_key(&all[i]);
            let spread = spread_by_artist(&idx, &key, &mut self.rng);
            repair_adjacent(spread, &key)
        } else {
            idx
        };
        self.order.extend(added);
        self.context_version += 1;
        self.bump();
    }

    /// The continuation becomes the context; history is kept (as standalone items, since it
    /// indexed the old context).
    fn adopt_continuation(&mut self) {
        let Some(c) = self.cont.take() else { return };
        for e in &mut self.hist {
            e.idx = None;
        }
        self.items = c.items;
        self.source = c.source;
        self.order = if self.shuffle { shuffle_order(&self.items, Some(0), &mut self.rng) } else { (0..self.items.len()).collect() };
        self.ptr = 0;
        self.cur = Some(Entry { item: self.items[0].clone(), idx: Some(0) });
        self.context_version += 1;
    }

    fn push_history(&mut self) {
        if let Some(c) = &self.cur {
            self.hist.push(c.clone());
            if self.hist.len() > HISTORY_MAX {
                let drop = self.hist.len() - HISTORY_MAX;
                self.hist.drain(..drop);
            }
        }
    }

    /// Advances. `auto` = the track ended by itself (repeat-one replays). None at the end of the
    /// queue.
    pub fn next(&mut self, auto: bool) -> Option<Item> {
        let p = self.peek_entry(auto)?;
        if p.from == NextFrom::Repeat {
            return Some(p.e.item);
        }
        self.push_history();
        if p.cont {
            self.adopt_continuation();
        } else {
            match p.e.idx {
                None => {
                    self.up.remove(0);
                }
                Some(i) => self.ptr = self.order.iter().position(|&x| x == i).map_or(-1, |x| x as isize),
            }
            self.cur = Some(p.e);
        }
        self.bump();
        self.current().cloned()
    }

    /// Prev rule: restart when more than `restart_ms` in (or nothing earlier), else go back.
    /// `restart_ms` 0 = always go back.
    pub fn prev(&mut self, position_ms: u64, restart_ms: u64) -> PrevResult {
        let Some(left) = self.cur.clone() else { return PrevResult { item: None, restart: false } };
        if restart_ms > 0 && position_ms > restart_ms {
            return PrevResult { item: Some(left.item), restart: true };
        }
        let mut target = self.hist.pop();
        if target.is_none() {
            match left.idx {
                Some(li) => {
                    let p = self.order.iter().position(|&x| x == li).unwrap_or(0);
                    if p > 0 {
                        let i = self.order[p - 1];
                        target = Some(Entry { item: self.items[i].clone(), idx: Some(i) });
                    } else if self.repeat == RepeatMode::All && self.order.len() > 1 {
                        let i = *self.order.last().unwrap();
                        target = Some(Entry { item: self.items[i].clone(), idx: Some(i) });
                    }
                }
                None if self.ptr >= 0 => {
                    let i = self.order[self.ptr as usize];
                    target = Some(Entry { item: self.items[i].clone(), idx: Some(i) });
                }
                None => {}
            }
        }
        let Some(target) = target else { return PrevResult { item: Some(left.item), restart: true } };
        if left.idx.is_none() {
            self.up.insert(0, left.item.clone());
        }
        match (target.idx, left.idx) {
            (Some(ti), _) => {
                if let Some(p) = self.order.iter().position(|&x| x == ti) {
                    self.ptr = p as isize;
                }
            }
            (None, Some(li)) => {
                self.ptr = self.order.iter().position(|&x| x == li).map_or(-1, |p| p as isize) - 1;
            }
            (None, None) => {}
        }
        let item = target.item.clone();
        self.cur = Some(target);
        self.bump();
        PrevResult { item: Some(item), restart: false }
    }

    /// Jump to a play-order position in the context.
    pub fn jump_to(&mut self, position: usize) -> Option<Item> {
        if position >= self.order.len() {
            return None;
        }
        self.push_history();
        self.ptr = position as isize;
        let idx = self.order[position];
        self.cur = Some(Entry { item: self.items[idx].clone(), idx: Some(idx) });
        self.bump();
        self.current().cloned()
    }

    /// Plays an Up Next item now, dropping the ones before it.
    pub fn play_up_next_at(&mut self, index: usize) -> Option<Item> {
        if index >= self.up.len() {
            return None;
        }
        self.push_history();
        let item = self.up.drain(..=index).next_back().unwrap();
        self.cur = Some(Entry { item: item.clone(), idx: None });
        self.bump();
        Some(item)
    }

    pub fn play_next(&mut self, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let mut items = items;
        if self.cur.is_none() {
            let first = items.remove(0);
            self.cur = Some(Entry { item: first, idx: None });
        }
        self.up.splice(0..0, items);
        self.bump();
    }

    pub fn add_to_queue(&mut self, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let mut items = items;
        if self.cur.is_none() {
            let first = items.remove(0);
            self.cur = Some(Entry { item: first, idx: None });
        }
        self.up.extend(items);
        self.bump();
    }

    pub fn remove_up_next(&mut self, index: usize) {
        if index >= self.up.len() {
            return;
        }
        self.up.remove(index);
        self.bump();
    }

    pub fn move_up_next(&mut self, from: usize, to: usize) {
        if from >= self.up.len() {
            return;
        }
        let it = self.up.remove(from);
        let to = to.min(self.up.len());
        self.up.insert(to, it);
        self.bump();
    }

    /// Rebuilds the context from `keep` (old item indices, in their new item order), remapping
    /// play order, current and history.
    fn remap_context(&mut self, keep: &[usize]) {
        let map: HashMap<usize, usize> = keep.iter().enumerate().map(|(i, &old)| (old, i)).collect();
        let re = |e: &Entry| Entry { item: e.item.clone(), idx: e.idx.and_then(|i| map.get(&i).copied()) };
        self.items = keep.iter().map(|&i| self.items[i].clone()).collect();
        self.order = self.order.iter().filter_map(|i| map.get(i).copied()).collect();
        if let Some(c) = &self.cur {
            self.cur = Some(re(c));
        }
        self.hist = self.hist.iter().map(re).collect();
        self.context_version += 1;
    }

    /// Removes a song still to come from the context; `offset` indexes `upcoming()` (0 = the
    /// next one).
    pub fn remove_upcoming(&mut self, offset: usize) {
        let p = (self.ptr + 1) as usize + offset;
        if p >= self.order.len() {
            return;
        }
        let gone = self.order[p];
        let keep: Vec<usize> = (0..self.items.len()).filter(|&i| i != gone).collect();
        self.remap_context(&keep);
        self.bump();
    }

    /// Moves a song within the rest of the context (offsets index `upcoming()`). Unshuffled, the
    /// context's own order changes too, so turning shuffle on and off again keeps the move.
    pub fn move_upcoming(&mut self, from: usize, to: usize) {
        let base = (self.ptr + 1) as usize;
        let n = self.order.len().saturating_sub(base);
        if from >= n {
            return;
        }
        let it = self.order.remove(base + from);
        self.order.insert(base + to.min(n - 1), it);
        if !self.shuffle {
            let keep = self.order.clone();
            self.remap_context(&keep);
        }
        self.bump();
    }

    pub fn clear_up_next(&mut self) {
        if self.up.is_empty() {
            return;
        }
        self.up.clear();
        self.bump();
    }

    pub fn set_shuffle(&mut self, on: bool) {
        if on == self.shuffle {
            return;
        }
        self.shuffle = on;
        let anchor = match &self.cur {
            Some(Entry { idx: Some(i), .. }) => Some(*i),
            _ if self.ptr >= 0 => Some(self.order[self.ptr as usize]),
            _ => None,
        };
        if on {
            self.order = shuffle_order(&self.items, anchor, &mut self.rng);
            self.ptr = if anchor.is_some() { 0 } else { -1 };
        } else {
            self.order = (0..self.items.len()).collect();
            self.ptr = anchor.map_or(-1, |a| a as isize);
        }
        self.bump();
    }

    pub fn set_repeat(&mut self, mode: RepeatMode) {
        if mode == self.repeat {
            return;
        }
        self.repeat = mode;
        self.bump();
    }

    pub fn upcoming(&self, limit: usize) -> Vec<Item> {
        let start = (self.ptr + 1).max(0) as usize;
        self.order.iter().skip(start).take(limit).map(|&i| self.items[i].clone()).collect()
    }

    pub fn snapshot(&self, limit: usize) -> QueueSnapshot {
        let h0 = self.hist.len().saturating_sub(50);
        QueueSnapshot {
            up_next: self.up.iter().take(limit).cloned().collect(),
            context: ContextSnapshot {
                source: self.source.clone(),
                upcoming: self.upcoming(limit),
                position: self.ptr as i64,
                length: self.order.len(),
            },
            continuation: self
                .cont
                .as_ref()
                .map(|c| ContinuationSnapshot { source: c.source.clone(), upcoming: c.items.iter().take(limit).cloned().collect() }),
            history: self.hist[h0..].iter().map(|e| e.item.clone()).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    // Port of tests/unit/audio-queue.test.ts. Items use numeric ids; `t1..` become 1.., Up Next
    // items 100+, picks 200+.
    use super::*;
    use crate::types::{QueueItem, SourceKind};
    use std::sync::Arc;
    use valence_core::model::TrackRow;

    fn lcg(seed: u32) -> Rng {
        let mut s = seed;
        Box::new(move || {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            s as f64 / 4294967296.0
        })
    }

    fn item(id: i64, artist: &str) -> Item {
        Arc::new(QueueItem::new(
            TrackRow { id, title: id.to_string(), artist: artist.into(), album: "X".into(), duration_ms: 180_000, ..Default::default() },
            format!("/m/{id}.flac"),
        ))
    }

    fn album(n: i64) -> Vec<Item> {
        (1..=n)
            .map(|i| {
                let mut q = QueueItem::new(
                    TrackRow {
                        id: i,
                        title: i.to_string(),
                        artist: "A".into(),
                        album: "X".into(),
                        track_no: Some(i as u32),
                        album_id: Some(1),
                        duration_ms: 180_000,
                        ..Default::default()
                    },
                    format!("/m/{i}.flac"),
                );
                q.track.album_id = Some(1);
                Arc::new(q)
            })
            .collect()
    }

    fn ids(xs: &[Item]) -> Vec<i64> {
        xs.iter().map(|x| x.id()).collect()
    }

    fn mixed() -> Vec<Item> {
        (0..20).map(|i| item(1000 + i, &format!("artist{}", i % 4))).collect()
    }

    fn cur(q: &PlayQueue) -> i64 {
        q.current().unwrap().id()
    }

    #[test]
    fn shuffle_is_a_permutation_with_current_first() {
        let m = mixed();
        for seed in 1..100u32 {
            let first = seed as usize % m.len();
            let order = shuffle_order(&m, Some(first), &mut lcg(seed));
            assert_eq!(order[0], first);
            let mut s = order.clone();
            s.sort();
            assert_eq!(s, (0..m.len()).collect::<Vec<_>>());
        }
    }

    #[test]
    fn shuffle_spreads_artists() {
        let m = mixed();
        for seed in 1..200u32 {
            let order = shuffle_order(&m, Some(seed as usize % 20), &mut lcg(seed));
            assert_eq!(adjacent_same_artist(&m, &order), 0, "seed {seed}");
        }
    }

    #[test]
    fn shuffle_keeps_dominated_list_near_minimum_repeats() {
        let dom: Vec<Item> = (0..12).map(|i| item(i, "A")).chain((0..4).map(|i| item(100 + i, "B"))).collect();
        for seed in 1..100u32 {
            let order = shuffle_order(&dom, None, &mut lcg(seed));
            assert!(adjacent_same_artist(&dom, &order) <= 12 - 4 - 1 + 1);
        }
    }

    #[test]
    fn shuffle_differs_by_seed() {
        let m = mixed();
        assert_ne!(shuffle_order(&m, Some(0), &mut lcg(1)), shuffle_order(&m, Some(0), &mut lcg(2)));
    }

    #[test]
    fn toggling_shuffle_keeps_current_and_restores_album_order() {
        let mut q = PlayQueue::new(lcg(9));
        q.set_context(album(10), 3, None);
        q.set_shuffle(true);
        assert_eq!(cur(&q), 4);
        assert_eq!(q.position(), 0);
        let order = ids(&q.play_order());
        assert_eq!(order[0], 4);
        assert_eq!(order.iter().collect::<std::collections::HashSet<_>>().len(), 10);
        q.next(false);
        let now = cur(&q);
        q.set_shuffle(false);
        assert_eq!(cur(&q), now);
        assert_eq!(q.peek_next().map(|i| i.id()), if now < 10 { Some(now + 1) } else { None });
    }

    #[test]
    fn shuffled_playback_visits_every_track_once() {
        let m = mixed();
        let mut q = PlayQueue::new(lcg(4));
        q.set_shuffle(true);
        q.set_context(m, 5, None);
        let mut seen = vec![cur(&q)];
        while let Some(n) = q.next(true) {
            seen.push(n.id());
        }
        assert_eq!(seen[0], 1005);
        assert_eq!(seen.iter().collect::<std::collections::HashSet<_>>().len(), 20);
        assert_eq!(seen.len(), 20);
    }

    #[test]
    fn repeat_off_all_one() {
        let mut q = PlayQueue::default();
        q.set_context(album(3), 2, None);
        assert!(q.peek_next().is_none());
        assert!(q.next(true).is_none());
        assert_eq!(cur(&q), 3);
        q.set_repeat(RepeatMode::All);
        assert_eq!(q.peek_next().unwrap().id(), 1);
        assert_eq!(q.next(true).unwrap().id(), 1);
        q.set_repeat(RepeatMode::One);
        assert_eq!(q.peek_next().unwrap().id(), 1);
        assert_eq!(q.next(true).unwrap().id(), 1);
        assert_eq!(q.next(false).unwrap().id(), 2);
    }

    #[test]
    fn prev_restarts_after_3s_else_goes_back() {
        let mut q = PlayQueue::default();
        q.set_context(album(5), 2, None);
        let r = q.prev(3500, PREV_RESTART_MS);
        assert!(r.restart);
        assert_eq!(r.item.unwrap().id(), 3);
        assert_eq!(q.prev(1000, PREV_RESTART_MS).item.unwrap().id(), 2);
        assert_eq!(q.prev(0, PREV_RESTART_MS).item.unwrap().id(), 1);
        assert!(q.prev(0, PREV_RESTART_MS).restart);
        assert_eq!(cur(&q), 1);
    }

    #[test]
    fn prev_follows_history() {
        let mut q = PlayQueue::default();
        q.set_context(album(5), 0, None);
        q.next(false);
        q.next(false);
        assert_eq!(cur(&q), 3);
        q.prev(0, PREV_RESTART_MS);
        assert_eq!(cur(&q), 2);
        assert_eq!(q.next(false).unwrap().id(), 3);
    }

    #[test]
    fn prev_wraps_with_repeat_all() {
        let mut q = PlayQueue::default();
        q.set_repeat(RepeatMode::All);
        q.set_context(album(4), 0, None);
        assert_eq!(q.prev(0, PREV_RESTART_MS).item.unwrap().id(), 4);
    }

    #[test]
    fn up_next_wins_then_context_resumes() {
        let mut q = PlayQueue::default();
        q.set_context(album(4), 0, None);
        q.add_to_queue(vec![item(101, "A"), item(102, "A")]);
        q.play_next(vec![item(111, "A")]);
        assert_eq!(ids(q.up_next()), vec![111, 101, 102]);
        assert_eq!(q.peek_next().unwrap().id(), 111);
        assert_eq!(q.next(false).unwrap().id(), 111);
        assert!(q.current_from_up_next());
        assert_eq!(q.next(false).unwrap().id(), 101);
        assert_eq!(q.next(false).unwrap().id(), 102);
        assert_eq!(q.next(false).unwrap().id(), 2);
        assert!(q.up_next().is_empty());
    }

    #[test]
    fn up_next_beats_repeat_one_on_manual_next_only() {
        let mut q = PlayQueue::default();
        q.set_repeat(RepeatMode::One);
        q.set_context(album(3), 0, None);
        q.add_to_queue(vec![item(101, "A")]);
        assert_eq!(q.peek_next().unwrap().id(), 1);
        assert_eq!(q.next(false).unwrap().id(), 101);
    }

    #[test]
    fn back_from_up_next_puts_it_back() {
        let mut q = PlayQueue::default();
        q.set_context(album(3), 0, None);
        q.add_to_queue(vec![item(101, "A")]);
        q.next(false);
        assert_eq!(cur(&q), 101);
        q.prev(0, PREV_RESTART_MS);
        assert_eq!(cur(&q), 1);
        assert_eq!(ids(q.up_next()), vec![101]);
        assert_eq!(q.next(false).unwrap().id(), 101);
        assert_eq!(q.next(false).unwrap().id(), 2);
    }

    #[test]
    fn back_to_up_next_then_forward_returns() {
        let mut q = PlayQueue::default();
        q.set_context(album(4), 0, None);
        q.add_to_queue(vec![item(101, "A")]);
        q.next(false);
        q.next(false);
        assert_eq!(cur(&q), 2);
        q.prev(0, PREV_RESTART_MS);
        assert_eq!(cur(&q), 101);
        assert_eq!(q.next(false).unwrap().id(), 2);
    }

    #[test]
    fn up_next_edits() {
        let mut q = PlayQueue::default();
        q.set_context(album(2), 0, None);
        q.add_to_queue(vec![item(201, "A"), item(202, "A"), item(203, "A"), item(204, "A")]);
        q.move_up_next(3, 0);
        assert_eq!(ids(q.up_next()), vec![204, 201, 202, 203]);
        q.remove_up_next(1);
        assert_eq!(ids(q.up_next()), vec![204, 202, 203]);
        assert_eq!(q.play_up_next_at(1).unwrap().id(), 202);
        assert_eq!(ids(q.up_next()), vec![203]);
        q.clear_up_next();
        assert_eq!(q.peek_next().unwrap().id(), 2);
    }

    #[test]
    fn snapshot_lists_upcoming_in_play_order() {
        let mut q = PlayQueue::default();
        let src = QueueSource::new(SourceKind::Album).with_id("x");
        q.set_context(album(5), 1, Some(src.clone()));
        q.add_to_queue(vec![item(101, "A")]);
        let s = q.snapshot(200);
        assert_eq!(ids(&s.up_next), vec![101]);
        assert_eq!(ids(&s.context.upcoming), vec![3, 4, 5]);
        assert_eq!(s.context.position, 1);
        assert_eq!(s.context.length, 5);
        assert_eq!(s.context.source, Some(src));
    }

    #[test]
    fn remove_and_move_upcoming_keep_history() {
        let mut q = PlayQueue::default();
        q.set_context(album(6), 0, None);
        q.next(false);
        q.remove_upcoming(1); // t4
        assert_eq!(ids(&q.upcoming(200)), vec![3, 5, 6]);
        q.move_upcoming(2, 0); // t6 to the front
        assert_eq!(ids(&q.upcoming(200)), vec![6, 3, 5]);
        assert_eq!(cur(&q), 2);
        assert_eq!(q.next(false).unwrap().id(), 6);
        assert_eq!(q.prev(0, PREV_RESTART_MS).item.unwrap().id(), 2);
        assert_eq!(q.prev(0, PREV_RESTART_MS).item.unwrap().id(), 1);
        assert_eq!(ids(&q.upcoming(200)), vec![2, 6, 3, 5]);
    }

    #[test]
    fn unshuffled_moves_survive_shuffle_toggle() {
        let mut q = PlayQueue::new(lcg(3));
        q.set_context(album(5), 0, None);
        q.move_upcoming(3, 0); // t5 next
        q.remove_upcoming(1); // t2
        q.set_shuffle(true);
        let mut o = ids(&q.play_order());
        o.sort();
        assert_eq!(o, vec![1, 3, 4, 5]);
        q.set_shuffle(false);
        assert_eq!(ids(&q.play_order()), vec![1, 5, 3, 4]);
    }

    #[test]
    fn edits_shuffled_order_and_ignores_out_of_range() {
        let mut q = PlayQueue::new(lcg(7));
        q.set_shuffle(true);
        q.set_context(album(8), 0, None);
        let before = ids(&q.upcoming(200));
        q.move_upcoming(0, 6);
        let mut want: Vec<i64> = before[1..].to_vec();
        want.push(before[0]);
        assert_eq!(ids(&q.upcoming(200)), want);
        q.remove_upcoming(0);
        let mut want2: Vec<i64> = before[2..].to_vec();
        want2.push(before[0]);
        assert_eq!(ids(&q.upcoming(200)), want2);
        q.remove_upcoming(99);
        assert_eq!(q.upcoming(200).len(), 6);
        assert_eq!(cur(&q), 1);
    }

    fn picks(n: i64) -> Vec<Item> {
        (1..=n).map(|i| item(200 + i, &format!("artist{}", (i - 1) % 3))).collect()
    }

    #[test]
    fn continuation_counts_and_peeks() {
        let mut q = PlayQueue::default();
        q.set_context(album(3), 1, None);
        q.add_to_queue(vec![item(101, "A")]);
        assert_eq!(q.remaining(), 2);
        q.set_continuation(Some(picks(4)), Some(QueueSource::autoplay()));
        assert_eq!(q.remaining(), 6);
        assert_eq!(q.peek_from(), Some(NextFrom::UpNext));
        q.next(false);
        assert_eq!(q.peek_from(), Some(NextFrom::Context));
        q.next(false);
        assert_eq!(cur(&q), 3);
        assert_eq!(q.peek_from(), Some(NextFrom::Continuation));
        assert_eq!(q.peek_next().unwrap().id(), 201);
        let c = q.snapshot(200).continuation.unwrap();
        assert_eq!(c.source, Some(QueueSource::autoplay()));
        assert_eq!(ids(&c.upcoming), ids(&picks(4)));
    }

    #[test]
    fn continuation_is_adopted_and_back_works() {
        let mut q = PlayQueue::default();
        q.set_context(album(2), 0, Some(QueueSource::new(SourceKind::Album).with_id("x")));
        q.next(false);
        q.set_continuation(Some(picks(3)), Some(QueueSource::autoplay()));
        let v = q.version;
        assert_eq!(q.next(true).unwrap().id(), 201);
        assert!(q.version > v);
        assert!(q.continuation().is_none());
        assert_eq!(q.source, Some(QueueSource::autoplay()));
        assert_eq!(ids(q.context_items()), vec![201, 202, 203]);
        assert_eq!(q.position(), 0);
        assert_eq!(q.remaining(), 2);
        assert_eq!(ids(&q.history()), vec![1, 2]);
        assert_eq!(q.prev(0, PREV_RESTART_MS).item.unwrap().id(), 2);
        assert_eq!(q.prev(0, PREV_RESTART_MS).item.unwrap().id(), 1);
        assert_eq!(q.next(false).unwrap().id(), 2);
        assert_eq!(q.next(false).unwrap().id(), 201);
        assert_eq!(q.next(false).unwrap().id(), 202);
    }

    #[test]
    fn shuffled_continuation_starts_at_first_pick() {
        let mut q = PlayQueue::new(lcg(7));
        q.set_shuffle(true);
        q.set_context(album(2), 0, None);
        q.next(false);
        q.set_continuation(Some(picks(6)), Some(QueueSource::autoplay()));
        assert_eq!(q.next(true).unwrap().id(), 201);
        let got: std::collections::HashSet<i64> = ids(&q.play_order()).into_iter().collect();
        let want: std::collections::HashSet<i64> = ids(&picks(6)).into_iter().collect();
        assert_eq!(got, want);
    }

    #[test]
    fn repeat_and_up_next_before_continuation() {
        let mut q = PlayQueue::default();
        q.set_context(album(1), 0, None);
        q.set_continuation(Some(picks(2)), Some(QueueSource::autoplay()));
        q.set_repeat(RepeatMode::One);
        assert_eq!(q.peek_from(), Some(NextFrom::Repeat));
        q.set_repeat(RepeatMode::All);
        assert_eq!(q.peek_from(), Some(NextFrom::Wrap));
        q.set_repeat(RepeatMode::Off);
        q.add_to_queue(vec![item(101, "A")]);
        assert_eq!(q.peek_from(), Some(NextFrom::UpNext));
        q.clear_up_next();
        assert_eq!(q.peek_from(), Some(NextFrom::Continuation));
        q.set_continuation(None, None);
        assert_eq!(q.peek_from(), None);
        assert_eq!(q.remaining(), 0);
        q.set_continuation(Some(picks(2)), Some(QueueSource::autoplay()));
        q.set_context(album(2), 0, None);
        assert!(q.continuation().is_none());
    }

    #[test]
    fn append_context_in_order_or_shuffled() {
        let mut q = PlayQueue::default();
        q.set_context(picks(2), 0, Some(QueueSource::autoplay()));
        q.next(false);
        let cv = q.context_version;
        q.append_context(vec![item(301, "A"), item(302, "A")]);
        assert!(q.context_version > cv);
        assert_eq!(ids(&q.play_order()), vec![201, 202, 301, 302]);
        assert_eq!(q.remaining(), 2);
        assert_eq!(q.next(false).unwrap().id(), 301);

        let mut s = PlayQueue::new(lcg(3));
        s.set_shuffle(true);
        s.set_context(picks(3), 0, Some(QueueSource::autoplay()));
        let head = ids(&s.play_order());
        s.append_context(picks(9)[3..].to_vec());
        assert_eq!(ids(&s.play_order())[..3], head[..]);
        let tail: std::collections::HashSet<i64> = ids(&s.play_order())[3..].iter().copied().collect();
        let want: std::collections::HashSet<i64> = ids(&picks(9)[3..]).into_iter().collect();
        assert_eq!(tail, want);
    }

    #[test]
    fn prev_restart_threshold_zero_always_goes_back() {
        let mut q = PlayQueue::default();
        q.set_context(album(3), 2, None);
        assert!(!q.prev(4000, 5000).restart);
        assert_eq!(cur(&q), 2);
        assert!(!q.prev(60_000, 0).restart);
        assert_eq!(cur(&q), 1);
        assert!(q.prev(10_001, 10_000).restart);
    }
}
