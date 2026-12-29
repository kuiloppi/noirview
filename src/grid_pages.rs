//! Random / Shuffle page order for the grid. Pages are remembered so Previous
//! goes back through what was seen; the next page is prepared one step ahead so
//! its thumbnails can be preloaded.
use crate::model::{Order, VisibleFiles, NOWHERE};
use rand::seq::SliceRandom;
use std::path::PathBuf;

const HISTORY: usize = 200;
/// The pages on each side whose images are not drawn to a page.
const NEAR_PAGES: usize = 5;

#[derive(Default)]
pub struct Pages {
    pages: Vec<Vec<PathBuf>>,
    cursor: usize,
    /// Shuffle: places in the list not shown yet in this round (numbers,
    /// not copied paths).
    left: Vec<u32>,
    key: Option<(usize, Option<PathBuf>, usize, Order)>,
    /// Pages dropped from the start of the history: the page number keeps
    /// counting after the history is full.
    dropped: usize,
    /// Moved on from the first page (since the last start over).
    stepped: bool,
}

impl Pages {
    /// Starts over when the order changes, or the list does (images added to
    /// it or gone from it are `follow`ed). With another page size the page
    /// shown keeps its first images.
    pub fn sync(&mut self, visible: &VisibleFiles, count: usize, order: Order) {
        let key = (visible.len(), visible.first(), count, order);
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let same_list = self
            .key
            .as_ref()
            .is_some_and(|k| (k.0, &k.1, k.3) == (key.0, &key.1, key.3));
        if same_list && !self.pages.is_empty() {
            self.resize(visible, count, order);
            self.key = Some(key);
        } else {
            *self = Self {
                key: Some(key),
                ..Default::default()
            };
        }
    }
    /// Images were added to the list or are gone from it (deleted, moved, a
    /// new file, a changed keyword in a filtered view): the pages stay, the
    /// ones shown now and next filled up again, and a Shuffle round goes on.
    pub fn follow(&mut self, old: &VisibleFiles, new: &VisibleFiles) {
        let Some((_, _, count, order)) = self.key else {
            return;
        };
        if new.is_empty() || self.pages.is_empty() {
            *self = Self::default();
            return;
        }
        if order == Order::Shuffle {
            // Places in the list as it is now.
            let now = old.positions_in(new);
            let mut known = vec![false; new.len()];
            for p in now.iter().filter(|p| **p != NOWHERE) {
                known[*p as usize] = true;
            }
            self.left.retain_mut(|p| {
                *p = now.get(*p as usize).copied().unwrap_or(NOWHERE);
                *p != NOWHERE
            });
            let before = self.left.len();
            let come = (0..new.len() as u32).filter(|p| !known[*p as usize]);
            self.left.extend(come);
            if self.left.len() > before {
                self.left.shuffle(&mut rand::thread_rng());
            }
        }
        let sizes: Vec<usize> = self.pages.iter().map(Vec::len).collect();
        for page in &mut self.pages {
            page.retain(|p| new.position_of_path(p).is_some());
        }
        for at in [self.cursor, self.cursor + 1] {
            // One with nothing left goes; the next takes its place.
            if self.pages.get(at).is_some_and(|page| !page.is_empty()) {
                self.fill(new, order, at, sizes[at]);
            }
        }
        let cursor = self.cursor;
        let gone = (0..cursor.min(self.pages.len()))
            .filter(|at| self.pages[*at].is_empty())
            .count();
        self.cursor -= gone;
        self.dropped += gone;
        self.pages.retain(|page| !page.is_empty());
        self.key = Some((new.len(), new.first(), count, order));
    }
    /// Pages of `count` images: the one shown keeps its first images, and
    /// more come after them.
    fn resize(&mut self, visible: &VisibleFiles, count: usize, order: Order) {
        // The last page is the prepared one, never on screen.
        let prepared = self.pages.len() - 1;
        for (at, page) in self.pages.iter_mut().enumerate() {
            let cut = page.split_off(count.min(page.len()));
            if at == prepared && at > self.cursor && order == Order::Shuffle {
                self.left.extend(
                    cut.iter()
                        .rev()
                        .filter_map(|p| visible.position_of_path(p))
                        .map(|p| p as u32),
                );
            }
        }
        for at in [self.cursor, self.cursor + 1] {
            self.fill(visible, order, at, count);
        }
    }
    /// Draws more images to a page, up to `count`.
    fn fill(&mut self, visible: &VisibleFiles, order: Order, at: usize, count: usize) {
        let Some(page) = self.pages.get_mut(at) else {
            return;
        };
        let page = std::mem::take(page);
        self.pages[at] = self.draw(visible, count, order, page, at);
    }
    /// The images (places in the list) of the pages beside page `at`, the
    /// nearest page's first: those are not drawn to it while others are left.
    /// An image on two pages in a row looks chosen, marked or moved on both.
    /// At most half of the list, except for the pages right beside.
    fn beside(&self, visible: &VisibleFiles, at: usize) -> Vec<usize> {
        let mut near = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for step in 1..=NEAR_PAGES {
            if step > 1 && near.len() >= visible.len() / 2 {
                break;
            }
            for page in [at.checked_sub(step), at.checked_add(step)]
                .into_iter()
                .flatten()
                .filter_map(|at| self.pages.get(at))
            {
                let mut places: Vec<usize> = page
                    .iter()
                    .filter_map(|p| visible.position_of_path(p))
                    .filter(|p| seen.insert(*p))
                    .collect();
                places.shuffle(&mut rand::thread_rng());
                near.append(&mut places);
            }
        }
        near
    }
    /// Page `at` with `count` images: those of `page`, and new ones after
    /// them.
    fn draw(
        &mut self,
        visible: &VisibleFiles,
        count: usize,
        order: Order,
        mut page: Vec<PathBuf>,
        at: usize,
    ) -> Vec<PathBuf> {
        let mut rng = rand::thread_rng();
        let missing = count.min(visible.len()).saturating_sub(page.len());
        if missing == 0 {
            return page;
        }
        let mut on_page: std::collections::HashSet<usize> = page
            .iter()
            .filter_map(|p| visible.position_of_path(p))
            .collect();
        let mut new: Vec<usize> = Vec::with_capacity(missing);
        match order {
            Order::Shuffle => {
                while new.len() < missing {
                    // From the end; what the page already has waits.
                    let next = self
                        .left
                        .iter()
                        .rposition(|p| !on_page.contains(&(*p as usize)));
                    let Some(at) = next else {
                        // A new round must not repeat images already on this
                        // page; those of the pages just seen come last.
                        let near = self.beside(visible, at);
                        let last: std::collections::HashSet<usize> = near.iter().copied().collect();
                        let mut rest: Vec<u32> = (0..visible.len())
                            .filter(|p| !on_page.contains(p) && !last.contains(p))
                            .map(|p| p as u32)
                            .collect();
                        rest.shuffle(&mut rng);
                        self.left = (near.into_iter())
                            .filter(|p| !on_page.contains(p))
                            .map(|p| p as u32)
                            .chain(rest)
                            .collect();
                        if self.left.is_empty() {
                            break;
                        }
                        continue;
                    };
                    let place = self.left.remove(at) as usize;
                    on_page.insert(place);
                    new.push(place);
                }
            }
            _ => {
                let near = self.beside(visible, at);
                let avoid: std::collections::HashSet<usize> =
                    near.iter().chain(&on_page).copied().collect();
                let ask = (missing + avoid.len()).min(visible.len());
                new.extend(
                    rand::seq::index::sample(&mut rng, visible.len(), ask)
                        .into_iter()
                        .filter(|p| !avoid.contains(p))
                        .take(missing),
                );
                // Too few others (a short list): the farthest page's first.
                let more = missing - new.len();
                new.extend(
                    (near.into_iter().rev())
                        .filter(|p| !on_page.contains(p))
                        .take(more),
                );
            }
        }
        page.extend(new.into_iter().filter_map(|place| visible.path_at(place)));
        page
    }
    fn ensure(&mut self, visible: &VisibleFiles, count: usize, order: Order) {
        while self.pages.len() < self.cursor + 2 && !visible.is_empty() {
            let page = self.draw(visible, count, order, Vec::new(), self.pages.len());
            self.pages.push(page);
        }
        if self.pages.len() > HISTORY {
            let drop = self.pages.len() - HISTORY;
            self.pages.drain(..drop);
            self.cursor = self.cursor.saturating_sub(drop);
            self.dropped += drop;
        }
    }
    /// The page on screen and the prepared next one.
    pub fn current(
        &mut self,
        visible: &VisibleFiles,
        count: usize,
        order: Order,
    ) -> (Vec<PathBuf>, Vec<PathBuf>) {
        self.ensure(visible, count, order);
        (
            self.pages.get(self.cursor).cloned().unwrap_or_default(),
            self.pages.get(self.cursor + 1).cloned().unwrap_or_default(),
        )
    }
    /// Shows the in-order page with the image at `position` next (unless
    /// the page on screen has it): Show in the move history, an image
    /// brought back. Shuffle does not draw its images again this round.
    pub fn show_with(
        &mut self,
        visible: &VisibleFiles,
        count: usize,
        order: Order,
        position: usize,
    ) {
        let Some(path) = visible.path_at(position) else {
            return;
        };
        self.ensure(visible, count, order);
        if self.shows(&path) {
            return;
        }
        let count = count.max(1);
        let start = position / count * count;
        let page = (start..(start + count).min(visible.len()))
            .filter_map(|p| visible.path_at(p))
            .collect();
        self.put(visible, count, order, page);
    }
    /// Shows these images as a page again (the Back button), those still in
    /// the list.
    pub fn show_page(
        &mut self,
        visible: &VisibleFiles,
        count: usize,
        order: Order,
        page: &[PathBuf],
    ) {
        let page: Vec<PathBuf> = page
            .iter()
            .filter(|p| visible.position_of_path(p).is_some())
            .cloned()
            .collect();
        if page.is_empty() {
            return;
        }
        self.ensure(visible, count, order);
        if self.pages.get(self.cursor) == Some(&page) {
            return;
        }
        self.put(visible, count, order, page);
    }
    /// A chosen page on screen: next after the page shown, or in place of
    /// the first page when the pages have just started over (it was not
    /// looked at, so Previous does not show it).
    fn put(&mut self, visible: &VisibleFiles, count: usize, order: Order, page: Vec<PathBuf>) {
        let places = |pages: &[PathBuf]| -> Vec<u32> {
            pages
                .iter()
                .filter_map(|p| visible.position_of_path(p))
                .map(|p| p as u32)
                .collect()
        };
        let new = places(&page);
        if order == Order::Shuffle {
            self.left.retain(|p| !new.contains(p));
            // The prepared next page (the last one, never on screen) was
            // drawn before: its images go back to come next, without those
            // of the chosen page, so no page repeats them in this round.
            if self.pages.len() > self.cursor + 1 {
                if let Some(prepared) = self.pages.pop() {
                    for p in places(&prepared).into_iter().rev() {
                        if !new.contains(&p) {
                            self.left.push(p);
                        }
                    }
                }
            }
        } else {
            // Drawn beside another page: drawn again beside this one.
            self.pages.truncate(self.cursor + 1);
        }
        if !self.stepped && self.cursor == 0 && !self.pages.is_empty() {
            let old = std::mem::replace(&mut self.pages[0], page);
            if order == Order::Shuffle {
                // Not looked at: its images come later in the round.
                for p in places(&old) {
                    if !new.contains(&p) && !self.left.contains(&p) {
                        self.left.insert(0, p);
                    }
                }
            }
        } else {
            let at = (self.cursor + 1).min(self.pages.len());
            self.pages.insert(at, page);
            self.cursor = at;
            self.stepped = true;
        }
        self.ensure(visible, count, order);
    }
    /// The page on screen.
    pub fn page(&self) -> Vec<PathBuf> {
        self.pages.get(self.cursor).cloned().unwrap_or_default()
    }
    /// Whether the page on screen has `path`.
    pub fn shows(&self, path: &std::path::Path) -> bool {
        self.pages
            .get(self.cursor)
            .is_some_and(|p| p.iter().any(|q| q == path))
    }
    /// Whether the page on screen is `page` (its images still listed).
    pub fn shows_page(&self, visible: &VisibleFiles, page: &[PathBuf]) -> bool {
        let page: Vec<PathBuf> = page
            .iter()
            .filter(|p| visible.position_of_path(p).is_some())
            .cloned()
            .collect();
        self.pages.get(self.cursor) == Some(&page)
    }
    pub fn step(&mut self, next: bool) {
        self.stepped = true;
        if next {
            self.cursor += 1;
        } else {
            self.cursor = self.cursor.saturating_sub(1);
        }
    }
    pub fn number(&self) -> usize {
        self.dropped + self.cursor + 1
    }
    pub fn at_start(&self) -> bool {
        self.cursor == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_page_with_a_chosen_image_is_shown_in_random_orders() {
        let v = files(100);
        for order in [Order::Random, Order::Shuffle] {
            let mut p = Pages::default();
            p.sync(&v, 10, order);
            let _ = p.current(&v, 10, order);
            // Pages just started over: the page with the image is the first
            // (nothing before it to go back to).
            let wanted = 55;
            p.show_with(&v, 10, order, wanted);
            assert!(p.shows(Path::new("55")));
            p.step(false);
            assert!(p.shows(Path::new("55")), "{order:?}");
            assert_eq!(p.number(), 1);
            if order == Order::Shuffle {
                // The first page drawn was not looked at: all others still
                // come in this round.
                let mut later = HashSet::new();
                for _ in 0..9 {
                    p.step(true);
                    later.extend(p.current(&v, 10, order).0);
                }
                assert_eq!(later.len(), 90);
                assert!(!later.contains(Path::new("55")));
            }
            let mut p = Pages::default();
            p.sync(&v, 10, order);
            let _ = p.current(&v, 10, order);
            p.step(true);
            let (first, _) = p.current(&v, 10, order);
            let wanted = (0..100)
                .find(|i| !first.contains(&PathBuf::from(format!("{i}"))))
                .unwrap();
            p.show_with(&v, 10, order, wanted);
            let (page, next) = p.current(&v, 10, order);
            assert!(
                page.contains(&PathBuf::from(format!("{wanted}"))),
                "{order:?}"
            );
            assert_eq!(page.len(), 10);
            assert!(!next.is_empty());
            // Previous goes back to the page shown before.
            p.step(false);
            assert_eq!(p.current(&v, 10, order).0, first);
            // Already on screen: nothing changes.
            let shown = first[0].to_string_lossy().parse::<usize>().unwrap();
            p.show_with(&v, 10, order, shown);
            assert_eq!(p.current(&v, 10, order).0, first);
        }
    }
    #[test]
    fn shuffle_does_not_repeat_the_chosen_page_on_the_prepared_next_page() {
        // The next page is drawn ahead (for preloading), so it was often
        // drawn with images of the page Show then brought: they came twice
        // in the round.
        let v = files(100);
        let order = Order::Shuffle;
        for round in 0..100 {
            // In place of the first page, and after the page shown.
            for stepped in [false, true] {
                let mut p = Pages::default();
                p.sync(&v, 10, order);
                let (first, _) = p.current(&v, 10, order);
                if stepped {
                    p.step(true);
                }
                let (before, prepared) = p.current(&v, 10, order);
                let wanted = (0..100)
                    .find(|i| !before.contains(&PathBuf::from(format!("{i}"))))
                    .unwrap();
                p.show_with(&v, 10, order, wanted);
                let (chosen, next) = p.current(&v, 10, order);
                assert!(chosen.contains(&PathBuf::from(format!("{wanted}"))));
                assert_eq!(next.len(), 10);
                assert!(
                    next.iter().all(|q| !chosen.contains(q)),
                    "round {round}, stepped {stepped}"
                );
                // What was prepared still comes next, less the chosen images.
                let kept: Vec<&PathBuf> = prepared.iter().filter(|q| !chosen.contains(q)).collect();
                assert_eq!(&next.iter().take(kept.len()).collect::<Vec<_>>(), &kept);
                // The rest of the round: every image once (the page the
                // chosen one replaced, not looked at, included).
                let mut seen: HashSet<PathBuf> = chosen.iter().cloned().collect();
                if stepped {
                    seen.extend(first.iter().cloned());
                    seen.extend(before.iter().cloned());
                }
                let mut count = seen.len();
                while count < 100 {
                    p.step(true);
                    let (page, _) = p.current(&v, 10, order);
                    for q in page {
                        assert!(seen.insert(q.clone()), "{q:?} twice, round {round}");
                        count += 1;
                        if count == 100 {
                            break;
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn the_page_number_keeps_counting_past_the_history() {
        let v = files(670);
        let mut p = Pages::default();
        p.sync(&v, 10, Order::Shuffle);
        for _ in 0..(3 * 67 + 5) {
            let _ = p.current(&v, 10, Order::Shuffle);
            p.step(true);
        }
        let _ = p.current(&v, 10, Order::Shuffle);
        assert_eq!(p.number(), 3 * 67 + 6);
        // Shown round by round: 6 / 67 on the fourth round.
        assert_eq!((p.number() - 1) % 67 + 1, 6);
    }
    use std::collections::HashSet;
    use std::path::Path;

    #[test]
    fn a_page_shown_again_returns_with_the_images_still_there() {
        let v = files(100);
        for order in [Order::Random, Order::Shuffle] {
            let mut p = Pages::default();
            p.sync(&v, 10, order);
            let _ = p.current(&v, 10, order);
            let page: Vec<PathBuf> = ["7", "gone", "42", "3"].iter().map(PathBuf::from).collect();
            p.show_page(&v, 10, order, &page);
            let (now, next) = p.current(&v, 10, order);
            assert_eq!(now, ["7", "42", "3"].map(PathBuf::from).to_vec());
            assert!(!next.is_empty());
            assert_eq!(p.number(), 1, "{order:?}");
        }
    }

    fn files(n: usize) -> VisibleFiles {
        (0..n)
            .map(|i| PathBuf::from(format!("{i}")))
            .collect::<Vec<_>>()
            .into()
    }

    #[test]
    fn shuffle_shows_every_image_once_per_round_and_previous_returns() {
        let v = files(10);
        let mut p = Pages::default();
        p.sync(&v, 4, Order::Shuffle);
        let mut seen = Vec::new();
        let (first, _) = p.current(&v, 4, Order::Shuffle);
        seen.extend(first.clone());
        p.step(true);
        let (second, prepared) = p.current(&v, 4, Order::Shuffle);
        seen.extend(second.clone());
        p.step(true);
        let (third, _) = p.current(&v, 4, Order::Shuffle);
        assert_eq!(third, prepared, "next page was prepared ahead");
        // First 8 images of the round are distinct.
        assert_eq!(seen.iter().collect::<HashSet<_>>().len(), 8);
        assert!(third.iter().collect::<HashSet<_>>().len() == 4);
        p.step(false);
        assert_eq!(p.current(&v, 4, Order::Shuffle).0, second);
        p.step(false);
        p.step(false);
        assert!(p.at_start());
        assert_eq!(p.current(&v, 4, Order::Shuffle).0, first);
    }

    #[test]
    fn a_random_page_has_none_of_the_images_of_the_pages_beside_it() {
        // An image on two pages in a row was seen as chosen on both when one
        // of them was selected.
        for order in [Order::Random, Order::Shuffle] {
            for (images, count) in [(40, 10), (25, 12), (100, 10), (13, 6)] {
                let v = files(images);
                let mut p = Pages::default();
                p.sync(&v, count, order);
                let (mut before, _) = p.current(&v, count, order);
                for step in 0..60 {
                    if step % 9 == 8 {
                        // A page brought by Show, too.
                        let chosen = (step * 7) % images;
                        p.show_with(&v, count, order, chosen);
                    } else {
                        p.step(true);
                    }
                    let (now, next) = p.current(&v, count, order);
                    for (a, b) in [(&before, &now), (&now, &next)] {
                        let both = a.iter().filter(|q| b.contains(q)).count();
                        if step % 9 != 8 || std::ptr::eq(a, &now) {
                            assert_eq!(both, 0, "{order:?} {images}/{count} at {step}");
                        }
                    }
                    before = now;
                }
            }
            // Fewer images than two pages: as few again as can be.
            let v = files(15);
            let mut p = Pages::default();
            p.sync(&v, 10, order);
            for _ in 0..30 {
                let (now, next) = p.current(&v, 10, order);
                assert_eq!(next.iter().collect::<HashSet<_>>().len(), 10);
                let both = now.iter().filter(|q| next.contains(q)).count();
                assert_eq!(both, 5, "{order:?}");
                p.step(true);
            }
        }
    }
    #[test]
    fn random_pages_are_distinct_within_a_page_and_keep_it_at_another_size() {
        let v = files(30);
        let mut p = Pages::default();
        p.sync(&v, 12, Order::Random);
        let (page, _) = p.current(&v, 12, Order::Random);
        assert_eq!(page.iter().collect::<HashSet<_>>().len(), 12);
        p.step(true);
        assert_eq!(p.number(), 2);
        let (page, _) = p.current(&v, 12, Order::Random);
        p.sync(&v, 6, Order::Random);
        assert_eq!(p.number(), 2);
        let (fewer, next) = p.current(&v, 6, Order::Random);
        assert_eq!((fewer.as_slice(), next.len()), (&page[..6], 6));
        p.sync(&v, 20, Order::Random);
        let (more, _) = p.current(&v, 20, Order::Random);
        assert_eq!(&more[..6], &page[..6]);
        assert_eq!(more.iter().collect::<HashSet<_>>().len(), 20);
        // Another list: from the beginning.
        let small = files(3);
        p.sync(&small, 6, Order::Random);
        assert_eq!(p.number(), 1);
        assert_eq!(p.current(&small, 6, Order::Random).0.len(), 3);
    }
    #[test]
    fn images_added_or_removed_leave_the_random_pages_in_place() {
        let list = |names: &[usize]| -> VisibleFiles {
            names
                .iter()
                .map(|i| PathBuf::from(format!("{i}")))
                .collect::<Vec<_>>()
                .into()
        };
        for order in [Order::Random, Order::Shuffle] {
            let old = files(100);
            let mut p = Pages::default();
            p.sync(&old, 10, order);
            let (first, _) = p.current(&old, 10, order);
            p.step(true);
            let _ = p.current(&old, 10, order);
            p.step(true);
            let (shown, prepared) = p.current(&old, 10, order);
            // A new image at the start of the list, and one of those shown
            // deleted.
            let gone: usize = shown[4].to_string_lossy().parse().unwrap();
            let names: Vec<usize> = std::iter::once(1000)
                .chain((0..100).filter(|i| *i != gone))
                .collect();
            let new = list(&names);
            p.follow(&old, &new);
            p.sync(&new, 10, order);
            assert_eq!(p.number(), 3, "{order:?}");
            let (now, next) = p.current(&new, 10, order);
            let kept: Vec<_> = shown.iter().filter(|p| **p != shown[4]).cloned().collect();
            assert_eq!(&now[..9], kept.as_slice());
            // Filled up again.
            assert_eq!(now.iter().collect::<HashSet<_>>().len(), 10);
            if !prepared.contains(&shown[4]) {
                assert_eq!(next, prepared);
            }
            p.step(false);
            p.step(false);
            let back = p.current(&new, 10, order).0;
            assert!(back.iter().all(|p| first.contains(p)));
            if order == Order::Shuffle {
                // The rest of the round: every image once, the new one too.
                let mut seen = HashSet::new();
                for _ in 0..10 {
                    seen.extend(p.current(&new, 10, order).0);
                    p.step(true);
                }
                assert_eq!(seen.len(), 100);
                assert!(seen.contains(Path::new("1000")));
            }
        }
    }
    #[test]
    fn a_page_emptied_by_a_move_gives_way_to_the_next() {
        let old = files(40);
        let mut p = Pages::default();
        p.sync(&old, 10, Order::Shuffle);
        let _ = p.current(&old, 10, Order::Shuffle);
        p.step(true);
        let (shown, prepared) = p.current(&old, 10, Order::Shuffle);
        let new: VisibleFiles = old
            .iter()
            .filter(|p| !shown.contains(p))
            .cloned()
            .collect::<Vec<_>>()
            .into();
        p.follow(&old, &new);
        p.sync(&new, 10, Order::Shuffle);
        assert_eq!(p.current(&new, 10, Order::Shuffle).0, prepared);
        assert_eq!(p.number(), 2);
        // Nothing left: from the beginning.
        p.follow(&new, &files(0));
        assert_eq!(p.number(), 1);
    }
}
