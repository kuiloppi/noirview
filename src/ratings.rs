//! Favorite and Elite in the images themselves, as the rating other programs
//! use (`xmp:Rating`: 4 Favorite, 5 Elite, 0 taken off), besides the library.
//!
//! The library remembers which mark each image was last known to carry
//! (`KnownRatings`). That tells an image changed by another program (its
//! rating wins) from a mark changed here and not written yet (the mark wins).
use crate::model::{Library, PhotoMeta, Photos};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Mark {
    Favorite,
    Elite,
}
impl Mark {
    pub fn of(meta: &PhotoMeta) -> Option<Self> {
        Self::new(meta.favorite, meta.elite)
    }
    pub fn new(favorite: bool, elite: bool) -> Option<Self> {
        if elite {
            Some(Self::Elite)
        } else {
            favorite.then_some(Self::Favorite)
        }
    }
    pub fn rating(self) -> i8 {
        match self {
            Self::Favorite => 4,
            Self::Elite => 5,
        }
    }
    pub fn from_rating(rating: i8) -> Option<Self> {
        match rating {
            4 => Some(Self::Favorite),
            5 => Some(Self::Elite),
            _ => None,
        }
    }
}

/// The mark each image's own rating was last known to say (images without
/// one are not listed). Changes are recorded for the next save.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KnownRatings {
    records: BTreeMap<PathBuf, Mark>,
    #[serde(skip)]
    changed: BTreeSet<PathBuf>,
}
impl KnownRatings {
    pub fn get(&self, path: &Path) -> Option<Mark> {
        self.records.get(path).copied()
    }
    pub fn iter(&self) -> impl Iterator<Item = (&PathBuf, &Mark)> {
        self.records.iter()
    }
    pub fn set(&mut self, path: &Path, mark: Option<Mark>) {
        if self.get(path) == mark {
            return;
        }
        self.changed.insert(path.into());
        match mark {
            Some(mark) => self.records.insert(path.into(), mark),
            None => self.records.remove(path),
        };
    }
    /// What the images say does not depend on which library is in use: after
    /// a backup is restored, what was known just before it still holds.
    pub fn take_over(&mut self, before: Self) {
        let gone: Vec<PathBuf> = (self.records.keys())
            .filter(|p| !before.records.contains_key(*p))
            .cloned()
            .collect();
        for path in gone {
            self.set(&path, None);
        }
        for (path, mark) in before.records {
            self.set(&path, Some(mark));
        }
    }
    /// As they are `saved`, but for those changed here since. Returns the
    /// images that were known to say something else.
    pub fn follow(&mut self, mut saved: Self) -> Vec<PathBuf> {
        for path in &self.changed {
            match self.records.get(path) {
                Some(mark) => saved.records.insert(path.clone(), *mark),
                None => saved.records.remove(path),
            };
        }
        let other =
            crate::model::differences(&self.records, &saved.records, |here, there| here == there);
        self.records = saved.records;
        other
    }
    pub fn clear_changes(&mut self) {
        self.changed.clear();
    }
    pub fn take_changes(&mut self) -> BTreeMap<PathBuf, Option<Mark>> {
        std::mem::take(&mut self.changed)
            .into_iter()
            .map(|p| {
                let mark = self.get(&p);
                (p, mark)
            })
            .collect()
    }
}

impl Library {
    /// The mark `path` has in the library.
    pub fn mark(&self, path: &Path) -> Option<Mark> {
        self.photos.get(path).and_then(Mark::of)
    }
    pub fn set_mark(&mut self, path: &Path, mark: Option<Mark>) {
        if mark.is_none() && self.mark(path).is_some() {
            self.photos.taken_off.insert(path.into());
        }
        let meta = self.photos.entry(path.into()).or_default();
        meta.favorite = mark.is_some();
        meta.elite = mark == Some(Mark::Elite);
    }
    /// The marks as they are `saved` (another window saves them), but for
    /// those changed here since. Returns whether any differs, and the images
    /// to read again: what the library says of them is not what was read here
    /// (it may be older).
    pub fn follow_marks(&mut self, saved: Library) -> (bool, Vec<PathBuf>) {
        let (differs, newer) = self.photos.follow(saved.photos);
        // A mark noted here for the image's file (`keep_marks_by_path`), and
        // changed by the other window since.
        let photos = &self.photos;
        self.tracked_marks.follow(saved.tracked_marks, |record| {
            !photos.is_changed(&record.path)
                && photos.get(&record.path).and_then(Mark::of) != record.mark()
        });
        for path in newer {
            self.ratings.changed.remove(&path);
        }
        // A mark changed here goes with what the image was known to say then:
        // it may say what the other window has made of it, and tells when read.
        let mut again = Vec::new();
        for path in self.photos.changed() {
            if self.ratings.get(path) != saved.ratings.get(path)
                && self.ratings.changed.insert(path.clone())
            {
                again.push(path.clone());
            }
        }
        again.extend(self.ratings.follow(saved.ratings));
        (differs, again)
    }
    /// `path` was read, with this rating of its own (none: it has none).
    /// Returns whether its Favorite/Elite changed.
    ///
    /// A rating of 4 or 5 the image did not have before, or 0–3 in place of
    /// one, came from another program: it wins. An image without any rating
    /// takes nothing away (an editor may have left the metadata out).
    pub fn rating_read(&mut self, path: &Path, rating: Option<i8>) -> bool {
        let known = self.ratings.get(path);
        let read = rating.and_then(Mark::from_rating);
        if read.is_none() && known.is_none() {
            return false;
        }
        let mark = self.mark(path);
        self.ratings.set(path, read);
        if read == mark || read == known || rating.is_none() {
            return false;
        }
        self.set_mark(path, read);
        true
    }
    /// Images found at another place carry the marks they had: `from`, `to`.
    /// What was read of one at its new place is newer. `left`: places whose
    /// images have lost their marks.
    pub fn ratings_follow(&mut self, moved: &[(PathBuf, PathBuf)], left: &[PathBuf]) {
        for path in left {
            self.ratings.set(path, None);
        }
        let known: Vec<_> = (moved.iter())
            .filter_map(|(from, to)| Some((from, to, self.ratings.get(from)?)))
            .collect();
        for (from, ..) in &known {
            self.ratings.set(from, None);
        }
        for (_, to, mark) in known {
            if self.ratings.get(to).is_none() {
                self.ratings.set(to, Some(mark));
            }
        }
    }
    pub fn marks_not_in_images(&self) -> Vec<PathBuf> {
        not_in_images(&self.photos, &self.ratings)
    }
}
/// The images whose Favorite/Elite is not in the image (or still is, though
/// taken off here).
pub fn not_in_images(photos: &Photos, ratings: &KnownRatings) -> Vec<PathBuf> {
    let marked = (photos.iter())
        .filter_map(|(path, meta)| Some((path, Mark::of(meta)?)))
        .filter(|(path, mark)| ratings.get(path) != Some(*mark))
        .map(|(path, _)| path.clone());
    let taken_off = (ratings.iter())
        .filter(|(path, _)| photos.get(*path).and_then(Mark::of).is_none())
        .map(|(path, _)| path.clone());
    marked.chain(taken_off).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn library(mark: Option<Mark>, known: Option<Mark>) -> Library {
        let mut lib = Library::default();
        if mark.is_some() {
            lib.set_mark(Path::new("a.png"), mark);
        }
        lib.ratings.set(Path::new("a.png"), known);
        lib
    }
    #[test]
    fn a_rating_from_another_program_wins_and_a_mark_not_written_yet_stays() {
        use Mark::*;
        let path = Path::new("a.png");
        // (mark here, known in the image, rating read) -> mark, known after.
        for (mark, known, read, expected, known_after) in [
            // Nothing anywhere; ratings that are no mark.
            (None, None, None, None, None),
            (None, None, Some(3), None, None),
            (Some(Favorite), None, Some(3), Some(Favorite), None),
            // Marked before marks went to the images.
            (Some(Elite), None, None, Some(Elite), None),
            (Some(Elite), None, Some(0), Some(Elite), None),
            // Rated by another program.
            (None, None, Some(4), Some(Favorite), Some(Favorite)),
            (None, None, Some(5), Some(Elite), Some(Elite)),
            (Some(Favorite), None, Some(5), Some(Elite), Some(Elite)),
            (
                Some(Elite),
                Some(Elite),
                Some(4),
                Some(Favorite),
                Some(Favorite),
            ),
            (Some(Elite), Some(Elite), Some(0), None, None),
            (Some(Favorite), Some(Favorite), Some(2), None, None),
            // Changed here, not written yet (or it could not be).
            (
                Some(Elite),
                Some(Favorite),
                Some(4),
                Some(Elite),
                Some(Favorite),
            ),
            (None, Some(Elite), Some(5), None, Some(Elite)),
            // The same on both sides.
            (Some(Elite), None, Some(5), Some(Elite), Some(Elite)),
            // An editor left the metadata out.
            (Some(Elite), Some(Elite), None, Some(Elite), None),
        ] {
            let mut lib = library(mark, known);
            let changed = lib.rating_read(path, read);
            let case = format!("{mark:?} {known:?} {read:?}");
            assert_eq!(lib.mark(path), expected, "{case}");
            assert_eq!(lib.ratings.get(path), known_after, "{case}");
            assert_eq!(changed, mark != expected, "{case}");
        }
    }
    #[test]
    fn images_known_to_say_something_else_than_the_library_are_read_again() {
        use Mark::*;
        let path = Path::new("a.png");
        let mut lib = library(Some(Elite), Some(Elite));
        lib.photos.clear_changes();
        lib.ratings.clear_changes();
        // (An older reading, of a window that has not seen the image since.)
        let older = library(Some(Favorite), Some(Favorite));
        assert_eq!(lib.follow_marks(older.clone()), (true, vec![path.into()]));
        assert!(lib.rating_read(path, Some(5)));
        assert_eq!(lib.mark(path), Some(Elite));
        // Changed here now: kept.
        assert_eq!(lib.follow_marks(older), (false, vec![]));
        assert_eq!(lib.mark(path), Some(Elite));
    }
    #[test]
    fn marks_missing_from_the_images_are_found_both_ways() {
        let mut lib = Library::default();
        let p = |n: &str| PathBuf::from(n);
        lib.set_mark(&p("saved"), Some(Mark::Elite));
        lib.ratings.set(&p("saved"), Some(Mark::Elite));
        lib.set_mark(&p("other"), Some(Mark::Elite));
        lib.ratings.set(&p("other"), Some(Mark::Favorite));
        lib.set_mark(&p("never"), Some(Mark::Favorite));
        lib.ratings.set(&p("taken off"), Some(Mark::Favorite));
        assert_eq!(
            lib.marks_not_in_images(),
            [p("never"), p("other"), p("taken off")]
        );
    }
    #[test]
    fn what_the_images_say_outlives_a_restored_library() {
        let mut restored = library(None, Some(Mark::Elite));
        restored.ratings.clear_changes();
        let mut now = KnownRatings::default();
        now.set(Path::new("b.png"), Some(Mark::Favorite));
        restored.ratings.take_over(now);
        assert_eq!(restored.ratings.get(Path::new("a.png")), None);
        let changes = restored.ratings.take_changes();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[Path::new("b.png")], Some(Mark::Favorite));
    }
}
