#[cfg(test)]
mod scale_bench;
pub(crate) mod view_build;
use crate::ratings::Mark;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet, HashMap, VecDeque},
    ops::Deref,
    path::{Path, PathBuf},
};
pub use view_build::{slice as view_slice, Retire, ViewBuild};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Order {
    #[default]
    Sequential,
    Random,
    Shuffle,
}
impl Order {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sequential => "In order",
            Self::Random => "Random",
            Self::Shuffle => "Shuffle (no repeats)",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayMode {
    Fit,
    Fill,
    ShrinkOnly,
}
impl DisplayMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit whole image",
            Self::Fill => "Fill window (crop)",
            Self::ShrinkOnly => "Shrink only",
        }
    }
}
/// Standard decodes what is on screen and its neighbours. Aggressive also
/// fills the thumbnail cache for the whole open folder in the background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoadingMode {
    #[default]
    Standard,
    Aggressive,
}
impl LoadingMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Aggressive => "Aggressive",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Upscale {
    #[default]
    Linear,
    Nearest,
    Lanczos,
    Cas,
    Onnx,
}
impl Upscale {
    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "Smooth · GPU",
            Self::Nearest => "Pixel / nearest · GPU",
            Self::Lanczos => "Lanczos · background CPU",
            Self::Cas => "Adaptive sharpening · background CPU",
            Self::Onnx => "AI / ESRGAN · ONNX",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterMode {
    #[default]
    All,
    Any,
    Exclude,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhotoMeta {
    pub tags: Tags,
    pub favorite: bool,
    pub elite: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// NoirView wrote the file again: the one known before. `identity` is the
    /// new one's, or None: it is seen when the library is saved.
    #[serde(skip)]
    pub rebound_from: Option<String>,
}
impl PhotoMeta {
    /// What the durable library keeps: marks, an identity or a pending
    /// rebinding. Keywords alone are not kept (they are in the image and the
    /// keyword index).
    pub fn is_durable(&self) -> bool {
        self.favorite || self.elite || self.identity.is_some() || self.rebound_from.is_some()
    }
}
/// An image's keywords: sorted, each once, the words shared between images
/// (a million tagged images hold a few pointers each, not a tree of strings).
/// Saved and loaded as a list of words, like the set it replaces.
#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tags(Box<[std::sync::Arc<str>]>);
/// Every keyword word once.
static WORDS: std::sync::Mutex<Option<std::collections::HashSet<std::sync::Arc<str>>>> =
    std::sync::Mutex::new(None);
fn word(text: &str) -> std::sync::Arc<str> {
    let mut words = WORDS.lock().unwrap_or_else(|e| e.into_inner());
    let words = words.get_or_insert_with(Default::default);
    if let Some(found) = words.get(text) {
        return found.clone();
    }
    let new: std::sync::Arc<str> = text.into();
    words.insert(new.clone());
    new
}
impl Tags {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn iter(&self) -> impl Iterator<Item = &str> + '_ {
        self.0.iter().map(|w| &**w)
    }
    pub fn contains(&self, tag: &str) -> bool {
        self.0.binary_search_by(|w| (**w).cmp(tag)).is_ok()
    }
    /// Adds `tag`; false when it is there already.
    pub fn insert(&mut self, tag: impl AsRef<str>) -> bool {
        let tag = tag.as_ref();
        let Err(at) = self.0.binary_search_by(|w| (**w).cmp(tag)) else {
            return false;
        };
        let mut words = std::mem::take(&mut self.0).into_vec();
        words.insert(at, word(tag));
        self.0 = words.into_boxed_slice();
        true
    }
    pub fn remove(&mut self, tag: &str) -> bool {
        let Ok(at) = self.0.binary_search_by(|w| (**w).cmp(tag)) else {
            return false;
        };
        let mut words = std::mem::take(&mut self.0).into_vec();
        words.remove(at);
        self.0 = words.into_boxed_slice();
        true
    }
    pub fn to_set(&self) -> BTreeSet<String> {
        self.iter().map(str::to_owned).collect()
    }
}
impl<S: AsRef<str>> FromIterator<S> for Tags {
    fn from_iter<I: IntoIterator<Item = S>>(iter: I) -> Self {
        // One lock for the image's words, not one per word (a folder's
        // keyword cache is read a million images at a time).
        let mut shared = WORDS.lock().unwrap_or_else(|e| e.into_inner());
        let shared = shared.get_or_insert_with(Default::default);
        let mut words: Vec<std::sync::Arc<str>> = iter
            .into_iter()
            .map(|t| {
                let text = t.as_ref();
                match shared.get(text) {
                    Some(found) => found.clone(),
                    None => {
                        let new: std::sync::Arc<str> = text.into();
                        shared.insert(new.clone());
                        new
                    }
                }
            })
            .collect();
        words.sort();
        words.dedup();
        Self(words.into_boxed_slice())
    }
}
impl<'a> IntoIterator for &'a Tags {
    type Item = &'a str;
    type IntoIter = std::iter::Map<
        std::slice::Iter<'a, std::sync::Arc<str>>,
        fn(&'a std::sync::Arc<str>) -> &'a str,
    >;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().map(|w| &**w)
    }
}
impl From<BTreeSet<String>> for Tags {
    fn from(set: BTreeSet<String>) -> Self {
        set.iter().collect()
    }
}
impl From<&BTreeSet<String>> for Tags {
    fn from(set: &BTreeSet<String>) -> Self {
        set.iter().collect()
    }
}
impl PartialEq<BTreeSet<String>> for Tags {
    fn eq(&self, other: &BTreeSet<String>) -> bool {
        self.len() == other.len() && self.iter().zip(other).all(|(a, b)| a == b)
    }
}
impl std::fmt::Debug for Tags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}
impl Serialize for Tags {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}
impl<'de> Deserialize<'de> for Tags {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Vec::<String>::deserialize(deserializer)?
            .into_iter()
            .collect())
    }
}
/// The paths whose values are not the `same` in both. (Both are in the same
/// order and gone through side by side: looking up each path of a long list
/// takes long.)
pub fn differences<V>(
    a: &BTreeMap<PathBuf, V>,
    b: &BTreeMap<PathBuf, V>,
    same: impl Fn(Option<&V>, Option<&V>) -> bool,
) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut note = |path: &PathBuf, a, b| {
        if !same(a, b) {
            found.push(path.clone());
        }
    };
    let mut before = a.iter().peekable();
    for (path, there) in b {
        while let Some((path, here)) = before.next_if(|(p, _)| *p < path) {
            note(path, Some(here), None);
        }
        let here = before.next_if(|(p, _)| *p == path);
        note(path, here.map(|(_, here)| here), Some(there));
    }
    for (path, here) in before {
        note(path, Some(here), None);
    }
    found
}
/// Read access behaves like a map; every mutable access records the affected key.
/// A save snapshots only these records, never clones the complete collection.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Photos {
    records: BTreeMap<PathBuf, PhotoMeta>,
    #[serde(skip)]
    changed: BTreeSet<PathBuf>,
    /// Those of them whose marks are as they were saved: the file was written
    /// again, or an image without a mark was deleted.
    #[serde(skip)]
    pub(crate) marks_kept: BTreeSet<PathBuf>,
    #[serde(skip)]
    pub(crate) marks_dirty: BTreeSet<PathBuf>,
    /// Images that had a mark, and have it no more (since the last save).
    #[serde(skip)]
    pub(crate) taken_off: BTreeSet<PathBuf>,
    #[serde(skip)]
    pub(crate) removed_marks: Vec<(PathBuf, String)>,
}
impl Deref for Photos {
    type Target = BTreeMap<PathBuf, PhotoMeta>;
    fn deref(&self) -> &Self::Target {
        &self.records
    }
}
impl Photos {
    pub fn entry(&mut self, path: PathBuf) -> Entry<'_, PathBuf, PhotoMeta> {
        self.marks_kept.remove(&path);
        self.changed.insert(path.clone());
        self.marks_dirty.insert(path.clone());
        self.records.entry(path)
    }
    /// The record of an image whose file changes, and not its marks.
    pub fn file_of(&mut self, path: PathBuf) -> &mut PhotoMeta {
        if self.changed.insert(path.clone()) {
            self.marks_kept.insert(path.clone());
        }
        self.marks_dirty.insert(path.clone());
        self.records.entry(path).or_default()
    }
    pub fn insert(&mut self, path: PathBuf, meta: PhotoMeta) -> Option<PhotoMeta> {
        self.marks_kept.remove(&path);
        self.changed.insert(path.clone());
        self.marks_dirty.insert(path.clone());
        self.records.insert(path, meta)
    }
    pub fn remove(&mut self, path: &Path) -> Option<PhotoMeta> {
        let marked = self.records.get(path).and_then(Mark::of).is_some();
        if marked {
            self.marks_kept.remove(path);
            self.changed.insert(path.into());
        } else if self.changed.insert(path.into()) {
            self.marks_kept.insert(path.into());
        }
        if let Some(id) = self.records.get(path).and_then(|m| m.identity.clone()) {
            self.removed_marks.push((path.into(), id));
        }
        self.records.remove(path)
    }
    /// Records kept under Windows' `\\?\` form of a path (a move before
    /// 0.1.151 gave the moved image's marks that form, which no listing has)
    /// go to the plain path when it has no record yet. One there already is
    /// what has been shown and changed since (marks may have followed the
    /// file's identity), so both stay as they are. Returns how many moved.
    pub fn plain_keys(&mut self) -> usize {
        let movable: Vec<(PathBuf, PathBuf)> = self
            .records
            .keys()
            .filter(|p| p.to_str().is_some_and(|s| s.starts_with(r"\\?\")))
            .map(|p| (p.clone(), plain_path(p)))
            .filter(|(_, plain)| !self.records.contains_key(plain))
            .collect();
        for (path, plain) in &movable {
            // `remove` also lets go of the mark kept by identity for the old
            // form, so the plain path's record takes it over.
            if let Some(meta) = self.remove(path) {
                self.insert(plain.clone(), meta);
            }
        }
        movable.len()
    }
    /// An image's keywords as read for the open list. Not a change to save:
    /// the library keeps marks only. Returns whether they differ.
    pub fn set_keywords(&mut self, path: PathBuf, tags: Tags) -> bool {
        match self.records.get_mut(&path) {
            Some(meta) if meta.tags == tags => false,
            Some(meta) => {
                meta.tags = tags;
                true
            }
            None if tags.is_empty() => false,
            None => {
                self.records.insert(
                    path,
                    PhotoMeta {
                        tags,
                        ..Default::default()
                    },
                );
                true
            }
        }
    }
    /// As they are `saved` (another window saves them), but for those changed
    /// here since. Returns whether any mark differs, and the images of those
    /// (`marks_kept`) whose marks the other has changed.
    pub fn follow(&mut self, mut saved: Self) -> (bool, Vec<PathBuf>) {
        let none = PhotoMeta::default();
        let other = differences(&self.records, &saved.records, |a, b| {
            let [a, b] = [a, b].map(|meta| meta.unwrap_or(&none));
            (a.favorite, a.elite, &a.identity) == (b.favorite, b.elite, &b.identity)
        });
        let (mut differs, mut newer) = (false, Vec::new());
        for path in other {
            let saved = saved.records.remove(&path).unwrap_or_default();
            if self.changed.contains(&path) {
                let mark = self.records.get(&path).and_then(Mark::of);
                if !self.marks_kept.contains(&path) || mark == Mark::of(&saved) {
                    continue;
                }
                self.changed.remove(&path);
                self.marks_kept.remove(&path);
                newer.push(path.clone());
            }
            let mut mine = self.records.remove(&path).unwrap_or_default();
            differs |= (mine.favorite, mine.elite) != (saved.favorite, saved.elite);
            let tags = std::mem::take(&mut mine.tags);
            let mine = PhotoMeta { tags, ..saved };
            if mine.is_durable() || !mine.tags.is_empty() {
                self.records.insert(path, mine);
            }
        }
        (differs, newer)
    }
    /// Another list opens: the keywords read for the previous one go, and
    /// the records that held nothing else. Nothing to save (none of it is in
    /// the library). Returns how many records went.
    pub fn forget_keywords(&mut self) -> usize {
        let before = self.records.len();
        self.records.retain(|_, meta| {
            meta.tags = Tags::default();
            meta.is_durable()
        });
        before - self.records.len()
    }
    pub fn is_changed(&self, path: &Path) -> bool {
        self.changed.contains(path)
    }
    /// The images changed here since the last save.
    pub fn changed(&self) -> impl Iterator<Item = &PathBuf> {
        self.changed.iter()
    }
    /// What is known of `path` here is saved again (the library has something
    /// else).
    pub fn save_again(&mut self, path: &Path) {
        self.changed.insert(path.into());
    }
    pub fn clear_changes(&mut self) {
        self.changed.clear();
        self.marks_kept.clear();
        self.marks_dirty.clear();
        self.removed_marks.clear();
        self.taken_off.clear();
    }
    pub fn take_changes(&mut self) -> BTreeMap<PathBuf, Option<PhotoMeta>> {
        std::mem::take(&mut self.changed)
            .into_iter()
            .map(|p| {
                let meta = self.records.get_mut(&p).map(|m| {
                    let copy = m.clone();
                    m.rebound_from = None;
                    copy
                });
                (p, meta)
            })
            .collect()
    }
}

/// How hard the folder watcher works: Gentle rests as long as each image
/// took (half the disk time), Balanced a third of that, Fast not at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchPace {
    #[default]
    Gentle,
    Balanced,
    Fast,
}
impl WatchPace {
    pub const ALL: [Self; 3] = [Self::Gentle, Self::Balanced, Self::Fast];
    pub fn label(self) -> &'static str {
        match self {
            Self::Gentle => "Gentle",
            Self::Balanced => "Balanced",
            Self::Fast => "Fast",
        }
    }
}
/// How much memory images may take: chosen from the machine's RAM and
/// graphics card (Low / Balanced / High) or set by hand (Custom).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryUse {
    Low,
    #[default]
    Balanced,
    High,
    Custom,
}
impl MemoryUse {
    pub const ALL: [Self; 4] = [Self::Low, Self::Balanced, Self::High, Self::Custom];
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Balanced => "Balanced",
            Self::High => "High",
            Self::Custom => "Custom",
        }
    }
}
/// A folder whose thumbnails and keywords are kept up to date in the
/// background (Settings → Folders & tags → Watched folders).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedFolder {
    pub path: PathBuf,
    #[serde(default = "yes")]
    pub subfolders: bool,
    /// The folder's own share of the thumbnail and first-view caches (MiB):
    /// browsing other folders never removes its entries.
    #[serde(default = "watched_thumbnail_mb")]
    pub thumbnail_mb: usize,
    #[serde(default = "watched_first_view_mb")]
    pub first_view_mb: usize,
    /// When its share is full, the oldest entries make room; otherwise new
    /// ones are not stored and NoirView asks.
    #[serde(default)]
    pub remove_oldest: bool,
}
fn watched_thumbnail_mb() -> usize {
    1024
}
fn watched_first_view_mb() -> usize {
    4096
}
impl Default for WatchedFolder {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            subfolders: true,
            thumbnail_mb: watched_thumbnail_mb(),
            first_view_mb: watched_first_view_mb(),
            remove_oldest: false,
        }
    }
}
impl WatchedFolder {
    /// The same folder and subfolder setting (budgets aside).
    pub fn same_place(&self, other: &Self) -> bool {
        self.path == other.path && self.subfolders == other.subfolders
    }
    /// Whether `path` (an image) belongs to this folder.
    pub fn covers(&self, path: &Path) -> bool {
        if self.subfolders {
            path_under(path, &self.path)
        } else {
            path.parent()
                .is_some_and(|p| path_under(p, &self.path) && path_under(&self.path, p))
        }
    }
}
fn yes() -> bool {
    true
}
/// Stored thumbnail sizes (longer side, px) offered in Settings; the largest
/// is `thumbnail_cache::Kind::Thumbnail`'s cap.
pub const THUMBNAIL_SIDES: [u32; 5] = [256, 320, 384, 448, 512];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub fit: bool,
    pub display_mode: Option<DisplayMode>,
    pub recursive: bool,
    pub hover: bool,
    /// Hover activation for the floating trash button; `None` in settings
    /// saved before 0.1.45 (then taken from `hover` at load).
    pub hover_trash: Option<bool>,
    /// Hover activation for the Settings window's controls (as above).
    pub hover_settings: Option<bool>,
    /// The floating Move button activates by hovering (as `hover` until
    /// changed).
    pub hover_move: Option<bool>,
    pub hover_ms: u64,
    pub destructive_ms: u64,
    /// Play animations (GIF, APNG, WebP) in the single image view and the big image from
    /// the grid (grid thumbnails show the first frame).
    pub animate_gif: bool,
    /// An image with an embedded colour profile other than sRGB is
    /// converted to sRGB (`colour.rs`).
    #[serde(default = "yes")]
    pub colour_manage: bool,
    /// Under grid images: only ♥ / ★ instead of "♥ Favorite" / "★ Elite".
    pub grid_marks_icons: bool,
    /// The green ring that fills up before a hovered control activates.
    #[serde(default = "yes")]
    pub hover_ring: bool,
    /// Most memory (MB of RGBA frames) one animation may use.
    pub animation_mb: usize,
    pub bar_edge_px: f32,
    pub bar_delay_ms: u64,
    pub bar_width: f32,
    #[serde(default)]
    pub tags_max_width: Option<f32>,
    /// The tag palette's Additional, Lock and Clear as symbols.
    pub tag_symbols: bool,
    pub bar_height: f32,
    pub bar_bottom: f32,
    /// The toolbar's distance from the bottom in the grid; `None` in settings
    /// saved before 0.1.46 (then `bar_bottom` at load).
    pub bar_bottom_grid: Option<f32>,
    /// The toolbar stays open in the image view (the bottom edge and Escape
    /// do not close it).
    pub bar_locked: bool,
    /// The same for the grid page.
    pub bar_locked_grid: bool,
    /// One lock for both: `bar_locked` applies everywhere.
    pub bar_lock_universal: bool,
    pub bar_offset: f32,
    pub bar_color: [u8; 4],
    pub edges: bool,
    pub side_px: f32,
    pub side_ms: u64,
    pub top_delete: bool,
    pub top_px: f32,
    pub top_ms: u64,
    pub confirm_delete: bool,
    pub magnifier: bool,
    pub lens_px: f32,
    pub lens_zoom: f32,
    pub lens_border: bool,
    pub lens_soft_edges: bool,
    pub lens_feather_px: f32,
    pub lens_full_window: bool,
    pub jpeg_preview: bool,
    /// While browsing fast, show cached previews and read full images only
    /// when browsing pauses (a hard disk cannot read them as fast).
    pub fast_browse_previews: bool,
    /// Browsing counts as fast from this many image changes a second.
    pub fast_browse_rate: u32,
    /// The full image is read after a pause this long (ms).
    pub fast_browse_pause_ms: u64,
    /// Previews prepared ahead while browsing fast.
    pub fast_browse_ahead: usize,
    pub order: Order,
    pub wheel_up_next: bool,
    /// Random order: both wheel directions show a new random image instead
    /// of stepping back through the history.
    pub random_wheel_both: bool,
    pub history_limit: usize,
    pub prefetch_ahead: usize,
    pub prefetch_behind: usize,
    pub slideshow_secs: f32,
    pub slideshow_order: Order,
    pub slideshow_side_px: f32,
    pub slideshow_side_ms: u64,
    pub slideshow_top_px: f32,
    pub slideshow_top_ms: u64,
    pub keep_selected_tags: bool,
    pub thumbnail_count: usize,
    /// Round the grid page size up to the next count with no empty cells.
    pub grid_round_full: bool,
    pub grid_controls_top: bool,
    /// The grid's controls as an icon bar in the toolbar's style instead of
    /// the row of text buttons.
    pub grid_bar_icons: bool,
    /// Each bar's button order and places ("toolbar", "grid", "big"),
    /// only once changed in Settings → Display → Bar buttons.
    pub bar_buttons: BTreeMap<String, Vec<crate::bar_layout::Slot>>,
    /// The Move dialog keeps the original file names by default (off: the
    /// eight-digit sequence).
    pub move_keep_names: bool,
    /// Width of the sequence names of moved images (001.jpg).
    pub move_digits: usize,
    /// Sequence names take the destination's free numbers first.
    pub move_fill_gaps: bool,
    /// Open the grid at the page of the image shown in the image view.
    pub grid_open_at_current: bool,
    /// The grid and the image view keep their own filter (off: one filter).
    #[serde(default = "yes")]
    pub filter_per_view: bool,
    /// Random / Shuffle page order: both directions draw a new page.
    pub grid_random_both: bool,
    /// Previous / Next page arrows in the grid's controls.
    #[serde(default = "yes")]
    pub grid_page_arrows: bool,
    /// The icon bar is always shown (the grid leaves room for it); off: it
    /// opens at the bottom edge like the toolbar.
    pub grid_bar_fixed: bool,
    /// The icon bar's distance from the bottom (px).
    pub grid_bar_bottom: f32,
    /// With the icon bar, the floating toolbar is not shown on the grid page
    /// (otherwise it is stacked above the icon bar).
    pub grid_hide_toolbar: bool,
    /// The same for the text buttons (off by default).
    pub grid_hide_toolbar_text: bool,
    /// The grid's controls keep their width (page number, image count and
    /// status take the room of their widest value).
    #[serde(default = "yes")]
    pub grid_bar_fixed_width: bool,
    /// Icon colours of the grid icon bar's buttons by key; missing = default.
    pub grid_bar_colors: std::collections::BTreeMap<String, [u8; 4]>,
    /// Text colours of the grid's text buttons by key; missing = default.
    pub grid_text_colors: std::collections::BTreeMap<String, [u8; 4]>,
    /// Text colours of the grid's text buttons by key; missing = default.
    pub grid_text_font_colors: std::collections::BTreeMap<String, [u8; 4]>,
    pub grid_show_marks: bool,
    pub grid_keep_tag_mode: bool,
    /// How much background work and disk space image loading may use.
    pub loading_mode: LoadingMode,
    /// Aggressive: the background thumbnail pass continues while NoirView is used.
    pub cache_while_active: bool,
    /// Aggressive: the background thumbnail pass continues in an inactive window.
    pub cache_when_unfocused: bool,
    /// Disk budget for screen-sized first views of large images (Aggressive).
    pub proxy_cache_mb: usize,
    /// Images whose longer side is at least this get a first view (pixels).
    pub proxy_min_side: u32,
    /// Aggressive: the background pass (and folder watching) makes a first
    /// view of every image, also below `proxy_min_side` (a quick copy of a
    /// slow source, at most `PROXY_SIDE`), for sharp fast browsing.
    pub first_views_for_all: bool,
    /// Where `first_views_for_all` applies: every folder, or only the chosen
    /// kinds of folders below.
    pub first_views_everywhere: bool,
    pub first_views_watched: bool,
    pub first_views_favorites: bool,
    pub first_views_selected: bool,
    pub first_view_folders: Vec<PathBuf>,
    /// No size limit for the first-view cache: only free disk space
    /// (`proxy_keep_free_gb`) stops it.
    pub proxy_cache_unlimited: bool,
    pub proxy_keep_free_gb: u32,
    /// A notice when thumbnails, first views, keywords or images cannot be read.
    pub notify_read_failures: bool,
    /// A removed or renamed open folder is told in a window (else a notice).
    pub folder_gone_window: bool,
    /// A watched folder's cache share this full (%) is told about in a
    /// window (0: never).
    pub cache_alert_percent: u32,
    pub diagnostic_log: bool,
    /// Draws the window's edges, a point grid and the pointer as egui sees
    /// them, with window / surface sizes; logs changes to
    /// data/noirview-window.log (resize problems on Windows).
    pub window_diagnostics: bool,
    /// Mode the grid opens in: selection, Normal, or the last one used.
    pub grid_start_mode: GridStartMode,
    pub grid_last_normal: bool,
    /// In the grid's big-image view: shorter press = back, longer = magnifier.
    pub grid_hold_ms: u64,
    pub gestures: bool,
    pub gesture: crate::gesture::Gesture,
    pub gesture_min_px: f32,
    pub gesture_max_ms: u64,
    pub gesture_trail: bool,
    pub gesture_trail_color: [u8; 4],
    pub gesture_trail_width: f32,
    /// The closing gesture made over a grid tile opens that image big.
    pub gesture_opens_tile: bool,
    /// Feedback for Select all (view / folder) and Clear selection.
    pub selection_flash: bool,
    pub selection_toast: bool,
    pub selection_toast_size: f32,
    /// Size of the large message box in pixels (clamped to the window).
    pub selection_toast_width: f32,
    pub selection_toast_height: f32,
    /// Grid hover preview: a larger image after resting on a tile.
    pub grid_hover_preview: bool,
    pub hover_preview_ms: u64,
    /// Only a centred circle of the tile starts the hover preview.
    pub hover_circle: bool,
    /// Circle diameter as a percentage of the tile's shorter side.
    pub hover_circle_pct: f32,
    /// The ring appears when the pointer is this close to the circle (px),
    /// fading in on the way (`hover_circle_fade`), at this opacity.
    pub hover_circle_reveal_px: f32,
    pub hover_circle_fade: bool,
    pub hover_circle_opacity: f32,
    /// Show the circle on every tile while the hover preview is on.
    pub hover_circle_always: bool,
    /// Ring line width (px).
    pub hover_circle_width: f32,
    /// Big image from the grid: moving the pointer while pressed starts the
    /// magnifier at once (it is no longer a click); `magnify_at_once` starts
    /// it on the press itself (a quick click still returns to the grid).
    pub magnify_on_move: bool,
    pub magnify_at_once: bool,
    /// Ask the graphics driver to queue one frame instead of two (applies
    /// after a restart).
    pub low_latency_display: bool,
    /// Graphics backend after a restart: "" automatic, "dx12", "vulkan", "opengl".
    pub graphics_backend: String,
    /// Restore the window's size and position at start (after a restart).
    #[serde(default = "yes")]
    pub remember_window: bool,
    /// While the next image loads, keep the previous one on screen instead of
    /// an empty view.
    pub keep_previous_image: bool,
    /// Forget the last deletion when NoirView closes (Restore deleted then
    /// has nothing to restore at the next start).
    pub forget_deletion_on_close: bool,
    /// Ask before Restore deleted moves images back.
    pub confirm_restore: bool,
    /// Favorite and Elite go into the images too, as their rating (4 and 5
    /// of `xmp:Rating`), and are read from there.
    pub marks_in_images: bool,
    /// Folders kept for quick opening (holding Open folder lists them).
    pub favorite_folders: Vec<FavoriteFolder>,
    /// The favorites list: "buttons", "text" (/name) or "icon" (folder icon
    /// and name).
    pub favorite_style: String,
    /// In the image view with In order / Shuffle: say when every image of
    /// the list has been shown (a notice, or a dialog).
    pub round_notice: bool,
    pub round_notice_dialog: bool,
    /// The round notice: text size, colour and place ("top", "center",
    /// "bottom").
    pub round_notice_size: f32,
    pub round_notice_color: [u8; 4],
    pub round_notice_place: String,
    /// How long the round notice stays (seconds), its opacity, and after how
    /// many new images it goes (0: only the time).
    pub round_notice_secs: f32,
    pub round_notice_opacity: f32,
    pub round_notice_images: u32,
    /// The round notice fades in and out over this many milliseconds.
    pub round_notice_fade: bool,
    pub round_notice_fade_ms: u32,
    /// The round notice (as a note) also in fullscreen showing only the
    /// image.
    pub round_notice_image_only: bool,
    /// Which way the pointer must move to close the hover preview: "any",
    /// "up", "down", "left" or "right".
    pub preview_close_move_dir: String,
    /// Folder paths shown with forward slashes (D:/Photos) instead of
    /// backslashes.
    pub path_forward_slashes: bool,
    /// Paths on the Settings pages: the last folders in their own colour.
    pub path_tail_settings: PathTail,
    /// Paths elsewhere (title, Info, Move dialog, move history): the last
    /// folders in their own colour.
    pub path_tail_other: PathTail,
    /// The image view's title shows the folder before the image name.
    pub image_title_folder: bool,
    /// Where each kind of file dialog was last left (Windows; screen pixels).
    pub dialog_places: BTreeMap<String, [i32; 2]>,
    /// Named sets of display and interaction settings, and the one in use
    /// (empty: none).
    pub profiles: Vec<Profile>,
    pub active_profile: String,
    /// The floating Move button (single image view): its place and colour.
    pub move_pos: Option<[f32; 2]>,
    pub move_color: [u8; 4],
    /// The image's place (`23 / 41`) above the floating Move button: text
    /// size, gap to the button and opacity.
    pub move_counter: bool,
    pub move_counter_size: f32,
    pub move_counter_gap: f32,
    pub move_counter_opacity: f32,
    /// While marking, the button is grey on a marked image.
    pub move_marked_grey: bool,
    /// The marked images' Move grid (a grid of only them): its own page
    /// size and rounding, or one page going on downwards; the big image
    /// browses the marked images.
    pub move_grid_count: usize,
    pub move_grid_round_full: bool,
    pub move_grid_all: bool,
    pub move_grid_browse: bool,
    /// The Move grid's tiles show the "✔ MOVE" mark too; one page that
    /// moves a row at a time (all on one page).
    pub move_grid_marks: bool,
    pub move_grid_row: bool,
    /// The × on the tiles there: its corner ("top_left", "top_right",
    /// "bottom_left", "bottom_right"), fill colour, size, opacity.
    pub move_x_corner: String,
    /// Moved in from the corner (px, right / down from a left / top corner).
    pub move_x_offset: [f32; 2],
    /// The "✔ MOVE" mark on the Move grid's tiles: corner and offset.
    pub move_mark_corner: String,
    pub move_mark_offset: [f32; 2],
    /// A frame round the whole window while the Move grid is open.
    pub move_grid_frame: bool,
    /// Settings' search allows typos and word starts.
    pub settings_search_loose: bool,
    /// Settings sections folded shut ("page/title").
    pub settings_folded: BTreeSet<String>,
    /// Opacity of the outlines round settings that match the search.
    pub settings_search_opacity: f32,
    pub move_grid_frame_width: f32,
    pub move_grid_frame_color: [u8; 4],
    pub move_grid_frame_opacity: f32,
    /// The Move grid's own values of the grid's settings (`MOVE_GRID_OWN`),
    /// and while it is open the grid's values it replaced.
    pub move_grid_own: serde_json::Map<String, serde_json::Value>,
    pub grid_own_saved: Option<serde_json::Map<String, serde_json::Value>>,
    pub move_x_color: [u8; 4],
    pub move_x_size: f32,
    pub move_x_opacity: f32,
    /// Images marked to move show their mark on the grid's tiles too.
    pub grid_move_marks: bool,
    /// Favorite folders open where browsing left them (kept per profile).
    pub remember_favorite_places: bool,
    /// Where browsing was in each favorite folder, per profile (key: the
    /// profile's name, "" without one).
    pub favorite_places: BTreeMap<String, BTreeMap<PathBuf, FolderPlace>>,
    /// The title after NOIRVIEW shares its baseline, raised by this many
    /// points (negative: lowered).
    pub title_raise: f32,
    /// Grid pages wrap around: before the first page comes the last one and
    /// after the last the first (In order pages).
    pub grid_page_wrap: bool,
    /// The grid's position bar (In order pages), from this many pages up.
    pub grid_position_bar: bool,
    pub grid_position_bar_pages: usize,
    /// "right", "left", "top" or "bottom".
    pub grid_position_bar_side: String,
    /// While dragging the bar, the page in a small box beside its handle.
    pub grid_position_bar_label: bool,
    /// The grid's page scrolls on (In order pages), a page or a row at a time.
    pub grid_scroll_on: bool,
    pub grid_scroll_row: bool,
    /// The grid's hover preview closes once the pointer has moved this far
    /// from where it opened (0 = off).
    pub preview_close_move_px: f32,
    /// The big image opened from the grid can be browsed (wheel, keys,
    /// edges); the grid page follows behind it.
    pub grid_viewer_browse: bool,
    /// The grid's big image browses in the grid's page order (In order,
    /// Random, Shuffle) instead of the single image view's.
    pub grid_viewer_grid_order: bool,
    /// The grid page's title: the first and last image name (or the first
    /// and "…"), with the folder and the number of images if chosen.
    pub grid_caption_range: bool,
    pub grid_caption_folder: bool,
    pub grid_caption_count: bool,
    /// In fullscreen the image view shows only the image: no top bar, image
    /// number or notices (the toolbar still opens at the bottom edge).
    pub fullscreen_image_only: bool,
    /// In fullscreen the pointer hides after resting `pointer_hide_ms`, and
    /// shows again once it moves `pointer_show_px` within `pointer_show_ms`.
    pub fullscreen_hide_pointer: bool,
    pub pointer_hide_ms: u64,
    pub pointer_show_px: f32,
    pub pointer_show_ms: u64,
    /// In fullscreen the pointer is drawn as a dot (or a ring).
    pub pointer_dot: bool,
    /// The grid keeps the ordinary pointer.
    pub pointer_dot_not_grid: bool,
    pub pointer_dot_ring: bool,
    pub pointer_dot_color: [u8; 4],
    pub pointer_dot_size: f32,
    pub pointer_dot_opacity: f32,
    /// The soft edge's width (0: sharp).
    pub pointer_dot_soft_px: f32,
    /// Keep thumbnails and keywords of the watched folders up to date.
    pub watch_folders: bool,
    pub watched_folders: Vec<WatchedFolder>,
    /// Also while NoirView is closed, started at Windows sign-in.
    pub watch_background: bool,
    /// Inside the open program: keep working while the user uses it, and
    /// while another program is in front.
    pub watch_while_active: bool,
    pub watch_when_unfocused: bool,
    pub watch_pace: WatchPace,
    /// Use the NTFS change journal (USN service) for catch-up when installed.
    pub watch_use_journal: bool,
    /// At start: start a stopped USN service, update one of another version.
    pub usn_autostart: bool,
    /// Top activation strip that closes the preview.
    pub preview_close_px: f32,
    pub preview_close_ms: u64,
    /// Preview size as a percentage of the grid area.
    pub preview_size: f32,
    /// Ways to close the hover preview (any combination).
    pub preview_close_top: bool,
    pub preview_close_left: bool,
    pub preview_close_right: bool,
    pub preview_close_click: bool,
    /// Normal mode keeps the trash/tag selection (otherwise it is cleared and
    /// can be brought back with Restore selection).
    pub normal_keeps_selection: bool,
    /// Grid page order: in order, Random or Shuffle.
    pub grid_page_order: Order,
    pub sort_key: crate::sorting::SortKey,
    pub sort_descending: bool,
    /// Quick page-size buttons in the grid controls.
    pub grid_presets: Vec<usize>,
    pub confirm_preset_remove: bool,
    pub grid_wheel_pages: bool,
    /// In the grid, the wheel turned down brings the next row or page (as
    /// a page scrolls), whatever `wheel_up_next` says for single images.
    pub grid_wheel_down_next: bool,
    /// Sideways scrolling turns grid pages / rows too; right is next unless
    /// `grid_sideways_left_next`.
    pub grid_wheel_sideways: bool,
    pub grid_sideways_left_next: bool,
    pub show_favorites_button: bool,
    pub thumbnail_cache_mb: usize,
    /// Longer side of stored thumbnails (px; `thumbnail_side()` keeps it to
    /// `THUMBNAIL_SIDES`). Thumbnails made before keep theirs unless they
    /// are made again (Settings).
    pub thumbnail_side: u32,
    /// The size at which the user chose to keep thumbnails made at another
    /// size (no question while it is the size set); 0: none.
    pub thumbnails_kept_at: u32,
    /// Sizes stored thumbnails may have (each size set since they were all
    /// last made at one size); Settings asks about the others.
    pub thumbnail_sizes_made: Vec<u32>,
    /// Folder for the thumbnail cache; empty keeps it next to the user data.
    pub thumbnail_cache_dir: PathBuf,
    pub delete_size: f32,
    /// Floating buttons' lock zone (option): a circle in the button that
    /// holds the pointer; its size, place (in the button's radii from its
    /// centre), colour and opacity.
    pub float_lock: bool,
    pub float_lock_size: f32,
    pub float_lock_at: [f32; 2],
    pub float_lock_color: [u8; 4],
    pub float_lock_opacity: f32,
    pub delete_color: [u8; 4],
    /// While marking for the Recycle Bin, the button's colour on a marked
    /// image (if chosen).
    pub delete_marked_recolor: bool,
    pub delete_marked_color: [u8; 4],
    /// An image marked for the Recycle Bin cannot be marked (or chosen) to
    /// move, and one marked to move cannot be marked for the Recycle Bin.
    pub exclusive_marks: bool,
    /// The bar's trash button while marking for the Recycle Bin opens a grid
    /// of the marked images (as the Move grid) instead of asking at once.
    pub delete_marked_grid: bool,
    pub delete_opacity: f32,
    pub delete_border: bool,
    pub delete_border_width: f32,
    pub delete_border_color: [u8; 4],
    pub close_angle: f32,
    pub close_size: f32,
    pub delete_pos: Option<[f32; 2]>,
    /// The trash button's small buttons: × (hide), restore deleted and the
    /// lock, each with its opacity; the lock keeps the button in place.
    pub delete_close_opacity: f32,
    pub delete_undo_opacity: f32,
    pub delete_lock_opacity: f32,
    /// The restore and lock buttons' own diameters (the ×: `close_size`),
    /// and the lock's picture's size in its button.
    pub delete_undo_size: f32,
    pub delete_lock_size: f32,
    pub delete_lock_icon: f32,
    /// The trash button starts marking when it is shown (single image view).
    pub delete_marking_default: bool,
    /// When the trash button's small buttons (×, restore, lock) show:
    /// "always", "button" (the pointer over the button) or "itself" (over
    /// that small button), fading in and out over these milliseconds.
    pub delete_small_show: String,
    pub delete_small_fade_in: f32,
    pub delete_small_fade_out: f32,
    /// How near (px) the pointer brings them: to the button ("button") or
    /// to each small button ("itself"); 0 is on it.
    pub delete_small_reveal_px: f32,
    /// The image's place (`23 / 41`) above the trash button (single image
    /// view): text size, gap to the button and opacity.
    pub delete_counter: bool,
    pub delete_counter_size: f32,
    pub delete_counter_gap: f32,
    pub delete_counter_opacity: f32,
    pub delete_pos_locked: bool,
    /// The floating Move button's own look, as the trash button's: size,
    /// opacity, border, its small buttons (×, restore marks, lock) and
    /// their place round it.
    pub move_size: f32,
    pub move_opacity: f32,
    pub move_border: bool,
    pub move_border_width: f32,
    pub move_border_color: [u8; 4],
    pub move_close_angle: f32,
    pub move_close_size: f32,
    pub move_close_opacity: f32,
    pub move_restore_opacity: f32,
    pub move_lock_opacity: f32,
    pub move_restore_size: f32,
    pub move_lock_size: f32,
    pub move_lock_icon: f32,
    /// The Move button starts marking when it is shown; its small buttons
    /// show as the trash button's (`delete_small_show`).
    pub move_marking_default: bool,
    pub move_small_show: String,
    pub move_small_fade_in: f32,
    pub move_small_fade_out: f32,
    pub move_small_reveal_px: f32,
    /// The colour of `move_marked_grey` (the Move button on a marked image).
    pub move_marked_color: [u8; 4],
    /// The trash grid's tiles show the "✖ TRASH" mark.
    pub trash_grid_marks: bool,
    pub move_pos_locked: bool,
    /// The floating Back button, after the move history's Show or Open
    /// opens another folder: on, seconds before it goes (its ring counts
    /// them down; right click pauses), its look and place.
    pub back_button: bool,
    pub back_seconds: f32,
    pub back_size: f32,
    pub back_color: [u8; 4],
    pub back_ring_color: [u8; 4],
    pub back_ring_width: f32,
    pub back_opacity: f32,
    pub back_text_size: f32,
    pub back_pos: Option<[f32; 2]>,
    pub back_pos_locked: bool,
    /// The keyword-saving note and the closing notice: text size, opacity
    /// and where each was moved (None: the default place).
    pub save_note_size: f32,
    pub save_note_opacity: f32,
    pub save_note_pos: Option<[f32; 2]>,
    pub close_note_pos: Option<[f32; 2]>,
    pub destination: PathBuf,
    /// The folder moves are meant to go to (empty: none): a move elsewhere
    /// asks first.
    pub move_expected: PathBuf,
    pub verified_move: bool,
    /// Move history: the newest moves of at most this many images (0: none).
    pub move_history_keep: usize,
    pub music: Vec<PathBuf>,
    pub music_shuffle: bool,
    pub volume: f32,
    /// The image memory budget (MiB); with Memory use other than Custom it
    /// follows the machine (`memory::image_budget_mb`).
    pub cache_mb: usize,
    /// None: settings from before 0.1.75 (Custom if the budget was changed).
    pub memory_use: Option<MemoryUse>,
    pub upscale: Upscale,
    pub upscale_factor: u32,
    pub sharpen: f32,
    pub model_path: PathBuf,
    pub ort_library: PathBuf,
    pub tile_size: u32,
    pub backup_extra: PathBuf,
    pub backup_days: [bool; 7],
    pub backup_hour: u32,
    pub backup_minute: u32,
    pub backup_schedule: bool,
    pub backup_exit: bool,
    pub backup_keep: usize,
    /// Restoring a backup keeps the marks made after it.
    pub restore_keeps_marks: bool,
    pub shortcuts: BTreeMap<String, String>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            fit: true,
            display_mode: None,
            recursive: false,
            hover: false,
            // `None`: settings saved before 0.1.45 take these from `hover`.
            hover_trash: None,
            hover_settings: None,
            hover_move: None,
            hover_ms: 750,
            destructive_ms: 1500,
            animate_gif: true,
            colour_manage: true,
            grid_marks_icons: false,
            hover_ring: true,
            animation_mb: 1024,
            bar_edge_px: 16.,
            bar_delay_ms: 350,
            bar_width: 680.,
            tags_max_width: Some(680.),
            tag_symbols: false,
            bar_height: 56.,
            bar_bottom: 28.,
            bar_bottom_grid: None,
            bar_locked: false,
            bar_locked_grid: false,
            bar_lock_universal: false,
            bar_offset: 0.,
            bar_color: [25, 29, 36, 245],
            edges: false,
            side_px: 24.,
            side_ms: 650,
            top_delete: false,
            top_px: 20.,
            top_ms: 1200,
            confirm_delete: true,
            magnifier: true,
            lens_px: 240.,
            lens_zoom: 3.,
            lens_border: false,
            lens_soft_edges: false,
            lens_feather_px: 18.,
            lens_full_window: true,
            jpeg_preview: true,
            fast_browse_previews: true,
            fast_browse_rate: 4,
            fast_browse_pause_ms: 150,
            fast_browse_ahead: 24,
            order: Order::Sequential,
            wheel_up_next: true,
            random_wheel_both: false,
            history_limit: DEFAULT_HISTORY_LIMIT,
            prefetch_ahead: 7,
            prefetch_behind: 3,
            slideshow_secs: 5.,
            slideshow_order: Order::Shuffle,
            slideshow_side_px: 24.,
            slideshow_side_ms: 650,
            slideshow_top_px: 20.,
            slideshow_top_ms: 800,
            keep_selected_tags: true,
            thumbnail_count: 12,
            grid_round_full: true,
            grid_controls_top: false,
            grid_bar_icons: true,
            bar_buttons: BTreeMap::new(),
            move_keep_names: false,
            move_digits: 3,
            move_fill_gaps: false,
            grid_open_at_current: false,
            filter_per_view: true,
            grid_random_both: false,
            grid_page_arrows: true,
            grid_bar_fixed: true,
            grid_bar_bottom: 12.,
            grid_hide_toolbar: true,
            grid_hide_toolbar_text: false,
            grid_bar_fixed_width: true,
            grid_bar_colors: Default::default(),
            grid_text_colors: Default::default(),
            grid_text_font_colors: Default::default(),
            graphics_backend: String::new(),
            remember_window: true,
            keep_previous_image: true,
            forget_deletion_on_close: false,
            confirm_restore: true,
            marks_in_images: true,
            favorite_folders: vec![],
            favorite_style: "buttons".into(),
            round_notice: true,
            round_notice_dialog: false,
            round_notice_size: 28.,
            round_notice_color: [235, 240, 236, 255],
            round_notice_place: "center".into(),
            round_notice_secs: 3.,
            round_notice_opacity: 0.9,
            round_notice_images: 0,
            round_notice_fade: false,
            round_notice_fade_ms: 300,
            round_notice_image_only: true,
            preview_close_move_dir: "any".into(),
            path_forward_slashes: false,
            path_tail_settings: PathTail::default(),
            path_tail_other: PathTail::default(),
            image_title_folder: false,
            title_raise: 0.,
            dialog_places: BTreeMap::new(),
            profiles: Vec::new(),
            active_profile: String::new(),
            move_pos: None,
            move_color: [38, 84, 150, 235],
            move_counter: false,
            move_counter_size: 16.,
            move_counter_gap: 6.,
            move_counter_opacity: 0.8,
            move_marked_grey: false,
            move_grid_count: 12,
            move_grid_round_full: true,
            move_grid_all: false,
            move_grid_browse: true,
            move_grid_marks: false,
            move_grid_row: false,
            move_x_corner: "top_left".into(),
            move_x_offset: [0., 0.],
            move_mark_corner: "top_left".into(),
            move_mark_offset: [0., 30.],
            move_grid_frame: true,
            settings_search_loose: false,
            settings_folded: BTreeSet::new(),
            settings_search_opacity: 1.,
            move_grid_frame_width: 4.,
            move_grid_frame_color: [90, 160, 255, 255],
            move_grid_frame_opacity: 0.8,
            move_grid_own: serde_json::Map::new(),
            grid_own_saved: None,
            move_x_color: [20, 24, 30, 255],
            move_x_size: 22.,
            move_x_opacity: 0.9,
            grid_move_marks: true,
            remember_favorite_places: false,
            favorite_places: BTreeMap::new(),
            grid_page_wrap: false,
            grid_position_bar: false,
            grid_position_bar_pages: 10,
            grid_position_bar_side: "right".into(),
            grid_position_bar_label: true,
            grid_scroll_on: false,
            grid_scroll_row: false,
            preview_close_move_px: 0.,
            grid_viewer_browse: false,
            grid_viewer_grid_order: false,
            grid_caption_range: true,
            grid_caption_folder: false,
            grid_caption_count: false,
            fullscreen_image_only: false,
            fullscreen_hide_pointer: false,
            pointer_hide_ms: 1500,
            pointer_show_px: 12.,
            pointer_show_ms: 500,
            pointer_dot: false,
            pointer_dot_not_grid: false,
            pointer_dot_ring: false,
            pointer_dot_color: [255, 255, 255, 255],
            pointer_dot_size: 12.,
            pointer_dot_opacity: 0.85,
            pointer_dot_soft_px: 3.,
            grid_show_marks: true,
            grid_keep_tag_mode: false,
            loading_mode: LoadingMode::Standard,
            cache_while_active: false,
            cache_when_unfocused: false,
            proxy_cache_mb: 1024,
            proxy_min_side: 3328,
            first_views_for_all: false,
            first_views_everywhere: true,
            first_views_watched: false,
            first_views_favorites: false,
            first_views_selected: false,
            first_view_folders: Vec::new(),
            proxy_cache_unlimited: false,
            proxy_keep_free_gb: 20,
            notify_read_failures: true,
            folder_gone_window: true,
            cache_alert_percent: 90,
            diagnostic_log: false,
            window_diagnostics: false,
            grid_start_mode: GridStartMode::Selection,
            grid_last_normal: false,
            grid_hold_ms: 250,
            gestures: false,
            gesture: crate::gesture::Gesture::LeftToRight,
            gesture_min_px: 120.,
            gesture_max_ms: 2000,
            gesture_trail: true,
            gesture_trail_color: [80, 220, 160, 220],
            gesture_trail_width: 3.,
            gesture_opens_tile: false,
            selection_flash: true,
            selection_toast: true,
            selection_toast_size: 28.,
            selection_toast_width: 560.,
            selection_toast_height: 140.,
            grid_hover_preview: false,
            hover_preview_ms: 600,
            hover_circle: false,
            hover_circle_pct: 50.,
            hover_circle_reveal_px: 60.,
            hover_circle_fade: true,
            hover_circle_opacity: 0.45,
            hover_circle_always: false,
            hover_circle_width: 1.5,
            magnify_on_move: true,
            magnify_at_once: false,
            low_latency_display: true,
            watch_folders: false,
            watched_folders: Vec::new(),
            watch_background: false,
            watch_while_active: false,
            watch_when_unfocused: true,
            watch_pace: WatchPace::Balanced,
            watch_use_journal: true,
            usn_autostart: false,
            preview_close_px: 24.,
            preview_close_ms: 400,
            preview_size: 85.,
            preview_close_top: true,
            preview_close_left: false,
            preview_close_right: false,
            preview_close_click: false,
            normal_keeps_selection: true,
            grid_page_order: Order::Sequential,
            sort_key: crate::sorting::SortKey::Name,
            sort_descending: false,
            grid_presets: Vec::new(),
            confirm_preset_remove: true,
            grid_wheel_pages: true,
            grid_wheel_down_next: false,
            grid_wheel_sideways: true,
            grid_sideways_left_next: false,
            show_favorites_button: true,
            thumbnail_cache_mb: 512,
            thumbnail_side: 512,
            thumbnails_kept_at: 0,
            thumbnail_sizes_made: vec![512],
            thumbnail_cache_dir: PathBuf::new(),
            delete_size: 100.,
            delete_color: [221, 55, 76, 255],
            delete_marked_recolor: false,
            exclusive_marks: false,
            delete_marked_grid: true,
            delete_marked_color: [96, 98, 104, 255],
            delete_opacity: 0.92,
            delete_border: true,
            delete_border_width: 2.,
            delete_border_color: [255, 150, 160, 255],
            close_angle: 45.,
            close_size: 26.,
            delete_close_opacity: 0.92,
            delete_undo_opacity: 0.92,
            delete_lock_opacity: 0.92,
            delete_undo_size: 26.,
            delete_lock_size: 22.,
            delete_lock_icon: 0.55,
            delete_marking_default: false,
            delete_small_show: "always".into(),
            delete_small_fade_in: 120.,
            delete_small_fade_out: 400.,
            delete_small_reveal_px: 0.,
            delete_counter: false,
            delete_counter_size: 16.,
            delete_counter_gap: 6.,
            delete_counter_opacity: 0.8,
            delete_pos_locked: false,
            move_size: 100.,
            move_opacity: 0.92,
            move_border: true,
            move_border_width: 2.,
            move_border_color: [90, 160, 255, 255],
            move_close_angle: 45.,
            move_close_size: 26.,
            move_close_opacity: 0.92,
            move_restore_opacity: 0.92,
            move_lock_opacity: 0.92,
            move_restore_size: 26.,
            move_lock_size: 22.,
            move_lock_icon: 0.55,
            move_marking_default: false,
            move_small_show: "always".into(),
            move_small_fade_in: 120.,
            move_small_fade_out: 400.,
            move_small_reveal_px: 0.,
            move_marked_color: [96, 98, 104, 255],
            trash_grid_marks: true,
            move_pos_locked: false,
            back_button: true,
            back_seconds: 12.,
            back_size: 76.,
            back_color: [38, 38, 44, 235],
            back_ring_color: [236, 202, 72, 255],
            back_ring_width: 4.,
            back_opacity: 0.92,
            back_text_size: 15.,
            back_pos: None,
            back_pos_locked: false,
            save_note_size: 14.,
            save_note_opacity: 0.95,
            save_note_pos: None,
            close_note_pos: None,
            float_lock: false,
            float_lock_size: 30.,
            float_lock_at: [0., 0.6],
            float_lock_color: [255, 255, 255, 255],
            float_lock_opacity: 0.3,
            delete_pos: None,
            destination: PathBuf::new(),
            move_expected: PathBuf::new(),
            verified_move: true,
            move_history_keep: 500,
            music: vec![],
            music_shuffle: false,
            volume: 0.7,
            cache_mb: 768,
            memory_use: None,
            upscale: Upscale::Linear,
            upscale_factor: 2,
            sharpen: 0.45,
            model_path: PathBuf::new(),
            ort_library: PathBuf::new(),
            tile_size: 128,
            backup_extra: PathBuf::new(),
            backup_days: [true; 7],
            backup_hour: 20,
            backup_minute: 0,
            backup_schedule: false,
            backup_exit: false,
            backup_keep: 14,
            restore_keeps_marks: false,
            shortcuts: [
                ("next", "ArrowRight"),
                ("previous", "ArrowLeft"),
                ("fullscreen", "F11"),
                ("open", "O"),
                ("settings", "S"),
                ("tags", "T"),
                ("thumbnails", "G"),
                ("delete", "Delete"),
                ("slideshow", "Space"),
                ("info", "I"),
                ("bar", "Tab"),
            ]
            .into_iter()
            .map(|(a, b)| (a.into(), b.into()))
            .collect(),
        }
    }
}
/// `path` as shown to the user: without Windows' `\\?\` prefix (`\\?\UNC\` → `\\`),
/// which canonical paths carry.
/// How a shown path's last folders stand out: on, how many, without the
/// separators between them, and their colour.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PathTail {
    pub on: bool,
    pub folders: u32,
    pub no_slashes: bool,
    pub color: [u8; 4],
}
impl Default for PathTail {
    fn default() -> Self {
        Self {
            on: true,
            folders: 1,
            no_slashes: false,
            color: [236, 202, 72, 255],
        }
    }
}
/// A shown path split into plain and coloured parts. `folder_end` is where
/// its folder part ends (the text after it, such as a file name, stays
/// plain); the last `tail.folders` folders before it are coloured, and with
/// `no_slashes` the separators between them become spaces.
pub fn path_segments(text: &str, folder_end: usize, tail: &PathTail) -> Vec<(String, bool)> {
    let folder_end = folder_end.min(text.len());
    let sep = |c: char| c == '\\' || c == '/';
    let folder = &text[..folder_end];
    let core = folder.trim_end_matches(sep);
    if !tail.on || tail.folders == 0 || core.is_empty() {
        return vec![(text.to_owned(), false)];
    }
    let mut start = core.len();
    let mut left = tail.folders;
    while left > 0 {
        match core[..start].trim_end_matches(sep).rfind(sep) {
            Some(i) => {
                start = i + 1;
                left -= 1;
            }
            None => {
                start = 0;
                break;
            }
        }
    }
    let mut coloured = core[start..].to_owned();
    if tail.no_slashes {
        coloured = coloured
            .split(sep)
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
    }
    let mut out = Vec::new();
    if start > 0 {
        out.push((core[..start].to_owned(), false));
    }
    out.push((coloured, true));
    let rest = &text[core.len()..];
    if !rest.is_empty() {
        out.push((rest.to_owned(), false));
    }
    out
}
pub fn shown_path(path: &Path) -> String {
    let s = path.display().to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s
    }
}
/// `path` without Windows' `\\?\` prefix (`\\?\UNC\` → `\\`): a moved
/// image's path as the move recorded it (the destination made canonical)
/// is then the one the folder's listing has.
pub fn plain_path(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(s) if s.starts_with(r"\\?\") => PathBuf::from(shown_path(path)),
        _ => path.to_path_buf(),
    }
}
/// `path` for what gives it to Windows as it is (a temporary file put in its
/// place): Windows takes a path of 260 letters or more only with `\\?\` before
/// it. (The standard library's own calls see to that.)
pub fn long_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        // Room for the name of a temporary file in a folder.
        const SHORT: usize = 200;
        if path.as_os_str().encode_wide().count() > SHORT {
            if let Some(long) = std::path::absolute(path).ok().and_then(|p| verbatim(&p)) {
                return long.into();
            }
        }
    }
    path.into()
}
/// Wine leaves some of the notices of a watched folder untold.
#[cfg(test)]
pub fn under_wine() -> bool {
    cfg!(windows) && std::env::var_os("WINEPREFIX").is_some()
}
/// The paths of what happened in `folders`, watched by their `long_path`, as the
/// folders themselves are written.
pub fn plain_event(
    event: notify::Result<notify::Event>,
    folders: &[PathBuf],
) -> notify::Result<notify::Event> {
    let mut event = event?;
    for path in &mut event.paths {
        if path.to_str().is_some_and(|p| p.starts_with(r"\\?\")) {
            *path = plain_path(path);
        }
        #[cfg(windows)]
        if let Some(full) = in_full(path, folders, stored_name) {
            *path = full;
        }
    }
    #[cfg(not(windows))]
    let _ = folders;
    Ok(event)
}
/// Windows tells of a file by its short name (`LONGNA~1.JPG`) when a program
/// used that, as the Recycle Bin does with long paths. By its full names it is
/// the image known here. One that has gone no longer has them: then what is
/// left is the folder it was in, to be listed again. None: `path` is right.
#[cfg(any(windows, test))]
fn in_full(
    path: &Path,
    folders: &[PathBuf],
    stored: impl Fn(&Path) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let folder = folders.iter().find(|f| path.starts_with(f))?;
    let below = path.strip_prefix(folder).ok()?;
    if !below.iter().any(is_short_name) {
        return None;
    }
    let mut full = folder.clone();
    for name in below {
        if is_short_name(name) {
            match stored(&full.join(name)) {
                Some(name) => full.push(name),
                None => return Some(full),
            }
        } else {
            full.push(name);
        }
    }
    Some(full)
}
/// `LONGNA~1.JPG`: at most 8 letters, a dot and 3, the number last.
#[cfg(any(windows, test))]
fn is_short_name(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let (stem, end) = name.split_once('.').unwrap_or((name, ""));
    let number = stem.rsplit_once('~').map_or("", |(_, number)| number);
    stem.chars().count() <= 8
        && end.chars().count() <= 3
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
}
/// An absolute path with `\\?\` before it.
#[cfg(any(windows, test))]
fn verbatim(path: &Path) -> Option<PathBuf> {
    let text = path.as_os_str().to_str()?;
    let bytes = text.as_bytes();
    if text.starts_with(r"\\?\") || text.starts_with(r"\\.\") {
        None
    } else if let Some(share) = text.strip_prefix(r"\\") {
        Some(format!(r"\\?\UNC\{share}").into())
    } else if bytes.get(1..3) == Some(br":\") {
        Some(format!(r"\\?\{text}").into())
    } else {
        None
    }
}
/// `path` as Windows itself writes it: each name with its stored letter case
/// and in full (not a short 8.3 name), `\` between them, no `\\?\` before.
/// Images are known by their path, so a folder typed in another way must not
/// make second ones of them. The drive letter and links on the way stay
/// (nothing is resolved), as does the name of a network share. Unchanged
/// when it cannot be read, and elsewhere than on Windows.
pub fn real_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let Ok(full) = std::path::absolute(path) else {
            return path.to_path_buf();
        };
        let real = respell(&plain_path(&full), stored_name);
        if real.as_os_str() == path.as_os_str() {
            return real;
        }
        // The very same file or folder still (a case-sensitive folder may
        // have both spellings; an end Windows trims may be part of a name).
        match (std::fs::canonicalize(path), std::fs::canonicalize(&real)) {
            (Ok(a), Ok(b)) if a.as_os_str() == b.as_os_str() => real,
            _ => path.to_path_buf(),
        }
    }
    #[cfg(not(windows))]
    path.to_path_buf()
}
/// `path` with each name below its root as `stored` has it (asked with the
/// path up to that name; none: as given), and the drive letter in capitals.
#[cfg(any(windows, test))]
fn respell(path: &Path, stored: impl Fn(&Path) -> Option<std::ffi::OsString>) -> PathBuf {
    use std::path::{Component, Prefix};
    let mut out = PathBuf::new();
    let mut parts = path.components();
    while let Some(part) = parts.next() {
        match part {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(letter) => {
                    out.push(format!("{}:", char::from(letter).to_ascii_uppercase()))
                }
                _ => {
                    out.push(prefix.as_os_str());
                    // A share alone has no separator after it.
                    if parts.clone().nth(1).is_none() {
                        return out;
                    }
                }
            },
            Component::Normal(name) => {
                let given = out.join(name);
                match stored(&given) {
                    Some(name) => out.push(name),
                    None => out = given,
                }
            }
            other => out.push(other),
        }
    }
    out
}
/// `path` by its short names, on a drive that has them.
#[cfg(all(windows, test))]
pub fn short_path(path: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut short = [0u16; 1024];
    // SAFETY: a path that ends in a zero, and room as told.
    let length = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(
            wide.as_ptr(),
            short.as_mut_ptr(),
            short.len() as u32,
        )
    } as usize;
    (length > 0 && length < short.len())
        .then(|| std::ffi::OsString::from_wide(&short[..length]).into())
}
/// The last name of `path` as its folder has it.
#[cfg(windows)]
fn stored_name(path: &Path) -> Option<std::ffi::OsString> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
    // These would search; no name has them.
    if path
        .as_os_str()
        .encode_wide()
        .any(|c| b"*?<>\"".iter().any(|w| u16::from(*w) == c))
    {
        return None;
    }
    let long = long_path(path);
    let wide: Vec<u16> = long.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut found: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    // The path ends in a zero, and the search is closed at once.
    unsafe {
        let search = FindFirstFileW(wide.as_ptr(), &mut found);
        if search == INVALID_HANDLE_VALUE {
            return None;
        }
        FindClose(search);
    }
    let length = found.cFileName.iter().position(|c| *c == 0)?;
    (length > 0).then(|| std::ffi::OsString::from_wide(&found.cFileName[..length]))
}
/// Whether there is something at `path`, by this very name: Windows also finds
/// it by the name it had before its letters' case was changed.
pub fn is_there(path: &Path) -> bool {
    path.exists() && is_name(path)
}
/// Whether what is at `path` is written so in its folder.
pub fn is_name(path: &Path) -> bool {
    #[cfg(windows)]
    let right = stored_name(path).is_none_or(|name| path.file_name() == Some(&name));
    #[cfg(not(windows))]
    let right = !path.as_os_str().is_empty();
    right
}
/// Whether `path` is `root` or inside it (on Windows case-insensitive,
/// without the `\\?\` prefix).
pub fn path_under(path: &Path, root: &Path) -> bool {
    if cfg!(windows) {
        let norm = |p: &Path| {
            // (Also `\\?\UNC\server\share` is `\\server\share`.)
            let s = shown_path(p).replace('/', "\\");
            s.trim_end_matches('\\').to_lowercase()
        };
        let (path, root) = (norm(path), norm(root));
        path == root || path.starts_with(&format!("{root}\\"))
    } else {
        path.starts_with(root)
    }
}
impl Settings {
    /// Longer side of thumbnails made now (px), one of `THUMBNAIL_SIDES`.
    pub fn thumbnail_side(&self) -> u32 {
        let wanted = self.thumbnail_side;
        THUMBNAIL_SIDES
            .into_iter()
            .min_by_key(|side| side.abs_diff(wanted))
            .unwrap_or(512)
    }
    /// Watched folders' own shares of the thumbnail cache (`first_views`:
    /// of the first-view cache).
    pub fn cache_pools(&self, first_views: bool) -> Vec<crate::thumbnail_cache::Pool> {
        self.watched_folders
            .iter()
            .map(|w| {
                crate::thumbnail_cache::Pool::new(
                    &w.path,
                    w.subfolders,
                    if first_views {
                        w.first_view_mb
                    } else {
                        w.thumbnail_mb
                    },
                    w.remove_oldest,
                )
            })
            .collect()
    }
    /// The first-view cache's budget (MiB) in Aggressive loading.
    pub fn proxy_budget_mb(&self) -> usize {
        if self.proxy_cache_unlimited {
            crate::thumbnail_cache::UNLIMITED_MB
        } else {
            self.proxy_cache_mb
        }
    }
    /// Free disk space the first-view cache leaves (bytes; 0: no check).
    pub fn proxy_keep_free(&self) -> u64 {
        if self.proxy_cache_unlimited {
            u64::from(self.proxy_keep_free_gb) << 30
        } else {
            0
        }
    }
    /// Whether the image at `path` gets a first view in the background
    /// (`first_views_for_all` in Aggressive loading, in a chosen folder).
    pub fn first_views_for(&self, path: &Path) -> bool {
        self.first_views_for_all
            && self.loading_mode == LoadingMode::Aggressive
            && (self.first_views_everywhere
                || (self.first_views_watched
                    && self.watched_folders.iter().any(|w| w.covers(path)))
                || (self.first_views_favorites
                    && self
                        .favorite_folders
                        .iter()
                        .any(|f| path_under(path, &f.path)))
                || (self.first_views_selected
                    && self.first_view_folders.iter().any(|f| path_under(path, f))))
    }
    /// Changes when the folders `first_views_for` covers change.
    pub fn first_view_scope_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (
            self.first_views_for_all,
            self.first_views_everywhere,
            self.first_views_watched,
            self.first_views_favorites,
            self.first_views_selected,
            &self.first_view_folders,
        )
            .hash(&mut h);
        if self.first_views_watched {
            for w in &self.watched_folders {
                (&w.path, w.subfolders).hash(&mut h);
            }
        }
        if self.first_views_favorites {
            for f in &self.favorite_folders {
                f.path.hash(&mut h);
            }
        }
        h.finish()
    }
    /// The settings a profile keeps, by their saved names.
    pub fn profile_values(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut values = match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        values.retain(|k, _| !PROFILE_EXCLUDED.contains(&k.as_str()));
        // With the Move grid open, the grid's own values (not the Move
        // grid's) belong to the profile.
        if let Some(saved) = &self.grid_own_saved {
            for (k, v) in saved {
                values.insert(k.clone(), v.clone());
            }
        }
        values
    }
    /// Sets the profile's settings; settings it does not have (newer than
    /// the profile) and values this version cannot read stay as they are.
    pub fn apply_profile_values(&mut self, values: &serde_json::Map<String, serde_json::Value>) {
        // With the Move grid open, the grid's settings go to the grid's
        // values kept aside; the Move grid keeps its own.
        let open = self.grid_own_saved.is_some();
        if let Some(saved) = &mut self.grid_own_saved {
            for (k, v) in values {
                if saved.contains_key(k) {
                    saved.insert(k.clone(), v.clone());
                }
            }
        }
        self.set_values(values, |k| {
            !PROFILE_EXCLUDED.contains(&k) && !(open && MOVE_GRID_OWN.contains(&k))
        });
        self.initialize_after_load();
    }
    /// These settings back to their defaults.
    pub fn reset_values(&mut self, keys: &[&str]) {
        let mut defaults = Settings::default();
        defaults.initialize_after_load();
        let values = defaults.values_of(keys);
        self.set_values(&values, |k| keys.contains(&k));
        self.initialize_after_load();
    }
    /// These settings, by their saved names.
    fn values_of(&self, keys: &[&str]) -> serde_json::Map<String, serde_json::Value> {
        let mut values = match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        values.retain(|k, _| keys.contains(&k.as_str()));
        values
    }
    /// The Move grid opens: its own values of the grid's settings replace
    /// the grid's (kept to come back; first time: the grid's own).
    pub fn enter_move_grid_settings(&mut self) {
        if self.grid_own_saved.is_some() {
            return;
        }
        let grid = self.values_of(MOVE_GRID_OWN);
        let mut own = grid.clone();
        for (k, v) in &self.move_grid_own {
            if own.contains_key(k) {
                own.insert(k.clone(), v.clone());
            }
        }
        self.set_values(&own, |k| MOVE_GRID_OWN.contains(&k));
        self.grid_own_saved = Some(grid);
    }
    /// The Move grid closes (or NoirView starts after closing with it open):
    /// its values are kept and the grid's come back.
    pub fn leave_move_grid_settings(&mut self) {
        let Some(grid) = self.grid_own_saved.take() else {
            return;
        };
        self.move_grid_own = self.values_of(MOVE_GRID_OWN);
        self.set_values(&grid, |k| MOVE_GRID_OWN.contains(&k));
    }
    /// Sets the values whose names `allowed` takes, each only when this
    /// version has and can read it.
    fn set_values(
        &mut self,
        values: &serde_json::Map<String, serde_json::Value>,
        allowed: impl Fn(&str) -> bool,
    ) {
        let Ok(serde_json::Value::Object(mut current)) = serde_json::to_value(&*self) else {
            return;
        };
        for (key, value) in values {
            if !allowed(key) || !current.contains_key(key) {
                continue;
            }
            let old = current.insert(key.clone(), value.clone());
            if serde_json::from_value::<Settings>(serde_json::Value::Object(current.clone()))
                .is_err()
            {
                if let Some(old) = old {
                    current.insert(key.clone(), old);
                }
            }
        }
        if let Ok(settings) = serde_json::from_value::<Settings>(serde_json::Value::Object(current))
        {
            *self = settings;
        }
    }
    /// A profile's settings: a saved one, or the defaults for "Default".
    pub fn profile_target(&self, name: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
        if name == DEFAULT_PROFILE {
            // As loaded: options that follow another until changed are set.
            let mut defaults = Settings::default();
            defaults.initialize_after_load();
            return Some(defaults.profile_values());
        }
        self.profiles
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.values.clone())
    }
    /// The settings that differ from the profile in use (none in use: 0).
    pub fn profile_differences(&self) -> usize {
        let Some(values) = self.profile_target(&self.active_profile) else {
            return 0;
        };
        let now = self.profile_values();
        values
            .iter()
            .filter(|(k, v)| now.get(*k).is_some_and(|n| !same_value(n, v)))
            .count()
    }
    pub fn tag_width(&self) -> f32 {
        let width = self.tags_max_width.unwrap_or(self.bar_width);
        if width.is_finite() {
            width.clamp(340., 1600.)
        } else {
            680.
        }
    }
    pub fn initialize_tag_width(&mut self) {
        self.tags_max_width = Some(self.tag_width());
    }
    /// Values derived once after loading saved settings.
    pub fn initialize_after_load(&mut self) {
        self.initialize_tag_width();
        // Before 0.1.45 one switch covered every control: keep that behaviour
        // for the trash button and the Settings window until changed.
        self.hover_trash.get_or_insert(self.hover);
        self.hover_settings.get_or_insert(self.hover);
        self.hover_move.get_or_insert(self.hover);
        self.bar_bottom_grid.get_or_insert(self.bar_bottom);
        // A budget changed by hand before Memory use existed stays as it was.
        self.memory_use.get_or_insert(if self.cache_mb == 768 {
            MemoryUse::Balanced
        } else {
            MemoryUse::Custom
        });
    }
    pub fn memory_use(&self) -> MemoryUse {
        self.memory_use.unwrap_or_default()
    }
    pub fn bar_bottom_grid(&self) -> f32 {
        self.bar_bottom_grid.unwrap_or(self.bar_bottom)
    }
    pub fn hover_trash(&self) -> bool {
        self.hover_trash.unwrap_or(self.hover)
    }
    pub fn hover_move(&self) -> bool {
        self.hover_move.unwrap_or(self.hover)
    }
    pub fn hover_settings(&self) -> bool {
        self.hover_settings.unwrap_or(self.hover)
    }
    pub fn view_mode(&self) -> DisplayMode {
        self.display_mode.unwrap_or(if self.fit {
            DisplayMode::Fit
        } else {
            DisplayMode::ShrinkOnly
        })
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub schema: u32,
    pub settings: Settings,
    pub tags: BTreeSet<String>,
    pub hidden_tags: BTreeSet<String>,
    /// None denotes a legacy mixed palette, whose origin was never recorded.
    pub manual_tags: Option<BTreeSet<String>>,
    #[serde(skip)]
    pub tag_revision: u64,
    pub photos: Photos,
    pub tracked_marks: crate::identity::TrackedMarks,
    /// The Favorite/Elite each image's own rating was last known to say.
    pub ratings: crate::ratings::KnownRatings,
    pub last_folder: Option<PathBuf>,
    /// The watched folders open as one list at the last close (their
    /// paths); empty: a folder was open.
    pub last_library: Vec<PathBuf>,
    pub last_image: Option<PathBuf>,
    pub last_grid: bool,
    pub last_backup_slot: Option<String>,
    /// The last move to the Recycle Bin (Restore deleted).
    pub last_deletion: Option<Deletion>,
    /// The Shuffle round of the folder open when NoirView was closed: the
    /// images already shown, so the round goes on after a restart.
    pub last_round: Option<LastRound>,
    /// The grid page on screen when NoirView was closed.
    pub last_page: Option<LastPage>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastRound {
    pub folder: PathBuf,
    pub seen: Vec<PathBuf>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastPage {
    /// Empty: the watched folders as one list.
    pub folder: PathBuf,
    /// The page's images.
    pub images: Vec<PathBuf>,
}
/// A profile: a name and the display and interaction settings it sets
/// (settings by their saved names; those not in it stay as they are).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub values: serde_json::Map<String, serde_json::Value>,
}

/// The built-in profile with the default display and interaction settings.
pub const DEFAULT_PROFILE: &str = "Default";

/// Settings a profile leaves alone: folders and files, folder watching and
/// the service, caches, backups, the graphics backend, diagnostics, the
/// profiles themselves and remembered places.
pub const PROFILE_EXCLUDED: &[&str] = &[
    "profiles",
    "settings_folded",
    "active_profile",
    "dialog_places",
    "move_grid_own",
    "grid_own_saved",
    "delete_pos",
    "move_pos",
    "back_pos",
    "favorite_places",
    "favorite_folders",
    "recursive",
    "watch_folders",
    "watched_folders",
    "watch_background",
    "watch_while_active",
    "watch_when_unfocused",
    "watch_pace",
    "watch_use_journal",
    "usn_autostart",
    "thumbnail_cache_dir",
    "thumbnail_cache_mb",
    "thumbnail_side",
    "thumbnails_kept_at",
    "thumbnail_sizes_made",
    "loading_mode",
    "cache_while_active",
    "cache_when_unfocused",
    "proxy_cache_mb",
    "proxy_min_side",
    "first_views_for_all",
    "first_views_everywhere",
    "first_views_watched",
    "first_views_favorites",
    "first_views_selected",
    "first_view_folders",
    "proxy_cache_unlimited",
    "proxy_keep_free_gb",
    "cache_mb",
    "memory_use",
    "animation_mb",
    "prefetch_ahead",
    "prefetch_behind",
    "history_limit",
    "destination",
    "move_expected",
    "verified_move",
    "marks_in_images",
    "music",
    "model_path",
    "ort_library",
    "tile_size",
    "backup_extra",
    "backup_days",
    "backup_hour",
    "backup_minute",
    "backup_schedule",
    "backup_exit",
    "backup_keep",
    "restore_keeps_marks",
    "graphics_backend",
    "low_latency_display",
    "remember_window",
    "diagnostic_log",
    "window_diagnostics",
    "grid_last_normal",
    "forget_deletion_on_close",
];

/// Equal settings values, numbers by value at f32 precision (60 and 60.0
/// alike; a saved and read back 0.92 is not exactly the f32 0.92).
pub(crate) fn same_value(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() <= 1e-6 * x.abs().max(y.abs()).max(1.),
            _ => x == y,
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_value(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| same_value(v, w)))
        }
        _ => a == b,
    }
}

/// Where browsing was in a folder: the image shown, the browsing order then,
/// and with Shuffle the images already shown in the round.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderPlace {
    pub image: PathBuf,
    /// Its place in the list, for when it is gone.
    pub index: usize,
    pub order: Order,
    pub seen: Vec<PathBuf>,
}

/// The grid's settings the Move grid has its own values of (Settings show
/// and change those while the Move grid is open).
pub const MOVE_GRID_OWN: &[&str] = &[
    "grid_hover_preview",
    "hover_preview_ms",
    "preview_size",
    "preview_close_px",
    "preview_close_ms",
    "preview_close_top",
    "preview_close_left",
    "preview_close_right",
    "preview_close_click",
    "preview_close_move_px",
    "preview_close_move_dir",
    "hover_circle",
    "hover_circle_pct",
    "hover_circle_reveal_px",
    "hover_circle_fade",
    "hover_circle_opacity",
    "hover_circle_always",
    "hover_circle_width",
    "grid_page_arrows",
    "grid_bar_bottom",
    "grid_bar_fixed_width",
    "grid_bar_colors",
    "grid_show_marks",
    "grid_marks_icons",
    "grid_keep_tag_mode",
    "grid_hold_ms",
    "selection_flash",
    "selection_toast",
    "selection_toast_size",
    "selection_toast_width",
    "selection_toast_height",
    "normal_keeps_selection",
    "grid_page_order",
    "grid_random_both",
    "grid_presets",
    "grid_wheel_pages",
    "grid_page_wrap",
    "grid_caption_range",
    "grid_caption_folder",
    "grid_caption_count",
    "magnify_on_move",
    "magnify_at_once",
];

/// A favorite folder: its name in the list (empty: the folder's name).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FavoriteFolder {
    pub name: String,
    pub path: PathBuf,
}
impl FavoriteFolder {
    pub fn label(&self) -> String {
        if self.name.trim().is_empty() {
            self.path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.path.display().to_string())
        } else {
            self.name.clone()
        }
    }
}
/// A move to the Recycle Bin that Restore deleted can undo.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Deletion {
    /// When it started (Unix seconds).
    pub at: i64,
    /// The images, with what NoirView knew of them (keywords, marks).
    pub items: Vec<(PathBuf, Option<PhotoMeta>)>,
    /// The mark that they were known to have in themselves.
    pub known: Vec<(PathBuf, crate::ratings::Mark)>,
}
/// Whether NoirView can write the path down (text in the library): a name
/// that is not valid Unicode, as some unpacking tools make, cannot be.
pub fn savable(path: &Path) -> bool {
    path.to_str().is_some()
}
impl Library {
    /// Without the paths that cannot be written down (`savable`), so that
    /// everything else can be saved.
    pub fn without_unsavable_paths(mut self) -> Self {
        let blank = |path: &mut PathBuf| {
            if !savable(path) {
                *path = PathBuf::new();
            }
        };
        let kept = |path: &mut Option<PathBuf>| {
            if path.as_deref().is_some_and(|p| !savable(p)) {
                *path = None;
            }
        };
        kept(&mut self.last_folder);
        kept(&mut self.last_image);
        self.last_library.retain(|p| savable(p));
        if let Some(deletion) = &mut self.last_deletion {
            deletion.items.retain(|(p, _)| savable(p));
            deletion.known.retain(|(p, _)| savable(p));
        }
        self.last_round = self.last_round.take().filter(|r| savable(&r.folder));
        if let Some(round) = &mut self.last_round {
            round.seen.retain(|p| savable(p));
        }
        self.last_page = self.last_page.take().filter(|p| savable(&p.folder));
        if let Some(page) = &mut self.last_page {
            page.images.retain(|p| savable(p));
        }
        let s = &mut self.settings;
        for path in [
            &mut s.thumbnail_cache_dir,
            &mut s.destination,
            &mut s.move_expected,
            &mut s.model_path,
            &mut s.ort_library,
            &mut s.backup_extra,
        ] {
            blank(path);
        }
        s.first_view_folders.retain(|p| savable(p));
        s.music.retain(|p| savable(p));
        s.watched_folders.retain(|f| savable(&f.path));
        s.favorite_folders.retain(|f| savable(&f.path));
        for places in s.favorite_places.values_mut() {
            places.retain(|folder, _| savable(folder));
            for place in places.values_mut() {
                blank(&mut place.image);
                place.seen.retain(|p| savable(p));
            }
        }
        let gone: Vec<PathBuf> = self
            .photos
            .keys()
            .filter(|p| !savable(p))
            .cloned()
            .collect();
        for path in gone {
            self.photos.remove(&path);
        }
        let gone: Vec<String> = self
            .tracked_marks
            .iter()
            .filter(|(_, m)| !savable(&m.path))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.tracked_marks.set(id, None);
        }
        self
    }
    /// Small application state; per-image records are persisted as deltas.
    pub fn header(&self) -> Self {
        Self {
            schema: self.schema,
            settings: self.settings.clone(),
            tags: self.tags.clone(),
            hidden_tags: self.hidden_tags.clone(),
            manual_tags: Some(self.manual_tags.clone().unwrap_or_default()),
            tag_revision: 0,
            photos: Photos::default(),
            tracked_marks: crate::identity::TrackedMarks::default(),
            ratings: crate::ratings::KnownRatings::default(),
            last_folder: self.last_folder.clone(),
            last_library: self.last_library.clone(),
            last_image: self.last_image.clone(),
            last_grid: self.last_grid,
            last_backup_slot: self.last_backup_slot.clone(),
            last_deletion: self.last_deletion.clone(),
            last_round: self.last_round.clone(),
            last_page: self.last_page.clone(),
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub tags: BTreeSet<String>,
    pub mode: FilterMode,
    pub favorite: bool,
    pub elite: bool,
    /// Only the images marked to move (single view), and / or those chosen
    /// in the grid's Move selected mode.
    pub marked: bool,
    pub chosen: bool,
    /// Only the images marked for the Recycle Bin (the single view's trash
    /// marks: their grid).
    pub trash: bool,
    /// The images `marked` / `chosen` / `trash` allow, filled in when a view
    /// is built.
    pub allowed: Option<std::sync::Arc<std::collections::HashSet<PathBuf>>>,
}
impl Filter {
    pub fn active(&self) -> bool {
        !self.tags.is_empty()
            || self.favorite
            || self.elite
            || self.marked
            || self.chosen
            || self.trash
    }
    /// `matches`, and among the images `marked` / `chosen` allow.
    pub fn matches_path(&self, path: &Path, m: &PhotoMeta) -> bool {
        self.allowed.as_ref().is_none_or(|a| a.contains(path)) && self.matches(m)
    }
    /// Gives the same images as `other` (both off counts as the same).
    pub fn matches_same(&self, other: &Filter) -> bool {
        (!self.active() && !other.active())
            || (self.tags == other.tags
                && self.mode == other.mode
                && self.favorite == other.favorite
                && self.elite == other.elite
                && self.marked == other.marked
                && self.chosen == other.chosen
                && self.trash == other.trash)
    }
    pub fn matches(&self, m: &PhotoMeta) -> bool {
        let tags = self.tags.is_empty()
            || match self.mode {
                FilterMode::All => self.tags.iter().all(|t| m.tags.contains(t)),
                FilterMode::Any => self.tags.iter().any(|t| m.tags.contains(t)),
                FilterMode::Exclude => !self.tags.iter().any(|t| m.tags.contains(t)),
            };
        tags && (!self.favorite || m.favorite) && (!self.elite || m.elite)
    }
}
/// The open folder's images, each path held once and shared (a cheap
/// clone): in the list's order, with an index by path for membership and
/// lookups. Editing a shared list copies it first (`Arc::make_mut`).
#[derive(Clone, Default)]
pub struct Files(std::sync::Arc<FilesInner>);
#[derive(Clone, Default)]
struct FilesInner {
    paths: Vec<PathBuf>,
    /// Places in `paths`, ordered by path.
    by_path: Vec<u32>,
}
impl FilesInner {
    fn index(&mut self) {
        let paths = &self.paths;
        let mut by_path: Vec<u32> = (0..paths.len() as u32).collect();
        by_path.sort_unstable_by(|a, b| paths[*a as usize].cmp(&paths[*b as usize]));
        self.by_path = by_path;
    }
    /// Where `path` is (or would go) in `by_path`.
    fn search(&self, path: &Path) -> Result<usize, usize> {
        self.by_path
            .binary_search_by(|i| self.paths[*i as usize].as_path().cmp(path))
    }
}
impl From<Vec<PathBuf>> for Files {
    fn from(paths: Vec<PathBuf>) -> Self {
        let mut inner = FilesInner {
            paths,
            by_path: Vec::new(),
        };
        inner.index();
        Self(std::sync::Arc::new(inner))
    }
}
impl FromIterator<PathBuf> for Files {
    fn from_iter<I: IntoIterator<Item = PathBuf>>(iter: I) -> Self {
        iter.into_iter().collect::<Vec<_>>().into()
    }
}
impl Deref for Files {
    type Target = [PathBuf];
    fn deref(&self) -> &Self::Target {
        &self.0.paths
    }
}
/// No place in a list.
pub const NOWHERE: u32 = u32::MAX;
/// Fewer than one of so many images are looked up one by one; more, in one
/// pass over the list.
const FEW: usize = 16;
impl Files {
    /// Every place, in path order (the order `Photos` keeps its records in).
    pub fn places_by_path(&self) -> &[u32] {
        &self.0.by_path
    }
    /// The place of `path` in the list.
    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.0
            .search(path)
            .ok()
            .map(|at| self.0.by_path[at] as usize)
    }
    pub fn contains(&self, path: &Path) -> bool {
        self.0.search(path).is_ok()
    }
    /// Adds `path` at the end; false when it is there already.
    pub fn push(&mut self, path: PathBuf) -> bool {
        let Err(at) = self.0.search(&path) else {
            return false;
        };
        let inner = std::sync::Arc::make_mut(&mut self.0);
        inner.by_path.insert(at, inner.paths.len() as u32);
        inner.paths.push(path);
        true
    }
    /// Adds the paths not there yet at the end, in their order; the index
    /// takes them in one merge. Returns how many were added.
    pub fn extend(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> usize {
        let mut seen = std::collections::HashSet::new();
        let new: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| !self.contains(p) && seen.insert(p.clone()))
            .collect();
        if new.is_empty() {
            return 0;
        }
        let added = new.len();
        let inner = std::sync::Arc::make_mut(&mut self.0);
        let first = inner.paths.len() as u32;
        inner.paths.extend(new);
        let paths = &inner.paths;
        let mut fresh: Vec<u32> = (first..paths.len() as u32).collect();
        fresh.sort_unstable_by(|a, b| paths[*a as usize].cmp(&paths[*b as usize]));
        let old = std::mem::take(&mut inner.by_path);
        let mut merged = Vec::with_capacity(old.len() + fresh.len());
        let (mut i, mut j) = (0, 0);
        while i < old.len() && j < fresh.len() {
            if paths[old[i] as usize] <= paths[fresh[j] as usize] {
                merged.push(old[i]);
                i += 1;
            } else {
                merged.push(fresh[j]);
                j += 1;
            }
        }
        merged.extend_from_slice(&old[i..]);
        merged.extend_from_slice(&fresh[j..]);
        inner.by_path = merged;
        added
    }
    /// Keeps the paths `keep` accepts, in order (the index is renumbered,
    /// not sorted again).
    pub fn retain(&mut self, keep: impl FnMut(&PathBuf) -> bool) {
        let kept: Vec<bool> = self.0.paths.iter().map(keep).collect();
        self.retain_places(&kept);
    }
    /// Those in `other` stay.
    pub fn retain_in(&mut self, other: &Files) {
        let places = self.places_in(other);
        let kept: Vec<bool> = places.iter().map(|p| *p != NOWHERE).collect();
        self.retain_places(&kept);
    }
    /// `gone` leave the list.
    pub fn remove_all(&mut self, gone: &std::collections::HashSet<&PathBuf>) {
        if gone.len() > self.len() / FEW {
            return self.retain(|p| !gone.contains(p));
        }
        let mut kept = vec![true; self.len()];
        for place in gone.iter().filter_map(|p| self.index_of(p)) {
            kept[place] = false;
        }
        self.retain_places(&kept);
    }
    /// For every place of this list the place of its image in `other`, or
    /// `NOWHERE`: one pass over both, as looking every path up in a long
    /// list takes many times longer.
    pub fn places_in(&self, other: &Files) -> Vec<u32> {
        if self.same(other) {
            return (0..self.len() as u32).collect();
        }
        // Both indexes are in path order.
        let mut there = vec![NOWHERE; self.len()];
        let (mine, theirs) = (self.places_by_path(), other.places_by_path());
        let (mut i, mut j) = (0, 0);
        while i < mine.len() && j < theirs.len() {
            let (a, b) = (&self[mine[i] as usize], &other[theirs[j] as usize]);
            let order = if a.as_os_str() == b.as_os_str() {
                std::cmp::Ordering::Equal
            } else {
                a.cmp(b)
            };
            if order.is_eq() {
                there[mine[i] as usize] = theirs[j];
            }
            i += usize::from(order.is_le());
            j += usize::from(order.is_ge());
        }
        there
    }
    /// Whether every image of `other` is in this list.
    pub fn has_all_of(&self, other: &Files) -> bool {
        other.len() <= self.len() && !other.places_in(self).contains(&NOWHERE)
    }
    fn retain_places(&mut self, kept: &[bool]) {
        if kept.iter().all(|k| *k) {
            return;
        }
        let inner = std::sync::Arc::make_mut(&mut self.0);
        let mut new_place = vec![u32::MAX; inner.paths.len()];
        let mut next = 0;
        for (i, k) in kept.iter().enumerate() {
            if *k {
                new_place[i] = next;
                next += 1;
            }
        }
        let mut at = 0;
        inner.paths.retain(|_| {
            at += 1;
            kept[at - 1]
        });
        inner.by_path.retain_mut(|i| {
            *i = new_place[*i as usize];
            *i != u32::MAX
        });
    }
    /// A new order of the same paths (a sort).
    pub fn reorder(&mut self, sort: impl FnOnce(&mut Vec<PathBuf>)) {
        let inner = std::sync::Arc::make_mut(&mut self.0);
        sort(&mut inner.paths);
        inner.index();
    }
    /// These images in the order they have in `old`, those not in it first
    /// (`new_first`) or last, in their own order.
    pub fn ordered_like(&self, old: &Files, new_first: bool) -> Files {
        let mine = self.places_by_path();
        let here = old.places_in(self);
        let mut known = vec![false; self.len()];
        for at in here.iter().filter(|at| **at != NOWHERE) {
            known[*at as usize] = true;
        }
        let mut order: Vec<u32> = Vec::with_capacity(self.len());
        let new = (0..self.len() as u32).filter(|at| !known[*at as usize]);
        if new_first {
            order.extend(new.clone());
        }
        order.extend(here.iter().filter(|at| **at != NOWHERE));
        if !new_first {
            order.extend(new);
        }
        let mut place = vec![NOWHERE; self.len()];
        for (to, from) in order.iter().enumerate() {
            place[*from as usize] = to as u32;
        }
        Files(std::sync::Arc::new(FilesInner {
            paths: order.iter().map(|at| self[*at as usize].clone()).collect(),
            by_path: mine.iter().map(|at| place[*at as usize]).collect(),
        }))
    }
    /// The same list (no copy was made since).
    pub fn same(&self, other: &Files) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}
/// A set of the open folder's images (a grid selection): one bit per place
/// in the `Files` it refers to, so selecting every image of a huge folder
/// costs a bit per image instead of a copied path. Paths not in that list
/// are kept by path. `rekey` moves it to a new list (by path; images no
/// longer there leave the selection).
#[derive(Clone, Default)]
pub struct Selection {
    files: Files,
    bits: Vec<u64>,
    count: usize,
    others: std::collections::HashSet<PathBuf>,
}
impl Selection {
    pub fn len(&self) -> usize {
        self.count + self.others.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn clear(&mut self) {
        self.bits.clear();
        self.count = 0;
        self.others.clear();
    }
    fn bit(&self, place: usize) -> bool {
        self.bits
            .get(place / 64)
            .is_some_and(|w| w & (1 << (place % 64)) != 0)
    }
    pub fn contains(&self, path: &Path) -> bool {
        match self.files.index_of(path) {
            Some(place) => self.bit(place),
            None => self.others.contains(path),
        }
    }
    /// False when it was there already.
    pub fn insert(&mut self, path: PathBuf) -> bool {
        if self.files.index_of(&path).is_none() {
            return self.others.insert(path);
        }
        self.add(&path)
    }
    /// `insert` without a copy of a path in the list.
    pub fn add(&mut self, path: &Path) -> bool {
        let Some(place) = self.files.index_of(path) else {
            return self.others.insert(path.to_path_buf());
        };
        self.fit();
        let word = &mut self.bits[place / 64];
        let mask = 1 << (place % 64);
        if *word & mask != 0 {
            return false;
        }
        *word |= mask;
        self.count += 1;
        true
    }
    /// False when it was not there.
    pub fn remove(&mut self, path: &Path) -> bool {
        let Some(place) = self.files.index_of(path) else {
            return self.others.remove(path);
        };
        let Some(word) = self.bits.get_mut(place / 64) else {
            return false;
        };
        let mask = 1 << (place % 64);
        if *word & mask == 0 {
            return false;
        }
        *word &= !mask;
        self.count -= 1;
        true
    }
    /// Every shown image, except those in `except` (images marked for
    /// deletion cannot receive tags): by place when both are over the
    /// shown list, without looking up paths.
    pub fn add_shown(&mut self, visible: &VisibleFiles, except: Option<&Selection>) {
        let by_place = self.files.same(&visible.files)
            && except.is_none_or(|e| e.files.same(&visible.files) && e.others.is_empty());
        if !by_place {
            for path in visible.iter() {
                if except.is_none_or(|e| !e.contains(path)) {
                    self.add(path);
                }
            }
            return;
        }
        self.fit();
        for place in visible.order.iter().map(|p| *p as usize) {
            if except.is_some_and(|e| e.bit(place)) {
                continue;
            }
            let word = &mut self.bits[place / 64];
            let mask = 1 << (place % 64);
            if *word & mask == 0 {
                *word |= mask;
                self.count += 1;
            }
        }
    }
    /// Bits for the whole list, allocated once (one bit per image).
    fn fit(&mut self) {
        let words = self.files.len().div_ceil(64);
        if self.bits.len() < words {
            self.bits.reserve_exact(words - self.bits.len());
            self.bits.resize(words, 0);
        }
    }
    fn places(&self) -> impl Iterator<Item = usize> + '_ {
        self.bits.iter().enumerate().flat_map(|(i, word)| {
            let mut w = *word;
            std::iter::from_fn(move || {
                (w != 0).then(|| {
                    let bit = w.trailing_zeros() as usize;
                    w &= w - 1;
                    i * 64 + bit
                })
            })
        })
    }
    /// The selected paths: in the list's order, then any outside it.
    pub fn iter(&self) -> impl Iterator<Item = &PathBuf> + '_ {
        self.places()
            .map(|place| &self.files[place])
            .chain(self.others.iter())
    }
    pub fn retain(&mut self, mut keep: impl FnMut(&PathBuf) -> bool) {
        let gone: Vec<usize> = self
            .places()
            .filter(|place| !keep(&self.files[*place]))
            .collect();
        for place in gone {
            self.bits[place / 64] &= !(1 << (place % 64));
            self.count -= 1;
        }
        self.others.retain(|p| keep(p));
    }
    /// `gone` leave the selection.
    pub fn remove_all(&mut self, gone: &std::collections::HashSet<&PathBuf>) {
        if gone.len() > self.len() / FEW {
            return self.retain(|p| !gone.contains(p));
        }
        for path in gone {
            self.remove(path);
        }
    }
    /// The same selection over `files`: images not in it leave. The list
    /// it referred to until now is returned (to be dropped off the UI
    /// thread), or nothing when `files` is that list already.
    pub fn rekey(&mut self, files: &Files) -> Option<Files> {
        if self.files.same(files) && self.others.is_empty() {
            return None;
        }
        let mut kept: Vec<usize> = if self.count > self.files.len() / FEW {
            let to = self.files.places_in(files);
            let to = self.places().map(|place| to[place]);
            to.filter(|to| *to != NOWHERE)
                .map(|to| to as usize)
                .collect()
        } else {
            let paths = self.places().map(|place| &self.files[place]);
            paths.filter_map(|p| files.index_of(p)).collect()
        };
        kept.extend(self.others.iter().filter_map(|p| files.index_of(p)));
        let old = std::mem::replace(&mut self.files, files.clone());
        self.clear();
        if !kept.is_empty() {
            self.fit();
        }
        for place in kept {
            if self.bits[place / 64] & (1 << (place % 64)) == 0 {
                self.bits[place / 64] |= 1 << (place % 64);
                self.count += 1;
            }
        }
        Some(old)
    }
    /// Heap bytes of the bits (for measurements).
    #[cfg(test)]
    pub fn bits_bytes(&self) -> usize {
        self.bits.capacity() * 8
    }
}
impl Extend<PathBuf> for Selection {
    fn extend<I: IntoIterator<Item = PathBuf>>(&mut self, iter: I) {
        for path in iter {
            self.insert(path);
        }
    }
}
impl FromIterator<PathBuf> for Selection {
    fn from_iter<I: IntoIterator<Item = PathBuf>>(iter: I) -> Self {
        let mut s = Selection::default();
        s.extend(iter);
        s
    }
}
impl PartialEq for Selection {
    fn eq(&self, other: &Selection) -> bool {
        self.len() == other.len() && self.iter().all(|p| other.contains(p))
    }
}
impl PartialEq<std::collections::HashSet<PathBuf>> for Selection {
    fn eq(&self, other: &std::collections::HashSet<PathBuf>) -> bool {
        self.len() == other.len() && other.iter().all(|p| self.contains(p))
    }
}
impl std::fmt::Debug for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}
/// Membership in the open folder's images.
pub trait Members {
    fn has(&self, path: &Path) -> bool;
}
impl Members for Files {
    fn has(&self, path: &Path) -> bool {
        self.contains(path)
    }
}
impl Members for std::collections::HashSet<PathBuf> {
    fn has(&self, path: &Path) -> bool {
        self.contains(path)
    }
}
impl std::fmt::Debug for Files {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Files({} images)", self.len())
    }
}
impl<'a> IntoIterator for &'a Files {
    type Item = &'a PathBuf;
    type IntoIter = std::slice::Iter<'a, PathBuf>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
/// Built when the visible result changes: places in the shared list, so no
/// path is copied. Position lookup never scans paths.
#[derive(Default)]
pub struct VisibleFiles {
    files: Files,
    /// Places in `files`, in display order.
    order: Vec<u32>,
    /// Display position of each place in `files`, or `HIDDEN`.
    place: Vec<u32>,
}
const HIDDEN: u32 = NOWHERE;
/// The images of a list by their number in another order (the background's
/// work): no path is copied.
#[derive(Default)]
pub struct ListInOrder {
    files: Files,
    order: Vec<u32>,
}
impl ListInOrder {
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn path_at(&self, at: usize) -> Option<PathBuf> {
        (self.order.get(at)).map(|place| self.files[*place as usize].clone())
    }
}
impl From<Vec<PathBuf>> for ListInOrder {
    fn from(paths: Vec<PathBuf>) -> Self {
        let order = (0..paths.len() as u32).collect();
        let files = paths.into();
        Self { files, order }
    }
}
impl From<Vec<PathBuf>> for VisibleFiles {
    fn from(paths: Vec<PathBuf>) -> Self {
        let files: Files = paths.into();
        let mut visible = VisibleFiles::over(files.clone());
        for i in 0..files.len() {
            visible.push(i);
        }
        visible
    }
}
impl VisibleFiles {
    /// An empty view over `files`, filled with `push`.
    pub(crate) fn over(files: Files) -> Self {
        let place = vec![HIDDEN; files.len()];
        Self {
            files,
            order: Vec::new(),
            place,
        }
    }
    /// Shows the image at `index` in the list next.
    pub(crate) fn push(&mut self, index: usize) {
        self.place[index] = self.order.len() as u32;
        self.order.push(index as u32);
    }
    pub(crate) fn files(&self) -> &Files {
        &self.files
    }
    /// The list place shown at a display position.
    pub(crate) fn place_at(&self, position: usize) -> Option<u32> {
        self.order.get(position).copied()
    }
    /// Whether the list place is shown.
    pub(crate) fn shows_place(&self, place: u32) -> bool {
        self.place.get(place as usize).is_some_and(|p| *p != HIDDEN)
    }
}
/// The seam the compact `scope::View` replaces: the program
/// reaches the shown images only through these, with the names `View` has.
impl VisibleFiles {
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
    /// The shown paths, borrowed, in order.
    pub fn iter(&self) -> impl Iterator<Item = &PathBuf> + '_ {
        self.order.iter().map(|i| &self.files[*i as usize])
    }
    pub fn path_at(&self, position: usize) -> Option<PathBuf> {
        self.order
            .get(position)
            .map(|i| self.files[*i as usize].clone())
    }
    pub fn position_of_path(&self, path: &Path) -> Option<usize> {
        self.files
            .index_of(path)
            .and_then(|i| self.place.get(i))
            .filter(|p| **p != HIDDEN)
            .map(|p| *p as usize)
    }
    pub fn first(&self) -> Option<PathBuf> {
        self.path_at(0)
    }
    pub fn last(&self) -> Option<PathBuf> {
        self.len().checked_sub(1).and_then(|at| self.path_at(at))
    }
    /// Paths of one page, as the grid needs them.
    pub fn page(&self, start: usize, count: usize) -> Vec<PathBuf> {
        self.order
            .iter()
            .skip(start)
            .take(count)
            .map(|i| self.files[*i as usize].clone())
            .collect()
    }
    /// The shown images from position `start` on, then those before it.
    pub fn listed_from(&self, start: usize) -> ListInOrder {
        let mut order = self.order.clone();
        order.rotate_left(start.min(self.len()));
        let files = self.files.clone();
        ListInOrder { files, order }
    }
    /// For every position of this view the one of its image in `other`, or
    /// `NOWHERE`.
    pub fn positions_in(&self, other: &VisibleFiles) -> Vec<u32> {
        let to = self.files.places_in(&other.files);
        let to = self.order.iter().map(|place| to[*place as usize]);
        // (`HIDDEN` is `NOWHERE`.)
        to.map(|to| other.place.get(to as usize).copied().unwrap_or(NOWHERE))
            .collect()
    }
    /// All shown paths in order (a copy for a selection or a move).
    pub fn all(&self) -> Vec<PathBuf> {
        self.page(0, usize::MAX)
    }
    /// The shown paths (tests).
    #[cfg(test)]
    pub fn as_slice(&self) -> Vec<PathBuf> {
        self.all()
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GridStartMode {
    #[default]
    Selection,
    Normal,
    LastUsed,
}
pub const DEFAULT_HISTORY_LIMIT: usize = 10_000;
#[derive(Default)]
pub struct Navigator {
    history: VecDeque<PathBuf>,
    history_limit: Option<usize>,
    cursor: usize,
    /// Shuffle rounds the images were shown in, by place in `files`.
    seen: HashMap<u32, u64>,
    /// The list `seen` numbers refer to.
    files: Files,
    cycle: u64,
    remaining: Vec<usize>,
    remaining_len: usize,
    slots: Vec<usize>,
    future: VecDeque<usize>,
    past: VecDeque<usize>,
    future_order: Option<Order>,
    backward: bool,
}
/// Sparse copy-on-write view of the shuffle pool. Looking ahead touches only the
/// bounded horizon, never clones the full collection or marks a photo as seen.
struct ShuffleLookahead<'a> {
    nav: &'a Navigator,
    len: usize,
    values: HashMap<usize, usize>,
    slots: HashMap<usize, usize>,
}
impl ShuffleLookahead<'_> {
    fn value(&self, slot: usize) -> usize {
        self.values
            .get(&slot)
            .copied()
            .unwrap_or(self.nav.remaining[slot])
    }
    fn remove(&mut self, index: usize) {
        let slot = self
            .slots
            .get(&index)
            .copied()
            .unwrap_or(self.nav.slots[index]);
        self.len -= 1;
        let other = self.value(self.len);
        self.values.insert(slot, other);
        self.values.insert(self.len, index);
        self.slots.insert(other, slot);
        self.slots.insert(index, self.len);
    }
}
impl Navigator {
    #[cfg(test)]
    pub fn reset(&mut self, files: &VisibleFiles, path: Option<&Path>) {
        self.history.clear();
        self.seen.clear();
        self.cursor = 0;
        self.future.clear();
        self.past.clear();
        self.future_order = None;
        self.backward = false;
        self.files = files.files().clone();
        if let Some(p) = path {
            self.history.push_back(p.into());
            if let Some(place) = files.files().index_of(p) {
                self.seen.insert(place as u32, self.cycle);
            }
        }
        self.rebuild_pool(files);
    }
    /// `seen` numbered for `files`' list (translated by path when the list
    /// was replaced; images no longer there are dropped).
    fn rekey(&mut self, files: &VisibleFiles) {
        if self.files.same(files.files()) {
            return;
        }
        let old = std::mem::take(&mut self.seen);
        let new = files.files();
        self.seen = old
            .into_iter()
            .filter_map(|(place, cycle)| {
                let path = self.files.get(place as usize)?;
                Some((new.index_of(path)? as u32, cycle))
            })
            .collect();
        self.files = new.clone();
    }
    /// `seen` by path (tests compare navigators over different lists).
    #[cfg(test)]
    pub(crate) fn seen_paths(&self) -> HashMap<PathBuf, u64> {
        self.seen
            .iter()
            .filter_map(|(place, cycle)| Some((self.files.get(*place as usize)?.clone(), *cycle)))
            .collect()
    }
    fn rebuild_pool(&mut self, files: &VisibleFiles) {
        self.rekey(files);
        self.remaining = (0..files.len()).collect();
        self.slots = (0..files.len()).collect();
        self.remaining_len = files.len();
        for i in 0..files.len() {
            let shown =
                files.place_at(i).and_then(|place| self.seen.get(&place)) == Some(&self.cycle);
            if shown {
                self.remove_candidate(i);
            }
        }
    }
    fn remove_candidate(&mut self, index: usize) {
        let slot = self.slots[index];
        if slot < self.remaining_len {
            self.remaining_len -= 1;
            let other = self.remaining[self.remaining_len];
            self.remaining.swap(slot, self.remaining_len);
            self.slots[other] = slot;
            self.slots[index] = self.remaining_len;
        }
    }
    fn mark_seen(&mut self, files: &VisibleFiles, index: usize) {
        self.rekey(files);
        let Some(place) = files.place_at(index) else {
            return;
        };
        self.seen.insert(place, self.cycle);
        self.remove_candidate(index);
    }
    #[cfg(test)]
    pub fn retain(&mut self, files: &VisibleFiles) {
        self.future.clear();
        self.past.clear();
        let old = self.cursor;
        let before = self
            .history
            .iter()
            .enumerate()
            .filter(|(i, p)| *i <= old && files.position_of_path(p).is_some())
            .count();
        self.history.retain(|p| files.position_of_path(p).is_some());
        self.cursor = before.saturating_sub(1);
        self.rekey(files);
        self.seen.retain(|place, _| files.shows_place(*place));
        self.rebuild_pool(files);
    }
    /// An image shown without browsing (Go to, the grid's big image,
    /// recently viewed): browsing starts again from it in both directions
    /// (In order: its neighbours, not the images browsed before the jump).
    pub fn jump(&mut self, files: &VisibleFiles, path: &Path) {
        if self.history.get(self.cursor).map(PathBuf::as_path) == Some(path) {
            return;
        }
        self.history.clear();
        self.history.push_back(path.to_path_buf());
        self.cursor = 0;
        self.future.clear();
        self.past.clear();
        // (The shuffle pool covers the list once the view is built.)
        if let Some(i) = files
            .position_of_path(path)
            .filter(|i| *i < self.slots.len())
        {
            self.mark_seen(files, i);
        }
        self.trim_history();
    }
    /// The images shown in the current Shuffle round.
    pub fn round_seen(&self) -> Vec<PathBuf> {
        self.seen
            .iter()
            .filter(|(_, cycle)| **cycle == self.cycle)
            .filter_map(|(place, _)| self.files.get(*place as usize).cloned())
            .collect()
    }
    /// Browsing goes on from a saved place: `seen` were already shown in
    /// this Shuffle round (images gone since are left out; images added
    /// since are still to come), and `current` is shown now.
    pub fn resume(&mut self, files: &VisibleFiles, seen: &[PathBuf], current: &Path) {
        self.history.clear();
        self.cursor = 0;
        self.future.clear();
        self.past.clear();
        self.backward = false;
        self.seen.clear();
        self.files = files.files().clone();
        for p in seen.iter().filter(|p| files.position_of_path(p).is_some()) {
            if let Some(place) = files.files().index_of(p) {
                self.seen.insert(place as u32, self.cycle);
            }
        }
        self.rebuild_pool(files);
        self.jump(files, current);
    }
    /// A new start: nothing shown yet in this round, no history.
    pub fn start_over(&mut self, files: &VisibleFiles) {
        self.history.clear();
        self.cursor = 0;
        self.future.clear();
        self.past.clear();
        self.backward = false;
        self.seen.clear();
        self.rebuild_pool(files);
    }
    pub fn history_len(&self) -> usize {
        self.history.len()
    }
    pub fn history_limit(&self) -> usize {
        self.history_limit.unwrap_or(DEFAULT_HISTORY_LIMIT)
    }
    pub fn set_history_limit(&mut self, limit: usize) -> bool {
        let limit = limit.clamp(2, 100_000);
        let changed = self.history_limit() != limit;
        self.history_limit = Some(limit);
        if changed {
            self.trim_history();
            if self.history.capacity() > limit.saturating_mul(2) {
                self.history.shrink_to(limit);
            }
        }
        changed
    }
    fn trim_history(&mut self) {
        let limit = self.history_limit();
        // Keep the current image and its nearest recorded visits. At a growing
        // edge only the opposite edge is discarded, preserving the active plan.
        while self.history.len() > limit {
            if self.cursor > self.history.len() - 1 - self.cursor {
                self.history.pop_front();
                self.cursor -= 1;
                self.past.clear();
            } else {
                self.history.pop_back();
                self.future.clear();
            }
        }
    }
    fn set_order(&mut self, order: Order, current: Option<&Path>) {
        if self.future_order != Some(order) {
            // A different order starts one new trail at the displayed image in
            // BOTH directions. Shuffle seen/cycle state remains independent.
            if self.future_order.is_some() {
                let anchor = current
                    .map(Path::to_path_buf)
                    .or_else(|| self.history.get(self.cursor).cloned());
                self.history.clear();
                if let Some(anchor) = anchor {
                    self.history.push_back(anchor);
                }
                self.cursor = 0;
            }
            self.future.clear();
            self.past.clear();
            self.future_order = Some(order);
        }
    }
    pub fn previous(
        &mut self,
        files: &VisibleFiles,
        current: Option<&Path>,
        order: Order,
    ) -> Option<PathBuf> {
        self.set_order(order, current);
        self.backward = true;
        if self.cursor > 0 {
            self.cursor -= 1;
            return self.history.get(self.cursor).cloned();
        }
        if files.is_empty() {
            return None;
        }
        self.prepare_plan(files, order, true, 1, current);
        let index = self.past.pop_front()?;
        self.commit(files, order, index);
        let p = files.path_at(index)?;
        self.history.push_front(p.clone());
        self.trim_history();
        // The opposite plan was hypothetical before this new committed visit.
        self.future.clear();
        Some(p)
    }
    pub fn next(
        &mut self,
        files: &VisibleFiles,
        current: Option<&Path>,
        order: Order,
    ) -> Option<PathBuf> {
        self.set_order(order, current);
        self.backward = false;
        if files.is_empty() {
            return None;
        }
        if self.cursor + 1 < self.history.len() {
            self.cursor += 1;
            return self.history.get(self.cursor).cloned();
        }
        self.prepare_plan(files, order, false, 1, current);
        let index = self.future.pop_front()?;
        self.commit(files, order, index);
        let p = files.path_at(index)?;
        self.history.push_back(p.clone());
        self.cursor = self.history.len() - 1;
        self.trim_history();
        self.past.clear();
        Some(p)
    }
    fn commit(&mut self, files: &VisibleFiles, order: Order, index: usize) {
        // Advance epochs only for an actual new visit, never when planning or
        // replaying history. Both boundaries share one no-repeat shuffle pool.
        if order == Order::Shuffle && self.remaining_len == 0 {
            if self.cycle == u64::MAX {
                self.seen.clear();
                self.cycle = 0;
            } else {
                self.cycle += 1;
            }
            self.remaining_len = files.len();
        }
        self.mark_seen(files, index);
    }
    fn prepare_plan(
        &mut self,
        files: &VisibleFiles,
        order: Order,
        backward: bool,
        count: usize,
        current: Option<&Path>,
    ) {
        self.set_order(order, current);
        let existing = if backward { &self.past } else { &self.future };
        if files.is_empty() || existing.len() >= count {
            return;
        }
        let mut planned = existing.clone();
        let boundary = if backward {
            self.history.front()
        } else {
            self.history.back()
        };
        let mut previous = boundary
            .map(PathBuf::as_path)
            .or(current)
            .and_then(|p| files.position_of_path(p))
            .unwrap_or(0);
        let mut pool = ShuffleLookahead {
            nav: self,
            len: self.remaining_len,
            values: HashMap::new(),
            slots: HashMap::new(),
        };
        let mut rng = rand::thread_rng();
        for step in 0..count {
            let rollover = order == Order::Shuffle && pool.len == 0;
            if rollover {
                pool.len = files.len();
            }
            let index = if let Some(index) = planned.get(step) {
                *index
            } else {
                let index = match order {
                    Order::Sequential => {
                        if backward {
                            (previous + files.len() - 1) % files.len()
                        } else {
                            (previous + 1) % files.len()
                        }
                    }
                    Order::Random => rng.gen_range(0..files.len()),
                    Order::Shuffle => {
                        let slot = if rollover && files.len() > 1 {
                            let excluded = pool
                                .slots
                                .get(&previous)
                                .copied()
                                .unwrap_or(self.slots[previous]);
                            let slot = rng.gen_range(0..pool.len - 1);
                            if slot >= excluded {
                                slot + 1
                            } else {
                                slot
                            }
                        } else {
                            rng.gen_range(0..pool.len)
                        };
                        pool.value(slot)
                    }
                };
                planned.push_back(index);
                index
            };
            if order == Order::Shuffle {
                pool.remove(index);
            }
            previous = index;
        }
        if backward {
            self.past = planned;
        } else {
            self.future = planned;
        }
    }
    /// Likely targets in priority order. History is read without moving its cursor;
    /// Boundary plans are committed only by actual Next/Previous navigation.
    pub fn prefetch(
        &mut self,
        files: &VisibleFiles,
        current: Option<&Path>,
        order: Order,
        ahead: usize,
        behind: usize,
    ) -> Vec<PathBuf> {
        if files.is_empty() {
            return Vec::new();
        }
        let ahead = ahead.min(32);
        let behind = behind.min(32);
        let (forward, backward) = if self.backward {
            (behind, ahead)
        } else {
            (ahead, behind)
        };
        self.set_order(order, current);
        let history_forward = self.history.len().saturating_sub(self.cursor + 1);
        self.prepare_plan(
            files,
            order,
            false,
            forward.saturating_sub(history_forward),
            current,
        );
        self.prepare_plan(
            files,
            order,
            true,
            backward.saturating_sub(self.cursor),
            current,
        );
        let mut next = Vec::new();
        next.extend(
            self.history
                .iter()
                .skip(self.cursor + 1)
                .take(forward)
                .cloned(),
        );
        next.extend(
            self.future
                .iter()
                .take(forward.saturating_sub(next.len()))
                .filter_map(|&i| files.path_at(i)),
        );
        let mut previous: Vec<_> = self
            .history
            .iter()
            .take(self.cursor)
            .rev()
            .take(backward)
            .cloned()
            .collect();
        previous.extend(
            self.past
                .iter()
                .take(backward.saturating_sub(previous.len()))
                .filter_map(|&i| files.path_at(i)),
        );
        let (first, second) = if self.backward {
            (previous, next)
        } else {
            (next, previous)
        };
        let mut seen = std::collections::HashSet::new();
        first
            .into_iter()
            .chain(second)
            .filter(|p| Some(p.as_path()) != current && seen.insert(p.clone()))
            .collect()
    }
}
/// Extensions of the images shown. (Browsers on Windows save some JPEG images
/// as `.jfif`.)
pub const IMAGE_EXTENSIONS: [&str; 11] = [
    "png", "jpg", "jpeg", "jfif", "jpe", "webp", "bmp", "gif", "tif", "tiff", "ico",
];
const JPEG_EXTENSIONS: [&str; 4] = ["jpg", "jpeg", "jfif", "jpe"];
fn extension_in(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| list.iter().any(|e| s.eq_ignore_ascii_case(e)))
}
pub fn supported(path: &Path) -> bool {
    extension_in(path, &IMAGE_EXTENSIONS)
}
/// `tempfile`'s staging files (".tmpXXXXXX"), as keyword saves and moves
/// write them.
pub fn is_temporary(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(".tmp"))
}
/// Whether the name says JPEG.
pub fn named_jpeg(path: &Path) -> bool {
    extension_in(path, &JPEG_EXTENSIONS)
}
/// Size and modification time as the directory listing gives them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listed {
    pub len: u64,
    pub modified: Option<std::time::SystemTime>,
    pub created: Option<std::time::SystemTime>,
}
/// One entry of a folder walk.
pub enum ScanEntry {
    /// A file, with its size and time when the listing had them.
    File(PathBuf, Option<Listed>),
    /// A folder or anything else that is not an image file.
    Other,
    /// An entry that could not be read; depth 0 is the opened folder itself.
    Failed { depth: usize, message: String },
}
/// The images of a folder (sorted by path) and what could not be read.
#[derive(Debug, Default, PartialEq)]
pub struct Scanned {
    pub paths: Vec<PathBuf>,
    /// Each image's fingerprint (with its `.xmp` sidecar) from the listing,
    /// for checking the keyword cache without asking the file system again.
    pub listed: HashMap<PathBuf, crate::keyword_index::Fingerprint>,
    /// Each image's creation time from the listing (where it has one).
    pub created: HashMap<PathBuf, std::time::SystemTime>,
    /// Entries below the opened folder that could not be read and were skipped.
    pub skipped: usize,
    pub first_skipped: Option<String>,
}
impl Scanned {
    /// The note for skipped entries, if any.
    pub fn skip_note(&self) -> Option<String> {
        (self.skipped > 0).then(|| {
            format!(
                "{} unreadable item(s) in the folder were skipped ({})",
                self.skipped,
                self.first_skipped.as_deref().unwrap_or("no details")
            )
        })
    }
}
pub fn scan(folder: &Path, recursive: bool) -> anyhow::Result<Scanned> {
    let walk = walkdir::WalkDir::new(folder)
        .follow_links(false)
        .max_depth(if recursive { usize::MAX } else { 1 })
        .into_iter()
        .map(|item| match item {
            Ok(e) if e.file_type().is_file() => {
                // On Windows the listing carries size and time already;
                // elsewhere asking here would only delay the file list.
                let listed = LISTING_HAS_METADATA
                    .then(|| e.metadata().ok())
                    .flatten()
                    .map(|m| Listed {
                        len: m.len(),
                        modified: m.modified().ok(),
                        created: m.created().ok(),
                    });
                ScanEntry::File(e.into_path(), listed)
            }
            Ok(_) => ScanEntry::Other,
            Err(e) => ScanEntry::Failed {
                depth: e.depth(),
                message: e.to_string(),
            },
        });
    collect_scan(walk)
}
/// Keeps the supported image files; an unreadable entry below the opened
/// folder is counted and skipped, the opened folder itself unreadable is an
/// error.
pub fn collect_scan(entries: impl IntoIterator<Item = ScanEntry>) -> anyhow::Result<Scanned> {
    let mut scanned = Scanned::default();
    let mut stamps = Vec::new();
    let mut sidecars = HashMap::new();
    for entry in entries {
        match entry {
            ScanEntry::File(path, listed) if supported(&path) => {
                stamps.push(listed);
                scanned.paths.push(path);
            }
            ScanEntry::File(path, Some(listed)) if is_sidecar(&path) => {
                sidecars.insert(listing_key(&path), listed);
            }
            ScanEntry::File(..) | ScanEntry::Other => {}
            ScanEntry::Failed { depth: 0, message } => anyhow::bail!(message),
            ScanEntry::Failed { message, .. } => {
                scanned.skipped += 1;
                scanned.first_skipped.get_or_insert(message);
            }
        }
    }
    for (path, listed) in scanned.paths.iter().zip(stamps) {
        if let Some(listed) = listed {
            if let Some(created) = listed.created {
                scanned.created.insert(path.clone(), created);
            }
            let sidecar = sidecars
                .get(&listing_key(&crate::metadata::sidecar(path)))
                .copied();
            scanned.listed.insert(
                path.clone(),
                crate::keyword_index::Fingerprint::listed(listed, sidecar),
            );
        }
    }
    scanned
        .paths
        .sort_by_cached_key(|p| p.to_string_lossy().to_lowercase());
    Ok(scanned)
}
/// Whether the directory listing gives size and time without a system call
/// per file (Windows); tests use it everywhere.
const LISTING_HAS_METADATA: bool = cfg!(any(windows, test));
fn is_sidecar(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("xmp"))
}
/// A path as the file system compares it: Windows ignores case.
fn listing_key(path: &Path) -> std::ffi::OsString {
    if cfg!(windows) {
        path.to_string_lossy().to_lowercase().into()
    } else {
        path.as_os_str().to_owned()
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn marks_follow_what_another_window_saved() {
        let meta = |mark: u8, id: Option<&str>, tag: Option<&str>| PhotoMeta {
            favorite: mark == 1,
            elite: mark == 2,
            identity: id.map(Into::into),
            tags: tag.into_iter().map(String::from).collect(),
            rebound_from: None,
        };
        let photos = |records: &[(&str, PhotoMeta)]| Photos {
            records: (records.iter())
                .map(|(path, meta)| (path.into(), meta.clone()))
                .collect(),
            ..Default::default()
        };
        let mut mine = photos(&[
            ("a", meta(1, None, Some("sea"))),
            ("b", meta(0, None, Some("sky"))),
            ("c", meta(2, Some("1"), None)),
            ("e", meta(2, None, Some("sun"))),
            ("f", meta(1, None, None)),
            ("h", meta(1, None, None)),
        ]);
        mine.save_again(Path::new("f"));
        let saved = photos(&[
            ("a", meta(1, None, None)),
            ("c", meta(2, Some("2"), None)),
            ("d", meta(1, Some("3"), None)),
            ("f", meta(2, None, None)),
            ("g", meta(2, None, None)),
        ]);
        assert_eq!(mine.follow(saved.clone()), (true, vec![]));
        let after = photos(&[
            ("a", meta(1, None, Some("sea"))),
            ("b", meta(0, None, Some("sky"))),
            ("c", meta(2, Some("2"), None)),
            ("d", meta(1, Some("3"), None)),
            ("e", meta(0, None, Some("sun"))),
            ("f", meta(1, None, None)),
            ("g", meta(2, None, None)),
        ]);
        assert_eq!(*mine, *after);
        assert_eq!(mine.follow(saved), (false, vec![]));
        assert_eq!(*mine, *after);
    }
    #[test]
    fn a_typed_path_gets_the_stored_names() {
        let stored = |path: &Path| match path.file_name()?.to_str()? {
            "summer" => Some("Summer".into()),
            "LONGNA~1.JPG" => Some("Long name.jpg".into()),
            _ => None,
        };
        // Each name is asked with the path corrected so far; an unknown one
        // stays as given.
        assert_eq!(
            respell(Path::new("/photos/summer/x/LONGNA~1.JPG"), stored),
            PathBuf::from("/photos/Summer/x/Long name.jpg")
        );
        assert_eq!(respell(Path::new("/"), stored), PathBuf::from("/"));
    }
    /// A moved image's path (`\\?\` before it) and the listed folder's.
    #[cfg(windows)]
    #[test]
    fn a_folder_is_the_same_in_both_of_its_forms() {
        for (path, root, under) in [
            (r"\\?\C:\Photos\a.jpg", r"c:\photos\", true),
            (r"\\?\UNC\nas\Photos\a.jpg", r"\\NAS\photos", true),
            (r"\\nas\photos\a.jpg", r"\\?\UNC\nas\photos", true),
            (r"\\nas\photos2\a.jpg", r"\\?\UNC\nas\photos", false),
            (r"C:\Photos\a.jpg", r"C:\", true),
        ] {
            assert_eq!(
                path_under(Path::new(path), Path::new(root)),
                under,
                "{path}"
            );
        }
    }
    /// The same folder and image have one path, however they were typed.
    #[cfg(windows)]
    #[test]
    fn a_typed_folder_is_as_windows_writes_it() {
        let dir = tempfile::tempdir().unwrap();
        let base = real_path(dir.path());
        assert!(base.is_dir());
        let folder = base.join("Summer Trip Ä");
        std::fs::create_dir(&folder).unwrap();
        let image = folder.join("First Image.JPG");
        std::fs::write(&image, b"x").unwrap();
        for real in [&folder, &image] {
            let text = real.to_str().unwrap();
            for typed in [
                text.to_owned(),
                text.to_lowercase(),
                text.to_uppercase(),
                text.replace('\\', "/"),
                format!(r"\\?\{text}"),
                format!(
                    r"{}\.\..\{}",
                    folder.display(),
                    &text[base.to_str().unwrap().len() + 1..]
                ),
            ] {
                assert_eq!(
                    real_path(Path::new(&typed)).as_os_str(),
                    real.as_os_str(),
                    "{typed}"
                );
            }
            // Its short name, on a drive that has them.
            let short = short_path(real).unwrap();
            assert_eq!(real_path(&short).as_os_str(), real.as_os_str(), "{short:?}");
        }
        assert_eq!(
            real_path(&PathBuf::from(format!("{}\\", folder.display()))).as_os_str(),
            folder.as_os_str()
        );
        // The drive itself, and what is not there.
        let drive: String = base.to_str().unwrap().chars().take(3).collect();
        assert_eq!(
            real_path(Path::new(&drive.to_lowercase())).as_os_str(),
            drive.to_uppercase().as_str()
        );
        let missing = folder.join("missing");
        assert_eq!(real_path(&missing), missing);
        // A share alone and a folder on it (nothing there answers).
        let none = |_: &Path| None;
        for path in [
            r"\\server\share",
            r"\\server\share\Photos",
            r"C:\",
            r"C:\a\b",
        ] {
            assert_eq!(respell(Path::new(path), none).as_os_str(), path);
        }
        assert_eq!(respell(Path::new("c:/a/b/"), none).as_os_str(), r"C:\a\b");
    }
    #[test]
    fn what_windows_tells_by_a_short_name_is_the_image_itself() {
        for (name, short) in [
            ("LONGNA~1.JPG", true),
            ("LO1A2B~12.WEB", false),
            ("LO1A2~12.WEB", true),
            ("FOLDER~1", true),
            ("a long name~1.jpg", false),
            ("a~b.jpg", false),
            ("a~.jpg", false),
            ("a~1.jpeg", false),
            ("a.jpg", false),
        ] {
            assert_eq!(is_short_name(name.as_ref()), short, "{name}");
        }
        let folders = [PathBuf::from("/p/ANOTHE~1"), PathBuf::from("/p/photos")];
        // (Windows joins names with its own `\\`.)
        let text = |path: &Path| path.to_str().unwrap().replace('\\', "/");
        let stored = |path: &Path| match text(path).as_str() {
            "/p/photos/LONGNA~1.JPG" => Some("long name one.jpeg".into()),
            "/p/photos/SUBFOL~1" => Some("subfolder 1".into()),
            "/p/photos/subfolder 1/LONGNA~2.JPG" => Some("long name two.jpg".into()),
            "/p/photos/own~1.jpg" => Some("own~1.jpg".into()),
            _ => None,
        };
        let full = |path: &str| in_full(Path::new(path), &folders, stored).map(|p| text(&p));
        for (told, is) in [
            (
                "/p/photos/LONGNA~1.JPG",
                Some("/p/photos/long name one.jpeg"),
            ),
            (
                "/p/photos/SUBFOL~1/LONGNA~2.JPG",
                Some("/p/photos/subfolder 1/long name two.jpg"),
            ),
            ("/p/photos/own~1.jpg", Some("/p/photos/own~1.jpg")),
            // Gone: its folder is listed again.
            ("/p/photos/LONGNA~3.JPG", Some("/p/photos")),
            (
                "/p/photos/SUBFOL~1/LONGNA~1.JPG",
                Some("/p/photos/subfolder 1"),
            ),
            ("/p/photos/a.jpg", None),
            ("/p/photos", None),
            // (The folder watched is as it was opened.)
            ("/p/ANOTHE~1/a.jpg", None),
            ("/elsewhere/LONGNA~1.JPG", None),
        ] {
            assert_eq!(full(told).as_deref(), is, "{told}");
        }
    }
    #[test]
    fn a_shown_path_colours_its_last_folders() {
        let t = |folders, no_slashes| PathTail {
            on: true,
            folders,
            no_slashes,
            color: [0; 4],
        };
        let parts = |text: &str, end, tail| path_segments(text, end, &tail);
        let p = r"C:\Pics\2024\Summer\a.jpg";
        let end = p.rfind('\\').unwrap() + 1;
        assert_eq!(
            parts(p, end, t(1, false)),
            vec![
                (r"C:\Pics\2024\".to_owned(), false),
                ("Summer".to_owned(), true),
                (r"\a.jpg".to_owned(), false)
            ]
        );
        assert_eq!(
            parts(p, end, t(2, true)),
            vec![
                (r"C:\Pics\".to_owned(), false),
                ("2024 Summer".to_owned(), true),
                (r"\a.jpg".to_owned(), false)
            ]
        );
        // A folder path: all of it is the folder part.
        let f = "/home/a/kept/";
        assert_eq!(
            parts(f, f.len(), t(1, false)),
            vec![
                ("/home/a/".to_owned(), false),
                ("kept".to_owned(), true),
                ("/".to_owned(), false)
            ]
        );
        // More folders than the path has: all of it.
        assert_eq!(
            parts("D:/x", 4, t(5, false)),
            vec![("D:/x".to_owned(), true)]
        );
        let mut off = t(1, false);
        off.on = false;
        assert_eq!(parts(p, end, off), vec![(p.to_owned(), false)]);
    }
    #[test]
    fn marks_kept_under_the_verbatim_form_go_to_a_free_plain_path() {
        let mut photos = Photos::default();
        let fav = PhotoMeta {
            favorite: true,
            ..Default::default()
        };
        let elite = PhotoMeta {
            elite: true,
            ..Default::default()
        };
        let tracked = PhotoMeta {
            identity: Some("id1".into()),
            ..fav.clone()
        };
        photos.insert(PathBuf::from(r"\\?\D:\b\001.jpg"), tracked);
        photos.insert(PathBuf::from(r"\\?\D:\b\002.jpg"), elite);
        photos.insert(PathBuf::from(r"D:\b\002.jpg"), fav);
        photos.clear_changes();
        assert_eq!(photos.plain_keys(), 1);
        assert!(photos[Path::new(r"D:\b\001.jpg")].favorite);
        // The mark kept by identity lets go of the old form and is written
        // for the plain path.
        assert_eq!(
            photos.removed_marks,
            vec![(PathBuf::from(r"\\?\D:\b\001.jpg"), "id1".to_string())]
        );
        assert!(photos.marks_dirty.contains(Path::new(r"D:\b\001.jpg")));
        // A record at the plain path already: both stay as they are.
        let kept = &photos[Path::new(r"D:\b\002.jpg")];
        assert!(kept.favorite && !kept.elite);
        assert!(photos.contains_key(Path::new(r"\\?\D:\b\002.jpg")));
        assert_eq!(photos.len(), 3);
        // Saved: the verbatim rows go, the plain ones are written.
        let changes = photos.take_changes();
        assert!(changes[Path::new(r"\\?\D:\b\001.jpg")].is_none());
        assert!(changes[Path::new(r"D:\b\001.jpg")].is_some());
        assert_eq!(photos.plain_keys(), 0);
    }
    #[test]
    fn a_long_path_is_given_to_windows_as_one() {
        let long = |s: &str| verbatim(Path::new(s));
        assert_eq!(long(r"C:\a\b.png"), Some(r"\\?\C:\a\b.png".into()));
        assert_eq!(long(r"\\nas\a\b"), Some(r"\\?\UNC\nas\a\b".into()));
        for other in [r"\\?\C:\a", r"\\?\UNC\nas\a", r"\\.\C:", "a.png", "/a/b"] {
            assert_eq!(long(other), None, "{other}");
        }
        let short = Path::new("a.png");
        assert_eq!(long_path(short), short);
    }
    #[test]
    fn shown_paths_have_no_windows_verbatim_prefix() {
        assert_eq!(
            plain_path(Path::new(r"\\?\C:\Pics\kept\a.jpg")),
            PathBuf::from(r"C:\Pics\kept\a.jpg")
        );
        assert_eq!(
            plain_path(Path::new(r"\\?\UNC\nas\pics")),
            PathBuf::from(r"\\nas\pics")
        );
        assert_eq!(plain_path(Path::new("/p/a.jpg")), PathBuf::from("/p/a.jpg"));
        assert_eq!(shown_path(Path::new(r"\\?\C:\Pics\kept")), r"C:\Pics\kept");
        assert_eq!(shown_path(Path::new(r"\\?\UNC\nas\pics")), r"\\nas\pics");
        assert_eq!(shown_path(Path::new("/home/a/kept")), "/home/a/kept");
    }
    use super::*;
    #[test]
    fn lists_compared_in_one_pass_give_what_looking_up_each_path_does() {
        use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(161);
        for round in 0..200 {
            let mut some = |of: usize| -> Vec<PathBuf> {
                let mut list: Vec<PathBuf> = (0..of)
                    .filter(|_| rng.gen_ratio(3, 4))
                    .map(|n| format!("a{}/{n}.png", n % 3).into())
                    .collect();
                list.shuffle(&mut rng);
                list
            };
            let (a, b): (Files, Files) = (some(60).into(), some(70).into());
            let place = |p: &PathBuf| b.index_of(p).map_or(NOWHERE, |p| p as u32);
            let expected: Vec<u32> = a.iter().map(place).collect();
            assert_eq!(a.places_in(&b), expected);
            assert_eq!(b.has_all_of(&a), a.iter().all(|p| b.contains(p)));
            let mut kept = a.clone();
            kept.retain_in(&b);
            let both: Vec<PathBuf> = a.iter().filter(|p| b.contains(p)).cloned().collect();
            assert_eq!(kept.to_vec(), both);
            assert!(both.iter().all(|p| kept.contains(p)));

            // Few chosen and many, some of them outside the list.
            let few = [1, 2, 20, 60][round % 4];
            let chosen: Vec<PathBuf> = some(80).into_iter().take(few).collect();
            let mut selection = Selection::default();
            selection.rekey(&a);
            selection.extend(chosen.iter().cloned());
            let mut moved = selection.clone();
            moved.rekey(&b);
            let left = chosen.iter().filter(|p| b.contains(p)).cloned();
            assert_eq!(moved, left.collect::<HashSet<_>>());

            // Gone from the list and from the selection.
            let gone: HashSet<&PathBuf> = chosen.iter().collect();
            let mut rest = a.clone();
            rest.remove_all(&gone);
            let stay = a.iter().filter(|p| !chosen.contains(p)).cloned();
            assert_eq!(rest.to_vec(), stay.collect::<Vec<_>>());
            let half: HashSet<&PathBuf> = chosen.iter().step_by(2).collect();
            selection.remove_all(&half);
            let stay = chosen.iter().skip(1).step_by(2).cloned();
            assert_eq!(selection, stay.collect::<HashSet<_>>());

            // The views over them.
            let mut view = |files: &Files| {
                let mut view = VisibleFiles::over(files.clone());
                for place in 0..files.len() {
                    if rng.gen_ratio(2, 3) {
                        view.push(place);
                    }
                }
                view
            };
            let (old, new) = (view(&a), view(&b));
            let position = |p: &PathBuf| new.position_of_path(p).map_or(NOWHERE, |p| p as u32);
            let expected: Vec<u32> = old.iter().map(position).collect();
            assert_eq!(old.positions_in(&new), expected);
            let start = old.len() / 3;
            let list = old.listed_from(start);
            let listed: Vec<PathBuf> = (0..list.len()).filter_map(|n| list.path_at(n)).collect();
            assert_eq!(listed[..old.len() - start], old.page(start, usize::MAX));
            assert_eq!(listed[old.len() - start..], old.page(0, start));
        }
    }
    #[test]
    fn a_selection_is_a_bit_per_image_and_follows_a_new_list_by_path() {
        let paths: Vec<PathBuf> = (0..100_000)
            .map(|i| PathBuf::from(format!("/f/{i:06}.png")))
            .collect();
        let files: Files = paths.clone().into();
        let mut s = Selection::default();
        assert_eq!(s.rekey(&files).map(|f| f.len()), Some(0));
        // Select all: one bit per image.
        s.extend(paths.iter().cloned());
        assert_eq!(s.len(), 100_000);
        assert!(s.bits_bytes() <= 100_000 / 8 + 8, "{}", s.bits_bytes());
        assert!(!s.insert(paths[5].clone()));
        assert!(s.remove(&paths[5]) && !s.remove(&paths[5]) && !s.contains(&paths[5]));
        s.clear();
        for i in [7, 3, 99_999] {
            assert!(s.insert(paths[i].clone()));
        }
        // A path outside the list is kept by path.
        assert!(s.insert(PathBuf::from("/elsewhere/x.png")));
        let listed: Vec<_> = s.iter().cloned().collect();
        assert_eq!(
            listed[..3],
            [paths[3].clone(), paths[7].clone(), paths[99_999].clone()]
        );
        assert_eq!(s.len(), 4);
        // Sorted the other way and one image gone: the same images stay
        // selected, the gone one and the outsider leave.
        let mut other = files.clone();
        other.reorder(|p| p.reverse());
        other.retain(|p| *p != paths[7]);
        assert!(s.rekey(&other).is_some());
        assert_eq!(
            s,
            std::collections::HashSet::from([paths[3].clone(), paths[99_999].clone()])
        );
        assert_eq!(
            s.iter().next(),
            Some(&paths[99_999]),
            "the new list's order"
        );
        assert!(s.rekey(&other).is_none(), "already over that list");
        s.retain(|p| *p != paths[3]);
        assert_eq!(s.len(), 1);
        let collected: Selection = [paths[1].clone()].into_iter().collect();
        assert!(collected.contains(&paths[1]) && collected.len() == 1);
    }
    #[test]
    fn keyword_sets_stay_sorted_shared_and_save_as_lists() {
        let a: Tags = ["night", "city", "night"].into_iter().collect();
        assert_eq!(a.iter().collect::<Vec<_>>(), ["city", "night"]);
        let b: Tags = ["night"].into_iter().collect();
        // The same word is one allocation for every image.
        assert!(std::sync::Arc::ptr_eq(&a.0[1], &b.0[0]));
        let mut c = a.clone();
        assert!(c.insert("bridge") && !c.insert("city"));
        assert!(c.contains("bridge") && c.remove("city") && !c.contains("city"));
        assert_eq!(c.iter().collect::<Vec<_>>(), ["bridge", "night"]);
        let set: BTreeSet<String> = ["bridge".into(), "night".into()].into();
        let back: Tags = (&set).into();
        assert!(c == set && back == c && c.to_set() == set);
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(json, r#"["bridge","night"]"#);
        assert_eq!(serde_json::from_str::<Tags>(&json).unwrap(), c);
        assert_eq!(json, serde_json::to_string(&set).unwrap());
    }
    #[test]
    fn a_list_takes_the_order_of_another_one() {
        use rand::{seq::SliceRandom, Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(11);
        for _ in 0..500 {
            let some = |rng: &mut rand::rngs::StdRng| {
                let mut names: Vec<PathBuf> = (0..30)
                    .filter(|_| rng.gen())
                    .map(|n| format!("{}/{n}.jpg", ["a", "a b", "a.b"][n % 3]).into())
                    .collect();
                names.shuffle(rng);
                names
            };
            let (new, old) = (some(&mut rng), some(&mut rng));
            let first = rng.gen();
            let both = old.iter().filter(|p| new.contains(p)).cloned();
            let fresh = new.iter().filter(|p| !old.contains(p)).cloned();
            let expected: Vec<PathBuf> = if first {
                fresh.chain(both).collect()
            } else {
                both.chain(fresh).collect()
            };
            let files = Files::from(new.clone()).ordered_like(&old.clone().into(), first);
            assert_eq!(files.to_vec(), expected);
            assert_eq!(
                files.places_by_path(),
                Files::from(expected).places_by_path()
            );
        }
    }
    #[test]
    fn the_shared_list_keeps_its_index_through_edits_and_views_copy_no_path() {
        let path = |n: usize| PathBuf::from(format!("/p/{n:02}.jpg"));
        let mut files: Files = [3, 1, 2, 0].map(path).into_iter().collect();
        assert_eq!(files.index_of(&path(2)), Some(2));
        assert!(files.contains(&path(0)) && !files.contains(&path(9)));
        // A view shares the list: an edit copies it, the view keeps its own.
        let mut view = VisibleFiles::over(files.clone());
        view.push(3);
        view.push(1);
        assert_eq!(view.all(), vec![path(0), path(1)]);
        assert_eq!(view.position_of_path(&path(1)), Some(1));
        assert_eq!(view.position_of_path(&path(3)), None);
        assert!(files.push(path(5)));
        assert!(!files.push(path(5)));
        assert!(!files.same(view.files()));
        assert_eq!(view.all(), vec![path(0), path(1)]);
        files.retain(|p| p != &path(1) && p != &path(3));
        assert_eq!(files.to_vec(), vec![path(2), path(0), path(5)]);
        for (i, p) in files.iter().enumerate() {
            assert_eq!(files.index_of(p), Some(i));
        }
        assert_eq!(files.index_of(&path(1)), None);
        files.reorder(|paths| paths.sort());
        assert_eq!(files.to_vec(), vec![path(0), path(2), path(5)]);
        assert_eq!(files.index_of(&path(5)), Some(2));
        // A batch: new ones at the end, in order, each once; the index merged.
        assert_eq!(files.extend([path(9), path(1), path(2), path(1)]), 2);
        assert_eq!(
            files.to_vec(),
            vec![path(0), path(2), path(5), path(9), path(1)]
        );
        for (i, p) in files.iter().enumerate() {
            assert_eq!(files.index_of(p), Some(i));
        }
    }
    use std::collections::HashSet;
    #[test]
    fn a_scan_skips_unreadable_entries_below_the_folder_and_fails_on_the_folder() {
        let file = |name: &str| ScanEntry::File(PathBuf::from(name), None);
        let failed = |depth: usize, message: &str| ScanEntry::Failed {
            depth,
            message: message.into(),
        };
        let scanned = collect_scan([
            file("/f/b.jpg"),
            ScanEntry::Other,
            failed(2, "/f/sub/locked: access denied"),
            file("/f/notes.txt"),
            file("/f/A.png"),
            failed(1, "/f/other: access denied"),
        ])
        .unwrap();
        assert_eq!(
            scanned.paths,
            vec![PathBuf::from("/f/A.png"), PathBuf::from("/f/b.jpg")]
        );
        assert_eq!(scanned.skipped, 2);
        assert_eq!(
            scanned.first_skipped.as_deref(),
            Some("/f/sub/locked: access denied")
        );
        assert!(scanned
            .skip_note()
            .unwrap()
            .starts_with("2 unreadable item(s)"));
        let error = collect_scan([file("/f/a.jpg"), failed(0, "/f: access denied")]).unwrap_err();
        assert_eq!(error.to_string(), "/f: access denied");
        // Nothing skipped: no note.
        let clean = collect_scan([file("/f/a.jpg")]).unwrap();
        assert_eq!((clean.skipped, clean.skip_note()), (0, None));
        // A folder that does not exist is still an error.
        assert!(scan(Path::new("/no/such/folder/anywhere"), true).is_err());
    }
    #[test]
    fn a_profile_keeps_display_and_interaction_settings_only() {
        let mut s = Settings {
            fit: false,
            lens_zoom: 4.,
            round_notice_fade: true,
            thumbnail_cache_dir: "/cache".into(),
            destination: "/dest".into(),
            ..Settings::default()
        };
        s.watched_folders.push(WatchedFolder {
            path: "/watched".into(),
            subfolders: true,
            ..Default::default()
        });
        let values = s.profile_values();
        assert_eq!(values.get("fit"), Some(&serde_json::json!(false)));
        assert!(values.contains_key("lens_zoom") && values.contains_key("shortcuts"));
        for key in PROFILE_EXCLUDED {
            assert!(!values.contains_key(*key), "{key}");
        }
        // Every excluded name is a real setting (a renamed one would slip in).
        let all = serde_json::to_value(Settings::default()).unwrap();
        for key in PROFILE_EXCLUDED {
            assert!(all.get(*key).is_some(), "{key} is not a setting");
        }
        // Applied elsewhere: only its settings change; the folders stay.
        let mut other = Settings {
            thumbnail_cache_dir: "/other-cache".into(),
            destination: "/other".into(),
            ..Settings::default()
        };
        other.apply_profile_values(&values);
        assert!(!other.fit && other.lens_zoom == 4. && other.round_notice_fade);
        assert_eq!(other.thumbnail_cache_dir, PathBuf::from("/other-cache"));
        assert_eq!(other.destination, PathBuf::from("/other"));
        assert!(other.watched_folders.is_empty());
    }
    #[test]
    fn the_move_grid_has_its_own_grid_settings() {
        // Every name is a real setting.
        let all = serde_json::to_value(Settings::default()).unwrap();
        for key in MOVE_GRID_OWN {
            assert!(all.get(*key).is_some(), "{key} is not a setting");
        }
        let mut s = Settings {
            hover_preview_ms: 400,
            grid_wheel_pages: true,
            ..Settings::default()
        };
        // First time: the grid's values; changes stay the Move grid's.
        s.enter_move_grid_settings();
        assert_eq!(s.hover_preview_ms, 400);
        s.hover_preview_ms = 900;
        s.grid_wheel_pages = false;
        // A profile saved meanwhile holds the grid's values.
        assert_eq!(
            s.profile_values()["hover_preview_ms"],
            serde_json::json!(400)
        );
        s.leave_move_grid_settings();
        assert_eq!(s.hover_preview_ms, 400);
        assert!(s.grid_wheel_pages);
        // Next time the Move grid's come back.
        s.enter_move_grid_settings();
        assert_eq!(s.hover_preview_ms, 900);
        assert!(!s.grid_wheel_pages);
        // Saved while open (NoirView closed): read back, the grid's again.
        let mut read: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        read.leave_move_grid_settings();
        assert_eq!(read.hover_preview_ms, 400);
        assert_eq!(
            read.move_grid_own["hover_preview_ms"],
            serde_json::json!(900)
        );
        // A profile applied while open changes the grid's values only.
        let mut values = serde_json::Map::new();
        values.insert("hover_preview_ms".into(), serde_json::json!(50));
        s.apply_profile_values(&values);
        assert_eq!(s.hover_preview_ms, 900);
        s.leave_move_grid_settings();
        assert_eq!(s.hover_preview_ms, 50);
    }
    #[test]
    fn a_profile_from_another_version_sets_what_it_can() {
        let mut values = serde_json::Map::new();
        values.insert("fit".into(), serde_json::json!(false));
        // A setting this version does not have, one it cannot read, and an
        // excluded one written by hand.
        values.insert("no_such_setting".into(), serde_json::json!(1));
        values.insert("lens_zoom".into(), serde_json::json!("big"));
        values.insert("destination".into(), serde_json::json!("/x"));
        let mut s = Settings::default();
        s.apply_profile_values(&values);
        assert!(!s.fit);
        assert_eq!(s.lens_zoom, Settings::default().lens_zoom);
        assert_eq!(s.destination, Settings::default().destination);
    }
    #[test]
    fn differences_from_the_profile_in_use_are_counted() {
        let mut s = Settings::default();
        assert_eq!(s.profile_differences(), 0, "none in use");
        s.profiles.push(Profile {
            name: "Evening".into(),
            values: s.profile_values(),
        });
        s.active_profile = "Evening".into();
        assert_eq!(s.profile_differences(), 0);
        // A number written another way is the same.
        s.profiles[0].values.insert(
            "thumbnail_count".into(),
            serde_json::json!(s.thumbnail_count as f64),
        );
        assert_eq!(s.profile_differences(), 0);
        // Saved and read back: floats come back within f32 precision.
        let text = serde_json::to_string(&s).unwrap();
        let s2: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(s2.profile_differences(), 0);
        s.fit = !s.fit;
        s.lens_zoom += 1.;
        // Settings outside profiles do not count.
        s.destination = "/elsewhere".into();
        assert_eq!(s.profile_differences(), 2);
    }
    fn numbered(count: usize) -> VisibleFiles {
        (0..count)
            .map(|i| PathBuf::from(format!("{i}.jpg")))
            .collect::<Vec<_>>()
            .into()
    }
    #[test]
    fn display_modes_preserve_legacy_fit_preferences_and_persist_explicit_fill() {
        let mut fit: Settings = serde_json::from_str(r#"{"fit":true}"#).unwrap();
        assert_eq!(fit.view_mode(), DisplayMode::Fit);
        let small: Settings = serde_json::from_str(r#"{"fit":false}"#).unwrap();
        assert_eq!(small.view_mode(), DisplayMode::ShrinkOnly);
        fit.display_mode = Some(DisplayMode::Fill);
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&fit).unwrap()).unwrap();
        assert_eq!(restored.view_mode(), DisplayMode::Fill);
        assert_eq!(restored.thumbnail_cache_mb, 512);
        assert_eq!(restored.thumbnail_cache_dir, PathBuf::new());
        assert_eq!(restored.loading_mode, LoadingMode::Standard);
        assert!(!restored.cache_while_active && !restored.cache_when_unfocused);
        assert_eq!(restored.proxy_cache_mb, 1024);
        assert_eq!(restored.proxy_min_side, 3328);
    }
    #[test]
    fn directional_prefetch_reverses_wraps_and_deduplicates_without_navigating() {
        let files = numbered(40);
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        let expected = [1, 2, 3, 4, 5, 6, 7, 39, 38, 37].map(|i| files.as_slice()[i].clone());
        assert_eq!(
            nav.prefetch(&files, Some(&files.as_slice()[0]), Order::Sequential, 7, 3),
            expected
        );
        assert_eq!(nav.history.len(), 1);
        assert_eq!(nav.seen.len(), 1);
        let current = nav
            .previous(&files, Some(&files.as_slice()[0]), Order::Sequential)
            .unwrap();
        let expected = [38, 37, 36, 35, 34, 33, 32, 0, 1, 2].map(|i| files.as_slice()[i].clone());
        assert_eq!(
            nav.prefetch(&files, Some(&current), Order::Sequential, 7, 3),
            expected
        );
        assert_eq!(
            nav.next(&files, Some(&current), Order::Sequential),
            Some(files.as_slice()[0].clone())
        );
        let small = numbered(2);
        nav.reset(&small, Some(&small.as_slice()[0]));
        assert_eq!(
            nav.prefetch(
                &small,
                Some(&small.as_slice()[0]),
                Order::Sequential,
                32,
                32
            ),
            vec![small.as_slice()[1].clone()]
        );
    }
    #[test]
    fn prefetch_settings_default_migrate_and_allow_zero_and_live_changes() {
        let old: Settings = serde_json::from_str(r#"{"cache_mb":256,"order":"Random"}"#).unwrap();
        assert_eq!((old.prefetch_ahead, old.prefetch_behind), (7, 3));
        assert!(old.wheel_up_next);
        assert_eq!(old.history_limit, DEFAULT_HISTORY_LIMIT);
        assert_eq!(old.history_limit, DEFAULT_HISTORY_LIMIT);
        assert!(!old.lens_border && old.jpeg_preview);
        assert!(!old.lens_soft_edges && old.lens_full_window && old.magnifier);
        assert_eq!(old.cache_mb, 256);
        // Memory use: a budget changed by hand stays (Custom), the old
        // default follows the machine (Balanced).
        let mut changed = old.clone();
        changed.initialize_after_load();
        assert_eq!(changed.memory_use(), MemoryUse::Custom);
        let mut unchanged: Settings = serde_json::from_str(r#"{"cache_mb":768}"#).unwrap();
        unchanged.initialize_after_load();
        assert_eq!(unchanged.memory_use(), MemoryUse::Balanced);
        assert_eq!(Settings::default().memory_use(), MemoryUse::Balanced);
        let settings = Settings {
            prefetch_ahead: 0,
            prefetch_behind: 12,
            ..old
        };
        let loaded: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!((loaded.prefetch_ahead, loaded.prefetch_behind), (0, 12));
        let files = numbered(100);
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        assert_eq!(
            nav.prefetch(&files, Some(&files.as_slice()[0]), Order::Sequential, 7, 3)
                .len(),
            10
        );
        assert!(nav
            .prefetch(&files, Some(&files.as_slice()[0]), Order::Sequential, 0, 0)
            .is_empty());
        assert_eq!(
            nav.prefetch(&files, Some(&files.as_slice()[0]), Order::Sequential, 0, 1),
            vec![files.as_slice()[99].clone()]
        );
        assert_eq!(
            nav.prefetch(
                &files,
                Some(&files.as_slice()[0]),
                Order::Sequential,
                usize::MAX,
                usize::MAX
            )
            .len(),
            64
        );
        assert_eq!(nav.future.len(), 32);
    }
    #[test]
    fn independent_tag_width_captures_legacy_toolbar_width_and_normalizes_limits() {
        let mut old: Settings = serde_json::from_str(r#"{"bar_width":960}"#).unwrap();
        assert!(old.tags_max_width.is_none());
        old.initialize_tag_width();
        assert_eq!(old.tag_width(), 960.);
        old.bar_width = 400.;
        assert_eq!(old.tag_width(), 960.);
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        assert_eq!(restored.tag_width(), 960.);
        assert_eq!(Settings::default().tag_width(), 680.);
        for (given, expected) in [
            (0., 340.),
            (9999., 1600.),
            (f32::NAN, 680.),
            (f32::INFINITY, 680.),
        ] {
            old.tags_max_width = Some(given);
            old.initialize_tag_width();
            assert_eq!(old.tags_max_width, Some(expected));
        }
    }
    #[test]
    fn random_lookahead_is_stable_and_committed_only_on_real_navigation() {
        let files = numbered(100);
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        let before = (
            nav.history.clone(),
            nav.seen.clone(),
            nav.remaining.clone(),
            nav.slots.clone(),
            nav.remaining_len,
            nav.cycle,
        );
        let first = nav.prefetch(&files, Some(&files.as_slice()[0]), Order::Random, 7, 3);
        assert_eq!(
            nav.prefetch(&files, Some(&files.as_slice()[0]), Order::Random, 7, 3),
            first
        );
        assert_eq!(
            (
                nav.history.clone(),
                nav.seen.clone(),
                nav.remaining.clone(),
                nav.slots.clone(),
                nav.remaining_len,
                nav.cycle
            ),
            before
        );
        let planned = files.as_slice()[nav.future[0]].clone();
        let current = nav
            .next(&files, Some(&files.as_slice()[0]), Order::Random)
            .unwrap();
        assert_eq!(current, planned);
        assert_eq!(nav.history.len(), 2);
        assert_eq!(
            nav.previous(&files, Some(&current), Order::Random),
            Some(files.as_slice()[0].clone())
        );
        let preview = nav.prefetch(&files, Some(&files.as_slice()[0]), Order::Random, 2, 1);
        if current != files.as_slice()[0] {
            assert!(preview.contains(&current));
        }
        assert_eq!(
            nav.next(&files, Some(&files.as_slice()[0]), Order::Random),
            Some(current)
        );
    }
    #[test]
    fn shuffle_lookahead_crosses_cycles_without_repeats_or_pool_clones() {
        for count in [1, 2, 5, 31] {
            let files = numbered(count);
            let mut nav = Navigator::default();
            nav.reset(&files, Some(&files.as_slice()[0]));
            let allocation = nav.remaining.as_ptr();
            let mut current = files.as_slice()[0].clone();
            let mut visited = HashSet::from([current.clone()]);
            for _ in 0..500 {
                let cycle = nav.cycle;
                let seen = nav.seen.clone();
                let len = nav.remaining_len;
                nav.prefetch(&files, Some(&current), Order::Shuffle, 32, 32);
                assert_eq!(
                    (nav.cycle, &nav.seen, nav.remaining_len),
                    (cycle, &seen, len)
                );
                let expected = files.as_slice()[nav.future[0]].clone();
                let previous = current;
                current = nav.next(&files, Some(&previous), Order::Shuffle).unwrap();
                assert_eq!(current, expected);
                if nav.cycle != cycle {
                    assert_eq!(visited.len(), files.len());
                    visited.clear();
                    if count > 1 {
                        assert_ne!(current, previous);
                    }
                }
                assert!(visited.insert(current.clone()));
                assert_eq!(nav.remaining.as_ptr(), allocation);
            }
        }
    }
    #[test]
    fn images_are_known_by_their_extensions() {
        for name in ["a.PNG", "a.jpg", "a.JFIF", "a.jpe", "b.c.tiff", "a.ico"] {
            assert!(supported(Path::new(name)), "{name}");
        }
        for name in [
            "a",
            "png",
            ".png",
            "a.png.xmp",
            "a.avif",
            "a.jfif2",
            "jpg.txt",
        ] {
            assert!(!supported(Path::new(name)), "{name}");
        }
        assert!(named_jpeg(Path::new("a.Jfif")) && !named_jpeg(Path::new("jpg.png")));
    }
    #[test]
    fn lookahead_invalidates_on_order_scope_and_backward_extension_changes() {
        let files = numbered(40);
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        nav.prefetch(&files, Some(&files.as_slice()[0]), Order::Random, 32, 0);
        assert_eq!(
            nav.prefetch(&files, Some(&files.as_slice()[0]), Order::Sequential, 2, 0),
            vec![files.as_slice()[1].clone(), files.as_slice()[2].clone()]
        );
        let current = nav
            .previous(&files, Some(&files.as_slice()[0]), Order::Sequential)
            .unwrap();
        assert!(nav.future.is_empty());
        nav.prefetch(&files, Some(&current), Order::Shuffle, 7, 3);
        let filtered = numbered(2);
        nav.retain(&filtered);
        assert!(nav.future.is_empty());
        let preview = nav.prefetch(&filtered, Some(&files.as_slice()[0]), Order::Shuffle, 7, 3);
        assert!(preview
            .iter()
            .all(|p| filtered.position_of_path(p).is_some()));
    }
    #[test]
    fn shuffle_never_repeats_until_cycle_and_previous_is_history() {
        let files: VisibleFiles = (0..8)
            .map(|i| PathBuf::from(format!("{i}.png")))
            .collect::<Vec<_>>()
            .into();
        let mut n = Navigator::default();
        n.reset(&files, Some(&files.as_slice()[0]));
        let mut current = files.as_slice()[0].clone();
        let mut visited = HashSet::from([current.clone()]);
        for _ in 1..files.len() {
            current = n.next(&files, Some(&current), Order::Shuffle).unwrap();
            assert!(visited.insert(current.clone()));
        }
        let old = current.clone();
        let back = n.previous(&files, Some(&current), Order::Shuffle).unwrap();
        assert_eq!(n.next(&files, Some(&back), Order::Shuffle), Some(old));
        assert!(n.next(&files, Some(&current), Order::Shuffle).is_some());
    }
    #[test]
    fn shuffle_cycle_reset_reuses_pool_and_avoids_immediate_repeat() {
        let files: VisibleFiles = (0..31)
            .map(|i| PathBuf::from(format!("{i}.png")))
            .collect::<Vec<_>>()
            .into();
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        let mut current = files.as_slice()[0].clone();
        let pool = nav.remaining.as_ptr();
        for _ in 0..20 {
            let mut visited = HashSet::from([current.clone()]);
            for _ in 1..files.len() {
                current = nav.next(&files, Some(&current), Order::Shuffle).unwrap();
                assert!(visited.insert(current.clone()));
            }
            let old = current.clone();
            current = nav.next(&files, Some(&current), Order::Shuffle).unwrap();
            assert_ne!(old, current);
            assert_eq!(pool, nav.remaining.as_ptr());
            // The next iteration starts with this newly selected first image.
        }
    }
    #[test]
    fn filters_combine_tags_and_elite() {
        let m = PhotoMeta {
            identity: None,
            rebound_from: None,
            tags: ["night", "city"].into_iter().collect(),
            favorite: true,
            elite: false,
        };
        let mut f = Filter {
            tags: BTreeSet::from(["night".into()]),
            ..Default::default()
        };
        assert!(f.matches(&m));
        f.mode = FilterMode::Exclude;
        assert!(!f.matches(&m));
        f.tags.clear();
        f.elite = true;
        assert!(!f.matches(&m));
    }
    #[test]
    fn index_refresh_preserves_back_and_forward_history_for_visible_images() {
        let files: VisibleFiles = ["a.png", "b.png", "c.png"]
            .map(PathBuf::from)
            .to_vec()
            .into();
        let mut n = Navigator::default();
        n.reset(&files, Some(&files.as_slice()[0]));
        assert_eq!(
            n.next(&files, Some(&files.as_slice()[0]), Order::Sequential),
            Some(files.as_slice()[1].clone())
        );
        assert_eq!(
            n.next(&files, Some(&files.as_slice()[1]), Order::Sequential),
            Some(files.as_slice()[2].clone())
        );
        assert_eq!(
            n.previous(&files, Some(&files.as_slice()[2]), Order::Sequential),
            Some(files.as_slice()[1].clone())
        );
        n.retain(&files);
        assert_eq!(
            n.next(&files, Some(&files.as_slice()[1]), Order::Sequential),
            Some(files.as_slice()[2].clone())
        );
        let files: VisibleFiles = files.as_slice()[..2].to_vec().into();
        n.retain(&files);
        assert_eq!(
            n.previous(&files, Some(&files.as_slice()[1]), Order::Sequential),
            Some(files.as_slice()[0].clone())
        );
    }
    #[test]
    fn navigation_keeps_history_and_shuffle_consistent_after_filtering_and_reordering() {
        let files: VisibleFiles = (0..100)
            .map(|i| PathBuf::from(format!("{i}.png")))
            .collect::<Vec<_>>()
            .into();
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        let mut current = files.as_slice()[0].clone();
        for _ in 0..30 {
            current = nav.next(&files, Some(&current), Order::Random).unwrap();
        }
        let previous = nav.previous(&files, Some(&current), Order::Random).unwrap();
        assert_eq!(
            nav.next(&files, Some(&previous), Order::Random),
            Some(current.clone())
        );
        let mut paths = files
            .as_slice()
            .iter()
            .filter(|p| *p != &current)
            .cloned()
            .collect::<Vec<_>>();
        paths.reverse();
        paths.push("new.png".into());
        let filtered: VisibleFiles = paths.into();
        nav.retain(&filtered);
        current = filtered.as_slice()[0].clone();
        for _ in 0..300 {
            let next = nav.next(&filtered, Some(&current), Order::Shuffle).unwrap();
            assert!(filtered.position_of_path(&next).is_some());
            current = next;
        }
    }
    #[test]
    fn browsing_goes_on_from_an_image_shown_directly() {
        let files = numbered(10);
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        assert_eq!(
            nav.next(&files, Some(&files.as_slice()[0]), Order::Sequential),
            Some(files.as_slice()[1].clone())
        );
        // Image 7 shown with Go to: next is 8; back goes 8 → 7 → 6, not to 1.
        nav.jump(&files, &files.as_slice()[7]);
        assert_eq!(
            nav.next(&files, Some(&files.as_slice()[7]), Order::Sequential),
            Some(files.as_slice()[8].clone())
        );
        assert_eq!(
            nav.previous(&files, Some(&files.as_slice()[8]), Order::Sequential),
            Some(files.as_slice()[7].clone())
        );
        assert_eq!(
            nav.previous(&files, Some(&files.as_slice()[7]), Order::Sequential),
            Some(files.as_slice()[6].clone())
        );
        // Straight back after a jump: its neighbour too.
        nav.jump(&files, &files.as_slice()[4]);
        assert_eq!(
            nav.previous(&files, Some(&files.as_slice()[4]), Order::Sequential),
            Some(files.as_slice()[3].clone())
        );
        // Jumping to the image already at the cursor changes nothing.
        let before = nav.history_len();
        nav.jump(&files, &files.as_slice()[3]);
        assert_eq!(nav.history_len(), before);
    }
    #[test]
    fn one_image_shuffle_and_previous_remain_valid() {
        let files: VisibleFiles = vec![PathBuf::from("only.png")].into();
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        for _ in 0..5 {
            assert_eq!(
                nav.next(&files, Some(&files.as_slice()[0]), Order::Shuffle),
                Some(files.as_slice()[0].clone())
            );
        }
        assert_eq!(
            nav.previous(&files, Some(&files.as_slice()[0]), Order::Sequential),
            Some(files.as_slice()[0].clone())
        );
    }
    #[test]
    fn photo_change_tracking_preserves_json_and_coalesces_edits_and_deletions() {
        let mut photos = Photos::default();
        photos.entry("a.png".into()).or_default().favorite = true;
        photos.entry("a.png".into()).or_default().elite = true;
        photos.insert("b.png".into(), PhotoMeta::default());
        photos.remove(Path::new("b.png"));
        let changes = photos.take_changes();
        assert_eq!(changes.len(), 2);
        assert!(changes[Path::new("a.png")].as_ref().unwrap().elite);
        assert!(changes[Path::new("b.png")].is_none());
        assert!(photos.take_changes().is_empty());
        let loaded: Photos =
            serde_json::from_str(&serde_json::to_string(&photos).unwrap()).unwrap();
        assert_eq!(*loaded, *photos);
    }
    #[test]
    #[ignore = "Synthetic path-list benchmark; no image decoding or display timing"]
    fn navigation_large_collection_latency() {
        use std::time::Instant;
        for count in [5000, 100_000, 1_000_000] {
            let started = Instant::now();
            let files: VisibleFiles = (0..count)
                .map(|i| {
                    PathBuf::from(format!(
                        "C:/Photos/archive/collection-{i:08}/image-{i:08}.jpg"
                    ))
                })
                .collect::<Vec<_>>()
                .into();
            let mut nav = Navigator::default();
            nav.reset(&files, Some(&files.as_slice()[0]));
            println!(
                "paths={count}, build_and_shuffle_pool_ms={:.3}",
                started.elapsed().as_secs_f64() * 1000.
            );
            let mut current = files.as_slice()[0].clone();
            for order in [Order::Sequential, Order::Random, Order::Shuffle] {
                let mut samples = Vec::with_capacity(10_000);
                for _ in 0..10_000 {
                    let started = Instant::now();
                    current = nav.next(&files, Some(&current), order).unwrap();
                    std::hint::black_box(files.position_of_path(&current));
                    samples.push(started.elapsed().as_nanos());
                }
                samples.sort_unstable();
                println!("paths={count}, mode={order:?}, action_us p50={:.3}, p95={:.3}, p99={:.3}, max={:.3}",
                    samples[5000] as f64/1000., samples[9500] as f64/1000., samples[9900] as f64/1000., samples[9999] as f64/1000.);
            }
        }
    }
    #[test]
    fn switching_order_at_the_start_of_a_5000_image_trail_branches_immediately() {
        for order in [Order::Random, Order::Shuffle] {
            let files = numbered(5000);
            let mut nav = Navigator::default();
            nav.reset(&files, Some(&files.as_slice()[0]));
            let mut current = files.as_slice()[0].clone();
            for i in 1..=4 {
                current = nav.next(&files, Some(&current), Order::Sequential).unwrap();
                assert_eq!(current, files.as_slice()[i]);
            }
            for _ in 0..4 {
                current = nav
                    .previous(&files, Some(&current), Order::Sequential)
                    .unwrap();
            }
            assert_eq!(current, files.as_slice()[0]);
            assert_eq!(nav.history.len(), 5);
            // Even disabled look-ahead applies policy changes before replay.
            nav.prefetch(&files, Some(&current), order, 0, 0);
            assert_eq!(nav.history.len(), 1);
            assert_eq!(nav.cursor, 0);
            nav.prefetch(&files, Some(&current), order, 7, 3);
            let expected = files.as_slice()[nav.future[0]].clone();
            let planned = nav.future.len();
            let next = nav.next(&files, Some(&current), order).unwrap();
            assert_eq!(next, expected);
            assert_eq!(nav.future.len(), planned - 1);
            assert_eq!(nav.history.len(), 2);
            assert!(nav.past.is_empty());
            assert_eq!(
                nav.previous(&files, Some(&next), order),
                Some(files.as_slice()[0].clone())
            );
            // A normal direction reversal without a mode change still replays history.
            assert_eq!(
                nav.next(&files, Some(&files.as_slice()[0]), order),
                Some(next)
            );
        }
    }
    #[test]
    fn random_and_shuffle_extend_past_the_initial_image_using_the_actual_prefetch_plan() {
        for order in [Order::Random, Order::Shuffle] {
            let files = numbered(5000);
            let mut nav = Navigator::default();
            nav.reset(&files, Some(&files.as_slice()[0]));
            let mut current = files.as_slice()[0].clone();
            let mut trail = vec![current.clone()];
            for _ in 0..5 {
                current = nav.next(&files, Some(&current), order).unwrap();
                trail.push(current.clone());
            }
            for expected in trail[..trail.len() - 1].iter().rev() {
                current = nav.previous(&files, Some(&current), order).unwrap();
                assert_eq!(&current, expected);
            }
            assert_eq!(nav.cursor, 0);
            assert_eq!(current, files.as_slice()[0]);
            let before = (
                nav.history.clone(),
                nav.cursor,
                nav.seen.clone(),
                nav.cycle,
                nav.remaining_len,
            );
            let first = nav.prefetch(&files, Some(&current), order, 7, 3);
            assert_eq!(first, nav.prefetch(&files, Some(&current), order, 7, 3));
            assert_eq!(
                before,
                (
                    nav.history.clone(),
                    nav.cursor,
                    nav.seen.clone(),
                    nav.cycle,
                    nav.remaining_len
                )
            );
            let expected = files.as_slice()[nav.past[0]].clone();
            current = nav.previous(&files, Some(&current), order).unwrap();
            assert_eq!(current, expected);
            assert!(nav.future.is_empty());
            assert_eq!(nav.history.len(), 7);
            assert_eq!(
                nav.next(&files, Some(&current), order),
                Some(files.as_slice()[0].clone())
            );
        }
    }
    #[test]
    fn bidirectional_shuffle_plans_replay_history_and_cross_cycles_without_repeats() {
        for count in [1, 2, 5, 31] {
            let files = numbered(count);
            let mut nav = Navigator::default();
            nav.reset(&files, Some(&files.as_slice()[0]));
            let allocation = nav.remaining.as_ptr();
            let mut current = files.as_slice()[0].clone();
            let mut visited = HashSet::from([current.clone()]);
            for (backward, steps) in [(false, count * 3), (true, count * 8), (false, count * 12)] {
                for _ in 0..steps {
                    let before = (
                        nav.cursor,
                        nav.history.len(),
                        nav.cycle,
                        nav.seen.clone(),
                        nav.remaining_len,
                    );
                    let plans = nav.prefetch(&files, Some(&current), Order::Shuffle, 7, 3);
                    assert_eq!(
                        plans,
                        nav.prefetch(&files, Some(&current), Order::Shuffle, 7, 3)
                    );
                    assert_eq!(
                        before,
                        (
                            nav.cursor,
                            nav.history.len(),
                            nav.cycle,
                            nav.seen.clone(),
                            nav.remaining_len
                        )
                    );
                    let fresh = if backward {
                        nav.cursor == 0
                    } else {
                        nav.cursor + 1 == nav.history.len()
                    };
                    let expected = if backward {
                        if fresh {
                            files.as_slice()[nav.past[0]].clone()
                        } else {
                            nav.history[nav.cursor - 1].clone()
                        }
                    } else if fresh {
                        files.as_slice()[nav.future[0]].clone()
                    } else {
                        nav.history[nav.cursor + 1].clone()
                    };
                    let previous = current.clone();
                    let cycle = nav.cycle;
                    current = if backward {
                        nav.previous(&files, Some(&current), Order::Shuffle)
                    } else {
                        nav.next(&files, Some(&current), Order::Shuffle)
                    }
                    .unwrap();
                    assert_eq!(current, expected);
                    assert_eq!(nav.remaining.as_ptr(), allocation);
                    if fresh {
                        if nav.cycle != cycle {
                            assert_eq!(visited.len(), count);
                            visited.clear();
                            if count > 1 {
                                assert_ne!(current, previous);
                            }
                        }
                        assert!(
                            visited.insert(current.clone()),
                            "repeat in new visits: count={count}, backward={backward}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn order_change_starts_a_new_trail_in_both_directions_and_keeps_seen_pool() {
        let files = numbered(20);
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        let mut current = files.as_slice()[0].clone();
        for _ in 0..4 {
            current = nav.next(&files, Some(&current), Order::Sequential).unwrap();
        }
        current = nav
            .previous(&files, Some(&current), Order::Sequential)
            .unwrap();
        nav.prefetch(&files, Some(&current), Order::Sequential, 32, 32);
        let seen = nav.seen.clone();
        let pool = nav.remaining.clone();
        let len = nav.remaining_len;
        nav.set_order(Order::Shuffle, Some(&current));
        assert_eq!(nav.history, VecDeque::from([current.clone()]));
        assert_eq!(nav.cursor, 0);
        assert!(nav.future.is_empty() && nav.past.is_empty());
        assert_eq!(
            (nav.seen.clone(), nav.remaining.clone(), nav.remaining_len),
            (seen, pool, len)
        );
        nav.prefetch(&files, Some(&current), Order::Shuffle, 7, 3);
        let planned = files.as_slice()[nav.past[0]].clone();
        assert_eq!(
            nav.previous(&files, Some(&current), Order::Shuffle),
            Some(planned.clone())
        );
        assert_eq!(
            nav.next(&files, Some(&planned), Order::Shuffle),
            Some(current)
        );
    }
    #[test]
    fn order_switch_at_either_end_or_middle_of_a_5000_image_trail_is_immediate_both_ways() {
        let files = numbered(5000);
        for approach in [0, 1, 2] {
            for order in [Order::Random, Order::Shuffle] {
                for prefetch in [0, 7] {
                    for backward in [false, true] {
                        let mut nav = Navigator::default();
                        nav.reset(&files, Some(&files.as_slice()[0]));
                        let mut current = files.as_slice()[0].clone();
                        if approach == 1 {
                            // 1 -> 5000 -> 4999 -> 5000 -> 1: old history is BEHIND us.
                            for _ in 0..2 {
                                current = nav
                                    .previous(&files, Some(&current), Order::Sequential)
                                    .unwrap();
                            }
                            for _ in 0..2 {
                                current =
                                    nav.next(&files, Some(&current), Order::Sequential).unwrap();
                            }
                            assert_eq!(current, files.as_slice()[0]);
                            assert_eq!(nav.cursor, 2);
                        } else {
                            for _ in 0..3 {
                                current =
                                    nav.next(&files, Some(&current), Order::Sequential).unwrap();
                            }
                            for _ in 0..if approach == 0 { 3 } else { 1 } {
                                current = nav
                                    .previous(&files, Some(&current), Order::Sequential)
                                    .unwrap();
                            }
                        }
                        let anchor = current.clone();
                        let seen = nav.seen.clone();
                        nav.prefetch(&files, Some(&current), order, prefetch, prefetch);
                        assert_eq!(nav.history, VecDeque::from([anchor.clone()]));
                        assert_eq!(nav.cursor, 0);
                        assert_eq!(nav.seen, seen);
                        nav.prepare_plan(&files, order, backward, 1, Some(&current));
                        let expected = files.as_slice()
                            [if backward { nav.past[0] } else { nav.future[0] }]
                        .clone();
                        current = if backward {
                            nav.previous(&files, Some(&current), order)
                        } else {
                            nav.next(&files, Some(&current), order)
                        }
                        .unwrap();
                        assert_eq!(current, expected);
                        assert_eq!(nav.history.len(), 2);
                        let replay = if backward {
                            nav.next(&files, Some(&current), order)
                        } else {
                            nav.previous(&files, Some(&current), order)
                        };
                        assert_eq!(replay, Some(anchor));
                    }
                }
            }
        }
    }
    #[test]
    fn history_limit_retains_nearest_visits_and_current_when_reduced_in_the_middle() {
        let files = numbered(50);
        let mut nav = Navigator::default();
        nav.reset(&files, Some(&files.as_slice()[0]));
        assert_eq!(nav.history_limit(), DEFAULT_HISTORY_LIMIT);
        assert!(nav.set_history_limit(6));
        let mut current = files.as_slice()[0].clone();
        for _ in 0..20 {
            current = nav.next(&files, Some(&current), Order::Sequential).unwrap();
            assert!(nav.history_len() <= 6);
        }
        assert_eq!(
            nav.history,
            files.as_slice()[15..=20]
                .iter()
                .cloned()
                .collect::<VecDeque<_>>()
        );
        for _ in 0..2 {
            current = nav
                .previous(&files, Some(&current), Order::Sequential)
                .unwrap();
        }
        assert_eq!(current, files.as_slice()[18]);
        let seen = nav.seen.clone();
        let pool = nav.remaining.clone();
        assert!(nav.set_history_limit(4));
        assert_eq!(
            nav.history,
            files.as_slice()[16..=19]
                .iter()
                .cloned()
                .collect::<VecDeque<_>>()
        );
        assert_eq!(nav.history[nav.cursor], current);
        assert_eq!(nav.seen, seen);
        assert_eq!(nav.remaining, pool);
        let back = nav
            .previous(&files, Some(&current), Order::Sequential)
            .unwrap();
        assert_eq!(back, files.as_slice()[17]);
        assert_eq!(
            nav.next(&files, Some(&back), Order::Sequential),
            Some(current)
        );
        nav.set_history_limit(0);
        assert_eq!(nav.history_limit(), 2);
        assert!(nav.history_len() <= 2);
        nav.set_history_limit(usize::MAX);
        assert_eq!(nav.history_limit(), 100_000);
    }
    #[test]
    fn capped_bidirectional_shuffle_keeps_plans_and_cycle_uniqueness() {
        for count in [1, 2, 5, 31] {
            for limit in [2, 7] {
                let files = numbered(count);
                let mut nav = Navigator::default();
                nav.reset(&files, Some(&files.as_slice()[0]));
                nav.set_history_limit(limit);
                let mut current = files.as_slice()[0].clone();
                let mut visited = HashSet::from([current.clone()]);
                let allocation = nav.remaining.as_ptr();
                for (backward, steps) in
                    [(false, count * 3), (true, count * 8), (false, count * 12)]
                {
                    for _ in 0..steps {
                        let before = (
                            nav.cursor,
                            nav.history.clone(),
                            nav.seen.clone(),
                            nav.cycle,
                            nav.remaining_len,
                        );
                        let first = nav.prefetch(&files, Some(&current), Order::Shuffle, 7, 3);
                        assert_eq!(
                            first,
                            nav.prefetch(&files, Some(&current), Order::Shuffle, 7, 3)
                        );
                        assert_eq!(
                            before,
                            (
                                nav.cursor,
                                nav.history.clone(),
                                nav.seen.clone(),
                                nav.cycle,
                                nav.remaining_len
                            )
                        );
                        let fresh = if backward {
                            nav.cursor == 0
                        } else {
                            nav.cursor + 1 == nav.history.len()
                        };
                        let expected = if backward {
                            if fresh {
                                files.as_slice()[nav.past[0]].clone()
                            } else {
                                nav.history[nav.cursor - 1].clone()
                            }
                        } else if fresh {
                            files.as_slice()[nav.future[0]].clone()
                        } else {
                            nav.history[nav.cursor + 1].clone()
                        };
                        let cycle = nav.cycle;
                        current = if backward {
                            nav.previous(&files, Some(&current), Order::Shuffle)
                        } else {
                            nav.next(&files, Some(&current), Order::Shuffle)
                        }
                        .unwrap();
                        assert_eq!(current, expected);
                        assert!(nav.history_len() <= limit);
                        assert_eq!(nav.history[nav.cursor], current);
                        assert_eq!(nav.remaining.as_ptr(), allocation);
                        if fresh {
                            if nav.cycle != cycle {
                                assert_eq!(visited.len(), count);
                                visited.clear();
                            }
                            assert!(visited.insert(current.clone()));
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn first_views_are_prepared_in_the_chosen_folders() {
        let root = std::env::temp_dir().join("noirview-scope");
        let (watched, flat, favorite, chosen) = (
            root.join("watched"),
            root.join("flat"),
            root.join("favorite"),
            root.join("chosen"),
        );
        let image = |dir: &Path| dir.join("sub").join("a.png");
        let mut s = Settings {
            loading_mode: LoadingMode::Aggressive,
            first_views_for_all: true,
            ..Default::default()
        };
        s.watched_folders = vec![
            WatchedFolder {
                path: watched.clone(),
                subfolders: true,
                ..Default::default()
            },
            WatchedFolder {
                path: flat.clone(),
                subfolders: false,
                ..Default::default()
            },
        ];
        s.favorite_folders = vec![FavoriteFolder {
            name: String::new(),
            path: favorite.clone(),
        }];
        s.first_view_folders = vec![chosen.clone()];
        let other = root.join("other").join("a.png");
        assert!(s.first_views_for(&other));
        s.first_views_everywhere = false;
        assert!(!s.first_views_for(&other));
        let before = s.first_view_scope_key();
        s.first_views_watched = true;
        assert_ne!(s.first_view_scope_key(), before);
        assert!(s.first_views_for(&image(&watched)));
        assert!(!s.first_views_for(&image(&flat)));
        assert!(s.first_views_for(&flat.join("a.png")));
        assert!(!s.first_views_for(&image(&favorite)));
        s.first_views_favorites = true;
        assert!(s.first_views_for(&image(&favorite)));
        assert!(!s.first_views_for(&image(&chosen)));
        s.first_views_selected = true;
        assert!(s.first_views_for(&image(&chosen)));
        // A folder whose name only starts the same is not inside.
        assert!(!s.first_views_for(&root.join("chosen2").join("a.png")));
        s.loading_mode = LoadingMode::Standard;
        assert!(!s.first_views_for(&image(&chosen)));
    }
    #[test]
    fn first_view_cache_limits() {
        let mut s = Settings::default();
        assert_eq!((s.proxy_budget_mb(), s.proxy_keep_free()), (1024, 0));
        s.proxy_cache_unlimited = true;
        assert_eq!(s.proxy_budget_mb(), crate::thumbnail_cache::UNLIMITED_MB);
        assert_eq!(s.proxy_keep_free(), 20 << 30);
    }
}
