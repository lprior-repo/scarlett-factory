use super::{Hasher, RequestId, SessionId};
use hashlink::LinkedHashMap;
use indexmap::IndexMap;

pub(super) type Class = u8;
pub(super) const CLOUD: Class = 1;
const LANES: usize = 8;
const END: usize = usize::MAX;

pub(super) enum Age {
    Expired,
    Young,
    Held,
}

#[derive(Debug, Clone, Copy)]
struct List {
    first: usize,
    last: usize,
    swept: u64,
    resume: usize,
}

impl List {
    const EMPTY: Self = Self {
        first: END,
        last: END,
        swept: 0,
        resume: END,
    };
}

#[derive(Debug)]
struct Bucket([List; LANES]);

impl Bucket {
    fn is_empty(&self) -> bool {
        self.0.iter().all(|l| l.first == END)
    }
}

#[derive(Debug, Clone, Copy)]
struct Node {
    id: RequestId,
    seq: u64,
    lane: usize,
    prev: usize,
    next: usize,
}

#[derive(Debug, Default)]
pub(super) struct Queue {
    roots: LinkedHashMap<Option<SessionId>, Bucket, Hasher>,
    slots: Vec<Node>,
    index: IndexMap<RequestId, usize, Hasher>,
    free: Option<usize>,
    seq: u64,
    epoch: u64,
}

fn oldest(slots: &[Node], at: &[usize; LANES]) -> Option<usize> {
    (0..LANES)
        .filter(|&lane| at.get(lane).is_some_and(|&i| i != END))
        .min_by_key(|&lane| {
            let i = at.get(lane).map_or(END, |&i| i);
            slots.get(i).map_or(u64::MAX, |node| node.seq)
        })
}

fn unlink(slots: &mut [Node], free: &mut Option<usize>, bucket: &mut Bucket, i: usize) {
    let Some(Node {
        lane, prev, next, ..
    }) = slots.get(i).copied()
    else {
        return;
    };
    let Some(list) = bucket.0.get_mut(lane) else {
        return;
    };
    if prev == END {
        list.first = next;
    } else if let Some(node) = slots.get_mut(prev) {
        node.next = next;
    }
    if next == END {
        list.last = prev;
    } else if let Some(node) = slots.get_mut(next) {
        node.prev = prev;
    }
    if let Some(node) = slots.get_mut(i) {
        node.next = match free.replace(i) {
            Some(head) => head,
            None => END,
        };
    }
}

impl Queue {
    pub(super) fn len(&self) -> usize {
        self.index.len()
    }

    pub(super) fn roots(&self) -> usize {
        self.roots.len()
    }

    fn lane(&self, first: usize) -> impl Iterator<Item = &RequestId> {
        std::iter::successors((first != END).then_some(first), |&i| {
            let next = self.slots.get(i).map_or(END, |node| node.next);
            (next != END).then_some(next)
        })
        .filter_map(|i| self.slots.get(i).map(|node| &node.id))
    }

    fn merged(&self, mut at: [usize; LANES]) -> impl Iterator<Item = (usize, &RequestId)> {
        std::iter::from_fn(move || {
            let lane = oldest(&self.slots, &at)?;
            let i = at.get(lane).copied()?;
            let node = self.slots.get(i)?;
            if let Some(cursor) = at.get_mut(lane) {
                *cursor = node.next;
            }
            Some((i, &node.id))
        })
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &RequestId> {
        self.roots
            .values()
            .flat_map(|b| b.0.iter().flat_map(|l| self.lane(l.first)))
    }

    pub(super) fn lanes(&self) -> impl Iterator<Item = impl Iterator<Item = &RequestId>> {
        self.roots.values().flat_map(|b| {
            b.0.iter()
                .filter(|l| l.first != END)
                .map(|l| self.lane(l.first))
        })
    }

    pub(super) fn push(&mut self, root: &Option<SessionId>, class: Class, id: RequestId) {
        self.seq += 1;
        let i = match self.free {
            Some(free) => free,
            None => self.slots.len(),
        };
        let lane = usize::from(class) % LANES;
        let mut node = Node {
            id,
            seq: self.seq,
            lane,
            prev: END,
            next: END,
        };
        if let Some(bucket) = self.roots.get_mut(root) {
            let Some(list) = bucket.0.get_mut(lane) else {
                return;
            };
            if list.last == END {
                list.first = i;
            } else {
                node.prev = list.last;
                if let Some(tail) = self.slots.get_mut(list.last) {
                    tail.next = i;
                }
            }
            list.last = i;
        } else {
            let mut bucket = Bucket([List::EMPTY; LANES]);
            let Some(list) = bucket.0.get_mut(lane) else {
                return;
            };
            *list = List {
                first: i,
                last: i,
                swept: self.epoch.wrapping_sub(1),
                resume: END,
            };
            self.roots.insert(root.clone(), bucket);
        }
        if i == self.slots.len() {
            self.slots.push(node);
        } else {
            let next = self.slots.get(i).map_or(END, |node| node.next);
            self.free = (next != END).then_some(next);
            if let Some(slot) = self.slots.get_mut(i) {
                *slot = node;
            }
        }
        self.index.insert(id, i);
    }

    pub(super) fn cancel(&mut self, root: &Option<SessionId>, id: RequestId) {
        if let Some(i) = self.index.swap_remove(&id) {
            let Some(bucket) = self.roots.get_mut(root) else {
                return;
            };
            unlink(&mut self.slots, &mut self.free, bucket, i);
            if bucket.is_empty() {
                self.roots.remove(root);
            }
        }
    }

    pub(super) fn expire(&mut self, mut age: impl FnMut(RequestId) -> Age) {
        let Self {
            roots,
            slots,
            index,
            free,
            ..
        } = self;
        roots.retain_with_order(|_, bucket| {
            let mut at = bucket.0.map(|l| l.first);
            for _ in 0..=slots.len() {
                let Some(lane) = oldest(slots, &at) else {
                    break;
                };
                let Some(&i) = at.get(lane) else {
                    break;
                };
                let Some(Node { id, next, .. }) = slots.get(i).copied() else {
                    break;
                };
                match age(id) {
                    Age::Expired => {
                        index.swap_remove(&id);
                        unlink(slots, free, bucket, i);
                        if let Some(cursor) = at.get_mut(lane) {
                            *cursor = next;
                        }
                    }
                    Age::Young => {
                        if let Some(cursor) = at.get_mut(lane) {
                            *cursor = END;
                        }
                    }
                    Age::Held => {
                        if let Some(cursor) = at.get_mut(lane) {
                            *cursor = next;
                        }
                    }
                }
            }
            !bucket.is_empty()
        });
    }

    pub(super) fn select<T>(
        &self,
        free: Class,
        choose: impl Fn(RequestId) -> Option<T>,
    ) -> Option<(RequestId, usize, T)> {
        self.roots.values().find_map(|bucket| {
            let at = std::array::from_fn(|lane| {
                let enabled = Class::try_from(lane).map_or(false, |class| class & free != 0);
                if enabled {
                    bucket.0.get(lane).map_or(END, |list| list.first)
                } else {
                    END
                }
            });
            self.merged(at)
                .find_map(|(i, &id)| choose(id).map(|t| (id, i, t)))
        })
    }

    pub(super) fn start(&mut self, root: &Option<SessionId>, id: RequestId) {
        if let Some(&i) = self.index.get(&id) {
            self.grant(root, i);
        }
    }

    pub(super) fn grant(&mut self, root: &Option<SessionId>, i: usize) {
        if let Some(bucket) = self.roots.to_back(root) {
            if let Some(node) = self.slots.get(i) {
                self.index.swap_remove(&node.id);
            }
            unlink(&mut self.slots, &mut self.free, bucket, i);
            if bucket.is_empty() {
                self.roots.remove(root);
            }
        }
    }

    pub(super) fn begin_sweep(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub(super) fn sweep_select<T>(
        &mut self,
        dead_roots: usize,
        free: Class,
        choose: impl Fn(RequestId) -> Option<T>,
    ) -> (Option<(RequestId, usize, T)>, usize) {
        let mut dead = dead_roots;
        for bucket in self.roots.values_mut().skip(dead_roots) {
            let mut at = std::array::from_fn(|lane| {
                let enabled = Class::try_from(lane).map_or(false, |class| class & free != 0);
                if !enabled {
                    return END;
                }
                let Some(cursor) = bucket.0.get_mut(lane) else {
                    return END;
                };
                if cursor.swept != self.epoch {
                    cursor.swept = self.epoch;
                    cursor.resume = cursor.first;
                }
                cursor.resume
            });
            for _ in 0..=self.slots.len() {
                let Some(lane) = oldest(&self.slots, &at) else {
                    break;
                };
                let Some(&i) = at.get(lane) else {
                    break;
                };
                let Some(node) = self.slots.get(i).copied() else {
                    break;
                };
                let (id, next) = (node.id, node.next);
                if let Some(cursor) = bucket.0.get_mut(lane) {
                    cursor.resume = next;
                }
                if let Some(cursor) = at.get_mut(lane) {
                    *cursor = next;
                }
                if let Some(value) = choose(id) {
                    return (Some((id, i, value)), dead);
                }
            }
            dead += 1;
        }
        (None, dead)
    }

    pub(super) fn sweep_grant(&mut self, root: &Option<SessionId>, i: usize) {
        self.grant(root, i);
    }
}
