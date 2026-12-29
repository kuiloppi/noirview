//! Cooperative view construction, including navigation indexes. One logical item
//! per step; the caller supplies both a time slice and an item ceiling.
use super::*;
use crossbeam_channel::{bounded, Sender, TrySendError};
use std::collections::VecDeque;
use std::time::Duration;

/// How much of a view build one frame may do (time, steps). While the user
/// is giving input the slice stays small so wheel and pointer stay smooth;
/// a frame without input can do four times as much, so a long list is ready
/// sooner when nobody is waiting on the frame.
pub fn slice(input: bool) -> (Duration, usize) {
    #[cfg(test)]
    if let Some(steps) = TEST_FRAME_STEPS.get() {
        return (Duration::from_secs(1), steps);
    }
    if input {
        (Duration::from_millis(2), 2048)
    } else {
        (Duration::from_millis(8), 8192)
    }
}

/// Images one filter step takes: the records are met in path order, so each
/// costs about one comparison, and per-image steps would make the frame's step
/// ceiling the limit.
const FILTER_STEP: usize = 256;
#[cfg(test)]
thread_local! {
    pub(crate) static TEST_FILTER_STEP: std::cell::Cell<usize> =
        const { std::cell::Cell::new(FILTER_STEP) };
    /// A frame's steps: with few, a short list is built over as many frames as
    /// a very long one.
    pub(crate) static TEST_FRAME_STEPS: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

#[derive(Clone, Copy)]
enum Phase {
    /// Which images match, in path order beside the records.
    Filter,
    /// The matching images, in list order.
    Keep,
    History,
    Pool,
    /// What was shown in the round so far, in this list's places.
    Carry,
    Seen,
    Done,
}
pub struct ViewBuild {
    filter: Filter,
    reset: bool,
    /// The image shown as the build began.
    asked: Option<PathBuf>,
    preferred: Option<PathBuf>,
    fallback: Option<usize>,
    phase: Phase,
    cursor: usize,
    before: usize,
    /// By place: matches the filter.
    matched: Vec<bool>,
    /// The round so far (`Navigator::seen`) in order of place, and the list
    /// of those places.
    shown: (Vec<(u32, u64)>, Files),
    /// How far places have moved in this list (where the last one was found).
    moved: isize,
    /// Images per filter, pool and seen step (`FILTER_STEP`; a test watching a build part
    /// way sets fewer with `TEST_FILTER_STEP`).
    pub(crate) filter_step: usize,
    visible: VisibleFiles,
    nav: Navigator,
}
pub struct BuiltView {
    pub visible: VisibleFiles,
    pub nav: Navigator,
    pub current: Option<PathBuf>,
    pub asked: Option<PathBuf>,
    pub reset: bool,
}
impl ViewBuild {
    pub fn new(
        filter: Filter,
        reset: bool,
        preferred: Option<PathBuf>,
        fallback: Option<usize>,
    ) -> Self {
        Self {
            filter,
            reset,
            asked: preferred.clone(),
            preferred,
            fallback,
            phase: Phase::Filter,
            cursor: 0,
            before: 0,
            matched: Vec::new(),
            shown: Default::default(),
            moved: 0,
            #[cfg(not(test))]
            filter_step: FILTER_STEP,
            #[cfg(test)]
            filter_step: TEST_FILTER_STEP.with(|step| step.get()),
            visible: VisibleFiles::default(),
            nav: Navigator::default(),
        }
    }
    pub fn step(&mut self, files: &Files, photos: &Photos, previous: &Navigator) -> bool {
        match self.phase {
            Phase::Filter | Phase::Keep if !self.visible.files().same(files) => {
                // The view keeps places in this very list: another list
                // (edited meanwhile) starts the filtering again.
                self.visible = VisibleFiles::over(files.clone());
                self.matched.clear();
                self.phase = Phase::Filter;
                self.cursor = 0;
            }
            Phase::Filter => {
                let order = files.places_by_path();
                if self.matched.len() != files.len() {
                    self.matched = vec![!self.filter.active(); files.len()];
                    if !self.filter.active() {
                        // Everything is shown: no record is needed.
                        self.cursor = order.len();
                    }
                }
                let chunk = &order[self.cursor.min(order.len())..];
                let chunk = &chunk[..chunk.len().min(self.filter_step)];
                if let Some(first) = chunk.first() {
                    use std::ops::Bound;
                    let first = files.get(*first as usize).expect("place in the list");
                    let mut records = photos
                        .range::<Path, _>((Bound::Included(first.as_path()), Bound::Unbounded))
                        .peekable();
                    let none = PhotoMeta::default();
                    for &place in chunk {
                        let path = files.get(place as usize).expect("place in the list");
                        while records.next_if(|(at, _)| at.as_path() < path).is_some() {}
                        let meta = records
                            .next_if(|(at, _)| at.as_path() == path)
                            .map_or(&none, |(_, meta)| meta);
                        self.matched[place as usize] = self.filter.matches_path(path, meta);
                    }
                    self.cursor += chunk.len();
                } else {
                    self.phase = Phase::Keep;
                    self.cursor = 0;
                }
            }
            Phase::Keep => {
                if self.cursor < self.matched.len() {
                    let end = (self.cursor + self.filter_step).min(self.matched.len());
                    for place in self.cursor..end {
                        if self.matched[place] {
                            self.visible.push(place);
                        }
                    }
                    self.cursor = end;
                } else {
                    self.matched = Vec::new();
                    let retained = self
                        .preferred
                        .as_ref()
                        .is_some_and(|p| self.visible.position_of_path(p).is_some());
                    if !retained {
                        // The image shown is gone (deleted, moved, filtered
                        // out): the one at its place is shown. Browsing goes
                        // on from there with what was already shown this
                        // round (a deletion does not start Shuffle over).
                        self.preferred = self.visible.path_at(
                            self.fallback
                                .unwrap_or(0)
                                .min(self.visible.len().saturating_sub(1)),
                        );
                    }
                    self.nav.cycle = previous.cycle;
                    self.nav.history_limit = previous.history_limit;
                    self.nav.files = self.visible.files().clone();
                    if self.reset {
                        if let Some(p) = &self.preferred {
                            self.nav.history.push_back(p.clone());
                            if let Some(place) = self.visible.files().index_of(p) {
                                self.nav.seen.insert(place as u32, previous.cycle);
                            }
                        }
                        self.phase = Phase::Pool;
                    } else {
                        self.nav.backward = previous.backward;
                        self.nav.future_order = previous.future_order;
                        self.phase = Phase::History;
                    }
                    self.cursor = 0;
                }
            }
            // In order, the list alone tells what comes next: an image come in
            // between is not passed by, nor an earlier sorting followed.
            Phase::History if previous.future_order == Some(super::Order::Sequential) => {
                let shown = previous.history.get(previous.cursor);
                (self.nav.history).extend(
                    shown
                        .filter(|p| self.visible.position_of_path(p).is_some())
                        .cloned(),
                );
                self.phase = Phase::Pool;
                self.cursor = 0;
            }
            Phase::History => {
                if let Some(p) = previous.history.get(self.cursor) {
                    if self.visible.position_of_path(p).is_some() {
                        self.nav.history.push_back(p.clone());
                        if self.cursor <= previous.cursor {
                            self.before += 1;
                        }
                    }
                    self.cursor += 1;
                } else {
                    self.nav.cursor = self.before.saturating_sub(1);
                    self.phase = Phase::Pool;
                    self.cursor = 0;
                }
            }
            Phase::Pool => {
                if self.cursor < self.visible.len() {
                    let end = (self.cursor + self.filter_step).min(self.visible.len());
                    self.nav.remaining.extend(self.cursor..end);
                    self.nav.slots.extend(self.cursor..end);
                    self.cursor = end;
                } else {
                    self.nav.remaining_len = self.visible.len();
                    self.phase = Phase::Seen;
                    self.cursor = 0;
                    if !self.reset {
                        let mut shown: Vec<_> =
                            previous.seen.iter().map(|(p, c)| (*p, *c)).collect();
                        shown.sort_unstable();
                        self.shown = (shown, previous.files.clone());
                        self.phase = Phase::Carry;
                    }
                }
            }
            Phase::Carry => {
                // Only the images shown are looked for, not each image of the
                // list: a long list is ready in the frame it came in.
                let (shown, old) = &self.shown;
                let new = self.visible.files();
                let same = old.same(new);
                let end = (self.cursor + self.filter_step).min(shown.len());
                for &(was, cycle) in &shown[self.cursor..end] {
                    let was = was as usize;
                    let place = if same {
                        Some(was)
                    } else {
                        old.get(was).and_then(|path| {
                            // Images came or went before it: moved as much as
                            // the one before it, mostly.
                            let near = was.checked_add_signed(self.moved);
                            near.filter(|at| {
                                new.get(*at)
                                    .is_some_and(|p| p.as_os_str() == path.as_os_str())
                            })
                            .or_else(|| new.index_of(path))
                        })
                    };
                    let Some(at) = place else {
                        continue;
                    };
                    self.moved = at as isize - was as isize;
                    if self.visible.shows_place(at as u32) {
                        self.nav.seen.insert(at as u32, cycle);
                    }
                }
                self.cursor = end;
                if self.cursor == shown.len() {
                    self.shown = Default::default();
                    self.phase = Phase::Seen;
                    self.cursor = 0;
                }
            }
            Phase::Seen => {
                if self.cursor < self.visible.len() {
                    let end = (self.cursor + self.filter_step).min(self.visible.len());
                    for at in self.cursor..end {
                        if let Some(place) = self.visible.place_at(at) {
                            if self.nav.seen.get(&place) == Some(&self.nav.cycle) {
                                self.nav.remove_candidate(at);
                            }
                        }
                    }
                    self.cursor = end;
                } else {
                    self.phase = Phase::Done;
                }
            }
            Phase::Done => return true,
        }
        matches!(self.phase, Phase::Done)
    }
    pub fn finish(self) -> BuiltView {
        assert!(matches!(self.phase, Phase::Done));
        BuiltView {
            visible: self.visible,
            nav: self.nav,
            current: self.preferred,
            asked: self.asked,
            reset: self.reset,
        }
    }
}

/// Large obsolete maps/paths are freed by one worker, including cancelled builds.
/// Two queued and two pending objects, plus the active drop. Producers pause view
/// replacement/folder delivery when this allowance is full; never block the GUI.
pub struct Retire {
    tx: Sender<Box<dyn Send>>,
    pending: VecDeque<Box<dyn Send>>,
}
impl Retire {
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let (tx, rx) = bounded::<Box<dyn Send>>(2);
        std::thread::spawn(move || {
            while let Ok(item) = rx.recv() {
                drop(item);
                wake();
            }
        });
        Self {
            tx,
            pending: VecDeque::new(),
        }
    }
    pub fn pump(&mut self) {
        while let Some(item) = self.pending.pop_front() {
            match self.tx.try_send(item) {
                Ok(()) => {}
                Err(TrySendError::Full(item) | TrySendError::Disconnected(item)) => {
                    self.pending.push_front(item);
                    break;
                }
            }
        }
    }
    pub fn available(&self) -> bool {
        self.pending.len() < 2
    }
    pub fn retire(&mut self, item: impl Send + 'static) {
        assert!(self.available());
        self.retire_too(item);
    }
    /// For what arrives without waiting until there is room.
    pub fn retire_too(&mut self, item: impl Send + 'static) {
        self.pending.push_back(Box::new(item));
        self.pump();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_frame_without_input_builds_more_of_the_view() {
        assert_eq!(slice(true), (Duration::from_millis(2), 2048));
        assert_eq!(slice(false), (Duration::from_millis(8), 8192));
    }
    fn run(
        mut job: ViewBuild,
        files: &[PathBuf],
        photos: &Photos,
        previous: &Navigator,
    ) -> BuiltView {
        let files: Files = files.to_vec().into();
        let mut steps = 0;
        while !job.step(&files, photos, previous) {
            steps += 1;
            assert!(steps < files.len() * 5 + previous.history.len() + 20);
        }
        job.finish()
    }
    #[test]
    fn cooperative_filter_and_navigation_match_existing_retain_including_shuffle_history() {
        let paths: Vec<PathBuf> = (0..5000).map(|n| format!("photo-{n}.jpg").into()).collect();
        let visible: VisibleFiles = paths.clone().into();
        let mut nav = Navigator::default();
        nav.reset(&visible, Some(&paths[0]));
        let mut current = Some(paths[0].clone());
        for _ in 0..120 {
            current = nav.next(&visible, current.as_deref(), Order::Shuffle);
        }
        for _ in 0..9 {
            current = nav.previous(&visible, current.as_deref(), Order::Shuffle);
        }
        let mut photos = Photos::default();
        for (i, p) in paths.iter().enumerate() {
            photos.entry(p.clone()).or_default().favorite =
                i % 3 == 0 || Some(p) == current.as_ref();
        }
        let filter = Filter {
            favorite: true,
            ..Default::default()
        };
        let built = run(
            ViewBuild::new(filter.clone(), false, current.clone(), None),
            &paths,
            &photos,
            &nav,
        );
        let expected: VisibleFiles = paths
            .iter()
            .filter(|p| filter.matches(&photos[p.as_path()]))
            .cloned()
            .collect::<Vec<_>>()
            .into();
        nav.retain(&expected);
        assert_eq!(built.visible.all(), expected.all());
        assert_eq!(built.nav.history, nav.history);
        assert_eq!(built.nav.future_order, nav.future_order);
        assert!(built.nav.future.is_empty() && built.nav.past.is_empty());
        assert_eq!(built.nav.cursor, nav.cursor);
        assert_eq!(built.nav.seen_paths(), nav.seen_paths());
        assert_eq!(built.nav.remaining, nav.remaining);
        assert_eq!(built.nav.slots, nav.slots);
        assert_eq!(built.nav.remaining_len, nav.remaining_len);
        assert_eq!(built.current, current);
    }
    #[test]
    fn a_replaced_list_keeps_history_and_seen_marks_of_surviving_images() {
        let paths: Vec<PathBuf> = (0..50).map(|n| format!("{n:02}.jpg").into()).collect();
        let visible: VisibleFiles = paths.clone().into();
        let mut nav = Navigator::default();
        nav.reset(&visible, Some(&paths[0]));
        let mut current = Some(paths[0].clone());
        for _ in 0..10 {
            current = nav.next(&visible, current.as_deref(), Order::Shuffle);
        }
        let seen_before = nav.seen_paths();
        assert_eq!(seen_before.len(), 11);
        // Two shown images go (not the one on screen: that would start the
        // view over), a new one comes: another list.
        let mut shown: Vec<PathBuf> = seen_before
            .keys()
            .filter(|p| Some(*p) != current.as_ref())
            .cloned()
            .collect();
        shown.sort();
        let gone: Vec<PathBuf> = shown.into_iter().take(2).collect();
        let mut edited: Vec<PathBuf> = paths
            .iter()
            .filter(|p| !gone.contains(p))
            .cloned()
            .collect();
        edited.push("99.jpg".into());
        let built = run(
            ViewBuild::new(Filter::default(), false, current.clone(), None),
            &edited,
            &Photos::default(),
            &nav,
        );
        let seen_after = built.nav.seen_paths();
        assert_eq!(seen_after.len(), 9);
        for (path, cycle) in &seen_before {
            if gone.contains(path) {
                assert!(!seen_after.contains_key(path));
            } else {
                assert_eq!(seen_after.get(path), Some(cycle));
            }
        }
        assert!(built
            .nav
            .history
            .iter()
            .all(|p| !gone.contains(p) && edited.contains(p)));
        assert_eq!(
            built.nav.history.len(),
            nav.history.iter().filter(|p| !gone.contains(p)).count()
        );
    }
    #[test]
    fn in_order_an_image_come_in_between_is_next_also_after_browsing_back() {
        let names = |all: &[&str]| all.iter().map(PathBuf::from).collect::<Vec<_>>();
        let paths = names(&["1.jpg", "2.jpg", "3.jpg", "4.jpg"]);
        let visible: VisibleFiles = paths.clone().into();
        let mut nav = Navigator::default();
        nav.reset(&visible, Some(&paths[0]));
        let mut current = Some(paths[0].clone());
        for _ in 0..3 {
            current = nav.next(&visible, current.as_deref(), Order::Sequential);
        }
        for _ in 0..2 {
            current = nav.previous(&visible, current.as_deref(), Order::Sequential);
        }
        assert_eq!(current.as_ref(), Some(&paths[1]));
        // Images come before and after the one shown; then sorted the other
        // way round.
        let mut more = names(&["1.jpg", "1b.jpg", "2.jpg", "2b.jpg", "3.jpg", "4.jpg"]);
        for (next, previous) in [("2b.jpg", "1b.jpg"), ("1b.jpg", "2b.jpg")] {
            let build = ViewBuild::new(Filter::default(), false, current.clone(), None);
            let built = run(build, &more, &Photos::default(), &nav);
            let mut there = built.nav;
            assert_eq!(built.current, current);
            let ahead = there.prefetch(&built.visible, current.as_deref(), Order::Sequential, 1, 1);
            assert_eq!(ahead.len(), 2);
            let step = there.next(&built.visible, current.as_deref(), Order::Sequential);
            assert_eq!(step, Some(next.into()));
            assert!(ahead.contains(&step.unwrap()));
            nav = there;
            nav.previous(&built.visible, None, Order::Sequential);
            let step = nav.previous(&built.visible, current.as_deref(), Order::Sequential);
            assert_eq!(step, Some(previous.into()));
            nav.next(&built.visible, None, Order::Sequential);
            more.reverse();
        }
    }
    #[test]
    fn cancelled_filter_can_be_replaced_without_publishing_partial_or_stale_rows() {
        let paths: Vec<PathBuf> = (0..100_000).map(|n| format!("{n}.jpg").into()).collect();
        let mut photos = Photos::default();
        photos.entry(paths[99_999].clone()).or_default().elite = true;
        let nav = Navigator::default();
        let mut stale = ViewBuild::new(Filter::default(), true, None, None);
        let shared: Files = paths.clone().into();
        for _ in 0..17 {
            assert!(!stale.step(&shared, &photos, &nav));
        }
        let result = run(
            ViewBuild::new(
                Filter {
                    elite: true,
                    ..Default::default()
                },
                true,
                None,
                None,
            ),
            &paths,
            &photos,
            &nav,
        );
        assert_eq!(result.visible.all(), vec![paths[99_999].clone()]);
        assert_eq!(result.current, Some(paths[99_999].clone()));
        assert_eq!(result.nav.remaining_len, 0);
        drop(stale);
        // The new folder and an empty result cannot retain old indexes/history.
        let result = run(
            ViewBuild::new(
                Filter {
                    favorite: true,
                    ..Default::default()
                },
                true,
                None,
                None,
            ),
            &["other.jpg".into()],
            &Photos::default(),
            &result.nav,
        );
        assert!(result.visible.is_empty());
        assert!(result.current.is_none());
        assert!(result.nav.history.is_empty());
    }
    #[test]
    fn deleting_the_image_shown_keeps_the_shuffle_round() {
        let paths: Vec<PathBuf> = (0..30).map(|n| format!("{n:02}.jpg").into()).collect();
        let visible: VisibleFiles = paths.clone().into();
        let mut nav = Navigator::default();
        nav.reset(&visible, Some(&paths[0]));
        let mut current = Some(paths[0].clone());
        for _ in 0..12 {
            current = nav.next(&visible, current.as_deref(), Order::Shuffle);
        }
        let shown = nav.round_seen();
        assert_eq!(shown.len(), 13);
        // The image on screen is deleted.
        let gone = current.clone().unwrap();
        let rest: Vec<PathBuf> = paths.iter().filter(|p| **p != gone).cloned().collect();
        let at = visible.position_of_path(&gone);
        let built = run(
            ViewBuild::new(Filter::default(), false, current.clone(), at),
            &rest,
            &Photos::default(),
            &nav,
        );
        assert!(!built.reset);
        let mut kept = built.nav.round_seen();
        kept.sort();
        let mut expected: Vec<PathBuf> = shown.into_iter().filter(|p| *p != gone).collect();
        expected.sort();
        assert_eq!(
            kept, expected,
            "the round goes on without the deleted image"
        );
    }
    #[test]
    fn removed_current_uses_the_old_position_and_single_image_rollover_remains_live() {
        let paths = vec![PathBuf::from("a"), PathBuf::from("c")];
        let mut result = run(
            ViewBuild::new(Filter::default(), false, Some("b".into()), Some(1)),
            &paths,
            &Photos::default(),
            &Navigator::default(),
        );
        assert_eq!(result.current, Some("c".into()));
        // The image at its place is shown; browsing is not started over.
        assert!(!result.reset);
        assert_eq!(
            result.nav.previous(
                &result.visible,
                Some(std::path::Path::new("c")),
                Order::Sequential
            ),
            Some("a".into())
        );
        let paths = vec![PathBuf::from("one")];
        let mut result = run(
            ViewBuild::new(Filter::default(), true, None, None),
            &paths,
            &Photos::default(),
            &Navigator::default(),
        );
        for _ in 0..10 {
            assert_eq!(
                result.nav.next(
                    &result.visible,
                    Some(std::path::Path::new("one")),
                    Order::Shuffle
                ),
                Some("one".into())
            );
        }
    }
    #[test]
    fn reclamation_backpressure_never_blocks_the_producer() {
        use std::time::Duration;
        struct Block {
            wait: crossbeam_channel::Receiver<()>,
        }
        impl Drop for Block {
            fn drop(&mut self) {
                self.wait.recv().unwrap();
            }
        }
        let (release, wait) = bounded(1);
        let (woke, wake) = bounded(8);
        let mut retire = Retire::new(move || {
            let _ = woke.send(());
        });
        retire.retire(Block { wait });
        // A running destructor can block indefinitely; queued/pending admission is finite.
        for _ in 0..4 {
            if retire.available() {
                retire.retire(vec![0u8; 1024]);
            }
        }
        assert!(!retire.available());
        release.send(()).unwrap();
        wake.recv_timeout(Duration::from_secs(5)).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !retire.available() {
            retire.pump();
            assert!(std::time::Instant::now() < end);
            std::thread::yield_now();
        }
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;

    #[test]
    fn filtering_beside_the_records_in_path_order_matches_each_image_alone() {
        // A list not in path order, records for some images (and for images
        // not in the list), in folders that sort differently as text.
        let paths: Vec<PathBuf> = (0..997)
            .map(|n| PathBuf::from(format!("r/{}/{}.jpg", n % 7, (n * 389) % 997)))
            .chain([PathBuf::from("r/a b/x.jpg"), PathBuf::from("r/a/b/x.jpg")])
            .collect();
        let files: Files = paths.clone().into();
        let mut photos = Photos::default();
        for (n, path) in paths.iter().enumerate() {
            if n % 3 == 0 {
                let meta = photos.entry(path.clone()).or_default();
                meta.favorite = n % 2 == 0;
                meta.tags = [format!("k{}", n % 5)].into_iter().collect();
            }
        }
        photos
            .entry("q/not listed.jpg".into())
            .or_default()
            .favorite = true;
        photos.entry("r/zz.jpg".into()).or_default().favorite = true;
        let filters = [
            Filter::default(),
            Filter {
                favorite: true,
                ..Default::default()
            },
            Filter {
                tags: ["k2".to_string(), "k4".to_string()].into(),
                mode: FilterMode::Any,
                ..Default::default()
            },
            Filter {
                tags: ["k1".to_string()].into(),
                mode: FilterMode::Exclude,
                ..Default::default()
            },
        ];
        for filter in filters {
            let expected: Vec<PathBuf> = paths
                .iter()
                .filter(|p| filter.matches_path(p, photos.get(*p).unwrap_or(&PhotoMeta::default())))
                .cloned()
                .collect();
            for step in [1, 7, FILTER_STEP] {
                let mut build = ViewBuild::new(filter.clone(), true, None, None);
                build.filter_step = step;
                while !build.step(&files, &photos, &Navigator::default()) {}
                let built = build.finish();
                assert_eq!(built.visible.as_slice(), expected, "step {step}");
            }
        }
    }
    /// Whatever comes, goes or is sorted anew, each image shown in the round
    /// is still that, in any size of steps.
    #[test]
    fn the_round_goes_over_to_any_other_list() {
        use rand::{seq::SliceRandom, Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);
        for round in 0..400 {
            let n = rng.gen_range(0..40);
            let mut list: Vec<PathBuf> = (0..n).map(|k| format!("{k:02}.jpg").into()).collect();
            if rng.gen() {
                list.shuffle(&mut rng);
            }
            let old: Files = list.clone().into();
            let mut nav = Navigator {
                files: old.clone(),
                cycle: 3,
                ..Default::default()
            };
            for place in 0..n {
                if rng.gen() {
                    nav.seen.insert(place, rng.gen_range(1..4));
                }
            }
            list.retain(|_| rng.gen_ratio(9, 10));
            for new in 0..rng.gen_range(0..4) {
                let at = rng.gen_range(0..=list.len());
                list.insert(at, format!("new {new}.jpg").into());
            }
            if rng.gen_ratio(1, 4) {
                list.shuffle(&mut rng);
            }
            let mut photos = Photos::default();
            for p in &list {
                if rng.gen() {
                    photos.entry(p.clone()).or_default().favorite = true;
                }
            }
            let favorite = rng.gen();
            let filter = Filter {
                favorite,
                ..Default::default()
            };
            let mut job = ViewBuild::new(filter, false, None, None);
            job.filter_step = [1, 3, 256][round % 3];
            let same = rng.gen_ratio(1, 5);
            let files = if same { old } else { list.clone().into() };
            while !job.step(&files, &photos, &nav) {}
            let expected: HashMap<_, _> = (nav.seen_paths().into_iter())
                .filter(|(p, _)| files.contains(p))
                .filter(|(p, _)| !favorite || photos.contains_key(p.as_path()))
                .collect();
            let nav = job.finish().nav;
            assert_eq!(nav.seen_paths(), expected);
            let left = nav.slots.len() - expected.values().filter(|c| **c == 3).count();
            assert_eq!(nav.remaining_len, left);
        }
    }
}
