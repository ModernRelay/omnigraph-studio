//! Answers to reads pinned to a commit (constitution II). A commit never changes, so neither
//! does the answer to a read at it: the answer is kept, and an identical read already under way
//! is shared rather than sent again. The table's peek, the tree, the canvas and the table read
//! the same counts and neighbours; each is sent once.
//!
//! Only successful answers are kept; a failure is forgotten so the next read asks again. An
//! answer is kept only for the read it answers: one that comes back after its key was forgotten
//! or read again (Refresh) changes nothing. The memo holds at most `capacity` entries and
//! forgets the least recently used first. A read nobody waits for any more (every view that
//! asked dropped it) goes before any answer, and a lookup finds nothing for it.
//!
//! A weighed memo keeps the answers it holds within a budget of bytes. An answer heavier than
//! the whole budget is never kept: the readers that shared its read get it, and the next read
//! asks again. A large answer is weighed where it was decoded, off the main thread
//! ([`Weighed`]), so keeping it reads a number.
//!
//! Whatever leaves a memo (an answer evicted, replaced, forgotten or too heavy to keep, and
//! everything a clear lets go of) leaves through one path, [`Memo::let_go`], which hands it to
//! the background executor ([`Release`]): a page of thousands of changes takes milliseconds to
//! free, which no frame should wait for (constitution IX).
//!
//! A read that answers many keys at once (one detailed branch list for every branch's head)
//! fills them through a [`Fill`] opened before it is sent: a key forgotten after that, or a
//! memo cleared, is not filled, by the same rule.

use std::sync::{Arc, Weak};

use gpui::BackgroundExecutor;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;

/// A read under way, as a memo holds it.
pub(crate) trait Pend {
    /// Whether anyone still waits for its answer. Nothing files the answer of a read nobody
    /// waits for, so held, it would only take a place an answer could have.
    fn wanted(&self) -> bool;
}

/// A memo that is not told when a read is dropped: each is wanted while it is held.
impl Pend for () {
    fn wanted(&self) -> bool {
        true
    }
}

/// What the memo holds for a key: an answer, or the read under way (`P`, a shareable future).
#[derive(Clone)]
pub(crate) enum Held<V, P> {
    Done(V),
    Pending(P),
}

/// How a memo weighs one answer, in bytes. A memo calls it on the main thread, as it keeps an
/// answer, so for a large answer it reads a weight measured before ([`Weighed::weight`]).
pub(crate) type Weigh<V> = fn(&V) -> usize;

/// An answer and what it weighs, measured where it was decoded, on the background executor, so
/// a memo keeping it never walks it on the main thread. A page of 8,192 changes takes about
/// 11 ms to weigh (spec 015's validation log).
#[derive(Clone)]
pub(crate) struct Weighed<T> {
    value: T,
    weight: usize,
}

impl<T> Weighed<T> {
    /// `value` with its weight, as `weigh` measures it. Called off the main thread.
    pub(crate) fn measure(value: T, weigh: fn(&T) -> usize) -> Self {
        let weight = weigh(&value);
        Self { value, weight }
    }

    /// What it weighs, as measured: a memo's [`Weigh`] for weighed answers.
    pub(crate) fn weight(&self) -> usize {
        self.weight
    }

    pub(crate) fn value(&self) -> &T {
        &self.value
    }

    pub(crate) fn into_value(self) -> T {
        self.value
    }
}

/// Where what leaves a memo is let go of: the background executor. A session hands the same
/// executor whatever else it forgets at once (its node-search indexes, the maps of commits it
/// holds answers at).
#[derive(Clone)]
pub(crate) struct Release(BackgroundExecutor);

impl Release {
    pub(crate) fn new(executor: BackgroundExecutor) -> Self {
        Self(executor)
    }

    /// Drops `gone` on the background executor.
    pub(crate) fn later(&self, gone: impl Send + 'static) {
        self.0.spawn(async move { drop(gone) }).detach();
    }
}

/// One key's entry: what is held, what its answer weighs (nothing while under way), and when
/// it was last used.
struct Slot<V, P> {
    held: Held<V, P>,
    weight: usize,
    used: u64,
}

pub(crate) struct Memo<K, V, P> {
    entries: HashMap<K, Slot<V, P>>,
    /// Keys by when they were last used, least recently first: using one moves it to the end
    /// in logarithmic time, as many reads a frame do.
    order: BTreeMap<u64, K>,
    /// When each read under way was last used, so finding those nobody waits for goes through
    /// the reads under way alone, not every answer held.
    pending: BTreeSet<u64>,
    clock: u64,
    capacity: usize,
    /// The most the answers held may weigh together, and how one is weighed.
    budget: Option<(usize, Weigh<V>)>,
    bytes: usize,
    /// Counts forgets, so a fill can tell a key forgotten after it opened.
    forgets: u64,
    /// The count when the memo was last cleared: no fill opened before it fills anything.
    cleared: u64,
    /// When each key was last forgotten, kept only while a fill is open.
    forgotten: HashMap<K, u64>,
    /// The fills open, while their reads are out.
    fills: Vec<Weak<()>>,
    /// Where everything that leaves goes ([`Self::let_go`]).
    release: Release,
}

/// A read that answers many keys at once, opened before it is sent ([`Memo::open_fill`]): what
/// it answers is kept only for keys not forgotten since. Dropped, it is closed.
pub(crate) struct Fill {
    since: u64,
    _open: Arc<()>,
}

impl<K, V, P> Memo<K, V, P>
where
    K: Hash + Eq + Clone + Send + 'static,
    V: Clone + Send + 'static,
    P: Clone + Pend + Send + 'static,
{
    /// A memo of at most `capacity` entries, letting go of what leaves it through `release`.
    pub(crate) fn new(capacity: usize, release: Release) -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            pending: BTreeSet::new(),
            clock: 0,
            capacity: capacity.max(1),
            budget: None,
            bytes: 0,
            forgets: 0,
            cleared: 0,
            forgotten: HashMap::new(),
            fills: Vec::new(),
            release,
        }
    }

    /// A memo that also keeps the answers it holds within `budget`, as `weigh` measures them.
    pub(crate) fn weighed(
        capacity: usize,
        budget: usize,
        weigh: Weigh<V>,
        release: Release,
    ) -> Self {
        Self {
            budget: Some((budget, weigh)),
            ..Self::new(capacity, release)
        }
    }

    /// What is held for `key`, marking it used. A read under way that nobody waits for is let
    /// go: the next ask sends it again.
    pub(crate) fn get(&mut self, key: &K) -> Option<Held<V, P>> {
        let held = match &self.entries.get(key)?.held {
            Held::Pending(pending) if !pending.wanted() => {
                self.forget(key);
                return None;
            }
            held => held.clone(),
        };
        self.touch(key);
        Some(held)
    }

    /// What is held for `key`, borrowed and without marking it used: telling a read under way
    /// from an answer copies neither. A read under way that nobody waits for is not held.
    pub(crate) fn held(&self, key: &K) -> Option<&Held<V, P>> {
        let held = &self.entries.get(key)?.held;
        match held {
            Held::Pending(pending) if !pending.wanted() => None,
            held => Some(held),
        }
    }

    /// The answer held for `key`, without marking it used.
    pub(crate) fn peek(&self, key: &K) -> Option<&V> {
        match &self.entries.get(key)?.held {
            Held::Done(value) => Some(value),
            Held::Pending(_) => None,
        }
    }

    /// Records a read under way for `key`.
    pub(crate) fn start(&mut self, key: K, pending: P) {
        self.put(key, Held::Pending(pending), 0);
    }

    /// Records how the read under way for `key` ended: an answer is kept, unless it weighs more
    /// than the whole budget, and a failure forgotten; either way the read is let go of, and
    /// the next read asks again. It counts only while `key` still holds that read (`ours`
    /// tells it apart): a read whose key was forgotten, evicted or started again since changes
    /// nothing. Whether the answer was kept.
    pub(crate) fn finish<E>(
        &mut self,
        key: &K,
        result: &Result<V, E>,
        ours: impl FnOnce(&P) -> bool,
    ) -> bool {
        match self.entries.get(key).map(|slot| &slot.held) {
            Some(Held::Pending(pending)) if ours(pending) => {}
            _ => return false,
        }
        let weight = match result {
            Ok(value) => self.weight(value),
            Err(_) => {
                self.forget(key);
                return false;
            }
        };
        if self.too_heavy(weight) {
            self.forget(key);
            return false;
        }
        if let Ok(value) = result {
            self.put(key.clone(), Held::Done(value.clone()), weight);
        }
        true
    }

    /// Whether anything is held for `key`, without marking it used: an answer, or a read under
    /// way that someone waits for.
    pub(crate) fn holds(&self, key: &K) -> bool {
        self.held(key).is_some()
    }

    /// Keeps `value` as the answer for `key`, unless it weighs more than the whole budget:
    /// then nothing is held for `key`, and `value` is let go of. Whether it was kept.
    pub(crate) fn insert(&mut self, key: K, value: V) -> bool {
        let weight = self.weight(&value);
        if self.too_heavy(weight) {
            self.forget(&key);
            self.let_go(vec![Held::Done(value)]);
            return false;
        }
        self.put(key, Held::Done(value), weight);
        true
    }

    /// Opens a fill for a read about to be sent that answers many keys ([`Self::fill`]).
    pub(crate) fn open_fill(&mut self) -> Fill {
        let open = Arc::new(());
        self.fills.push(Arc::downgrade(&open));
        Fill {
            since: self.forgets,
            _open: open,
        }
    }

    /// Keeps `value` for `key` from a read opened as `fill`, unless something is held for it
    /// (its own read answers it) or it was forgotten, or the memo cleared, since the fill
    /// opened: the answer was read before that and may be what was forgotten. Whether it kept.
    pub(crate) fn fill(&mut self, fill: &Fill, key: K, value: V) -> bool {
        let forgotten = self.forgotten.get(&key).is_some_and(|&at| at > fill.since);
        if self.cleared > fill.since || forgotten || self.holds(&key) {
            return false;
        }
        self.insert(key, value)
    }

    /// Whether a fill is open; once none is, what was forgotten need not be remembered.
    fn filling(&mut self) -> bool {
        self.fills.retain(|open| open.strong_count() > 0);
        if self.fills.is_empty() {
            self.forgotten.clear();
        }
        !self.fills.is_empty()
    }

    /// Forgets what is held for `key`: the next read asks again.
    pub(crate) fn forget(&mut self, key: &K) {
        self.forgets += 1;
        if self.filling() {
            self.forgotten.insert(key.clone(), self.forgets);
        }
        if let Some(held) = self.remove(key) {
            self.let_go(vec![held]);
        }
    }

    /// Empties the memo at once, answers and reads under way: the next read asks again, and no
    /// fill opened before fills anything. What it held is let go of off the main thread
    /// ([`Self::let_go`]).
    pub(crate) fn clear(&mut self) {
        self.forgets += 1;
        self.cleared = self.forgets;
        self.bytes = 0;
        let entries = std::mem::take(&mut self.entries);
        let held = (
            std::mem::take(&mut self.order),
            std::mem::take(&mut self.forgotten),
            std::mem::take(&mut self.pending),
        );
        if !entries.is_empty() {
            self.release.later((entries, held));
        }
    }

    /// The one way out of the memo: what left it is dropped on the background executor. Reads
    /// under way alone are dropped here, since each is a handle that holds no answer, so
    /// looking up or evicting one spawns nothing.
    fn let_go(&self, gone: Vec<Held<V, P>>) {
        if gone.iter().any(|held| matches!(held, Held::Done(_))) {
            self.release.later(gone);
        }
    }

    /// Takes `key`'s entry out of the memo's books, handing back what it held.
    fn remove(&mut self, key: &K) -> Option<Held<V, P>> {
        let slot = self.entries.remove(key)?;
        self.bytes -= slot.weight;
        self.order.remove(&slot.used);
        self.pending.remove(&slot.used);
        Some(slot.held)
    }

    /// What `value` weighs here: nothing in a memo without a budget.
    fn weight(&self, value: &V) -> usize {
        self.budget.map_or(0, |(_, weigh)| weigh(value))
    }

    /// Whether an answer of `weight` is heavier than the whole budget, so never kept.
    fn too_heavy(&self, weight: usize) -> bool {
        self.budget.is_some_and(|(budget, _)| weight > budget)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// Holds `held` for `key`, weighing `weight`, which is never more than the budget.
    fn put(&mut self, key: K, held: Held<V, P>, weight: usize) {
        let mut gone = Vec::new();
        self.clock += 1;
        let used = self.clock;
        let under_way = matches!(held, Held::Pending(_));
        if let Some(old) = self
            .entries
            .insert(key.clone(), Slot { held, weight, used })
        {
            self.bytes -= old.weight;
            self.order.remove(&old.used);
            self.pending.remove(&old.used);
            gone.push(old.held);
        }
        self.bytes += weight;
        self.order.insert(used, key);
        if under_way {
            self.pending.insert(used);
        }
        // Over the entry cap, the reads nobody waits for go first: they hold nothing anyone
        // will use. Then the least recently used answers; the entry just kept stays, and it
        // fits the budget alone. A read someone waits for weighs nothing, so letting it go
        // frees no bytes and loses what it shares: the next identical ask would send it again,
        // and its answer would be kept for nobody. Only the entry cap lets one go, once no
        // answer is left to.
        if self.entries.len() > self.capacity {
            self.drop_unwanted(used);
        }
        let over_budget = |memo: &Self| memo.budget.is_some_and(|(budget, _)| memo.bytes > budget);
        loop {
            let over_count = self.entries.len() > self.capacity;
            if !over_count && !over_budget(self) {
                break;
            }
            let Some(oldest) = self.oldest(used, !over_count) else {
                break;
            };
            if let Some(key) = self.order.remove(&oldest)
                && let Some(held) = self.remove(&key)
            {
                gone.push(held);
            }
        }
        self.let_go(gone);
    }

    /// Lets go of every read under way that nobody waits for, other than the one used at
    /// `kept`.
    fn drop_unwanted(&mut self, kept: u64) {
        let unwanted: Vec<u64> = self
            .pending
            .iter()
            .copied()
            .filter(|&used| used != kept)
            .filter(|used| {
                self.order
                    .get(used)
                    .and_then(|key| self.entries.get(key))
                    .is_some_and(|slot| matches!(&slot.held, Held::Pending(p) if !p.wanted()))
            })
            .collect();
        for used in unwanted {
            if let Some(key) = self.order.get(&used).cloned() {
                self.forget(&key);
            }
        }
    }

    /// When the least recently used entry other than the one used at `kept` was used: the
    /// oldest answer, else, unless `answers_only`, the oldest read under way.
    fn oldest(&self, kept: u64, answers_only: bool) -> Option<u64> {
        let mut pending = None;
        for (&used, key) in &self.order {
            if used == kept {
                continue;
            }
            match self.entries.get(key).map(|slot| &slot.held) {
                Some(Held::Done(_)) => return Some(used),
                Some(Held::Pending(_)) => {
                    pending.get_or_insert(used);
                }
                None => {}
            }
        }
        pending.filter(|_| !answers_only)
    }

    fn touch(&mut self, key: &K) {
        let Some(slot) = self.entries.get_mut(key) else {
            return;
        };
        self.clock += 1;
        self.order.remove(&slot.used);
        if self.pending.remove(&slot.used) {
            self.pending.insert(self.clock);
        }
        slot.used = self.clock;
        self.order.insert(slot.used, key.clone());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gpui::TestAppContext;

    use super::*;

    fn release(cx: &TestAppContext) -> Release {
        Release::new(cx.executor())
    }

    /// A read that answers many keys fills only those not forgotten after it opened, nor held:
    /// its answer was read before a forget and may be what was forgotten. A clear after it
    /// opened fills nothing; a fill opened after a forget fills that key.
    #[gpui::test]
    fn a_fill_keeps_nothing_forgotten_since_it_opened(cx: &mut TestAppContext) {
        let mut memo: Memo<&'static str, u32, ()> = Memo::new(8, release(cx));
        memo.forget(&"early");
        let fill = memo.open_fill();
        memo.insert("held", 1);
        memo.forget(&"moved");
        assert!(!memo.fill(&fill, "moved", 10), "forgotten since it opened");
        assert!(!memo.fill(&fill, "held", 10), "its own answer stays");
        assert!(memo.fill(&fill, "early", 10), "forgotten before it opened");
        assert!(memo.fill(&fill, "fresh", 10));
        assert_eq!(done(&mut memo, "held"), Some(1));
        assert_eq!(done(&mut memo, "fresh"), Some(10));
        assert_eq!(done(&mut memo, "moved"), None);

        let after = memo.open_fill();
        assert!(memo.fill(&after, "moved", 20), "a later read fills it");
        memo.clear();
        assert!(!memo.fill(&after, "other", 1), "cleared since it opened");
        drop((fill, after));
        memo.forget(&"x");
        assert!(
            memo.forgotten.is_empty(),
            "no fill open: nothing remembered"
        );
    }

    /// A clear empties the memo at once, answers and reads under way: a read under way when it
    /// was cleared keeps nothing when it lands, and the next read asks again. What it held is
    /// freed on the background executor, not in the clear.
    #[gpui::test]
    fn a_clear_empties_the_memo_at_once_and_frees_it_off_the_main_thread(cx: &mut TestAppContext) {
        let page = Arc::new(7);
        let mut memo: Memo<&'static str, Arc<u32>, ()> =
            Memo::weighed(8, 100, |value| **value as usize, release(cx));
        memo.insert("kept", page.clone());
        memo.start("slow", ());
        memo.clear();
        assert_eq!((memo.len(), memo.bytes()), (0, 0), "empty at once");
        assert!(memo.get(&"kept").is_none() && !memo.holds(&"slow"));
        assert_eq!(Arc::strong_count(&page), 2, "the clear dropped nothing");
        assert!(
            !memo.finish::<()>(&"slow", &Ok(Arc::new(1)), ours),
            "a read sent before the clear keeps nothing"
        );
        cx.run_until_parked();
        assert_eq!(Arc::strong_count(&page), 1, "freed off the main thread");
        memo.insert("kept", page.clone());
        assert_eq!(memo.bytes(), 7, "the memo keeps answers again");
    }

    /// Every way an answer leaves the memo hands it to the background executor: evicted for
    /// the entry cap or the budget, replaced by a newer answer, forgotten, cleared, or given
    /// to it too heavy to keep. None is freed in the call that let it go.
    #[gpui::test]
    fn whatever_leaves_the_memo_is_freed_off_the_main_thread(cx: &mut TestAppContext) {
        let weigh: Weigh<Arc<u32>> = |value| **value as usize;
        let leaves = |what: &str, cx: &mut TestAppContext, page: Arc<u32>| {
            assert_eq!(Arc::strong_count(&page), 2, "{what}: not freed in the call");
            cx.run_until_parked();
            assert_eq!(
                Arc::strong_count(&page),
                1,
                "{what}: freed off the main thread"
            );
        };

        let mut memo: Memo<_, _, ()> = Memo::weighed(2, 100, weigh, release(cx));
        let page = Arc::new(1);
        memo.insert("a", page.clone());
        memo.insert("b", Arc::new(1));
        memo.insert("c", Arc::new(1));
        assert!(!memo.holds(&"a"));
        leaves("evicted for the entry cap", cx, page);

        let page = Arc::new(60);
        memo.insert("big", page.clone());
        memo.insert("bigger", Arc::new(60));
        assert!(!memo.holds(&"big"));
        leaves("evicted for the budget", cx, page);

        let page = Arc::new(5);
        memo.insert("same", page.clone());
        memo.insert("same", Arc::new(6));
        leaves("replaced", cx, page);

        let page = Arc::new(5);
        memo.insert("gone", page.clone());
        memo.forget(&"gone");
        leaves("forgotten", cx, page);

        let page = Arc::new(500);
        assert!(!memo.insert("heavy", page.clone()));
        leaves("too heavy to keep", cx, page);

        let page = Arc::new(5);
        memo.insert("held", page.clone());
        memo.clear();
        leaves("cleared", cx, page);
    }

    /// An answer heavier than the whole budget is never kept: the read under way for it is let
    /// go of, and the answers held stay. Every reader that shared the read already has it; the
    /// next read asks again.
    #[gpui::test]
    fn an_answer_heavier_than_the_budget_is_never_kept(cx: &mut TestAppContext) {
        let mut memo: Memo<&'static str, u32, ()> =
            Memo::weighed(8, 10, |value| *value as usize, release(cx));
        memo.insert("small", 4);
        memo.start("huge", ());
        assert!(
            !memo.finish::<()>(&"huge", &Ok(30), ours),
            "an answer heavier than the budget is not kept"
        );
        assert!(
            memo.held(&"huge").is_none(),
            "nor its read: the next asks again"
        );
        assert_eq!((done(&mut memo, "small"), memo.bytes()), (Some(4), 4));
        assert!(!memo.insert("huge", 11));
        assert!(!memo.holds(&"huge"));
        assert_eq!(memo.bytes(), 4, "nothing held was let go of to make room");
        assert!(
            memo.insert("whole", 10),
            "an answer of the whole budget is kept"
        );
        assert!(!memo.holds(&"small"));
        // A newer answer too heavy to keep leaves no older one in its place.
        memo.insert("key", 2);
        assert!(!memo.insert("key", 20));
        assert!(!memo.holds(&"key"));
    }

    static MEASURED: AtomicUsize = AtomicUsize::new(0);

    fn measured(value: &u32) -> usize {
        MEASURED.fetch_add(1, Ordering::SeqCst);
        *value as usize
    }

    /// A weighed answer is measured once, where it is decoded ([`Weighed::measure`]), and a
    /// memo keeping it reads that weight: keeping, evicting and replacing it walk nothing.
    #[gpui::test]
    fn a_weighed_answer_is_kept_at_the_weight_it_was_measured_at(cx: &mut TestAppContext) {
        let mut memo: Memo<&'static str, Weighed<u32>, ()> =
            Memo::weighed(8, 10, Weighed::weight, release(cx));
        let page = Weighed::measure(6, measured);
        let other = Weighed::measure(6, measured);
        assert_eq!(MEASURED.load(Ordering::SeqCst), 2);
        memo.start("page", ());
        assert!(memo.finish::<()>(&"page", &Ok(page.clone()), ours));
        assert_eq!(memo.bytes(), 6);
        memo.insert("other", other);
        assert!(!memo.holds(&"page"), "evicted for the budget");
        memo.insert("other", page);
        assert_eq!(memo.bytes(), 6);
        assert_eq!(
            MEASURED.load(Ordering::SeqCst),
            2,
            "the memo weighed nothing again"
        );
        assert_eq!(memo.peek(&"other").map(|page| *page.value()), Some(6));
    }

    fn done(memo: &mut Memo<&'static str, u32, ()>, key: &'static str) -> Option<u32> {
        match memo.get(&key) {
            Some(Held::Done(value)) => Some(value),
            _ => None,
        }
    }

    fn ours<P>(_: &P) -> bool {
        true
    }

    #[gpui::test]
    fn answers_are_kept_failures_forgotten_and_the_oldest_goes_first(cx: &mut TestAppContext) {
        let mut memo: Memo<&'static str, u32, ()> = Memo::new(2, release(cx));
        memo.start("a", ());
        assert!(matches!(memo.get(&"a"), Some(Held::Pending(()))));
        memo.finish::<()>(&"a", &Ok(1), ours);
        assert_eq!(done(&mut memo, "a"), Some(1));

        memo.start("b", ());
        memo.finish(&"b", &Err::<u32, &str>("refused"), ours);
        assert!(memo.get(&"b").is_none(), "a failure is asked again");

        memo.start("b", ());
        memo.finish::<()>(&"b", &Ok(2), ours);
        // "a" was last used before "b" was added, so it is the least recently used.
        memo.start("c", ());
        memo.finish::<()>(&"c", &Ok(3), ours);
        assert_eq!(memo.len(), 2);
        assert_eq!(
            done(&mut memo, "a"),
            None,
            "the least recently used went first"
        );
        assert_eq!(done(&mut memo, "b"), Some(2));
        assert_eq!(done(&mut memo, "c"), Some(3));

        // Reading "b" makes "c" the oldest.
        assert_eq!(done(&mut memo, "b"), Some(2));
        memo.start("d", ());
        assert_eq!(done(&mut memo, "c"), None);
        assert_eq!(done(&mut memo, "b"), Some(2));
    }

    #[gpui::test]
    fn a_weighed_memo_keeps_its_answers_within_the_budget(cx: &mut TestAppContext) {
        // Each answer weighs its value; ten bytes at most.
        let mut memo: Memo<&'static str, u32, ()> =
            Memo::weighed(100, 10, |value| *value as usize, release(cx));
        memo.insert("a", 4);
        memo.insert("b", 4);
        assert_eq!(memo.bytes(), 8);
        memo.insert("c", 4);
        assert_eq!(done(&mut memo, "a"), None, "the oldest went to make room");
        assert_eq!(memo.bytes(), 8);
        // An answer heavier than the budget is not kept, and makes no room.
        memo.insert("d", 30);
        assert_eq!((memo.len(), memo.bytes()), (2, 8));
        memo.forget(&"b");
        memo.forget(&"c");
        assert_eq!(memo.bytes(), 0);
        // Under way, an answer weighs nothing; kept, it weighs what it is.
        memo.start("e", ());
        assert_eq!(memo.bytes(), 0);
        memo.finish::<()>(&"e", &Ok(3), ours);
        assert_eq!(memo.bytes(), 3);
    }

    /// A read under way weighs nothing, so the byte budget never lets it go: answers kept
    /// after it, however heavy, push out older answers, and the read stays to be shared and
    /// to keep its answer. The entry cap counts it, letting an answer go first, and it only
    /// once no answer is left to.
    #[gpui::test]
    fn the_byte_budget_never_lets_a_read_under_way_go(cx: &mut TestAppContext) {
        let mut memo: Memo<&'static str, u32, ()> =
            Memo::weighed(4, 10, |value| *value as usize, release(cx));
        memo.insert("old", 2);
        memo.start("slow", ());
        // Heavier together than the budget: the answers before go, the read under way stays.
        memo.insert("a", 6);
        memo.insert("b", 6);
        assert!(matches!(memo.held(&"slow"), Some(Held::Pending(()))));
        assert!(
            !memo.holds(&"old") && !memo.holds(&"a"),
            "the older answers went"
        );
        assert_eq!(memo.bytes(), 6);
        // An answer of the whole budget alone keeps the read beside it.
        memo.insert("c", 10);
        assert!(matches!(memo.held(&"slow"), Some(Held::Pending(()))));
        assert_eq!(memo.len(), 2);
        assert!(
            memo.finish::<()>(&"slow", &Ok(1), ours),
            "its answer is kept"
        );
        assert_eq!(done(&mut memo, "slow"), Some(1));

        // Four entries at most: an answer goes before a read under way, even a newer answer.
        let mut memo: Memo<&'static str, u32, ()> =
            Memo::weighed(4, 100, |value| *value as usize, release(cx));
        memo.start("first", ());
        memo.start("second", ());
        memo.insert("a", 1);
        memo.insert("b", 1);
        memo.insert("c", 1);
        assert_eq!(memo.len(), 4);
        assert!(memo.holds(&"first") && memo.holds(&"second"));
        assert!(!memo.holds(&"a"));
        // With only reads under way to let go, the oldest goes.
        let mut memo: Memo<&'static str, u32, ()> = Memo::new(2, release(cx));
        memo.start("first", ());
        memo.start("second", ());
        memo.start("third", ());
        assert!(!memo.holds(&"first"));
        assert!(memo.holds(&"second") && memo.holds(&"third"));
    }

    /// A read under way, held by its askers: dropping every one leaves the memo's handle dead,
    /// as dropping every view's task does a session's read.
    #[derive(Clone)]
    struct Asked(Weak<()>);

    impl Pend for Asked {
        fn wanted(&self) -> bool {
            self.0.strong_count() > 0
        }
    }

    /// A ticket alone: wanted while held.
    impl Pend for u64 {
        fn wanted(&self) -> bool {
            true
        }
    }

    fn ask() -> (Arc<()>, Asked) {
        let asker = Arc::new(());
        let asked = Asked(Arc::downgrade(&asker));
        (asker, asked)
    }

    /// A read every asker dropped holds nothing anyone will use: a lookup finds nothing for
    /// it, so the next ask sends it again, and over the entry cap it goes before any answer,
    /// however old. Reads started and left one after another, as prefetching a neighbour and
    /// moving on, scrolling past rows or typing in a search do, never push out an answer.
    #[gpui::test]
    fn a_read_nobody_waits_for_goes_before_any_answer(cx: &mut TestAppContext) {
        let mut memo: Memo<&'static str, u32, Asked> = Memo::new(3, release(cx));
        memo.insert("old", 1);
        let (waiting, asked) = ask();
        memo.start("waited", asked);
        let (left, asked) = ask();
        memo.start("left", asked);
        drop(left);
        assert!(!memo.holds(&"left") && memo.held(&"left").is_none());
        // Over the cap: the read left goes, not the oldest answer, nor the read waited for.
        memo.insert("new", 2);
        assert_eq!(memo.len(), 3);
        assert_eq!(memo.peek(&"old"), Some(&1));
        assert_eq!(memo.peek(&"new"), Some(&2));
        assert!(matches!(memo.held(&"waited"), Some(Held::Pending(_))));
        // Left as well, it goes when looked up.
        drop(waiting);
        assert!(memo.get(&"waited").is_none());
        assert_eq!(memo.len(), 2);
        assert!(memo.pending.is_empty());

        let mut memo: Memo<&'static str, u32, Asked> = Memo::new(2, release(cx));
        memo.insert("answer", 1);
        for key in ["a", "b", "c", "d", "e"] {
            let (_asker, asked) = ask();
            memo.start(key, asked);
        }
        assert_eq!(memo.peek(&"answer"), Some(&1));
        assert_eq!(memo.len(), 2);
        assert_eq!(memo.pending.len(), 1);
        // A read someone waits for still goes after the answers, and only to the entry cap.
        let (_waiting, asked) = ask();
        memo.start("f", asked);
        let (_waiting_too, asked) = ask();
        memo.start("g", asked);
        assert!(!memo.holds(&"answer"));
        assert!(memo.holds(&"f") && memo.holds(&"g"));
        assert_eq!(memo.pending.len(), 2);
    }

    /// An answer is kept for the read it answers only: a key read again, or forgotten, since
    /// keeps what came after.
    #[gpui::test]
    fn an_older_read_never_replaces_a_newer_one(cx: &mut TestAppContext) {
        let mut memo: Memo<&'static str, u32, u64> = Memo::new(4, release(cx));
        memo.start("list", 1);
        // Read again (a Refresh) before the first came back.
        memo.forget(&"list");
        memo.start("list", 2);
        assert!(!memo.finish::<()>(&"list", &Ok(10), |ticket| *ticket == 1));
        assert!(matches!(memo.get(&"list"), Some(Held::Pending(2))));
        assert!(memo.finish::<()>(&"list", &Ok(20), |ticket| *ticket == 2));
        assert!(matches!(memo.get(&"list"), Some(Held::Done(20))));
        // Forgotten while under way: the late answer is dropped.
        memo.start("gone", 3);
        memo.forget(&"gone");
        assert!(!memo.finish::<()>(&"gone", &Ok(1), |_| true));
        assert!(memo.get(&"gone").is_none());
    }
}
