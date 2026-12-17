use crate::icons::{self, Icon};
use crate::{
    audio::Music,
    folder::{self, FolderLoader, Progress, Update},
    imaging::Images,
    input::{Dwell, WheelNavigation},
    magnifier::{self, Magnifier},
    metadata,
    model::*,
    operations::{self, Conflict, MoveItem},
    startup::{Loaded, Startup},
    state::{Notice, StateWriter},
    storage::{self, Store},
};
use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{self, Color32, Id, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
const GREEN: Color32 = Color32::from_rgb(110, 224, 176);
const RED: Color32 = Color32::from_rgb(243, 101, 121);
/// The Favorite heart under grid images.
const HEART_RED: Color32 = Color32::from_rgb(235, 70, 80);
/// Move selected mode: the Move button's mark and the chosen tiles' borders.
const MOVE_BLUE: Color32 = Color32::from_rgb(90, 160, 255);
/// Keyword reading shorter than this (a just written file read again) shows
/// no note.
const INDEX_SHOWN_AFTER: Duration = Duration::from_millis(600);
/// How long *(paused)* stays after background caching last paused.
const PAUSED_HELD: Duration = Duration::from_millis(1500);
fn paused_shown(paused_at: Option<Instant>, now: Instant) -> bool {
    paused_at.is_some_and(|at| now.saturating_duration_since(at) < PAUSED_HELD)
}
/// Settings' pages, in the column at the left.
const SETTINGS_PAGES: &[&str] = &[
    "Image view",
    "Browsing",
    "Grid",
    "Bars & buttons",
    "Move & delete",
    "Folders & tags",
    "Performance",
    "Music",
    "Upscaling (AI)",
    "Profiles & backup",
    "Shortcuts & gestures",
    "Advanced",
];
/// What each Settings page's Reset sets back to the defaults (lists of
/// folders and files, chosen paths and remembered places stay).
const SETTINGS_RESET: [&[&str]; 12] = [
    &[
        "display_mode",
        "colour_manage",
        "animate_gif",
        "animation_mb",
        "magnifier",
        "lens_px",
        "lens_zoom",
        "lens_border",
        "lens_soft_edges",
        "lens_feather_px",
        "lens_full_window",
        "jpeg_preview",
        "fast_browse_previews",
        "fast_browse_rate",
        "fast_browse_pause_ms",
        "fast_browse_ahead",
        "keep_previous_image",
        "fullscreen_image_only",
        "image_title_folder",
        "path_forward_slashes",
        "path_tail_settings",
        "path_tail_other",
        "title_raise",
    ],
    &[
        "order",
        "sort_key",
        "sort_descending",
        "wheel_up_next",
        "random_wheel_both",
        "history_limit",
        "keep_selected_tags",
        "round_notice",
        "round_notice_dialog",
        "round_notice_size",
        "round_notice_secs",
        "round_notice_opacity",
        "round_notice_images",
        "round_notice_fade",
        "round_notice_fade_ms",
        "round_notice_image_only",
        "round_notice_place",
        "round_notice_color",
        "edges",
        "side_px",
        "side_ms",
        "top_delete",
        "top_px",
        "top_ms",
        "slideshow_secs",
        "slideshow_order",
        "slideshow_side_px",
        "slideshow_side_ms",
        "slideshow_top_px",
        "slideshow_top_ms",
    ],
    &[
        "thumbnail_count",
        "grid_round_full",
        "grid_page_arrows",
        "grid_open_at_current",
        "grid_random_both",
        "filter_per_view",
        "grid_wheel_pages",
        "grid_wheel_down_next",
        "grid_wheel_sideways",
        "grid_sideways_left_next",
        "grid_page_wrap",
        "grid_position_bar",
        "grid_position_bar_pages",
        "grid_position_bar_side",
        "grid_position_bar_label",
        "grid_scroll_on",
        "grid_scroll_row",
        "confirm_preset_remove",
        "grid_start_mode",
        "grid_bar_icons",
        "grid_controls_top",
        "grid_hide_toolbar_text",
        "grid_bar_fixed_width",
        "grid_bar_fixed",
        "grid_bar_bottom",
        "grid_hide_toolbar",
        "grid_bar_colors",
        "grid_text_colors",
        "grid_text_font_colors",
        "grid_keep_tag_mode",
        "grid_show_marks",
        "grid_marks_icons",
        "grid_caption_range",
        "grid_caption_folder",
        "grid_caption_count",
        "grid_hover_preview",
        "hover_preview_ms",
        "hover_circle",
        "hover_circle_pct",
        "hover_circle_reveal_px",
        "hover_circle_fade",
        "hover_circle_always",
        "hover_circle_opacity",
        "hover_circle_width",
        "preview_size",
        "preview_close_top",
        "preview_close_left",
        "preview_close_right",
        "preview_close_click",
        "preview_close_px",
        "preview_close_ms",
        "preview_close_move_px",
        "preview_close_move_dir",
        "normal_keeps_selection",
        "selection_flash",
        "selection_toast",
        "selection_toast_size",
        "selection_toast_width",
        "selection_toast_height",
        "grid_viewer_browse",
        "grid_viewer_grid_order",
        "grid_hold_ms",
        "magnify_on_move",
        "magnify_at_once",
    ],
    &[
        "bar_width",
        "tags_max_width",
        "bar_height",
        "bar_bottom",
        "bar_bottom_grid",
        "bar_locked",
        "bar_lock_universal",
        "bar_locked_grid",
        "bar_offset",
        "bar_color",
        "show_favorites_button",
        "bar_edge_px",
        "bar_delay_ms",
        "bar_buttons",
        "hover",
        "hover_trash",
        "hover_move",
        "hover_settings",
        "hover_ms",
        "destructive_ms",
        "hover_ring",
        "delete_size",
        "delete_color",
        "delete_marked_recolor",
        "exclusive_marks",
        "delete_marked_grid",
        "delete_marked_color",
        "delete_opacity",
        "delete_border",
        "delete_border_width",
        "delete_border_color",
        "close_angle",
        "close_size",
        "delete_close_opacity",
        "delete_undo_opacity",
        "delete_lock_opacity",
        "delete_pos_locked",
        "delete_undo_size",
        "delete_lock_size",
        "delete_lock_icon",
        "delete_counter",
        "delete_counter_size",
        "delete_counter_gap",
        "delete_counter_opacity",
        "move_color",
        "move_size",
        "move_opacity",
        "move_border",
        "move_border_width",
        "move_border_color",
        "move_close_angle",
        "move_close_size",
        "move_close_opacity",
        "move_restore_opacity",
        "move_lock_opacity",
        "move_pos_locked",
        "move_restore_size",
        "move_lock_size",
        "move_lock_icon",
        "move_marked_color",
        "move_counter",
        "move_counter_size",
        "move_counter_gap",
        "move_counter_opacity",
        "move_marked_grey",
        "back_button",
        "back_seconds",
        "back_size",
        "back_color",
        "back_ring_color",
        "back_ring_width",
        "back_opacity",
        "back_text_size",
        "back_pos_locked",
        "float_lock",
        "float_lock_size",
        "float_lock_at",
        "float_lock_color",
        "float_lock_opacity",
    ],
    &[
        "confirm_delete",
        "confirm_restore",
        "forget_deletion_on_close",
        "verified_move",
        "move_history_keep",
        "move_keep_names",
        "move_digits",
        "move_fill_gaps",
        "move_grid_all",
        "move_grid_count",
        "move_grid_round_full",
        "move_grid_row",
        "move_grid_browse",
        "move_grid_marks",
        "trash_grid_marks",
        "move_x_color",
        "move_x_corner",
        "move_x_offset",
        "move_mark_corner",
        "move_mark_offset",
        "move_grid_frame",
        "move_grid_frame_color",
        "move_grid_frame_width",
        "move_grid_frame_opacity",
        "move_x_size",
        "move_x_opacity",
        "grid_move_marks",
    ],
    &[
        "recursive",
        "folder_gone_window",
        "remember_favorite_places",
        "favorite_style",
        "watch_folders",
        "watch_while_active",
        "watch_when_unfocused",
        "watch_background",
        "watch_pace",
        "watch_use_journal",
        "usn_autostart",
        "save_note_size",
        "save_note_opacity",
    ],
    &[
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
        "notify_read_failures",
        "cache_alert_percent",
        "prefetch_ahead",
        "prefetch_behind",
        "thumbnail_cache_mb",
        "thumbnail_side",
        "cache_mb",
        "memory_use",
        "low_latency_display",
        "graphics_backend",
        "remember_window",
    ],
    &["music_shuffle", "volume"],
    &["upscale", "upscale_factor", "sharpen", "tile_size"],
    &[
        "backup_exit",
        "backup_schedule",
        "backup_days",
        "backup_hour",
        "backup_minute",
        "backup_keep",
    ],
    &[
        "shortcuts",
        "gestures",
        "gesture_opens_tile",
        "gesture_trail",
        "gesture_trail_color",
        "gesture_trail_width",
        "gesture",
        "gesture_min_px",
        "gesture_max_ms",
    ],
    &[
        "settings_search_opacity",
        "diagnostic_log",
        "window_diagnostics",
    ],
];
const SETTINGS_FOLDERS: usize = 5;
const SETTINGS_PERFORMANCE: usize = 6;
const SETTINGS_PROFILES: usize = 9;
/// The profile choice for no profile in use.
const NO_PROFILE: &str = "None";
const TAG_YELLOW: Color32 = Color32::from_rgb(245, 202, 83);
const MUTED: Color32 = Color32::from_rgb(130, 142, 156);
/// One keyword save: its images and the words, added or (from the keyword
/// editor) replacing the image's own.
#[derive(Serialize, Deserialize)]
struct TagJob {
    entries: Vec<(PathBuf, BTreeSet<String>)>,
    replacing: bool,
    /// Skipped when the saving was cancelled after it was queued.
    #[serde(skip)]
    epoch: u64,
    /// The thumbnail caches whose entries of each image stay current.
    #[serde(skip)]
    caches: Vec<Arc<crate::thumbnail_cache::ThumbnailCache>>,
}
/// Floating buttons' lock zones: the pointer that enters one is held there;
/// a left press acts on the image shown, a right press lets go (the zone
/// holds again only once the pointer has left it). Presses, not clicks: a
/// click needs the mouse still, and a held pointer is always being put back.
#[derive(Default)]
struct FloatLock {
    /// The button (0: trash, 1: move) holding the pointer, and where.
    held: Option<(u8, Pos2)>,
    /// Let go there (a bit per button): not held again until the pointer
    /// leaves that button's zone. Each its own: the other button's zone,
    /// which the pointer is not in, must not clear it.
    wait_leave: u8,
    /// The buttons whose zone was drawn this frame.
    seen: u8,
    /// A left press acted: the button's own click on its release is not a
    /// second action (after a window opened and let the pointer go).
    swallow: bool,
}
#[derive(Debug, PartialEq, Eq)]
enum LockStep {
    Nothing,
    Act,
    Released,
}
impl FloatLock {
    fn holds(&self, button: u8) -> bool {
        self.held.is_some_and(|(b, _)| b == button)
    }
    /// Held, or the press that acted not yet released: the button's own
    /// click does nothing.
    fn busy(&self, button: u8) -> bool {
        self.holds(button) || self.swallow
    }
    /// One frame of `button`'s zone (centre, radius); the step, and where the
    /// pointer is put back to when it moved off.
    fn step(
        &mut self,
        button: u8,
        zone: (Pos2, f32),
        pointer: Option<Pos2>,
        clicks: (bool, bool),
        allowed: bool,
    ) -> (LockStep, Option<Pos2>) {
        self.seen |= 1 << button;
        let inside = pointer.is_some_and(|p| p.distance(zone.0) <= zone.1);
        let bit = 1u8 << button;
        if !allowed {
            if self.holds(button) {
                self.held = None;
                if inside {
                    self.wait_leave |= bit;
                }
                return (LockStep::Released, None);
            }
            return (LockStep::Nothing, None);
        }
        if let Some((_, at)) = self.held.filter(|(b, _)| *b == button) {
            if clicks.1 {
                self.held = None;
                self.wait_leave |= bit;
                return (LockStep::Released, None);
            }
            // Off the window too (a fast move): put back.
            let warp = pointer.is_none_or(|p| p.distance(at) > 0.5).then_some(at);
            let step = if clicks.0 {
                LockStep::Act
            } else {
                LockStep::Nothing
            };
            return (step, warp);
        }
        if !inside {
            self.wait_leave &= !bit;
        } else if self.held.is_none() && self.wait_leave & bit == 0 {
            self.held = Some((button, zone.0));
        }
        (LockStep::Nothing, None)
    }
    /// After the floating buttons: a zone not drawn (its button hidden)
    /// lets go.
    fn end_frame(&mut self) {
        if self.held.is_some_and(|(b, _)| self.seen & (1 << b) == 0) {
            self.held = None;
        }
        self.seen = 0;
    }
}
/// A note placed where it was put (kept in Settings, not in the window's
/// memory, which a small first frame could move), kept on the screen.
fn note_area(ctx: &egui::Context, id: Id, at: Pos2, dragging: bool) -> egui::Area {
    let area = egui::Area::new(id)
        .movable(true)
        .order(egui::Order::Foreground);
    if dragging {
        return area;
    }
    let screen = ctx.screen_rect();
    let at = Pos2::new(
        at.x.clamp(screen.left(), (screen.right() - 80.).max(screen.left())),
        at.y.clamp(screen.top(), (screen.bottom() - 40.).max(screen.top())),
    );
    area.current_pos(at)
}
#[derive(Clone, Copy)]
enum NoteIcon {
    Pause,
    Play,
    Stop,
    Cross,
}
/// A small round button with a drawn sign, sized to a note's text.
fn note_button(ui: &mut egui::Ui, size: f32, icon: NoteIcon) -> egui::Response {
    let side = size * 1.5;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    let visuals = ui.style().interact(&response);
    let p = ui.painter();
    p.circle_filled(rect.center(), side / 2., visuals.bg_fill);
    let c = rect.center();
    let u = size * 0.32;
    let color = visuals.fg_stroke.color;
    match icon {
        NoteIcon::Pause => {
            for x in [-0.6, 0.6] {
                p.rect_filled(
                    Rect::from_center_size(c + Vec2::new(x * u, 0.), Vec2::new(u * 0.55, u * 2.)),
                    1.,
                    color,
                );
            }
        }
        NoteIcon::Play => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-0.7 * u, -u),
                    c + Vec2::new(1.0 * u, 0.),
                    c + Vec2::new(-0.7 * u, u),
                ],
                color,
                Stroke::NONE,
            ));
        }
        NoteIcon::Stop => {
            p.rect_filled(Rect::from_center_size(c, Vec2::splat(u * 1.7)), 2., color);
        }
        NoteIcon::Cross => {
            let s = Stroke::new((size * 0.12).max(1.5), color);
            p.line_segment([c + Vec2::new(-u, -u), c + Vec2::new(u, u)], s);
            p.line_segment([c + Vec2::new(-u, u), c + Vec2::new(u, -u)], s);
        }
    }
    response
}
/// Shared with the keyword writer: pause, cancel, and where it is.
#[derive(Default)]
struct TagControl {
    paused: AtomicBool,
    /// Jobs queued before this were cancelled.
    cancel: AtomicU64,
    /// A file is being written (it is never cut short).
    writing: AtomicBool,
    /// Images written or skipped, ever.
    processed: AtomicU64,
}
impl TagControl {
    /// Paused between two files: NoirView can close at once, and the rest
    /// is saved when it next starts.
    fn idle(&self) -> bool {
        self.paused.load(Ordering::SeqCst) && !self.writing.load(Ordering::SeqCst)
    }
}
/// The queued keyword saves, kept on disk while they are written so that
/// saves paused, cut off or left when NoirView closed go on at the next start.
const TAG_QUEUE_FILE: &str = "keyword-queue.jsonl";
const TAG_QUEUE_DONE: &str = "keyword-queue.done";
#[derive(Clone)]
struct EventSender {
    tx: Sender<Event>,
    ctx: egui::Context,
}
impl EventSender {
    fn send(&self, event: Event) -> Result<(), crossbeam_channel::SendError<Event>> {
        self.tx.send(event)?;
        self.ctx.request_repaint();
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    None,
    Tags,
    Favorites,
    Filter,
}
enum Event {
    /// Copy image: the decoded pixels, ready for the clipboard.
    CopyImage(Result<egui::ColorImage, String>),
    Open(PathBuf),
    Destination(PathBuf),
    Tracks(Vec<PathBuf>),
    Model(PathBuf),
    Runtime(PathBuf),
    ExtraBackup(PathBuf),
    ThumbnailCacheDir(PathBuf),
    FirstViewFolder(PathBuf),
    /// A folder chosen for the favorite folders (new, or replacing one).
    FavoriteFolder(PathBuf),
    /// Where a kind of file dialog was when it closed.
    DialogPlace(String, [i32; 2]),
    WatchFolder(PathBuf),
    /// USN service state and its version (if it answered).
    UsnStatus(crate::usn::State, Option<String>),
    /// Result of installing, removing or testing the USN service.
    UsnDone(String),
    /// The background watcher handed over (or another window keeps it).
    WatchOwner(Option<std::fs::File>),
    RestoreChoice(PathBuf),
    Tagged(Vec<(PathBuf, Result<BTreeSet<String>, String>)>),
    /// Images of a cancelled save, left as they were.
    TagSkipped(Vec<PathBuf>),
    /// More keywords written (the count is in `TagControl`).
    TagProgress,
    KeywordsRead {
        request: u64,
        path: PathBuf,
        result: Result<BTreeSet<String>, String>,
    },
    Deleted(Vec<PathBuf>, Vec<String>),
    /// Images moved back from the Recycle Bin, and errors.
    Restored(Vec<PathBuf>, Vec<String>),
    Moved(operations::MoveReport),
    State(Notice),
    ThumbnailCacheCleared(Result<(), String>),
    ThumbnailCacheFlushed,
    Recovered(Result<Vec<(PathBuf, PathBuf)>, String>),
    /// Files sorted by a metadata key on a worker: (request, files).
    Sorted(u64, crate::model::Files),
    /// The keyword index check's report (Settings → Folders & tags).
    IndexChecked(Result<String, String>),
}
/// Page load times: until everything was on screen, and how long workers
/// were preparing the thumbnails (also when that happened in advance).
type PageTimes = (Duration, Option<Duration>);
/// Timing of one image in the viewer, for verifying first views.
struct ViewTimer {
    path: PathBuf,
    opened: Instant,
    /// Where the full image stood when it came on screen (diagnostic log).
    at_open: String,
    /// Reduced picture shown before full detail: (after, longer side in px).
    first: Option<(Duration, usize)>,
    /// A larger reduced picture that replaced it (a stored first view after
    /// the grid thumbnail).
    better: Option<(Duration, usize)>,
    sharp: Option<Duration>,
}
impl ViewTimer {
    fn summary(&self) -> Option<String> {
        let sharp = self.sharp?.as_millis();
        if self.first.is_none() {
            return Some(format!(
                "full detail after {sharp} ms, no first view needed [{}]",
                self.at_open
            ));
        }
        let mut text = String::new();
        for (after, side) in self.first.iter().chain(&self.better) {
            text += &format!(
                "{} {side} px after {} ms · ",
                first_view_name(*side),
                after.as_millis()
            );
        }
        Some(format!(
            "{text}full detail after {sharp} ms [{}]",
            self.at_open
        ))
    }
    /// A reduced picture arrived on screen.
    fn reduced(&mut self, side: usize) {
        let shown = self.better.or(self.first).map(|(_, side)| side);
        let at = (self.opened.elapsed(), side);
        match shown {
            None => self.first = Some(at),
            Some(old) if side > old => self.better = Some(at),
            _ => {}
        }
    }
    /// A stored first view (not just a thumbnail) was on screen.
    fn had_first_view(&self) -> bool {
        self.first
            .iter()
            .chain(&self.better)
            .any(|(_, side)| *side > 1024)
    }
}
/// Stored first views are larger than any thumbnail or embedded preview.
/// The notice after a graphics choice did not start last time.
fn backend_failed_notice(failed: &str) -> String {
    if failed.contains("OpenGL") {
        format!("{failed} did not start; NoirView now uses Vulkan / DirectX 12. Choose OpenGL in Settings > Display to try it again.")
    } else {
        format!(
            "The graphics backend \"{failed}\" did not start; NoirView uses the automatic choice."
        )
    }
}

/// Paint times for the diagnostic log: frames that uploaded textures (count,
/// MB, average and longest ms) and the others (count, average ms). On
/// Vulkan / DirectX 12 the wait for the display is left out.
fn paint_summary(p: &eframe::noirview_diag::PaintStats) -> String {
    let average = |ms: f64, n: u64| if n == 0 { 0.0 } else { ms / n as f64 };
    format!(
        "{} uploads {:.1} MB avg {:.1} ms max {:.1} ms · {} frames avg {:.2} ms",
        p.upload_frames,
        p.upload_bytes as f64 / 1_048_576.0,
        average(p.upload_ms, p.upload_frames),
        p.upload_max_ms,
        p.plain_frames,
        average(p.plain_ms, p.plain_frames),
    )
}

fn first_view_name(side: usize) -> &'static str {
    if side > 1024 {
        "First view"
    } else {
        "Preview"
    }
}
/// NoirView's window, for file and folder dialogs: owned by it, a dialog
/// stays in front of it (and the window waits for the dialog).
struct ParentWindow {
    window: wgpu::rwh::RawWindowHandle,
    display: wgpu::rwh::RawDisplayHandle,
}
impl wgpu::rwh::HasWindowHandle for ParentWindow {
    fn window_handle(&self) -> Result<wgpu::rwh::WindowHandle<'_>, wgpu::rwh::HandleError> {
        // SAFETY: the handle of the app's own window, which outlives the
        // dialogs (they end before the window closes).
        Ok(unsafe { wgpu::rwh::WindowHandle::borrow_raw(self.window) })
    }
}
impl wgpu::rwh::HasDisplayHandle for ParentWindow {
    fn display_handle(&self) -> Result<wgpu::rwh::DisplayHandle<'_>, wgpu::rwh::HandleError> {
        // SAFETY: as above.
        Ok(unsafe { wgpu::rwh::DisplayHandle::borrow_raw(self.display) })
    }
}
/// Clears the open-dialog flag when the dialog thread ends (also on panic).
struct PickDone(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl Drop for PickDone {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}
/// The small window above a held button.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Popup {
    /// Open folder held: the favorite folders.
    Favorites,
    /// Go to held: an image or page number.
    GoTo,
    /// The Move dialog's Favourites: a favorite folder as the destination.
    Destination,
    /// The Profile button: the profiles as text.
    Profiles,
}
#[derive(Clone)]
enum Dialog {
    RemovePreset(usize),
    RemoveTags(BTreeSet<String>),
    Delete(Vec<PathBuf>),
    /// Restore deleted: these images back from the Recycle Bin?
    RestoreDeleted(Vec<PathBuf>),
    /// Every image of the list has been shown (round notice).
    RoundDone(usize),
    /// Delete this profile?
    DeleteProfile(String),
    /// Set this Settings page back to the defaults?
    ResetSettingsPage(usize),
    Move(MovePlan),
    Conflict(Vec<MoveItem>),
    Restore(PathBuf),
    Recover(PathBuf),
    ClearThumbnails,
    Rescan,
    Reindex,
    Error(String),
    /// A report to read (title, text).
    Report(&'static str, String),
    /// Images that could not be read (`failures`), newest first.
    Failures,
    /// The marks cleared last back (current marks replaced)?
    RestoreMarks,
    /// A watched folder's cache share is (nearly) full, or the cache's disk
    /// is low on space (`folder` None); `first_views`: the first-view cache.
    CacheFull {
        folder: Option<PathBuf>,
        first_views: bool,
        percent: u32,
        budget: u64,
    },
}
/// What the marked images' Move grid replaced (restored on leaving it).
struct MoveGridSaved {
    filter: Filter,
    current: Option<PathBuf>,
    grid_normal: bool,
    /// The images marked for the Recycle Bin (not those to move): Trash
    /// instead of Move, and the marks stay when it closes.
    trash: bool,
}
/// The Move dialog: what to move, how to name it, and the resulting plan
/// (made again when the destination or the naming changes).
#[derive(Clone)]
struct MovePlan {
    sources: Vec<PathBuf>,
    keep_names: bool,
    /// Chosen images (Move selected) rather than the whole folder.
    selected: bool,
    /// Sequence names' width, and whether free numbers come first
    /// (Settings → Move & delete).
    digits: usize,
    fill_gaps: bool,
    /// The image shown (the floating Move button), or the images marked
    /// with it.
    one: bool,
    marked: bool,
    items: Result<Vec<MoveItem>, String>,
}
impl MovePlan {
    fn new(
        sources: Vec<PathBuf>,
        keep_names: bool,
        selected: bool,
        dest: &Path,
        (digits, fill_gaps): (usize, bool),
    ) -> Self {
        let mut plan = Self {
            sources,
            keep_names,
            selected,
            digits,
            fill_gaps,
            one: false,
            marked: false,
            items: Ok(vec![]),
        };
        plan.replan(dest);
        plan
    }
    fn replan(&mut self, dest: &Path) {
        self.items = operations::plan_names(
            &self.sources,
            dest,
            self.keep_names,
            self.digits,
            self.fill_gaps,
        )
        .map_err(|e| format!("{e:#}"));
    }
}
/// Where a hover-activated control is; each area has its own setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum HoverArea {
    /// Toolbar, grid controls, menus, dialogs (`Settings::hover`).
    #[default]
    General,
    /// The floating trash button (`Settings::hover_trash`).
    Trash,
    /// The Settings window (`Settings::hover_settings`).
    Settings,
    /// The floating Move button (`Settings::hover_move`).
    Move,
}
#[derive(Default)]
struct Hover {
    states: HashMap<Id, Dwell>,
    responses: Vec<(egui::Response, bool)>,
    pending: Option<Pos2>,
    /// Any area on: dwell tracking runs.
    enabled: bool,
    general: bool,
    trash: bool,
    settings: bool,
    moving: bool,
    /// Area of controls registered with `watch`.
    area: HoverArea,
    /// Draw the green ring that fills up before a control activates.
    ring: bool,
    normal: Duration,
    danger: Duration,
    /// Settings' search (lower case): matching controls are outlined and
    /// their labels kept in `found`.
    search: String,
    /// Search with typos allowed (Settings' Looser matching).
    loose: bool,
    /// Opacity of the search outlines.
    outline: f32,
    found: Vec<String>,
    /// Where the first match was drawn.
    first_found: Option<Rect>,
    /// Settings sections folded shut ("page/title"), the page drawn, and
    /// its sections as drawn (key, open).
    folded: std::collections::BTreeSet<String>,
    fold_page: usize,
    fold_seen: Vec<(String, bool)>,
}
impl Hover {
    /// A control, text or title with the search words: outlined, listed.
    fn found(&mut self, ui: &egui::Ui, rect: Rect, label: &str) {
        if self.search.is_empty() || !search_matches(label, &self.search, self.loose) {
            return;
        }
        self.found.push(label.to_owned());
        self.first_found.get_or_insert(rect);
        ui.painter().rect_stroke(
            rect.expand(3.),
            4.,
            Stroke::new(
                1.5_f32,
                Color32::from_rgb(240, 200, 80).gamma_multiply(self.outline.clamp(0.1, 1.)),
            ),
            egui::StrokeKind::Outside,
        );
    }
    fn begin(&mut self, s: &Settings) {
        self.responses.clear();
        self.outline = s.settings_search_opacity;
        self.general = s.hover;
        self.trash = s.hover_trash();
        self.settings = s.hover_settings();
        self.moving = s.hover_move();
        self.enabled = self.general || self.trash || self.settings || self.moving;
        self.area = HoverArea::General;
        self.ring = s.hover_ring;
        self.normal = Duration::from_millis(s.hover_ms);
        self.danger = Duration::from_millis(s.destructive_ms.max(s.hover_ms));
        if !self.enabled {
            self.states.clear();
            self.pending = None;
        }
    }
    fn allows(&self, area: HoverArea) -> bool {
        match area {
            HoverArea::General => self.general,
            HoverArea::Trash => self.trash,
            HoverArea::Settings => self.settings,
            HoverArea::Move => self.moving,
        }
    }
    fn watch(&mut self, r: egui::Response, danger: bool) -> egui::Response {
        self.watch_in(self.area, r, danger)
    }
    fn watch_in(&mut self, area: HoverArea, r: egui::Response, danger: bool) -> egui::Response {
        if self.allows(area) {
            self.responses.push((r.clone(), danger));
        }
        r
    }
    fn button(
        &mut self,
        ui: &mut egui::Ui,
        label: impl Into<egui::WidgetText>,
        active: bool,
        enabled: bool,
        danger: bool,
    ) -> bool {
        let label: egui::WidgetText = label.into();
        let text = label.text().to_owned();
        let button = egui::Button::new(label).selected(active);
        let r = ui.add_enabled(enabled, button);
        self.found(ui, r.rect, &text);
        self.watch(r, danger).clicked()
    }
    fn icon(
        &mut self,
        ui: &mut egui::Ui,
        icon: Icon,
        label: &str,
        active: bool,
        enabled: bool,
    ) -> bool {
        self.icon_response(ui, icon, label, active, enabled, None, false)
            .clicked()
    }
    /// An icon button in the toolbar style; `color` replaces the normal
    /// icon colour (the grid icon bar's per-button colours).
    #[allow(clippy::too_many_arguments)]
    fn icon_response(
        &mut self,
        ui: &mut egui::Ui,
        icon: Icon,
        label: &str,
        active: bool,
        enabled: bool,
        color: Option<Color32>,
        danger: bool,
    ) -> egui::Response {
        let response = ui
            .push_id(label, |ui| {
                ui.add_enabled(
                    enabled,
                    egui::Button::new("")
                        .min_size(Vec2::splat(38.))
                        .frame(false),
                )
            })
            .inner;
        let color = match color {
            Some(c) if enabled => c,
            Some(c) => c.gamma_multiply(0.35),
            None if !enabled => MUTED.gamma_multiply(0.4),
            None if active => GREEN,
            None => Color32::from_rgb(194, 206, 216),
        };
        if response.hovered() || active {
            ui.painter().rect_filled(
                response.rect,
                10.,
                if active {
                    Color32::from_rgb(34, 68, 55)
                } else {
                    Color32::from_rgb(45, 54, 65)
                },
            );
        }
        icons::paint(ui.painter(), response.rect.center(), icon, color);
        self.watch(response.on_hover_text(label), danger)
    }
    /// A text on a Settings page (found by the search too).
    fn note(&mut self, ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
        let text: egui::WidgetText = text.into();
        let words = text.text().to_owned();
        let r = ui.label(text);
        self.found(ui, r.rect, &words);
        r
    }
    /// A path with its last folders in their own colour (found by the
    /// search too).
    #[allow(clippy::too_many_arguments)]
    fn path_note(
        &mut self,
        ui: &mut egui::Ui,
        prefix: &str,
        path: &Path,
        file: bool,
        tail: &PathTail,
        color: Option<Color32>,
        truncate: bool,
    ) -> egui::Response {
        let job = path_label(ui, prefix, path, file, tail, color);
        self.job_note(ui, job, truncate)
    }
    /// A prepared text (a path's colours) as a note.
    fn job_note(
        &mut self,
        ui: &mut egui::Ui,
        job: egui::text::LayoutJob,
        truncate: bool,
    ) -> egui::Response {
        let words = job.text.clone();
        let mut label = egui::Label::new(job);
        if truncate {
            label = label.truncate();
        }
        let r = ui.add(label);
        self.found(ui, r.rect, &words);
        r
    }
    /// A section's title within a Settings page (found by the search
    /// too); a click folds or unfolds it. Whether its settings are shown
    /// (always while searching).
    fn section(&mut self, ui: &mut egui::Ui, title: &str) -> bool {
        ui.add_space(14.);
        let key = format!("{}/{title}", self.fold_page);
        let row = ui.horizontal(|ui| {
            ui.add_space(14.);
            ui.label(RichText::new(title).strong().size(15.).color(GREEN));
        });
        let rect = row.response.rect;
        let r = ui
            .interact(rect, ui.id().with(("section", &key)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.clicked() && self.search.is_empty() && !self.folded.remove(&key) {
            self.folded.insert(key.clone());
        }
        let shut = self.folded.contains(&key);
        let open = !shut || !self.search.is_empty();
        let c = Pos2::new(rect.left() + 5., rect.center().y);
        let points = if open {
            vec![
                c + Vec2::new(-4.5, -2.5),
                c + Vec2::new(4.5, -2.5),
                c + Vec2::new(0., 3.5),
            ]
        } else {
            vec![
                c + Vec2::new(-2.5, -4.5),
                c + Vec2::new(3.5, 0.),
                c + Vec2::new(-2.5, 4.5),
            ]
        };
        let color = if r.hovered() {
            GREEN
        } else {
            GREEN.gamma_multiply(0.7)
        };
        ui.painter()
            .add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        self.found(ui, rect, title);
        self.fold_seen.push((key, !shut));
        ui.add_space(2.);
        open
    }
    fn check(&mut self, ui: &mut egui::Ui, value: &mut bool, label: &str) {
        let r = ui.checkbox(value, label);
        self.found(ui, r.rect, label);
        self.watch(r, false);
    }
    fn slider<T: egui::emath::Numeric>(
        &mut self,
        ui: &mut egui::Ui,
        value: &mut T,
        range: std::ops::RangeInclusive<T>,
        label: &str,
    ) {
        let r = ui.add(egui::Slider::new(value, range).text(label));
        self.found(ui, r.rect, label);
        self.watch(r, false);
    }
    /// A number typed or dragged, without an upper limit to speak of.
    fn number(&mut self, ui: &mut egui::Ui, value: &mut usize, suffix: &str, label: &str) {
        let r = ui
            .horizontal(|ui| {
                let r = ui.add(
                    egui::DragValue::new(value)
                        .range(0..=1usize << 24)
                        .speed(16.)
                        .suffix(suffix),
                );
                ui.label(label);
                r
            })
            .inner;
        self.found(ui, r.rect, label);
        self.watch(r, false);
    }
    fn finish(&mut self, ctx: &egui::Context) {
        if !self.enabled {
            return;
        }
        if ctx.input(|i| i.pointer.any_down()) {
            self.states.clear();
            self.pending = None;
            return;
        }
        let now = Instant::now();
        let selected = self
            .responses
            .iter()
            .rev()
            .find(|(r, _)| r.hovered() && r.enabled())
            .map(|(r, d)| (r.id, *d));
        let ids: HashSet<_> = self.responses.iter().map(|(r, _)| r.id).collect();
        self.states.retain(|id, _| ids.contains(id));
        let mut progress = 0.;
        for id in ids {
            let active = selected.map(|v| v.0 == id).unwrap_or(false);
            let delay = if selected.map(|v| v.1).unwrap_or(false) {
                self.danger
            } else {
                self.normal
            };
            let dwell = self.states.entry(id).or_default();
            if dwell.update(active, delay, now) {
                self.pending = ctx.pointer_hover_pos();
            }
            if active {
                progress = dwell.progress(delay, now);
            }
        }
        if self.pending.is_some() {
            ctx.request_repaint();
        }
        if self.states.values().any(Dwell::pending) {
            ctx.request_repaint_after(crate::repaint::ANIMATION);
        }
        if self.ring && progress > 0. && progress < 1. {
            if let Some(pos) = ctx.pointer_hover_pos() {
                let points: Vec<_> = (0..=40)
                    .map(|i| {
                        let a = -std::f32::consts::FRAC_PI_2
                            + std::f32::consts::TAU * progress * i as f32 / 40.;
                        pos + Vec2::angled(a) * 14.
                    })
                    .collect();
                ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::new("dwell")))
                    .add(egui::Shape::line(points, Stroke::new(2.5_f32, GREEN)));
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
    }
}
/// Tiles of a grid page as they were when images on it were deleted; kept on
/// screen (deleted ones with a red overlay) until the page changes.
struct GridGhosts {
    page: Vec<PathBuf>,
    deleted: HashSet<PathBuf>,
    /// Thumbnails of the deleted images, kept so the overlay covers the image.
    textures: HashMap<PathBuf, (egui::TextureHandle, [u32; 2])>,
    start: usize,
    count: usize,
    /// The scrolling grid, a row at a time: rows that left above or below
    /// the page, drawn while they slide out (a few rows each).
    above: Vec<PathBuf>,
    below: Vec<PathBuf>,
    /// The page size setting it was made with: while it is the same, the
    /// marked page keeps its size although the list's rounding changes.
    setting: usize,
}
/// Rows kept above and below a marked page for its slide.
const GHOST_ROWS_KEPT: usize = 4;
/// List length, first and last path, enabled, cache size.
type PregenKey = (
    usize,
    Option<PathBuf>,
    Option<PathBuf>,
    crate::model::LoadingMode,
    u64,
    u32,
);
#[derive(Clone, Copy)]
enum TagAction {
    Create,
    Favorites,
    Additional,
    Lock,
    Remove,
    Save,
}
struct TagControls {
    favorites: bool,
    additional: bool,
    locked: bool,
    enabled: bool,
}
struct TagView {
    width: f32,
    max_height: f32,
    controls: Option<TagControls>,
    enabled: bool,
}
/// Windowed mode: leaving the window through this bottom strip opens the bar.
const BAR_EXIT_PX: f32 = 48.;
#[derive(Default)]
struct UsnView {
    state: Option<crate::usn::State>,
    version: Option<String>,
    /// A check or change is running.
    busy: bool,
    checked: Option<Instant>,
    message: Option<String>,
    /// `usn_autostart`: the check at start was asked for / is answered.
    auto_asked: bool,
    auto_done: bool,
}
#[derive(Default)]
struct WatchState {
    /// Take-over started (once, after the library is loaded).
    requested: bool,
    /// The owner lock; None while waiting or when another window keeps it.
    lock: Option<std::fs::File>,
    /// Another open NoirView, or a background process still finishing,
    /// keeps the watcher (the take-over keeps trying).
    refused: bool,
    /// Set when NoirView closes: the take-over stops trying.
    give_up: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<crate::watch::Handle>,
    cache: Option<std::sync::Arc<crate::thumbnail_cache::ThumbnailCache>>,
    /// The configuration last written for the background process.
    config: Vec<u8>,
    /// Sign-in registration last applied.
    autostart: Option<bool>,
    /// The background process's last status, read at the hand-over.
    background: Option<crate::watch::Status>,
    error: Option<String>,
    /// The journal source would be used (service installed and allowed).
    journal: bool,
    journal_checked: Option<Instant>,
}
/// Opacity of the hover-preview circle at `gap` px outside it (negative =
/// inside): full inside; within `reveal` px outside it fainter, fading in
/// as the pointer approaches when `fade` is on; hidden farther away.
fn ring_alpha(gap: f32, reveal: f32, fade: bool, opacity: f32) -> Option<u8> {
    let full = opacity.clamp(0.004, 1.) * 255.;
    if gap <= 0. {
        return Some(full as u8);
    }
    if gap > reveal.max(0.) {
        return None;
    }
    let t = if fade { 1. - gap / reveal } else { 1. };
    let eased = t * t * (3. - 2. * t);
    let alpha = full * 0.6 * eased;
    (alpha >= 1.).then_some(alpha as u8)
}
/// How many recently viewed images the right-click menu offers.
const RECENT: usize = 5;
/// Subfolder created inside a user-chosen cache location.
const CACHE_FOLDER: &str = "NoirView-thumbnails";
/// The chosen location when it can be created, otherwise the default inside
/// the data folder (a missing drive must not disable the cache).
fn thumbnail_cache_root(chosen: &Path, data: Option<&Path>) -> Option<PathBuf> {
    if !chosen.as_os_str().is_empty() {
        let root = chosen.join(CACHE_FOLDER);
        if std::fs::create_dir_all(&root).is_ok() {
            return Some(root);
        }
    }
    data.map(|p| p.join("thumbnails"))
}
fn settle_panel(ctx: &egui::Context, name: &str, size: Vec2) {
    let id = Id::new(("panel_size", name));
    let changed = ctx.data_mut(|data| {
        let old = data.get_temp::<Vec2>(id);
        data.insert_temp(id, size);
        old.is_none_or(|old| (old - size).length_sq() > 0.25)
    });
    if changed {
        ctx.request_repaint();
    }
}
/// One control of the grid's controls (text buttons or icon bar).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum GridItem {
    PrevPage,
    NextPage,
    Normal,
    HoverPreview,
    Sort,
    Pages,
    Trash,
    /// Restore deleted.
    Undo,
    /// Go to page 1; holding asks for a page.
    GoTo,
    Tags,
    SelectView,
    SelectFolder,
    Clear,
    Restore,
    CloseGrid,
    Fullscreen,
    /// − n + and the page-size bookmark.
    Size,
    Presets,
    Move,
    Filter,
    Folder,
    FloatingTrash,
    Lock,
    /// The profiles, as text above the button.
    Profile,
    /// The Move grid: select the page (hold: all), the destination (hold:
    /// favorites), keep names, move, cancel.
    SelectBoth,
    Destination,
    KeepNames,
    MoveMarked,
    CancelMarked,
    /// Page number, timings, caching, hint.
    Status,
}
/// An order with its "no history" variant (both directions show new ones).
fn order_choice_label(order: crate::model::Order, no_history: bool) -> String {
    match (order, no_history) {
        (crate::model::Order::Sequential, _) | (_, false) => order.label().to_owned(),
        (_, true) => format!("{} (no hist.)", order.label()),
    }
}
/// The order choices: In order, Random, Shuffle and both without history.
const ORDER_CHOICES: [(crate::model::Order, bool); 5] = [
    (crate::model::Order::Sequential, false),
    (crate::model::Order::Random, false),
    (crate::model::Order::Shuffle, false),
    (crate::model::Order::Random, true),
    (crate::model::Order::Shuffle, true),
];
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GridMenu {
    Sort,
    Pages,
}
fn sort_label(key: crate::sorting::SortKey, descending: bool) -> String {
    format!("{} {}", key.label(), if descending { "⏷" } else { "⏶" })
}
fn page_order_label(order: crate::model::Order) -> &'static str {
    match order {
        crate::model::Order::Sequential => "In order",
        crate::model::Order::Random => "Random",
        crate::model::Order::Shuffle => "Shuffle",
    }
}
/// The number of marked images on an icon's corner.
/// NOIRVIEW, "/" and the title on one baseline: each glyph's baseline is
/// known, so the smaller title is placed by it, then raised by `raise`
/// points. A long title is cut with "…" (the whole of it on hover).
/// `prefix` and then a shown path whose last folders stand out (see
/// `PathTail`); a file's own name stays plain.
fn path_job(
    prefix: &str,
    path: &Path,
    file: bool,
    tail: &PathTail,
    font: egui::FontId,
    base: Color32,
) -> egui::text::LayoutJob {
    let text = shown_path(path);
    let end = if file {
        text.rfind(['\\', '/']).map_or(0, |i| i + 1)
    } else {
        text.len()
    };
    text_path_job(prefix, &text, end, tail, font, base)
}
fn text_path_job(
    prefix: &str,
    text: &str,
    folder_end: usize,
    tail: &PathTail,
    font: egui::FontId,
    base: Color32,
) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let mut job = LayoutJob::default();
    let plain = TextFormat::simple(font.clone(), base);
    if !prefix.is_empty() {
        job.append(prefix, 0., plain.clone());
    }
    let [r, g, b, a] = tail.color;
    let coloured = TextFormat::simple(font, Color32::from_rgba_unmultiplied(r, g, b, a));
    for (part, lit) in path_segments(text, folder_end, tail) {
        job.append(
            &part,
            0.,
            if lit { coloured.clone() } else { plain.clone() },
        );
    }
    job
}
/// A small muted path with `suffix` after it (lists of files).
fn small_path_label(
    ui: &egui::Ui,
    path: &Path,
    file: bool,
    tail: &PathTail,
    suffix: &str,
) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Small.resolve(ui.style());
    let mut job = path_job("", path, file, tail, font.clone(), MUTED);
    if !suffix.is_empty() {
        job.append(suffix, 0., egui::text::TextFormat::simple(font, MUTED));
    }
    job
}
/// A path label in the body font and text colour (or `color`).
fn path_label(
    ui: &egui::Ui,
    prefix: &str,
    path: &Path,
    file: bool,
    tail: &PathTail,
    color: Option<Color32>,
) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Body.resolve(ui.style());
    path_job(
        prefix,
        path,
        file,
        tail,
        font,
        color.unwrap_or_else(|| ui.visuals().text_color()),
    )
}
fn title_line(
    ui: &mut egui::Ui,
    title: Option<(String, usize)>,
    tail_style: &PathTail,
    width: f32,
    raise: f32,
) {
    use egui::text::{LayoutJob, TextFormat};
    let format =
        |size: f32, color: Color32| TextFormat::simple(egui::FontId::proportional(size), color);
    let mut head = LayoutJob::default();
    head.append("N O I R V I E W", 0., format(13., GREEN));
    if title.is_some() {
        head.append("/", 8., format(13., MUTED));
    }
    let head = ui.fonts(|f| f.layout_job(head));
    let baseline = |g: &egui::Galley| {
        g.rows
            .first()
            .and_then(|r| r.glyphs.first())
            .map_or(g.size().y, |glyph| glyph.pos.y)
    };
    let tail = title.as_ref().map(|(t, folder_end)| {
        let mut job = text_path_job(
            "",
            t,
            *folder_end,
            tail_style,
            egui::FontId::proportional(12.),
            MUTED,
        );
        job.wrap.max_width = (width - head.size().x - 8.).max(40.);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        ui.fonts(|f| f.layout_job(job))
    });
    // The title's top relative to the head's top. Only NOIRVIEW and "/"
    // take room in the row, so raising the title never moves them.
    let tail_top = tail
        .as_ref()
        .map_or(0., |t| baseline(&head) - baseline(t) - raise);
    let tail_width = tail.as_ref().map_or(0., |t| 8. + t.size().x);
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(head.size().x + tail_width, head.size().y),
        Sense::hover(),
    );
    let origin = rect.min;
    if let (Some(t), Some((title, _))) = (&tail, &title) {
        if t.elided {
            response.on_hover_text(title.clone());
        }
    }
    let painter = ui.painter();
    painter.galley(origin, head.clone(), Color32::WHITE);
    if let Some(t) = tail {
        painter.galley(
            origin + Vec2::new(head.size().x + 8., tail_top),
            t,
            Color32::WHITE,
        );
    }
}

/// "120 KiB", "38 MiB", "12.4 GiB".
fn byte_size(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    if bytes < MIB {
        format!("{} KiB", bytes.div_ceil(1024))
    } else if bytes < 10 << 30 {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
    }
}
/// " · room for about 41 000": how many images a cache budget holds at the
/// average entry size seen so far (`used`, else `overall`, else `typical`).
fn room_for(budget_mb: usize, used: (u64, u64), overall: (u64, u64), typical: u64) -> String {
    let average = [used, overall]
        .into_iter()
        .find(|&(bytes, entries)| entries >= 20 && bytes > 0)
        .map(|(bytes, entries)| bytes / entries)
        .unwrap_or(typical)
        .max(1);
    if budget_mb == 0 {
        return String::new();
    }
    let fits = (budget_mb as u64 * (1 << 20)) / average;
    format!(" · room for about {}", round_count(fits))
}
/// What is open (a folder, else the watched folders, else a list), as the
/// thumbnails made again in it only are named.
fn open_name(folder: Option<&Path>, library: bool) -> String {
    match folder {
        Some(folder) => folder.file_name().map_or_else(
            || folder.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
        None if library => "the watched folders open".to_owned(),
        None => "the open list".to_owned(),
    }
}
/// 41 237 → "41 000", 1 234 567 → "1.2 million".
fn round_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1} million", n as f64 / 1e6)
    } else if n >= 10_000 {
        format!("{} 000", n / 1000)
    } else if n >= 1000 {
        format!("{} {:03}", n / 1000, n % 1000 / 100 * 100)
    } else {
        n.to_string()
    }
}
/// Typical entry sizes before any are stored (thumbnails at 512 px).
const TYPICAL_THUMBNAIL: u64 = 40 << 10;
/// A typical thumbnail stored at `side` px (bytes go with the pixels).
fn typical_thumbnail(side: u32) -> u64 {
    TYPICAL_THUMBNAIL * u64::from(side) * u64::from(side) / (512 * 512)
}
const TYPICAL_FIRST_VIEW: u64 = 768 << 10;
/// "45 s", "12 min 4 s", "1 h 5 min".
fn spoken_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 3600 {
        format!("{} h {} min", secs / 3600, secs % 3600 / 60)
    } else if secs >= 60 {
        format!("{} min {} s", secs / 60, secs % 60)
    } else {
        format!("{secs} s")
    }
}
/// The GUID under which Windows keeps a file dialog's position, size and
/// last folder: one per kind of dialog, the same in every NoirView version.
fn dialog_guid(kind: &str) -> u128 {
    const KINDS: [&str; 13] = [
        "open",
        "file",
        "destination",
        "tracks",
        "model",
        "runtime",
        "backup",
        "cache_dir",
        "favorite",
        "watch",
        "restore",
        "other",
        // New kinds after "other": the earlier ones keep their GUIDs.
        "first_view_folder",
    ];
    let index = KINDS.iter().position(|k| *k == kind).unwrap_or(11); // "other"
    0x6e6f_6972_7669_4577_9d4c_3a51_7e20_0000 + index as u128
}

/// Settings' search: every word of `query` (lower case) is in `text`, in
/// any order; `loose` also takes a word with one letter wrong, missing or
/// extra (two for long words) and the start of a word.
fn search_matches(text: &str, query: &str, loose: bool) -> bool {
    let text = text.to_lowercase();
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    query.split_whitespace().all(|q| {
        text.contains(q)
            || (loose
                && q.chars().count() >= 3
                && words.iter().any(|w| {
                    let allowed = if q.chars().count() >= 8 { 2 } else { 1 };
                    w.starts_with(q) || edit_distance(w, q) <= allowed
                }))
    })
}
/// Letters to change, add or remove to turn one word into the other.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut previous = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let here = row[j];
            row[j] = if a[i - 1] == b[j - 1] {
                previous
            } else {
                1 + previous.min(row[j]).min(row[j - 1])
            };
            previous = here;
        }
    }
    row[b.len()]
}
/// Browsing fast: the image changed at least `rate` times in the last
/// second and the last change is under `pause` ago.
fn browsing_fast(
    steps: &std::collections::VecDeque<Instant>,
    now: Instant,
    rate: u32,
    pause: Duration,
) -> bool {
    let lately = steps
        .iter()
        .filter(|t| now.saturating_duration_since(**t) < Duration::from_secs(1))
        .count();
    lately >= rate.max(1) as usize
        && steps
            .back()
            .is_some_and(|t| now.saturating_duration_since(*t) < pause)
}
/// A corner choice and the offset from it (Settings).
fn corner_controls(
    ui: &mut egui::Ui,
    h: &mut Hover,
    label: &str,
    corner: &mut String,
    offset: &mut [f32; 2],
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        for (value, name) in [
            ("top_left", "Top left"),
            ("top_right", "Top right"),
            ("bottom_left", "Bottom left"),
            ("bottom_right", "Bottom right"),
        ] {
            if h.button(ui, name, corner == value, true, false) {
                *corner = value.to_owned();
            }
        }
    });
    h.slider(
        ui,
        &mut offset[0],
        0.0..=400.0,
        &format!("{label}: in from the side (px)"),
    );
    h.slider(
        ui,
        &mut offset[1],
        0.0..=400.0,
        &format!("{label}: in from the top / bottom (px)"),
    );
}
/// Where something of `size` goes in `inner`: at a corner ("top_left",
/// "top_right", "bottom_left", "bottom_right"), moved in by `offset`
/// (right / down from a left / top corner, left / up from the others),
/// kept inside.
fn corner_place(inner: Rect, size: Vec2, corner: &str, offset: [f32; 2]) -> Pos2 {
    let (right, bottom) = match corner {
        "top_right" => (true, false),
        "bottom_left" => (false, true),
        "bottom_right" => (true, true),
        _ => (false, false),
    };
    let x = if right {
        inner.right() - size.x - offset[0]
    } else {
        inner.left() + offset[0]
    };
    let y = if bottom {
        inner.bottom() - size.y - offset[1]
    } else {
        inner.top() + offset[1]
    };
    Pos2::new(
        x.clamp(inner.left(), (inner.right() - size.x).max(inner.left())),
        y.clamp(inner.top(), (inner.bottom() - size.y).max(inner.top())),
    )
}
/// The size of the "✔ MOVE" mark.
fn move_mark_size(painter: &egui::Painter) -> Vec2 {
    painter
        .layout_no_wrap(
            "✔ MOVE".to_owned(),
            egui::FontId::proportional(13.),
            Color32::WHITE,
        )
        .size()
        + Vec2::new(16., 8.)
}
/// Marked for the Recycle Bin: a red label whose top-left corner is `at`
/// (as the mark of an image marked to move).
fn paint_delete_mark(painter: &egui::Painter, at: Pos2) {
    let galley = painter.layout_no_wrap(
        "✖ TRASH".to_owned(),
        egui::FontId::proportional(13.),
        Color32::WHITE,
    );
    let size = galley.size() + Vec2::new(16., 8.);
    let rect = Rect::from_min_size(at, size);
    painter.rect_filled(rect, 6., RED.gamma_multiply(0.9));
    painter.rect_stroke(
        rect,
        6.,
        Stroke::new(1.0_f32, Color32::from_white_alpha(180)),
        egui::StrokeKind::Inside,
    );
    painter.galley(rect.min + Vec2::new(8., 4.), galley, Color32::WHITE);
}
/// The mark of an image marked to move: a blue tag with a check mark.
fn paint_move_mark(painter: &egui::Painter, at: Pos2) {
    let galley = painter.layout_no_wrap(
        "✔ MOVE".to_owned(),
        egui::FontId::proportional(13.),
        Color32::WHITE,
    );
    let rect = Rect::from_min_size(at, galley.size() + Vec2::new(16., 8.));
    painter.rect_filled(rect, 6., MOVE_BLUE.gamma_multiply(0.9));
    painter.rect_stroke(
        rect,
        6.,
        Stroke::new(1.0_f32, Color32::from_white_alpha(180)),
        egui::StrokeKind::Inside,
    );
    painter.galley(rect.min + Vec2::new(8., 4.), galley, Color32::WHITE);
}
/// A small right arrow, drawn (not every font has →).
fn arrow_mark(ui: &mut egui::Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(14., 10.), Sense::hover());
    // Quiet: the names matter, not the arrow.
    let stroke = Stroke::new(1.0_f32, ui.visuals().weak_text_color().gamma_multiply(0.8));
    let (l, r, y) = (rect.left() + 2., rect.right() - 2., rect.center().y);
    let p = ui.painter();
    p.line_segment([Pos2::new(l, y), Pos2::new(r, y)], stroke);
    p.line_segment([Pos2::new(r - 3., y - 3.), Pos2::new(r, y)], stroke);
    p.line_segment([Pos2::new(r - 3., y + 3.), Pos2::new(r, y)], stroke);
    response
}
/// Clickable text without a button's frame: no box on hover or when chosen,
/// only the text's colour changes (chosen: green, hovered: bright).
fn plain_text_link(ui: &mut egui::Ui, text: String, chosen: bool, enabled: bool) -> egui::Response {
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(galley.size(), sense);
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    let visuals = ui.visuals();
    let color = if !enabled {
        visuals.weak_text_color()
    } else if response.hovered() {
        visuals.strong_text_color()
    } else if chosen {
        GREEN
    } else {
        visuals.text_color()
    };
    if ui.is_rect_visible(rect) {
        ui.painter().galley(rect.min, galley, color);
    }
    response
}

fn count_badge(ui: &egui::Ui, rect: Rect, n: usize, color: Color32) {
    let center = rect.right_top() + Vec2::new(-7., 7.);
    let text = if n > 999 {
        "999+".to_owned()
    } else {
        n.to_string()
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text, egui::FontId::proportional(10.), Color32::WHITE);
    let size = Vec2::new(galley.size().x.max(9.) + 6., 14.);
    ui.painter()
        .rect_filled(Rect::from_center_size(center, size), 7., color);
    ui.painter()
        .galley(center - galley.size() / 2., galley, Color32::WHITE);
}
use crate::bar_layout::Place;
/// The floating toolbar's buttons: key, name in Settings, icon, default place.
const TOOL_BUTTONS: &[(&str, &str, Icon, Place)] = &[
    ("prev", "Previous image", Icon::Previous, Place::Bar),
    ("next", "Next image", Icon::Next, Place::Bar),
    ("tags", "Tags", Icon::Tag, Place::Bar),
    (
        "floating_trash",
        "Floating trash button",
        Icon::Trash,
        Place::Bar,
    ),
    ("undo", "Restore deleted", Icon::Undo, Place::Bar),
    ("favorites", "Favorites", Icon::Heart, Place::Bar),
    ("filter", "Filter", Icon::Filter, Place::Bar),
    ("order", "Browsing order", Icon::Order, Place::Bar),
    ("slideshow", "Slideshow", Icon::Slideshow, Place::Bar),
    ("grid", "Thumbnail grid", Icon::Grid, Place::Bar),
    ("music", "Music", Icon::Music, Place::Bar),
    ("fullscreen", "Fullscreen", Icon::Fullscreen, Place::Bar),
    (
        "image_only",
        "Fullscreen shows only the image",
        Icon::ImageOnly,
        Place::Group,
    ),
    (
        "round",
        "Notice when all images are shown",
        Icon::Round,
        Place::Group,
    ),
    (
        "goto",
        "Go to image 1 (hold: a number)",
        Icon::GoTo,
        Place::Group,
    ),
    ("move", "Move all folder images", Icon::Move, Place::Bar),
    (
        "move_one",
        "Floating Move button (hold: mark images to move)",
        Icon::FloatingMove,
        Place::Bar,
    ),
    ("profile", "Profiles", Icon::Profile, Place::Group),
    ("folder", "Open folder", Icon::Folder, Place::Bar),
    ("settings", "Settings", Icon::Settings, Place::Bar),
    ("lock", "Lock", Icon::Lock, Place::Bar),
];
/// The buttons of the big image opened from the grid.
const BIG_BUTTONS: &[(&str, &str, Icon, Place)] = &[
    ("trash", "Move to Recycle Bin", Icon::Trash, Place::Bar),
    ("tags", "Tags", Icon::Tag, Place::Bar),
    ("fullscreen", "Fullscreen", Icon::Fullscreen, Place::Bar),
    ("prompt", "Prompt and seed", Icon::Prompt, Place::Bar),
    ("profile", "Profiles", Icon::Profile, Place::Group),
    (
        "image_only",
        "Fullscreen shows only the image",
        Icon::ImageOnly,
        Place::Group,
    ),
    ("lock", "Lock", Icon::Lock, Place::Bar),
];
/// The grid's controls (icon bar and text buttons). Some show only in some
/// cases (page arrows, page-size buttons, lock, open folder).
const GRID_LAYOUT: &[(&str, &str, Icon, Place, GridItem)] = &[
    (
        "prev_page",
        "Previous page",
        Icon::Previous,
        Place::Bar,
        GridItem::PrevPage,
    ),
    (
        "next_page",
        "Next page",
        Icon::Next,
        Place::Bar,
        GridItem::NextPage,
    ),
    (
        "normal",
        "Normal mode",
        Icon::Eye,
        Place::Bar,
        GridItem::Normal,
    ),
    (
        "hover_preview",
        "Hover preview",
        Icon::Preview,
        Place::Bar,
        GridItem::HoverPreview,
    ),
    ("sort", "Sort", Icon::Sort, Place::Bar, GridItem::Sort),
    (
        "pages",
        "Page order",
        Icon::Pages,
        Place::Bar,
        GridItem::Pages,
    ),
    ("trash", "Trash", Icon::Trash, Place::Bar, GridItem::Trash),
    (
        "undo",
        "Restore deleted",
        Icon::Undo,
        Place::Bar,
        GridItem::Undo,
    ),
    ("tags", "Tags", Icon::Tag, Place::Bar, GridItem::Tags),
    (
        "select_view",
        "Select all (view)",
        Icon::SelectPage,
        Place::Bar,
        GridItem::SelectView,
    ),
    (
        "select_folder",
        "Select all (folder)",
        Icon::SelectAll,
        Place::Bar,
        GridItem::SelectFolder,
    ),
    (
        "clear",
        "Clear selection",
        Icon::ClearSelection,
        Place::Bar,
        GridItem::Clear,
    ),
    (
        "restore",
        "Restore selection",
        Icon::Restore,
        Place::Bar,
        GridItem::Restore,
    ),
    (
        "close_grid",
        "Close grid",
        Icon::CloseGrid,
        Place::Bar,
        GridItem::CloseGrid,
    ),
    (
        "fullscreen",
        "Fullscreen",
        Icon::Fullscreen,
        Place::Bar,
        GridItem::Fullscreen,
    ),
    (
        "size",
        "Images per page (− +, add a size)",
        Icon::Plus,
        Place::Bar,
        GridItem::Size,
    ),
    (
        "presets",
        "Page-size buttons",
        Icon::AddPageSize,
        Place::Bar,
        GridItem::Presets,
    ),
    ("move", "Move", Icon::Move, Place::Bar, GridItem::Move),
    (
        "filter",
        "Filter",
        Icon::Filter,
        Place::Bar,
        GridItem::Filter,
    ),
    (
        "folder",
        "Open folder",
        Icon::Folder,
        Place::Bar,
        GridItem::Folder,
    ),
    (
        "floating_trash",
        "Floating trash button",
        Icon::FloatingTrash,
        Place::Bar,
        GridItem::FloatingTrash,
    ),
    ("lock", "Lock", Icon::Lock, Place::Bar, GridItem::Lock),
    (
        "goto",
        "Go to page 1 (hold: a number)",
        Icon::GoTo,
        Place::Group,
        GridItem::GoTo,
    ),
    (
        "profile",
        "Profiles",
        Icon::Profile,
        Place::Group,
        GridItem::Profile,
    ),
];
fn tool_defaults() -> Vec<(&'static str, Place)> {
    TOOL_BUTTONS.iter().map(|b| (b.0, b.3)).collect()
}
fn big_defaults() -> Vec<(&'static str, Place)> {
    BIG_BUTTONS.iter().map(|b| (b.0, b.3)).collect()
}
fn grid_defaults() -> Vec<(&'static str, Place)> {
    GRID_LAYOUT.iter().map(|b| (b.0, b.3)).collect()
}
/// The marked images' Move grid: its own controls besides the grid's.
const MOVE_GRID_EXTRA: &[(&str, &str, Icon, Place, GridItem)] = &[
    (
        "select",
        "Select the page (hold: all)",
        Icon::SelectPage,
        Place::Bar,
        GridItem::SelectBoth,
    ),
    (
        "destination",
        "Destination (hold: favorite folders)",
        Icon::Folder,
        Place::Bar,
        GridItem::Destination,
    ),
    (
        "keep_names",
        "Keep the original file names",
        Icon::KeepNames,
        Place::Bar,
        GridItem::KeepNames,
    ),
    (
        "move_marked",
        "Move",
        Icon::Move,
        Place::Bar,
        GridItem::MoveMarked,
    ),
    (
        "cancel_marked",
        "Cancel (back to the image)",
        Icon::CloseGrid,
        Place::Bar,
        GridItem::CancelMarked,
    ),
];
/// The Move grid's controls in their default order: the grid's that apply
/// and its own.
const MOVE_GRID_KEYS: &[&str] = &[
    "prev_page",
    "next_page",
    "normal",
    "hover_preview",
    "tags",
    "select",
    "clear",
    "restore",
    "trash",
    "fullscreen",
    "size",
    "presets",
    "destination",
    "keep_names",
    "move_marked",
    "cancel_marked",
];
fn move_grid_defaults() -> Vec<(&'static str, Place)> {
    MOVE_GRID_KEYS.iter().map(|k| (*k, Place::Bar)).collect()
}
/// A Move grid control by its key: its own, or the grid's.
fn move_grid_entry(
    key: &str,
) -> Option<&'static (&'static str, &'static str, Icon, Place, GridItem)> {
    MOVE_GRID_EXTRA
        .iter()
        .chain(GRID_LAYOUT.iter())
        .find(|b| b.0 == key)
}
/// The keys on the bar and in the group bar, in order (hidden ones left out).
fn split_places(items: &[(&'static str, Place)]) -> (Vec<&'static str>, Vec<&'static str>) {
    let pick = |place| {
        items
            .iter()
            .filter(|(_, p)| *p == place)
            .map(|(k, _)| *k)
            .collect()
    };
    (pick(Place::Bar), pick(Place::Group))
}
/// Settings → Display → Bar buttons: each bar's buttons in order, with
/// ⏶ ⏷ to move one and Bar / Group / Hidden for where it is.
fn bar_buttons_editor(
    ui: &mut egui::Ui,
    h: &mut Hover,
    s: &mut crate::model::Settings,
    tab: &mut &'static str,
) {
    if !h.section(ui, "Buttons on the bars") {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for (bar, label) in [
            ("toolbar", "Toolbar"),
            ("grid", "Grid controls"),
            ("big", "Big image from the grid"),
            ("move_grid", "Move grid (marked images)"),
        ] {
            if h.button(ui, label, *tab == bar, true, false) {
                *tab = bar;
            }
        }
    });
    let buttons: Vec<(&'static str, &'static str, Icon)> = match *tab {
        "grid" => GRID_LAYOUT.iter().map(|b| (b.0, b.1, b.2)).collect(),
        "big" => BIG_BUTTONS.iter().map(|b| (b.0, b.1, b.2)).collect(),
        "move_grid" => MOVE_GRID_KEYS
            .iter()
            .filter_map(|k| move_grid_entry(k))
            .map(|b| (b.0, b.1, b.2))
            .collect(),
        _ => TOOL_BUTTONS.iter().map(|b| (b.0, b.1, b.2)).collect(),
    };
    let defaults = match *tab {
        "grid" => grid_defaults(),
        "big" => big_defaults(),
        "move_grid" => move_grid_defaults(),
        _ => tool_defaults(),
    };
    let arranged =
        crate::bar_layout::arrange(&defaults, s.bar_buttons.get(*tab).map(Vec::as_slice));
    let mut change = None;
    egui::Grid::new(("bar_buttons", *tab))
        .num_columns(4)
        .spacing(Vec2::new(8., 4.))
        .show(ui, |ui| {
            for (i, (key, place)) in arranged.iter().enumerate() {
                ui.horizontal(|ui| {
                    if h.button(ui, "⏶", false, i > 0, false) {
                        change = Some((*key, None, true));
                    }
                    if h.button(ui, "⏷", false, i + 1 < arranged.len(), false) {
                        change = Some((*key, None, false));
                    }
                });
                let (icon, name) = buttons
                    .iter()
                    .find(|b| b.0 == *key)
                    .map(|b| (b.2, b.1))
                    .unwrap_or((Icon::More, *key));
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                crate::icons::paint(
                    ui.painter(),
                    rect.center(),
                    icon,
                    if *place == Place::Hidden {
                        MUTED
                    } else {
                        Color32::from_rgb(ICON_COLOR[0], ICON_COLOR[1], ICON_COLOR[2])
                    },
                );
                ui.label(name);
                ui.horizontal(|ui| {
                    for p in Place::ALL {
                        if h.button(ui, p.label(), *place == p, true, false) && *place != p {
                            change = Some((*key, Some(p), false));
                        }
                    }
                });
                ui.end_row();
            }
        });
    if let Some((key, place, up)) = change {
        let saved = s.bar_buttons.get(*tab).map(Vec::as_slice);
        let slots = match place {
            Some(p) => crate::bar_layout::placed(&defaults, saved, key, p),
            None => crate::bar_layout::moved(&defaults, saved, key, up),
        };
        s.bar_buttons.insert((*tab).to_owned(), slots);
    }
    if h.button(
        ui,
        "Reset this bar's buttons",
        false,
        s.bar_buttons.contains_key(*tab),
        false,
    ) {
        s.bar_buttons.remove(*tab);
    }
    ui.label(RichText::new("Group: behind the » button at the end of the bar, which opens a second bar above it. Grid controls that do not fit go there too. Some grid controls show only in some cases (page arrows, page-size buttons, lock, open folder and floating trash when the toolbar is hidden).").color(MUTED));
}
/// Keys, names and icons of the grid icon bar's buttons (colour settings).
const GRID_BUTTONS: &[(&str, &str, Icon)] = &[
    ("prev_page", "Previous page", Icon::Previous),
    ("next_page", "Next page", Icon::Next),
    ("normal", "Normal mode", Icon::Eye),
    ("hover_preview", "Hover preview", Icon::Preview),
    ("sort", "Sort", Icon::Sort),
    ("pages", "Page order", Icon::Pages),
    ("trash", "Trash", Icon::Trash),
    ("undo", "Restore deleted", Icon::Undo),
    ("tags", "Tags", Icon::Tag),
    ("select_view", "Select all (view)", Icon::SelectPage),
    ("select_folder", "Select all (folder)", Icon::SelectAll),
    ("clear", "Clear selection", Icon::ClearSelection),
    ("restore", "Restore selection", Icon::Restore),
    ("close_grid", "Close grid", Icon::CloseGrid),
    ("fullscreen", "Fullscreen", Icon::Fullscreen),
    ("fewer", "Fewer images per page", Icon::Minus),
    ("more", "More images per page", Icon::Plus),
    ("add_size", "Add a page-size button", Icon::AddPageSize),
    ("filter", "Filter", Icon::Filter),
    ("folder", "Open folder", Icon::Folder),
    (
        "floating_trash",
        "Floating trash button",
        Icon::FloatingTrash,
    ),
    ("move", "Move all folder images", Icon::Move),
    ("lock", "Lock", Icon::Lock),
];
/// egui's dark button box (the text buttons' default box colour).
const TEXT_BUTTON_FILL: [u8; 4] = [60, 60, 60, 255];
/// The icon colour of toolbar buttons when no colour is set.
const ICON_COLOR: [u8; 4] = [194, 206, 216, 255];
/// A vertical divider of a fixed height (a separator would take all the
/// height it is given, e.g. in a wrapping overflow bar).
fn vline(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(9., 22.), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
}
/// Height of a row of the grid's controls: the icons' 38 px (the text
/// controls have the page arrows and the bookmark as icons too).
const CONTROLS_ROW: f32 = 38.;
/// Height of a text button.
fn button_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Button) + 2. * ui.spacing().button_padding.y
}
/// A small floating box centred above `anchor` (the top centre of the
/// control that opened it), kept on screen. Returns its rect.
fn above(ctx: &egui::Context, id: Id, anchor: Pos2, contents: impl FnOnce(&mut egui::Ui)) -> Rect {
    let response = egui::Area::new(id)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .fixed_pos(anchor - Vec2::new(0., 6.))
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .corner_radius(12.)
                .inner_margin(10.)
                .show(ui, contents);
        })
        .response;
    ctx.move_to_top(response.layer_id);
    response.rect
}
/// A popup above `anchor`, or below `below` when last frame's popup would
/// not fit above it on the screen.
fn near(
    ctx: &egui::Context,
    id: Id,
    anchor: Pos2,
    below: Pos2,
    contents: impl FnOnce(&mut egui::Ui),
) -> Rect {
    let height = ctx.memory(|m| m.area_rect(id)).map_or(0., |r| r.height());
    let fits_above = anchor.y - 6. - height >= ctx.screen_rect().top();
    let (pivot, pos) = if fits_above {
        (egui::Align2::CENTER_BOTTOM, anchor - Vec2::new(0., 6.))
    } else {
        (egui::Align2::CENTER_TOP, below + Vec2::new(0., 6.))
    };
    let response = egui::Area::new(id)
        .pivot(pivot)
        .fixed_pos(pos)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .corner_radius(12.)
                .inner_margin(10.)
                .show(ui, contents);
        })
        .response;
    ctx.move_to_top(response.layer_id);
    response.rect
}
/// File names in the Recycle Bin dialog: up to four; with more, three and
/// "…" in the fourth line.
fn delete_dialog_lines(paths: &[PathBuf]) -> Vec<String> {
    const LINES: usize = 4;
    let name = |p: &PathBuf| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    if paths.len() <= LINES {
        return paths.iter().map(name).collect();
    }
    let mut lines: Vec<_> = paths.iter().take(LINES - 1).map(name).collect();
    lines.push("…".into());
    lines
}
/// Largest share of the window one activation strip may cover.
const EDGE_MAX_SHARE: f32 = 0.45;
/// Gap between the trash circle and its close button.
const CLOSE_GAP: f32 = 3.;
/// Room around the trash circle for the close button outside it.
fn close_margin(close_size: f32) -> f32 {
    close_size + CLOSE_GAP + 2.
}
/// Centre of the close button: fully outside the trash circle, at `angle`
/// degrees (0 = right, counter-clockwise).
fn close_center(center: Pos2, radius: f32, close_size: f32, angle: f32) -> Pos2 {
    let a = angle.to_radians();
    center + Vec2::new(a.cos(), -a.sin()) * (radius + close_size / 2. + CLOSE_GAP)
}
/// A small button round a floating button: `k` 0 the × (at `angle`, its
/// diameter `x`), 1 the next one clockwise, -1 the one before it (diameter
/// `size`); each just clear of the ×.
fn small_center(center: Pos2, radius: f32, x: f32, size: f32, angle: f32, k: f32) -> Pos2 {
    if k == 0. {
        return close_center(center, radius, x, angle);
    }
    let ring = radius + size / 2. + CLOSE_GAP;
    let apart = (x + size) / 2. + 4.;
    let step = 2. * (apart / (2. * ring)).clamp(0., 1.).asin();
    close_center(center, radius, size, angle - k * step.to_degrees())
}
/// The image's place (`23 / 41`) above a floating button: text `size`,
/// `gap` above its top, `alpha`; on a layer of its own (`id`).
fn paint_place_above(
    ctx: &egui::Context,
    id: &'static str,
    top: Pos2,
    text: String,
    size: f32,
    gap: f32,
    alpha: u8,
) {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::new(id)));
    let anchor = top - Vec2::new(0., gap);
    let galley = painter.layout_no_wrap(
        text,
        egui::FontId::proportional(size),
        Color32::from_white_alpha(alpha),
    );
    let rect = egui::Align2::CENTER_BOTTOM
        .anchor_size(anchor, galley.size())
        .expand2(Vec2::new(size * 0.35, size * 0.1));
    painter.rect_filled(
        rect,
        size * 0.3,
        Color32::from_black_alpha((alpha as f32 * 0.55) as u8),
    );
    painter.galley(rect.center() - galley.size() / 2., galley, Color32::WHITE);
}
/// A small round button beside a floating button (×, restore, lock),
/// dark, with `opacity` and a border unless `border` is none.
fn float_small_button(
    ui: &mut egui::Ui,
    at: Pos2,
    size: f32,
    id: Id,
    opacity: f32,
    border: Option<Color32>,
) -> egui::Response {
    let r = ui.interact(
        Rect::from_center_size(at, Vec2::splat(size)),
        id,
        Sense::click(),
    );
    let alpha = (255. * opacity.clamp(0., 1.)) as u8;
    ui.painter().circle_filled(
        at,
        size / 2.,
        Color32::from_rgba_unmultiplied(32, 37, 46, alpha),
    );
    if let Some(c) = border {
        ui.painter().circle_stroke(
            at,
            size / 2.,
            Stroke::new(1.0_f32, c.gamma_multiply(opacity)),
        );
    }
    r
}
/// The lock beside a floating button: a locked button stays where it is.
#[allow(clippy::too_many_arguments)]
fn float_lock_button(
    ui: &mut egui::Ui,
    at: Pos2,
    size: f32,
    id: Id,
    opacity: f32,
    border: Option<Color32>,
    locked: bool,
    icon: f32,
) -> bool {
    let r = float_small_button(ui, at, size, id, opacity, border).on_hover_text(if locked {
        "Unlock: the button can be dragged again"
    } else {
        "Lock the button where it is"
    });
    let fade = if locked { 1. } else { 0.55 };
    let color = Color32::from_white_alpha((255. * opacity * fade) as u8);
    // A padlock as large as set (a share of the button): a body and a
    // shackle, open when unlocked.
    let u = size * icon.clamp(0.2, 1.);
    let stroke = Stroke::new((u * 0.09).max(1.), color);
    let body = Rect::from_center_size(at + Vec2::new(0., u * 0.18), Vec2::new(u * 0.62, u * 0.46));
    let p = ui.painter();
    p.rect_stroke(body, u * 0.06, stroke, egui::StrokeKind::Middle);
    let (l, r2) = (body.left() + u * 0.13, body.right() - u * 0.13);
    let top = body.top() - u * 0.3;
    let right_end = if locked { body.top() } else { top + u * 0.1 };
    p.add(egui::Shape::line(
        vec![
            Pos2::new(l, body.top()),
            Pos2::new(l, top + u * 0.08),
            Pos2::new(l + u * 0.06, top),
            Pos2::new(r2 - u * 0.06, top),
            Pos2::new(r2, top + u * 0.08),
            Pos2::new(r2, right_end),
        ],
        stroke,
    ));
    r.clicked()
}
fn tag_label(name: &str) -> std::borrow::Cow<'_, str> {
    if name.contains(['\n', '\r', '\t']) {
        name.replace(['\n', '\r', '\t'], " ").into()
    } else {
        name.into()
    }
}
fn tag_picker_ui(
    ui: &mut egui::Ui,
    hover: &mut Hover,
    picker: &mut crate::tags::TagPicker,
    library: &Library,
    selected: &mut BTreeSet<String>,
    view: TagView,
) -> Vec<TagAction> {
    let TagView {
        width,
        max_height,
        controls,
        enabled,
    } = view;
    if picker.refresh(library) {
        ui.ctx().request_repaint();
    }
    if picker.len() == 0 && controls.is_none() {
        return vec![];
    }
    let font = egui::TextStyle::Button.resolve(ui.style());
    let padding = ui.spacing().button_padding;
    let row_height = (ui.text_style_height(&egui::TextStyle::Button) + padding.y * 2.)
        .ceil()
        .max(ui.spacing().interact_size.y);
    let style = crate::tags::RowStyle {
        font: font.clone(),
        padding,
        minimum: Vec2::new(0., row_height),
        gap: ui.spacing().item_spacing.x,
        gap_y: ui.spacing().item_spacing.y,
        height: max_height,
        scrollbar: ui.spacing().scroll.bar_width
            + ui.spacing().scroll.bar_inner_margin
            + ui.spacing().scroll.bar_outer_margin,
        pixels_per_point: ui.ctx().pixels_per_point(),
        controls: controls.is_some(),
    };
    if picker.arrange(width, style, |name| {
        ui.painter()
            .layout_no_wrap(tag_label(name).into_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    }) {
        ui.ctx().request_repaint();
    }
    let control_count = if controls.is_some() {
        crate::tags::CONTROLS.len()
    } else {
        0
    };
    let fixed = picker.rows.fixed;
    let row_count = picker.rows.ranges.len();
    let fixed_height = fixed as f32 * (row_height + ui.spacing().item_spacing.y);
    let used_width = picker.rows.used_width.max(1.);
    let mut actions = vec![];
    let mut draw_row = |ui: &mut egui::Ui, row: usize| {
        ui.horizontal(|ui| {
            for item in picker.rows.ranges[row].clone() {
                let item_width = picker.rows.widths[item].min(picker.rows.wrap_width);
                if item < control_count {
                    let c = controls.as_ref().unwrap();
                    let (active, allow, danger) = match item {
                        0 => (false, c.enabled, false),
                        1 => (false, c.enabled && c.favorites, false),
                        2 => (c.additional, true, false),
                        3 => (c.locked, true, false),
                        4 => (false, c.enabled && !selected.is_empty(), true),
                        _ => (false, c.enabled && !selected.is_empty(), false),
                    };
                    if item == 1 {
                        // Top centre of the Favorite button: its chooser opens above.
                        let top = ui.cursor().min + Vec2::new(item_width / 2., 0.);
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(Id::new("tag_favorite_top"), top));
                    }
                    if hover.button(ui, crate::tags::CONTROLS[item], active, allow, danger) {
                        actions.push(
                            [
                                TagAction::Create,
                                TagAction::Favorites,
                                TagAction::Additional,
                                TagAction::Lock,
                                TagAction::Remove,
                                TagAction::Save,
                            ][item],
                        );
                    }
                } else {
                    let choice = &picker.choices()[item - control_count];
                    ui.push_id(&choice.name, |ui| {
                        let mut button = egui::Button::new(tag_label(&choice.name).as_ref())
                            .truncate()
                            .selected(selected.contains(&choice.name));
                        if choice.additional {
                            button = button.stroke(Stroke::new(1.5_f32, TAG_YELLOW));
                        }
                        let response = ui
                            .add_enabled_ui(enabled, |ui| {
                                ui.add_sized([item_width, row_height], button)
                            })
                            .inner;
                        let clicked = hover.watch(response.clone(), false).clicked();
                        response.on_hover_text(format!(
                            "{}\n{}",
                            choice.name,
                            if choice.additional {
                                "Additional keyword"
                            } else {
                                "My tag"
                            }
                        ));
                        if clicked {
                            if !selected.insert(choice.name.clone()) {
                                selected.remove(&choice.name);
                            }
                            ui.ctx().request_repaint();
                        }
                    });
                }
            }
        });
    };
    if row_count > fixed {
        egui::ScrollArea::vertical()
            .id_salt("tag_rows")
            .auto_shrink([true, true])
            .stick_to_bottom(true)
            .max_height((max_height - fixed_height).max(row_height))
            .show_rows(ui, row_height, row_count - fixed, |ui, visible| {
                ui.set_max_width(used_width);
                for visual in visible {
                    draw_row(ui, row_count - 1 - visual);
                }
            });
    }
    for row in (0..fixed).rev() {
        draw_row(ui, row);
    }
    actions
}

/// Where the move history's Show or Open left from: the floating Back
/// button opens it again (the folder or watched folders, the image, the
/// view and its grid page, the Shuffle round and the filters).
#[derive(Clone)]
struct BackPoint {
    folder: Option<PathBuf>,
    library: Option<Vec<(PathBuf, bool)>>,
    image: Option<PathBuf>,
    grid: bool,
    /// The grid page on screen (its images).
    page: Vec<PathBuf>,
    seen: Vec<PathBuf>,
    order: crate::model::Order,
    filter: Filter,
    other_filter: Filter,
    /// Countdown: seconds left when it last started or paused.
    left: f32,
    since: Option<Instant>,
    paused: bool,
    /// The image the Show went to: a Show from there (nothing browsed in
    /// between) keeps this point, so Back leads to where the Shows began.
    landed: Option<PathBuf>,
}
impl BackPoint {
    fn remaining(&self) -> f32 {
        self.left - self.since.map_or(0., |t| t.elapsed().as_secs_f32())
    }
    /// The folder's name (or the watched folders') for the hover text.
    fn label(&self) -> String {
        match (&self.library, &self.folder) {
            (Some(roots), _) => format!("the watched folders ({})", roots.len()),
            (None, Some(f)) => shown_path(f),
            _ => String::new(),
        }
    }
}
/// The filter's choice of keywords and marks (not the per-folder
/// selections, which start over in another folder).
fn kept_filter(f: &Filter) -> Filter {
    Filter {
        tags: f.tags.clone(),
        mode: f.mode,
        favorite: f.favorite,
        elite: f.elite,
        ..Filter::default()
    }
}
pub struct Viewer {
    lib: Library,
    startup: Option<Startup>,
    retire: Retire,
    /// Folder or image to open, a full rebuild, and an image to show in a
    /// folder (it may be in a subfolder).
    pending_open: Option<(PathBuf, bool, Option<PathBuf>)>,
    /// The open request is the watched folders as one list (these roots,
    /// each with its subfolders or not).
    pending_library: Option<Vec<(PathBuf, bool)>>,
    /// The watched folders open as one list (none: a folder).
    library: Option<Vec<(PathBuf, bool)>>,
    view_build: Option<ViewBuild>,
    view_dirty: bool,
    view_reset: bool,
    view_pending: bool,
    view_fallback: Option<usize>,
    store: Option<Store>,
    persist_allowed: bool,
    writer: Option<StateWriter>,
    restoring: bool,
    dirty: bool,
    last_save: Instant,
    /// When the image on screen last changed (saves wait while browsing).
    image_changed: Instant,
    image_seen: Option<PathBuf>,
    /// When the image on screen changed lately (browsing speed).
    recent_steps: std::collections::VecDeque<Instant>,
    /// The last demand was in fast-browsing mode (previews only).
    fast_browsing: bool,
    /// This frame had input (smaller work slices, `view_build::slice`).
    frame_input: bool,
    /// An image chosen by itself when images came into an empty view:
    /// until the user does anything, the list's first image is shown as
    /// more arrive (they come in any order).
    auto_first: Option<PathBuf>,
    window_focused: bool,
    /// The open folder's images (each path once, shared with the view).
    files: crate::model::Files,
    visible: VisibleFiles,
    current: Option<PathBuf>,
    folder: Option<PathBuf>,
    nav: Navigator,
    images: Images,
    music: Music,
    tx: EventSender,
    rx: Receiver<Event>,
    folders: FolderLoader,
    index_progress: Option<Progress>,
    /// When the current keyword reading began: a pass shorter than
    /// `INDEX_SHOWN_AFTER` (the re-read of a file just written) is not shown.
    index_since: Instant,
    /// Keywords being saved (all queued saves): written so far and all.
    tag_saving: Option<(usize, usize)>,
    /// Images of the queued saves already written.
    tag_completed: usize,
    /// The sort being made keeps the view: the list was updated, not
    /// opened or sorted anew.
    sort_keeps_view: bool,
    /// Images with a save queued or being written (how many saves each).
    tag_pending: HashMap<PathBuf, usize>,
    /// The keyword writer: saves are written one after another, in order,
    /// while NoirView is used as usual.
    tag_jobs: Option<std::sync::mpsc::Sender<TagJob>>,
    /// Closing waits for the queued saves.
    close_when_saved: bool,
    /// The closing notice was put away (closing still waits).
    close_notice_hidden: bool,
    /// The keyword saving note shown without a save, to place it.
    save_note_preview: bool,
    float_lock: FloatLock,
    /// Single image view: the floating trash button marks images, deleted
    /// together (the grid's trash selection).
    delete_marking: bool,
    /// The Move history window, with the moves read when it opened.
    move_history: Option<Vec<crate::move_history::Record>>,
    /// A move under way: pause, stop and its progress.
    move_control: Option<Arc<operations::MoveControl>>,
    /// What the work under way (`busy`) is, for its note.
    busy_what: &'static str,
    /// The move history's Clear asks once more.
    history_clear_ask: bool,
    /// Images picked in the move history for Undo: (the move's time, where
    /// the image went).
    history_picks: HashSet<(i64, PathBuf)>,
    /// Bumped when the notes go back to their default places.
    note_layout: u32,
    /// The note being dragged (0: saving, 1: closing): placed by the drag,
    /// not by its kept place.
    note_dragged: Option<u8>,
    tag_control: Arc<TagControl>,
    /// Images ever queued, and how many of them were queued before the
    /// saves now under way.
    tag_enqueued: u64,
    tag_queue_start: u64,
    /// Images of the queue written before NoirView last closed (a queue
    /// going on after a restart counts on from them).
    tag_queue_base: usize,
    /// The data folder's queue files (none: not kept).
    tag_queue_dir: Option<PathBuf>,
    /// The count last written to the queue's done file, and when.
    tag_queue_saved: (usize, Instant),
    /// When background caching was last seen paused (the note stays a while,
    /// so short pauses do not make it blink).
    pregen_paused_at: Option<Instant>,
    last_index: Option<Progress>,
    loading: bool,
    busy: bool,
    backup_busy: bool,
    bar: bool,
    panel: Panel,
    settings: bool,
    info: bool,
    help: bool,
    fullscreen: bool,
    /// The last viewed images, newest first (right-click menu window).
    recent: std::collections::VecDeque<PathBuf>,
    recent_open: bool,
    /// The pointer position of the last frame it was inside the window.
    last_pointer: Option<Pos2>,
    /// Folder watcher: the owner lock, the engine inside this program and
    /// what was last applied to the background process.
    watch: WatchState,
    /// The low-latency choice last written for the next start.
    display_written: Option<(bool, String, bool)>,
    /// The optional USN service, as last checked (Settings → Folders & tags).
    usn: UsnView,
    /// Generation parameters of the image whose menu was last opened.
    generation: Option<(PathBuf, Option<crate::comfy::Generation>)>,
    tag_locked: bool,
    selected_tags: BTreeSet<String>,
    tag_picker: crate::tags::TagPicker,
    filter_picker: crate::tags::TagPicker,
    new_tag: String,
    new_tag_open: bool,
    new_tag_focus: bool,
    /// Favorite / Elite chooser opened from the tag palette: above the
    /// palette's Favorite button (its top centre).
    tag_favorite_popup: Option<Pos2>,
    /// Clear selection held down: when, and whether the long-press choices
    /// opened (then the release is not a click).
    clear_hold: Option<(Instant, bool)>,
    /// Long-press choices of Clear selection, above the button's rect.
    clear_menu: Option<Rect>,
    /// An open Sort / Page order choice of the grid icon bar.
    grid_menu: Option<(GridMenu, Rect)>,
    /// Where the open panels sit (distance from the bottom), kept while the
    /// bars below them hide.
    panel_bottom: Option<f32>,
    /// The toolbar's Order choice, above its icon.
    order_menu: Option<Rect>,
    /// The Prompt and seed window, opened for this image.
    prompt_window: Option<PathBuf>,
    /// The window follows the shown image (opened from the big image's
    /// bar) rather than staying with the image it was opened for.
    prompt_follows: bool,
    /// Move selected mode in the grid: clicks choose images to move.
    move_mode: bool,
    move_selection: crate::model::Selection,
    move_hold: Option<(Instant, bool)>,
    /// Widths of the grid's controls (icon style, item) from the last frame:
    /// what fits on the line is known before drawing it.
    grid_item_widths: HashMap<(bool, GridItem), f32>,
    /// The » bar of the grid's controls that did not fit is open.
    grid_overflow: bool,
    /// The bar whose group bar (») is open: "toolbar" or "big".
    group_open: Option<&'static str>,
    /// Settings → Display → Bar buttons: the bar being arranged.
    bar_buttons_tab: &'static str,
    /// Settings → Folders & tags → Favorite folders: the entry whose folder is
    /// being chosen again (None: a new one).
    favorite_pick: Option<usize>,
    /// NoirView's window, the owner of file and folder dialogs.
    parent_window: Option<ParentWindow>,
    /// A file or folder dialog is open (only one at a time).
    picking: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Buttons being held (start, the long press already fired).
    holds: HashMap<&'static str, (Instant, bool)>,
    /// A small window above a held button: favorite folders or Go to.
    popup: Option<(Popup, Rect)>,
    /// The number typed in Go to, and whether it still needs the focus.
    goto_text: String,
    goto_focus: bool,
    /// Images shown in the image view in this round (round notice), the
    /// last one counted and the order it counts for.
    round_seen: HashSet<PathBuf>,
    /// Cache write errors already in the diagnostic log (thumbnails, first views).
    cache_errors_logged: [u64; 2],
    round_last: Option<PathBuf>,
    round_order: Option<crate::model::Order>,
    /// The round notice on screen (text, since).
    round_message: Option<(String, Instant, u64)>,
    /// Images shown in the image view so far (the round notice can go after
    /// a number of new ones).
    images_shown: u64,
    /// When the round notice began to fade out.
    round_fade_out: Option<Instant>,
    /// Settings: scroll to this section when the window next draws.
    settings_scroll: Option<&'static str>,
    /// Where the pointer was when the hover preview opened.
    preview_origin: Option<(PathBuf, Pos2)>,
    /// The bar of the grid's controls drawn last (with its frame or margin):
    /// their menus and overflow bar open above it.
    controls_rect: Option<Rect>,
    /// Centre of the grid's Tags button (the tag palette is centred on it).
    tags_anchor: Option<f32>,
    /// A copy from a grid tile's menu: the tile flashes briefly.
    copy_flash: Option<(PathBuf, Instant)>,
    /// The window's size last frame: after a change one more frame is drawn.
    last_screen: Vec2,
    /// The window sizes last written to data/noirview-window.log.
    window_logged: String,
    /// When the running move to the Recycle Bin started (Unix seconds).
    deleting_since: i64,
    /// The image last drawn in the single view, shown while the next one
    /// loads (Settings → Display → Keep the previous image…).
    previous_image: Option<(PathBuf, egui::TextureHandle, [u32; 2])>,
    /// The chosen graphics backend was checked after the first frames.
    backend_checked: bool,
    /// The settings as they were when the Settings window opened (Cancel).
    settings_snapshot: Option<Box<Settings>>,
    /// Where the button popup was drawn last frame.
    popup_rect: Option<Rect>,
    /// Settings show the Move grid's grid settings (swapped in while the
    /// Move grid is not open).
    settings_move_target: bool,
    /// Settings' search words, and the search and page last scrolled to.
    settings_query: String,
    settings_scrolled: Option<(String, usize)>,
    /// The search last seen (a new one may change the page), and its
    /// matches per page.
    settings_last_query: String,
    settings_counts: Vec<usize>,
    /// The shown Settings page's sections as last drawn (key, open).
    settings_sections: Vec<(String, bool)>,
    /// A profile to switch to (Settings or the right-click menu).
    pending_profile: Option<String>,
    /// Naming a profile: the one renamed (none: a new one) and the text.
    profile_edit: Option<(Option<String>, String)>,
    /// Screen x of the toolbar ♥ icon and the tag-row ♥ button centres.
    favorite_anchor: Option<f32>,
    identity_snapshot: Option<std::sync::Arc<crate::identity::Snapshot>>,
    identity_pending: bool,
    identity_inflight: bool,
    identity_token: u64,
    filter: Filter,
    /// The other view's filter while filters are kept per view (grid / image
    /// view); swapped with `filter` when the view changes.
    other_filter: Filter,
    draft_filter: Filter,
    /// Entering the grid: open the page of this image once the view is ready.
    grid_jump_to: Option<PathBuf>,
    /// The jump shows the image also with Random / Shuffle pages (the
    /// in-order page with it is put next in their history).
    grid_jump_any: bool,
    grid_jump_frames: u8,
    /// The grid page to show again (Back): `grid_jump_to` is its first image.
    grid_jump_page: Option<Vec<PathBuf>>,
    /// The floating Back button's return point, and the one being opened.
    back: Option<BackPoint>,
    back_restore: Option<BackPoint>,
    back_area_revision: u64,
    grid: bool,
    tag_mode: bool,
    delete_selection: crate::model::Selection,
    tag_selection: crate::model::Selection,
    grid_start: usize,
    /// Tile area of the last drawn grid, used by the page-size rounding.
    grid_area: Option<crate::grid_layout::Area>,
    /// The grid's image box as last drawn (points): the thumbnail size
    /// preview in Settings draws at it.
    grid_tile: Option<Vec2>,
    /// Settings: the stored thumbnail sizes, made from the image on screen.
    thumb_preview: crate::thumb_sizes::Preview,
    /// The last run making thumbnails at another size has been taken in.
    remake_followed: bool,
    /// What the background thumbnail pass was last started for.
    pregen_key: Option<PregenKey>,
    /// The cache sizes the pass last saw, and when they last changed.
    pregen_budgets: Option<(usize, usize, u32)>,
    pregen_budget_changed: Option<Instant>,
    /// Read failures already told about (`failures`), and when.
    failure_serial: u64,
    failure_counts: [u64; 4],
    failure_notice_at: Option<Instant>,
    cache_alerts: std::collections::VecDeque<(crate::thumbnail_cache::Alert, bool)>,
    /// Cache folder setting this session's thumbnail cache was opened with.
    cache_dir_in_use: PathBuf,
    /// Grid Normal mode: a click opens the image instead of selecting it.
    grid_normal: bool,
    /// Tag mode was on when Normal mode started with the selection kept: it
    /// comes back (palette and tag selection) when Selection mode returns.
    tag_mode_paused: bool,
    /// Image shown from the grid in Normal mode (no browsing while open).
    grid_viewer: Option<PathBuf>,
    viewer_press: Option<(Instant, Pos2)>,
    grid_ghosts: Option<GridGhosts>,
    /// Right-button gesture in progress.
    gesture_track: Option<crate::gesture::Track>,
    /// Tiles drawn this frame (for gestures started over a tile).
    grid_tiles: Vec<(Rect, PathBuf)>,
    /// Selection feedback: the large centred toast.
    big_toast: Option<(String, Instant)>,
    /// An important notice in the middle of the window (a removed folder).
    center_notice: Option<(String, Instant)>,
    /// Hover preview: candidate tile with its rest start, open preview, and the
    /// time the pointer entered the top closing strip.
    hover_candidate: Option<(PathBuf, Instant)>,
    preview: Option<PathBuf>,
    preview_close: Option<Instant>,
    sort_request: u64,
    /// Selection removed by Normal mode, Clear or Select all: (trash, tags).
    last_selection: Option<(crate::model::Selection, crate::model::Selection)>,
    /// Selection button that flashes as feedback.
    flash_button: Option<(&'static str, Instant)>,
    /// Random / Shuffle grid pages.
    grid_pages: crate::grid_pages::Pages,
    /// Memory pressure from this process, the system's free RAM and the
    /// graphics card (`memory::Guard`), checked once a second.
    memory_guard: crate::memory::Guard,
    memory_probe: crate::memory::Probe,
    pub machine: crate::memory::Machine,
    memory_checked: Option<Instant>,
    /// Animation frames (GIF, APNG, WebP) for the big image.
    animation_player: crate::animation::Player,
    health_checked: Instant,
    health_logged: Instant,
    /// (page contents, started, finished: shown after / prepared in) of the
    /// page load timer.
    grid_timer: Option<(Vec<PathBuf>, Instant, Option<PageTimes>)>,
    /// How the image in the viewer arrived: first view, then full detail.
    view_timer: Option<ViewTimer>,
    slideshow: bool,
    paused: bool,
    slide_suspended: bool,
    last_slide: Instant,
    /// The floating trash button, in the single image view and in the grid
    /// (each on or off by itself).
    delete_float_single: bool,
    delete_float_grid: bool,
    /// A favorite folder being opened: where browsing left it, and whether
    /// one of its images was opened directly (then that image is shown).
    restore_place: Option<(FolderPlace, bool)>,
    /// The image whose place was saved last.
    place_recorded: Option<PathBuf>,
    /// The floating Move button (single image view) is shown; marking
    /// images to move with it, and the images marked so far.
    move_float: bool,
    marking: bool,
    marked: Vec<PathBuf>,
    /// The marks cleared last (closing the marking button, stopping marking),
    /// for its restore button.
    previous_marks: Vec<PathBuf>,
    /// The marked images' Move grid is open: what it replaced, and its
    /// scroll offset with all images on one page.
    move_grid: Option<MoveGridSaved>,
    move_grid_scroll: f32,
    /// The grid's columns and row height last drawn (the Move grid's one
    /// page steps by them).
    grid_columns: usize,
    /// Rows on screen in the scrolling grid (its tiles may be more than
    /// the page size: full rows).
    grid_rows: usize,
    grid_row_height: f32,
    /// Where the image was drawn last frame (the mark goes at its corner).
    image_rect: Option<Rect>,
    dialog: Option<Dialog>,
    keyword_editor: Option<(PathBuf, String)>,
    keyword_loading: Option<PathBuf>,
    keyword_request: u64,
    toast: Option<(String, Instant)>,
    hover: Hover,
    bar_dwell: Dwell,
    /// The bottom strip toggled the bar and has not been re-armed: in a
    /// window the pointer slips out through the bottom and back in, which
    /// must not toggle it again. Re-armed once the pointer is seen above it.
    bar_edge_spent: bool,
    left_dwell: Dwell,
    right_dwell: Dwell,
    top_dwell: Dwell,
    wheel: WheelNavigation,
    magnifier: Magnifier,
    settings_tab: usize,
    delete_area_revision: u64,
    move_area_revision: u64,
    next_backup_attempt: Instant,
    closing: bool,
    close_allowed: bool,
    initial_cli: Option<PathBuf>,
    gpu: String,
}
impl Viewer {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = Vec2::new(8., 8.);
        style.spacing.button_padding = Vec2::new(12., 8.);
        style.visuals.panel_fill = Color32::from_rgb(12, 15, 20);
        style.visuals.window_fill = Color32::from_rgb(23, 28, 35);
        style.visuals.extreme_bg_color = Color32::from_rgb(14, 18, 24);
        style.visuals.selection.bg_fill = Color32::from_rgb(36, 83, 66);
        style.visuals.selection.stroke = Stroke::new(1.0_f32, GREEN);
        style.visuals.widgets.active.bg_fill = Color32::from_rgb(41, 83, 68);
        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 57, 68);
        cc.egui_ctx.set_style(style);
        let startup = Startup::new({
            let ctx = cc.egui_ctx.clone();
            move || ctx.request_repaint()
        });
        let initial_cli = std::env::args_os().nth(1).map(PathBuf::from);
        let gpu = cc
            .wgpu_render_state
            .as_ref()
            .map(|r| {
                let i = r.adapter.get_info();
                format!("{} · {:?}", i.name, i.backend)
            })
            .or_else(|| {
                cc.gl.as_ref().map(|gl| {
                    use eframe::glow::HasContext as _;
                    // SAFETY: plain string queries on the current context.
                    let (renderer, version) = unsafe {
                        (
                            gl.get_parameter_string(eframe::glow::RENDERER),
                            gl.get_parameter_string(eframe::glow::VERSION),
                        )
                    };
                    format!("{renderer} · OpenGL {version}")
                })
            })
            .unwrap_or_else(|| "GPU unavailable".into());
        Self::bootstrap(cc.egui_ctx.clone(), gpu, initial_cli, startup)
    }
    fn bootstrap(
        ctx: egui::Context,
        gpu: String,
        initial_cli: Option<PathBuf>,
        startup: Startup,
    ) -> Self {
        let lib = Library::default();
        let (tx, rx) = unbounded();
        let tx = EventSender {
            tx,
            ctx: ctx.clone(),
        };
        let images = Images::new(ctx.clone(), None, 0);
        let retire = Retire::new({
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });
        Self {
            lib,
            startup: Some(startup),
            retire,
            pending_open: None,
            pending_library: None,
            library: None,
            view_build: None,
            view_dirty: false,
            view_reset: false,
            view_pending: false,
            view_fallback: None,
            store: None,
            persist_allowed: false,
            writer: None,
            restoring: false,
            dirty: false,
            last_save: Instant::now(),
            image_changed: Instant::now(),
            image_seen: None,
            recent_steps: Default::default(),
            fast_browsing: false,
            frame_input: false,
            auto_first: None,
            window_focused: true,
            files: Default::default(),
            visible: VisibleFiles::default(),
            current: None,
            folder: None,
            nav: Navigator::default(),
            images,
            music: Music::default(),
            tx,
            rx,
            folders: FolderLoader::new({
                let ctx = ctx.clone();
                move || ctx.request_repaint()
            }),
            index_progress: None,
            index_since: Instant::now(),
            tag_saving: None,
            tag_completed: 0,
            sort_keeps_view: false,
            tag_pending: HashMap::new(),
            tag_jobs: None,
            close_when_saved: false,
            close_notice_hidden: false,
            save_note_preview: false,
            history_picks: HashSet::new(),
            history_clear_ask: false,
            move_control: None,
            busy_what: "Working…",
            move_history: None,
            float_lock: FloatLock::default(),
            delete_marking: false,
            note_layout: 0,
            note_dragged: None,
            tag_control: Arc::default(),
            tag_enqueued: 0,
            tag_queue_start: 0,
            tag_queue_base: 0,
            tag_queue_dir: None,
            tag_queue_saved: (0, Instant::now()),
            pregen_paused_at: None,
            last_index: None,
            loading: false,
            busy: false,
            backup_busy: false,
            bar: false,
            panel: Panel::None,
            settings: false,
            info: false,
            help: false,
            fullscreen: false,
            recent: Default::default(),
            recent_open: false,
            last_pointer: None,
            watch: WatchState::default(),
            display_written: None,
            usn: UsnView::default(),
            generation: None,
            tag_locked: false,
            selected_tags: BTreeSet::new(),
            tag_picker: crate::tags::TagPicker::default(),
            filter_picker: crate::tags::TagPicker::all(),
            new_tag: String::new(),
            new_tag_open: false,
            new_tag_focus: false,
            tag_favorite_popup: None,
            clear_hold: None,
            clear_menu: None,
            grid_menu: None,
            panel_bottom: None,
            order_menu: None,
            prompt_window: None,
            prompt_follows: false,
            move_mode: false,
            move_selection: Default::default(),
            move_hold: None,
            grid_item_widths: HashMap::new(),
            grid_overflow: false,
            group_open: None,
            bar_buttons_tab: "toolbar",
            holds: HashMap::new(),
            picking: std::sync::Arc::default(),
            parent_window: None,
            favorite_pick: None,
            popup: None,
            goto_text: String::new(),
            goto_focus: false,
            round_seen: HashSet::new(),
            cache_errors_logged: [0; 2],
            round_last: None,
            round_order: None,
            preview_origin: None,
            round_message: None,
            images_shown: 0,
            round_fade_out: None,
            settings_scroll: None,
            controls_rect: None,
            tags_anchor: None,
            copy_flash: None,
            last_screen: Vec2::ZERO,
            window_logged: String::new(),
            deleting_since: 0,
            previous_image: None,
            backend_checked: false,
            settings_snapshot: None,
            popup_rect: None,
            settings_move_target: false,
            settings_query: String::new(),
            settings_scrolled: None,
            settings_last_query: String::new(),
            settings_counts: Vec::new(),
            settings_sections: Vec::new(),
            pending_profile: None,
            profile_edit: None,
            favorite_anchor: None,
            identity_snapshot: None,
            identity_pending: false,
            identity_inflight: false,
            identity_token: 0,
            filter: Filter::default(),
            other_filter: Filter::default(),
            draft_filter: Filter::default(),
            grid_jump_to: None,
            grid_jump_any: false,
            grid_jump_frames: 0,
            grid_jump_page: None,
            back: None,
            back_restore: None,
            back_area_revision: 0,
            grid: false,
            tag_mode: false,
            delete_selection: Default::default(),
            tag_selection: Default::default(),
            grid_start: 0,
            grid_area: None,
            grid_tile: None,
            thumb_preview: Default::default(),
            remake_followed: true,
            pregen_key: None,
            pregen_budgets: None,
            pregen_budget_changed: None,
            failure_serial: 0,
            failure_counts: [0; 4],
            failure_notice_at: None,
            cache_alerts: std::collections::VecDeque::new(),
            cache_dir_in_use: PathBuf::new(),
            grid_normal: false,
            tag_mode_paused: false,
            grid_viewer: None,
            viewer_press: None,
            grid_ghosts: None,
            gesture_track: None,
            grid_tiles: Vec::new(),
            big_toast: None,
            center_notice: None,
            hover_candidate: None,
            preview: None,
            preview_close: None,
            sort_request: 0,
            last_selection: None,
            flash_button: None,
            grid_pages: Default::default(),
            memory_guard: Default::default(),
            memory_probe: crate::memory::Probe::new(),
            machine: Default::default(),
            memory_checked: None,
            animation_player: crate::animation::Player::default(),
            health_checked: Instant::now(),
            health_logged: Instant::now(),
            grid_timer: None,
            view_timer: None,
            slideshow: false,
            paused: false,
            slide_suspended: false,
            last_slide: Instant::now(),
            delete_float_single: false,
            delete_float_grid: false,
            restore_place: None,
            place_recorded: None,
            move_float: false,
            marking: false,
            marked: Vec::new(),
            previous_marks: Vec::new(),
            move_grid: None,
            move_grid_scroll: 0.,
            grid_columns: 1,
            grid_rows: 0,
            grid_row_height: 0.,
            image_rect: None,
            dialog: None,
            keyword_editor: None,
            keyword_loading: None,
            keyword_request: 0,
            toast: None,
            hover: Hover::default(),
            bar_dwell: Dwell::default(),
            bar_edge_spent: false,
            left_dwell: Dwell::default(),
            right_dwell: Dwell::default(),
            top_dwell: Dwell::default(),
            wheel: WheelNavigation::default(),
            magnifier: Magnifier::default(),
            settings_tab: 0,
            delete_area_revision: 0,
            move_area_revision: 0,
            next_backup_attempt: Instant::now(),
            closing: false,
            close_allowed: false,
            initial_cli,
            gpu,
        }
    }
    fn install_library(&mut self, loaded: Loaded, ctx: &egui::Context) {
        self.store = loaded.store;
        match loaded.library {
            Ok(lib) => {
                self.lib = lib;
                self.lib.settings.initialize_after_load();
                self.lib.photos.plain_keys();
                // Closed with the Move grid open: the grid's settings back.
                self.lib.settings.leave_move_grid_settings();
                self.tag_picker = crate::tags::TagPicker::default();
                self.filter_picker = crate::tags::TagPicker::all();
                self.persist_allowed = true;
                // The first save opens the library for writing (and cleans
                // up keyword copies an earlier version stored, after a backup).
                self.dirty = true;
                // Keyword saves left unwritten last time go on.
                self.tag_queue_dir = self
                    .store
                    .as_ref()
                    .and_then(|s| s.path.parent())
                    .map(Path::to_path_buf);
            }
            Err(error) => {
                self.persist_allowed = false;
                self.dialog = Some(Dialog::Error(error));
            }
        }
        if std::env::var_os("NOIRVIEW_FRAME_TRACE").is_some() {
            eprintln!(
                "noirview library ready: persistence={}, photos={}",
                self.persist_allowed,
                self.lib.photos.len()
            );
        }
        if self.lib.settings.ort_library.as_os_str().is_empty() {
            if let Some(store) = &self.store {
                // Existence is checked only if AI actually loads the library.
                self.lib.settings.ort_library = store.exe_dir.join(if cfg!(windows) {
                    "onnxruntime.dll"
                } else {
                    "libonnxruntime.so"
                });
            }
        }
        self.grid = self.lib.last_grid;
        self.grid_normal = self.initial_grid_normal();
        self.writer = self.store.clone().map(|store| {
            let tx = self.tx.clone();
            StateWriter::new(store, move |notice| {
                let _ = tx.send(Event::State(notice));
            })
        });
        self.cache_dir_in_use = self.lib.settings.thumbnail_cache_dir.clone();
        self.images = Images::new(
            ctx.clone(),
            thumbnail_cache_root(
                &self.lib.settings.thumbnail_cache_dir,
                self.store.as_ref().and_then(|s| s.path.parent()),
            ),
            self.lib.settings.thumbnail_cache_mb,
        );
        // The last folder, at its last image: that image may be in a
        // subfolder, which opening the image alone would open instead.
        let last = match (&self.lib.last_folder, &self.lib.last_image) {
            (Some(folder), Some(image))
                if folder.is_dir() && crate::model::path_under(image, folder) =>
            {
                Some((folder.clone(), image.clone()))
            }
            _ => None,
        };
        // Keyword saves left unwritten last time go on (with the thumbnail
        // caches now open, so their entries stay current).
        self.resume_tag_queue();
        let library = self.library_to_reopen();
        if let Some(path) = self.initial_cli.take() {
            self.open(path);
        } else if !library.is_empty() {
            self.open_library(library, self.lib.last_image.clone(), false);
        } else if let Some((folder, image)) = last {
            self.open_in(folder, image);
        } else if let Some(path) = self
            .lib
            .last_image
            .clone()
            .filter(|p| p.exists())
            .or_else(|| self.lib.last_folder.clone())
        {
            self.open(path);
        }
    }
    fn startup_frame(&mut self, ctx: &egui::Context) -> bool {
        let Some(startup) = &self.startup else {
            return false;
        };
        // Before installing state, close needs no save, backup or writer join.
        if ctx.input(|i| i.viewport().close_requested()) {
            self.startup = None;
            return true;
        }
        if let Some(path) = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .rev()
                .find_map(|f| f.path.clone())
        }) {
            self.initial_cli = Some(path);
            ctx.input_mut(|i| i.raw.dropped_files.clear());
        }
        if let Some(loaded) = startup.poll() {
            self.startup = None;
            self.install_library(loaded, ctx);
            return false;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.35).max(20.));
                ui.label(RichText::new("N O I R V I E W").color(GREEN));
                ui.add_space(18.);
                ui.spinner();
                ui.label("Loading library…");
            });
        });
        true
    }
    fn notify(&mut self, message: impl Into<String>) {
        self.toast = Some((message.into(), Instant::now()));
        self.tx.ctx.request_repaint();
    }
    fn changed(&mut self) {
        let snapshot = self
            .identity_snapshot
            .as_deref()
            .filter(|s| s.serial == self.folders.identity_serial());
        self.lib.sync_marks(snapshot);
        self.dirty = true;
        self.tx.ctx.request_repaint();
    }
    fn pick(&self, kind: &str) {
        // One file or folder dialog at a time.
        if self.picking.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let picking = self.picking.clone();
        let tx = self.tx.clone();
        let kind = kind.to_string();
        let place = self.lib.settings.dialog_places.get(&kind).copied();
        // Owned by NoirView's window: a click on the window cannot hide it.
        // Each kind keeps its own place, size and last folder (Windows).
        let mut dialog = rfd::FileDialog::new().set_client_guid(dialog_guid(&kind));
        if let Some(parent) = &self.parent_window {
            dialog = dialog.set_parent(parent);
        }
        std::thread::spawn(move || {
            let _done = PickDone(picking);
            // Opened where it was last left; its place is kept for next time.
            let (event, place) = crate::dialog_place::track(place, || match kind.as_str() {
                "open" => dialog
                    .set_title("Open image folder")
                    .pick_folder()
                    .map(Event::Open),
                "file" => dialog
                    .add_filter(
                        "Images",
                        &[
                            "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "ico",
                        ],
                    )
                    .pick_file()
                    .map(Event::Open),
                "destination" => dialog
                    .set_title("Move destination")
                    .pick_folder()
                    .map(Event::Destination),
                "tracks" => dialog
                    .add_filter("Audio", &["mp3", "wav", "flac", "ogg"])
                    .pick_files()
                    .map(Event::Tracks),
                "model" => dialog
                    .add_filter("ONNX model", &["onnx"])
                    .pick_file()
                    .map(Event::Model),
                "runtime" => dialog
                    .add_filter("ONNX Runtime", &["dll", "so", "dylib"])
                    .pick_file()
                    .map(Event::Runtime),
                "backup" => dialog.pick_folder().map(Event::ExtraBackup),
                "cache_dir" => dialog
                    .set_title("Thumbnail cache folder")
                    .pick_folder()
                    .map(Event::ThumbnailCacheDir),
                "favorite" => dialog
                    .set_title("Favorite folder")
                    .pick_folder()
                    .map(Event::FavoriteFolder),
                "watch" => dialog
                    .set_title("Folder to watch")
                    .pick_folder()
                    .map(Event::WatchFolder),
                "first_view_folder" => dialog
                    .set_title("Folder for first views")
                    .pick_folder()
                    .map(Event::FirstViewFolder),
                "restore" => dialog
                    .add_filter("NoirView backup", &["json"])
                    .pick_file()
                    .map(Event::RestoreChoice),
                _ => None,
            });
            if let Some(place) = place {
                let _ = tx.send(Event::DialogPlace(kind, place));
            }
            if let Some(e) = event {
                let _ = tx.send(e);
            }
        });
    }
    fn open(&mut self, path: PathBuf) {
        self.open_indexed(path, false);
    }
    fn open_indexed(&mut self, path: PathBuf, force: bool) {
        self.open_request(path, force, None);
    }
    /// Opens `folder` showing `image`: an image in a subfolder stays in the
    /// folder (with its subfolders), where opening the image itself would open
    /// the subfolder.
    fn open_in(&mut self, folder: PathBuf, image: PathBuf) {
        self.open_request(folder, false, Some(image));
    }
    fn open_request(&mut self, path: PathBuf, force: bool, image: Option<PathBuf>) {
        if self.busy {
            return;
        }
        self.folders.cancel();
        self.pending_library = None;
        self.back_restore = None;
        self.pending_open = Some((path, force, image));
        self.view_pending = true;
        self.wheel.reset();
        self.tx.ctx.request_repaint();
    }
    /// The watched folders (all of them, or the one at `only`), each with
    /// its subfolders setting.
    fn watched_roots(&self, only: Option<&Path>) -> Vec<(PathBuf, bool)> {
        self.lib
            .settings
            .watched_folders
            .iter()
            .filter(|w| only.is_none_or(|o| w.path == o))
            .map(|w| (w.path.clone(), w.subfolders))
            .collect()
    }
    /// The watched folders open at the last close, as they are watched now
    /// (none: a folder was open).
    fn library_to_reopen(&self) -> Vec<(PathBuf, bool)> {
        self.watched_roots(None)
            .into_iter()
            .filter(|(p, _)| self.lib.last_library.contains(p))
            .collect()
    }
    /// Opens `roots` as one list: filters, sorting, the grid and browsing
    /// work on it as on a folder; files are moved and deleted where they are.
    fn open_library(&mut self, roots: Vec<(PathBuf, bool)>, image: Option<PathBuf>, force: bool) {
        if roots.is_empty() || self.busy {
            return;
        }
        self.open_request(PathBuf::new(), force, image);
        self.pending_library = Some(roots);
    }
    /// The watched folders changed (one removed, or its subfolders setting):
    /// the open list follows them. None left: the shown image's folder opens.
    fn follow_watched_folders(&mut self) {
        let Some(roots) = self.library.clone() else {
            return;
        };
        let left: Vec<_> = self
            .watched_roots(None)
            .into_iter()
            .filter(|(p, _)| roots.iter().any(|(r, _)| r == p))
            .collect();
        if left.is_empty() {
            if let Some(path) = self.current.clone() {
                self.open(path);
            }
        } else if left != roots {
            self.open_library(left, self.current.clone(), false);
        }
    }
    /// Whether `path` belongs to the open folder (or the open watched
    /// folders).
    fn in_open_list(&self, path: &Path) -> bool {
        match (&self.library, &self.folder) {
            (Some(roots), _) => crate::folder::in_roots(roots, path),
            (None, Some(folder)) => crate::model::path_under(path, folder),
            _ => false,
        }
    }
    /// The open watched folders for the title: their names (three, then
    /// how many more).
    fn library_label(&self) -> Option<String> {
        let roots = self.library.as_ref()?;
        let mut names: Vec<String> = roots
            .iter()
            .take(3)
            .map(|(p, _)| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| shown_path(p))
            })
            .collect();
        if roots.len() > 3 {
            names.push(format!("+{}", roots.len() - 3));
        }
        Some(format!("Watched: {}", names.join(", ")))
    }
    fn begin_open(&mut self) {
        if self.pending_open.is_none() || !self.retire.available() {
            return;
        }
        let (path, force, image) = self.pending_open.take().unwrap();
        let library = self.pending_library.take();
        let back = self.back_restore.take();
        self.retire.retire((
            std::mem::take(&mut self.files),
            std::mem::take(&mut self.visible),
            std::mem::take(&mut self.nav),
            self.view_build.take(),
        ));
        self.view_dirty = false;
        self.view_reset = false;
        self.view_fallback = None;
        if let Some(roots) = library {
            let preferred = image.filter(|i| crate::folder::in_roots(&roots, i) && i.is_file());
            self.loading = true;
            // The Shuffle round of these watched folders goes on (once): it
            // is kept with no folder of its own.
            let same = self.lib.last_library.len() == roots.len()
                && roots.iter().all(|(p, _)| self.lib.last_library.contains(p));
            self.restore_place = self
                .lib
                .last_round
                .take()
                .filter(|r| {
                    same && r.folder.as_os_str().is_empty()
                        && self.lib.settings.order == crate::model::Order::Shuffle
                })
                .map(|r| {
                    let place = FolderPlace {
                        image: preferred.clone().unwrap_or_default(),
                        index: 0,
                        order: crate::model::Order::Shuffle,
                        seen: r.seen,
                    };
                    (place, preferred.is_some())
                });
            self.current = preferred;
            self.folder = None;
            self.lib.last_library = roots.iter().map(|(p, _)| p.clone()).collect();
            self.library = Some(roots.clone());
            self.reset_for_open();
            if let Some(point) = back {
                self.apply_back(point);
            }
            let database = self
                .store
                .as_ref()
                .and_then(|s| s.path.parent())
                .map(|p| p.join("keyword-index.sqlite3"));
            self.folders.start_library(roots, database, force);
            return;
        }
        let path = if path.is_relative() {
            std::env::current_dir()
                .map(|root| root.join(&path))
                .unwrap_or(path)
        } else {
            path
        };
        let preferred = if path.is_file() {
            Some(path.clone())
        } else {
            image.filter(|image| crate::model::path_under(image, &path) && image.is_file())
        };
        let folder = if path.is_file() {
            path.parent().map(Path::to_path_buf).unwrap_or(path)
        } else {
            path
        };
        self.loading = true;
        // The round of the folder open at the last close goes on (once).
        let last_round = self
            .lib
            .last_round
            .take()
            .filter(|r| {
                r.folder == folder && self.lib.settings.order == crate::model::Order::Shuffle
            })
            .map(|r| FolderPlace {
                image: preferred.clone().unwrap_or_default(),
                index: 0,
                order: crate::model::Order::Shuffle,
                seen: r.seen,
            });
        self.restore_place = self
            .favorite_place(&folder)
            .cloned()
            .or(last_round)
            .map(|place| (place, preferred.is_some()));
        self.current = preferred;
        self.folder = Some(folder.clone());
        self.library = None;
        self.lib.last_folder = Some(folder.clone());
        self.lib.last_library.clear();
        self.reset_for_open();
        if let Some(point) = back {
            self.apply_back(point);
        }
        let database = self
            .store
            .as_ref()
            .and_then(|s| s.path.parent())
            .map(|p| p.join("keyword-index.sqlite3"));
        self.folders
            .start(folder, self.lib.settings.recursive, database, force);
    }
    /// What any opening sets anew: filters, selections, marking, the Move
    /// grid, the keyword index state.
    fn reset_for_open(&mut self) {
        self.place_recorded = None;
        self.identity_token = self.identity_token.wrapping_add(1);
        self.identity_snapshot = None;
        self.identity_pending = false;
        self.wheel.reset();
        self.lib.last_image = self.current.clone();
        self.filter = Filter::default();
        self.other_filter = Filter::default();
        self.delete_selection.clear();
        self.tag_selection.clear();
        // Images chosen for moving belong to the folder they were chosen in.
        self.move_selection.clear();
        self.move_mode = false;
        if self.move_grid.take().is_some() {
            self.grid = false;
            self.lib.settings.leave_move_grid_settings();
        }
        self.stop_marking();

        self.index_progress = None;
        self.last_index = None;
        self.keyword_loading = None;
        self.keyword_editor = None;
        // The keywords read for the previous list go; the new list's come
        // from the keyword index (the library keeps marks only).
        self.lib.photos.forget_keywords();
        self.images.invalidate();
        self.changed();
    }
    /// Where the view is now, for the Back button (none: nothing open).
    fn back_point(&self) -> Option<BackPoint> {
        if self.folder.is_none() && self.library.is_none() {
            return None;
        }
        let order = self.lib.settings.order;
        let page = if !self.grid || self.move_grid.is_some() {
            vec![]
        } else if self.sequential_pages() {
            let count = self.grid_count();
            (self.grid_start..self.grid_start + count)
                .filter_map(|i| self.visible.path_at(i))
                .collect()
        } else {
            self.grid_pages.page()
        };
        Some(BackPoint {
            folder: self.folder.clone(),
            library: self.library.clone(),
            image: self.current.clone(),
            grid: self.grid && self.move_grid.is_none(),
            page,
            seen: if order == crate::model::Order::Shuffle {
                self.nav.round_seen()
            } else {
                vec![]
            },
            order,
            filter: kept_filter(&self.filter),
            other_filter: kept_filter(&self.other_filter),
            left: self.lib.settings.back_seconds.max(1.),
            since: None,
            paused: false,
            landed: None,
        })
    }
    /// Still where the last Show went, nothing browsed since: the image on
    /// screen (in the grid, on the page on screen or on its way there).
    fn at_show_landing(&self) -> bool {
        let Some(image) = self.back.as_ref().and_then(|b| b.landed.as_ref()) else {
            return false;
        };
        if self.current.as_ref() != Some(image) {
            return false;
        }
        if !self.grid || self.move_grid.is_some() || self.grid_jump_to.is_some() {
            return true;
        }
        if self.sequential_pages() {
            let start = self.grid_start;
            self.visible
                .position_of_path(image)
                .is_some_and(|i| (start..start + self.grid_count()).contains(&i))
        } else {
            self.grid_pages.shows(image)
        }
    }
    /// A Show keeps the Back point: its countdown starts again, and it
    /// remembers where this Show goes.
    fn keep_back_for_show(&mut self, image: Option<PathBuf>) {
        let seconds = self.lib.settings.back_seconds.max(1.);
        if let Some(point) = self.back.as_mut() {
            point.left = seconds;
            point.since = None;
            point.landed = image;
        }
    }
    /// The Back button: the folder (or watched folders) left by Show or
    /// Open opens again where it was.
    fn go_back(&mut self) {
        if self.busy {
            return;
        }
        let Some(point) = self.back.take() else {
            return;
        };
        if self.in_this_list(&point) && self.pending_open.is_none() {
            self.back_in_place(point);
            return;
        }
        let image = point.image.clone();
        match (point.library.clone(), point.folder.clone()) {
            (Some(roots), _) => self.open_library(roots, image, false),
            (None, Some(folder)) => self.open_request(folder, false, image),
            _ => return,
        }
        if self.pending_open.is_some() {
            self.back_restore = Some(point);
        }
    }
    /// The Back point is in the list open now (a Show within it).
    fn in_this_list(&self, point: &BackPoint) -> bool {
        point.library == self.library && point.folder == self.folder
    }
    /// Back within the open list: the view, the image and the grid page it
    /// left, without opening anything (the filters stay as they are).
    fn back_in_place(&mut self, point: BackPoint) {
        if point.grid != self.grid && self.move_grid.is_none() {
            self.toggle_grid();
        }
        if let Some(image) = point
            .image
            .filter(|p| self.visible.position_of_path(p).is_some())
        {
            self.current = Some(image.clone());
            self.lib.last_image = Some(image);
        }
        self.grid_jump_page = None;
        if point.grid && !point.page.is_empty() {
            self.grid_viewer = None;
            self.grid_jump_to = point.page.first().cloned();
            self.grid_jump_any = true;
            self.grid_jump_frames = 0;
            self.grid_jump_page = Some(point.page);
        }
        self.changed();
    }
    /// The Back point's view on the folder just opened: the view, filters,
    /// the Shuffle round and the grid page.
    fn apply_back(&mut self, point: BackPoint) {
        if point.grid != self.grid && self.move_grid.is_none() {
            self.toggle_grid();
        }
        self.filter = point.filter;
        self.other_filter = point.other_filter;
        if let Some(current) = self.current.clone() {
            let place = FolderPlace {
                image: current,
                index: 0,
                order: point.order,
                seen: point.seen,
            };
            self.restore_place = Some((place, true));
        }
        self.grid_jump_page = None;
        if point.grid && !point.page.is_empty() {
            self.grid_jump_to = point.page.first().cloned();
            self.grid_jump_any = true;
            self.grid_jump_frames = 0;
            self.grid_jump_page = Some(point.page);
        }
    }
    /// The move history's Show (an image) or Open (a folder): in the open
    /// list when the image is there, otherwise its folder (or the open
    /// watched folders that have it) opens, with the Back button.
    fn history_go(&mut self, folder: PathBuf, image: Option<PathBuf>, show: bool) {
        if self.busy {
            return;
        }
        // The move recorded the destination made canonical (`\\?\` on
        // Windows): the listing has the path without it.
        let folder = crate::model::plain_path(&folder);
        let image = image.map(|p| crate::model::plain_path(&p));
        self.grid_jump_page = None;
        self.grid_jump_frames = 0;
        if let Some(path) = image
            .clone()
            .filter(|p| show && self.visible.position_of_path(p).is_some())
        {
            // Already in the list: the page or the image, no opening. Back
            // returns to the page (or image) left, unless it already leads
            // to another list or the last Show went here (nothing browsed
            // since): then Back stays as it is.
            if self.lib.settings.back_button {
                if !self.at_show_landing()
                    && !self.back.as_ref().is_some_and(|b| !self.in_this_list(b))
                {
                    self.back = self.back_point();
                }
                self.keep_back_for_show(Some(path.clone()));
            }
            self.current = Some(path.clone());
            self.lib.last_image = Some(path.clone());
            if self.grid {
                self.grid_viewer = None;
                self.grid_jump_to = Some(path);
                self.grid_jump_any = true;
            }
            self.changed();
            return;
        }
        // From where the last Show went (nothing browsed since): Back still
        // leads to where the Shows began.
        let back = if self.at_show_landing() {
            self.back.clone()
        } else {
            self.back_point()
        };
        let landed = image.clone().filter(|_| show);
        // In the grid, the page with the image.
        self.grid_jump_to = image.clone();
        self.grid_jump_any = true;
        match self.library.clone() {
            Some(roots)
                if show
                    && image
                        .as_ref()
                        .is_some_and(|p| crate::folder::in_roots(&roots, p)) =>
            {
                self.open_library(roots, image, false)
            }
            _ => self.open_request(folder, false, image),
        }
        if self.lib.settings.back_button && self.pending_open.is_some() {
            if let Some(point) = back {
                self.back = Some(point);
                self.keep_back_for_show(landed);
            }
        }
    }
    /// The floating Back button: its ring counts the seconds down (right
    /// click pauses); it goes when they run out or it is used.
    fn floating_back(&mut self, ctx: &egui::Context) {
        let s = self.lib.settings.clone();
        if !s.back_button {
            self.back = None;
            return;
        }
        let ready = !self.loading && !self.view_pending && self.pending_open.is_none();
        let Some(point) = self.back.as_mut() else {
            return;
        };
        // Counted from when the folder is on screen.
        if ready && !point.paused && point.since.is_none() {
            point.since = Some(Instant::now());
        }
        let remaining = point.remaining();
        if remaining <= 0. {
            self.back = None;
            return;
        }
        let total = s.back_seconds.max(1.);
        let fraction = (remaining / total).clamp(0., 1.);
        let paused = point.paused;
        let label = if point.library == self.library && point.folder == self.folder {
            "where you were in this list".to_string()
        } else {
            point.label()
        };
        let size = s.back_size;
        let start = s
            .back_pos
            .map(|v| Pos2::new(v[0], v[1]))
            .unwrap_or_else(|| {
                Pos2::new(
                    ctx.screen_rect().left() + 40.,
                    ctx.screen_rect().top() + 110.,
                )
            });
        let usable = !self.busy && ready;
        let mut go = false;
        let mut pause = false;
        let area = egui::Area::new(Id::new(("floating_back", self.back_area_revision)))
            .default_pos(start)
            .movable(!s.back_pos_locked)
            .constrain(true)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let ring = s.back_ring_width.max(1.);
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::splat(size + ring * 2. + 4.), Sense::hover());
                let center = rect.center();
                let radius = size / 2.;
                let opacity = s.back_opacity * if usable { 1. } else { 0.4 };
                let color = |c: [u8; 4], a: f32| {
                    Color32::from_rgba_unmultiplied(
                        c[0],
                        c[1],
                        c[2],
                        (c[3] as f32 * opacity * a) as u8,
                    )
                };
                let painter = ui.painter();
                painter.circle_filled(center, radius, color(s.back_color, 1.));
                // The ring: faint all round, full for the time left (from the
                // top, clockwise).
                painter.circle_stroke(
                    center,
                    radius,
                    Stroke::new(ring, color(s.back_ring_color, 0.25)),
                );
                let steps = ((96. * fraction).ceil() as usize).max(2);
                let points: Vec<Pos2> = (0..=steps)
                    .map(|i| {
                        let a = -std::f32::consts::FRAC_PI_2
                            + std::f32::consts::TAU * fraction * i as f32 / steps as f32;
                        center + Vec2::new(a.cos(), a.sin()) * radius
                    })
                    .collect();
                painter.add(egui::Shape::line(
                    points,
                    Stroke::new(ring, color(s.back_ring_color, 1.)),
                ));
                let font = s.back_text_size.clamp(8., 48.);
                let white = Color32::from_white_alpha((255. * opacity) as u8);
                // A left-pointing triangle over the word.
                let h = font * 0.55;
                let tip = center + Vec2::new(-h * 0.6, -font * 0.75);
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        tip,
                        tip + Vec2::new(h * 1.2, -h * 0.6),
                        tip + Vec2::new(h * 1.2, h * 0.6),
                    ],
                    white,
                    Stroke::NONE,
                ));
                painter.text(
                    center + Vec2::new(0., font * 0.25),
                    egui::Align2::CENTER_CENTER,
                    "BACK",
                    egui::FontId::proportional(font),
                    white,
                );
                if paused {
                    painter.text(
                        center + Vec2::new(0., font * 1.2),
                        egui::Align2::CENTER_CENTER,
                        "paused",
                        egui::FontId::proportional((font * 0.6).max(8.)),
                        white,
                    );
                }
                let response = ui
                    .interact(
                        Rect::from_center_size(center, Vec2::splat(size * 0.7)),
                        Id::new("back_circle_button"),
                        Sense::click(),
                    )
                    .on_hover_text(format!(
                        "Back to {label}\nRight click: {} the countdown",
                        if paused { "go on with" } else { "pause" }
                    ));
                let response = if usable {
                    self.hover.watch_in(HoverArea::General, response, false)
                } else {
                    response
                };
                if usable && response.clicked() {
                    go = true;
                }
                if response.secondary_clicked() {
                    pause = true;
                }
            });
        if pause {
            if let Some(point) = self.back.as_mut() {
                if point.paused {
                    point.paused = false;
                    point.since = Some(Instant::now());
                } else {
                    point.left = point.remaining();
                    point.since = None;
                    point.paused = true;
                }
            }
        }
        if go {
            self.go_back();
        }
        let p = area.response.rect.min;
        if self.lib.settings.back_pos != Some([p.x, p.y]) {
            self.lib.settings.back_pos = Some([p.x, p.y]);
            self.changed();
        }
        if !paused {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
    }
    fn poll_folder(&mut self, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_millis(4);
        let mut changed = false;
        while Instant::now() < deadline && self.retire.available() && self.pending_open.is_none() {
            let Ok(update) = self.folders.try_recv() else {
                break;
            };
            match update {
                Update::Identities(snapshot) => {
                    if snapshot.serial == self.folders.identity_serial() {
                        self.identity_snapshot = Some(snapshot);
                        self.identity_token = self.identity_token.wrapping_add(1);
                        self.identity_pending = true;
                    }
                }
                Update::ImagesChangedAll => {
                    self.images.invalidate();
                    self.magnifier.reset();
                }
                Update::ImagesChanged(paths) => {
                    self.images.invalidate_paths(&paths);
                    if self.current.as_ref().is_some_and(|p| paths.contains(p)) {
                        self.magnifier.reset();
                    }
                }
                Update::Files(paths) => self.files_arrived(paths.files),
                Update::Keywords(entries) => {
                    changed |=
                        folder::apply_keywords(&mut self.lib, &self.files, &self.folders, entries)
                }
                Update::Progress(progress) => {
                    if self.index_progress.is_none() {
                        self.index_since = Instant::now();
                    }
                    self.index_progress = Some(progress)
                }
                Update::Complete(progress) => {
                    self.index_progress = None;
                    self.last_index = Some(progress);
                    if progress.failed > 0 {
                        self.notify(format!("Index ready: {} image(s); keywords unreadable for {}. Images can still be browsed.",progress.total,progress.failed));
                    }
                }
                Update::Warning(message) => self.notify(message),
                Update::Diagnostic(message) => self.log_line(&format!("folder: {message}")),
                Update::FolderGone(path) => {
                    // Nothing left to show: the list empties, the reason is said once.
                    self.loading = false;
                    self.index_progress = None;
                    self.retire.retire(std::mem::take(&mut self.files));
                    self.delete_selection.clear();
                    self.tag_selection.clear();
                    self.move_selection.clear();
                    self.rebuild();
                    self.changed();
                    if self.lib.settings.folder_gone_window {
                        self.dialog = Some(Dialog::Error(format!(
                            "The open folder was removed or renamed:\n{}\n\nIts images are no longer shown. Open another folder to continue.",
                            path.display()
                        )));
                    } else {
                        self.center_notice = Some((
                            format!(
                                "The open folder was removed or renamed:\n{}",
                                path.display()
                            ),
                            Instant::now(),
                        ));
                        self.tx.ctx.request_repaint();
                    }
                }
                Update::Error(message) => {
                    self.loading = false;
                    self.index_progress = None;
                    self.dialog = Some(Dialog::Error(message));
                    self.rebuild();
                }
            }
        }
        if let Some(delay) = self.folders.next_wake() {
            ctx.request_repaint_after(delay);
        }
        if changed {
            if self.filter.active() {
                self.refresh_index_filter();
            }
            self.changed();
        }
    }
    /// A new list of the folder's images from the folder worker.
    fn files_arrived(&mut self, files: crate::model::Files) {
        // The image shown went (the folder watcher can report a deletion
        // before it ends): the one at its place follows.
        if let Some(at) = self
            .current
            .as_ref()
            .filter(|c| !files.contains(c))
            .and_then(|c| self.visible.position_of_path(c))
        {
            self.view_fallback = Some(at);
        }
        // Images came (copied in, restored): the marked page would hide
        // them or show deleted ones again.
        if self.grid_ghosts.is_some() && files.iter().any(|p| !self.files.contains(p)) {
            self.grid_ghosts = None;
        }
        // Images gone from the folder leave this round's count (a new image
        // under a freed name is not seen yet).
        self.round_seen.retain(|p| files.contains(p));
        let first = self.loading;
        self.loading = false;
        // The selections move to the new list first, so the old one is
        // dropped off the UI thread with the list itself.
        let old_selected = self.rekey_selections_to(&files);
        self.retire
            .retire((std::mem::replace(&mut self.files, files), old_selected));
        self.sort_files();
        // Sorted on a worker: the sorted list keeps the view (the round, the
        // history, the grid page) unless this is the folder's first list.
        self.sort_keeps_view = !first;
        if first {
            self.rebuild();
        } else {
            self.refresh_index_filter();
        }
        self.changed();
    }
    /// The selections over `files` (by path; images not in it leave them);
    /// the lists they referred to until now.
    fn rekey_selections_to(&mut self, files: &crate::model::Files) -> Vec<crate::model::Files> {
        let mut old = vec![];
        for selection in [
            &mut self.delete_selection,
            &mut self.tag_selection,
            &mut self.move_selection,
        ] {
            old.extend(selection.rekey(files));
        }
        if let Some((trash, tags)) = &mut self.last_selection {
            old.extend(trash.rekey(files));
            old.extend(tags.rekey(files));
        }
        old
    }
    /// The selections follow the shown list (sorted, an image added or
    /// gone): one bit per image of it.
    fn rekey_selections(&mut self) {
        // While a folder loads its list is empty or partial: the first
        // list that arrives moves them.
        if self.loading || !self.retire.available() {
            return;
        }
        let files = self.files.clone();
        let old = self.rekey_selections_to(&files);
        if !old.is_empty() {
            self.retire.retire(old);
        }
    }
    fn refresh_index_filter(&mut self) {
        self.schedule_view(false);
    }
    fn queue_identity(&mut self, ctx: &egui::Context) {
        if !self.identity_pending
            || self.identity_inflight
            || self.closing
            || self.restoring
            || self.busy
            || self.tag_saving.is_some()
            || !self.persist_allowed
        {
            return;
        }
        let Some(snapshot) = self
            .identity_snapshot
            .as_ref()
            .filter(|s| s.serial == self.folders.identity_serial())
            .cloned()
        else {
            return;
        };
        // Nothing marked and no identity known: a plan would change nothing.
        if self.lib.tracked_marks.iter().next().is_none()
            && !self
                .lib
                .photos
                .values()
                .any(|m| m.favorite || m.elite || m.identity.is_some())
        {
            self.identity_pending = false;
            return;
        }
        if let Some(writer) = &mut self.writer {
            match writer.identify(&mut self.lib, snapshot, self.identity_token) {
                Ok(()) => {
                    self.identity_pending = false;
                    self.identity_inflight = true;
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(100)),
            }
        }
    }
    /// The images the Marked / Selected to move filters allow (both on:
    /// those in both).
    fn filter_paths(&self) -> Option<std::sync::Arc<HashSet<PathBuf>>> {
        if self.filter.trash {
            return Some(std::sync::Arc::new(
                self.delete_selection.iter().cloned().collect(),
            ));
        }
        let marked = || self.marked.iter().cloned().collect::<HashSet<_>>();
        let set = match (self.filter.marked, self.filter.chosen) {
            (false, false) => return None,
            (true, false) => marked(),
            (false, true) => self.move_selection.iter().cloned().collect(),
            (true, true) => marked()
                .into_iter()
                .filter(|p| self.move_selection.contains(p))
                .collect(),
        };
        Some(std::sync::Arc::new(set))
    }
    /// The marks or the grid's Move selection changed: a filter by them
    /// shows the change.
    fn marks_changed(&mut self, marks: bool) {
        if (marks && self.filter.marked) || (!marks && self.filter.chosen) || self.filter.trash {
            self.schedule_view(false);
        }
    }
    fn rebuild(&mut self) {
        // A new folder/filter/list: pages built before it no longer apply.
        self.grid_ghosts = None;
        self.schedule_view(true);
    }
    fn schedule_view(&mut self, reset: bool) {
        self.wheel.reset();
        self.view_pending = true;
        self.view_dirty = true;
        self.view_reset |= reset;
        self.tx.ctx.request_repaint();
    }
    fn poll_view(&mut self, ctx: &egui::Context) {
        if self.pending_open.is_some() {
            return;
        }
        if self.view_dirty {
            if !self.retire.available() {
                return;
            }
            if let Some(old) = self.view_build.take() {
                self.retire.retire(old);
            }
            let mut filter = self.filter.clone();
            filter.allowed = self.filter_paths();
            self.view_build = Some(ViewBuild::new(
                filter,
                self.view_reset,
                self.current.clone(),
                self.view_fallback,
            ));
            self.view_dirty = false;
        }
        let Some(build) = &mut self.view_build else {
            return;
        };
        // Larger slices when this frame had no input; the step ceiling also
        // keeps synthetic/very fast predicates cooperative.
        let (time, steps) = crate::model::view_slice(self.frame_input);
        let deadline = Instant::now() + time;
        let mut done = false;
        for _ in 0..steps {
            done = build.step(&self.files, &self.lib.photos, &self.nav);
            if done || Instant::now() >= deadline {
                break;
            }
        }
        if done && self.retire.available() {
            let built = self.view_build.take().unwrap().finish();
            let before = self.current.clone();
            let was_empty = self.visible.is_empty();
            self.retire.retire((
                std::mem::replace(&mut self.visible, built.visible),
                std::mem::replace(&mut self.nav, built.nav),
            ));
            // The image shown is gone (deleted, moved away).
            let lost = !built.reset
                && self
                    .current
                    .as_ref()
                    .is_some_and(|c| self.visible.position_of_path(c).is_none());
            if std::env::var_os("NOIRVIEW_FRAME_TRACE").is_some() {
                eprintln!(
                    "noirview view ready: visible={}, source={}",
                    self.visible.len(),
                    self.files.len()
                );
            }
            self.current = built.current;
            if self.auto_first.is_some() && self.auto_first == before {
                // Still the image chosen by itself: the list's first.
                self.current = self.visible.path_at(0);
                self.auto_first = self.current.clone();
            } else if was_empty && before.is_none() && self.current.is_some() {
                self.auto_first = self.current.clone();
            } else {
                self.auto_first = None;
            }
            if lost && !self.grid {
                // Random and Shuffle go on with an image not shown yet this
                // round, not the one that happens to be at the deleted one's
                // place in the list.
                let order = if self.slideshow {
                    self.lib.settings.slideshow_order
                } else {
                    self.lib.settings.order
                };
                if matches!(
                    order,
                    crate::model::Order::Random | crate::model::Order::Shuffle
                ) {
                    if let Some(p) = self.nav.next(&self.visible, self.current.as_deref(), order) {
                        self.current = Some(p);
                    }
                }
            }
            self.lib.last_image = self.current.clone();
            self.grid_start = if let Some(g) = &self.grid_ghosts {
                // After a deletion the grid stays on the page the user was on.
                g.start.min(self.visible.len().saturating_sub(1))
            } else if built.reset {
                0
            } else {
                self.grid_start.min(self.visible.len().saturating_sub(1))
            };
            self.view_pending = false;
            self.view_reset = false;
            self.view_fallback = None;
            self.last_slide = Instant::now();
            if !self.loading {
                if let Some((place, direct)) = self.restore_place.take() {
                    self.resume_place(place, direct);
                }
            }
            self.changed();
        } else if !done {
            ctx.request_repaint();
        }
    }
    fn sync_history_limit(&mut self) {
        if self.nav.set_history_limit(self.lib.settings.history_limit)
            && (self.view_build.is_some() || self.view_dirty)
        {
            // A partial view may already have copied the old navigation cursor.
            self.schedule_view(false);
        }
    }
    /// The order browsing follows now: the slideshow's, the grid's page
    /// order in its big image (if chosen), or the single image view's.
    fn browse_order(&self) -> crate::model::Order {
        let s = &self.lib.settings;
        if self.slideshow {
            s.slideshow_order
        } else if self.grid_viewer.is_some() && self.move_grid.is_none() && s.grid_viewer_grid_order
        {
            s.grid_page_order
        } else {
            s.order
        }
    }
    fn navigate(&mut self, next: bool) {
        self.sync_history_limit();
        // The grid's big-image view shows one chosen image, unless it can be
        // browsed (the grid page follows behind it).
        let big = self.grid_viewer.is_some();
        if self.visible.is_empty() || self.busy || self.view_pending || (big && !self.big_browse())
        {
            return;
        }
        let order = self.browse_order();
        // An image shown some other way (Go to, the grid, recently viewed):
        // browsing goes on from it.
        if let Some(c) = &self.current {
            self.nav.jump(&self.visible, c);
        }
        let path = if next {
            self.nav.next(&self.visible, self.current.as_deref(), order)
        } else {
            self.nav
                .previous(&self.visible, self.current.as_deref(), order)
        };
        if let Some(p) = path {
            self.current = Some(p.clone());
            self.lib.last_image = Some(p.clone());
            // Counted when browsed to, not when drawn: fast wheel browsing
            // can pass several images within one frame.
            self.count_round(&p);
            if big {
                self.grid_viewer = Some(p.clone());
                self.grid_ghosts = None;
            }
            if self.grid {
                let i = self.visible.position_of_path(&p).unwrap_or(0);
                let count = self.grid_count();
                self.grid_start = i / count * count;
            }
            if !self.tag_locked || !self.lib.settings.keep_selected_tags {
                self.selected_tags.clear();
            }
            self.panel = if self.tag_locked {
                Panel::Tags
            } else {
                Panel::None
            };
            self.last_slide = Instant::now();
            self.changed();
        }
    }
    /// Keeps the grid page as it is when a deletion starts. The open folder's
    /// watcher may report the removed files before the deletion itself
    /// finishes; without this the page would already have closed the gaps and
    /// the deleted tiles would vanish instead of staying marked.
    fn freeze_grid_page(&mut self, paths: &[PathBuf]) {
        if !self.grid {
            return;
        }
        let count = self.shown_count();
        if self
            .grid_ghosts
            .as_ref()
            .is_none_or(|g| g.count != count || g.start != self.grid_start)
        {
            self.grid_ghosts = Some(GridGhosts {
                page: self.ghost_page(),
                deleted: HashSet::new(),
                textures: HashMap::new(),
                start: self.grid_start,
                count,
                above: Vec::new(),
                below: Vec::new(),
                setting: self.page_size_setting(),
            });
        }
        let keys: Vec<_> = paths
            .iter()
            .map(|p| (p.clone(), self.images.key(p.clone(), true)))
            .collect();
        let textures: Vec<_> = keys
            .into_iter()
            .filter_map(|(p, key)| Some((p, self.images.texture(&key)?)))
            .collect();
        if let Some(g) = &mut self.grid_ghosts {
            for (p, texture) in textures {
                if g.page.contains(&p) {
                    g.textures.entry(p).or_insert(texture);
                }
            }
        }
    }
    fn remove_from_view(&mut self, paths: &[PathBuf]) {
        let old_index = self
            .current
            .as_ref()
            .and_then(|p| self.visible.position_of_path(p))
            .unwrap_or(0);
        let removed: HashSet<_> = paths.iter().collect();
        if self.grid {
            let count = self.shown_count();
            let start = self.grid_start;
            let ghosts = self
                .grid_ghosts
                .take()
                .filter(|g| g.count == count && g.start == start);
            let (page, start, mut deleted, mut textures, above, below) = match ghosts {
                Some(g) => (g.page, g.start, g.deleted, g.textures, g.above, g.below),
                None => (
                    self.ghost_page(),
                    self.grid_start,
                    HashSet::new(),
                    HashMap::new(),
                    Vec::new(),
                    Vec::new(),
                ),
            };
            for p in page.iter().filter(|p| removed.contains(p)) {
                deleted.insert(p.clone());
                let key = self.images.key(p.clone(), true);
                if let Some(texture) = self.images.texture(&key) {
                    textures.insert(p.clone(), texture);
                }
            }
            if !deleted.is_empty() {
                self.grid_ghosts = Some(GridGhosts {
                    page,
                    deleted,
                    textures,
                    start,
                    count,
                    above,
                    below,
                    setting: self.page_size_setting(),
                });
            }
        }
        if self
            .grid_viewer
            .as_ref()
            .is_some_and(|p| removed.contains(p))
        {
            self.grid_viewer = None;
        }
        self.files.retain(|p| !removed.contains(p));
        // A new image may come under a freed name: it is not seen yet.
        self.round_seen.retain(|p| !removed.contains(p));
        self.delete_selection.retain(|p| !removed.contains(p));
        self.tag_selection.retain(|p| !removed.contains(p));
        self.move_selection.retain(|p| !removed.contains(p));
        self.marked.retain(|p| !removed.contains(p));
        if self.files.is_empty() {
            // Every image deleted or moved: nothing left to go back to.
            self.forget_place();
        }
        self.view_fallback = Some(old_index);
        // Not rebuild(): the deleted tiles of this page stay visible; and
        // not a reset: the Shuffle round and the history go on.
        self.schedule_view(false);
        self.changed();
    }
    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::State(Notice::Identified(result, token)) => {
                    self.identity_inflight = false;
                    if self.closing || self.restoring || token != self.identity_token {
                        continue;
                    }
                    if self.busy || self.tag_saving.is_some() {
                        self.identity_pending = true;
                        self.identity_token = self.identity_token.wrapping_add(1);
                        continue;
                    }
                    match result {
                        Ok(plan) if plan.snapshot.serial == self.folders.identity_serial() => {
                            let changed = !plan.photos.is_empty() || !plan.marks.is_empty();
                            match plan.apply(&mut self.lib) {
                                Ok(count) => {
                                    if changed {
                                        self.changed();
                                        self.refresh_index_filter();
                                    }
                                    if count > 0 {
                                        self.notify(format!(
                                            "Preserved marks for {count} relocated image(s)"
                                        ));
                                    }
                                }
                                Err(()) => {
                                    self.identity_pending = true;
                                    self.identity_token = self.identity_token.wrapping_add(1);
                                    ctx.request_repaint();
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(error) => {
                            self.notify(format!("File identity check unavailable: {error}"))
                        }
                    }
                }
                Event::ThumbnailCacheFlushed => {
                    self.close_allowed = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Event::CopyImage(result) => match result {
                    Ok(image) => {
                        ctx.copy_image(image);
                        self.notify("Image copied");
                    }
                    Err(e) => self.notify(format!("Copy image failed: {e}")),
                },
                Event::ThumbnailCacheCleared(result) => match result {
                    Ok(()) => {
                        // Memory too: the next page is prepared from the
                        // source files, and the background pass starts over.
                        self.images.forget_small();
                        self.grid_timer = None;
                        self.pregen_key = None;
                        // Made again at the size set.
                        let side = self.lib.settings.thumbnail_side();
                        self.lib.settings.thumbnail_sizes_made = vec![side];
                        self.lib.settings.thumbnails_kept_at = 0;
                        self.changed();
                        self.notify("Thumbnail cache cleared (disk and memory)");
                    }
                    Err(error) => self.notify(format!("Cannot clear thumbnail cache: {error}")),
                },
                Event::Open(p) => self.open(p),
                Event::Destination(p) => {
                    self.lib.settings.destination = p;
                    if let Some(Dialog::Move(plan)) = &mut self.dialog {
                        plan.replan(&self.lib.settings.destination);
                    }
                    self.changed();
                }
                Event::Tracks(p) => {
                    self.lib.settings.music.extend(p);
                    self.changed();
                }
                Event::Model(p) => {
                    self.lib.settings.model_path = p;
                    self.images.invalidate();
                    self.changed();
                }
                Event::Runtime(p) => {
                    self.lib.settings.ort_library = p;
                    self.images.invalidate();
                    self.changed();
                    self.notify("Restart NoirView after changing the ONNX Runtime library");
                }
                Event::ExtraBackup(p) => {
                    self.lib.settings.backup_extra = p;
                    self.changed();
                }
                Event::DialogPlace(kind, place) => {
                    if self.lib.settings.dialog_places.get(&kind) != Some(&place) {
                        self.lib.settings.dialog_places.insert(kind, place);
                        self.changed();
                    }
                }
                Event::FavoriteFolder(path) => {
                    let favorites = &mut self.lib.settings.favorite_folders;
                    match self.favorite_pick.take().filter(|i| *i < favorites.len()) {
                        Some(i) => favorites[i].path = path,
                        None if favorites.iter().any(|f| f.path == path) => {}
                        None => favorites.push(crate::model::FavoriteFolder {
                            name: String::new(),
                            path,
                        }),
                    }
                    self.changed();
                }
                Event::ThumbnailCacheDir(p) => {
                    self.lib.settings.thumbnail_cache_dir = p;
                    self.changed();
                    self.notify("Restart NoirView to use the new thumbnail cache folder");
                }
                Event::FirstViewFolder(path) => {
                    let s = &mut self.lib.settings;
                    if !s.first_view_folders.contains(&path) {
                        s.first_view_folders.push(path);
                        s.first_views_selected = true;
                        self.changed();
                    }
                }
                Event::WatchFolder(path) => {
                    let s = &mut self.lib.settings;
                    if !s.watched_folders.iter().any(|f| f.path == path) {
                        s.watched_folders.push(crate::model::WatchedFolder {
                            path,
                            subfolders: true,
                            ..Default::default()
                        });
                        self.changed();
                    }
                }
                Event::UsnStatus(state, version) => {
                    self.usn.state = Some(state.clone());
                    self.usn.version = version.clone();
                    self.usn.busy = false;
                    self.usn.checked = Some(Instant::now());
                    // At start: a stopped or other-version service is
                    // installed again (starts it; one administrator prompt).
                    if self.usn.auto_asked && !self.usn.auto_done {
                        self.usn.auto_done = true;
                        let other = version
                            .as_deref()
                            .is_some_and(|v| v != env!("CARGO_PKG_VERSION"));
                        // Not installed, stopped, silent or of another version:
                        // installed (again) and started.
                        let why = match state {
                            crate::usn::State::NotInstalled => Some("not installed"),
                            crate::usn::State::Stopped => Some("not running"),
                            crate::usn::State::Running if version.is_none() => {
                                Some("not answering")
                            }
                            crate::usn::State::Running if other => Some("of another version"),
                            _ => None,
                        };
                        self.log_line(&format!(
                            "usn autostart: {state:?}, version {version:?}, {}",
                            why.unwrap_or("nothing to do")
                        ));
                        if let (Some(why), true) = (why, self.lib.settings.usn_autostart) {
                            self.center_notice = Some((
                                format!("Starting the change journal service ({why})…"),
                                Instant::now(),
                            ));
                            self.usn_action("usn_install");
                            self.usn.message =
                                Some(format!("At start: the service was {why}; installing it…"));
                        }
                    }
                }
                Event::UsnDone(message) => {
                    self.usn.message = Some(message);
                    self.usn.busy = false;
                    self.usn_refresh();
                }
                Event::WatchOwner(lock) => {
                    self.watch.refused = lock.is_none();
                    self.watch.lock = lock;
                    self.watch.background = crate::watch::control::dir()
                        .and_then(|d| crate::watch::control::read_status(&d))
                        .filter(|s| s.owner == "background");
                }
                Event::RestoreChoice(p) => self.dialog = Some(Dialog::Restore(p)),
                Event::KeywordsRead {
                    request,
                    path,
                    result,
                } => {
                    if request != self.keyword_request
                        || self.keyword_loading.as_ref() != Some(&path)
                    {
                        continue;
                    }
                    self.keyword_loading = None;
                    match result {
                        Ok(tags) => {
                            self.keyword_editor =
                                Some((path, tags.into_iter().collect::<Vec<_>>().join("\n")))
                        }
                        Err(message) => self.dialog = Some(Dialog::Error(message)),
                    }
                }
                Event::TagProgress => {
                    let now = self.tag_done();
                    if let Some((done, _)) = &mut self.tag_saving {
                        *done = now;
                    }
                }
                Event::TagSkipped(paths) => {
                    let n = paths.len();
                    for p in &paths {
                        self.release_tag_path(p);
                    }
                    self.tag_job_done(n);
                    self.notify(format!(
                        "Keyword saving cancelled: {n} image(s) left as they were"
                    ));
                }
                Event::Tagged(results) => {
                    self.tag_job_done(results.len());
                    let mut count = 0;
                    let mut errors = vec![];
                    for (p, r) in results {
                        self.release_tag_path(&p);
                        match r {
                            Ok(tags) => {
                                self.lib.learn_tags(&tags);
                                self.lib.rebind_file(&p);
                                self.lib.photos.set_keywords(p, tags.into());
                                count += 1;
                            }
                            Err(e) => errors.push(e),
                        }
                    }
                    self.changed();
                    if errors.is_empty() {
                        self.notify(format!("Keywords saved to {count} image(s)"));
                    } else {
                        self.dialog = Some(Dialog::Error(errors.join("\n")));
                    }
                    if self.filter.active() {
                        // Not rebuild(): the grid page, the Shuffle round
                        // and the history stay; only the matches change.
                        self.refresh_index_filter();
                    }
                }
                Event::Deleted(done, errors) => {
                    self.busy = false;
                    if !done.is_empty() {
                        // Restore deleted brings these back, with their marks.
                        self.lib.last_deletion = Some(crate::model::Deletion {
                            at: self.deleting_since,
                            items: done
                                .iter()
                                .map(|p| (p.clone(), self.lib.photos.get(p).cloned()))
                                .collect(),
                        });
                    }
                    for p in &done {
                        self.lib.photos.remove(p);
                    }
                    self.remove_from_view(&done);
                    for p in &done {
                        self.delete_selection.remove(p);
                    }
                    if self.trash_grid() {
                        // Back to the image view; marking goes on with the
                        // marks left (if any).
                        self.exit_move_grid();
                    }
                    if self.delete_marking && self.delete_selection.is_empty() && !self.grid {
                        self.delete_marking = false;
                    }
                    self.notify(format!("Moved {} image(s) to Recycle Bin", done.len()));
                    if !errors.is_empty() {
                        self.dialog = Some(Dialog::Error(errors.join("\n")));
                    }
                }
                Event::Restored(done, errors) => {
                    self.busy = false;
                    self.restored(done, errors);
                }
                Event::Moved(report) => {
                    self.busy = false;
                    self.move_control = None;
                    // The move's paths without Windows' `\\?\` (the destination
                    // made canonical): the marks stay with the paths the
                    // folders' listings have.
                    let moved: Vec<(PathBuf, PathBuf)> = report
                        .moved
                        .iter()
                        .map(|(a, b)| (crate::model::plain_path(a), crate::model::plain_path(b)))
                        .collect();
                    for (a, b) in &moved {
                        if let Some(mut meta) = self.lib.photos.remove(a) {
                            meta.identity = None;
                            self.lib.photos.insert(b.clone(), meta);
                        }
                    }
                    let paths: Vec<_> = moved.iter().map(|i| i.0.clone()).collect();
                    self.remove_from_view(&paths);
                    // Moved images leave the page at once (no "deleted" tiles: the
                    // folder watcher may already have dropped some of them).
                    self.grid_ghosts = None;
                    let to = report
                        .moved
                        .first()
                        .and_then(|(_, b)| b.parent())
                        .map(|p| format!(" to {}", shown_path(p)))
                        .unwrap_or_default();
                    let stopped = if report.stopped > 0 {
                        format!("; stopped: {} left where they were", report.stopped)
                    } else {
                        String::new()
                    };
                    let back = if report.undo { " back" } else { "" };
                    self.notify(format!(
                        "Moved {} image(s){back}{to}; skipped {}{stopped}",
                        paths.len(),
                        report.skipped
                    ));
                    if self.move_history.is_some() {
                        self.open_move_history();
                        // Every move undone: nothing left to show.
                        if self.move_history.as_ref().is_some_and(Vec::is_empty) {
                            self.move_history = None;
                        }
                    }
                    if !report.conflict.is_empty() {
                        self.dialog = Some(Dialog::Conflict(report.conflict));
                    } else if let Some(e) = report.error {
                        self.dialog = Some(Dialog::Error(e));
                    }
                }
                Event::State(Notice::Saved(result, flushing)) => match result {
                    Ok(()) if flushing && self.closing => {
                        self.finish_close(ctx);
                    }
                    Ok(()) => {}
                    Err(e) => {
                        self.dirty = true;
                        if flushing {
                            self.closing = false;
                            self.dialog =
                                Some(Dialog::Error(format!("Cannot save before closing: {e}")));
                        } else {
                            self.notify(format!("Cannot save settings: {e}"));
                        }
                    }
                },
                Event::State(Notice::BackedUp(result, slot)) => {
                    self.backup_busy = false;
                    match result {
                        Ok(p) => {
                            if let Some(slot) = slot {
                                self.lib.last_backup_slot = Some(slot);
                                self.changed();
                            }
                            self.notify(format!("Backup saved · {}", p.display()));
                            if self.closing {
                                self.flush_before_close(ctx);
                            }
                        }
                        Err(e) => {
                            self.closing = false;
                            self.next_backup_attempt = Instant::now() + Duration::from_secs(300);
                            self.dirty = true;
                            self.dialog = Some(Dialog::Error(e));
                        }
                    }
                }
                Event::State(Notice::Restored(r)) => {
                    self.busy = false;
                    self.restoring = false;
                    match r {
                        Ok(lib) => {
                            self.identity_token = self.identity_token.wrapping_add(1);
                            self.identity_snapshot = None;
                            self.identity_pending = false;
                            self.lib = *lib;
                            self.lib.settings.initialize_after_load();
                            self.lib.photos.plain_keys();
                            self.tag_picker = crate::tags::TagPicker::default();
                            self.filter_picker = crate::tags::TagPicker::all();
                            self.selected_tags.clear();
                            self.persist_allowed = true;
                            self.images.invalidate();
                            let library = self.library_to_reopen();
                            if !library.is_empty() {
                                self.open_library(library, self.lib.last_image.clone(), false);
                            } else if let Some(folder) = self.lib.last_folder.clone() {
                                self.open(folder);
                            }
                            self.notify("Backup restored");
                            self.changed();
                        }
                        Err(e) => {
                            self.dirty = self.persist_allowed;
                            let database = self
                                .store
                                .as_ref()
                                .and_then(|s| s.path.parent())
                                .map(|p| p.join("keyword-index.sqlite3"));
                            if let Some(roots) = self.library.clone() {
                                self.folders.start_library(roots, database, false);
                            } else if let Some(folder) = self.folder.clone() {
                                self.folders.start(
                                    folder,
                                    self.lib.settings.recursive,
                                    database,
                                    false,
                                );
                            }
                            self.dialog = Some(Dialog::Error(e));
                        }
                    }
                }
                Event::State(Notice::Cleaned(result)) => {
                    self.dialog = Some(match result {
                        Ok(done) => Dialog::Report(
                            "Library cleaned up",
                            format!(
                                "The library now keeps marks (Favorite, Elite) and file identities only. \
                                 Keywords stay in the images and the keyword index, so filters and keyword \
                                 lists work as before.\n\nRemoved: {} keyword copies and {} records of \
                                 images without marks.\n\nA backup from just before (with the keyword \
                                 copies) was written first:\n{}",
                                done.keywords,
                                done.rows,
                                crate::model::shown_path(&done.backup)
                            ),
                        ),
                        Err(e) => Dialog::Error(format!(
                            "The library's keyword copies were not removed: {e}"
                        )),
                    });
                }
                Event::IndexChecked(result) => {
                    self.dialog = Some(match result {
                        Ok(text) => Dialog::Report("Keyword index check", text),
                        Err(e) => Dialog::Error(format!("Keyword index check failed: {e}")),
                    });
                }
                Event::Sorted(request, files) => {
                    if request == self.sort_request && files.len() == self.files.len() {
                        self.files = files;
                        if self.sort_keeps_view {
                            self.refresh_index_filter();
                        } else {
                            self.rebuild();
                        }
                    }
                }
                Event::Recovered(r) => {
                    self.busy = false;
                    match r {
                        Ok(moved) => {
                            for (a, b) in &moved {
                                if let Some(mut m) = self.lib.photos.remove(a) {
                                    m.identity = None;
                                    self.lib.photos.insert(b.clone(), m);
                                }
                            }
                            let paths: Vec<_> = moved.into_iter().map(|i| i.0).collect();
                            self.remove_from_view(&paths);
                            self.notify(format!("Recovered {} move(s)", paths.len()));
                        }
                        Err(e) => self.dialog = Some(Dialog::Error(e)),
                    }
                }
            }
        }
    }
    fn edit_keywords(&mut self, path: PathBuf) {
        if self.view_pending || self.keywords_pending(std::iter::once(path.as_path())) {
            return;
        }
        self.keyword_request += 1;
        let request = self.keyword_request;
        self.keyword_loading = Some(path.clone());
        self.keyword_editor = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = metadata::read(&path).map_err(|e| format!("{}: {e:#}", path.display()));
            let _ = tx.send(Event::KeywordsRead {
                request,
                path,
                result,
            });
        });
    }
    /// Saving keywords leaves NoirView free to use; restoring the library
    /// waits for it. True (and said) when that work must wait.
    fn wait_for_keywords(&mut self) -> bool {
        if self.tag_saving.is_some() {
            self.notify("Wait until the keywords are saved");
            return true;
        }
        false
    }
    /// Deleting, moving or editing an image whose keywords are still being
    /// saved waits for that save. True (and said) when it must wait.
    fn keywords_pending<'a>(&mut self, mut paths: impl Iterator<Item = &'a Path>) -> bool {
        if !self.tag_pending.is_empty() && paths.any(|p| self.tag_pending.contains_key(p)) {
            self.notify("Wait until the keywords of these images are saved");
            return true;
        }
        false
    }
    /// After a keyword save is queued: the palette closes unless kept, and
    /// the grid's tag selection starts empty.
    fn close_tagging(&mut self) {
        let keep = self.grid && self.tag_mode && self.lib.settings.grid_keep_tag_mode;
        if !self.tag_locked && !keep {
            self.panel = Panel::None;
        }
        self.tag_selection.clear();
    }
    /// A close request: waits for work that must not be cut short, and
    /// closes by itself once the keywords queued are saved.
    fn handle_close(&mut self, ctx: &egui::Context) {
        self.keep_tag_progress(false);
        // Saved, or paused between two files (the rest goes on at the next
        // start): the close asked for goes ahead.
        if self.close_when_saved && (self.tag_saving.is_none() || self.tag_control.idle()) {
            self.close_when_saved = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if self.close_when_saved {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.close_allowed {
            if self.tag_saving.is_some() && self.tag_control.idle() {
                // Exactly where the paused saves go on next time.
                self.keep_tag_progress(true);
            }
            if self.busy || self.backup_busy || self.closing {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.notify("Wait for the current operation to finish before closing");
            } else if self.tag_saving.is_some() && !self.tag_control.idle() {
                // A file is never left half written: closing follows the
                // saves, or a pause.
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.close_when_saved = true;
                self.close_notice_hidden = false;
            } else if self.lib.settings.backup_exit && self.persist_allowed && self.writer.is_some()
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.closing = true;
                self.backup(None);
                if !self.backup_busy {
                    self.closing = false;
                }
            } else {
                self.flush_before_close(ctx);
                if !self.close_allowed {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
            }
        }
    }
    /// The keyword writer, started on first use.
    fn tag_writer(&mut self) -> &std::sync::mpsc::Sender<TagJob> {
        let tx = self.tx.clone();
        let control = self.tag_control.clone();
        self.tag_jobs.get_or_insert_with(|| {
            let (jobs, rx) = std::sync::mpsc::channel::<TagJob>();
            std::thread::spawn(move || {
                for job in rx {
                    let mut reported = Instant::now();
                    let (mut results, mut skipped) = (vec![], vec![]);
                    let cancelled = || control.cancel.load(Ordering::SeqCst) > job.epoch;
                    for (p, tags) in job.entries {
                        // Marked as writing before pause is looked at, so a
                        // close never finds it idle just as a write begins.
                        loop {
                            control.writing.store(true, Ordering::SeqCst);
                            if cancelled() || !control.paused.load(Ordering::SeqCst) {
                                break;
                            }
                            control.writing.store(false, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        if cancelled() {
                            control.processed.fetch_add(1, Ordering::SeqCst);
                            control.writing.store(false, Ordering::SeqCst);
                            skipped.push(p);
                            continue;
                        }
                        let r = (|| -> anyhow::Result<_> {
                            let tags = if job.replacing {
                                tags
                            } else {
                                let mut current = metadata::read(&p)?;
                                current.extend(tags);
                                current
                            };
                            let kept: Vec<_> =
                                job.caches.iter().map(|c| c.before_rewrite(&p)).collect();
                            metadata::write(&p, &tags)?;
                            // Only the keywords changed: the thumbnails and
                            // first views made of it stay.
                            for (cache, before) in job.caches.iter().zip(kept) {
                                cache.after_rewrite(before);
                            }
                            Ok(tags)
                        })()
                        .map_err(|e| format!("{}: {e:#}", p.display()));
                        control.processed.fetch_add(1, Ordering::SeqCst);
                        control.writing.store(false, Ordering::SeqCst);
                        results.push((p, r));
                        if reported.elapsed() >= Duration::from_millis(100) {
                            reported = Instant::now();
                            let _ = tx.send(Event::TagProgress);
                        }
                    }
                    if !results.is_empty() {
                        let _ = tx.send(Event::Tagged(results));
                    }
                    if !skipped.is_empty() {
                        let _ = tx.send(Event::TagSkipped(skipped));
                    }
                }
            });
            jobs
        })
    }
    /// A path of a save written or skipped: its folder may read it again.
    fn release_tag_path(&mut self, p: &Path) {
        self.folders.finish_write(p);
        if let Some(n) = self.tag_pending.get_mut(p) {
            *n -= 1;
            if *n == 0 {
                self.tag_pending.remove(p);
            }
        }
    }
    /// `n` more images of the queued saves are done; the last one ends the
    /// saving (and its files on disk).
    fn tag_job_done(&mut self, n: usize) {
        self.tag_completed += n;
        self.tag_saving = match self.tag_saving {
            Some((_, total)) if self.tag_completed < total => Some((self.tag_completed, total)),
            _ => {
                self.tag_completed = 0;
                self.tag_control.paused.store(false, Ordering::SeqCst);
                self.close_notice_hidden = false;
                self.clear_tag_queue();
                None
            }
        };
    }
    /// Images of the queued saves done so far.
    fn tag_done(&self) -> usize {
        let total = self.tag_saving.map_or(0, |(_, total)| total) as u64;
        let since = (self.tag_control.processed.load(Ordering::SeqCst))
            .saturating_sub(self.tag_queue_start);
        (self.tag_queue_base as u64 + since).min(total) as usize
    }
    /// Queues a keyword save after those under way; `keep`: on disk too.
    fn queue_tag_job(
        &mut self,
        entries: Vec<(PathBuf, BTreeSet<String>)>,
        replacing: bool,
        keep: bool,
    ) {
        for (path, _) in &entries {
            self.folders.begin_write(path);
            *self.tag_pending.entry(path.clone()).or_default() += 1;
        }
        self.tag_saving = Some(match self.tag_saving {
            Some((done, total)) => (done, total + entries.len()),
            None => {
                self.tag_completed = 0;
                self.tag_queue_base = 0;
                self.tag_queue_start = self.tag_enqueued;
                (0, entries.len())
            }
        });
        self.tag_enqueued += entries.len() as u64;
        let job = TagJob {
            entries,
            replacing,
            epoch: self.tag_control.cancel.load(Ordering::SeqCst),
            caches: vec![
                self.images.disk_cache.clone(),
                self.images.proxy_cache.clone(),
            ],
        };
        if keep {
            self.append_tag_queue(&job);
        }
        if self.tag_writer().send(job).is_err() {
            self.notify("Keywords could not be saved: the keyword writer stopped");
        }
    }
    fn append_tag_queue(&mut self, job: &TagJob) {
        let Some(dir) = &self.tag_queue_dir else {
            return;
        };
        let Ok(mut line) = serde_json::to_string(job) else {
            return;
        };
        line.push('\n');
        use std::io::Write as _;
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(TAG_QUEUE_FILE))
            .and_then(|mut f| f.write_all(line.as_bytes()));
        if let Err(e) = written {
            self.log_line(&format!("Keyword queue not kept on disk: {e}"));
        }
    }
    /// Writes how far the queued saves are (`now`: at once, else at most once
    /// a second), so a restart skips what was already written.
    fn keep_tag_progress(&mut self, now: bool) {
        let Some(dir) = &self.tag_queue_dir else {
            return;
        };
        if self.tag_saving.is_none() {
            return;
        }
        let done = self.tag_done();
        if done == self.tag_queue_saved.0
            || (!now && self.tag_queue_saved.1.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        let _ = std::fs::write(dir.join(TAG_QUEUE_DONE), done.to_string());
        self.tag_queue_saved = (done, Instant::now());
    }
    fn clear_tag_queue(&mut self) {
        self.tag_queue_saved = (0, Instant::now());
        if let Some(dir) = &self.tag_queue_dir {
            let _ = std::fs::remove_file(dir.join(TAG_QUEUE_FILE));
            let _ = std::fs::remove_file(dir.join(TAG_QUEUE_DONE));
        }
    }
    /// Saves left unwritten when NoirView last closed (paused, or cut off)
    /// go on.
    fn resume_tag_queue(&mut self) {
        let Some(dir) = self.tag_queue_dir.clone() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(dir.join(TAG_QUEUE_FILE)) else {
            return;
        };
        let done: usize = std::fs::read_to_string(dir.join(TAG_QUEUE_DONE))
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0);
        let mut skip = done;
        let mut jobs = vec![];
        // A line cut off by a power failure ends the list.
        for line in text.lines() {
            let Ok(mut job) = serde_json::from_str::<TagJob>(line) else {
                break;
            };
            let gone = skip.min(job.entries.len());
            job.entries.drain(..gone);
            skip -= gone;
            if !job.entries.is_empty() {
                jobs.push(job);
            }
        }
        let n: usize = jobs.iter().map(|j| j.entries.len()).sum();
        if n == 0 {
            self.clear_tag_queue();
            return;
        }
        // The files stay as they are: the count goes on from where it was.
        let written = done - skip;
        for job in jobs {
            self.queue_tag_job(job.entries, job.replacing, false);
        }
        self.tag_queue_base = written;
        self.tag_completed = written;
        self.tag_saving = Some((written, written + n));
        self.tag_queue_saved = (written, Instant::now());
        self.notify(format!(
            "Saving the keywords left unsaved last time: {n} of {} image(s)",
            written + n
        ));
    }
    fn pause_tag_saving(&mut self, pause: bool) {
        self.tag_control.paused.store(pause, Ordering::SeqCst);
        if pause {
            self.keep_tag_progress(true);
        }
    }
    fn cancel_tag_saving(&mut self) {
        self.tag_control.cancel.fetch_add(1, Ordering::SeqCst);
        self.tag_control.paused.store(false, Ordering::SeqCst);
        self.close_when_saved = false;
    }
    /// The keyword-saving note's text (None: nothing being saved).
    fn save_note_text(&self) -> Option<String> {
        let (_, total) = self.tag_saving?;
        let done = self.tag_done();
        Some(if self.tag_control.paused.load(Ordering::SeqCst) {
            format!("Keyword saving paused {done} / {total}")
        } else {
            format!("Saving keywords {done} / {total}…")
        })
    }
    /// While keywords are saved: a note that can be moved (where it is
    /// kept), with pause and cancel buttons.
    fn draw_save_note(&mut self, ctx: &egui::Context) {
        let preview = self.save_note_preview && self.settings;
        let Some(text) = self
            .save_note_text()
            .or_else(|| preview.then(|| "Saving keywords 0 / 0…".to_owned()))
        else {
            return;
        };
        ctx.request_repaint_after(Duration::from_millis(250));
        let s = &self.lib.settings;
        let size = s.save_note_size.clamp(8., 48.);
        let opacity = s.save_note_opacity.clamp(0.1, 1.);
        // Above the bottom bar's buttons at first.
        let start = s
            .save_note_pos
            .map(|v| Pos2::new(v[0], v[1]))
            .unwrap_or_else(|| {
                Pos2::new(
                    ctx.screen_rect().left() + 20.,
                    ctx.screen_rect().bottom() - 140. - size * 2.,
                )
            });
        let paused = self.tag_control.paused.load(Ordering::SeqCst);
        let (mut pause, mut cancel) = (false, false);
        let area = note_area(
            ctx,
            Id::new(("save_note", self.note_layout)),
            start,
            self.note_dragged == Some(0),
        )
        .show(ctx, |ui| {
                let fill = ui.visuals().window_fill;
                egui::Frame::popup(ui.style())
                    .fill(fill.gamma_multiply(opacity))
                    .multiply_with_opacity(opacity)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if !paused {
                                ui.add(egui::Spinner::new().size(size));
                            }
                            ui.label(RichText::new(text).size(size));
                            let hint = if paused {
                                "Go on saving keywords"
                            } else {
                                "Pause saving keywords: NoirView can then be closed at once, and the rest is saved when it next starts"
                            };
                            let icon = if paused { NoteIcon::Play } else { NoteIcon::Pause };
                            pause = note_button(ui, size, icon).on_hover_text(hint).clicked();
                            cancel = note_button(ui, size, NoteIcon::Stop)
                                .on_hover_text("Cancel saving: the images not saved yet keep their keywords as they are")
                                .clicked();
                        });
                    });
            });
        if self.tag_saving.is_some() {
            if pause {
                self.pause_tag_saving(!paused);
            }
            if cancel {
                self.cancel_tag_saving();
            }
        }
        let p = area.response.rect.min;
        self.note_dragged = (area.response.dragged())
            .then_some(0)
            .or(self.note_dragged.filter(|w| *w != 0));
        if area.response.drag_stopped() && self.lib.settings.save_note_pos != Some([p.x, p.y]) {
            self.lib.settings.save_note_pos = Some([p.x, p.y]);
            self.dirty = true;
        }
    }
    /// Closing waits for the keywords: a notice (it can be moved or put
    /// away), with Close now (pauses; the rest is saved at the next start).
    fn draw_close_notice(&mut self, ctx: &egui::Context) {
        if !self.close_when_saved || self.close_notice_hidden {
            return;
        }
        let Some((_, total)) = self.tag_saving else {
            return;
        };
        let done = self.tag_done();
        let s = &self.lib.settings;
        let size = s.save_note_size.clamp(8., 48.);
        let opacity = s.save_note_opacity.clamp(0.1, 1.);
        let screen = ctx.screen_rect();
        let start = s
            .close_note_pos
            .map(|v| Pos2::new(v[0], v[1]))
            .unwrap_or_else(|| screen.center() - Vec2::new(size * 14., size * 3.));
        let (mut now, mut keep_open, mut hide) = (false, false, false);
        let area = note_area(
            ctx,
            Id::new(("close_notice", self.note_layout)),
            start,
            self.note_dragged == Some(1),
        )
        .show(ctx, |ui| {
                let fill = ui.visuals().window_fill;
                egui::Frame::popup(ui.style())
                    .fill(fill.gamma_multiply(opacity))
                    .multiply_with_opacity(opacity)
                    .inner_margin(size * 0.8)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("NoirView closes when the keywords are saved")
                                    .size(size * 1.15)
                                    .strong(),
                            );
                            hide = note_button(ui, size, NoteIcon::Cross)
                                .on_hover_text("Put this notice away (NoirView still closes when the keywords are saved)")
                                .clicked();
                        });
                        ui.label(RichText::new(format!("{done} / {total} images saved")).size(size));
                        ui.add_space(size * 0.4);
                        ui.horizontal(|ui| {
                            now = ui
                                .button(RichText::new("Close now").size(size))
                                .on_hover_text("Pauses after the image being written; the rest is saved when NoirView next starts")
                                .clicked();
                            keep_open = ui
                                .button(RichText::new("Keep NoirView open").size(size))
                                .clicked();
                        });
                    });
            });
        if now {
            self.pause_tag_saving(true);
        }
        if keep_open {
            self.close_when_saved = false;
        }
        if hide {
            self.close_notice_hidden = true;
        }
        let p = area.response.rect.min;
        self.note_dragged = (area.response.dragged())
            .then_some(1)
            .or(self.note_dragged.filter(|w| *w != 1));
        if area.response.drag_stopped() && self.lib.settings.close_note_pos != Some([p.x, p.y]) {
            self.lib.settings.close_note_pos = Some([p.x, p.y]);
            self.dirty = true;
        }
    }
    /// The bottom-left note of work under way, and whether keyword reading
    /// can be stopped from it.
    fn busy_status(&self, ctx: &egui::Context) -> Option<(String, bool)> {
        let indexing = self.index_progress.filter(|_| {
            let shown_at = self.index_since + INDEX_SHOWN_AFTER;
            let now = Instant::now();
            if now < shown_at {
                ctx.request_repaint_after(shown_at - now);
            }
            self.loading || now >= shown_at
        });
        let progress = |text: &str| match indexing {
            Some(p) => format!("{text} {} / {} · {} cached", p.done, p.total, p.cached),
            None => text.to_owned(),
        };
        let text = if self.backup_busy {
            "Saving backup…".to_owned()
        } else if self.loading {
            progress("Reading folder…")
        } else if self.view_pending {
            "Updating view…".to_owned()
        } else if let Some(c) = &self.move_control {
            let (done, total) = (
                c.done.load(Ordering::SeqCst),
                c.total.load(Ordering::SeqCst),
            );
            if c.stop.load(Ordering::SeqCst) {
                format!("Stopping the move {done} / {total}…")
            } else if c.paused.load(Ordering::SeqCst) {
                format!("Move paused {done} / {total}")
            } else {
                format!("Moving {done} / {total}…")
            }
        } else if self.busy {
            self.busy_what.to_owned()
        } else if indexing.is_some() && self.tag_saving.is_none() {
            // While saving, the saved files read again: the save's own note.
            progress("Indexing keywords…")
        } else {
            return None;
        };
        let stoppable = self.loading
            || (indexing.is_some()
                && self.tag_saving.is_none()
                && !self.busy
                && !self.backup_busy
                && !self.view_pending);
        Some((text, stoppable))
    }
    fn save_tags(&mut self, replace: Option<(PathBuf, BTreeSet<String>)>) {
        if self.busy || self.view_pending {
            return;
        }
        let replacing = replace.is_some();
        let entries = if let Some(e) = replace {
            vec![e]
        } else {
            let paths: Vec<_> = if self.grid {
                self.tag_selection
                    .iter()
                    .filter(|p| !self.delete_selection.contains(p))
                    .cloned()
                    .collect()
            } else {
                self.current.iter().cloned().collect()
            };
            paths
                .into_iter()
                .map(|p| (p, self.selected_tags.clone()))
                .collect()
        };
        if entries.is_empty() {
            self.notify("Select at least one image to tag");
            return;
        }
        self.queue_tag_job(entries, replacing, true);
        self.close_tagging();
    }
    fn request_delete(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty()
            || self.busy
            || self.view_pending
            || self.keywords_pending(paths.iter().map(PathBuf::as_path))
        {
            return;
        }
        if self.lib.settings.confirm_delete {
            // Their thumbnails are kept now, while they are on screen: the
            // deleted tiles stay marked with their images after the answer.
            self.freeze_grid_page(&paths);
            self.dialog = Some(Dialog::Delete(paths));
        } else {
            self.delete(paths);
        }
    }
    fn delete(&mut self, paths: Vec<PathBuf>) {
        if self.view_pending || self.keywords_pending(paths.iter().map(PathBuf::as_path)) {
            return;
        }
        self.busy = true;
        self.busy_what = "Moving to the Recycle Bin…";
        self.deleting_since = chrono::Utc::now().timestamp();
        self.freeze_grid_page(&paths);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let (done, errors) = operations::recycle(&paths);
            let _ = tx.send(Event::Deleted(done, errors));
        });
    }
    /// How many images Restore deleted would bring back.
    fn restorable(&self) -> usize {
        self.lib.last_deletion.as_ref().map_or(0, |d| d.items.len())
    }
    /// Restore deleted (button, menu, Ctrl+Z): asks first unless turned off.
    fn request_restore(&mut self) {
        let Some(deletion) = &self.lib.last_deletion else {
            self.notify("Nothing to restore");
            return;
        };
        if self.busy || self.view_pending {
            return;
        }
        if self.lib.settings.confirm_restore {
            let paths = deletion.items.iter().map(|(p, _)| p.clone()).collect();
            self.dialog = Some(Dialog::RestoreDeleted(paths));
        } else {
            self.restore_deleted();
        }
    }
    /// Moves the last deletion back from the Recycle Bin.
    fn restore_deleted(&mut self) {
        if self.busy || self.view_pending {
            return;
        }
        let Some(deletion) = &self.lib.last_deletion else {
            self.notify("Nothing to restore");
            return;
        };
        let paths: Vec<PathBuf> = deletion.items.iter().map(|(p, _)| p.clone()).collect();
        let since = deletion.at;
        self.busy = true;
        self.busy_what = "Restoring deleted images…";
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let (done, errors) = operations::restore_deleted(&paths, since);
            let _ = tx.send(Event::Restored(done, errors));
        });
    }
    /// After a restore: marks back, the images in the view, the first one shown.
    fn restored(&mut self, done: Vec<PathBuf>, errors: Vec<String>) {
        if let Some(deletion) = &mut self.lib.last_deletion {
            for (path, meta) in &deletion.items {
                if let (true, Some(meta)) = (done.contains(path), meta) {
                    self.lib.photos.insert(path.clone(), meta.clone());
                }
            }
            // What could not be restored can be tried again.
            deletion.items.retain(|(p, _)| !done.contains(p));
            if deletion.items.is_empty() {
                self.lib.last_deletion = None;
            }
        }
        let mut added = false;
        for p in &done {
            let inside = self.in_open_list(p);
            if inside && !self.files.contains(p) {
                self.files.push(p.clone());
                added = true;
            }
        }
        if let Some(first) = done.first().filter(|p| self.files.contains(p)) {
            self.current = Some(first.clone());
            self.lib.last_image = Some(first.clone());
            if self.grid {
                self.grid_viewer = None;
                self.grid_jump_to = Some(first.clone());
                self.grid_jump_any = true;
            }
        }
        if added {
            self.sort_files();
        }
        self.rebuild();
        self.changed();
        if !done.is_empty() {
            self.notify(format!("Restored {} image(s) from Recycle Bin", done.len()));
        }
        if !errors.is_empty() {
            self.dialog = Some(Dialog::Error(errors.join("\n")));
        }
    }
    /// A button that does one thing when clicked and another when held
    /// (Settings → grid hold time): (clicked, the hold just fired).
    fn hold_click(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        key: &'static str,
    ) -> (bool, bool) {
        let fired = self.holds.get(key).is_some_and(|h| h.1);
        let clicked = response.clicked() && !fired;
        let mut long = false;
        if response.is_pointer_button_down_on() {
            let hold = Duration::from_millis(self.lib.settings.grid_hold_ms);
            let (since, done) = self.holds.entry(key).or_insert((Instant::now(), false));
            if !*done {
                let held = since.elapsed();
                if held >= hold {
                    *done = true;
                    long = true;
                } else {
                    ctx.request_repaint_after(hold - held);
                }
            }
        } else {
            self.holds.remove(key);
        }
        (clicked, long)
    }
    /// Round notice: counts the images shown in the image view with In
    /// order / Shuffle (browsed to, or drawn when shown another way); once
    /// every image of the list has been shown, a notice (or a dialog) says
    /// so and a new round starts.
    fn count_round(&mut self, path: &Path) {
        use crate::model::Order;
        // The grid's tiles do not count; its big image does (browsing it
        // marks the Shuffle round too).
        if (self.grid && self.grid_viewer.is_none()) || self.round_last.as_deref() == Some(path) {
            return;
        }
        self.round_last = Some(path.to_path_buf());
        self.images_shown += 1;
        let order = self.browse_order();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if self.round_order != Some(order) {
            if !self.round_seen.is_empty() {
                self.log_line(&format!(
                    "round: the order is now {order:?}, the count starts over"
                ));
            }
            self.round_order = Some(order);
            self.round_seen.clear();
        }
        if !self.lib.settings.round_notice {
            // Off: the round starts over when turned on again.
            self.round_seen.clear();
            return;
        }
        if order == Order::Random
            || self.visible.len() < 2
            || self.visible.position_of_path(path).is_none()
        {
            self.log_line(&format!(
                "round: {name} not counted ({})",
                if order == Order::Random {
                    "Random order"
                } else if self.visible.len() < 2 {
                    "fewer than two images"
                } else {
                    "not in the list shown"
                }
            ));
            return;
        }
        let new = self.round_seen.insert(path.to_path_buf());
        // Images deleted or filtered out meanwhile do not count (checked
        // only when the set could be complete: a large folder's set is big).
        let seen = if self.round_seen.len() >= self.visible.len() {
            self.round_seen
                .iter()
                .filter(|p| self.visible.position_of_path(p).is_some())
                .count()
        } else {
            self.round_seen.len()
        };
        self.log_line(&format!(
            "round: {name} {} · {seen} / {} seen ({order:?}{})",
            if new { "counted" } else { "already counted" },
            self.visible.len(),
            if self.grid { ", grid's big image" } else { "" }
        ));
        if seen >= self.visible.len() {
            let n = self.visible.len();
            self.round_seen.clear();
            self.round_seen.insert(path.to_path_buf());
            // Another window open (a confirmation, say): the notice comes as
            // a note instead of being lost.
            let dialog = self.lib.settings.round_notice_dialog && self.dialog.is_none();
            self.log_line(&format!(
                "round: all {n} shown, notice {}; a new round begins with {name}",
                if dialog {
                    "as a window"
                } else if self.image_only() && !self.lib.settings.round_notice_image_only {
                    "hidden (fullscreen shows only the image)"
                } else if self.lib.settings.round_notice_dialog {
                    "as a note (another window was open)"
                } else {
                    "as a note (set to a note in Settings)"
                }
            ));
            if dialog {
                self.dialog = Some(Dialog::RoundDone(n));
            } else {
                self.round_fade_out = None;
                self.round_message = Some((
                    format!("All {n} images shown: a new round begins"),
                    Instant::now(),
                    self.images_shown,
                ));
                self.tx.ctx.request_repaint();
            }
        }
    }
    /// Open folder: a click picks a folder, holding lists the favorites.
    fn folder_button(&mut self, ctx: &egui::Context, response: &egui::Response) {
        let (click, long) = self.hold_click(ctx, response, "folder");
        if click {
            self.pick("open");
        }
        if long {
            self.open_popup(Popup::Favorites, response.rect);
        }
    }
    fn open_popup(&mut self, popup: Popup, button: Rect) {
        self.popup = Some((popup, button));
        if popup == Popup::GoTo {
            self.goto_text.clear();
            self.goto_focus = true;
        }
    }
    /// Go to image `n` (the image view) or page `n` (the grid page, pages in
    /// order), counted from 1 and kept within the list.
    /// The saved place in a favorite folder (Settings → Folders & tags: favorite
    /// folders open where browsing left them; kept per profile).
    fn favorite_place(&self, folder: &Path) -> Option<&FolderPlace> {
        let s = &self.lib.settings;
        if !s.remember_favorite_places || !s.favorite_folders.iter().any(|f| f.path == folder) {
            return None;
        }
        s.favorite_places.get(&s.active_profile)?.get(folder)
    }
    fn forget_place(&mut self) {
        let s = &mut self.lib.settings;
        let Some(folder) = &self.folder else {
            return;
        };
        if let Some(places) = s.favorite_places.get_mut(&s.active_profile) {
            if places.remove(folder).is_some() {
                self.dirty = true;
            }
        }
        self.place_recorded = None;
    }
    /// A favorite folder opened: browsing goes on from its saved image (or
    /// the one now at its place in the list, if it is gone); with Shuffle
    /// the round goes on (images shown before are not shown again, images
    /// added since still come).
    fn resume_place(&mut self, place: FolderPlace, direct: bool) {
        let Some(last) = self.visible.len().checked_sub(1) else {
            return;
        };
        let target = if direct {
            self.current.clone()
        } else if self.visible.position_of_path(&place.image).is_some() {
            Some(place.image.clone())
        } else {
            self.visible.path_at(place.index.min(last))
        };
        let Some(target) = target else {
            return;
        };
        let shuffle = crate::model::Order::Shuffle;
        let seen = if self.lib.settings.order == shuffle && place.order == shuffle {
            place.seen
        } else {
            vec![]
        };
        self.nav.resume(&self.visible, &seen, &target);
        // The "every image has been shown" count goes on with the round.
        if !seen.is_empty() {
            self.round_order = Some(shuffle);
            self.round_seen = seen
                .into_iter()
                .filter(|p| self.visible.position_of_path(p).is_some())
                .collect();
            self.round_seen.insert(target.clone());
            self.round_last = Some(target.clone());
        }
        self.lib.last_image = Some(target.clone());
        // A grid page to show again (Back) stays the page.
        if self.grid && self.grid_jump_page.is_none() {
            self.grid_jump_to = Some(target.clone());
        }
        self.current = Some(target);
        self.place_recorded = None;
    }
    /// Keeps where browsing is in a favorite folder (once per image shown).
    fn record_place(&mut self) {
        if !self.lib.settings.remember_favorite_places
            || self.loading
            || self.view_pending
            || self.restore_place.is_some()
        {
            return;
        }
        let (Some(folder), Some(current)) = (self.folder.clone(), self.current.clone()) else {
            return;
        };
        if self.place_recorded.as_ref() == Some(&current)
            || !self
                .lib
                .settings
                .favorite_folders
                .iter()
                .any(|f| f.path == folder)
        {
            return;
        }
        let order = self.lib.settings.order;
        let place = FolderPlace {
            index: self.visible.position_of_path(&current).unwrap_or(0),
            image: current.clone(),
            order,
            seen: if order == crate::model::Order::Shuffle {
                self.nav.round_seen()
            } else {
                vec![]
            },
        };
        let s = &mut self.lib.settings;
        s.favorite_places
            .entry(s.active_profile.clone())
            .or_default()
            .insert(folder, place);
        self.place_recorded = Some(current);
        self.dirty = true;
    }
    fn go_to(&mut self, n: usize) {
        if self.visible.is_empty() || self.view_pending {
            return;
        }
        let n = n.max(1);
        if self.grid && self.grid_viewer.is_none() {
            if !self.sequential_pages() {
                self.notify("Go to a page works with the In order page order");
                return;
            }
            let count = self.grid_count();
            let last = (self.visible.len() - 1) / count;
            self.preview = None;
            self.grid_ghosts = None;
            self.grid_start = (n - 1).min(last) * count;
            return;
        }
        let i = (n - 1).min(self.visible.len() - 1);
        let Some(p) = self.visible.path_at(i) else {
            return;
        };
        if i == 0 {
            // Image 1: a favorite folder's saved place starts over, and so
            // does the round the "every image has been shown" notice counts.
            self.forget_place();
            self.nav.start_over(&self.visible);
            self.round_seen.clear();
            self.round_last = None;
            self.log_line("round: Go to image 1, the count starts over");
        }
        self.current = Some(p.clone());
        self.lib.last_image = Some(p.clone());
        if self.grid_viewer.is_some() {
            self.grid_viewer = Some(p);
        }
        self.last_slide = Instant::now();
        self.changed();
    }
    /// Favorite folders (Open folder held) and Go to (held), above their
    /// button. A press elsewhere, Escape or the action closes them.
    /// `late`: the Move dialog's Favourites, drawn after the dialogs so
    /// that it is above the dialog.
    fn button_popups(&mut self, ctx: &egui::Context, late: bool) {
        let Some((popup, button)) = self.popup else {
            return;
        };
        // Over the Move dialog it is drawn after the dialogs; from the Move
        // grid's bar like the other popups.
        let dialog = matches!(self.dialog, Some(Dialog::Move(_)));
        if (popup == Popup::Destination && dialog) != late {
            return;
        }
        if popup == Popup::Destination && !dialog && self.move_grid.is_none() {
            self.popup = None;
            return;
        }
        let mut done = false;
        // Just above the bar the button is on, not over its frame: only bars
        // on screen now count (a hidden bar keeps its last place in memory).
        let shown = |id: Id| {
            [egui::Order::Middle, egui::Order::Foreground]
                .into_iter()
                .any(|order| {
                    ctx.memory(|m| m.areas().visible_last_frame(&egui::LayerId::new(order, id)))
                })
                .then(|| ctx.memory(|m| m.area_rect(id)))
                .flatten()
        };
        let top = [
            Id::new("toolbar"),
            Id::new("grid_icon_bar"),
            Id::new("group_bar"),
            Id::new(("grid_overflow", true)),
            Id::new(("grid_overflow", false)),
        ]
        .into_iter()
        .filter_map(shown)
        .chain(self.controls_rect.filter(|_| self.on_grid_page()))
        .filter(|r| r.contains(button.center()))
        .map(|r| r.top())
        .fold(button.top(), f32::min);
        let anchor = Pos2::new(button.center().x, top);
        // As wide as the longest entry.
        let font = egui::TextStyle::Button.resolve(&ctx.style());
        let entries: Vec<String> = if popup == Popup::Profiles {
            self.profile_names()
                .into_iter()
                .chain(["Manage in Settings…".into()])
                .collect()
        } else {
            self.lib
                .settings
                .favorite_folders
                .iter()
                .map(|f| format!("🗀 {}", f.label()))
                .chain([
                    "☆ Remove the open folder".into(),
                    "Manage in Settings…".into(),
                ])
                .collect()
        };
        let widest = entries
            .into_iter()
            .map(|t| ctx.fonts(|f| f.layout_no_wrap(t, font.clone(), Color32::WHITE).size().x))
            .fold(0., f32::max);
        // Above the button, or below it when there is no room above.
        let below = Pos2::new(button.center().x, button.bottom());
        let width = (widest + 2. * ctx.style().spacing.button_padding.x + 4.).clamp(160., 420.);
        let rect = match popup {
            Popup::Destination => near(ctx, Id::new("favorite_destination"), anchor, below, |ui| {
                ui.set_width(width);
                ui.label(RichText::new("Move to a favorite folder").strong());
                ui.separator();
                let favorites = self.lib.settings.favorite_folders.clone();
                if favorites.is_empty() {
                    ui.label(RichText::new("No favorite folders yet.").color(MUTED));
                }
                let style = self.lib.settings.favorite_style.clone();
                let dest = self.lib.settings.destination.clone();
                for f in favorites {
                    let here = f.path == dest;
                    let r = match style.as_str() {
                        "text" => plain_text_link(ui, format!("/{}", f.label()), here, !self.busy),
                        "icon" => plain_text_link(ui, format!("🗀 {}", f.label()), here, !self.busy),
                        _ => {
                            ui.add_enabled(!self.busy, egui::Button::new(f.label()).selected(here))
                        }
                    }
                    .on_hover_text(f.path.display().to_string());
                    if self.hover.watch(r, false).clicked() {
                        let _ = self.tx.send(Event::Destination(f.path.clone()));
                        done = true;
                    }
                }
            }),
            Popup::Profiles => near(ctx, Id::new("profiles_popup"), anchor, below, |ui| {
                ui.set_width(width);
                ui.label(RichText::new("Profile").strong());
                ui.separator();
                let active = self.lib.settings.active_profile.clone();
                for name in self.profile_names() {
                    let key = if name == NO_PROFILE {
                        String::new()
                    } else {
                        name.clone()
                    };
                    let r = plain_text_link(ui, name, key == active, true);
                    if self.hover.watch(r, false).clicked() {
                        self.pending_profile = Some(key);
                        done = true;
                    }
                }
                ui.separator();
                let r = plain_text_link(ui, "Manage in Settings…".into(), false, true);
                if self.hover.watch(r, false).clicked() {
                    self.settings = true;
                    self.settings_tab = SETTINGS_PROFILES;
                    done = true;
                }
            }),
            Popup::Favorites => near(ctx, Id::new("favorite_folders"), anchor, below, |ui| {
                ui.set_width(width);
                ui.label(RichText::new("Favorite folders").strong());
                let open = self.folder.clone();
                let index = open.as_ref().and_then(|f| {
                    self.lib
                        .settings
                        .favorite_folders
                        .iter()
                        .position(|x| x.path == *f)
                });
                match (&open, index) {
                    (Some(_), Some(i)) => {
                        if self
                            .hover
                            .button(ui, "☆ Remove the open folder", false, true, false)
                        {
                            self.lib.settings.favorite_folders.remove(i);
                            self.changed();
                            done = true;
                        }
                    }
                    (Some(f), None) => {
                        if self
                            .hover
                            .button(ui, "★ Add the open folder", false, true, false)
                        {
                            self.lib
                                .settings
                                .favorite_folders
                                .push(crate::model::FavoriteFolder {
                                    name: String::new(),
                                    path: f.clone(),
                                });
                            self.changed();
                            done = true;
                        }
                    }
                    (None, _) => {}
                }
                ui.separator();
                let favorites = self.lib.settings.favorite_folders.clone();
                if favorites.is_empty() {
                    ui.label(RichText::new("No favorite folders yet.").color(MUTED));
                }
                let style = self.lib.settings.favorite_style.clone();
                for f in favorites {
                    let here = open.as_ref() == Some(&f.path);
                    // Buttons, or plain "/name", or a folder icon and the name.
                    let r = match style.as_str() {
                        "text" => plain_text_link(ui, format!("/{}", f.label()), here, !self.busy),
                        "icon" => plain_text_link(ui, format!("🗀 {}", f.label()), here, !self.busy),
                        _ => {
                            ui.add_enabled(!self.busy, egui::Button::new(f.label()).selected(here))
                        }
                    }
                    .on_hover_text(f.path.display().to_string());
                    if self.hover.watch(r, false).clicked() {
                        self.open(f.path.clone());
                        done = true;
                    }
                }
                // The watched folders as one list (all of them, or one).
                let watched = self.watched_roots(None);
                if !watched.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Watched folders as one list").strong());
                    let all = self.library.as_ref() == Some(&watched);
                    let label = format!("All watched folders ({})", watched.len());
                    let r = ui
                        .add_enabled(!self.busy, egui::Button::new(label).selected(all))
                        .on_hover_text(
                            watched
                                .iter()
                                .map(|(p, _)| shown_path(p))
                                .collect::<Vec<_>>()
                                .join("\n"),
                        );
                    if self.hover.watch(r, false).clicked() {
                        self.open_library(watched.clone(), None, false);
                        done = true;
                    }
                    if watched.len() > 1 {
                        for root in &watched {
                            let one = vec![root.clone()];
                            let here = self.library.as_ref() == Some(&one);
                            let name = root
                                .0
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| shown_path(&root.0));
                            let r = ui
                                .add_enabled(!self.busy, egui::Button::new(name).selected(here))
                                .on_hover_text(shown_path(&root.0));
                            if self.hover.watch(r, false).clicked() {
                                self.open_library(one, None, false);
                                done = true;
                            }
                        }
                    }
                }
                ui.separator();
                if self
                    .hover
                    .button(ui, "Manage in Settings…", false, true, false)
                {
                    self.settings = true;
                    self.settings_tab = SETTINGS_FOLDERS;
                    self.settings_scroll = Some("favorites");
                    done = true;
                }
            }),
            Popup::GoTo => {
                let in_grid = self.grid && self.grid_viewer.is_none();
                let total = if in_grid {
                    self.visible.len().div_ceil(self.grid_count().max(1))
                } else {
                    self.visible.len()
                };
                let mut go = None;
                let rect = near(ctx, Id::new("go_to"), anchor, below, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(if in_grid { "Go to page" } else { "Go to image" });
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.goto_text)
                                .desired_width(70.)
                                .hint_text("1"),
                        );
                        if self.goto_focus {
                            edit.request_focus();
                            self.goto_focus = false;
                        }
                        self.goto_text.retain(|c| c.is_ascii_digit());
                        ui.label(format!("of {total}"));
                        let enter =
                            edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let number = self.goto_text.parse::<usize>().ok();
                        if self.hover.button(ui, "Go", false, number.is_some(), false) || enter {
                            go = number;
                            done = true;
                        }
                    });
                });
                if let Some(n) = go {
                    self.go_to(n);
                }
                rect
            }
        };
        let elsewhere = ctx.input(|i| {
            i.key_pressed(egui::Key::Escape)
                || i.pointer.any_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|p| !rect.contains(p) && !button.contains(p))
        });
        self.popup_rect = Some(rect);
        if done || elsewhere {
            self.popup = None;
            self.popup_rect = None;
        }
        if done {
            // Chosen from a button in a group bar: the group bar closes with
            // the popup, in the same frame (not first the group, then the
            // popup sliding down to the bar).
            let inside = |id: Id| {
                ctx.memory(|m| m.area_rect(id))
                    .is_some_and(|r| r.contains(button.center()))
            };
            if self.group_open.is_some() && inside(Id::new("group_bar")) {
                self.group_open = None;
            }
            if self.grid_overflow
                && (inside(Id::new(("grid_overflow", true)))
                    || inside(Id::new(("grid_overflow", false))))
            {
                self.grid_overflow = false;
            }
        }
    }
    fn backup(&mut self, slot: Option<String>) {
        if self.backup_busy {
            return;
        }
        if !self.persist_allowed {
            self.notify("Restore a valid backup before saving this library");
            return;
        }
        let slot = slot.or_else(|| storage::due_slot(&self.lib, chrono::Local::now()));
        let Some(writer) = &mut self.writer else {
            return;
        };
        match writer.backup(&mut self.lib, slot) {
            Ok(()) => {
                self.backup_busy = true;
                self.dirty = false;
            }
            Err(e) => {
                self.next_backup_attempt = Instant::now() + Duration::from_secs(5);
                self.notify(format!("{e:#}"));
            }
        }
    }
    fn restore_backup(&mut self, path: PathBuf) {
        if self.wait_for_keywords() {
            return;
        }
        let Some(writer) = &mut self.writer else {
            return;
        };
        match writer.restore(&mut self.lib, path, !self.persist_allowed) {
            Ok(()) => {
                self.busy = true;
                self.busy_what = "Restoring the backup…";
                self.restoring = true;
                self.dirty = false;
                self.folders.cancel();
                self.pending_open = None;
                self.view_dirty = true;
                self.view_pending = true;
                self.loading = false;
                self.index_progress = None;
            }
            Err(e) => self.notify(format!("{e:#}")),
        }
    }
    fn finish_close(&mut self, ctx: &egui::Context) {
        self.closing = true;
        self.images.stop();
        let cache = self.images.disk_cache.clone();
        let proxies = self.images.proxy_cache.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let watcher = self.hand_watcher_to_background();
        std::thread::spawn(move || {
            // The engine finishes its current image and writes its keywords.
            let mut watcher = Some(watcher);
            let stopped = std::thread::spawn(move || {
                if let Some(watcher) = watcher.take() {
                    watcher()
                }
            });
            // Disposable cache must not prevent exit if the disk is unavailable.
            let _ = cache.wait_idle(Duration::from_secs(5));
            let _ = proxies.wait_idle(Duration::from_secs(3));
            let deadline = Instant::now() + Duration::from_secs(5);
            while !stopped.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = tx.send(Event::ThumbnailCacheFlushed);
            ctx.request_repaint();
        });
    }
    fn flush_before_close(&mut self, ctx: &egui::Context) {
        if !self.persist_allowed || self.writer.is_none() {
            self.finish_close(ctx);
            return;
        }
        if self.lib.settings.forget_deletion_on_close {
            self.lib.last_deletion = None;
        }
        self.keep_round();
        let writer = self.writer.as_mut().unwrap();
        match writer.flush(&mut self.lib) {
            Ok(()) => {
                self.closing = true;
                self.dirty = false;
            }
            Err(e) => {
                self.closing = false;
                self.dialog = Some(Dialog::Error(format!("Cannot save before closing: {e:#}")));
            }
        }
    }
    /// Fullscreen with Settings → Display → Fullscreen shows only the image.
    /// The Shuffle round goes on after a restart: the images already shown
    /// in the open folder are saved when NoirView closes.
    fn keep_round(&mut self) {
        // The watched folders as one list: kept with no folder (they are in
        // `last_library`).
        self.lib.last_round = self
            .folder
            .clone()
            .or_else(|| self.library.as_ref().map(|_| PathBuf::new()))
            .filter(|_| {
                self.lib.settings.order == crate::model::Order::Shuffle
                    && !self.loading
                    && !self.view_pending
            })
            .map(|folder| crate::model::LastRound {
                folder,
                seen: self.nav.round_seen(),
            })
            .filter(|r| !r.seen.is_empty());
    }
    fn image_only(&self) -> bool {
        self.fullscreen && self.lib.settings.fullscreen_image_only
    }
    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }
    fn toggle_slideshow(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let start = !self.slideshow;
        if start && self.grid {
            self.toggle_grid();
        }
        self.slideshow = start;
        self.paused = false;
        self.last_slide = Instant::now();
    }
    fn toggle_grid(&mut self) {
        if self.move_grid.is_some() {
            // Closing the Move grid goes back to the image view as it was.
            self.exit_move_grid();
            return;
        }
        self.wheel.reset();
        self.grid = !self.grid;
        if self.grid {
            self.slideshow = false;
            self.paused = false;
            self.grid_normal = self.initial_grid_normal();
            if self.lib.settings.grid_open_at_current {
                self.grid_jump_to = self.current.clone();
            }
        }
        // Filters per view: the grid and the image view keep their own.
        if self.lib.settings.filter_per_view {
            std::mem::swap(&mut self.filter, &mut self.other_filter);
            if self.filter.matches_same(&self.other_filter) {
                // Same filter on both sides: nothing to rebuild.
            } else {
                self.rebuild();
            }
        }
        self.grid_viewer = None;
        self.viewer_press = None;
        self.grid_ghosts = None;
        self.preview = None;
        self.hover_candidate = None;
        self.lib.last_grid = self.grid;
        self.bar = false;
        self.panel = Panel::None;
        self.delete_selection.clear();
        self.tag_selection.clear();
        self.tag_mode = false;
        self.tag_mode_paused = false;
        self.move_mode = false;
        self.move_selection.clear();
        self.grid_overflow = false;
        self.changed();
    }
    /// Images a Favorite/Elite choice applies to: the grid's tag selection while
    /// batch tagging, otherwise the current image.
    /// Favorite / Elite chooser above the tag palette's Favorite button; the
    /// palette stays open.
    fn tag_favorite_chooser(&mut self, ctx: &egui::Context) {
        let Some(anchor) = self.tag_favorite_popup else {
            return;
        };
        if !(self.panel == Panel::Tags || self.tag_locked) {
            self.tag_favorite_popup = None;
            return;
        }
        let mut choice = None;
        above(ctx, Id::new("tag_favorite_chooser"), anchor, |ui| {
            ui.horizontal(|ui| {
                let allow = !self.busy && !self.view_pending && !self.favorite_targets().is_empty();
                if self.hover.button(ui, "♥ Favorite", false, allow, false) {
                    choice = Some(Some(false));
                }
                if self.hover.button(ui, "★ Elite", false, allow, false) {
                    choice = Some(Some(true));
                }
                if self.hover.button(ui, "Cancel", false, true, false) {
                    choice = Some(None);
                }
            });
        });
        if let Some(choice) = choice {
            if let Some(elite) = choice {
                self.mark_favorite(elite);
            }
            self.tag_favorite_popup = None;
        }
    }
    fn favorite_targets(&self) -> Vec<PathBuf> {
        if self.grid && self.tag_mode {
            self.tag_selection.iter().cloned().collect()
        } else if self.grid && self.grid_viewer.is_none() {
            // The grid page has no "current" image: only a selection counts.
            vec![]
        } else {
            self.current.iter().cloned().collect()
        }
    }
    /// The grid's Tags button (also the toolbar's Tags icon on the grid
    /// page): tag mode with its palette, or back to deleting.
    fn toggle_grid_tags(&mut self) {
        if self.grid_normal {
            self.toggle_grid_normal();
        }
        self.tag_mode = !self.tag_mode;
        if !self.tag_mode {
            self.remember_selection();
            self.tag_selection.clear();
        }
        self.panel = if self.tag_mode {
            Panel::Tags
        } else {
            Panel::None
        };
    }
    fn mark_favorite(&mut self, elite: bool) {
        let targets = self.favorite_targets();
        self.mark_paths(&targets, elite);
    }
    fn mark_paths(&mut self, targets: &[PathBuf], elite: bool) {
        if targets.is_empty() {
            return;
        }
        for path in targets {
            let m = self.lib.photos.entry(path.clone()).or_default();
            m.favorite = true;
            m.elite |= elite;
        }
        self.changed();
        let what = if elite {
            "Elite and Favorites"
        } else {
            "Favorites"
        };
        self.notify(if targets.len() == 1 {
            format!("Added to {what}")
        } else {
            format!("Added {} images to {what}", targets.len())
        });
    }
    fn switch_panel(&mut self, panel: Panel) {
        self.tag_favorite_popup = None;
        self.panel = if self.panel == panel {
            Panel::None
        } else {
            panel
        };
    }
    fn central(&mut self, ctx: &egui::Context) {
        let grid_tiles = self.grid && self.grid_viewer.is_none();
        if grid_tiles || self.current.is_none() || self.visible.is_empty() {
            self.magnifier.reset();
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(12, 15, 20)))
            .show(ctx, |ui| {
                let image_view = !self.files.is_empty() && !self.visible.is_empty() && !grid_tiles;
                if image_view {
                    let canvas = ui.max_rect();
                    let mut image_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("image-canvas")
                            .max_rect(canvas),
                    );
                    self.draw_image(&mut image_ui, ctx, canvas);
                }
                if image_view && self.image_only() {
                    return;
                }
                ui.add_space(14.);
                let title = self.top_title_parts(grid_tiles);
                let tail_style = self.lib.settings.path_tail_other;
                let raise = self.lib.settings.title_raise.clamp(-6., 6.);
                ui.horizontal(|ui| {
                    ui.add_space(20.);
                    // Room is left for Info, ? and Settings at the right.
                    let width = (ui.available_width() - 240.).max(160.);
                    title_line(ui, title, &tail_style, width, raise);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(16.);
                        if self
                            .hover
                            .button(ui, "Settings", self.settings, !self.busy, false)
                        {
                            self.settings = !self.settings;
                        }
                        if self.hover.button(ui, "?", false, true, false) {
                            self.help = true;
                        }
                        if self
                            .hover
                            .button(ui, "Info", self.info, self.current.is_some(), false)
                        {
                            self.info = !self.info;
                        }
                    });
                });
                ui.add_space(12.);
                if self.files.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space((ui.available_height() * 0.24).max(30.));
                        ui.label(
                            RichText::new("A little less interface.")
                                .size(36.)
                                .color(Color32::from_rgb(226, 233, 239)),
                        );
                        ui.label(RichText::new("A little more image.").size(36.).color(GREEN));
                        ui.add_space(16.);
                        ui.label(
                            RichText::new(if self.loading {
                                "Reading images and keywords…"
                            } else {
                                "Drop a folder or image here to begin."
                            })
                            .color(MUTED),
                        );
                        ui.add_space(20.);
                        ui.horizontal(|ui| {
                            let gap = (ui.available_width() - 290.).max(0.) / 2.;
                            ui.add_space(gap);
                            if self
                                .hover
                                .button(ui, "Open folder", false, !self.busy, false)
                            {
                                self.pick("open");
                            }
                            if self
                                .hover
                                .button(ui, "Open image", false, !self.busy, false)
                            {
                                self.pick("file");
                            }
                        });
                        ui.add_space(28.);
                        ui.label(
                            RichText::new(
                                "Scroll to browse  ·  Move to the bottom edge for controls",
                            )
                            .size(12.)
                            .color(MUTED),
                        );
                    });
                    return;
                }
                if self.visible.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            if self.view_pending {
                                ui.spinner();
                                ui.label("Updating view…");
                                return;
                            }
                            ui.label("No images match this filter.");
                            if self.hover.button(ui, "Clear filter", false, true, false) {
                                self.filter = Filter::default();
                                self.rebuild();
                            }
                        });
                    });
                    return;
                }
                if grid_tiles {
                    self.magnifier.reset();
                    self.draw_grid(ui);
                }
            });
    }
    /// The top bar's text after NOIRVIEW: the shown image's name, or on the
    /// grid page its first and last image (or the first and "…"), with the
    /// folder and the number of images when chosen (Settings → Image view).
    #[cfg(test)]
    fn top_title(&mut self, grid_tiles: bool) -> Option<String> {
        self.top_title_parts(grid_tiles).map(|(t, _)| t)
    }
    /// The top title and where its folder part ends (0: none).
    fn top_title_parts(&mut self, grid_tiles: bool) -> Option<(String, usize)> {
        let (title, end) = self.top_title_of_list(grid_tiles)?;
        Some(match self.library_label() {
            Some(label) => {
                let head = format!("{label} · ");
                (
                    head.clone() + &title,
                    if end > 0 { head.len() + end } else { 0 },
                )
            }
            None => (title, end),
        })
    }
    fn top_title_of_list(&mut self, grid_tiles: bool) -> Option<(String, usize)> {
        let name = |p: &Path| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        let forward = self.lib.settings.path_forward_slashes;
        let folder = |p: &Path| {
            p.parent().map(|dir| {
                let text = format!("{}{}", shown_path(dir), std::path::MAIN_SEPARATOR);
                if forward {
                    text.replace('\\', "/")
                } else {
                    text
                }
            })
        };
        if !grid_tiles {
            let p = self.current.as_deref()?;
            let dir = folder(p)
                .filter(|_| self.lib.settings.image_title_folder)
                .unwrap_or_default();
            let end = dir.len();
            return Some((dir + &name(p), end));
        }
        let (page, _) = self.page_paths();
        let first = page.first()?;
        let s = &self.lib.settings;
        let mut title = String::new();
        if s.grid_caption_folder {
            if let Some(dir) = folder(first) {
                title.push_str(&dir);
            }
        }
        let end = title.len();
        title.push_str(&name(first));
        if s.grid_caption_range {
            if let Some(last) = page.last().filter(|l| *l != first) {
                title.push_str(" – ");
                title.push_str(&name(last));
            }
        } else if page.len() > 1 {
            title.push_str(" – ...");
        }
        if s.grid_caption_count {
            title.push_str(&format!(" ({} images)", self.visible.len()));
        }
        Some((title, end))
    }
    fn draw_image(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, area: Rect) {
        let Some(path) = self.current.clone() else {
            return;
        };
        self.record_recent(&path);
        self.count_round(&path);
        let key = self.images.key(path.clone(), false);
        let blocked = self.settings
            || self.dialog.is_some()
            || self.info
            || self.help
            || self.keyword_editor.is_some()
            || self.keyword_loading.is_some()
            || self.new_tag_open
            || self.busy
            || self.view_pending
            || ctx.memory(|m| m.any_popup_open());
        if blocked {
            self.magnifier.reset();
        }
        if self.grid_viewer.is_some() && !blocked {
            self.grid_viewer_input(ctx, area);
        }
        let magnifier_delay = self.magnifier_delay(ctx);
        if self.view_timer.as_ref().is_none_or(|t| t.path != path) {
            let at_open = if self.lib.settings.diagnostic_log {
                self.images.describe(&self.images.key(path.clone(), false))
            } else {
                String::new()
            };
            self.view_timer = Some(ViewTimer {
                path: path.clone(),
                opened: Instant::now(),
                at_open,
                first: None,
                better: None,
                sharp: None,
            });
        }
        if let Some((texture, dimensions, full_detail)) = self
            .images
            .display_texture(&path, self.lib.settings.jpeg_preview)
        {
            let side = texture.size().into_iter().max().unwrap_or(0);
            let mut arrived = None;
            if let Some(t) = &mut self.view_timer {
                if full_detail && t.sharp.is_none() {
                    t.sharp = Some(t.opened.elapsed());
                    arrived = t.summary();
                } else if !full_detail {
                    t.reduced(side);
                }
            }
            if let Some(summary) = arrived {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.log_line(&format!("view {name}: {summary}"));
            }
            // An animation (GIF, APNG, WebP) plays over the first frame once
            // its frames exist.
            // Not during the memory emergency brake.
            let frame = if self.lib.settings.animate_gif && !self.memory_critical() {
                let filter = if self.lib.settings.upscale == Upscale::Nearest {
                    egui::TextureOptions::NEAREST
                } else {
                    egui::TextureOptions::LINEAR
                };
                let (frame, note) = self.animation_player.frame(
                    ctx,
                    &path,
                    self.lib.settings.animation_mb,
                    self.lib.settings.colour_manage,
                    filter,
                    Instant::now(),
                );
                if let Some(note) = note {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let line = format!("Animation {name}: {note}");
                    self.log_line(&line);
                    self.notify(line);
                }
                frame
            } else {
                None
            };
            let shown = frame.unwrap_or(texture.id());
            self.previous_image = self
                .lib
                .settings
                .keep_previous_image
                .then(|| (path.clone(), texture.clone(), dimensions));
            let full_detail = full_detail || frame.is_some();
            let rect = crate::view::image_rect(area, dimensions, self.lib.settings.view_mode());
            ui.painter().with_clip_rect(area).image(
                shown,
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                Color32::WHITE,
            );
            self.image_rect = Some(rect.intersect(area));
            // Marks at the image's top-left corner, below the title line:
            // to move, and below it for the Recycle Bin.
            let corner = rect.intersect(area).left_top() + Vec2::splat(14.);
            let mut corner = Pos2::new(corner.x, corner.y.max(area.top() + 44.));
            if self.marking && !self.grid && self.marked.contains(&path) {
                paint_move_mark(ui.painter(), corner);
                corner.y += move_mark_size(ui.painter()).y + 6.;
            }
            if self.delete_marking && !self.grid && self.delete_selection.contains(&path) {
                paint_delete_mark(ui.painter(), corner);
            }
            let response = ui.interact(
                rect.intersect(area),
                ui.id().with("photo"),
                Sense::click_and_drag(),
            );
            if response.double_clicked() && self.grid_viewer.is_none() {
                self.toggle_fullscreen(ctx);
            }
            response.context_menu(|ui| {
                if self.hover.button(
                    ui,
                    "Move to Recycle Bin",
                    false,
                    !self.busy && !self.view_pending,
                    true,
                ) {
                    self.request_delete(vec![path.clone()]);
                    ui.close_menu();
                }
                if self
                    .hover
                    .button(ui, "Toggle fullscreen", false, true, false)
                {
                    self.toggle_fullscreen(ctx);
                    ui.close_menu();
                }
                if self.hover.button(
                    ui,
                    "Edit keywords",
                    false,
                    !self.busy && !self.view_pending,
                    false,
                ) {
                    self.edit_keywords(path.clone());
                    ui.close_menu();
                }
                if self
                    .hover
                    .button(ui, "Image information", false, true, false)
                {
                    self.info = true;
                    ui.close_menu();
                }
                self.shared_menu_items(ui, &path);
            });
            let allowed = response.contains_pointer() && !blocked;
            if self.magnifier.update(
                &path,
                ctx,
                allowed,
                self.lib.settings.magnifier && !blocked,
                magnifier_delay,
            ) {
                if let Some(pos) = ctx
                    .input(|i| i.pointer.interact_pos())
                    .filter(|_| full_detail)
                {
                    magnifier::paint(ui.painter(), shown, rect, area, pos, &self.lib.settings);
                    // The lens (or the whole-window zoom) shows where the
                    // pointer is; the pointer itself would cover the detail.
                    ctx.set_cursor_icon(egui::CursorIcon::None);
                }
            }
            // A first view that was really on screen stays reported for a
            // moment after full detail replaced it.
            const REPORT: Duration = Duration::from_secs(4);
            let report = self
                .view_timer
                .as_ref()
                .filter(|t| full_detail && t.had_first_view())
                .filter(|t| t.sharp.is_some_and(|s| t.opened.elapsed() < s + REPORT))
                .and_then(|t| Some((t.summary()?, t.sharp? + REPORT)));
            if let Some((_, until)) = &report {
                let opened = self.view_timer.as_ref().map(|t| t.opened);
                let left = opened.map_or(REPORT, |o| until.saturating_sub(o.elapsed()));
                ctx.request_repaint_after(left);
            }
            if (!full_detail || report.is_some()) && !self.image_only() {
                let (text, color) = if let Some((summary, _)) = report {
                    (summary, MUTED)
                } else if let Some(error) = self.images.failure(&key) {
                    (format!("Full image unavailable: {error}"), RED)
                } else {
                    (
                        format!("{} {side} px · loading full detail…", first_view_name(side)),
                        MUTED,
                    )
                };
                // On a plate: the note must stay readable over any image.
                let galley =
                    ui.painter()
                        .layout_no_wrap(text, egui::FontId::proportional(12.), color);
                let pos = area.left_bottom() + Vec2::new(8., -12. - galley.size().y);
                ui.painter().rect_filled(
                    Rect::from_min_size(pos, galley.size()).expand2(Vec2::new(6., 3.)),
                    4.,
                    Color32::from_black_alpha(170),
                );
                ui.painter().galley(pos, galley, color);
            }
        } else {
            self.magnifier.update(
                &path,
                ctx,
                false,
                self.lib.settings.magnifier && !blocked,
                magnifier_delay,
            );
            let failure = self.images.failure(&key);
            // The previous image stays until this one is ready (only while it
            // is still in the list: not after it was deleted or filtered out).
            let previous = self
                .previous_image
                .as_ref()
                .filter(|(p, _, _)| {
                    self.lib.settings.keep_previous_image
                        && failure.is_none()
                        && *p != path
                        && self.visible.position_of_path(p).is_some()
                })
                .map(|(_, texture, dimensions)| (texture.id(), *dimensions));
            if let Some((texture, dimensions)) = previous {
                let rect = crate::view::image_rect(area, dimensions, self.lib.settings.view_mode());
                ui.painter().with_clip_rect(area).image(
                    texture,
                    rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                    Color32::WHITE,
                );
                ui.put(
                    Rect::from_min_size(
                        area.left_bottom() + Vec2::new(10., -34.),
                        Vec2::splat(20.),
                    ),
                    egui::Spinner::new(),
                );
            } else {
                ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                    ui.centered_and_justified(|ui| {
                        if let Some(error) = failure {
                            ui.label(RichText::new(error).color(RED));
                        } else {
                            ui.spinner();
                        }
                    });
                });
            }
        }
        if self.image_only() {
            return;
        }
        let index = self.visible.position_of_path(&path).unwrap_or(0);
        let meta = self.lib.photos.get(&path).cloned().unwrap_or_default();
        // The position stays centred whatever follows it; the marks and the
        // slideshow state go to its right.
        let font = egui::FontId::proportional(12.);
        let at = Pos2::new(area.center().x, area.bottom() - 14.);
        let counter = ui.painter().text(
            at,
            egui::Align2::CENTER_CENTER,
            format!("{} / {}", index + 1, self.visible.len()),
            font.clone(),
            MUTED,
        );
        let after = format!(
            "{}{}",
            if meta.elite {
                "★ Elite"
            } else if meta.favorite {
                "♥ Favorite"
            } else {
                ""
            },
            if self.slideshow {
                if self.paused {
                    "    Slideshow paused"
                } else {
                    "    Slideshow"
                }
            } else {
                ""
            }
        );
        if !after.is_empty() {
            ui.painter().text(
                Pos2::new(counter.right() + 14., at.y),
                egui::Align2::LEFT_CENTER,
                after.trim_start(),
                font,
                MUTED,
            );
        }
    }
    /// The grid's position bar: the current page's place in the whole list;
    /// clicking or dragging goes to the page there (as Go to does). While
    /// dragging, a small box beside the handle can show the page.
    fn position_bar(
        &mut self,
        ui: &mut egui::Ui,
        bar: Rect,
        vertical: bool,
        count: usize,
        pages: usize,
    ) {
        let response = ui.interact(bar, Id::new("grid_position_bar"), Sense::click_and_drag());
        let length = if vertical { bar.height() } else { bar.width() };
        let start = if vertical { bar.top() } else { bar.left() };
        let handle = (length / pages as f32).clamp(24., length / 2.);
        let travel = (length - handle).max(1.);
        let target = response
            .interact_pointer_pos()
            .or_else(|| response.hover_pos())
            .map(|p| {
                let along = if vertical { p.y } else { p.x };
                let f = ((along - start - handle / 2.) / travel).clamp(0., 1.);
                (f * (pages - 1) as f32).round() as usize
            });
        let page = (self.grid_start / count.max(1)).min(pages - 1);
        if let Some(to) = target.filter(|_| response.clicked() || response.dragged()) {
            if to != page {
                self.preview = None;
                self.grid_ghosts = None;
                self.move_grid_scroll = 0.;
                self.grid_start = to * count;
            }
        }
        let painter = ui.painter();
        let active = response.hovered() || response.dragged();
        let track = if vertical {
            bar.shrink2(Vec2::new(3., 0.))
        } else {
            bar.shrink2(Vec2::new(0., 3.))
        };
        painter.rect_filled(
            track,
            4.,
            Color32::from_white_alpha(if active { 28 } else { 14 }),
        );
        let shown = (self.grid_start / count.max(1)).min(pages - 1);
        let offset = shown as f32 / (pages - 1).max(1) as f32 * travel;
        let knob = if vertical {
            Rect::from_min_size(
                Pos2::new(bar.left(), start + offset),
                Vec2::new(bar.width(), handle),
            )
        } else {
            Rect::from_min_size(
                Pos2::new(start + offset, bar.top()),
                Vec2::new(handle, bar.height()),
            )
        };
        painter.rect_filled(
            knob,
            5.,
            if active {
                GREEN
            } else {
                Color32::from_white_alpha(90)
            },
        );
        let dragging = response.dragged();
        if dragging && self.lib.settings.grid_position_bar_label {
            // The page beside the handle, on the grid's side of the bar.
            let text = format!("{} / {pages}", shown + 1);
            let font = egui::FontId::proportional(14.);
            let galley = painter.layout_no_wrap(text, font, Color32::WHITE);
            let size = galley.size() + Vec2::new(14., 8.);
            let centre = match self.lib.settings.grid_position_bar_side.as_str() {
                "left" => Pos2::new(knob.right() + 8. + size.x / 2., knob.center().y),
                "top" => Pos2::new(knob.center().x, knob.bottom() + 8. + size.y / 2.),
                "bottom" => Pos2::new(knob.center().x, knob.top() - 8. - size.y / 2.),
                _ => Pos2::new(knob.left() - 8. - size.x / 2., knob.center().y),
            };
            let label = Rect::from_center_size(centre, size);
            let layer = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                Id::new("grid_position_label"),
            ));
            layer.rect_filled(label, 6., Color32::from_rgba_unmultiplied(20, 24, 30, 235));
            layer.rect_stroke(
                label,
                6.,
                Stroke::new(1.0_f32, GREEN),
                egui::StrokeKind::Inside,
            );
            layer.galley(label.center() - galley.size() / 2., galley, Color32::WHITE);
        } else if let Some(to) = target.filter(|_| active && !dragging) {
            let name = self
                .visible
                .path_at(to * count)
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            response.on_hover_text_at_pointer(format!("Page {} / {pages} · {name}", to + 1));
        }
    }
    fn draw_grid(&mut self, ui: &mut egui::Ui) {
        use crate::grid_layout::{layout, Area};
        // Tag mode lasts while its palette is on screen: closing the palette
        // (Save, Escape, another panel) ends it and drops the tag selection.
        let palette = self.panel == Panel::Tags || self.tag_locked;
        if self.tag_mode && !palette {
            self.tag_mode = false;
            self.remember_selection();
            self.tag_selection.clear();
        }
        let count = self.grid_count();
        // Opened from the image view: start at that image's page.
        if !self.view_pending {
            if let Some(path) = self.grid_jump_to.clone() {
                let ordered = self.sequential_pages();
                // A page shown again (Back): from its first image still in
                // the list.
                let path = self
                    .grid_jump_page
                    .as_ref()
                    .and_then(|page| {
                        page.iter()
                            .find(|p| self.visible.position_of_path(p).is_some())
                            .cloned()
                    })
                    .unwrap_or(path);
                match self.visible.position_of_path(&path) {
                    Some(i) => {
                        let mut done = true;
                        if ordered {
                            self.grid_start = if self.grid_jump_page.is_some() {
                                i
                            } else {
                                i / count * count
                            };
                        } else if self.grid_jump_any {
                            let order = self.lib.settings.grid_page_order;
                            self.grid_pages.sync(&self.visible, count, order);
                            // A page shown again: that page, not just one
                            // with its first image.
                            let shown = match &self.grid_jump_page {
                                Some(page) => self.grid_pages.shows_page(&self.visible, page),
                                None => self.grid_pages.shows(&path),
                            };
                            if !shown {
                                match &self.grid_jump_page {
                                    Some(page) => {
                                        self.grid_pages.show_page(&self.visible, count, order, page)
                                    }
                                    None => {
                                        self.grid_pages.show_with(&self.visible, count, order, i)
                                    }
                                }
                                // Kept until a page on screen has it: the page
                                // size settling in the first frames starts the
                                // pages over.
                                self.grid_jump_frames += 1;
                                done = self.grid_jump_frames > 8;
                            } else if self.loading {
                                // The list read on may start the pages over.
                                done = false;
                            }
                        }
                        if done {
                            self.grid_jump_to = None;
                            self.grid_jump_any = false;
                            self.grid_jump_frames = 0;
                            self.grid_jump_page = None;
                        }
                    }
                    // A folder still being read: the image may come later.
                    None if self.loading || self.pending_open.is_some() => {}
                    None => {
                        self.grid_jump_to = None;
                        self.grid_jump_any = false;
                        self.grid_jump_frames = 0;
                        self.grid_jump_page = None;
                    }
                }
            }
        }
        let s = &self.lib.settings;
        if !self.grid_icons() {
            let controls = if s.grid_controls_top {
                egui::TopBottomPanel::top("grid_controls")
            } else {
                egui::TopBottomPanel::bottom("grid_controls")
            };
            controls
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(16, 10)))
                .show_separator_line(false)
                .show_inside(ui, |ui| self.grid_controls(ui, count, false));
        } else if self.grid_bar_fixed() {
            // Room below the tiles for the always shown icon bar.
            let height = ui
                .ctx()
                .memory(|m| m.area_rect(Id::new("grid_icon_bar")))
                .map_or(62., |r| r.height());
            // The same room wherever the bar is: moved up, it goes over the
            // tiles and their size does not change.
            egui::TopBottomPanel::bottom("grid_icon_bar_room")
                .exact_height(height + 16.)
                .frame(egui::Frame::NONE)
                .show_separator_line(false)
                .show_inside(ui, |_| {});
        }
        // The controls may have changed the page or its size: pick the tiles
        // afterwards so this frame draws (and times) the page now selected.
        let count = self.shown_count();
        let all = self.move_grid_all();
        if !all {
            self.grid_start = self
                .grid_start
                .min(self.visible.len().saturating_sub(1) / count * count);
        }
        // The scrolling grid shows them too, until it is scrolled.
        if all {
            self.settle_ghosts();
        }
        let ghosts = self
            .grid_ghosts
            .as_ref()
            .filter(|g| g.count == count && (!all || g.start == self.grid_start));
        let ghost_rows = ghosts.map(|g| (g.above.clone(), g.below.clone()));
        let deleted: HashSet<PathBuf> = ghosts.map(|g| g.deleted.clone()).unwrap_or_default();
        let ghost_textures = ghosts.map(|g| g.textures.clone()).unwrap_or_default();
        let paths: Vec<_> = match ghosts {
            Some(g) => g.page.clone(),
            None => self.page_paths().0,
        };
        let mut rect = ui.available_rect_before_wrap().shrink2(Vec2::new(16., 12.));
        // A long list in order: the position bar takes a strip on the right.
        let pages = self.visible.len().div_ceil(count.max(1));
        let s = &self.lib.settings;
        if s.grid_position_bar
            && self.sequential_pages()
            && pages >= s.grid_position_bar_pages.max(2)
        {
            const THICK: f32 = 10.;
            const ROOM: f32 = 22.;
            let (bar, vertical) = match s.grid_position_bar_side.as_str() {
                "left" => {
                    let bar = Rect::from_min_max(
                        rect.left_top(),
                        Pos2::new(rect.left() + THICK, rect.bottom()),
                    );
                    rect.min.x += ROOM;
                    (bar, true)
                }
                "top" => {
                    let bar = Rect::from_min_max(
                        rect.left_top(),
                        Pos2::new(rect.right(), rect.top() + THICK),
                    );
                    rect.min.y += ROOM;
                    (bar, false)
                }
                "bottom" => {
                    let bar = Rect::from_min_max(
                        Pos2::new(rect.left(), rect.bottom() - THICK),
                        rect.right_bottom(),
                    );
                    rect.max.y -= ROOM;
                    (bar, false)
                }
                _ => {
                    let bar = Rect::from_min_max(
                        Pos2::new(rect.right() - THICK, rect.top()),
                        rect.right_bottom(),
                    );
                    rect.max.x -= ROOM;
                    (bar, true)
                }
            };
            self.position_bar(ui, bar, vertical, count, pages);
        }
        const GAP: f32 = 12.;
        const CAPTION: f32 = 34.;
        let area = Area {
            width: rect.width(),
            height: rect.height(),
            gap: GAP,
            caption: CAPTION,
        };
        self.grid_area = Some(area);
        // Laid out for the page size, not the paths on a short last page, so
        // cells keep the same size on every page.
        let l = layout(count, area);
        self.grid_tile = Some(Vec2::new(l.image_w, l.image_h));
        let cell = Vec2::new(l.image_w, l.image_h + CAPTION);
        let used = Vec2::new(
            l.columns as f32 * cell.x + (l.columns - 1) as f32 * GAP,
            l.rows as f32 * cell.y + (l.rows - 1) as f32 * GAP,
        );
        let clip = ui.clip_rect();
        // The Move grid's one page going on: the page's rows from the first
        // shown, sliding into place after a step (rows above or below drawn
        // while they slide out).
        let mut first_row = 0isize;
        let (paths, origin) = if all {
            let columns = l.columns.max(1);
            let row_height = cell.y + GAP;
            self.grid_columns = columns;
            self.grid_rows = l.rows;
            self.grid_row_height = row_height;
            let len = self.visible.len();
            let last = len.div_ceil(columns).saturating_sub(l.rows) * columns;
            // A marked page keeps its place (the list may have become
            // shorter than the page reaches).
            if ghost_rows.is_none() {
                self.grid_start = (self.grid_start / columns * columns).min(last);
            }
            let dt = ui.input(|i| i.stable_dt).min(0.1);
            self.move_grid_scroll *= (1. - dt * 14.).clamp(0., 1.);
            if self.move_grid_scroll.abs() < 0.5 {
                self.move_grid_scroll = 0.;
            } else {
                ui.ctx().request_repaint();
            }
            let offset = self.move_grid_scroll;
            let before = (offset.max(0.) / row_height).ceil() as usize;
            let after = ((-offset).max(0.) / row_height).ceil() as usize;
            let first = self.grid_start.saturating_sub(before * columns);
            let end = (self.grid_start + (l.rows + after) * columns).min(len);
            if let Some((above, below)) = ghost_rows {
                // Deleted tiles stay marked where they were; the rows that
                // left slide out like the list's own.
                let up = before.min(above.len() / columns);
                // The list's last row may be short: it is the last one.
                let down = after.min(below.len().div_ceil(columns));
                let mut rows = above[above.len() - up * columns..].to_vec();
                rows.extend(paths);
                rows.extend_from_slice(&below[..(down * columns).min(below.len())]);
                first_row = -(up as isize);
                ui.set_clip_rect(rect.expand2(Vec2::new(16., 4.)).intersect(clip));
                (rows, rect.center() - used / 2. + Vec2::new(0., offset))
            } else {
                first_row = -(((self.grid_start - first) / columns) as isize);
                ui.set_clip_rect(rect.expand2(Vec2::new(16., 4.)).intersect(clip));
                let paths: Vec<PathBuf> = self.visible.page(first, end - first);
                (paths, rect.center() - used / 2. + Vec2::new(0., offset))
            }
        } else {
            (paths, rect.center() - used / 2.)
        };
        let mut take_off = None;
        let mut loaded = true;
        self.grid_tiles.clear();
        let mut hovered = None;
        let mut ring = None;
        let mut all_rings: Vec<(Pos2, f32)> = vec![];
        let hover_preview = self.lib.settings.grid_hover_preview && self.preview.is_none();
        for (i, path) in paths.iter().enumerate() {
            let (col, row) = (i % l.columns, (i / l.columns) as isize + first_row);
            let min = origin + Vec2::new(col as f32 * (cell.x + GAP), row as f32 * (cell.y + GAP));
            let image_rect = Rect::from_min_size(min, Vec2::new(l.image_w, l.image_h));
            let response = ui.interact(
                image_rect,
                ui.id().with(("grid_tile", path)),
                Sense::click(),
            );
            let response = self.hover.watch(response, false);
            if hover_preview
                && self.lib.settings.hover_circle
                && self.lib.settings.hover_circle_always
            {
                let radius = image_rect.size().min_elem()
                    * self.lib.settings.hover_circle_pct.clamp(10., 100.)
                    / 200.;
                all_rings.push((image_rect.center(), radius));
            }
            if hover_preview && response.hovered() && !ui.input(|i| i.pointer.any_down()) {
                let s = &self.lib.settings;
                if s.hover_circle {
                    // Only a centred circle starts the preview; a faint ring shows it.
                    let radius =
                        image_rect.size().min_elem() * s.hover_circle_pct.clamp(10., 100.) / 200.;
                    let center = image_rect.center();
                    let distance = ui
                        .ctx()
                        .pointer_hover_pos()
                        .map_or(f32::INFINITY, |p| p.distance(center));
                    let inside = distance <= radius;
                    ring = Some((center, radius, distance));
                    if inside {
                        hovered = Some(path.clone());
                    }
                } else {
                    hovered = Some(path.clone());
                }
            }
            let deleting = self.delete_selection.contains(path);
            let tagging = self.tag_selection.contains(path);
            let moving = self.move_mode && self.move_selection.contains(path);
            let gone = deleted.contains(path);
            let painter = ui.painter_at(rect.expand(4.));
            painter.rect_filled(image_rect, 10., Color32::from_rgb(21, 26, 33));
            let key = self.images.key(path.clone(), true);
            let texture = if gone {
                ghost_textures.get(path).cloned()
            } else {
                self.images.texture(&key)
            };
            if let Some((texture, dim)) = texture {
                let factor = ((image_rect.width() - 12.) / dim[0] as f32)
                    .min((image_rect.height() - 12.) / dim[1] as f32);
                let dest = Rect::from_center_size(
                    image_rect.center(),
                    Vec2::new(dim[0] as f32, dim[1] as f32) * factor,
                );
                painter.image(
                    texture.id(),
                    dest,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                    Color32::WHITE,
                );
            } else if !gone {
                // (A deleted tile without its kept thumbnail shows its mark only.)
                let failed = self.images.failure(&key).is_some();
                loaded &= failed;
                painter.text(
                    image_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    if failed {
                        "Cannot decode"
                    } else {
                        "Loading…"
                    },
                    egui::FontId::proportional(12.),
                    MUTED,
                );
            }
            // A copy from this tile's menu flashes it briefly.
            if let Some((_, since)) = self.copy_flash.as_ref().filter(|(p, _)| p == path) {
                let k = 1. - since.elapsed().as_secs_f32() / 0.35;
                if k > 0. {
                    painter.rect_filled(
                        image_rect,
                        10.,
                        Color32::from_white_alpha((k * 110.) as u8),
                    );
                    ui.ctx().request_repaint();
                } else {
                    self.copy_flash = None;
                }
            }
            // Marked to move in the single view: the same mark (it changes
            // nothing in the grid).
            let mark = if self.trash_grid() {
                self.lib.settings.trash_grid_marks
            } else if self.move_grid.is_some() {
                self.lib.settings.move_grid_marks
            } else {
                self.lib.settings.grid_move_marks
            };
            if mark && self.trash_grid() {
                let s = &self.lib.settings;
                let at = corner_place(
                    image_rect.shrink(6.),
                    move_mark_size(&painter),
                    &s.move_mark_corner,
                    s.move_mark_offset,
                );
                paint_delete_mark(&painter, at);
            } else if mark && self.marked.contains(path) {
                let at = if self.move_grid.is_some() {
                    // Where set (corner and offset), inside the image box.
                    let s = &self.lib.settings;
                    corner_place(
                        image_rect.shrink(6.),
                        move_mark_size(&painter),
                        &s.move_mark_corner,
                        s.move_mark_offset,
                    )
                } else {
                    image_rect.left_top() + Vec2::splat(8.)
                };
                paint_move_mark(&painter, at);
            }
            // The Move grid: × at the corner takes the image off the marks.
            if self.move_grid.is_some() {
                let s = &self.lib.settings;
                let size = s.move_x_size.clamp(12., 48.);
                // In the corner chosen and moved in as set, inside the image
                // box at any size.
                let at = corner_place(
                    image_rect.shrink(6.),
                    Vec2::splat(size),
                    &s.move_x_corner,
                    s.move_x_offset,
                );
                let x = Rect::from_min_size(at, Vec2::splat(size));
                let r = ui
                    .interact(x, ui.id().with(("move_x", path)), Sense::click())
                    .on_hover_text("Take off the marked images");
                let hot = r.hovered();
                let opacity = s.move_x_opacity.clamp(0.1, 1.);
                let c = if hot {
                    [200, 60, 80, 255]
                } else {
                    s.move_x_color
                };
                let fill = Color32::from_rgba_unmultiplied(
                    c[0],
                    c[1],
                    c[2],
                    (c[3] as f32 * opacity) as u8,
                );
                painter.circle_filled(x.center(), size / 2., fill);
                painter.circle_stroke(
                    x.center(),
                    size / 2.,
                    Stroke::new(1.0_f32, Color32::from_white_alpha((160. * opacity) as u8)),
                );
                painter.text(
                    x.center(),
                    egui::Align2::CENTER_CENTER,
                    "×",
                    egui::FontId::proportional(size * 0.75),
                    Color32::from_white_alpha((255. * opacity) as u8),
                );
                if self.hover.watch(r, false).clicked() {
                    take_off = Some(path.clone());
                }
            }
            if deleting || tagging || moving {
                let color = if deleting {
                    RED
                } else if moving {
                    MOVE_BLUE
                } else {
                    GREEN
                };
                painter.rect_stroke(
                    image_rect,
                    10.,
                    Stroke::new(3.0_f32, color),
                    egui::StrokeKind::Inside,
                );
            }
            if gone {
                // Deleted on this page: shown until the page changes, inert.
                painter.rect_filled(
                    image_rect,
                    10.,
                    Color32::from_rgba_unmultiplied(190, 30, 50, 120),
                );
                painter.text(
                    image_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Deleted",
                    egui::FontId::proportional(14.),
                    Color32::WHITE,
                );
            } else if response.clicked() && !self.busy && !self.view_pending && self.grid_normal {
                self.open_grid_viewer(path.clone());
            } else if response.clicked() && !self.busy && !self.view_pending {
                if self.move_mode {
                    if deleting {
                        self.notify("Cannot move this image: it is marked for deletion");
                    } else {
                        if !self.move_selection.insert(path.clone()) {
                            self.move_selection.remove(path);
                        }
                        self.marks_changed(false);
                    }
                } else if self.tag_mode {
                    if deleting {
                        self.notify("Cannot tag this image: it is marked for deletion");
                    } else if !self.tag_selection.insert(path.clone()) {
                        self.tag_selection.remove(path);
                    }
                } else if !self.delete_selection.remove(path) && !self.mark_blocked(true, path) {
                    self.delete_selection.insert(path.clone());
                }
            }
            if !gone {
                self.grid_tiles.push((image_rect, path.clone()));
                self.grid_context_menu(&response, path);
            }
            let caption = Rect::from_min_size(
                image_rect.left_bottom() + Vec2::new(0., 3.),
                Vec2::new(l.image_w, CAPTION - 3.),
            );
            let mut caption_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(caption)
                    .layout(egui::Layout::top_down(egui::Align::Center)),
            );
            caption_ui.spacing_mut().item_spacing.y = 1.;
            caption_ui.add(
                egui::Label::new(
                    RichText::new(path.file_name().unwrap_or_default().to_string_lossy())
                        .size(11.)
                        .color(MUTED),
                )
                .truncate(),
            );
            if let Some(m) = self
                .lib
                .photos
                .get(path)
                .filter(|_| self.lib.settings.grid_show_marks)
                .filter(|m| m.favorite || m.elite || !m.tags.is_empty())
            {
                let mut job = egui::text::LayoutJob::default();
                let font = egui::FontId::proportional(11.);
                let marks = match (m.elite, m.favorite) {
                    (true, _) if self.lib.settings.grid_marks_icons => "★",
                    (false, true) if self.lib.settings.grid_marks_icons => "♥",
                    (true, _) => "★ Elite",
                    (false, true) => "♥ Favorite",
                    _ => "",
                };
                if !marks.is_empty() {
                    // The heart is red, the rest in the marks' yellow.
                    let (heart, rest) = match marks.strip_prefix('♥') {
                        Some(rest) => ("♥", rest),
                        None => ("", marks),
                    };
                    if !heart.is_empty() {
                        job.append(heart, 0., egui::TextFormat::simple(font.clone(), HEART_RED));
                    }
                    job.append(rest, 0., egui::TextFormat::simple(font.clone(), TAG_YELLOW));
                }
                if !m.tags.is_empty() {
                    let tags = m.tags.iter().collect::<Vec<_>>().join(" · ");
                    let gap = if marks.is_empty() { 0. } else { 6. };
                    job.append(&tags, gap, egui::TextFormat::simple(font, GREEN));
                }
                caption_ui.add(egui::Label::new(job).truncate());
            }
        }
        if all {
            ui.set_clip_rect(clip);
        }
        if let Some(path) = take_off {
            self.take_off_marked(&path);
        }
        if !all_rings.is_empty() {
            // Always shown: the faint ring of every tile (the hovered one is
            // drawn below at its own strength).
            let faint = ring_alpha(0.001, 1., false, self.lib.settings.hover_circle_opacity);
            for (center, radius) in &all_rings {
                if ring.is_some_and(|(c, _, _)| c == *center) {
                    continue;
                }
                if let Some(alpha) = faint {
                    ui.painter().circle_stroke(
                        *center,
                        *radius,
                        Stroke::new(
                            self.lib.settings.hover_circle_width.clamp(0.5, 4.),
                            Color32::from_white_alpha(alpha),
                        ),
                    );
                }
            }
        }
        if let Some((center, radius, distance)) = ring {
            let s = &self.lib.settings;
            let faint = s
                .hover_circle_always
                .then(|| ring_alpha(0.001, 1., false, s.hover_circle_opacity))
                .flatten();
            let near = ring_alpha(
                distance - radius,
                s.hover_circle_reveal_px,
                s.hover_circle_fade,
                s.hover_circle_opacity,
            );
            if let Some(alpha) = near.max(faint) {
                ui.painter().circle_stroke(
                    center,
                    radius,
                    Stroke::new(
                        s.hover_circle_width.clamp(0.5, 4.),
                        Color32::from_white_alpha(alpha),
                    ),
                );
            }
        }
        // Page load timer: from the first frame of a page until every tile is
        // decoded (or failed). Cached pages finish on their first frame.
        self.grid_overlays(ui, rect, hovered);
        // Keyed by the tiles themselves, so a list still filling in at startup
        // or a changed page size restarts the measurement.
        if self
            .grid_timer
            .as_ref()
            .is_none_or(|(page, _, _)| *page != paths)
        {
            self.grid_timer = Some((paths.clone(), Instant::now(), None));
        }
        if let Some((_, started, done @ None)) = &mut self.grid_timer {
            if loaded {
                *done = Some((started.elapsed(), self.images.prepared_in(&paths)));
            }
        }
    }
    /// Page size in use (see `grid_layout::effective`).
    /// The tiles a marked page keeps: the page, or in the scrolling grid
    /// every tile on screen (full rows).
    fn ghost_page(&mut self) -> Vec<PathBuf> {
        let on_screen = self.grid_rows * self.grid_columns;
        if self.move_grid_all() && on_screen > 0 {
            let count = self.grid_count().max(on_screen);
            return self.visible.page(self.grid_start, count);
        }
        self.page_paths().0
    }
    /// The page size, or the marked page's while only the list changed it
    /// (a deletion can end the rounding to a full grid, or shrink a page of
    /// all the images): the tiles keep their size and place, the deleted
    /// ones marked.
    fn shown_count(&self) -> usize {
        let count = self.grid_count();
        match &self.grid_ghosts {
            // The list got shorter (a page of all its images, or one no
            // longer rounded up to a full grid): the marked page stays.
            Some(g) if g.count != count && g.setting == self.page_size_setting() => g.count,
            _ => count,
        }
    }
    fn grid_count(&self) -> usize {
        crate::grid_layout::effective(
            self.page_size_setting(),
            self.round_full_setting(),
            self.visible.len(),
            self.grid_area,
        )
    }
    /// The Move grid shows all marked images on one page that goes on
    /// downwards: the next page (or row) slides up instead of a page turn.
    /// The grid's page goes on downwards (the Move grid's "All on one page",
    /// or the grid's own setting with In order pages).
    fn move_grid_all(&self) -> bool {
        let s = &self.lib.settings;
        if self.move_grid.is_some() {
            s.move_grid_all
        } else {
            s.grid_scroll_on && s.grid_page_order == crate::model::Order::Sequential
        }
    }
    /// One row at a time instead of a page (with `move_grid_all`).
    fn grid_scroll_row(&self) -> bool {
        if self.move_grid.is_some() {
            self.lib.settings.move_grid_row
        } else {
            self.lib.settings.grid_scroll_row
        }
    }
    /// Pages follow the list in order (In order pages, or the Move grid's
    /// one page).
    fn sequential_pages(&self) -> bool {
        self.lib.settings.grid_page_order == crate::model::Order::Sequential || self.move_grid_all()
    }
    /// Page size and rounding: the Move grid has its own.
    fn page_size_setting(&self) -> usize {
        if self.move_grid.is_some() {
            self.lib.settings.move_grid_count
        } else {
            self.lib.settings.thumbnail_count
        }
    }
    fn round_full_setting(&self) -> bool {
        if self.move_grid.is_some() {
            self.lib.settings.move_grid_round_full
        } else {
            self.lib.settings.grid_round_full
        }
    }
    /// The grid's controls as an icon bar, always shown in the Move grid.
    fn grid_icons(&self) -> bool {
        self.move_grid.is_some() || self.lib.settings.grid_bar_icons
    }
    fn grid_bar_fixed(&self) -> bool {
        self.move_grid.is_some() || self.lib.settings.grid_bar_fixed
    }
    /// The big image from the grid can be browsed.
    fn big_browse(&self) -> bool {
        if self.move_grid.is_some() {
            self.lib.settings.move_grid_browse
        } else {
            self.lib.settings.grid_viewer_browse
        }
    }
    fn toggle_grid_normal(&mut self) {
        self.grid_normal = !self.grid_normal;
        self.lib.settings.grid_last_normal = self.grid_normal;
        self.changed();
        let keep = self.lib.settings.normal_keeps_selection;
        if self.grid_normal && !keep {
            self.remember_selection();
            self.delete_selection.clear();
            self.tag_selection.clear();
        }
        if self.grid_normal && self.tag_mode {
            // Normal mode has no tag palette; with the selection kept, tag
            // mode resumes on the way back instead of losing its selection.
            self.tag_mode = false;
            self.tag_mode_paused = keep;
            if !keep {
                self.tag_selection.clear();
            }
            if self.panel == Panel::Tags {
                self.panel = Panel::None;
            }
        } else if !self.grid_normal && std::mem::take(&mut self.tag_mode_paused) {
            self.tag_mode = true;
            self.panel = Panel::Tags;
        }
    }
    /// Large centred message for Select all / Clear / Restore selection.
    /// How long the centred notice stays.
    const CENTER_NOTICE: Duration = Duration::from_secs(5);
    fn draw_center_notice(&mut self, ctx: &egui::Context) {
        let Some((message, started)) = &self.center_notice else {
            return;
        };
        let left = Self::CENTER_NOTICE.saturating_sub(started.elapsed());
        if left.is_zero() {
            self.center_notice = None;
            return;
        }
        let width = (ctx.screen_rect().width() - 80.).clamp(200., 760.);
        egui::Area::new(Id::new("center_notice"))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .order(egui::Order::Tooltip)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .corner_radius(16.)
                    .inner_margin(24.)
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        ui.label(RichText::new(message).size(20.).color(Color32::WHITE));
                    });
            });
        ctx.request_repaint_after(left.min(Duration::from_millis(250)));
    }
    fn draw_big_toast(&mut self, ctx: &egui::Context) {
        if let Some((message, started)) = &self.big_toast {
            let left = Duration::from_millis(1600).saturating_sub(started.elapsed());
            if left.is_zero() {
                self.big_toast = None;
            } else {
                let size = self.lib.settings.selection_toast_size;
                let screen = ctx.screen_rect().size();
                let margin = size * 0.6;
                // The setting is the outer size; keep it inside the window.
                let inner = Vec2::new(
                    self.lib.settings.selection_toast_width.min(screen.x - 40.),
                    self.lib.settings.selection_toast_height.min(screen.y - 40.),
                ) - Vec2::splat(2. * margin);
                let inner = inner.max(Vec2::splat(10.));
                egui::Area::new(Id::new("big_toast"))
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .order(egui::Order::Tooltip)
                    .interactable(false)
                    .show(ctx, |ui| {
                        egui::Frame::popup(ui.style())
                            .corner_radius(16.)
                            .inner_margin(margin)
                            .show(ui, |ui| {
                                ui.set_min_size(inner);
                                ui.set_max_width(inner.x);
                                ui.allocate_ui_with_layout(
                                    inner,
                                    egui::Layout::centered_and_justified(egui::Direction::TopDown),
                                    |ui| {
                                        ui.label(RichText::new(message).size(size).color(GREEN));
                                    },
                                );
                            });
                    });
                ctx.request_repaint_after(left.min(Duration::from_millis(100)));
            }
        }
    }
    /// The round notice: size, colour and place from Settings → Interaction.
    fn draw_round_message(&mut self, ctx: &egui::Context) {
        let Some((message, started, shown_at)) = self.round_message.clone() else {
            return;
        };
        let s = &self.lib.settings;
        let left = Duration::from_secs_f32(s.round_notice_secs.clamp(0.5, 60.))
            .saturating_sub(started.elapsed());
        // Or gone once this many new images have been shown.
        let enough = s.round_notice_images > 0
            && self.images_shown.saturating_sub(shown_at) >= u64::from(s.round_notice_images);
        let fade = if s.round_notice_fade {
            Duration::from_millis(u64::from(s.round_notice_fade_ms.min(5000)))
        } else {
            Duration::ZERO
        };
        let (alpha, left) = if left.is_zero() || enough {
            // Fading out, or gone.
            let since = self
                .round_fade_out
                .get_or_insert_with(Instant::now)
                .elapsed();
            if since >= fade {
                self.round_message = None;
                self.round_fade_out = None;
                return;
            }
            (
                1. - since.as_secs_f32() / fade.as_secs_f32(),
                Duration::ZERO,
            )
        } else if started.elapsed() < fade {
            (started.elapsed().as_secs_f32() / fade.as_secs_f32(), left)
        } else {
            (1., left)
        };
        if self.image_only() && !s.round_notice_image_only {
            return;
        }
        let (align, offset) = match s.round_notice_place.as_str() {
            "top" => (egui::Align2::CENTER_TOP, Vec2::new(0., 65.)),
            "bottom" => (egui::Align2::CENTER_BOTTOM, Vec2::new(0., -110.)),
            _ => (egui::Align2::CENTER_CENTER, Vec2::ZERO),
        };
        let c = s.round_notice_color;
        let opacity = s.round_notice_opacity.clamp(0.05, 1.) * alpha.clamp(0., 1.);
        let color =
            Color32::from_rgba_unmultiplied(c[0], c[1], c[2], (c[3] as f32 * opacity) as u8);
        let size = s.round_notice_size.clamp(10., 120.);
        egui::Area::new(Id::new("round_message"))
            .anchor(align, offset)
            .order(egui::Order::Tooltip)
            .interactable(false)
            .show(ctx, |ui| {
                let fill = ui.visuals().window_fill;
                egui::Frame::popup(ui.style())
                    .fill(fill.gamma_multiply(opacity))
                    .shadow(egui::epaint::Shadow::NONE)
                    .corner_radius(14.)
                    .inner_margin(size * 0.5)
                    .show(ui, |ui| {
                        ui.set_max_width(ctx.screen_rect().width() - 80.);
                        ui.label(RichText::new(message).size(size).color(color));
                    });
            });
        if alpha < 1. {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(left.min(Duration::from_millis(250)));
        }
    }
    fn initial_grid_normal(&self) -> bool {
        match self.lib.settings.grid_start_mode {
            crate::model::GridStartMode::Selection => false,
            crate::model::GridStartMode::Normal => true,
            crate::model::GridStartMode::LastUsed => self.lib.settings.grid_last_normal,
        }
    }
    /// Feedback for the selection buttons: grid flash and/or a large toast.
    fn selection_feedback(&mut self, button: &'static str, message: String) {
        if self.lib.settings.selection_flash {
            self.flash_button = Some((button, Instant::now()));
        }
        if self.lib.settings.selection_toast {
            self.big_toast = Some((message, Instant::now()));
        }
        self.tx.ctx.request_repaint();
    }
    /// Keep the selection about to be replaced or cleared for Restore selection.
    fn remember_selection(&mut self) {
        if !self.delete_selection.is_empty() || !self.tag_selection.is_empty() {
            self.last_selection = Some((self.delete_selection.clone(), self.tag_selection.clone()));
        }
    }
    /// A grid control button that briefly lights up after it acted.
    /// Clears the active selection: only the images on this page (`view`),
    /// or all of it.
    fn clear_selection(&mut self, view: bool) {
        self.remember_selection();
        let message = if view {
            let page: HashSet<PathBuf> = self.page_paths().0.into_iter().collect();
            let selection = self.active_selection();
            let before = selection.len();
            selection.retain(|p| !page.contains(p));
            format!(
                "Cleared {} selected images on this page",
                before - selection.len()
            )
        } else {
            self.active_selection().clear();
            "Selection cleared".into()
        };
        if self.move_mode {
            self.marks_changed(false);
        }
        self.selection_feedback("clear", message);
    }
    /// A grid control: a text button, or an icon in the grid icon bar (with
    /// its colour from the settings and `text` as the hover text). Buttons
    /// named by `selection_feedback` flash.
    #[allow(clippy::too_many_arguments)]
    fn grid_button(
        &mut self,
        ui: &mut egui::Ui,
        icons: bool,
        key: &'static str,
        icon: Icon,
        text: &str,
        active: bool,
        enabled: bool,
        danger: bool,
    ) -> egui::Response {
        let response = if icons {
            let color = self
                .lib
                .settings
                .grid_bar_colors
                .get(key)
                .map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]));
            ui.push_id(key, |ui| {
                self.hover
                    .icon_response(ui, icon, text, active, enabled, color, danger)
            })
            .inner
        } else {
            let rgba = |c: &[u8; 4]| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
            let fill = self.lib.settings.grid_text_colors.get(key).map(rgba);
            let color = self.lib.settings.grid_text_font_colors.get(key);
            let text = match color.filter(|_| enabled) {
                Some(c) => RichText::new(text)
                    .color(Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])),
                None => RichText::new(text),
            };
            // A box colour fills the button (the selected look stays for an
            // active one).
            let mut button = egui::Button::new(text).selected(active);
            if let Some(fill) = fill.filter(|_| !active) {
                button = button.fill(fill);
            }
            let response = ui.add_enabled(enabled, button);
            self.hover.watch(response, danger)
        };
        if let Some((which, since)) = self.flash_button {
            if which == key {
                let k = 1. - since.elapsed().as_secs_f32() / 0.45;
                if k <= 0. {
                    self.flash_button = None;
                } else {
                    ui.painter().rect_filled(
                        response.rect,
                        ui.style().visuals.widgets.inactive.corner_radius,
                        Color32::from_white_alpha((k * 170.) as u8),
                    );
                    ui.ctx().request_repaint();
                }
            }
        }
        response
    }
    /// Settings → Advanced → Window size diagnostics: draws the window's
    /// edges, a 100-point grid and the pointer as egui sees them, with the
    /// sizes winit, the surface and Windows report; changes and clicks go to
    /// data/noirview-window.log.
    fn window_diagnostics(&mut self, ctx: &egui::Context) {
        if !self.lib.settings.window_diagnostics {
            return;
        }
        let d = eframe::noirview_diag::window_diagnostics();
        let screen = ctx.screen_rect();
        let ppp = ctx.pixels_per_point();
        let (native, inner, outer, pointer, clicks) = ctx.input(|i| {
            let v = i.viewport();
            let clicks: Vec<Pos2> = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        ..
                    } => Some(*pos),
                    _ => None,
                })
                .collect();
            (
                v.native_pixels_per_point,
                v.inner_rect,
                v.outer_rect,
                i.pointer.latest_pos(),
                clicks,
            )
        });
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Debug,
            Id::new("window_diagnostics"),
        ));
        let faint = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 46));
        let label = Color32::from_rgb(170, 200, 255);
        let small = egui::FontId::monospace(10.);
        let mut x = 100.;
        while x < screen.max.x {
            painter.vline(x, screen.y_range(), faint);
            painter.text(
                Pos2::new(x + 2., screen.min.y + 2.),
                egui::Align2::LEFT_TOP,
                format!("{x:.0}"),
                small.clone(),
                label,
            );
            x += 100.;
        }
        let mut y = 100.;
        while y < screen.max.y {
            painter.hline(screen.x_range(), y, faint);
            painter.text(
                Pos2::new(screen.min.x + 2., y + 2.),
                egui::Align2::LEFT_TOP,
                format!("{y:.0}"),
                small.clone(),
                label,
            );
            y += 100.;
        }
        painter.rect_stroke(
            screen,
            0.,
            Stroke::new(3.0_f32, Color32::RED),
            egui::StrokeKind::Inside,
        );
        for corner in [
            screen.left_top(),
            screen.right_top(),
            screen.left_bottom(),
            screen.right_bottom(),
        ] {
            painter.rect_filled(
                Rect::from_center_size(corner, Vec2::splat(24.)),
                0.,
                Color32::RED,
            );
        }
        let yellow = Color32::from_rgb(255, 220, 0);
        if let Some(p) = pointer {
            painter.hline(screen.x_range(), p.y, Stroke::new(1.0_f32, yellow));
            painter.vline(p.x, screen.y_range(), Stroke::new(1.0_f32, yellow));
            painter.circle_stroke(p, 8., Stroke::new(2.0_f32, yellow));
        }
        let px = |v: Vec2| format!("{:.1} × {:.1}", v.x * ppp, v.y * ppp);
        let pair = |v: [u32; 2]| format!("{} × {}", v[0], v[1]);
        let rect = |r: Option<[i32; 4]>| {
            r.map_or("-".into(), |r| {
                format!(
                    "({}, {})–({}, {}) = {} × {}",
                    r[0],
                    r[1],
                    r[2],
                    r[3],
                    r[2] - r[0],
                    r[3] - r[1]
                )
            })
        };
        let egui_rect = |r: Option<Rect>| {
            r.map_or("-".into(), |r| {
                format!(
                    "({:.1}, {:.1}) {:.1} × {:.1} pt",
                    r.min.x,
                    r.min.y,
                    r.width(),
                    r.height()
                )
            })
        };
        let sizes = format!(
            "egui screen {:.1} × {:.1} pt (> {} px) ppp {:.4} native {}\n\
             winit at paint: inner {} outer {} scale {:.4} paint ppp {:.4}\n\
             surface {} · resized events {} (last {}) · resyncs {} · scale events {} ({:.4})\n\
             Windows client {} · window {} · DPI {}\n\
             egui inner {} · outer {}",
            screen.width(),
            screen.height(),
            px(screen.size()),
            ppp,
            native.map_or("-".into(), |n| format!("{n:.4}")),
            pair(d.paint_inner),
            pair(d.paint_outer),
            d.paint_scale,
            d.paint_ppp,
            pair(d.surface),
            d.resized_events,
            pair(d.last_resized),
            d.resyncs,
            d.scale_events,
            d.last_scale_event,
            rect(d.client_rect),
            rect(d.window_rect),
            d.dpi.map_or("-".into(), |v| v.to_string()),
            egui_rect(inner),
            egui_rect(outer),
        );
        let cursor = d
            .cursor
            .map_or("-".into(), |c| format!("{:.1}, {:.1} px", c[0], c[1]));
        let pointer_text = pointer.map_or("-".into(), |p| {
            format!(
                "{:.1}, {:.1} pt (> {:.1}, {:.1} px)",
                p.x,
                p.y,
                p.x * ppp,
                p.y * ppp
            )
        });
        let text = format!(
            "NoirView window diagnostics — Settings > Advanced > Window size diagnostics turns this off\n\
             {sizes}\npointer {pointer_text} · winit cursor {cursor} · frame {}",
            d.frames
        );
        let galley = painter.layout_no_wrap(text, egui::FontId::monospace(12.), Color32::WHITE);
        let at = Pos2::new(screen.center().x - galley.size().x / 2., screen.min.y + 30.);
        painter.rect_filled(
            Rect::from_min_size(at, galley.size()).expand(8.),
            4.,
            Color32::from_rgba_unmultiplied(0, 0, 0, 215),
        );
        painter.galley(at, galley, Color32::WHITE);
        if sizes != self.window_logged {
            self.window_line(&sizes.replace('\n', " | "));
            self.window_logged = sizes;
        }
        for c in clicks {
            self.window_line(&format!(
                "click {:.1}, {:.1} pt (> {:.1}, {:.1} px) winit cursor {cursor}",
                c.x,
                c.y,
                c.x * ppp,
                c.y * ppp
            ));
        }
    }
    /// One line in data/noirview-window.log (kept under 2 MiB).
    fn window_line(&self, line: &str) {
        let Some(dir) = self.store.as_ref().and_then(|s| s.path.parent()) else {
            return;
        };
        let path = dir.join("noirview-window.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 2 * 1024 * 1024) {
            let _ = std::fs::rename(&path, dir.join("noirview-window.old.log"));
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let now = chrono::Local::now().format("%H:%M:%S%.3f");
            let _ = writeln!(f, "{now} {line}");
        }
    }
    fn log_line(&self, line: &str) {
        if !self.lib.settings.diagnostic_log {
            return;
        }
        let Some(path) = self
            .store
            .as_ref()
            .and_then(|s| s.path.parent())
            .map(|p| p.join("noirview.log"))
        else {
            return;
        };
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let _ = writeln!(f, "{secs} {line}");
        }
    }
    /// Right button: a short click opens the context menu (egui), a drag is a
    /// gesture. The configured gesture closes the hover preview or the big
    /// image, or (optionally) opens the tile it started on.
    fn gesture_frame(&mut self, ctx: &egui::Context) {
        let (pressed, down, pos) = ctx.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Secondary),
                i.pointer.button_down(egui::PointerButton::Secondary),
                i.pointer.latest_pos(),
            )
        });
        if !self.lib.settings.gestures {
            self.gesture_track = None;
            return;
        }
        if pressed {
            self.gesture_track = pos.map(crate::gesture::Track::new);
        }
        if let (Some(track), Some(p)) = (&mut self.gesture_track, pos) {
            track.moved(p);
        }
        let s = self.lib.settings.clone();
        if down {
            if let Some(track) = self.gesture_track.as_ref().filter(|t| t.dragging()) {
                if s.gesture_trail && track.points.len() > 1 {
                    let c = s.gesture_trail_color;
                    ctx.layer_painter(egui::LayerId::new(
                        egui::Order::Tooltip,
                        Id::new("gesture_trail"),
                    ))
                    .add(egui::Shape::line(
                        track.points.clone(),
                        Stroke::new(
                            s.gesture_trail_width,
                            Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]),
                        ),
                    ));
                }
            }
            return;
        }
        // Button up: finish a track that was in progress.
        let Some(track) = self.gesture_track.take() else {
            return;
        };
        if !track.dragging() {
            return; // a click: the context menu handles it
        }
        let end = pos.unwrap_or(*track.points.last().unwrap());
        let (dx, dy, ms) = track.finish(end);
        let matched = s
            .gesture
            .matches(dx, dy, ms, s.gesture_min_px, s.gesture_max_ms);
        let start = track.points[0];
        let tile = (self.grid && s.gesture_opens_tile)
            .then(|| self.grid_tiles.iter().find(|(r, _)| r.contains(start)))
            .flatten()
            .map(|(_, p)| p.clone());
        let action = if !matched {
            "none"
        } else if self.preview.is_some() {
            self.preview = None;
            "close preview"
        } else if self.grid_viewer.is_some() {
            self.close_grid_viewer();
            "close big image"
        } else if let Some(path) = tile {
            self.open_grid_viewer(path);
            "open tile"
        } else {
            "no target"
        };
        self.log_line(&format!(
            "gesture dx={dx:.0} dy={dy:.0} ms={ms} matched={matched} action={action}"
        ));
    }
    /// Compare the open folder's images and shown keywords with the keyword
    /// index on a worker; the report arrives as `Event::IndexChecked`.
    fn check_index(&mut self) {
        // The open folder, or each open watched folder with its own images.
        let roots = match (&self.library, &self.folder) {
            (Some(roots), _) => roots.clone(),
            (None, Some(folder)) => vec![(folder.clone(), self.lib.settings.recursive)],
            _ => return,
        };
        let Some(database) = self
            .store
            .as_ref()
            .and_then(|s| s.path.parent())
            .map(|p| p.join("keyword-index.sqlite3"))
        else {
            self.dialog = Some(Dialog::Error(
                "No data folder: the keyword index is not in use.".into(),
            ));
            return;
        };
        let files: Vec<(PathBuf, BTreeSet<String>)> = self
            .files
            .iter()
            .map(|p| {
                let tags = self
                    .lib
                    .photos
                    .get(p)
                    .map(|m| m.tags.to_set())
                    .unwrap_or_default();
                (p.clone(), tags)
            })
            .collect();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = crate::keyword_index::KeywordIndex::open(&database)
                .and_then(|index| {
                    let mut all = crate::catalog::Check::default();
                    for root in &roots {
                        let own: Vec<_> = files
                            .iter()
                            .filter(|(p, _)| crate::folder::in_roots(std::slice::from_ref(root), p))
                            .cloned()
                            .collect();
                        all.merge(index.check(&root.0, root.1, &own)?);
                    }
                    Ok(all)
                })
                .map(|check| check.report())
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::IndexChecked(result));
        });
    }
    /// Sort the file list by the chosen key. Name/type sort here (over 20,000
    /// paths on a worker); metadata keys are read on a worker. Worker results
    /// arrive as Event::Sorted.
    fn sort_files(&mut self) {
        self.sort_request += 1;
        self.sort_keeps_view = false;
        let (key, desc) = (
            self.lib.settings.sort_key,
            self.lib.settings.sort_descending,
        );
        // Already in order (the usual case after a reopen): nothing to do.
        if crate::sorting::is_sorted(&self.files, key, desc) {
            return;
        }
        // Large lists sort on a worker too; small ones at once, so a small
        // folder does not visibly change order after opening.
        const WORKER_SORT_FROM: usize = 20_000;
        if key.needs_metadata() || self.files.len() > WORKER_SORT_FROM {
            let mut files = self.files.to_vec();
            let (tx, request) = (self.tx.clone(), self.sort_request);
            std::thread::spawn(move || {
                crate::sysinfo::lower_current_thread_priority();
                crate::sorting::sort(&mut files, key, desc);
                // Indexed here, not on the UI thread.
                let _ = tx.send(Event::Sorted(request, files.into()));
            });
        } else {
            self.files
                .reorder(|files| crate::sorting::sort(files, key, desc));
        }
    }
    fn open_grid_viewer(&mut self, path: PathBuf) {
        self.lib.last_image = Some(path.clone());
        self.current = Some(path.clone());
        self.grid_viewer = Some(path.clone());
        self.count_round(&path);
        self.viewer_press = None;
        self.magnifier.reset();
        self.panel = Panel::None;
        self.changed();
    }
    fn close_grid_viewer(&mut self) {
        self.grid_viewer = None;
        self.viewer_press = None;
        self.magnifier.reset();
        // The big image's panels and toolbar do not carry over to the grid
        // page (a locked toolbar stays).
        if !self.tag_mode {
            self.panel = Panel::None;
        }
        self.bar = false;
    }
    /// Big-image view from the grid: a short click (or the configured gesture)
    /// returns to the grid; a longer hold is left to the magnifier.
    fn grid_viewer_input(&mut self, ctx: &egui::Context, area: Rect) {
        let (pressed, released, pos) = ctx.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
            )
        });
        let over_popup = ctx.memory(|m| m.any_popup_open());
        // A press on a floating control (the trash button, the toolbar) is
        // that control's, not a click on the image that returns to the grid.
        let over_control = pos
            .and_then(|p| ctx.layer_id_at(p))
            .is_some_and(|layer| layer.order != egui::Order::Background);
        if pressed && !over_popup && !over_control {
            if let Some(p) = pos.filter(|p| area.contains(*p)) {
                self.viewer_press = Some((Instant::now(), p));
            }
        }
        if released {
            if let (Some((started, origin)), Some(end)) = (self.viewer_press.take(), pos) {
                let d = end - origin;
                let held = started.elapsed().as_millis();
                if crate::gesture::is_click(held, d.x, d.y, self.lib.settings.grid_hold_ms) {
                    // With a panel open (e.g. tags) the click closes it first.
                    if self.panel != Panel::None {
                        self.panel = Panel::None;
                    } else {
                        self.close_grid_viewer();
                    }
                }
            }
        }
    }
    /// How long a press waits before magnifying: no wait in the ordinary
    /// viewer; in the big image from the grid the hold time, unless the
    /// pointer has moved (not a click) or the user chose to magnify at once.
    fn magnifier_delay(&self, ctx: &egui::Context) -> Duration {
        let s = &self.lib.settings;
        if self.grid_viewer.is_none() || s.magnify_at_once {
            return Duration::ZERO;
        }
        let moved = s.magnify_on_move
            && self.viewer_press.is_some_and(|(_, origin)| {
                ctx.input(|i| i.pointer.interact_pos())
                    .is_some_and(|p| p.distance(origin) > crate::gesture::CLICK_SLOP)
            });
        if moved {
            Duration::ZERO
        } else {
            Duration::from_millis(s.grid_hold_ms)
        }
    }
    /// The selection the grid's Select all / Clear act on: the images chosen
    /// to move (Move on), to tag, or for the Recycle Bin.
    fn active_selection(&mut self) -> &mut crate::model::Selection {
        if self.move_mode {
            &mut self.move_selection
        } else if self.tag_mode {
            &mut self.tag_selection
        } else {
            &mut self.delete_selection
        }
    }
    fn select_paths(&mut self, paths: Vec<PathBuf>) {
        let other = self.tag_mode || self.move_mode;
        let marked = self.delete_selection.clone();
        let selection = self.active_selection();
        // Images marked for deletion cannot receive tags or be moved.
        selection.extend(paths.into_iter().filter(|p| !other || !marked.contains(p)));
        self.keep_marks_apart();
    }
    /// With marks kept apart: Select all for the Recycle Bin leaves out the
    /// images marked or chosen to move.
    fn keep_marks_apart(&mut self) {
        if self.move_mode {
            self.marks_changed(false);
        } else if !self.tag_mode && self.lib.settings.exclusive_marks {
            for p in self.marked.iter().chain(self.move_selection.iter()) {
                self.delete_selection.remove(p);
            }
        }
    }
    /// Every shown image into the active selection, without copying the
    /// list (a huge folder: a bit per image).
    fn select_all_shown(&mut self) {
        let files = self.files.clone();
        let (selection, trash) = if self.move_mode {
            (&mut self.move_selection, Some(&self.delete_selection))
        } else if self.tag_mode {
            (&mut self.tag_selection, Some(&self.delete_selection))
        } else {
            (&mut self.delete_selection, None)
        };
        let _old = selection.rekey(&files);
        // Images marked for deletion cannot receive tags or be moved.
        selection.add_shown(&self.visible, trash);
        self.keep_marks_apart();
    }
    /// Right-click menu of a grid tile. Favorite/Elite apply to the active
    /// selection when the clicked image belongs to it, otherwise to that image.
    fn grid_context_menu(&mut self, response: &egui::Response, path: &Path) {
        let selection = if self.tag_mode {
            &self.tag_selection
        } else {
            &self.delete_selection
        };
        let targets: Vec<PathBuf> = if selection.contains(path) {
            selection.iter().cloned().collect()
        } else {
            vec![path.to_path_buf()]
        };
        let suffix = if targets.len() > 1 {
            format!(" ({})", targets.len())
        } else {
            String::new()
        };
        let idle = !self.busy && !self.view_pending;
        response.context_menu(|ui| {
            if self
                .hover
                .button(ui, "Toggle fullscreen", self.fullscreen, true, false)
            {
                self.toggle_fullscreen(ui.ctx());
                ui.close_menu();
            }
            if self.hover.button(ui, "Close grid", false, true, false) {
                self.toggle_grid();
                ui.close_menu();
            }
            ui.separator();
            if self
                .hover
                .button(ui, "Move this image to Recycle Bin", false, idle, true)
            {
                self.request_delete(vec![path.to_path_buf()]);
                ui.close_menu();
            }
            let marked = self.delete_selection.len();
            if self.hover.button(
                ui,
                format!("Move selected to Recycle Bin ({marked})"),
                false,
                idle && marked > 0,
                true,
            ) {
                self.request_delete(self.delete_selection.iter().cloned().collect());
                ui.close_menu();
            }
            ui.separator();
            if self.hover.button(
                ui,
                format!("♥ Add to Favorites{suffix}"),
                false,
                idle,
                false,
            ) {
                self.mark_paths(&targets, false);
                ui.close_menu();
            }
            if self
                .hover
                .button(ui, format!("★ Add to Elite{suffix}"), false, idle, false)
            {
                self.mark_paths(&targets, true);
                ui.close_menu();
            }
            self.shared_menu_items(ui, path);
        });
    }
    /// Menu items shared by the image view and the grid: generation data,
    /// the recently viewed images and Exit.
    fn shared_menu_items(&mut self, ui: &mut egui::Ui, path: &Path) {
        if self.generation.as_ref().is_none_or(|(p, _)| p != path) {
            self.generation = Some((path.to_path_buf(), crate::comfy::read(path)));
        }
        // Only what the image really has: an empty prompt or seed is greyed
        // out (some files carry a generation block without them).
        let generation = self
            .generation
            .as_ref()
            .and_then(|(_, g)| g.clone())
            .filter(|g| {
                !g.positive.is_empty()
                    || !g.negative.is_empty()
                    || g.seed.as_ref().is_some_and(|s| !s.is_empty())
            });
        ui.separator();
        let copy = self.hover.button(
            ui,
            "Copy prompt(s) and seed",
            false,
            generation.is_some(),
            false,
        );
        let copy = copy.then_some(()).and(generation.as_ref());
        if let Some(g) = copy {
            ui.ctx().copy_text(g.clipboard());
            self.notify("Prompt and seed copied");
            self.copy_flash = Some((path.to_path_buf(), Instant::now()));
            ui.close_menu();
        }
        for (label, text, done) in [
            (
                "Copy positive prompt",
                generation.as_ref().map(|g| g.positive.clone()),
                "Positive prompt copied",
            ),
            (
                "Copy negative prompt",
                generation.as_ref().map(|g| g.negative.clone()),
                "Negative prompt copied",
            ),
        ] {
            let text = text.filter(|t| !t.is_empty());
            if self.hover.button(ui, label, false, text.is_some(), false) {
                if let Some(text) = text {
                    ui.ctx().copy_text(text);
                    self.notify(done);
                    self.copy_flash = Some((path.to_path_buf(), Instant::now()));
                }
                ui.close_menu();
            }
        }
        let seed = generation
            .as_ref()
            .and_then(|g| g.seed.clone())
            .filter(|s| !s.is_empty());
        if self
            .hover
            .button(ui, "Copy seed", false, seed.is_some(), false)
        {
            if let Some(seed) = seed {
                self.notify(format!("Seed {seed} copied"));
                ui.ctx().copy_text(seed);
                self.copy_flash = Some((path.to_path_buf(), Instant::now()));
            }
            ui.close_menu();
        }
        if self.hover.button(
            ui,
            "Show prompt and seed…",
            false,
            generation.is_some(),
            false,
        ) {
            // That image's, until closed.
            self.prompt_window = Some(path.to_path_buf());
            self.prompt_follows = false;
            ui.close_menu();
        }
        ui.separator();
        if self.hover.button(ui, "Copy file", false, true, false) {
            self.copy_file(path);
            ui.close_menu();
        }
        if self.hover.button(ui, "Copy image", false, true, false) {
            self.copy_image(path);
            ui.close_menu();
        }
        if self.hover.button(
            ui,
            format!("Recently viewed ({})", self.recent.len()),
            self.recent_open,
            !self.recent.is_empty(),
            false,
        ) {
            self.recent_open = true;
            ui.close_menu();
        }
        let restorable = self.restorable();
        if self.hover.button(
            ui,
            format!("Restore deleted ({restorable})"),
            false,
            restorable > 0 && !self.busy && !self.view_pending,
            false,
        ) {
            self.request_restore();
            ui.close_menu();
        }
        ui.menu_button("Profile", |ui| {
            let active = self.lib.settings.active_profile.clone();
            for name in self.profile_names() {
                let key = if name == NO_PROFILE {
                    String::new()
                } else {
                    name.clone()
                };
                if self
                    .hover
                    .button(ui, name.as_str(), key == active, true, false)
                {
                    self.pending_profile = Some(key);
                    ui.close_menu();
                }
            }
        });
        ui.separator();
        if self.hover.button(ui, "Exit NoirView", false, true, true) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            ui.close_menu();
        }
    }
    /// Shows an image from the recently viewed list.
    fn show_recent(&mut self, path: PathBuf) {
        if self.visible.position_of_path(&path).is_none() {
            // Another folder, or hidden by the filter: open it there (in the
            // open folder when it is below it).
            match (self.library.clone(), self.folder.clone()) {
                (Some(roots), _) if crate::folder::in_roots(&roots, &path) => {
                    self.open_library(roots, Some(path), false)
                }
                (None, Some(folder)) if crate::model::path_under(&path, &folder) => {
                    self.open_in(folder, path)
                }
                _ => self.open(path),
            }
        } else if self.grid {
            self.open_grid_viewer(path);
        } else if !self.busy && !self.view_pending {
            self.current = Some(path.clone());
            self.lib.last_image = Some(path);
            self.changed();
        }
    }
    fn recent_window(&mut self, ctx: &egui::Context) {
        if !self.recent_open {
            return;
        }
        let mut open = true;
        let mut close = false;
        let mut show = None;
        egui::Window::new("Recently viewed")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                const THUMB: Vec2 = Vec2::new(120., 80.);
                for path in self.recent.clone() {
                    let name = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    ui.horizontal(|ui| {
                        let (rect, response) = ui.allocate_exact_size(THUMB, Sense::click());
                        ui.painter()
                            .rect_filled(rect, 6., Color32::from_rgb(21, 26, 33));
                        let key = self.images.key(path.clone(), true);
                        if let Some((texture, dim)) = self.images.texture(&key) {
                            let size = Vec2::new(dim[0] as f32, dim[1] as f32);
                            let scale = (THUMB.x / size.x).min(THUMB.y / size.y);
                            ui.painter().image(
                                texture.id(),
                                Rect::from_center_size(rect.center(), size * scale),
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                                Color32::WHITE,
                            );
                        } else {
                            ui.put(rect, egui::Spinner::new());
                        }
                        if self
                            .hover
                            .watch(response.on_hover_text("Show this image"), false)
                            .clicked()
                        {
                            show = Some(path.clone());
                        }
                        ui.vertical(|ui| {
                            ui.set_width(300.);
                            ui.add(egui::Label::new(&name).truncate())
                                .on_hover_text(path.display().to_string());
                            ui.horizontal(|ui| {
                                if self.hover.button(ui, "Copy name", false, true, false) {
                                    ui.ctx().copy_text(name.clone());
                                    self.notify(format!("{name} copied"));
                                }
                                if self.hover.button(ui, "Show", false, true, false) {
                                    show = Some(path.clone());
                                }
                            });
                        });
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if self.hover.button(ui, "Copy all names", false, true, false) {
                        let names: Vec<String> = self
                            .recent
                            .iter()
                            .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into())
                            .collect();
                        ui.ctx().copy_text(names.join("\n"));
                        self.notify(format!("{} names copied", names.len()));
                    }
                    if self.hover.button(ui, "Close", false, true, false) {
                        close = true;
                    }
                });
            });
        if let Some(path) = show {
            self.show_recent(path);
            close = true;
        }
        if !open || close {
            self.recent_open = false;
        }
    }
    /// Remembers a shown image in the recently viewed list.
    fn record_recent(&mut self, path: &Path) {
        if self.recent.front().is_some_and(|p| p == path) {
            return;
        }
        self.recent.retain(|p| p != path);
        self.recent.push_front(path.to_path_buf());
        self.recent.truncate(RECENT);
    }
    /// Sort key and direction; used in the grid controls and in Settings.
    /// The sort keys as a text list: "Name ⏶" … The active one has a green
    /// ✔; clicking it turns its direction, clicking another chooses it.
    fn sort_choices(&mut self, ui: &mut egui::Ui) -> Option<(crate::sorting::SortKey, bool)> {
        let (key, desc) = (
            self.lib.settings.sort_key,
            self.lib.settings.sort_descending,
        );
        let mut chosen = None;
        ui.vertical(|ui| {
            for k in crate::sorting::SortKey::ALL {
                let active = k == key;
                let shown = active && desc;
                let mut job = egui::text::LayoutJob::default();
                let font = egui::TextStyle::Button.resolve(ui.style());
                let color = ui.visuals().text_color();
                job.append(
                    &sort_label(k, shown),
                    0.,
                    egui::TextFormat::simple(font.clone(), color),
                );
                if active {
                    job.append("  ✔", 0., egui::TextFormat::simple(font, GREEN));
                }
                let response = ui.add_enabled(
                    !self.busy,
                    egui::Button::new(job)
                        .frame(false)
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
                let response = self.hover.watch(response, false).on_hover_text(if active {
                    "Click to turn the direction (⏶ ascending, ⏷ descending)"
                } else {
                    "Sort by this (⏶ ascending; click again for ⏷ descending)"
                });
                if response.clicked() {
                    chosen = Some((k, if active { !desc } else { false }));
                }
            }
        });
        chosen
    }
    fn set_sort(&mut self, key: crate::sorting::SortKey, desc: bool) {
        let s = &mut self.lib.settings;
        if (key, desc) != (s.sort_key, s.sort_descending) {
            s.sort_key = key;
            s.sort_descending = desc;
            self.changed();
            self.sort_files();
            if !key.needs_metadata() {
                self.rebuild();
            }
        }
    }
    /// Hover preview (open after resting on a tile; closes from the top strip,
    /// the gesture or Escape) and the selection flash, drawn over the tiles.
    fn grid_overlays(&mut self, ui: &mut egui::Ui, area: Rect, hovered: Option<PathBuf>) {
        let s = self.lib.settings.clone();
        match (hovered, &self.hover_candidate) {
            (Some(p), Some((c, since))) if *c == p => {
                let delay = Duration::from_millis(s.hover_preview_ms);
                let rested = since.elapsed();
                if rested >= delay {
                    self.preview = Some(p);
                    self.preview_close = None;
                    self.hover_candidate = None;
                } else {
                    ui.ctx().request_repaint_after(delay - rested);
                }
            }
            (Some(p), _) => self.hover_candidate = Some((p, Instant::now())),
            (None, _) => self.hover_candidate = None,
        }
        let Some(path) = self.preview.clone() else {
            self.preview_close = None;
            self.preview_origin = None;
            return;
        };
        // Optionally the preview closes once the pointer has moved away from
        // where it opened.
        if s.preview_close_move_px > 0. {
            if let Some(p) = ui.ctx().pointer_hover_pos() {
                if self.preview_origin.as_ref().is_none_or(|(o, _)| *o != path) {
                    self.preview_origin = Some((path.clone(), p));
                }
                let moved = self.preview_origin.as_ref().is_some_and(|(_, at)| {
                    let d = p - *at;
                    let travelled = match s.preview_close_move_dir.as_str() {
                        "up" => -d.y,
                        "down" => d.y,
                        "left" => -d.x,
                        "right" => d.x,
                        _ => d.length(),
                    };
                    travelled > s.preview_close_move_px
                });
                if moved {
                    self.preview = None;
                    self.preview_close = None;
                    self.preview_origin = None;
                    return;
                }
            }
        }
        let frame = Rect::from_center_size(
            area.center(),
            area.size() * (s.preview_size / 100.).clamp(0.4, 1.),
        );
        // Swallow pointer input so tiles underneath do not react.
        ui.interact(
            frame,
            ui.id().with("hover_preview"),
            Sense::click_and_drag(),
        );
        let painter = ui.painter();
        painter.rect_filled(frame, 14., Color32::from_rgba_unmultiplied(8, 10, 14, 245));
        painter.rect_stroke(
            frame,
            14.,
            Stroke::new(1.0_f32, Color32::from_white_alpha(40)),
            egui::StrokeKind::Inside,
        );
        let inner = frame.shrink(14.);
        let image_area = Rect::from_min_max(inner.min, inner.max - Vec2::new(0., 22.));
        if let Some((texture, dim, _)) = self.images.display_texture(&path, true) {
            let factor =
                (image_area.width() / dim[0] as f32).min(image_area.height() / dim[1] as f32);
            let dest = Rect::from_center_size(
                image_area.center(),
                Vec2::new(dim[0] as f32, dim[1] as f32) * factor,
            );
            painter.image(
                texture.id(),
                dest,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                Color32::WHITE,
            );
        } else {
            painter.text(
                image_area.center(),
                egui::Align2::CENTER_CENTER,
                "Loading…",
                egui::FontId::proportional(14.),
                MUTED,
            );
        }
        painter.text(
            Pos2::new(inner.center().x, inner.bottom() - 8.),
            egui::Align2::CENTER_CENTER,
            path.file_name().unwrap_or_default().to_string_lossy(),
            egui::FontId::proportional(12.),
            MUTED,
        );
        // A left click (option), or resting on an enabled invisible strip at
        // the top / left / right of the window, closes the preview.
        if s.preview_close_click && ui.input(|i| i.pointer.primary_clicked()) {
            self.preview = None;
            self.preview_close = None;
            return;
        }
        let screen = ui.ctx().screen_rect();
        let px = s.preview_close_px;
        let at_edge = ui.ctx().pointer_hover_pos().is_some_and(|p| {
            (s.preview_close_top && p.y <= screen.top() + px)
                || (s.preview_close_left && p.x <= screen.left() + px)
                || (s.preview_close_right && p.x >= screen.right() - px)
        });
        if !at_edge {
            self.preview_close = None;
            return;
        }
        let since = *self.preview_close.get_or_insert_with(Instant::now);
        let delay = Duration::from_millis(s.preview_close_ms);
        if since.elapsed() >= delay {
            self.preview = None;
            self.preview_close = None;
        } else {
            ui.ctx().request_repaint_after(delay - since.elapsed());
        }
    }
    /// Tiles of the current page and of the next one, in the page order.
    fn page_paths(&mut self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let count = self.grid_count();
        let order = self.lib.settings.grid_page_order;
        if self.sequential_pages() {
            let page = |start: usize| self.visible.page(start, count);
            return (page(self.grid_start), page(self.grid_start + count));
        }
        self.grid_pages.sync(&self.visible, count, order);
        let (page, next) = self.grid_pages.current(&self.visible, count, order);
        // Images deleted meanwhile drop out of remembered pages.
        let present = |v: Vec<PathBuf>| {
            v.into_iter()
                .filter(|p| self.visible.position_of_path(p).is_some())
                .collect::<Vec<_>>()
        };
        (present(page), present(next))
    }
    fn grid_page(&mut self, next: bool) {
        self.preview = None;
        let count = self.grid_count();
        if self.move_grid_all() {
            // One page going on: a page (or a row) further, sliding.
            let columns = self.grid_columns.max(1);
            let step = if self.grid_scroll_row() {
                columns
            } else {
                count.div_ceil(columns) * columns
            };
            let rows = count.div_ceil(columns);
            let last = self.visible.len().div_ceil(columns).saturating_sub(rows) * columns;
            let start = self.grid_start / columns * columns;
            let to = if next {
                // Never backwards: after a deletion near the end the list can
                // end before the page shown.
                (start + step).min(last.max(start))
            } else {
                start.saturating_sub(step)
            };
            if to != start {
                // A row at a time: deleted tiles stay marked until their row
                // has left the screen (the marked page moves by a row).
                if step != columns || !self.shift_ghost_rows(next, columns, to) {
                    self.grid_ghosts = None;
                }
                let moved = (to as f32 - start as f32) / columns as f32;
                self.move_grid_scroll += moved * self.grid_row_height;
                self.grid_start = to;
            }
            return;
        }
        if !self.sequential_pages() {
            // Everything fits on one page: there is no other page to show.
            if self.visible.len() <= count {
                return;
            }
            self.grid_ghosts = None;
            // Optionally both directions draw a new page (no history).
            self.grid_pages
                .step(next || self.lib.settings.grid_random_both);
            return;
        }
        // Only the page still shown: ghosts of a page left meanwhile (Go to,
        // a jump) would turn from the wrong place.
        if let Some(g) = self
            .grid_ghosts
            .take()
            .filter(|g| g.start == self.grid_start)
        {
            // Images after a deleted one moved up into this page: the next page
            // starts where the shown (pre-deletion) page really ended.
            self.grid_start = if next {
                (g.start + g.count - g.deleted.len()).min(self.visible.len().saturating_sub(1))
            } else {
                g.start.saturating_sub(count)
            };
            return;
        }
        let wrap = self.lib.settings.grid_page_wrap && self.visible.len() > count;
        if next {
            if self.grid_start + count < self.visible.len() {
                self.grid_start += count;
            } else if wrap {
                self.grid_start = 0;
            }
        } else if self.grid_start == 0 && wrap {
            // The last page.
            self.grid_start = (self.visible.len() - 1) / count * count;
        } else {
            self.grid_start = self.grid_start.saturating_sub(count);
        }
    }
    /// The scrolling grid keeps its marked page while it is scrolled row by
    /// row, also after the marks have left the screen: its rows stay as they
    /// were laid out at the deletion (going back to the list's own rows
    /// would move every tile by the images deleted, or show a row again).
    /// A page left another way (the bar, keys, Go to) is given up.
    fn settle_ghosts(&mut self) {
        if self
            .grid_ghosts
            .as_ref()
            .is_some_and(|g| g.start != self.grid_start)
        {
            self.grid_ghosts = None;
        }
    }
    /// The marked page of the scrolling grid a row further: the row that
    /// leaves goes, the next row of the list comes. False at the list's
    /// start (the grid then scrolls as usual).
    fn shift_ghost_rows(&mut self, next: bool, columns: usize, to: usize) -> bool {
        let Some(mut g) = self
            .grid_ghosts
            .take()
            .filter(|g| g.start == self.grid_start && g.page.len() > columns)
        else {
            return false;
        };
        let live = |p: &&PathBuf| !g.deleted.contains(*p);
        let page = if next {
            // After the last image on screen that is still in the list.
            let from = g
                .page
                .iter()
                .rev()
                .find(live)
                .and_then(|p| self.visible.position_of_path(p))
                .map_or(to + g.page.len() - columns, |at| at + 1);
            let mut page = g.page[columns..].to_vec();
            page.extend(self.visible.page(from, columns));
            g.above.extend_from_slice(&g.page[..columns]);
            let keep = GHOST_ROWS_KEPT * columns;
            if g.above.len() > keep {
                g.above.drain(..g.above.len() - keep);
            }
            g.below.clear();
            page
        } else {
            let Some(first) = g
                .page
                .iter()
                .find(live)
                .and_then(|p| self.visible.position_of_path(p))
                .filter(|at| *at >= columns)
            else {
                return false;
            };
            // The bottom row leaves: a short last row of the list is all of it.
            let tail = match g.page.len() % columns {
                0 => columns,
                short => short,
            };
            let mut page = self.visible.page(first - columns, columns);
            page.extend_from_slice(&g.page[..g.page.len() - tail]);
            let mut below = g.page[g.page.len() - tail..].to_vec();
            below.extend(std::mem::take(&mut g.below));
            below.truncate(GHOST_ROWS_KEPT * columns);
            g.below = below;
            g.above.clear();
            page
        };
        // Marks still on screen, or sliding out.
        g.deleted
            .retain(|p| page.contains(p) || g.above.contains(p) || g.below.contains(p));
        let deleted = &g.deleted;
        g.textures.retain(|p, _| deleted.contains(p));
        g.page = page;
        g.start = to;
        self.grid_ghosts = Some(g);
        true
    }
    fn set_grid_count(&mut self, count: usize) {
        let count = count.clamp(1, crate::grid_layout::MAX_COUNT);
        if count != self.page_size_setting() {
            self.grid_ghosts = None;
            if self.move_grid.is_some() {
                self.lib.settings.move_grid_count = count;
            } else {
                self.lib.settings.thumbnail_count = count;
            }
            // Keep the first image of the current page on screen.
            let shown = self.grid_count();
            self.grid_start = self.grid_start / shown * shown;
            self.changed();
        }
    }
    /// The controls of the grid page in their order (settings decide some).
    /// The grid's controls in their order (Settings → Display → Bar
    /// buttons): the bar's items with the status at the end, then the
    /// group's, and how many are the bar's. Items only shown in some cases
    /// (page arrows, page-size buttons, …) are left out when not.
    fn grid_items(&self, icons: bool) -> (Vec<GridItem>, usize) {
        use GridItem::*;
        let s = &self.lib.settings;
        // The floating toolbar's other controls when it is hidden.
        let hidden = if icons {
            s.grid_hide_toolbar
        } else {
            s.grid_hide_toolbar_text
        };
        let shown = |item: GridItem| match item {
            PrevPage | NextPage => s.grid_page_arrows,
            Presets => !s.grid_presets.is_empty(),
            Folder | FloatingTrash => icons || hidden,
            Lock => icons && !s.grid_bar_fixed && self.move_grid.is_none(),
            _ => true,
        };
        let all = self.move_grid_all();
        let moving = self.move_grid.is_some();
        let trash = self.trash_grid();
        let shown = |item: GridItem| match item {
            // One page going on downwards: the arrows step it.
            PrevPage | NextPage if all => true,
            Folder | FloatingTrash if moving => false,
            // The trash grid: its images are the marks; Trash deletes them.
            Destination | KeepNames | MoveMarked | Move | Tags | SelectBoth | SelectView
            | SelectFolder | Clear | Restore
                if trash =>
            {
                false
            }
            Trash if trash => true,
            _ => shown(item),
        };
        let item = |key: &str| {
            if moving {
                move_grid_entry(key)
            } else {
                GRID_LAYOUT.iter().find(|b| b.0 == key)
            }
            .map(|b| b.4)
            .filter(|i| shown(*i))
        };
        let items = if moving {
            self.bar_items("move_grid", &move_grid_defaults())
        } else {
            self.bar_items("grid", &grid_defaults())
        };
        let (on_bar, grouped) = split_places(&items);
        let mut out: Vec<GridItem> = on_bar.iter().filter_map(|k| item(k)).collect();
        let mut group: Vec<GridItem> = grouped.iter().filter_map(|k| item(k)).collect();
        // The trash grid always has its Trash (even if hidden from the bar).
        if trash && !out.contains(&Trash) && !group.contains(&Trash) {
            out.push(Trash);
        }
        out.push(Status);
        let bar = out.len();
        out.append(&mut group);
        (out, bar)
    }
    /// The grid's controls (text buttons or the icon bar) on one line. Items
    /// that do not fit go behind a » button at the right, which shows them
    /// in a bar above (like a browser's bookmark bar).
    fn grid_controls(&mut self, ui: &mut egui::Ui, count: usize, icons: bool) {
        let (items, on_bar) = self.grid_items(icons);
        let spacing = ui.spacing().item_spacing.x;
        let available = ui.available_width();
        let row_height = CONTROLS_ROW;
        let width = |v: &Self, item: GridItem| {
            v.grid_item_widths
                .get(&(icons, item))
                .copied()
                .unwrap_or(40.)
        };
        // The group's items are always behind », with what does not fit.
        let total: f32 = items[..on_bar]
            .iter()
            .map(|i| width(self, *i) + spacing)
            .sum();
        let fit = if total <= available + spacing && on_bar == items.len() {
            items.len()
        } else {
            const MORE: f32 = 40.;
            let mut used = MORE;
            items[..on_bar]
                .iter()
                .take_while(|i| {
                    used += width(self, **i) + spacing;
                    used <= available
                })
                .count()
        };
        let mut more = None;
        let row = ui
            .horizontal(|ui| {
                // The row's height first: shorter widgets centre on it.
                ui.set_min_height(row_height);
                for item in &items[..fit] {
                    let rect = ui
                        .allocate_ui_with_layout(
                            Vec2::new(ui.available_width(), row_height),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| self.grid_item(ui, *item, icons, count),
                        )
                        .response
                        .rect;
                    self.grid_item_widths.insert((icons, *item), rect.width());
                }
                if fit < items.len() {
                    let open = self.grid_overflow;
                    let response = self.grid_button(
                        ui,
                        true,
                        "more",
                        Icon::More,
                        "More controls",
                        open,
                        true,
                        false,
                    );
                    if response.clicked() {
                        self.grid_overflow = !open;
                    }
                    more = Some(response.rect);
                }
            })
            .response
            .rect;
        // The bar around the row (the icon bar's frame, or the text panel's
        // margin): menus and the overflow bar open above it.
        // The padding of the overflow bar: the icon bar's frame margin.
        let margin = Vec2::new(12., 8.);
        // The icon bar's frame; the text controls have no frame, so their
        // top is the buttons' top (they are centred in the taller row).
        let bar = if icons {
            row.expand2(margin)
        } else {
            let inset = ((CONTROLS_ROW - button_height(ui)) / 2.).max(0.);
            row.expand2(Vec2::new(0., -inset))
        };
        self.controls_rect = Some(bar);
        match more {
            Some(button) if self.grid_overflow => {
                let ctx = ui.ctx().clone();
                let rest = items[fit..].to_vec();
                // Rows of the measured widths, never wider than the bar.
                let max = (bar.width() - 2. * margin.x).max(200.);
                let mut rows: Vec<Vec<GridItem>> = vec![vec![]];
                let mut used = 0.;
                for item in rest {
                    let w = width(self, item) + spacing;
                    if used + w > max && !rows.last().unwrap().is_empty() {
                        rows.push(vec![]);
                        used = 0.;
                    }
                    used += w;
                    rows.last_mut().unwrap().push(item);
                }
                let s = self.lib.settings.clone();
                let response = egui::Area::new(Id::new(("grid_overflow", icons)))
                    .pivot(egui::Align2::RIGHT_BOTTOM)
                    .fixed_pos(bar.right_top() - Vec2::new(0., 6.))
                    .constrain(true)
                    .order(egui::Order::Foreground)
                    .show(&ctx, |ui| {
                        let frame = if icons {
                            egui::Frame::NONE.fill(Color32::from_rgba_unmultiplied(
                                s.bar_color[0],
                                s.bar_color[1],
                                s.bar_color[2],
                                s.bar_color[3],
                            ))
                        } else {
                            egui::Frame::popup(ui.style())
                        };
                        frame
                            .corner_radius(if icons { 18. } else { 12. })
                            .inner_margin(egui::Margin::symmetric(margin.x as i8, margin.y as i8))
                            .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
                            .show(ui, |ui| {
                                for row in &rows {
                                    ui.horizontal(|ui| {
                                        ui.set_min_height(row_height);
                                        for item in row {
                                            let rect = ui
                                                .allocate_ui_with_layout(
                                                    Vec2::new(ui.available_width(), row_height),
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| self.grid_item(ui, *item, icons, count),
                                                )
                                                .response
                                                .rect;
                                            self.grid_item_widths
                                                .insert((icons, *item), rect.width());
                                        }
                                    });
                                }
                            });
                    })
                    .response;
                ctx.move_to_top(response.layer_id);
                // A press elsewhere closes it (not one inside, e.g. a menu).
                let menu = response.rect;
                let popup = self.popup_rect.filter(|_| self.popup.is_some());
                let elsewhere = ctx.input(|i| {
                    i.pointer.any_pressed()
                        && i.pointer.interact_pos().is_some_and(|p| {
                            !menu.contains(p)
                                && !button.contains(p)
                                && !popup.is_some_and(|r| r.contains(p))
                        })
                });
                if elsewhere && self.grid_menu.is_none() && self.clear_menu.is_none() {
                    self.grid_overflow = false;
                }
            }
            Some(_) => {}
            None => self.grid_overflow = false,
        }
        self.grid_menu_ui(ui.ctx());
    }
    /// One control of the grid's controls.
    fn grid_item(&mut self, ui: &mut egui::Ui, item: GridItem, icons: bool, count: usize) {
        use GridItem::*;
        let fixed = self.lib.settings.grid_bar_fixed_width;
        let ordered = self.sequential_pages();
        // The Move grid selects in normal mode too (a click shows the image).
        let selecting =
            (!self.grid_normal || self.move_grid.is_some()) && !self.busy && !self.view_pending;
        let b = |v: &mut Self, ui: &mut egui::Ui, key, icon, text: &str, active, enabled| {
            v.grid_button(ui, icons, key, icon, text, active, enabled, false)
                .clicked()
        };
        // Page arrows and the page-size bookmark look like the toolbar's in
        // both styles.
        let icon = |v: &mut Self, ui: &mut egui::Ui, key, icon, text: &str, enabled| {
            v.grid_button(ui, true, key, icon, text, false, enabled, false)
                .clicked()
        };
        match item {
            PrevPage | NextPage => {
                let (has_previous, has_next) = if ordered {
                    let wrap = self.lib.settings.grid_page_wrap && self.visible.len() > count;
                    (
                        self.grid_start > 0 || wrap,
                        self.grid_start + count < self.visible.len() || wrap,
                    )
                } else {
                    let more = self.visible.len() > count;
                    let back = if self.lib.settings.grid_random_both {
                        more
                    } else {
                        more && !self.grid_pages.at_start()
                    };
                    (back, more)
                };
                if item == PrevPage {
                    if icon(
                        self,
                        ui,
                        "prev_page",
                        Icon::Previous,
                        "Previous page",
                        has_previous,
                    ) {
                        self.grid_page(false);
                    }
                } else if icon(self, ui, "next_page", Icon::Next, "Next page", has_next) {
                    self.grid_page(true);
                }
            }
            Normal => {
                if b(
                    self,
                    ui,
                    "normal",
                    Icon::Eye,
                    "Normal",
                    self.grid_normal,
                    true,
                ) {
                    self.toggle_grid_normal();
                }
            }
            HoverPreview => {
                let preview = self.lib.settings.grid_hover_preview;
                if b(
                    self,
                    ui,
                    "hover_preview",
                    Icon::Preview,
                    "Hover preview",
                    preview,
                    true,
                ) {
                    self.lib.settings.grid_hover_preview = !preview;
                    if preview {
                        self.preview = None;
                    }
                    self.changed();
                }
            }
            Sort | Pages => {
                let (menu, key, icon, text) = if item == Sort {
                    let s = &self.lib.settings;
                    let text = format!("Sort: {}", sort_label(s.sort_key, s.sort_descending));
                    (GridMenu::Sort, "sort", Icon::Sort, text)
                } else {
                    let s = &self.lib.settings;
                    let text = format!(
                        "Pages: {}",
                        order_choice_label(s.grid_page_order, s.grid_random_both)
                    );
                    (GridMenu::Pages, "pages", Icon::Pages, text)
                };
                let open = self.grid_menu.is_some_and(|(m, _)| m == menu);
                let enabled = item == Pages || !self.busy;
                let r = self.grid_button(ui, icons, key, icon, &text, open, enabled, false);
                if r.clicked() {
                    self.grid_menu = (!open).then_some((menu, r.rect));
                }
            }
            Trash => {
                let marked = self.delete_selection.len();
                let r = self.grid_button(
                    ui,
                    icons,
                    "trash",
                    Icon::Trash,
                    &format!("Trash ({marked})"),
                    false,
                    selecting && marked > 0,
                    true,
                );
                if icons && marked > 0 {
                    count_badge(ui, r.rect, marked, RED);
                }
                if r.clicked() {
                    if self.trash_grid() {
                        self.request_delete(self.delete_marked());
                    } else {
                        self.request_delete(self.delete_selection.iter().cloned().collect());
                    }
                }
            }
            SelectBoth => {
                let r = self.grid_button(
                    ui,
                    icons,
                    "select",
                    Icon::SelectPage,
                    "Select this page (hold: all)",
                    false,
                    selecting,
                    false,
                );
                let (click, long) = self.hold_click(ui.ctx(), &r, "select_both");
                if click || long {
                    let paths = if long {
                        self.visible.all()
                    } else {
                        self.page_paths().0
                    };
                    self.remember_selection();
                    self.active_selection().clear();
                    self.select_paths(paths);
                    let n = self.active_selection().len();
                    self.selection_feedback(
                        "select",
                        if long {
                            format!("Selected all {n} images")
                        } else {
                            format!("Selected {n} images on this page")
                        },
                    );
                }
            }
            Destination => {
                let dest = &self.lib.settings.destination;
                let tip = if dest.as_os_str().is_empty() {
                    "Destination: none (click: choose; hold: favorite folders)".to_owned()
                } else {
                    format!(
                        "Destination: {} (click: choose; hold: favorite folders)",
                        dest.display()
                    )
                };
                let open = self.popup.is_some_and(|(p, _)| p == Popup::Destination);
                let r = self.grid_button(
                    ui,
                    icons,
                    "destination",
                    Icon::Folder,
                    &tip,
                    open,
                    !self.busy,
                    false,
                );
                let rect = r.rect;
                let (click, long) = self.hold_click(ui.ctx(), &r, "destination");
                if click {
                    self.pick("destination");
                }
                if long {
                    self.open_popup(Popup::Destination, rect);
                }
            }
            KeepNames => {
                let keep = self.lib.settings.move_keep_names;
                if b(
                    self,
                    ui,
                    "keep_names",
                    Icon::KeepNames,
                    if keep {
                        "Keeping the original file names (click: sequence names)"
                    } else {
                        "Sequence names (click: keep the original file names)"
                    },
                    keep,
                    true,
                ) {
                    self.lib.settings.move_keep_names = !keep;
                    self.changed();
                }
            }
            CancelMarked => {
                if b(
                    self,
                    ui,
                    "cancel_marked",
                    Icon::CloseGrid,
                    "Cancel (back to the image; the marks stay)",
                    false,
                    true,
                ) {
                    self.exit_move_grid();
                }
            }
            Profile => {
                let open = self.popup.is_some_and(|(p, _)| p == Popup::Profiles);
                let r = self.grid_button(
                    ui,
                    icons,
                    "profile",
                    Icon::Profile,
                    "Profile",
                    open,
                    true,
                    false,
                );
                let rect = r.rect;
                if r.on_hover_text("Profiles").clicked() {
                    self.toggle_profiles_popup(rect);
                }
            }
            GoTo => {
                let ordered_pages = self.sequential_pages();
                let r = self.grid_button(
                    ui,
                    icons,
                    "goto",
                    Icon::GoTo,
                    "Page 1",
                    self.popup.is_some_and(|(p, _)| p == Popup::GoTo),
                    ordered_pages && self.visible.len() > count,
                    false,
                );
                let r = r.on_hover_text("Go to page 1; hold to type a page");
                let (click, long) = self.hold_click(ui.ctx(), &r, "goto");
                if click {
                    self.go_to(1);
                }
                if long {
                    self.open_popup(Popup::GoTo, r.rect);
                }
            }
            Undo => {
                let restorable = self.restorable();
                let r = self.grid_button(
                    ui,
                    icons,
                    "undo",
                    Icon::Undo,
                    &format!("Restore deleted ({restorable})"),
                    false,
                    restorable > 0 && !self.busy,
                    false,
                );
                if icons && restorable > 0 {
                    count_badge(ui, r.rect, restorable, MOVE_BLUE);
                }
                if r.clicked() {
                    self.request_restore();
                }
            }
            Tags => {
                let r = self.grid_button(
                    ui,
                    icons,
                    "tags",
                    Icon::Tag,
                    "Tags",
                    self.tag_mode,
                    selecting,
                    false,
                );
                // The tag palette opens centred on this button.
                self.tags_anchor = Some(r.rect.center().x);
                if r.clicked() {
                    self.toggle_grid_tags();
                }
            }
            SelectView => {
                if b(
                    self,
                    ui,
                    "select_view",
                    Icon::SelectPage,
                    "Select all (view)",
                    false,
                    selecting,
                ) {
                    let page = self.page_paths().0;
                    self.remember_selection();
                    self.active_selection().clear();
                    self.select_paths(page);
                    let n = self.active_selection().len();
                    self.selection_feedback(
                        "select_view",
                        format!("Selected {n} images on this page"),
                    );
                }
            }
            SelectFolder => {
                if b(
                    self,
                    ui,
                    "select_folder",
                    Icon::SelectAll,
                    "Select all (folder)",
                    false,
                    selecting,
                ) {
                    self.remember_selection();
                    self.active_selection().clear();
                    self.select_all_shown();
                    let n = self.active_selection().len();
                    self.selection_feedback(
                        "select_folder",
                        format!("Selected all {n} images in the folder"),
                    );
                }
            }
            Clear => {
                let any = !self.active_selection().is_empty();
                let response = self.grid_button(
                    ui,
                    icons,
                    "clear",
                    Icon::ClearSelection,
                    "Clear selection",
                    false,
                    selecting && any,
                    false,
                );
                let response = if icons {
                    response.on_hover_text("Hold for: this page only / the whole folder")
                } else {
                    response
                };
                self.clear_selection_hold(ui, &response, selecting && any);
            }
            Restore => {
                let restorable = selecting && self.last_selection.is_some();
                if b(
                    self,
                    ui,
                    "restore",
                    Icon::Restore,
                    "Restore selection",
                    false,
                    restorable,
                ) {
                    if let Some((trash, tags)) = self.last_selection.take() {
                        let n = trash.len() + tags.len();
                        self.delete_selection = trash
                            .iter()
                            .filter(|p| self.visible.position_of_path(p).is_some())
                            .cloned()
                            .collect();
                        self.tag_selection = tags
                            .iter()
                            .filter(|p| self.visible.position_of_path(p).is_some())
                            .cloned()
                            .collect();
                        if !self.tag_selection.is_empty() && !self.tag_mode {
                            self.tag_mode = true;
                            self.panel = Panel::Tags;
                        }
                        self.selection_feedback("restore", format!("Restored {n} selected images"));
                    }
                }
            }
            CloseGrid => {
                if b(
                    self,
                    ui,
                    "close_grid",
                    Icon::CloseGrid,
                    "Close grid",
                    false,
                    true,
                ) {
                    self.toggle_grid();
                }
            }
            Fullscreen => {
                if b(
                    self,
                    ui,
                    "fullscreen",
                    Icon::Fullscreen,
                    "Fullscreen",
                    self.fullscreen,
                    true,
                ) {
                    self.toggle_fullscreen(ui.ctx());
                }
            }
            Size => {
                vline(ui);
                if !icons {
                    ui.label("Images");
                }
                let round = self.round_full_setting();
                let available = self.visible.len();
                if let Some(area) = self.grid_area {
                    let text = if icons {
                        "Fewer images per page"
                    } else {
                        "−"
                    };
                    if b(self, ui, "fewer", Icon::Minus, text, false, count > 1) {
                        self.set_grid_count(crate::grid_layout::step(
                            count, false, round, available, area,
                        ));
                    }
                }
                let mut edited = count;
                let value =
                    egui::DragValue::new(&mut edited).range(1..=crate::grid_layout::MAX_COUNT);
                // Fixed width: the bar does not grow when 9 becomes 10.
                let response = if fixed {
                    ui.add_sized([40., button_height(ui)], value)
                } else {
                    ui.add(value)
                };
                self.hover.watch(response, false);
                if edited != count {
                    self.set_grid_count(edited);
                }
                if let Some(area) = self.grid_area {
                    let text = if icons { "More images per page" } else { "+" };
                    let more = count < crate::grid_layout::MAX_COUNT;
                    if b(self, ui, "more", Icon::Plus, text, false, more) {
                        self.set_grid_count(crate::grid_layout::step(
                            count, true, round, available, area,
                        ));
                    }
                }
                let presets = &self.lib.settings.grid_presets;
                let room = !presets.contains(&count) && presets.len() < 8;
                if icon(
                    self,
                    ui,
                    "add_size",
                    Icon::AddPageSize,
                    "Add a button for this page size",
                    room,
                ) {
                    let p = &mut self.lib.settings.grid_presets;
                    p.push(count);
                    p.sort_unstable();
                    self.changed();
                }
            }
            Presets => {
                // Quick page sizes; right-click removes one.
                for n in self.lib.settings.grid_presets.clone() {
                    let response = ui.add(egui::Button::new(n.to_string()).selected(n == count));
                    let response = self.hover.watch(response, false);
                    if response.clicked() {
                        self.set_grid_count(n);
                    }
                    if response.secondary_clicked() {
                        if self.lib.settings.confirm_preset_remove {
                            self.dialog = Some(Dialog::RemovePreset(n));
                        } else {
                            self.lib.settings.grid_presets.retain(|p| *p != n);
                            self.changed();
                        }
                    }
                    response.on_hover_text("Right-click to remove");
                }
            }
            Move | MoveMarked => {
                vline(ui);
                let movable = !self.visible.is_empty() && !self.busy && !self.view_pending;
                let marked = self.move_grid.is_some();
                let text = match (icons, self.move_mode) {
                    (_, true) => "Move the selected images (hold to stop selecting)",
                    (true, false) if marked => "Move all marked images (hold: Move selected)",
                    (true, false) => "Move all folder images (hold: Move selected)",
                    (false, false) => "Move all…",
                };
                // Move selected mode turns the whole button blue, like the
                // chosen tiles' borders.
                let response = if self.move_mode {
                    if icons {
                        self.hover.icon_response(
                            ui,
                            Icon::Move,
                            text,
                            true,
                            movable,
                            Some(MOVE_BLUE),
                            false,
                        )
                    } else {
                        let label = RichText::new("Move selected…").color(MOVE_BLUE);
                        let response =
                            ui.add_enabled(movable, egui::Button::new(label).selected(true));
                        self.hover.watch(response, false).on_hover_text(text)
                    }
                } else {
                    self.grid_button(ui, icons, "move", Icon::Move, text, false, movable, false)
                };
                if icons && self.move_mode && !self.move_selection.is_empty() {
                    count_badge(ui, response.rect, self.move_selection.len(), MOVE_BLUE);
                }
                self.move_button(ui, &response);
            }
            Filter => {
                let filtering = self.filter.active();
                let text = match (icons, filtering) {
                    (_, true) => "Filter on: click to clear it",
                    (true, false) => "Filter",
                    (false, false) => "Filter…",
                };
                let open = filtering || self.panel == Panel::Filter;
                if b(self, ui, "filter", Icon::Filter, text, open, true) {
                    self.filter_clicked();
                }
            }
            Folder => {
                let text = if icons {
                    "Open folder"
                } else {
                    "Open folder…"
                };
                let r = self.grid_button(
                    ui,
                    icons,
                    "folder",
                    Icon::Folder,
                    text,
                    self.popup.is_some_and(|(p, _)| p == Popup::Favorites),
                    !self.busy,
                    false,
                );
                let r = r.on_hover_text("Open a folder; hold for the favorite folders");
                self.folder_button(ui.ctx(), &r);
            }
            FloatingTrash => {
                let float = self.delete_float();
                if b(
                    self,
                    ui,
                    "floating_trash",
                    Icon::FloatingTrash,
                    "Floating trash button",
                    float,
                    true,
                ) {
                    self.set_delete_float(!float);
                }
            }
            Lock => {
                let locked = self.bar_locked();
                let (icon, text) = if locked {
                    (Icon::Lock, "Unlock the bar")
                } else {
                    (
                        Icon::Unlock,
                        "Lock the bar: it stays open at the bottom edge",
                    )
                };
                if b(self, ui, "lock", icon, text, locked, true) {
                    self.set_bar_locked(!locked);
                    self.changed();
                }
            }
            Status => {
                vline(ui);
                self.grid_status(ui, count, icons || fixed, fixed);
            }
        }
    }
    /// Page number, timings, background caching and the click hint. Compact:
    /// one short line (timings on hover); fixed: widths that do not change
    /// from page to page.
    fn grid_status(&mut self, ui: &mut egui::Ui, count: usize, compact: bool, fixed: bool) {
        let ordered = self.sequential_pages();
        let pages = self.visible.len().div_ceil(count).max(1);
        let suffix = if ordered {
            String::new()
        } else {
            format!(
                " ({})",
                page_order_label(self.lib.settings.grid_page_order).to_lowercase()
            )
        };
        // After a deletion a page may start between multiples of the size.
        let n = if ordered {
            (self.grid_start.div_ceil(count) + 1).min(pages)
        } else {
            // Random pages have no fixed place: count them round by round
            // through the folder's number of pages.
            (self.grid_pages.number() - 1) % pages + 1
        };
        // 01, 02, … (as many digits as the page count, at least two).
        let digits = pages.to_string().len().max(2);
        let font = egui::TextStyle::Body.resolve(ui.style());
        let fixed_label = |ui: &mut egui::Ui, text: String, widest: String, always: bool| {
            let width = ui.fonts(|f| f.layout_no_wrap(widest, font.clone(), MUTED).size().x);
            let label = egui::Label::new(RichText::new(text).color(MUTED));
            if fixed || always {
                ui.allocate_ui_with_layout(
                    Vec2::new(width + 2., ui.spacing().interact_size.y),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        // Takes the room of the widest value, not its own.
                        ui.set_min_width(width + 2.);
                        ui.add(label)
                    },
                )
                .inner
            } else {
                ui.add(label)
            }
        };
        // As wide as the last page's number needs.
        let page = fixed_label(
            ui,
            format!("Page {n:0digits$} / {pages:0digits$}{suffix}"),
            // The most pages there can be (one image per page).
            {
                let most = self.visible.len().max(1);
                let digits = most.to_string().len().max(2);
                format!("Page {most:0digits$} / {most:0digits$}{suffix}")
            },
            false,
        );
        if compact {
            if let Some((_, _, Some((took, prepared)))) = self.grid_timer {
                let mut text = format!("Loaded in {} ms", took.as_millis());
                if let Some(prepared) = prepared {
                    text += &format!(" · prepared in {} ms", prepared.as_millis());
                }
                page.on_hover_text(text);
            }
        } else if let Some((_, _, Some((took, prepared)))) = self.grid_timer {
            ui.label(RichText::new(format!("· loaded in {} ms", took.as_millis())).color(MUTED))
                .on_hover_text("Time from page change until every thumbnail on the page was shown");
            if let Some(prepared) = prepared {
                ui.label(
                    RichText::new(format!("· prepared in {} ms", prepared.as_millis()))
                        .color(MUTED),
                )
                .on_hover_text("Time the workers spent preparing this page's thumbnails (reading, decoding, resizing, upload), also when the page was prepared in advance. Overlapping work is counted once.");
            }
        }
        if let Some(p) = self.images.pregen_progress() {
            if p.full {
                ui.label(RichText::new("· thumbnail cache full").color(MUTED))
                    .on_hover_text("Increase Settings > Performance > Thumbnail disk cache to cache the whole folder");
            } else if p.done < p.total {
                // Progress advances in the background; refresh it gently.
                ui.ctx().request_repaint_after(Duration::from_millis(500));
                let now = Instant::now();
                if !crate::pregen::quiet() {
                    self.pregen_paused_at = Some(now);
                }
                let paused = if paused_shown(self.pregen_paused_at, now) {
                    ui.ctx().request_repaint_after(PAUSED_HELD);
                    " (paused)"
                } else {
                    ""
                };
                let what = if self
                    .visible
                    .first()
                    .is_some_and(|path| self.lib.settings.first_views_for(&path))
                {
                    "first views"
                } else {
                    "thumbnails"
                };
                let (text, widest) = if compact {
                    (
                        format!("· cache {}%{paused}", p.done * 100 / p.total.max(1)),
                        "· cache 100% (paused)".to_owned(),
                    )
                } else {
                    (
                        format!("· caching {what} {} / {}{paused}", p.done, p.total),
                        format!("· caching {what} {} / {} (paused)", p.total, p.total),
                    )
                };
                // The bar keeps its width when *(paused)* comes and goes.
                fixed_label(ui, text, widest, true)
                    .on_hover_text("Aggressive image loading: background pass over the open folder. Pauses while you use NoirView, while the window is not active and during keyword indexing.");
            }
        }
        if !compact {
            let hint = if self.grid_normal {
                "· Click an image to view it"
            } else if self.tag_mode {
                "· Select images to tag"
            } else {
                "· Select images to delete"
            };
            fixed_label(
                ui,
                hint.to_owned(),
                "· Select images to delete".to_owned(),
                false,
            );
        }
    }
    /// Sort and page-order choices of the grid icon bar, above their icon.
    fn grid_menu_ui(&mut self, ctx: &egui::Context) {
        use crate::model::Order;
        let Some((menu, button)) = self.grid_menu else {
            return;
        };
        let mut done = false;
        let rect = above(
            ctx,
            Id::new("grid_bar_menu"),
            self.bar_anchor(button),
            |ui| {
                ui.horizontal(|ui| match menu {
                    GridMenu::Sort => {
                        // Stays open: a second click turns the direction.
                        if let Some((k, desc)) = self.sort_choices(ui) {
                            self.set_sort(k, desc);
                        }
                    }
                    GridMenu::Pages => {
                        let s = &self.lib.settings;
                        let current = (s.grid_page_order, s.grid_random_both);
                        for (o, no_history) in ORDER_CHOICES {
                            let active = o == current.0
                                && (o == Order::Sequential || no_history == current.1);
                            let label = order_choice_label(o, no_history);
                            if self.hover.button(ui, label, active, true, false) {
                                self.set_page_order(o);
                                if o != Order::Sequential {
                                    self.lib.settings.grid_random_both = no_history;
                                }
                                self.changed();
                                done = true;
                            }
                        }
                    }
                });
            },
        );
        let elsewhere = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !rect.contains(p) && !button.contains(p))
        });
        if done || elsewhere {
            self.grid_menu = None;
        }
    }
    fn move_all_clicked(&mut self) {
        let s = &self.lib.settings;
        let plan = MovePlan::new(
            self.files.to_vec(),
            s.move_keep_names,
            false,
            &s.destination,
            (s.move_digits, s.move_fill_gaps),
        );
        self.dialog = Some(Dialog::Move(plan));
    }
    /// A click on the grid's Move button.
    fn move_clicked(&mut self) {
        if self.move_grid.is_some() && !(self.move_mode && !self.move_selection.is_empty()) {
            if self.move_mode {
                self.move_mode = false;
            } else {
                self.move_marked();
            }
        } else if !self.move_mode {
            self.move_all_clicked();
        } else if self.move_selection.is_empty() {
            self.move_mode = false;
        } else {
            let sources: Vec<PathBuf> = self
                .visible
                .all()
                .into_iter()
                .filter(|p| self.move_selection.contains(p))
                .collect();
            let s = &self.lib.settings;
            let mut plan = MovePlan::new(
                sources,
                s.move_keep_names,
                true,
                &s.destination,
                (s.move_digits, s.move_fill_gaps),
            );
            plan.marked = self.move_grid.is_some();
            self.dialog = Some(Dialog::Move(plan));
        }
    }
    /// The grid's Move button: a click moves the folder (or, in Move selected
    /// mode, the chosen images); holding switches Move selected mode.
    fn move_button(&mut self, ui: &mut egui::Ui, response: &egui::Response) {
        let long = self.move_hold.is_some_and(|(_, done)| done);
        if response.clicked() && !long {
            self.move_clicked();
        }
        if response.is_pointer_button_down_on() {
            let hold = Duration::from_millis(self.lib.settings.grid_hold_ms);
            let (since, done) = self.move_hold.get_or_insert((Instant::now(), false));
            if !*done {
                let held = since.elapsed();
                if held >= hold {
                    *done = true;
                    self.toggle_move_mode();
                } else {
                    ui.ctx().request_repaint_after(hold - held);
                }
            }
        } else {
            self.move_hold = None;
        }
    }
    fn toggle_move_mode(&mut self) {
        self.move_mode = !self.move_mode;
        if self.move_mode {
            self.grid_normal = false;
            if self.tag_mode {
                self.toggle_grid_tags();
            }
        } else {
            self.move_selection.clear();
            self.marks_changed(false);
        }
    }
    /// The Filter control: clears an active filter, otherwise opens the
    /// filter panel.
    fn filter_clicked(&mut self) {
        if self.filter.active() {
            self.filter = Filter::default();
            self.panel = Panel::None;
            self.rebuild();
        } else {
            self.draft_filter = Filter::default();
            self.switch_panel(Panel::Filter);
        }
    }
    /// The toolbar's browsing order choice, above its icon.
    fn order_chooser(&mut self, ctx: &egui::Context) {
        use crate::model::Order;
        let Some(button) = self.order_menu.filter(|_| self.toolbar_shown()) else {
            self.order_menu = None;
            return;
        };
        let mut done = false;
        let rect = above(ctx, Id::new("order_chooser"), button.center_top(), |ui| {
            ui.horizontal(|ui| {
                let s = &self.lib.settings;
                let current = (s.order, s.random_wheel_both);
                for (o, no_history) in ORDER_CHOICES {
                    let active =
                        o == current.0 && (o == Order::Sequential || no_history == current.1);
                    let label = order_choice_label(o, no_history);
                    if self.hover.button(ui, label, active, true, false) {
                        self.lib.settings.order = o;
                        if o != Order::Sequential {
                            self.lib.settings.random_wheel_both = no_history;
                        }
                        self.sync_history_limit();
                        self.changed();
                        done = true;
                    }
                }
            });
        });
        let elsewhere = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !rect.contains(p) && !button.contains(p))
        });
        if done || elsewhere {
            self.order_menu = None;
        }
    }
    fn set_page_order(&mut self, order: crate::model::Order) {
        if order != self.lib.settings.grid_page_order {
            self.lib.settings.grid_page_order = order;
            self.grid_ghosts = None;
            self.changed();
        }
    }
    /// Clear selection: a click clears everything; holding opens the
    /// choices (this page / the whole folder) above the button.
    fn clear_selection_hold(
        &mut self,
        ui: &mut egui::Ui,
        response: &egui::Response,
        enabled: bool,
    ) {
        let long = self.clear_hold.is_some_and(|(_, opened)| opened);
        if response.clicked() && !long {
            self.clear_selection(false);
        }
        if response.is_pointer_button_down_on() {
            let hold = Duration::from_millis(self.lib.settings.grid_hold_ms);
            let (since, opened) = self.clear_hold.get_or_insert((Instant::now(), false));
            if !*opened {
                let held = since.elapsed();
                if held >= hold {
                    *opened = true;
                    self.clear_menu = Some(response.rect);
                } else {
                    ui.ctx().request_repaint_after(hold - held);
                }
            }
        } else {
            self.clear_hold = None;
        }
        if !enabled {
            self.clear_menu = None;
        }
        if let Some(button) = self.clear_menu {
            let mut chosen = None;
            let menu = above(
                ui.ctx(),
                Id::new("clear_selection_choices"),
                self.bar_anchor(button),
                |ui| {
                    ui.horizontal(|ui| {
                        if self
                            .hover
                            .button(ui, "Clear selected (view)", false, true, false)
                        {
                            chosen = Some(true);
                        }
                        if self
                            .hover
                            .button(ui, "Clear selected (folder)", false, true, false)
                        {
                            chosen = Some(false);
                        }
                    });
                },
            );
            // A press anywhere else closes the choices.
            let elsewhere = ui.ctx().input(|i| {
                i.pointer.any_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|p| !menu.contains(p) && !button.contains(p))
            });
            if let Some(view) = chosen {
                self.clear_selection(view);
            }
            if chosen.is_some() || elsewhere {
                self.clear_menu = None;
            }
        }
    }
    /// The grid's controls as an icon bar in the toolbar's style: always
    /// shown, or opened at the bottom edge like the toolbar.
    fn grid_icon_bar(&mut self, ctx: &egui::Context) {
        if !self.grid_icon_bar_shown() {
            return;
        }
        let s = self.lib.settings.clone();
        let id = Id::new("grid_icon_bar");
        let previous = ctx.memory(|m| m.area_rect(id));
        let height = previous.map_or(62., |r| r.height());
        let highest = (ctx.screen_rect().height() - height - 8.).max(0.);
        let bottom = s.grid_bar_bottom.clamp(0., highest);
        let width = (ctx.screen_rect().width() - 48.).max(300.);
        egui::Area::new(id)
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0., -bottom))
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(
                        s.bar_color[0],
                        s.bar_color[1],
                        s.bar_color[2],
                        s.bar_color[3],
                    ))
                    .corner_radius(18.)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        let count = self.grid_count();
                        self.grid_controls(ui, count, true);
                    });
            });
    }
    fn on_grid_page(&self) -> bool {
        self.grid && self.grid_viewer.is_none()
    }
    /// Above a control of the grid's bars: over the bar's edge, not over the
    /// button inside it.
    fn bar_anchor(&self, button: Rect) -> Pos2 {
        let top = self
            .controls_rect
            .map_or(button.top(), |bar| bar.top().min(button.top()));
        Pos2::new(button.center().x, top)
    }
    fn grid_icon_bar_shown(&self) -> bool {
        self.on_grid_page() && self.grid_icons() && (self.grid_bar_fixed() || self.bar)
    }
    /// The floating toolbar is drawn: open, and not replaced by the grid's
    /// icon bar on the grid page.
    fn toolbar_shown(&self) -> bool {
        let s = &self.lib.settings;
        // The Move grid has only its own bar.
        let hidden = self.move_grid.is_some()
            || if s.grid_bar_icons {
                s.grid_hide_toolbar
            } else {
                s.grid_hide_toolbar_text
            };
        self.bar && !(self.on_grid_page() && hidden)
    }
    /// The top of the highest bar at the bottom (toolbar or grid icon bar),
    /// for placing panels above them.
    fn bars_top(&self, ctx: &egui::Context) -> Option<f32> {
        let rect = |name: &str| ctx.memory(|m| m.area_rect(Id::new(name)));
        let toolbar = rect("toolbar").filter(|_| self.toolbar_shown());
        let grid = rect("grid_icon_bar").filter(|_| self.grid_icon_bar_shown());
        // The text controls at the bottom of the grid page.
        let s = &self.lib.settings;
        let text = self
            .controls_rect
            .filter(|_| self.on_grid_page() && !self.grid_icons() && !s.grid_controls_top);
        [toolbar, grid, text]
            .into_iter()
            .flatten()
            .map(|r| r.top())
            .reduce(f32::min)
    }
    /// The toolbar of the big image opened from the grid: delete (always
    /// asks), tags, fullscreen, prompt and seed, lock.
    fn big_image_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let items = self.bar_items("big", &big_defaults());
        let (on_bar, grouped) = split_places(&items);
        for key in &on_bar {
            self.big_item(ui, ctx, key);
        }
        self.group_button(ui, "big", !grouped.is_empty());
    }
    /// One button of the big image's bar.
    fn big_item(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, key: &str) {
        let Some(path) = self.grid_viewer.clone() else {
            return;
        };
        let idle = !self.busy && !self.view_pending;
        match key {
            "trash" => {
                if self
                    .hover
                    .icon_response(
                        ui,
                        Icon::Trash,
                        "Move this image to Recycle Bin",
                        false,
                        idle,
                        None,
                        true,
                    )
                    .clicked()
                {
                    self.dialog = Some(Dialog::Delete(vec![path.clone()]));
                }
            }
            "tags" => {
                if self
                    .hover
                    .icon(ui, Icon::Tag, "Tags", self.panel == Panel::Tags, idle)
                {
                    self.switch_panel(Panel::Tags);
                }
            }
            "fullscreen" => {
                if self
                    .hover
                    .icon(ui, Icon::Fullscreen, "Fullscreen", self.fullscreen, true)
                {
                    self.toggle_fullscreen(ctx);
                }
            }
            "prompt" => {
                let open = self.prompt_window.is_some();
                if self
                    .hover
                    .icon(ui, Icon::Prompt, "Prompt and seed", open, true)
                {
                    self.prompt_window = if open { None } else { Some(path) };
                    self.prompt_follows = true;
                }
            }
            "image_only" => self.image_only_button(ui),
            "profile" => self.profile_button(ui, ctx, true),
            "lock" => self.lock_button(ui),
            _ => {}
        }
    }
    /// Prompt, negative prompt and seed of an image, each with a copy button.
    fn prompt_window(&mut self, ctx: &egui::Context) {
        let Some(path) = self.prompt_window.clone() else {
            return;
        };
        // Opened from the big image's bar: closes with the big image and
        // follows the image shown. From a menu: that image's, until closed.
        if self.prompt_follows && self.grid && self.grid_viewer.is_none() {
            self.prompt_window = None;
            return;
        }
        let path = if self.prompt_follows {
            self.current.clone().unwrap_or(path)
        } else {
            path
        };
        if self.generation.as_ref().is_none_or(|(p, _)| *p != path) {
            self.generation = Some((path.clone(), crate::comfy::read(&path)));
        }
        let generation = self.generation.as_ref().and_then(|(_, g)| g.clone());
        let mut open = true;
        let mut close = false;
        let mut copied = None;
        egui::Window::new("Prompt and seed")
            .open(&mut open)
            .default_width(520.)
            .resizable(true)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(path.file_name().unwrap_or_default().to_string_lossy())
                        .color(MUTED),
                );
                let Some(g) = generation else {
                    ui.label("No prompt or seed found in this image.");
                    ui.horizontal(|ui| {
                        if self.hover.button(ui, "Copy metadata", false, true, false) {
                            if let Some(raw) = crate::comfy::raw_metadata(&path) {
                                copied = Some((raw, "Generation metadata copied".into()));
                            }
                        }
                        if self.hover.button(ui, "Close", false, true, false) {
                            close = true;
                        }
                    });
                    return;
                };
                egui::ScrollArea::vertical()
                    .max_height(480.)
                    .show(ui, |ui| {
                        let titled = |name: &str, template: bool| {
                            if template {
                                format!(
                                    "{name} template (the prompt used was not saved in the image)"
                                )
                            } else {
                                name.to_string()
                            }
                        };
                        let all: Vec<&crate::comfy::Generation> =
                            std::iter::once(&g).chain(g.branches.iter()).collect();
                        if all.len() > 1 {
                            ui.label(
                                RichText::new(
                                    "The branch this image came from could not be told from its file name: each branch's data.",
                                )
                                .color(MUTED),
                            );
                        }
                        for g in all {
                            if let Some(branch) = &g.branch {
                                ui.heading(format!("Branch {branch}"));
                            }
                            for (title, text) in [
                                (
                                    titled("Positive prompt", g.positive_template),
                                    g.positive.clone(),
                                ),
                                (
                                    titled("Negative prompt", g.negative_template),
                                    g.negative.clone(),
                                ),
                            ] {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(ui.available_width(), button_height(ui)),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.strong(&title);
                                        if self
                                            .hover
                                            .button(ui, "Copy", false, !text.is_empty(), false)
                                        {
                                            copied =
                                                Some((text.clone(), format!("{title} copied")));
                                        }
                                    },
                                );
                                ui.label(if text.is_empty() {
                                    "—".to_owned()
                                } else {
                                    text
                                });
                                ui.separator();
                            }
                            ui.allocate_ui_with_layout(
                                Vec2::new(ui.available_width(), button_height(ui)),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.strong("Seed");
                                    let seed = g.seed.clone().unwrap_or_default();
                                    ui.label(if seed.is_empty() { "—" } else { &seed });
                                    if self
                                        .hover
                                        .button(ui, "Copy", false, !seed.is_empty(), false)
                                    {
                                        copied =
                                            Some((seed.clone(), format!("Seed {seed} copied")));
                                    }
                                },
                            );
                            if let Some(index) = &g.combination {
                                ui.horizontal(|ui| {
                                    ui.strong("Combination index");
                                    ui.label(index);
                                });
                            }
                            ui.separator();
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if self
                        .hover
                        .button(ui, "Copy prompt(s) and seed", false, true, false)
                    {
                        copied = Some((g.clipboard(), "Prompt and seed copied".into()));
                    }
                    if self.hover.button(ui, "Copy metadata", false, true, false) {
                        if let Some(raw) = crate::comfy::raw_metadata(&path) {
                            copied = Some((raw, "Generation metadata copied".into()));
                        }
                    }
                    if self.hover.button(ui, "Close", false, true, false) {
                        close = true;
                    }
                });
            });
        // A copy closes the window.
        if let Some((text, note)) = copied {
            ctx.copy_text(text);
            self.notify(note);
            close = true;
        }
        if !open || close {
            self.prompt_window = None;
        }
    }
    /// Copy file: the file itself (to paste in Explorer or a message).
    fn copy_file(&mut self, path: &Path) {
        match crate::clipboard::copy_files(&[path.to_path_buf()]) {
            Ok(()) => self.notify("File copied"),
            Err(e) => self.notify(format!("Copy file failed: {e:#}")),
        }
    }
    /// Copy image: the pixels at full size (decoded in the background).
    fn copy_image(&mut self, path: &Path) {
        let tx = self.tx.clone();
        let path = path.to_path_buf();
        self.notify("Copying image…");
        std::thread::spawn(move || {
            let result = image::ImageReader::open(&path)
                .and_then(|r| r.with_guessed_format())
                .map_err(anyhow::Error::from)
                .and_then(|r| r.decode().map_err(anyhow::Error::from))
                .map(|img| {
                    let rgba = img.to_rgba8();
                    egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    )
                })
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::CopyImage(result));
            tx.ctx.request_repaint();
        });
    }
    /// The toolbar's distance from the bottom: the grid page and the image
    /// views each keep their own.
    fn bar_bottom(&self) -> f32 {
        let s = &self.lib.settings;
        if self.grid && self.grid_viewer.is_none() {
            s.bar_bottom_grid()
        } else {
            s.bar_bottom
        }
    }
    /// The lock of the current view (or the universal lock).
    fn bar_locked(&self) -> bool {
        let s = &self.lib.settings;
        if !s.bar_lock_universal && self.grid && self.grid_viewer.is_none() {
            s.bar_locked_grid
        } else {
            s.bar_locked
        }
    }
    fn set_bar_locked(&mut self, locked: bool) {
        let grid = self.grid && self.grid_viewer.is_none();
        let s = &mut self.lib.settings;
        if !s.bar_lock_universal && grid {
            s.bar_locked_grid = locked;
        } else {
            s.bar_locked = locked;
        }
    }
    fn toolbar(&mut self, ctx: &egui::Context) {
        if !self.toolbar_shown() {
            self.group_open = None;
            return;
        }
        let s = self.lib.settings.clone();
        let id = Id::new("toolbar");
        let previous = ctx.memory(|m| m.area_rect(id));
        // Kept on screen whatever the saved distance and window size.
        let height = previous.map_or(s.bar_height, |r| r.height());
        let highest = (ctx.screen_rect().height() - height - 8.).max(0.);
        let mut bottom = self.bar_bottom();
        // Stacked above the grid's icon bar when both are shown.
        if let Some(grid) = ctx
            .memory(|m| m.area_rect(Id::new("grid_icon_bar")))
            .filter(|_| self.grid_icon_bar_shown())
        {
            bottom = bottom.max(ctx.screen_rect().bottom() - grid.top() + 8.);
        }
        let bottom = bottom.clamp(0., highest);
        egui::Area::new(id)
            .anchor(
                egui::Align2::CENTER_BOTTOM,
                Vec2::new(s.bar_offset, -bottom),
            )
            .order(egui::Order::Middle) // windows (Settings) can come in front
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(
                        s.bar_color[0],
                        s.bar_color[1],
                        s.bar_color[2],
                        s.bar_color[3],
                    ))
                    .corner_radius(18.)
                    .inner_margin(12.)
                    .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
                    .show(ui, |ui| {
                        // The big image opened from the grid has its own,
                        // narrower bar.
                        if self.grid && self.grid_viewer.is_some() {
                            ui.horizontal(|ui| self.big_image_bar(ui, ctx));
                            return;
                        }
                        ui.set_min_width(
                            s.bar_width.min(ctx.screen_rect().width() - 48.).max(300.),
                        );
                        ui.set_max_width(
                            s.bar_width.min(ctx.screen_rect().width() - 48.).max(300.),
                        );
                        ui.set_min_height(s.bar_height.max(36.) - 24.);
                        let items = self.bar_items("toolbar", &tool_defaults());
                        let (on_bar, grouped) = split_places(&items);
                        ui.horizontal_wrapped(|ui| {
                            for (i, key) in on_bar.iter().enumerate() {
                                self.tool_item(ui, ctx, key);
                                // Image browsing apart from the rest.
                                if *key == "next" && i + 1 < on_bar.len() {
                                    ui.separator();
                                }
                            }
                            self.group_button(ui, "toolbar", !grouped.is_empty());
                        });
                    });
            });
        let big = self.grid && self.grid_viewer.is_some();
        match self.group_open {
            Some("toolbar") if !big => {
                let items = self.bar_items("toolbar", &tool_defaults());
                let (_, grouped) = split_places(&items);
                self.group_bar(ctx, id, |v, ui| {
                    for key in &grouped {
                        v.tool_item(ui, ctx, key);
                    }
                });
            }
            Some("big") if big => {
                let items = self.bar_items("big", &big_defaults());
                let (_, grouped) = split_places(&items);
                self.group_bar(ctx, id, |v, ui| {
                    for key in &grouped {
                        v.big_item(ui, ctx, key);
                    }
                });
            }
            // The other view's group bar.
            Some(_) => self.group_open = None,
            None => {}
        }
    }
    /// One button of the floating toolbar.
    fn tool_item(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, key: &str) {
        let s = self.lib.settings.clone();
        match key {
            "prev" => {
                if self.hover.icon(
                    ui,
                    Icon::Previous,
                    "Previous image",
                    false,
                    !self.visible.is_empty(),
                ) {
                    self.navigate(false);
                }
            }
            "next" => {
                if self.hover.icon(
                    ui,
                    Icon::Next,
                    "Next image",
                    false,
                    !self.visible.is_empty(),
                ) {
                    self.navigate(true);
                }
            }
            "tags" => {
                if self.hover.icon(
                    ui,
                    Icon::Tag,
                    "Tags",
                    self.panel == Panel::Tags,
                    self.current.is_some() || self.grid,
                ) {
                    if self.grid && self.grid_viewer.is_none() {
                        self.toggle_grid_tags();
                    } else {
                        self.switch_panel(Panel::Tags);
                    }
                }
            }
            "floating_trash" => {
                // Single image view: holding starts (or ends) marking images
                // for the Recycle Bin; while marking a click deletes them.
                let marking = self.delete_marking && !self.grid;
                let tip = if marking {
                    format!(
                        "Move the {} marked images to the Recycle Bin (hold: stop marking)",
                        self.delete_selection.len()
                    )
                } else if self.grid {
                    "Show floating trash button".to_owned()
                } else {
                    "Show floating trash button (hold: mark images to delete together)".to_owned()
                };
                let r = self.hover.icon_response(
                    ui,
                    Icon::Trash,
                    &tip,
                    self.delete_float() || marking,
                    self.current.is_some(),
                    marking.then_some(RED),
                    false,
                );
                if marking && !self.delete_selection.is_empty() {
                    count_badge(ui, r.rect, self.delete_selection.len(), RED);
                }
                let (click, long) = self.hold_click(ui.ctx(), &r, "trash_one");
                if long && !self.grid {
                    self.toggle_delete_marking();
                }
                if click {
                    if marking {
                        let marked = self.delete_marked();
                        if marked.is_empty() {
                            self.notify("Mark images with the floating trash button first");
                        } else if self.lib.settings.delete_marked_grid {
                            self.enter_trash_grid();
                        } else {
                            self.request_delete(marked);
                        }
                    } else {
                        let on = !self.delete_float();
                        self.set_delete_float(on);
                    }
                }
            }
            "undo" => {
                let restorable = self.restorable();
                let r = self.hover.icon_response(
                    ui,
                    Icon::Undo,
                    "Restore the last deleted images from Recycle Bin (Ctrl+Z)",
                    false,
                    restorable > 0 && !self.busy,
                    None,
                    false,
                );
                if restorable > 0 {
                    count_badge(ui, r.rect, restorable, MOVE_BLUE);
                }
                if r.clicked() {
                    self.request_restore();
                }
            }
            "favorites" => {
                let left = ui.cursor().min.x;
                if self.hover.icon(
                    ui,
                    Icon::Heart,
                    "Favorites",
                    self.panel == Panel::Favorites,
                    self.current.is_some(),
                ) {
                    self.switch_panel(Panel::Favorites);
                }
                // Centre of the 38 px icon, for aligning the Favorites bar.
                self.favorite_anchor = Some(left + 19.);
            }
            "filter" => {
                let filtering = self.filter.active();
                if self.hover.icon(
                    ui,
                    Icon::Filter,
                    if filtering {
                        "Filter on: click to clear it"
                    } else {
                        "Filter images"
                    },
                    filtering,
                    true,
                ) {
                    self.filter_clicked();
                }
            }
            "order" => {
                let order = self.lib.settings.order;
                let response = self.hover.icon_response(
                    ui,
                    Icon::Order,
                    &format!("Browsing order: {}", order.label()),
                    self.order_menu.is_some(),
                    true,
                    None,
                    false,
                );
                if response.clicked() {
                    self.order_menu = match self.order_menu {
                        Some(_) => None,
                        None => Some(response.rect),
                    };
                }
            }
            "slideshow" => {
                if self.hover.icon(
                    ui,
                    Icon::Slideshow,
                    "Slideshow",
                    self.slideshow,
                    !self.visible.is_empty(),
                ) {
                    self.toggle_slideshow();
                }
            }
            "grid" => {
                if self.hover.icon(
                    ui,
                    Icon::Grid,
                    "Thumbnail grid",
                    self.grid,
                    !self.visible.is_empty(),
                ) {
                    self.toggle_grid();
                }
            }
            "music" => {
                if self.hover.icon(
                    ui,
                    Icon::Music,
                    if self.music.playing {
                        "Pause ♫"
                    } else {
                        "Play ♫"
                    },
                    self.music.playing,
                    !s.music.is_empty(),
                ) {
                    self.music.toggle();
                }
            }
            "fullscreen" => {
                if self.hover.icon(
                    ui,
                    Icon::Fullscreen,
                    "Toggle fullscreen",
                    self.fullscreen,
                    true,
                ) {
                    self.toggle_fullscreen(ctx);
                }
            }
            "image_only" => self.image_only_button(ui),
            "move" => {
                if self.hover.icon(
                    ui,
                    Icon::Move,
                    "Move all folder images",
                    false,
                    !self.files.is_empty() && !self.busy && !self.view_pending,
                ) {
                    self.move_all_clicked();
                }
            }
            "folder" => {
                let open = self.popup.is_some_and(|(p, _)| p == Popup::Favorites);
                let r = self.hover.icon_response(
                    ui,
                    Icon::Folder,
                    "Open folder (hold: favorite folders)",
                    open,
                    !self.busy,
                    None,
                    false,
                );
                self.folder_button(ctx, &r);
            }
            "round" => {
                let on = self.lib.settings.round_notice;
                let seen = self
                    .round_seen
                    .iter()
                    .filter(|p| self.visible.position_of_path(p).is_some())
                    .count();
                let text = format!(
                    "Notice when all images are shown (In order, Shuffle): {} · {seen} / {} seen",
                    if on { "on" } else { "off" },
                    self.visible.len()
                );
                if self.hover.icon(ui, Icon::Round, &text, on, true) {
                    self.lib.settings.round_notice = !on;
                    if on {
                        // Off: the count starts over.
                        self.round_seen.clear();
                        self.round_message = None;
                        self.round_fade_out = None;
                    }
                    self.changed();
                }
            }
            "move_one" => self.move_one_button(ui, ctx),
            "profile" => self.profile_button(ui, ctx, true),
            "goto" => {
                let open = self.popup.is_some_and(|(p, _)| p == Popup::GoTo);
                let r = self.hover.icon_response(
                    ui,
                    Icon::GoTo,
                    if self.grid && self.grid_viewer.is_none() {
                        "Go to page 1 (hold: type a page)"
                    } else {
                        "Go to image 1 (hold: type a number)"
                    },
                    open,
                    !self.visible.is_empty(),
                    None,
                    false,
                );
                let (click, long) = self.hold_click(ctx, &r, "goto");
                if click {
                    self.go_to(1);
                }
                if long {
                    self.open_popup(Popup::GoTo, r.rect);
                }
            }
            "settings" => {
                if self
                    .hover
                    .icon(ui, Icon::Settings, "Settings", self.settings, true)
                {
                    self.settings = !self.settings;
                }
            }
            "lock" => self.lock_button(ui),
            _ => {}
        }
    }
    /// The toolbar's lock (toolbar and the big image's bar).
    fn lock_button(&mut self, ui: &mut egui::Ui) {
        let locked = self.bar_locked();
        if self.hover.icon(
            ui,
            if locked { Icon::Lock } else { Icon::Unlock },
            if locked {
                "Unlock the toolbar"
            } else {
                "Lock the toolbar: it stays open and in place"
            },
            locked,
            true,
        ) {
            self.set_bar_locked(!locked);
            self.changed();
        }
    }
    /// Fullscreen shows only the image: on / off.
    fn image_only_button(&mut self, ui: &mut egui::Ui) {
        let on = self.lib.settings.fullscreen_image_only;
        if self.hover.icon(
            ui,
            Icon::ImageOnly,
            if on {
                "Fullscreen shows only the image: on"
            } else {
                "Fullscreen shows only the image: off"
            },
            on,
            true,
        ) {
            self.lib.settings.fullscreen_image_only = !on;
            self.changed();
        }
    }
    /// The » button that opens a bar's group bar (when it has buttons).
    fn group_button(&mut self, ui: &mut egui::Ui, bar: &'static str, any: bool) {
        if !any {
            if self.group_open == Some(bar) {
                self.group_open = None;
            }
            return;
        }
        let open = self.group_open == Some(bar);
        if self.hover.icon(ui, Icon::More, "More buttons", open, true) {
            self.group_open = if open { None } else { Some(bar) };
        }
    }
    /// A bar's group bar, just above the bar's right end (`under` is the
    /// bar's area).
    /// A press outside both closes it.
    fn group_bar(
        &mut self,
        ctx: &egui::Context,
        under: Id,
        add: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let Some(bar) = ctx.memory(|m| m.area_rect(under)) else {
            return;
        };
        let s = self.lib.settings.clone();
        // At the » end of the bar, like the grid's overflow.
        let response = egui::Area::new(Id::new("group_bar"))
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(bar.right_top() - Vec2::new(0., 6.))
            .constrain(true)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(
                        s.bar_color[0],
                        s.bar_color[1],
                        s.bar_color[2],
                        s.bar_color[3],
                    ))
                    .corner_radius(18.)
                    .inner_margin(12.)
                    .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
                    .show(ui, |ui| {
                        ui.set_max_width((bar.width() - 24.).max(200.));
                        ui.horizontal_wrapped(|ui| add(self, ui));
                    });
            })
            .response;
        let group = response.rect;
        // A press in a popup opened from the group (Profiles, Go to, …)
        // leaves the group to close with that popup.
        let popup = self.popup_rect.filter(|_| self.popup.is_some());
        let elsewhere = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|p| {
                    !group.contains(p) && !bar.contains(p) && !popup.is_some_and(|r| r.contains(p))
                })
        });
        if elsewhere {
            self.group_open = None;
        }
    }
    /// A bar's buttons in their order and places (Settings → Display → Bar
    /// buttons), leaving out those its settings turn off.
    fn bar_items(
        &self,
        bar: &str,
        defaults: &[(&'static str, crate::bar_layout::Place)],
    ) -> Vec<(&'static str, crate::bar_layout::Place)> {
        let s = &self.lib.settings;
        crate::bar_layout::arrange(defaults, s.bar_buttons.get(bar).map(Vec::as_slice))
            .into_iter()
            .filter(|(key, _)| !(*key == "favorites" && !s.show_favorites_button))
            .collect()
    }
    fn panels(&mut self, ctx: &egui::Context) {
        if self.panel == Panel::None && !self.tag_locked {
            self.panel_bottom = None;
            return;
        }
        // Above the bars at the bottom where they really are; when the bars
        // hide, the open panel stays where it was.
        let bottom = match self.bars_top(ctx) {
            Some(top) => {
                let bottom = ctx.screen_rect().bottom() - top + 4.;
                self.panel_bottom = Some(bottom);
                bottom
            }
            None => *self.panel_bottom.get_or_insert(self.bar_bottom() + 90.),
        };
        let width = self
            .lib
            .settings
            .bar_width
            .min(ctx.screen_rect().width() - 48.)
            .max(300.);
        let tag_width = (self
            .lib
            .settings
            .tag_width()
            .min(ctx.screen_rect().width() - 48.)
            - 28.)
            .max(1.);
        let available_tags_height = (ctx.screen_rect().height() - bottom - 76.).max(40.);
        let transient = self.panel;
        let extra = if transient != Panel::None {
            let mut x = self.lib.settings.bar_offset;
            // Favorites under the toolbar's heart; on the grid page the tag
            // palette under the grid's Tags button.
            let anchor = match self.panel {
                Panel::Favorites => self.favorite_anchor,
                Panel::Tags if self.on_grid_page() => self.tags_anchor,
                _ => None,
            };
            {
                if let Some(anchor) = anchor {
                    let screen = ctx.screen_rect();
                    let half = ctx
                        .data(|d| d.get_temp::<Vec2>(Id::new(("panel_size", "action"))))
                        .map_or(0., |size| size.x / 2.);
                    let limit = (screen.width() / 2. - half - 8.).max(0.);
                    x = (anchor - screen.center().x).clamp(-limit, limit);
                }
            }
            let response = egui::Area::new(Id::new("action_panel"))
                .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(x, -bottom))
                .order(egui::Order::Middle)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .corner_radius(14.)
                        .inner_margin(14.)
                        .show(ui, |ui| {
                            let panel_width = if matches!(self.panel, Panel::Tags | Panel::Filter) {
                                tag_width
                            } else {
                                width
                            };
                            ui.set_max_width(panel_width);
                            match self.panel {
                                Panel::Tags => self.tag_controls(ui, available_tags_height),
                                Panel::Favorites => {
                                    let mut choice = None;
                                    ui.horizontal(|ui| {
                                        let allow = !self.busy
                                            && !self.view_pending
                                            && !self.favorite_targets().is_empty();
                                        if self.hover.button(ui, "♥ Favorite", false, allow, false)
                                        {
                                            choice = Some(Some(false));
                                        }
                                        if self.hover.button(ui, "★ Elite", false, allow, false) {
                                            choice = Some(Some(true));
                                        }
                                        if self.hover.button(ui, "Cancel", false, true, false) {
                                            choice = Some(None);
                                        }
                                    });
                                    if let Some(choice) = choice {
                                        if let Some(elite) = choice {
                                            self.mark_favorite(elite);
                                        }
                                        self.panel = Panel::None;
                                    }
                                }
                                Panel::Filter => {
                                    ui.horizontal(|ui| {
                                        ui.label("Match tags");
                                        for (mode, label) in [
                                            (FilterMode::All, "All"),
                                            (FilterMode::Any, "Any"),
                                            (FilterMode::Exclude, "Exclude"),
                                        ] {
                                            if self.hover.button(
                                                ui,
                                                label,
                                                self.draft_filter.mode == mode,
                                                true,
                                                false,
                                            ) {
                                                self.draft_filter.mode = mode;
                                            }
                                        }
                                    });
                                    ui.push_id("filter_palette", |ui| {
                                        tag_picker_ui(
                                            ui,
                                            &mut self.hover,
                                            &mut self.filter_picker,
                                            &self.lib,
                                            &mut self.draft_filter.tags,
                                            TagView {
                                                width: tag_width,
                                                max_height: (available_tags_height
                                                    * if self.tag_locked { 0.5 } else { 1. }
                                                    - 120.)
                                                    .max(40.),
                                                controls: None,
                                                enabled: true,
                                            },
                                        );
                                    });
                                    ui.horizontal_wrapped(|ui| {
                                        let f = &mut self.draft_filter;
                                        if self.hover.button(
                                            ui,
                                            "♥ Favorite",
                                            f.favorite,
                                            true,
                                            false,
                                        ) {
                                            f.favorite = !f.favorite;
                                        }
                                        if self.hover.button(ui, "★ Elite", f.elite, true, false)
                                        {
                                            f.elite = !f.elite;
                                        }
                                        // The images marked to move (single
                                        // view), and in the grid those
                                        // chosen to move.
                                        if self.hover.button(ui, "✔ Marked", f.marked, true, false)
                                        {
                                            f.marked = !f.marked;
                                        }
                                        if self.grid
                                            && self.hover.button(
                                                ui,
                                                "➡ Selected to move",
                                                f.chosen,
                                                true,
                                                false,
                                            )
                                        {
                                            f.chosen = !f.chosen;
                                        }
                                        if self.hover.button(ui, "Apply filter", false, true, false)
                                        {
                                            self.filter = self.draft_filter.clone();
                                            self.rebuild();
                                            self.panel = Panel::None;
                                        }
                                        if self.hover.button(ui, "Cancel", false, true, false) {
                                            self.panel = Panel::None;
                                        }
                                    });
                                }
                                Panel::None => {}
                            }
                        });
                });
            settle_panel(ctx, "action", response.response.rect.size());
            response.response.rect.height() + 12.
        } else {
            0.
        };
        if self.tag_locked && transient != Panel::Tags {
            let response = egui::Area::new(Id::new("locked_tags"))
                .anchor(
                    egui::Align2::CENTER_BOTTOM,
                    Vec2::new(self.lib.settings.bar_offset, -bottom - extra),
                )
                .order(egui::Order::Middle)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .corner_radius(14.)
                        .inner_margin(14.)
                        .show(ui, |ui| {
                            ui.set_max_width(tag_width);
                            self.tag_controls(ui, (available_tags_height - extra).max(40.));
                        });
                });
            settle_panel(ctx, "locked_tags", response.response.rect.size());
        }
    }
    fn tag_controls(&mut self, ui: &mut egui::Ui, max_height: f32) {
        self.tag_picker
            .restrict_selection(&self.lib, &mut self.selected_tags);
        let width = (self
            .lib
            .settings
            .tag_width()
            .min(ui.ctx().screen_rect().width() - 48.)
            - 28.)
            .max(1.);
        let enabled = !self.busy && !self.view_pending;
        let controls = TagControls {
            favorites: !self.favorite_targets().is_empty(),
            additional: self.tag_picker.show_additional,
            locked: self.tag_locked,
            enabled,
        };
        let actions = ui
            .push_id("tag_palette", |ui| {
                tag_picker_ui(
                    ui,
                    &mut self.hover,
                    &mut self.tag_picker,
                    &self.lib,
                    &mut self.selected_tags,
                    TagView {
                        width,
                        max_height,
                        controls: Some(controls),
                        enabled,
                    },
                )
            })
            .inner;
        for action in actions {
            match action {
                TagAction::Create => {
                    self.new_tag_focus = !self.new_tag_open;
                    self.new_tag_open = true;
                }
                TagAction::Favorites => {
                    let anchor = ui
                        .ctx()
                        .data(|d| d.get_temp::<Pos2>(Id::new("tag_favorite_top")));
                    self.tag_favorite_popup = match self.tag_favorite_popup {
                        Some(_) => None,
                        None => anchor,
                    };
                }
                TagAction::Additional => {
                    self.tag_picker.show_additional = !self.tag_picker.show_additional;
                    self.tag_picker
                        .restrict_selection(&self.lib, &mut self.selected_tags);
                }
                TagAction::Lock => self.tag_locked = !self.tag_locked,
                TagAction::Remove => {
                    if !self.selected_tags.is_empty() {
                        self.dialog = Some(Dialog::RemoveTags(self.selected_tags.clone()));
                    }
                }
                TagAction::Save => {
                    if !self.selected_tags.is_empty() {
                        self.save_tags(None);
                    }
                }
            }
            ui.ctx().request_repaint();
        }
    }
    /// The toolbar's floating Move button. A click shows or hides the
    /// floating Move button; holding starts marking images to move (the
    /// floating button marks them). While marking, a click opens the Move
    /// dialog for the marked images and holding stops marking.
    fn move_one_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let tip = if self.marking {
            format!(
                "Move the {} marked images (hold: stop marking)",
                self.marked.len()
            )
        } else {
            "Show the floating Move button (hold: mark images to move)".to_owned()
        };
        let r = self.hover.icon_response(
            ui,
            Icon::FloatingMove,
            &tip,
            self.move_float || self.marking,
            self.current.is_some(),
            self.marking.then_some(MOVE_BLUE),
            false,
        );
        if self.marking && !self.marked.is_empty() {
            count_badge(ui, r.rect, self.marked.len(), MOVE_BLUE);
        }
        let (click, long) = self.hold_click(ctx, &r, "move_one");
        if long {
            if self.marking {
                self.stop_marking();
            } else {
                self.marking = true;
                self.move_float = true;
            }
        }
        if click {
            if self.marking {
                self.enter_move_grid();
            } else {
                self.move_float = !self.move_float;
            }
        }
    }
    fn stop_marking(&mut self) {
        self.marking = false;
        if !self.marked.is_empty() {
            // Kept for the marking button's restore button.
            self.previous_marks = std::mem::take(&mut self.marked);
            self.marks_changed(true);
        }
    }
    /// The marks cleared last come back (the current ones are cleared first;
    /// they become the ones to restore next).
    fn restore_marks(&mut self) {
        let previous = std::mem::take(&mut self.previous_marks);
        self.previous_marks = std::mem::replace(&mut self.marked, previous);
        self.marking = true;
        self.move_float = true;
        self.marks_changed(true);
    }
    /// The Move dialog for the image shown.
    fn open_one_move(&mut self, path: PathBuf) {
        let s = &self.lib.settings;
        let mut plan = MovePlan::new(
            vec![path],
            s.move_keep_names,
            true,
            &s.destination,
            (s.move_digits, s.move_fill_gaps),
        );
        plan.one = true;
        self.dialog = Some(Dialog::Move(plan));
    }
    /// The marked images' Move grid: a grid of only the marked images with
    /// Move, Destination, Keep names and Cancel on its icon bar; Cancel or
    /// a move goes back to the image view as it was.
    fn enter_move_grid(&mut self) {
        if self.marked.is_empty() {
            self.notify("Mark images with the floating Move button first");
            return;
        }
        self.open_marked_grid(false);
    }
    /// The images marked for the Recycle Bin in the single view: a grid of
    /// only them (the Move grid's look) with Trash and Cancel; × on a tile
    /// takes its mark off.
    fn enter_trash_grid(&mut self) {
        if self.delete_selection.is_empty() {
            self.notify("Mark images with the floating trash button first");
            return;
        }
        self.open_marked_grid(true);
    }
    fn trash_grid(&self) -> bool {
        self.move_grid.as_ref().is_some_and(|g| g.trash)
    }
    fn open_marked_grid(&mut self, trash: bool) {
        if self.busy || self.view_pending {
            return;
        }
        self.move_grid = Some(MoveGridSaved {
            filter: self.filter.clone(),
            current: self.current.clone(),
            grid_normal: self.grid_normal,
            trash,
        });
        self.filter = Filter {
            marked: !trash,
            trash,
            ..Default::default()
        };
        self.lib.settings.enter_move_grid_settings();
        self.settings_move_target = false;
        self.changed();
        self.grid = true;
        self.grid_normal = true;
        self.grid_viewer = None;
        self.preview = None;
        self.grid_start = 0;
        self.move_grid_scroll = 0.;
        self.bar = false;
        self.panel = Panel::None;
        self.popup = None;
        self.wheel.reset();
        self.rebuild();
    }
    /// Back from the Move grid to the image view (its filter and image).
    fn exit_move_grid(&mut self) {
        let Some(saved) = self.move_grid.take() else {
            return;
        };
        self.lib.settings.leave_move_grid_settings();
        self.changed();
        self.filter = saved.filter;
        self.grid = false;
        self.grid_normal = saved.grid_normal;
        self.grid_viewer = None;
        self.preview = None;
        // The trash grid's marks are the Recycle Bin marks: they stay.
        if !saved.trash {
            self.delete_selection.clear();
        }
        self.tag_selection.clear();
        self.tag_mode = false;
        self.move_mode = false;
        self.move_selection.clear();
        if let Some(current) = saved.current.filter(|p| self.files.contains(p)) {
            self.current = Some(current);
        }
        if matches!(self.popup, Some((Popup::Destination, _))) {
            self.popup = None;
        }
        self.wheel.reset();
        self.rebuild();
    }
    /// The Move grid's ×: an image taken off the marked images.
    fn take_off_marked(&mut self, path: &Path) {
        if self.trash_grid() {
            self.delete_selection.remove(path);
            self.marks_changed(true);
            if self.delete_selection.is_empty() {
                self.notify("No images marked for the Recycle Bin left");
                self.exit_move_grid();
            }
            return;
        }
        self.marked.retain(|p| p != path);
        self.delete_selection.remove(path);
        self.marks_changed(true);
        if self.marked.is_empty() {
            self.notify("No marked images left");
            self.exit_move_grid();
        }
    }
    /// The Move grid's Move: all marked images (Move selected mode, as in
    /// the grid, moves the chosen ones).
    fn move_marked(&mut self) {
        let sources = self.visible.all();
        if sources.is_empty() {
            return;
        }
        let s = &self.lib.settings;
        let mut plan = MovePlan::new(
            sources,
            s.move_keep_names,
            true,
            &s.destination,
            (s.move_digits, s.move_fill_gaps),
        );
        plan.marked = true;
        self.dialog = Some(Dialog::Move(plan));
    }
    /// With marks kept apart (Settings): an image marked for the Recycle Bin
    /// is not marked to move (`for_delete` false), nor the other way round;
    /// true (and a note) when the mark is refused.
    fn mark_blocked(&mut self, for_delete: bool, path: &Path) -> bool {
        if !self.lib.settings.exclusive_marks {
            return false;
        }
        let other = if for_delete {
            self.marked.iter().any(|p| p == path) || self.move_selection.contains(path)
        } else {
            self.delete_selection.contains(path)
        };
        if other {
            self.notify(if for_delete {
                "This image is marked to move: take that mark off first"
            } else {
                "This image is marked for the Recycle Bin: take that mark off first"
            });
        }
        other
    }
    /// Marks the image shown for moving, or takes the mark off.
    fn toggle_mark(&mut self, path: &Path) {
        if let Some(i) = self.marked.iter().position(|p| p == path) {
            self.marked.remove(i);
        } else if self.mark_blocked(false, path) {
            return;
        } else {
            self.marked.push(path.to_path_buf());
        }
        self.marks_changed(true);
    }
    /// The floating Move button over the single image: moves the image shown
    /// (a Move dialog), or while marking marks it.
    /// A floating button's lock zone (option), drawn in it; true when a
    /// left click while it holds the pointer acts on the image shown.
    fn lock_zone(
        &mut self,
        ui: &egui::Ui,
        button: u8,
        center: Pos2,
        radius: f32,
        usable: bool,
    ) -> bool {
        let s = &self.lib.settings;
        if !s.float_lock {
            self.float_lock
                .step(button, (center, 0.), None, (false, false), false);
            return false;
        }
        let zone = (
            center + Vec2::new(s.float_lock_at[0], s.float_lock_at[1]) * radius,
            (s.float_lock_size / 2.).max(4.),
        );
        let (pointer, clicks, primary_up, escape, focused) = ui.ctx().input(|i| {
            (
                i.pointer.hover_pos(),
                (
                    i.pointer.button_pressed(egui::PointerButton::Primary),
                    i.pointer.button_pressed(egui::PointerButton::Secondary),
                ),
                // Not down, nor let go this frame (that release is the
                // click to swallow).
                !i.pointer.primary_down() && !i.pointer.primary_released(),
                i.key_pressed(egui::Key::Escape),
                i.focused,
            )
        });
        if primary_up && !clicks.0 {
            self.float_lock.swallow = false;
        }
        let allowed = usable && self.dialog.is_none() && !self.settings && focused && !escape;
        let (step, warp) = self.float_lock.step(button, zone, pointer, clicks, allowed);
        let c = s.float_lock_color;
        let alpha = (c[3] as f32 * s.float_lock_opacity.clamp(0.02, 1.)) as u8;
        let p = ui.painter();
        p.circle_filled(
            zone.0,
            zone.1,
            Color32::from_rgba_unmultiplied(c[0], c[1], c[2], alpha),
        );
        if self.float_lock.holds(button) {
            p.circle_stroke(
                zone.0,
                zone.1,
                Stroke::new(2.0_f32, Color32::from_white_alpha(230)),
            );
            ui.ctx().request_repaint();
        }
        if let Some(at) = warp {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CursorPosition(at));
        }
        if step == LockStep::Act {
            self.float_lock.swallow = true;
        }
        step == LockStep::Act
    }
    /// Single image view: marking images for the Recycle Bin starts or ends
    /// (ended: the marks go).
    fn toggle_delete_marking(&mut self) {
        self.delete_marking = !self.delete_marking;
        if self.delete_marking {
            self.delete_float_single = true;
        } else {
            self.delete_selection.clear();
        }
    }
    /// The images marked for the Recycle Bin, in the list's order.
    fn delete_marked(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self.delete_selection.iter().cloned().collect();
        paths.sort_by_key(|p| {
            (
                self.visible.position_of_path(p).unwrap_or(usize::MAX),
                p.clone(),
            )
        });
        paths
    }
    fn floating_move(&mut self, ctx: &egui::Context) {
        // Also in fullscreen with only the image: turned on and off from the
        // bottom bar (or its ×) as anywhere else.
        if !self.move_float || self.grid {
            return;
        }
        let Some(current) = self.current.clone() else {
            return;
        };
        let s = self.lib.settings.clone();
        let size = s.move_size;
        let start = s
            .move_pos
            .map(|v| Pos2::new(v[0], v[1]))
            .unwrap_or_else(|| {
                Pos2::new(
                    ctx.screen_rect().right() - 2. * size - 90.,
                    ctx.screen_rect().top() + 110.,
                )
            });
        let mut lock_clicked = false;
        let area = egui::Area::new(Id::new(("floating_move", self.move_area_revision)))
            .default_pos(start)
            .movable(!s.move_pos_locked)
            .constrain(true)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let margin = close_margin(
                    s.move_close_size
                        .max(s.move_restore_size)
                        .max(s.move_lock_size),
                );
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::splat(size + margin * 2.), Sense::hover());
                let center = rect.center();
                let radius = size / 2.;
                let usable = !self.busy && !self.view_pending;
                let opacity = s.move_opacity * if usable { 1. } else { 0.4 };
                let color = |c: [u8; 4]| {
                    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], (c[3] as f32 * opacity) as u8)
                };
                let marked = self.marked.contains(&current);
                // Marking: a ring in the marking colour, full when marked
                // (and a grey button, if chosen).
                let fill = if self.marking && marked && s.move_marked_grey {
                    s.move_marked_color
                } else {
                    s.move_color
                };
                ui.painter().circle_filled(center, radius, color(fill));
                // The image's place above the button.
                if s.move_counter {
                    if let Some(at) = self.visible.position_of_path(&current) {
                        paint_place_above(
                            ui.ctx(),
                            "floating_move_counter",
                            center - Vec2::new(0., radius),
                            format!("{} / {}", at + 1, self.visible.len()),
                            s.move_counter_size,
                            s.move_counter_gap,
                            (255. * s.move_counter_opacity) as u8,
                        );
                    }
                }
                let ring = if self.marking {
                    Stroke::new(
                        if marked { 4.0_f32 } else { 2. },
                        MOVE_BLUE.gamma_multiply(opacity),
                    )
                } else {
                    Stroke::new(s.move_border_width, color(s.move_border_color))
                };
                // The marking ring is the border while marking (none without).
                if s.move_border {
                    ui.painter().circle_stroke(center, radius, ring);
                }
                let border = s.move_border.then(|| {
                    let c = s.move_border_color;
                    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
                });
                let response = ui.interact(
                    Rect::from_center_size(center, Vec2::splat(size * 0.7)),
                    Id::new("move_circle_button"),
                    Sense::click(),
                );
                let act = self.lock_zone(ui, 1, center, radius, usable);
                let locked = self.float_lock.busy(1);
                let response = response.on_hover_text(match (self.marking, marked) {
                    (false, _) => "Move this image…",
                    (true, false) => "Mark this image to move",
                    (true, true) => "Take the mark off",
                });
                let response = if usable && !locked {
                    self.hover.watch_in(HoverArea::Move, response, false)
                } else {
                    response
                };
                let font = (size * 0.16).clamp(10., 28.);
                let lines = if self.marking {
                    vec![
                        (
                            if marked { "MARKED" } else { "MARK" }.to_owned(),
                            -font * 0.55,
                        ),
                        (self.marked.len().to_string(), font * 0.65),
                    ]
                } else {
                    vec![("MOVE".to_owned(), 0.)]
                };
                for (text, dy) in lines {
                    ui.painter().text(
                        center + Vec2::new(0., dy),
                        egui::Align2::CENTER_CENTER,
                        text,
                        egui::FontId::proportional(font),
                        Color32::from_white_alpha((255. * opacity) as u8),
                    );
                }
                if (act || (response.clicked() && !locked)) && usable {
                    if self.marking {
                        self.toggle_mark(&current);
                    } else {
                        self.open_one_move(current.clone());
                    }
                }
                let small = s.move_close_size;
                let close = small_center(center, radius, small, small, s.move_close_angle, 0.);
                let r = float_small_button(
                    ui,
                    close,
                    small,
                    Id::new("move_close"),
                    s.move_close_opacity,
                    border,
                )
                .on_hover_text("Hide the floating Move button");
                let r = self.hover.watch_in(HoverArea::Move, r, false);
                ui.painter().text(
                    close,
                    egui::Align2::CENTER_CENTER,
                    "×",
                    egui::FontId::proportional(small * 0.7),
                    Color32::from_white_alpha((255. * s.move_close_opacity) as u8),
                );
                let at = small_center(
                    center,
                    radius,
                    small,
                    s.move_lock_size,
                    s.move_close_angle,
                    -1.,
                );
                lock_clicked = float_lock_button(
                    ui,
                    at,
                    s.move_lock_size,
                    Id::new("move_lock"),
                    s.move_lock_opacity,
                    border,
                    s.move_pos_locked,
                    s.move_lock_icon,
                );
                if r.clicked() {
                    // Closing the button ends marking and clears its marks
                    // (the restore button brings them back).
                    self.move_float = false;
                    self.stop_marking();
                }
                // While marking: the marks cleared last can come back.
                if self.marking && !self.previous_marks.is_empty() {
                    // Beside the × on its right, as the trash button's restore.
                    let at = small_center(
                        center,
                        radius,
                        small,
                        s.move_restore_size,
                        s.move_close_angle,
                        1.,
                    );
                    let r = float_small_button(
                        ui,
                        at,
                        s.move_restore_size,
                        Id::new("move_restore"),
                        s.move_restore_opacity,
                        border,
                    )
                    .on_hover_text(format!(
                        "Restore the {} marks cleared last",
                        self.previous_marks.len()
                    ));
                    let r = self.hover.watch_in(HoverArea::Move, r, false);
                    crate::icons::paint(
                        ui.painter(),
                        at,
                        Icon::Restore,
                        Color32::from_white_alpha((255. * s.move_restore_opacity) as u8),
                    );
                    if r.clicked() {
                        self.dialog = Some(Dialog::RestoreMarks);
                    }
                }
            });
        if lock_clicked {
            self.lib.settings.move_pos_locked = !self.lib.settings.move_pos_locked;
            self.changed();
        }
        let p = area.response.rect.min;
        if self.lib.settings.move_pos != Some([p.x, p.y]) {
            self.lib.settings.move_pos = Some([p.x, p.y]);
            self.changed();
        }
    }
    /// The Move grid open: a frame round the whole window (option).
    fn move_grid_frame(&self, ctx: &egui::Context) {
        let s = &self.lib.settings;
        if self.move_grid.is_none() || !s.move_grid_frame {
            return;
        }
        let width = s.move_grid_frame_width.clamp(1., 24.);
        let c = s.move_grid_frame_color;
        let alpha = (c[3] as f32 * s.move_grid_frame_opacity.clamp(0.05, 1.)) as u8;
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            Id::new("move_grid_frame"),
        ))
        .rect_stroke(
            ctx.screen_rect(),
            0.,
            Stroke::new(
                width,
                Color32::from_rgba_unmultiplied(c[0], c[1], c[2], alpha),
            ),
            egui::StrokeKind::Inside,
        );
    }
    /// What the floating trash button moves to the Recycle Bin: the grid's
    /// selection (like the grid's own Trash button), the image shown big from
    /// the grid, or the current image. Empty means the button does nothing.
    fn floating_delete_targets(&self) -> Vec<PathBuf> {
        if self.grid && self.grid_viewer.is_none() {
            if self.grid_normal {
                return vec![];
            }
            let mut paths: Vec<PathBuf> = self.delete_selection.iter().cloned().collect();
            paths.sort_by_key(|p| {
                (
                    self.visible.position_of_path(p).unwrap_or(usize::MAX),
                    p.clone(),
                )
            });
            return paths;
        }
        if self.grid {
            return self.grid_viewer.clone().into_iter().collect();
        }
        self.current.clone().into_iter().collect()
    }
    /// The floating trash button of the view shown (single image or grid).
    fn delete_float(&self) -> bool {
        if self.grid {
            self.delete_float_grid
        } else {
            self.delete_float_single
        }
    }
    fn set_delete_float(&mut self, on: bool) {
        if self.grid {
            self.delete_float_grid = on;
        } else {
            self.delete_float_single = on;
        }
    }
    fn floating_delete(&mut self, ctx: &egui::Context) {
        if !self.delete_float() {
            return;
        }
        let s = self.lib.settings.clone();
        let size = s.delete_size;
        let start = s
            .delete_pos
            .map(|v| Pos2::new(v[0], v[1]))
            .unwrap_or_else(|| {
                Pos2::new(
                    ctx.screen_rect().right() - size - 45.,
                    ctx.screen_rect().top() + 110.,
                )
            });
        let mut lock_clicked = false;
        let area = egui::Area::new(Id::new(("floating_trash", self.delete_area_revision)))
            .default_pos(start)
            .movable(!s.delete_pos_locked)
            .constrain(true)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let margin =
                    close_margin(s.close_size.max(s.delete_undo_size).max(s.delete_lock_size));
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::splat(size + margin * 2.), Sense::hover());
                let center = rect.center();
                let radius = size / 2.;
                let targets = self.floating_delete_targets();
                let in_grid = self.grid && self.grid_viewer.is_none();
                let usable = !targets.is_empty() && !self.busy && !self.view_pending;
                // Greyed out while there is nothing to delete.
                let opacity = s.delete_opacity * if usable { 1. } else { 0.4 };
                let color = |c: [u8; 4]| {
                    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], (c[3] as f32 * opacity) as u8)
                };
                // Marking (single image view): the button marks the image
                // shown; hovering does not act (it would mark at once).
                let single = !self.grid && self.grid_viewer.is_none();
                let marking = self.delete_marking && single;
                let marked = marking
                    && targets
                        .first()
                        .is_some_and(|p| self.delete_selection.contains(p));
                let fill = if marked && s.delete_marked_recolor {
                    s.delete_marked_color
                } else {
                    s.delete_color
                };
                ui.painter().circle_filled(center, radius, color(fill));
                // The image's place above the button (single image view).
                if s.delete_counter && single {
                    if let Some(at) = targets
                        .first()
                        .and_then(|p| self.visible.position_of_path(p))
                    {
                        paint_place_above(
                            ui.ctx(),
                            "floating_trash_counter",
                            center - Vec2::new(0., radius),
                            format!("{} / {}", at + 1, self.visible.len()),
                            s.delete_counter_size,
                            s.delete_counter_gap,
                            (255. * s.delete_counter_opacity) as u8,
                        );
                    }
                }
                if s.delete_border {
                    ui.painter().circle_stroke(
                        center,
                        radius,
                        Stroke::new(s.delete_border_width, color(s.delete_border_color)),
                    );
                }
                let response = ui.interact(
                    Rect::from_center_size(center, Vec2::splat(size * 0.7)),
                    Id::new("trash_circle_button"),
                    Sense::click(),
                );
                let response = if usable {
                    response
                } else {
                    response.on_hover_text(if in_grid {
                        "Select images to delete first"
                    } else {
                        "No image to delete"
                    })
                };
                let response = if marking {
                    response.on_hover_text(if marked {
                        "Take the mark off (hold: stop marking)"
                    } else {
                        "Mark this image for the Recycle Bin (hold: stop marking)"
                    })
                } else if single {
                    response.on_hover_text(
                        "Move this image to the Recycle Bin (hold: mark images to delete together)",
                    )
                } else {
                    response
                };
                // Held by the lock zone: hovering never acts (a click does).
                let response = if usable && !marking && !self.float_lock.busy(0) {
                    self.hover.watch_in(HoverArea::Trash, response, true)
                } else {
                    response
                };
                // The marking ring is the border while marking (none without).
                if marking && s.delete_border {
                    ui.painter().circle_stroke(
                        center,
                        radius,
                        Stroke::new(
                            if marked { 4.0_f32 } else { 2. },
                            RED.gamma_multiply(opacity),
                        ),
                    );
                }
                let act = self.lock_zone(ui, 0, center, radius, usable);
                let locked = self.float_lock.busy(0);
                let (clicked, long) = if single && !locked {
                    self.hold_click(ctx, &response, "trash_float")
                } else {
                    (response.clicked() && !locked, false)
                };
                if long {
                    self.toggle_delete_marking();
                }
                let font = (size * 0.16).clamp(10., 28.);
                // In the grid the number of selected images goes below; while
                // marking, the number marked.
                let lines = if in_grid {
                    vec![
                        ("TRASH".to_owned(), -font * 0.55),
                        (targets.len().to_string(), font * 0.65),
                    ]
                } else if marking {
                    vec![
                        (
                            if marked { "MARKED" } else { "MARK" }.to_owned(),
                            -font * 0.55,
                        ),
                        (self.delete_selection.len().to_string(), font * 0.65),
                    ]
                } else {
                    vec![("TRASH".to_owned(), 0.)]
                };
                for (text, dy) in lines {
                    ui.painter().text(
                        center + Vec2::new(0., dy),
                        egui::Align2::CENTER_CENTER,
                        text,
                        egui::FontId::proportional(font),
                        Color32::from_white_alpha((255. * opacity) as u8),
                    );
                }
                if (act || clicked) && usable {
                    if marking {
                        if let Some(p) = targets.first() {
                            if !self.delete_selection.remove(p) && !self.mark_blocked(true, p) {
                                self.delete_selection.insert(p.clone());
                            }
                        }
                    } else {
                        self.request_delete(targets);
                    }
                }
                // The small buttons' border goes with the button's.
                let border = s.delete_border.then(|| {
                    let c = s.delete_border_color;
                    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
                });
                let small = s.close_size;
                let close = small_center(center, radius, small, small, s.close_angle, 0.);
                let r = float_small_button(
                    ui,
                    close,
                    small,
                    Id::new("trash_close"),
                    s.delete_close_opacity,
                    border,
                )
                .on_hover_text("Hide the floating trash button");
                let r = self.hover.watch_in(HoverArea::Trash, r, false);
                ui.painter().text(
                    close,
                    egui::Align2::CENTER_CENTER,
                    "×",
                    egui::FontId::proportional(small * 0.7),
                    Color32::from_white_alpha((255. * s.delete_close_opacity) as u8),
                );
                let at = small_center(
                    center,
                    radius,
                    small,
                    s.delete_lock_size,
                    s.close_angle,
                    -1.,
                );
                lock_clicked = float_lock_button(
                    ui,
                    at,
                    s.delete_lock_size,
                    Id::new("trash_lock"),
                    s.delete_lock_opacity,
                    border,
                    s.delete_pos_locked,
                    s.delete_lock_icon,
                );
                if r.clicked() {
                    self.set_delete_float(false);
                    if self.delete_marking && !self.grid {
                        self.toggle_delete_marking();
                    }
                }
                // Restore deleted beside the ×, one button further round.
                let undo_size = s.delete_undo_size;
                let undo = small_center(center, radius, small, undo_size, s.close_angle, 1.);
                let restorable = self.restorable();
                let can = restorable > 0 && !self.busy && !self.view_pending;
                let r = float_small_button(
                    ui,
                    undo,
                    undo_size,
                    Id::new("trash_undo"),
                    s.delete_undo_opacity,
                    border,
                )
                .on_hover_text(if can {
                    format!("Restore deleted ({restorable})")
                } else {
                    "Nothing to restore".to_owned()
                });
                let r = self.hover.watch_in(HoverArea::Trash, r, false);
                let fade = if can { 1. } else { 0.4 };
                // An undo arrow (the monospace font has ↶).
                ui.painter().text(
                    undo,
                    egui::Align2::CENTER_CENTER,
                    "↶",
                    egui::FontId::monospace(undo_size * 0.8),
                    Color32::from_white_alpha((255. * s.delete_undo_opacity * fade) as u8),
                );
                if r.clicked() && can {
                    self.request_restore();
                }
            });
        if lock_clicked {
            self.lib.settings.delete_pos_locked = !self.lib.settings.delete_pos_locked;
            self.changed();
        }
        let p = area.response.rect.min;
        if self.lib.settings.delete_pos != Some([p.x, p.y]) {
            self.lib.settings.delete_pos = Some([p.x, p.y]);
            self.changed();
        }
    }
    fn settings_window(&mut self, ctx: &egui::Context) {
        // Thumbnails are made at the size set from now on (also after
        // Cancel or Reset put another size back).
        let side = self.lib.settings.thumbnail_side();
        if !self.lib.settings.thumbnail_sizes_made.contains(&side) {
            self.lib.settings.thumbnail_sizes_made.push(side);
            self.changed();
        }
        self.follow_remake();
        if !self.settings {
            self.settings_snapshot = None;
            self.edit_grid_settings_of(false);
            if !self.thumb_preview.samples().is_empty() || self.thumb_preview.busy() {
                self.thumb_preview = Default::default();
            }
            return;
        }
        // What Cancel goes back to.
        if self.settings_snapshot.is_none() {
            self.settings_snapshot = Some(Box::new(self.lib.settings.clone()));
        }
        let before = serde_json::to_vec(&self.lib.settings).unwrap_or_default();
        let sort_before = (
            self.lib.settings.sort_key,
            self.lib.settings.sort_descending,
        );
        let mut open = true;
        let mut invalidate = false;
        let mut actions = vec![];
        egui::Window::new("Settings")
            .title_bar(false)
            .open(&mut open)
            .default_width(750.)
            .default_height(610.)
            .resizable(true)
            .show(ctx, |ui| {
                self.settings_contents(ui, &mut invalidate, &mut actions)
            });
        self.settings = open;
        self.sync_history_limit();
        if before != serde_json::to_vec(&self.lib.settings).unwrap_or_default() {
            self.changed();
        }
        if invalidate {
            self.images.invalidate();
        }
        if sort_before
            != (
                self.lib.settings.sort_key,
                self.lib.settings.sort_descending,
            )
        {
            self.sort_files();
            if !self.lib.settings.sort_key.needs_metadata() {
                self.rebuild();
            }
        }
        for action in actions {
            match action {
                "done" => self.settings = false,
                "cancel" => self.cancel_settings(),
                "rescan" => self.dialog = Some(Dialog::Rescan),
                "reindex" => self.dialog = Some(Dialog::Reindex),
                "check_index" => self.check_index(),
                "library_refresh" => self.follow_watched_folders(),
                "move_history" => self.show_move_history(),
                "note_places" => {
                    self.lib.settings.save_note_pos = None;
                    self.lib.settings.close_note_pos = None;
                    self.note_layout += 1;
                }
                "usn_install" | "usn_remove" | "usn_test" => self.usn_action(action),
                "usn_refresh" => self.usn_refresh(),
                "show_failures" => self.dialog = Some(Dialog::Failures),
                "clear_failures" => {
                    crate::failures::clear();
                    self.failure_counts = [0; 4];
                }
                "watch_check" => {
                    if let Some(handle) = &self.watch.handle {
                        handle.check_now();
                    }
                }
                "clear_thumbnails" => self.dialog = Some(Dialog::ClearThumbnails),
                "remake_thumbnails" => {
                    self.images
                        .disk_cache
                        .remake(self.lib.settings.thumbnail_side());
                    self.remake_followed = false;
                }
                "remake_folder" => self.remake_open_folder(),
                "remake_stop" => self.images.disk_cache.stop_remake(),
                "remake_forget" => self.images.disk_cache.forget_remake(),
                "recover" => {
                    self.dialog = Some(Dialog::Recover(self.lib.settings.destination.clone()))
                }
                "backup_now" => self.backup(None),
                other => self.pick(other),
            }
        }
    }
    fn settings_contents(
        &mut self,
        ui: &mut egui::Ui,
        invalidate: &mut bool,
        actions: &mut Vec<&'static str>,
    ) {
        // Pages in a column at the left, the page beside it, Done / Cancel
        // and the profile in use below.
        // Room for the separator and the buttons: content taller than the
        // window would make the window grow every frame.
        let footer = 64.;
        let height = (ui.available_height() - footer).max(160.);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(170., height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(170.);
                    ui.heading("Settings");
                    ui.add_space(4.);
                    ui.horizontal(|ui| {
                        let search = ui.add(
                            egui::TextEdit::singleline(&mut self.settings_query)
                                .hint_text("Search settings")
                                .desired_width(134.),
                        );
                        let search_id = search.id;
                        self.hover.watch(search, false);
                        // × empties the search and leaves the cursor in the field.
                        let clear = ui
                            .add_enabled(
                                !self.settings_query.is_empty(),
                                egui::Button::new("×").frame(false),
                            )
                            .on_hover_text("Clear the search");
                        if self.hover.watch(clear, false).clicked() {
                            self.settings_query.clear();
                            ui.memory_mut(|m| m.request_focus(search_id));
                        }
                    });
                    let mut loose = self.lib.settings.settings_search_loose;
                    let r = ui.checkbox(&mut loose, RichText::new("Looser matching").size(12.));
                    let r = r.on_hover_text("Also finds words with a letter wrong, missing or extra, and the start of a word");
                    self.hover.watch(r, false);
                    if loose != self.lib.settings.settings_search_loose {
                        self.lib.settings.settings_search_loose = loose;
                    }
                    ui.add_space(6.);
                    // Searching: how many controls of each page match.
                    let counts = self.settings_search_counts(ui);
                    let none = !counts.is_empty() && counts.iter().all(|n| *n == 0);
                    // A new search: to the first page with matches when the
                    // page shown has none.
                    let query = self.settings_query.trim().to_lowercase();
                    if self.settings_last_query != query {
                        self.settings_last_query = query;
                        if counts.get(self.settings_tab) == Some(&0) {
                            if let Some(first) = counts.iter().position(|n| *n > 0) {
                                self.settings_tab = first;
                            }
                        }
                    }
                    for (i, name) in SETTINGS_PAGES.iter().enumerate() {
                        // Nothing found: no page is chosen.
                        let chosen = self.settings_tab == i && !none;
                        let label = match counts.get(i) {
                            Some(&n) if n > 0 => format!("{name}  ({n})"),
                            _ => (*name).to_owned(),
                        };
                        let text = RichText::new(label).size(14.);
                        let text = if chosen {
                            text.color(GREEN).strong()
                        } else if counts.get(i) == Some(&0) {
                            text.color(MUTED.gamma_multiply(0.6))
                        } else {
                            text
                        };
                        // The chosen page: a smaller button after its name
                        // folds or unfolds all its sections.
                        let fold = chosen
                            && counts.is_empty()
                            && self.settings_sections.len() > 1
                            && self
                                .settings_sections
                                .first()
                                .is_some_and(|(k, _)| k.starts_with(&format!("{i}/")));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.;
                            let r = ui.add_sized(
                                [if fold { 132. } else { 160. }, 26.],
                                egui::Button::new(text).selected(chosen).frame(chosen),
                            );
                            if self.hover.watch(r, false).clicked() {
                                self.settings_tab = i;
                            }
                            if fold {
                                let any_open = self.settings_sections.iter().any(|(_, o)| *o);
                                let r = ui
                                    .add_sized(
                                        [26., 22.],
                                        egui::Button::new(
                                            RichText::new(if any_open { "−" } else { "+" })
                                                .size(13.),
                                        ),
                                    )
                                    .on_hover_text(if any_open {
                                        "Fold all sections of this page"
                                    } else {
                                        "Unfold all sections of this page"
                                    });
                                if self.hover.watch(r, false).clicked() {
                                    let folded = &mut self.lib.settings.settings_folded;
                                    for (key, _) in &self.settings_sections {
                                        if any_open {
                                            folded.insert(key.clone());
                                        } else {
                                            folded.remove(key);
                                        }
                                    }
                                }
                            }
                        });
                    }
                },
            );
            // A line between the pages and the page, as tall as they are (a
            // separator here would take all the height there is and grow
            // the window every frame).
            let (line, _) = ui.allocate_exact_size(Vec2::new(9., height), Sense::hover());
            ui.painter().vline(
                line.center().x,
                line.y_range(),
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
            ui.vertical(|ui| {
                // Fills the window's height (the window can be made taller);
                // the room for the buttons below is kept, or the window
                // would grow every frame.
                egui::ScrollArea::vertical()
                    .id_salt(("settings_page", self.settings_tab))
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        self.hover.search = self.settings_query.trim().to_lowercase();
                        self.hover.loose = self.lib.settings.settings_search_loose;
                        if self.settings_nothing_found() {
                            // Nothing on any page: say so instead of a page.
                            ui.add_space(40.);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "No settings match \"{}\"",
                                        self.settings_query.trim()
                                    ))
                                    .size(18.)
                                    .color(MUTED),
                                );
                                ui.add_space(6.);
                                ui.label(
                                    RichText::new(if self.lib.settings.settings_search_loose {
                                        "Try fewer or other words."
                                    } else {
                                        "Try fewer or other words, or Looser matching."
                                    })
                                    .color(MUTED),
                                );
                            });
                            self.hover.search.clear();
                            return;
                        }
                        self.hover.first_found = None;
                        self.settings_controls(ui, self.settings_tab, invalidate, actions);
                        self.settings_sections = std::mem::take(&mut self.hover.fold_seen);
                        // A new search or page: the first match in view.
                        let key = (self.hover.search.clone(), self.settings_tab);
                        if let Some(rect) = self.hover.first_found.take() {
                            if self.settings_scrolled.as_ref() != Some(&key) {
                                ui.scroll_to_rect(rect, Some(egui::Align::Center));
                                self.settings_scrolled = Some(key);
                            }
                        }
                        self.hover.search.clear();
                        self.hover.found.clear();
                    });
            });
        });
        ui.separator();
        ui.horizontal(|ui| {
            if self.hover.button(ui, "Done", false, true, false) {
                actions.push("done");
            }
            let cancel = ui
                .add(egui::Button::new("Cancel"))
                .on_hover_text("Undo the changes made since Settings was opened");
            if self.hover.watch(cancel, false).clicked() {
                actions.push("cancel");
            }
            ui.label(RichText::new("Saved automatically.").color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // The profile in use; a click shows Profiles & backup.
                let active = self.lib.settings.active_profile.clone();
                let differences = self.lib.settings.profile_differences();
                let text = match (active.is_empty(), differences) {
                    (true, _) => "Profile: none".to_owned(),
                    (false, 0) => format!("Profile: {active}"),
                    (false, n) => format!("Profile: {active} — {n} changed"),
                };
                let r = plain_text_link(ui, text, false, true).on_hover_text("Profiles");
                if self.hover.watch(r, false).clicked() {
                    self.settings_tab = SETTINGS_PROFILES;
                }
            });
        });
    }
    /// The Grid page: whose grid settings it shows, the grid's or the Move
    /// grid's (marked images).
    fn grid_target_switch(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Settings of");
            let open = self.move_grid.is_some();
            let moving = open || self.settings_move_target;
            if self.hover.button(ui, "Grid", !moving, !open, false) {
                self.edit_grid_settings_of(false);
            }
            if self
                .hover
                .button(ui, "Move grid (marked images)", moving, !open, false)
            {
                self.edit_grid_settings_of(true);
            }
        });
        if self.move_grid.is_some() || self.settings_move_target {
            ui.label(
                RichText::new("These are the Move grid's own grid settings; the grid keeps its own. The Move grid's other settings are under Move & delete.")
                    .color(MOVE_BLUE),
            );
        }
    }
    /// Profiles & backup: the profile in use and its buttons.
    fn profile_page(&mut self, ui: &mut egui::Ui) {
        self.profile_row(ui);
        ui.label(RichText::new("A profile keeps the display and interaction settings under a name. Folders, watching, caches, backups, the graphics backend and diagnostics stay as they are. The bars' Profile button and the right-click menu switch profiles too.").color(MUTED));
    }
    /// Settings' search: each page drawn unseen (nothing can be clicked)
    /// to count the controls whose label has the words. Empty: not
    /// searching.
    fn settings_search_counts(&mut self, ui: &mut egui::Ui) -> Vec<usize> {
        let query = self.settings_query.trim().to_lowercase();
        if query.is_empty() {
            self.settings_counts.clear();
            return vec![];
        }
        let scroll = self.settings_scroll;
        let mut counts = vec![];
        for page in 0..SETTINGS_PAGES.len() {
            self.hover.search = query.clone();
            self.hover.loose = self.lib.settings.settings_search_loose;
            self.hover.found.clear();
            let area = Rect::from_min_size(Pos2::new(-20000., -20000.), Vec2::new(600., 20000.));
            let mut unseen = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("settings_search", page))
                    .max_rect(area)
                    .invisible(),
            );
            // Only counting: anything the unseen pages would ask for is
            // dropped.
            self.settings_controls(&mut unseen, page, &mut false, &mut vec![]);
            counts.push(self.hover.found.len());
            self.hover.first_found = None;
        }
        self.hover.search.clear();
        self.hover.found.clear();
        self.settings_scroll = scroll;
        self.settings_counts = counts.clone();
        counts
    }
    /// A search that nothing on any page matches.
    fn settings_nothing_found(&self) -> bool {
        !self.settings_query.trim().is_empty()
            && !self.settings_counts.is_empty()
            && self.settings_counts.iter().all(|n| *n == 0)
    }
    fn settings_controls(
        &mut self,
        ui: &mut egui::Ui,
        page: usize,
        invalidate: &mut bool,
        actions: &mut Vec<&'static str>,
    ) {
        let page = page.min(SETTINGS_PAGES.len() - 1);
        ui.horizontal(|ui| {
            ui.heading(SETTINGS_PAGES[page]);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.hover.button(
                    ui,
                    "Reset this page…",
                    false,
                    !SETTINGS_RESET[page].is_empty(),
                    false,
                ) {
                    self.dialog = Some(Dialog::ResetSettingsPage(page));
                }
            });
        });
        self.hover.fold_page = page;
        self.hover.fold_seen.clear();
        self.hover.folded = std::mem::take(&mut self.lib.settings.settings_folded);
        // Calls needing all of `self` come before the settings are borrowed.
        match page {
            2 => self.grid_target_switch(ui),
            SETTINGS_PROFILES if self.hover.section(ui, "Profiles") => self.profile_page(ui),
            _ => {}
        }
        let pregen_pause = self.pregen_pause();
        let tile = self.preview_tile(ui.ctx());
        let sample_image = self.preview_image();
        let first_views_here = self
            .visible
            .first()
            .is_some_and(|path| self.lib.settings.first_views_for(&path));
        let s = &mut self.lib.settings;
        let tail = s.path_tail_settings;
        let h = &mut self.hover;
        match page {
            0 => {
                if h.section(ui, "Image") {
                    h.note(ui, "Image sizing");
                    ui.horizontal_wrapped(|ui| {
                        for mode in [DisplayMode::Fit, DisplayMode::Fill, DisplayMode::ShrinkOnly] {
                            if h.button(ui, mode.label(), s.view_mode() == mode, true, false) {
                                s.display_mode = Some(mode);
                            }
                        }
                    });
                    h.note(ui, "Fit shows the whole image. Fill covers the window and crops the edges, keeping the aspect ratio. Shrink only does not enlarge small images.");
                    h.check(
                        ui,
                        &mut s.colour_manage,
                        "Show images with an embedded colour profile in sRGB (colour management)",
                    );
                    h.note(ui, RichText::new("Photos saved in a wide colour space (Display P3 from phones, Adobe RGB) otherwise look dull or off. Images without a profile, or with an sRGB one, are shown as they are. The screen is taken to show sRGB. Thumbnails and first views are made again after a change.").color(MUTED));
                    h.check(
                        ui,
                        &mut s.animate_gif,
                        "Play animations: GIF, animated PNG and WebP (single image view and the big image from the grid)",
                    );
                    ui.add_enabled_ui(s.animate_gif, |ui| {
                        h.slider(
                            ui,
                            &mut s.animation_mb,
                            64..=8192,
                            "Animation memory limit (MB)",
                        );
                    });
                    h.note(ui, RichText::new("Frames are kept decoded in video memory while the animation is shown. A larger animation shows its first frame; grid thumbnails always show the first frame. An animation that should play a set number of times stops on its last frame.").color(MUTED));
                }
                if h.section(ui, "Magnifier") {
                    h.check(
                        ui,
                        &mut s.magnifier,
                        "Hold the left mouse button for a magnifying glass",
                    );
                    h.slider(ui, &mut s.lens_px, 80.0..=700.0, "Lens diameter (px)");
                    h.slider(ui, &mut s.lens_zoom, 1.1..=12.0, "Lens magnification");
                    h.check(ui, &mut s.lens_border, "Magnifier border");
                    h.check(ui, &mut s.lens_soft_edges, "Soft magnifier edges");
                    h.slider(ui, &mut s.lens_feather_px, 1.0..=60.0, "Edge softness (px)");
                    h.check(ui, &mut s.lens_full_window, "Full-window zoom");
                    h.note(ui, "Hold and move the left mouse button to magnify. Full-window zoom follows the pointer across the image viewing area; release to restore the view.");
                }
                if h.section(ui, "While an image loads") {
                    h.check(
                        ui,
                        &mut s.jpeg_preview,
                        "Show a quick preview while the image loads",
                    );
                    h.note(ui, "Uses cached thumbnails, embedded JPEG previews or reduced JPEG decoding. Magnification waits for full detail.");
                    h.check(
                    ui,
                    &mut s.fast_browse_previews,
                    "While browsing fast, show quick previews and load full images when you stop",
                );
                    ui.add_enabled_ui(s.fast_browse_previews, |ui| {
                        h.slider(
                            ui,
                            &mut s.fast_browse_rate,
                            2..=12,
                            "Fast from this many images a second",
                        );
                        h.slider(
                            ui,
                            &mut s.fast_browse_pause_ms,
                            50..=800,
                            "Pause before the full image is read (ms)",
                        );
                        h.slider(
                            ui,
                            &mut s.fast_browse_ahead,
                            4..=48,
                            "Previews prepared ahead while fast",
                        );
                    });
                    h.note(ui, "Previews come from the thumbnail and first-view caches; the full image is read once browsing pauses, so a hard disk is not kept busy with images you pass. A shorter pause sharpens sooner but may start reads you then skip. Sharp previews need first views (Performance > First views).");
                    h.check(
                        ui,
                        &mut s.keep_previous_image,
                        "Keep the previous image on screen until the next one is ready",
                    );
                    h.check(
                        ui,
                        &mut s.fullscreen_image_only,
                        "Fullscreen shows only the image (no top bar, image number or notices)",
                    );
                }
                if h.section(ui, "Title") {
                    h.check(
                        ui,
                        &mut s.image_title_folder,
                        "Image view title: the folder before the image name",
                    );
                    h.check(
                        ui,
                        &mut s.path_forward_slashes,
                        "Show folder paths with forward slashes (D:/Photos)",
                    );
                    for (which, t) in [
                        ("on the Settings pages", &mut s.path_tail_settings),
                        (
                            "elsewhere (title, Info, Move dialog, move history)",
                            &mut s.path_tail_other,
                        ),
                    ] {
                        h.check(
                            ui,
                            &mut t.on,
                            &format!("Paths {which}: the last folders in their own colour"),
                        );
                        if t.on {
                            h.slider(
                                ui,
                                &mut t.folders,
                                1..=8,
                                &format!("Paths {which}: how many last folders"),
                            );
                            h.check(
                                ui,
                                &mut t.no_slashes,
                                &format!("Paths {which}: no slashes between the coloured folders"),
                            );
                            color_controls(
                                ui,
                                h,
                                &mut t.color,
                                &format!("Paths {which}: colour of the last folders"),
                            );
                        }
                    }
                    h.slider(
                        ui,
                        &mut s.title_raise,
                        -6.0..=6.0,
                        "Raise the title beside NOIRVIEW (px, 0 = same baseline)",
                    );
                }
            }
            1 => {
                if h.section(ui, "Order") {
                    order_controls(ui, h, &mut s.order, "browse_order");
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "Sort images by");
                        for k in crate::sorting::SortKey::ALL {
                            if h.button(ui, k.label(), s.sort_key == k, true, false) {
                                s.sort_key = k;
                            }
                        }
                        if h.button(ui, "Descending", s.sort_descending, true, false) {
                            s.sort_descending = !s.sort_descending;
                        }
                    });
                }
                if h.section(ui, "Mouse wheel") {
                    h.check(ui, &mut s.wheel_up_next, "Scroll up for next image");
                    h.check(
                    ui,
                    &mut s.random_wheel_both,
                    "Random / Shuffle order: scrolling either way shows a new image (no history)",
                );
                    h.note(
                    ui,
                    "On: scroll up for Next, down for Previous. Off reverses the wheel direction.",
                );
                }
                if h.section(ui, "History") {
                    h.slider(
                        ui,
                        &mut s.history_limit,
                        2..=100_000,
                        "History length (visits)",
                    );
                    h.note(ui, format!("Recent trail: {} / {} visits. Includes the current image and repeated visits. Distant visits are forgotten at the limit.",self.nav.history_len(),self.nav.history_limit()));
                    h.note(ui, "Changing the browsing order starts a new trail at the current image. Within one order, Previous follows the recorded trail.");
                    h.check(
                        ui,
                        &mut s.keep_selected_tags,
                        "Keep selected tags when the image changes (with tag lock)",
                    );
                }
                if h.section(ui, "Round notice") {
                    h.check(
                        ui,
                        &mut s.round_notice,
                        "Tell me when all images have been shown (In order, Shuffle)",
                    );
                    ui.add_enabled_ui(s.round_notice, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            h.note(ui, "As");
                            if h.button(ui, "a notice", !s.round_notice_dialog, true, false) {
                                s.round_notice_dialog = false;
                            }
                            if h.button(ui, "a dialog", s.round_notice_dialog, true, false) {
                                s.round_notice_dialog = true;
                            }
                        });
                    });
                    ui.add_enabled_ui(s.round_notice && !s.round_notice_dialog, |ui| {
                        h.slider(
                            ui,
                            &mut s.round_notice_size,
                            10.0..=120.0,
                            "Notice text size",
                        );
                        h.slider(
                            ui,
                            &mut s.round_notice_secs,
                            0.5..=60.0,
                            "Notice shown for (s)",
                        );
                        h.slider(
                            ui,
                            &mut s.round_notice_opacity,
                            0.05..=1.0,
                            "Notice opacity",
                        );
                        h.slider(
                            ui,
                            &mut s.round_notice_images,
                            0..=50,
                            "…or gone after this many new images (0 = only the time)",
                        );
                        ui.horizontal_wrapped(|ui| {
                            h.check(ui, &mut s.round_notice_fade, "Fade in and out");
                            ui.add_enabled_ui(s.round_notice_fade, |ui| {
                                h.slider(ui, &mut s.round_notice_fade_ms, 50..=2000, "Fade (ms)");
                            });
                        });
                        h.check(
                            ui,
                            &mut s.round_notice_image_only,
                            "Also in fullscreen showing only the image",
                        );
                        ui.horizontal_wrapped(|ui| {
                            h.note(ui, "Notice place");
                            for (value, label) in
                                [("top", "Top"), ("center", "Centre"), ("bottom", "Bottom")]
                            {
                                if h.button(ui, label, s.round_notice_place == value, true, false) {
                                    s.round_notice_place = value.to_owned();
                                }
                            }
                            h.note(ui, "Colour");
                            let c = s.round_notice_color;
                            let mut color = Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
                            if ui.color_edit_button_srgba(&mut color).changed() {
                                s.round_notice_color = color.to_srgba_unmultiplied();
                            }
                        });
                    });
                    h.note(ui, RichText::new("In the image view: once every image of the list has been shown, a new round begins. The toolbar's round button (in the group by default) turns this on and off.").color(MUTED));
                }
                if h.section(ui, "Window edges") {
                    h.check(
                        ui,
                        &mut s.edges,
                        "Browse by hovering at the left / right edge",
                    );
                    h.slider(
                        ui,
                        &mut s.side_px,
                        2.0..=800.0,
                        "Side activation strip (px)",
                    );
                    h.slider(ui, &mut s.side_ms, 0..=4000, "Side activation delay (ms)");
                    h.check(
                        ui,
                        &mut s.top_delete,
                        "Move image to Recycle Bin at the top edge",
                    );
                    h.slider(ui, &mut s.top_px, 2.0..=600.0, "Top activation strip (px)");
                    h.slider(ui, &mut s.top_ms, 0..=6000, "Top activation delay (ms)");
                    h.note(ui, RichText::new("Strips cover at most 45 % of the window. With a 0 ms top delay and no confirmation, touching the top edge moves the image to the Recycle Bin at once.").color(MUTED));
                }
                if h.section(ui, "Slideshow") {
                    h.slider(ui, &mut s.slideshow_secs, 0.5..=120.0, "Seconds per image");
                    order_controls(ui, h, &mut s.slideshow_order, "slide_order");
                    h.slider(
                        ui,
                        &mut s.slideshow_side_px,
                        2.0..=800.0,
                        "Slideshow side strip (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.slideshow_side_ms,
                        0..=4000,
                        "Slideshow side delay (ms)",
                    );
                    h.slider(
                        ui,
                        &mut s.slideshow_top_px,
                        2.0..=600.0,
                        "Slideshow top strip (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.slideshow_top_ms,
                        0..=4000,
                        "Slideshow pause / resume delay (ms)",
                    );
                    h.note(
                        ui,
                        "During a slideshow the top edge pauses / resumes; it never deletes.",
                    );
                }
            }
            2 => {
                if h.section(ui, "Pages") {
                    h.slider(
                        ui,
                        &mut s.thumbnail_count,
                        1..=64,
                        "Images per thumbnail page",
                    );
                    h.check(
                        ui,
                        &mut s.grid_round_full,
                        "Round page size up to fill the grid",
                    );
                    h.note(ui, "When a page size leaves empty cells, it is rounded up to the next full grid, if the folder has enough images. − / + then step between full sizes.");
                    h.check(
                        ui,
                        &mut s.grid_page_arrows,
                        "Previous / Next page arrows in the grid controls",
                    );
                    h.check(
                        ui,
                        &mut s.grid_open_at_current,
                        "Open the grid at the page of the image being viewed",
                    );
                    h.check(
                        ui,
                        &mut s.grid_random_both,
                        "Random / Shuffle page order: both directions show a new page (no history)",
                    );
                    h.check(
                    ui,
                    &mut s.filter_per_view,
                    "Separate filters for the grid and the image view (off: one filter for both)",
                );
                    h.check(
                        ui,
                        &mut s.grid_wheel_pages,
                        "Mouse wheel changes the grid page",
                    );
                    h.check(
                        ui,
                        &mut s.grid_wheel_down_next,
                        "In the grid, scroll down for the next row or page (like a page scrolls)",
                    );
                    h.check(
                    ui,
                    &mut s.grid_wheel_sideways,
                    "Sideways scrolling changes the grid page too (tilted wheel, touchpad, Shift+wheel)",
                );
                    if s.grid_wheel_sideways {
                        h.check(
                            ui,
                            &mut s.grid_sideways_left_next,
                            "Scroll left for the next row or page (instead of right)",
                        );
                    }
                    h.check(
                    ui,
                    &mut s.grid_page_wrap,
                    "Grid pages wrap around: back from the first page to the last, on from the last to the first (In order pages)",
                );
                    h.check(
                    ui,
                    &mut s.grid_position_bar,
                    "Position bar beside the grid: where the page lies in the whole list; click or drag it to go anywhere (In order pages)",
                );
                    ui.add_enabled_ui(s.grid_position_bar, |ui| {
                        h.slider(
                            ui,
                            &mut s.grid_position_bar_pages,
                            2..=200,
                            "…when the list has at least this many pages",
                        );
                        ui.horizontal_wrapped(|ui| {
                            h.note(ui, "Bar at the");
                            for (side, label) in [
                                ("right", "Right"),
                                ("left", "Left"),
                                ("top", "Top"),
                                ("bottom", "Bottom"),
                            ] {
                                if h.button(
                                    ui,
                                    label,
                                    s.grid_position_bar_side == side,
                                    true,
                                    false,
                                ) {
                                    s.grid_position_bar_side = side.to_string();
                                }
                            }
                        });
                        h.check(
                            ui,
                            &mut s.grid_position_bar_label,
                            "While dragging, show the page in a small box beside the handle",
                        );
                    });
                    h.check(
                    ui,
                    &mut s.grid_scroll_on,
                    "The page scrolls on: the wheel and page arrows bring the next page up instead of turning the page (In order pages)",
                );
                    ui.add_enabled_ui(s.grid_scroll_on, |ui| {
                        h.check(
                            ui,
                            &mut s.grid_scroll_row,
                            "One row at a time (instead of a page)",
                        );
                    });
                    h.check(
                        ui,
                        &mut s.confirm_preset_remove,
                        "Confirm before removing a page-size button",
                    );
                }
                if h.section(ui, "Opening") {
                    ui.horizontal_wrapped(|ui| {
                        use crate::model::GridStartMode as M;
                        h.note(ui, "Grid opens in");
                        for (mode, label) in [
                            (M::Selection, "Selection mode"),
                            (M::Normal, "Normal mode"),
                            (M::LastUsed, "Last used mode"),
                        ] {
                            if h.button(ui, label, s.grid_start_mode == mode, true, false) {
                                s.grid_start_mode = mode;
                            }
                        }
                    });
                }
                if h.section(ui, "Controls") {
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "Grid controls");
                        if h.button(ui, "Text buttons", !s.grid_bar_icons, true, false) {
                            s.grid_bar_icons = false;
                        }
                        if h.button(ui, "Icon bar", s.grid_bar_icons, true, false) {
                            s.grid_bar_icons = true;
                        }
                    });
                    ui.add_enabled_ui(!s.grid_bar_icons, |ui| {
                    h.check(ui, &mut s.grid_controls_top, "Text buttons at the top");
                    h.check(
                        ui,
                        &mut s.grid_hide_toolbar_text,
                        "Hide the floating toolbar on the grid page with the text buttons (they then also have Open folder and the floating trash)",
                    );
                });
                    h.check(
                    ui,
                    &mut s.grid_bar_fixed_width,
                    "Grid controls keep their width (page number and counts take the room of their widest value)",
                );
                    h.note(ui, RichText::new("Controls that do not fit in the window go behind » at the right end, which shows them in a bar above.").color(MUTED));
                    ui.add_enabled_ui(s.grid_bar_icons, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "Icon bar");
                        if h.button(ui, "Always shown", s.grid_bar_fixed, true, false) {
                            s.grid_bar_fixed = true;
                        }
                        if h.button(
                            ui,
                            "Opens at the bottom edge (like the toolbar)",
                            !s.grid_bar_fixed,
                            true,
                            false,
                        ) {
                            s.grid_bar_fixed = false;
                        }
                    });
                    h.slider(
                        ui,
                        &mut s.grid_bar_bottom,
                        0.0..=1500.0,
                        "Icon bar distance from bottom (px)",
                    );
                    h.check(
                        ui,
                        &mut s.grid_hide_toolbar,
                        "Hide the floating toolbar on the grid page (otherwise it is stacked above the icon bar)",
                    );
                    h.note(ui, RichText::new("Always shown: the grid leaves room for the bar. Opening at the bottom edge: the lock icon on the bar (or the grid lock in Display settings) keeps it open. Without the toolbar the bar also has Filter, Open folder and the floating trash button.").color(MUTED));
                });
                    // Icon colours, and box and text colours of the text buttons.
                    for (title, which) in [
                        ("Icon bar colours", 0),
                        ("Text button box colours", 1),
                        ("Text button text colours", 2),
                    ] {
                        egui::CollapsingHeader::new(title).show(ui, |ui| {
                            let (colors, default) = match which {
                                0 => (&mut s.grid_bar_colors, ICON_COLOR),
                                1 => (&mut s.grid_text_colors, TEXT_BUTTON_FILL),
                                _ => (&mut s.grid_text_font_colors, ICON_COLOR),
                            };
                            for (key, name, _) in GRID_BUTTONS {
                                if which > 0 && *key == "lock" {
                                    continue;
                                }
                                let mut color = colors.get(*key).copied().unwrap_or(default);
                                color_controls(ui, h, &mut color, name);
                                if color != default || colors.contains_key(*key) {
                                    colors.insert((*key).to_owned(), color);
                                }
                            }
                            if h.button(ui, "Reset colours", false, !colors.is_empty(), false) {
                                colors.clear();
                            }
                        });
                    }
                }
                if h.section(ui, "Under the images and the title") {
                    h.check(
                        ui,
                        &mut s.grid_keep_tag_mode,
                        "Keep grid tag mode and palette open after saving keywords",
                    );
                    h.check(
                        ui,
                        &mut s.grid_show_marks,
                        "Show keywords and Favorite / Elite under grid images",
                    );
                    ui.add_enabled_ui(s.grid_show_marks, |ui| {
                        h.check(
                            ui,
                            &mut s.grid_marks_icons,
                            "Favorite / Elite as icons only (♥ / ★)",
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "Grid page title");
                        if h.button(ui, "first – last image", s.grid_caption_range, true, false) {
                            s.grid_caption_range = true;
                        }
                        if h.button(ui, "first image – ...", !s.grid_caption_range, true, false) {
                            s.grid_caption_range = false;
                        }
                    });
                    h.check(
                        ui,
                        &mut s.grid_caption_folder,
                        "Grid page title: the folder before the image name",
                    );
                    h.check(
                        ui,
                        &mut s.grid_caption_count,
                        "Grid page title: the number of images at the end",
                    );
                }
                if h.section(ui, "Hover preview") {
                    h.check(
                        ui,
                        &mut s.grid_hover_preview,
                        "Hover preview: rest on a grid image to show it larger",
                    );
                    h.slider(
                        ui,
                        &mut s.hover_preview_ms,
                        150..=3000,
                        "Hover preview delay (ms)",
                    );
                    h.check(
                        ui,
                        &mut s.hover_circle,
                        "Hover preview starts only from a circle in the middle of the image",
                    );
                    h.slider(
                        ui,
                        &mut s.hover_circle_pct,
                        10.0..=100.0,
                        "Circle diameter (% of the image's shorter side)",
                    );
                    h.slider(
                        ui,
                        &mut s.hover_circle_reveal_px,
                        0.0..=400.0,
                        "Show the circle when the pointer is this close (px)",
                    );
                    h.check(
                        ui,
                        &mut s.hover_circle_fade,
                        "Fade the circle in as the pointer approaches",
                    );
                    h.check(
                        ui,
                        &mut s.hover_circle_always,
                        "Always show the circle on every image (faint)",
                    );
                    h.slider(
                        ui,
                        &mut s.hover_circle_opacity,
                        0.004..=1.0,
                        "Circle opacity",
                    );
                    h.slider(
                        ui,
                        &mut s.hover_circle_width,
                        0.5..=4.0,
                        "Circle line width (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.preview_size,
                        40.0..=100.0,
                        "Preview size (% of the grid area)",
                    );
                    h.check(
                        ui,
                        &mut s.preview_close_top,
                        "Close the preview from a top strip",
                    );
                    h.check(
                        ui,
                        &mut s.preview_close_left,
                        "Close the preview from a left strip",
                    );
                    h.check(
                        ui,
                        &mut s.preview_close_right,
                        "Close the preview from a right strip",
                    );
                    h.check(
                        ui,
                        &mut s.preview_close_click,
                        "Close the preview with a left click",
                    );
                    h.slider(
                        ui,
                        &mut s.preview_close_px,
                        2.0..=800.0,
                        "Preview closing strip size (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.preview_close_ms,
                        0..=3000,
                        "Preview closing delay (ms)",
                    );
                    h.slider(
                        ui,
                        &mut s.preview_close_move_px,
                        0.0..=1000.0,
                        "Close the preview when the pointer moves this far (px, 0 = off)",
                    );
                    ui.add_enabled_ui(s.preview_close_move_px > 0., |ui| {
                        ui.horizontal_wrapped(|ui| {
                            h.note(ui, "In this direction");
                            for (value, label) in [
                                ("any", "Any"),
                                ("up", "Up"),
                                ("down", "Down"),
                                ("left", "Left"),
                                ("right", "Right"),
                            ] {
                                if h.button(
                                    ui,
                                    label,
                                    s.preview_close_move_dir == value,
                                    true,
                                    false,
                                ) {
                                    s.preview_close_move_dir = value.to_owned();
                                }
                            }
                        });
                    });
                    h.note(
                        ui,
                        "The preview also closes with the gesture and with Escape.",
                    );
                }
                if h.section(ui, "Selection") {
                    h.check(
                        ui,
                        &mut s.normal_keeps_selection,
                        "Keep the trash / tag selection when switching to Normal mode",
                    );
                    h.note(
                    ui,
                    "When off, Normal mode clears the selection; Restore selection brings it back.",
                );
                    h.check(
                        ui,
                        &mut s.selection_flash,
                        "Flash the button on Select all / Clear / Restore selection",
                    );
                    h.check(
                        ui,
                        &mut s.selection_toast,
                        "Show a large message on Select all / Clear / Restore selection",
                    );
                    h.slider(
                        ui,
                        &mut s.selection_toast_size,
                        14.0..=48.0,
                        "Message text size",
                    );
                    h.slider(
                        ui,
                        &mut s.selection_toast_width,
                        200.0..=1600.0,
                        "Message box width (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.selection_toast_height,
                        60.0..=800.0,
                        "Message box height (px)",
                    );
                }
                if h.section(ui, "Big image from the grid") {
                    h.check(
                    ui,
                    &mut s.grid_viewer_browse,
                    "Browse images in the big image opened from the grid (the grid page follows)",
                );
                    if s.grid_viewer_browse {
                        h.check(
                            ui,
                            &mut s.grid_viewer_grid_order,
                            "…in the grid's page order (instead of the single image view's order)",
                        );
                    }
                    h.slider(
                        ui,
                        &mut s.grid_hold_ms,
                        100..=1500,
                        "Big image: hold longer than this for the magnifier (ms)",
                    );
                    h.note(
                    ui,
                    "In the big image opened from the grid, a shorter click returns to the grid.",
                );
                    h.check(
                        ui,
                        &mut s.magnify_on_move,
                        "Big image: moving while pressed starts the magnifier at once",
                    );
                    h.check(
                    ui,
                    &mut s.magnify_at_once,
                    "Big image: magnify at once on press (a quick click still returns to the grid)",
                );
                }
            }
            3 => {
                if h.section(ui, "Toolbar") {
                    h.slider(ui, &mut s.bar_width, 340.0..=1600.0, "Toolbar width (px)");
                    s.initialize_tag_width();
                    h.slider(
                        ui,
                        s.tags_max_width.as_mut().unwrap(),
                        340.0..=1600.0,
                        "Tags maximum width (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.bar_height,
                        40.0..=160.0,
                        "Toolbar minimum height (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.bar_bottom,
                        0.0..=1500.0,
                        "Distance from bottom, image view (px)",
                    );
                    let mut grid = s.bar_bottom_grid();
                    h.slider(
                        ui,
                        &mut grid,
                        0.0..=1500.0,
                        "Distance from bottom, grid (px)",
                    );
                    s.bar_bottom_grid = Some(grid);
                    h.check(
                        ui,
                        &mut s.bar_locked,
                        if s.bar_lock_universal {
                            "Lock the toolbar open (everywhere)"
                        } else {
                            "Lock the toolbar open in the image view"
                        },
                    );
                    ui.add_enabled_ui(!s.bar_lock_universal, |ui| {
                        h.check(
                            ui,
                            &mut s.bar_locked_grid,
                            "Lock the toolbar open in the grid",
                        );
                    });
                    h.check(
                        ui,
                        &mut s.bar_lock_universal,
                        "Universal lock: one lock for the image view and the grid",
                    );
                    h.note(ui, RichText::new("A locked toolbar stays open: the bottom edge and Escape do not close it. The lock icon at its right end switches the lock of the current view. The image view and the grid keep their own distance from the bottom; the toolbar always stays on screen.").color(MUTED));
                    h.slider(
                        ui,
                        &mut s.bar_offset,
                        -600.0..=600.0,
                        "Horizontal offset (px)",
                    );
                    color_controls(ui, h, &mut s.bar_color, "Toolbar color");
                    h.check(
                        ui,
                        &mut s.show_favorites_button,
                        "Show Favorites button in toolbar",
                    );
                    h.slider(
                        ui,
                        &mut s.bar_edge_px,
                        2.0..=100.0,
                        "Bottom activation strip (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.bar_delay_ms,
                        0..=3000,
                        "Toolbar activation delay (ms)",
                    );
                    bar_buttons_editor(ui, h, s, &mut self.bar_buttons_tab);
                }
                if h.section(ui, "Hover activation") {
                    h.check(
                        ui,
                        &mut s.hover,
                        "Activate controls by hovering (toolbar, grid, menus, dialogs)",
                    );
                    let mut trash = s.hover_trash();
                    h.check(
                        ui,
                        &mut trash,
                        "Activate the floating trash button by hovering",
                    );
                    s.hover_trash = Some(trash);
                    let mut moving = s.hover_move();
                    h.check(
                        ui,
                        &mut moving,
                        "Activate the floating Move button by hovering",
                    );
                    s.hover_move = Some(moving);
                    let mut settings = s.hover_settings();
                    h.check(
                        ui,
                        &mut settings,
                        "Activate Settings window controls by hovering",
                    );
                    s.hover_settings = Some(settings);
                    h.slider(ui, &mut s.hover_ms, 0..=4000, "Control dwell delay (ms)");
                    h.slider(
                        ui,
                        &mut s.destructive_ms,
                        0..=6000,
                        "Destructive action dwell delay (ms)",
                    );
                    h.check(
                        ui,
                        &mut s.hover_ring,
                        "Show the progress ring while hovering a control",
                    );
                    h.note(ui, RichText::new("The progress ring shows when a control will activate. Leave a control or edge to re-arm it.").color(MUTED));
                }
                if h.section(ui, "Floating trash button") {
                    h.slider(ui, &mut s.delete_size, 48.0..=260.0, "Diameter (px)");
                    color_controls(ui, h, &mut s.delete_color, "Button color");
                    h.check(
                        ui,
                        &mut s.delete_marked_recolor,
                        "While marking (single image view), another colour on a marked image",
                    );
                    if s.delete_marked_recolor {
                        color_controls(
                            ui,
                            h,
                            &mut s.delete_marked_color,
                            "Colour on a marked image",
                        );
                    }
                    h.check(
                    ui,
                    &mut s.delete_marked_grid,
                    "The bar's trash button shows the marked images in a grid first (Trash there deletes them)",
                );
                    h.check(
                    ui,
                    &mut s.exclusive_marks,
                    "Keep the marks apart: an image marked for the Recycle Bin cannot be marked to move, nor the other way round",
                );
                    h.slider(
                        ui,
                        &mut s.delete_opacity,
                        0.02..=1.0,
                        "Button opacity (with its border)",
                    );
                    h.check(ui, &mut s.delete_border, "Show border");
                    h.slider(
                        ui,
                        &mut s.delete_border_width,
                        0.5..=12.0,
                        "Border width (px)",
                    );
                    color_controls(ui, h, &mut s.delete_border_color, "Border color");
                    h.slider(
                        ui,
                        &mut s.close_angle,
                        0.0..=360.0,
                        "Close button angle (degrees)",
                    );
                    h.slider(ui, &mut s.close_size, 16.0..=64.0, "× (hide) diameter (px)");
                    h.slider(
                        ui,
                        &mut s.delete_close_opacity,
                        0.02..=1.0,
                        "× (hide) opacity",
                    );
                    h.slider(
                        ui,
                        &mut s.delete_undo_size,
                        12.0..=64.0,
                        "Restore deleted button diameter (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.delete_undo_opacity,
                        0.02..=1.0,
                        "Restore deleted button opacity",
                    );
                    h.slider(
                        ui,
                        &mut s.delete_lock_size,
                        12.0..=64.0,
                        "Lock button diameter (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.delete_lock_opacity,
                        0.02..=1.0,
                        "Lock button opacity",
                    );
                    h.slider(
                        ui,
                        &mut s.delete_lock_icon,
                        0.2..=1.0,
                        "Lock picture size (share of its button)",
                    );
                    h.check(
                    ui,
                    &mut s.delete_counter,
                    "Show the image's place (23 / 41) above the trash button (single image view)",
                );
                    if s.delete_counter {
                        h.slider(
                            ui,
                            &mut s.delete_counter_size,
                            9.0..=40.0,
                            "Trash button's place text size (px)",
                        );
                        h.slider(
                            ui,
                            &mut s.delete_counter_gap,
                            0.0..=60.0,
                            "Trash button's place gap (px)",
                        );
                        h.slider(
                            ui,
                            &mut s.delete_counter_opacity,
                            0.1..=1.0,
                            "Trash button's place opacity",
                        );
                    }
                    h.check(
                        ui,
                        &mut s.delete_pos_locked,
                        "Locked in place (the lock beside the button)",
                    );
                    if h.button(ui, "Reset trash button position", false, true, false) {
                        s.delete_pos = None;
                        self.delete_area_revision += 1;
                    }
                }
                if h.section(ui, "Back button") {
                    h.note(ui, "After the move history's Show or Open opens another folder, a floating Back button returns to the folder (or watched folders) you were in: the same image, view, grid page, filters and Shuffle round. Its ring counts down the seconds; when they run out the button goes. Right click pauses the countdown (and goes on with it).");
                    h.check(ui, &mut s.back_button, "Show the Back button");
                    h.slider(
                        ui,
                        &mut s.back_seconds,
                        2.0..=120.0,
                        "Back button countdown (seconds)",
                    );
                    h.slider(
                        ui,
                        &mut s.back_size,
                        40.0..=200.0,
                        "Back button diameter (px)",
                    );
                    color_controls(ui, h, &mut s.back_color, "Back button color");
                    color_controls(
                        ui,
                        h,
                        &mut s.back_ring_color,
                        "Back button countdown ring color",
                    );
                    h.slider(
                        ui,
                        &mut s.back_ring_width,
                        1.0..=16.0,
                        "Back button countdown ring width (px)",
                    );
                    h.slider(ui, &mut s.back_opacity, 0.05..=1.0, "Back button opacity");
                    h.slider(
                        ui,
                        &mut s.back_text_size,
                        8.0..=40.0,
                        "Back button text size (px)",
                    );
                    h.check(ui, &mut s.back_pos_locked, "Back button locked in place");
                    if h.button(ui, "Reset Back button position", false, true, false) {
                        s.back_pos = None;
                        self.back_area_revision += 1;
                    }
                }
                if h.section(ui, "Floating Move button") {
                    h.slider(
                        ui,
                        &mut s.move_size,
                        48.0..=260.0,
                        "Move button diameter (px)",
                    );
                    color_controls(ui, h, &mut s.move_color, "Move button color");
                    h.slider(
                        ui,
                        &mut s.move_opacity,
                        0.02..=1.0,
                        "Move button opacity (with its border)",
                    );
                    h.check(ui, &mut s.move_border, "Move button border");
                    h.slider(
                        ui,
                        &mut s.move_border_width,
                        0.5..=12.0,
                        "Move button border width (px)",
                    );
                    color_controls(ui, h, &mut s.move_border_color, "Move button border color");
                    h.slider(
                        ui,
                        &mut s.move_close_angle,
                        0.0..=360.0,
                        "Move button's × angle (degrees)",
                    );
                    h.slider(
                        ui,
                        &mut s.move_close_size,
                        16.0..=64.0,
                        "Move button's × diameter (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.move_close_opacity,
                        0.02..=1.0,
                        "Move button's × opacity",
                    );
                    h.slider(
                        ui,
                        &mut s.move_restore_size,
                        12.0..=64.0,
                        "Restore marks button diameter (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.move_restore_opacity,
                        0.02..=1.0,
                        "Restore marks button opacity",
                    );
                    h.slider(
                        ui,
                        &mut s.move_lock_size,
                        12.0..=64.0,
                        "Move button's lock diameter (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.move_lock_opacity,
                        0.02..=1.0,
                        "Move button's lock opacity",
                    );
                    h.slider(
                        ui,
                        &mut s.move_lock_icon,
                        0.2..=1.0,
                        "Move button's lock picture size (share of its button)",
                    );
                    h.check(ui, &mut s.move_pos_locked, "Move button locked in place");
                    if h.button(ui, "Reset Move button position", false, true, false) {
                        s.move_pos = None;
                        self.move_area_revision += 1;
                    }
                    h.check(
                        ui,
                        &mut s.move_marked_grey,
                        "While marking, another colour on a marked image",
                    );
                    if s.move_marked_grey {
                        color_controls(
                            ui,
                            h,
                            &mut s.move_marked_color,
                            "Move button colour on a marked image",
                        );
                    }
                    h.check(
                        ui,
                        &mut s.move_counter,
                        "Show the image's place (23 / 41) above the button",
                    );
                    if s.move_counter {
                        h.slider(
                            ui,
                            &mut s.move_counter_size,
                            9.0..=40.0,
                            "Place text size (px)",
                        );
                        h.slider(
                            ui,
                            &mut s.move_counter_gap,
                            0.0..=60.0,
                            "Place gap to the button (px)",
                        );
                        h.slider(ui, &mut s.move_counter_opacity, 0.1..=1.0, "Place opacity");
                    }
                }
                if h.section(ui, "Lock zone (floating buttons)") {
                    h.check(
                        ui,
                        &mut s.float_lock,
                        "Lock zone in the floating trash and Move buttons",
                    );
                    h.note(ui, RichText::new("The pointer that enters the zone stays there: a left click deletes, moves or marks the image shown (as the button), a right click lets the pointer go, and the wheel browses meanwhile. A window that opens (a confirmation, the Move dialog) or Esc lets it go too.").color(MUTED));
                    if s.float_lock {
                        h.slider(
                            ui,
                            &mut s.float_lock_size,
                            8.0..=160.0,
                            "Zone diameter (px)",
                        );
                        h.slider(
                            ui,
                            &mut s.float_lock_at[0],
                            -1.0..=1.0,
                            "Zone place across (button radii from its centre)",
                        );
                        h.slider(
                            ui,
                            &mut s.float_lock_at[1],
                            -1.0..=1.0,
                            "Zone place down (button radii from its centre)",
                        );
                        color_controls(ui, h, &mut s.float_lock_color, "Zone color");
                        h.slider(ui, &mut s.float_lock_opacity, 0.02..=1.0, "Zone opacity");
                    }
                }
            }
            4 => {
                if h.section(ui, "Recycle Bin") {
                    h.check(
                        ui,
                        &mut s.confirm_delete,
                        "Confirm before moving images to Recycle Bin",
                    );
                    h.check(
                        ui,
                        &mut s.confirm_restore,
                        "Confirm before restoring deleted images",
                    );
                    h.check(
                        ui,
                        &mut s.forget_deletion_on_close,
                        "Forget the last deletion when NoirView closes",
                    );
                    h.note(ui, RichText::new("Restore deleted (toolbar, grid bar, right-click menu, Ctrl+Z) moves the last deleted images back from the Recycle Bin and shows the first one. Off: it also works after a restart.").color(MUTED));
                }
                if h.section(ui, "Moving") {
                    h.note(ui, "Move destination");
                    h.path_note(
                        ui,
                        "",
                        &s.destination,
                        false,
                        &s.path_tail_settings,
                        None,
                        false,
                    );
                    if h.button(
                        ui,
                        "Choose destination",
                        false,
                        !self.busy && !self.view_pending,
                        false,
                    ) {
                        actions.push("destination");
                    }
                    h.check(
                        ui,
                        &mut s.verified_move,
                        "Verify moved files with SHA-256 and keep a recovery journal",
                    );
                    h.number(
                        ui,
                        &mut s.move_history_keep,
                        " images",
                        "Move history: keep the newest moves of this many images (0: none)",
                    );
                    if h.button(ui, "Move history…", false, true, false) {
                        actions.push("move_history");
                    }
                    h.check(
                        ui,
                        &mut s.move_keep_names,
                        "Keep the original file names when moving (default in the Move dialog)",
                    );
                    h.slider(ui, &mut s.move_digits, 1..=8, "Digits in sequence names");
                    h.check(
                        ui,
                        &mut s.move_fill_gaps,
                        "Sequence names fill free numbers in the destination first",
                    );
                    let example = format!("{:0w$}", 1, w = s.move_digits.clamp(1, 8));
                    h.note(ui, RichText::new(format!("Without keeping the names they become {example}.ext and on (the format and extension stay intact), after the highest such number already in the destination; past the last number of that width it goes on with one digit more. Clashing original names get \" (2)\" and so on.")).color(MUTED));
                    h.note(ui, "The move includes all images in the opened folder scope, even with an active filter.");
                    if h.button(
                        ui,
                        "Recover interrupted moves…",
                        false,
                        !self.busy && !self.view_pending && !s.destination.as_os_str().is_empty(),
                        false,
                    ) {
                        actions.push("recover");
                    }
                }
                if h.section(ui, "Marking and the Move grid") {
                    h.note(ui, RichText::new("Single image view. Its toolbar button: a click shows the floating Move button (moves the image shown); holding starts marking images to move, and while marking a click opens the Move grid of the marked images (holding stops marking). The Move grid works like the grid (hover preview, tags, selections, Trash, page size) with Move, Destination (hold: favorites), Keep names and Cancel on its icon bar; a click on a thumbnail shows it big.").color(MUTED));
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "Move grid pages");
                        if h.button(ui, "Pages", !s.move_grid_all, true, false) {
                            s.move_grid_all = false;
                        }
                        if h.button(
                            ui,
                            "All on one page (scrolls on)",
                            s.move_grid_all,
                            true,
                            false,
                        ) {
                            s.move_grid_all = true;
                        }
                    });
                    h.slider(
                        ui,
                        &mut s.move_grid_count,
                        1..=crate::grid_layout::MAX_COUNT,
                        "Images per page",
                    );
                    h.check(
                        ui,
                        &mut s.move_grid_round_full,
                        "Round page size up to fill the grid",
                    );
                    ui.add_enabled_ui(s.move_grid_all, |ui| {
                        h.check(
                            ui,
                            &mut s.move_grid_row,
                            "One row at a time (instead of a page)",
                        );
                    });
                    h.note(ui, RichText::new("All on one page: the page goes on downwards; the wheel and the page arrows bring the next page (or row) up instead of turning the page.").color(MUTED));
                    h.check(
                        ui,
                        &mut s.move_grid_browse,
                        "The big image from the Move grid browses the marked images",
                    );
                    h.check(
                        ui,
                        &mut s.move_grid_marks,
                        "Show the \"✔ MOVE\" mark on the Move grid's thumbnails",
                    );
                    h.check(
                    ui,
                    &mut s.trash_grid_marks,
                    "Show the \"✖ TRASH\" mark on the trash grid's thumbnails (the images marked for the Recycle Bin)",
                );
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "× on the thumbnails: colour");
                        let c = s.move_x_color;
                        let mut color = Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
                        if ui.color_edit_button_srgba(&mut color).changed() {
                            s.move_x_color = color.to_srgba_unmultiplied();
                        }
                    });
                    corner_controls(ui, h, "× place", &mut s.move_x_corner, &mut s.move_x_offset);
                    corner_controls(
                        ui,
                        h,
                        "\"✔ MOVE\" mark place",
                        &mut s.move_mark_corner,
                        &mut s.move_mark_offset,
                    );
                    h.check(
                        ui,
                        &mut s.move_grid_frame,
                        "A frame round the window while the Move grid is open",
                    );
                    ui.add_enabled_ui(s.move_grid_frame, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            h.note(ui, "Frame colour");
                            let c = s.move_grid_frame_color;
                            let mut color = Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
                            if ui.color_edit_button_srgba(&mut color).changed() {
                                s.move_grid_frame_color = color.to_srgba_unmultiplied();
                            }
                        });
                        h.slider(
                            ui,
                            &mut s.move_grid_frame_width,
                            1.0..=24.0,
                            "Frame width (px)",
                        );
                        h.slider(
                            ui,
                            &mut s.move_grid_frame_opacity,
                            0.05..=1.0,
                            "Frame opacity",
                        );
                    });
                    h.slider(ui, &mut s.move_x_size, 12.0..=48.0, "× size (px)");
                    h.slider(ui, &mut s.move_x_opacity, 0.1..=1.0, "× opacity");
                    h.check(
                        ui,
                        &mut s.grid_move_marks,
                        "Show the marks on the grid's thumbnails too",
                    );
                }
            }
            5 => {
                if h.section(ui, "Folders") {
                    h.check(
                        ui,
                        &mut s.recursive,
                        "Include subfolders when opening a folder",
                    );
                    h.check(
                    ui,
                    &mut s.folder_gone_window,
                    "Say in a window when the open folder is removed or renamed (off: a short notice)",
                );
                    if self.settings_scroll.take() == Some("favorites") {
                        ui.scroll_to_cursor(Some(egui::Align::TOP));
                    }
                }
                if h.section(ui, "Favorite folders") {
                    h.note(ui, RichText::new("Hold Open folder (toolbar or grid) to open one of these; the list can also add or remove the open folder.").color(MUTED));
                    h.check(
                        ui,
                        &mut s.remember_favorite_places,
                        "Favorite folders open where browsing left them",
                    );
                    h.note(ui, RichText::new("Kept for each profile (and for no profile) and across restarts, with the browsing order: Shuffle goes on with the images not yet shown, new ones included. Go to image 1 starts over; deleted images are skipped.").color(MUTED));
                    let mut remove = None;
                    let mut swap = None;
                    let count = s.favorite_folders.len();
                    egui::Grid::new("favorite_folders")
                        .num_columns(4)
                        .spacing(Vec2::new(8., 4.))
                        .show(ui, |ui| {
                            for (i, f) in s.favorite_folders.iter_mut().enumerate() {
                                ui.horizontal(|ui| {
                                    if h.button(ui, "⏶", false, i > 0, false) {
                                        swap = Some((i, i - 1));
                                    }
                                    if h.button(ui, "⏷", false, i + 1 < count, false) {
                                        swap = Some((i, i + 1));
                                    }
                                });
                                let own = f
                                    .path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                ui.add(
                                    egui::TextEdit::singleline(&mut f.name)
                                        .desired_width(160.)
                                        .hint_text(own),
                                );
                                h.path_note(ui, "", &f.path, false, &tail, Some(MUTED), true);
                                ui.horizontal(|ui| {
                                    if h.button(ui, "Change…", false, true, false) {
                                        self.favorite_pick = Some(i);
                                        actions.push("favorite");
                                    }
                                    if h.button(ui, "Remove", false, true, true) {
                                        remove = Some(i);
                                    }
                                });
                                ui.end_row();
                            }
                        });
                    if let Some((a, b)) = swap {
                        s.favorite_folders.swap(a, b);
                    }
                    if let Some(i) = remove {
                        s.favorite_folders.remove(i);
                    }
                    ui.horizontal(|ui| {
                        if h.button(ui, "Add a folder…", false, true, false) {
                            self.favorite_pick = None;
                            actions.push("favorite");
                        }
                        let open = self
                            .folder
                            .clone()
                            .filter(|f| !s.favorite_folders.iter().any(|x| x.path == *f));
                        if h.button(ui, "Add the open folder", false, open.is_some(), false) {
                            if let Some(path) = open {
                                s.favorite_folders.push(crate::model::FavoriteFolder {
                                    name: String::new(),
                                    path,
                                });
                            }
                        }
                    });
                    h.note(
                        ui,
                        RichText::new("An empty name shows the folder's own name.").color(MUTED),
                    );
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "In the list as");
                        for (value, label) in [
                            ("buttons", "buttons"),
                            ("text", "/name"),
                            ("icon", "🗀 name"),
                        ] {
                            if h.button(ui, label, s.favorite_style == value, true, false) {
                                s.favorite_style = value.to_owned();
                            }
                        }
                    });
                }
                if h.section(ui, "Keywords and tags") {
                    h.note(ui, "Keywords are cached in a local SQLite index. Only new or changed images are read again; the open folder is watched for changes.");
                    if let Some(store) = &self.store {
                        if let Some(parent) = store.path.parent() {
                            h.path_note(
                                ui,
                                "Keyword index: ",
                                &parent.join("catalog.sqlite3"),
                                true,
                                &tail,
                                None,
                                false,
                            );
                        }
                    }
                    if let Some(progress) = self.last_index {
                        h.note(
                            ui,
                            format!(
                                "Last index: {} checked · {} cached · {} read · {:.2}s",
                                progress.total,
                                progress.cached,
                                progress.read,
                                progress.elapsed.as_secs_f32()
                            ),
                        );
                    }
                    if h.button(ui, "Rebuild keyword index…", false, !self.busy, false) {
                        actions.push("reindex");
                    }
                    if h.button(
                        ui,
                        "Check keyword index",
                        false,
                        self.folder.is_some() || self.library.is_some(),
                        false,
                    ) {
                        actions.push("check_index");
                    }
                    h.note(ui, "Compares the open folder's images and the keywords NoirView shows with the keyword index, and changes nothing.");

                    h.note(ui, "Tags shows My tags by default. Additional includes image keywords with yellow borders. Use + to create your own tags.");
                    h.note(ui, "Remove tags hides words from the palette; existing image keywords remain unchanged.");
                    h.note(
                    ui,
                    "JPEG: XMP + Windows Tags. PNG/WebP: embedded XMP. Other formats: image.ext.xmp sidecars.",
                );
                }
                if h.section(ui, "Keyword saving note") {
                    h.note(ui, "While keywords are saved, a note shows how far it is, with pause and cancel buttons. Closing NoirView meanwhile shows a notice and waits for the saves (or Close now pauses them). Saves left unwritten go on when NoirView next starts. Drag either note to move it; NoirView remembers where.");
                    h.slider(
                        ui,
                        &mut s.save_note_size,
                        8.0..=48.0,
                        "Keyword saving note: text size",
                    );
                    h.slider(
                        ui,
                        &mut s.save_note_opacity,
                        0.1..=1.0,
                        "Keyword saving note: opacity",
                    );
                    h.check(
                        ui,
                        &mut self.save_note_preview,
                        "Show the keyword saving note now (to place it)",
                    );
                    if h.button(
                        ui,
                        "Put the notes back in their places",
                        false,
                        s.save_note_pos.is_some() || s.close_note_pos.is_some(),
                        false,
                    ) {
                        actions.push("note_places");
                    }
                    if h.button(ui, "Rescan current folder…", false, !self.busy, false) {
                        actions.push("rescan");
                    }
                }
                if h.section(ui, "Watched folders") {
                    h.check(
                        ui,
                        &mut s.watch_folders,
                        "Keep thumbnails and keywords of these folders up to date",
                    );
                    h.note(ui, "With Settings > Performance > \"Prepare first views for all images in the background\" (Aggressive loading, in every folder or in watched folders) the watcher also prepares first views of the images in these folders, new images included.");
                    let mut remove = None;
                    let (thumbs, proxies) = (
                        self.images.disk_cache.clone(),
                        self.images.proxy_cache.clone(),
                    );
                    let typical = typical_thumbnail(s.thumbnail_side());
                    for (i, folder) in s.watched_folders.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            h.path_note(ui, "", &folder.path, false, &tail, None, true);
                            let subfolders = folder.subfolders;
                            h.check(ui, &mut folder.subfolders, "Subfolders");
                            if subfolders != folder.subfolders {
                                actions.push("library_refresh");
                            }
                            if h.button(ui, "Remove", false, true, false) {
                                remove = Some(i);
                            }
                        });
                        // Its own cache shares: browsing elsewhere never empties them.
                        ui.indent(("watched_share", i), |ui| {
                            let used = thumbs.pool_usage(&folder.path);
                            let all = thumbs.stats();
                            let room = room_for(
                                folder.thumbnail_mb,
                                used,
                                (all.bytes, all.entries),
                                typical,
                            );
                            h.number(
                                ui,
                                &mut folder.thumbnail_mb,
                                " MiB",
                                &format!(
                                    "Thumbnails of this folder (uses {}, {} images{})",
                                    byte_size(used.0),
                                    used.1,
                                    room
                                ),
                            );
                            let used = proxies.pool_usage(&folder.path);
                            let all = proxies.stats();
                            let room = room_for(
                                folder.first_view_mb,
                                used,
                                (all.bytes, all.entries),
                                TYPICAL_FIRST_VIEW,
                            );
                            h.number(
                                ui,
                                &mut folder.first_view_mb,
                                " MiB",
                                &format!(
                                    "First views of this folder (uses {}, {} images{})",
                                    byte_size(used.0),
                                    used.1,
                                    room
                                ),
                            );
                            h.check(
                            ui,
                            &mut folder.remove_oldest,
                            "Remove oldest when full (otherwise new ones wait and NoirView asks)",
                        );
                        });
                    }
                    if let Some(i) = remove {
                        s.watched_folders.remove(i);
                        actions.push("library_refresh");
                    }
                    let refused = thumbs.refused() + proxies.refused();
                    if refused > 0 {
                        h.note(
                        ui,
                        RichText::new(format!(
                            "{refused} thumbnails or first views were not saved since NoirView started: a watched folder's share was full."
                        ))
                        .color(RED),
                    );
                    }
                    ui.horizontal(|ui| {
                        if h.button(ui, "Add folder…", false, true, false) {
                            actions.push("watch");
                        }
                        if h.button(
                            ui,
                            "Check all now",
                            false,
                            self.watch.handle.is_some(),
                            false,
                        ) {
                            actions.push("watch_check");
                        }
                    });
                    let on = s.watch_folders;
                    ui.add_enabled_ui(on, |ui| {
                h.check(
                    ui,
                    &mut s.watch_while_active,
                    "Keep working while I use NoirView",
                );
                h.check(
                    ui,
                    &mut s.watch_when_unfocused,
                    "Keep working when NoirView is not the active window",
                );
                h.note(ui, "While NoirView is open, it watches the folders itself; otherwise it pauses while you use it.");
                h.check(
                    ui,
                    &mut s.watch_background,
                    if cfg!(windows) {
                        "Also while NoirView is closed (starts at Windows sign-in)"
                    } else {
                        "Also while NoirView is closed"
                    },
                );
                ui.horizontal_wrapped(|ui| {
                    h.note(ui, "Pace");
                    for pace in crate::model::WatchPace::ALL {
                        if h.button(ui, pace.label(), s.watch_pace == pace, true, false) {
                            s.watch_pace = pace;
                        }
                    }
                });
                h.note(ui, "Gentle rests between images (easiest on a hard disk), Balanced rests less, Fast does not rest.");
                });
                    if let Some(handle) = &self.watch.handle {
                        let status = handle.status();
                        h.note(ui, format!("Watcher (in NoirView): {}", status.summary()));
                        if status.cache_full {
                            ui.colored_label(
                            RED,
                            "The thumbnail cache is full: new thumbnails are not made. Raise the thumbnail cache size.",
                        );
                        }
                        for warning in &status.warnings {
                            ui.colored_label(RED, warning);
                        }
                    } else if self.watch.refused {
                        // The background process writes its status while it runs.
                        let background = crate::watch::control::dir()
                            .and_then(|d| crate::watch::control::read_status(&d))
                            .is_some_and(|st| {
                                st.owner == "background"
                                    && st.state != "stopped"
                                    && crate::watch::source::now_secs().saturating_sub(st.updated)
                                        < 60
                            });
                        ui.colored_label(
                        RED,
                        if background {
                            "The background watcher is still finishing its work; watching moves here as soon as it stops."
                        } else {
                            "Another open NoirView window is watching folders; watching moves here when it closes."
                        },
                    );
                    } else if s.watch_folders && !s.watched_folders.is_empty() {
                        h.note(
                            ui,
                            if self.watch.lock.is_none() {
                                "Watcher: waiting for the background watcher to hand over…"
                            } else {
                                "Watcher: starting…"
                            },
                        );
                    }
                    if let Some(last) = &self.watch.background {
                        h.note(
                            ui,
                            format!(
                                "Last background run (version {}): {}",
                                last.version,
                                last.summary()
                            ),
                        );
                    }
                    if let Some(error) = &self.watch.error {
                        ui.colored_label(RED, error);
                    }
                    h.note(
                    ui,
                    "Keywords are shared with the viewer when you open the same folder with the same subfolder setting; thumbnails are shared always.",
                );
                    ui.separator();
                    h.note(
                        ui,
                        RichText::new("Fast change detection (NTFS change journal)").strong(),
                    );
                    h.note(ui, "An optional Windows service that reads the NTFS change journal for the watcher. It runs as the system account because only administrators may read the journal, opens no images, and answers only you. Installing and removing it each ask for administrator rights once.");
                    h.check(
                    ui,
                    &mut s.usn_autostart,
                    "At start: install and start the service if it is not running, and update it if it is of another NoirView version (asks for administrator rights then)",
                );
                    if self
                        .usn
                        .checked
                        .is_none_or(|t| t.elapsed() > Duration::from_secs(10))
                    {
                        actions.push("usn_refresh");
                    }
                    let installed = matches!(
                        self.usn.state,
                        Some(crate::usn::State::Running) | Some(crate::usn::State::Stopped)
                    );
                    let outdated = self
                        .usn
                        .version
                        .as_deref()
                        .is_some_and(|v| v != env!("CARGO_PKG_VERSION"));
                    h.note(
                        ui,
                        match (&self.usn.state, &self.usn.version) {
                            (None, _) => "Service: checking…".to_string(),
                            (Some(crate::usn::State::Unsupported), _) => {
                                "Service: available on Windows only".to_string()
                            }
                            (Some(crate::usn::State::NotInstalled), _) => {
                                "Service: not installed (the watcher lists folders instead)"
                                    .to_string()
                            }
                            (Some(crate::usn::State::Running), Some(v)) => {
                                format!("Service: running (version {v})")
                            }
                            (Some(crate::usn::State::Running), None) => {
                                "Service: running but not answering".to_string()
                            }
                            (Some(crate::usn::State::Stopped), _) => {
                                "Service: installed but not running".to_string()
                            }
                        },
                    );
                    let idle =
                        !self.usn.busy && self.usn.state != Some(crate::usn::State::Unsupported);
                    ui.horizontal(|ui| {
                        let label = if outdated {
                            "Update service…"
                        } else if installed {
                            "Reinstall service…"
                        } else {
                            "Install service…"
                        };
                        if h.button(ui, label, false, idle, false) {
                            actions.push("usn_install");
                        }
                        if h.button(ui, "Remove service…", false, idle && installed, true) {
                            actions.push("usn_remove");
                        }
                        if h.button(ui, "Test", false, idle && self.usn.version.is_some(), false) {
                            actions.push("usn_test");
                        }
                        if self.usn.busy {
                            ui.spinner();
                        }
                    });
                    if outdated {
                        ui.colored_label(
                            RED,
                            "The service is from another NoirView version: update it.",
                        );
                    }
                    if let Some(message) = &self.usn.message {
                        h.note(ui, message);
                    }
                    h.check(
                        ui,
                        &mut s.watch_use_journal,
                        "Use the change journal when the service is installed",
                    );
                    h.note(ui, "With the service, the watcher reads what changed since the last check (at start and after large copies) instead of listing folders. Live watching is the same either way.");
                }
            }
            6 => {
                if h.section(ui, "Image loading") {
                    h.note(ui, "Image loading");
                    ui.horizontal_wrapped(|ui| {
                        for mode in [
                            crate::model::LoadingMode::Standard,
                            crate::model::LoadingMode::Aggressive,
                        ] {
                            if h.button(ui, mode.label(), s.loading_mode == mode, true, false) {
                                s.loading_mode = mode;
                            }
                        }
                    });
                    h.note(ui, "Standard loads what is on screen and the neighbouring pages. Aggressive also caches thumbnails for the whole open folder in the background (one low-priority worker) and keeps a screen-sized first view of large images you have opened.");
                    let aggressive = s.loading_mode == crate::model::LoadingMode::Aggressive;
                    ui.add_enabled_ui(aggressive, |ui| {
                    h.check(
                        ui,
                        &mut s.cache_while_active,
                        "Keep caching thumbnails and first views while I use NoirView",
                    );
                    h.check(
                        ui,
                        &mut s.cache_when_unfocused,
                        "Keep caching thumbnails and first views when the window is not active",
                    );
                    ui.add_enabled_ui(!s.proxy_cache_unlimited, |ui| {
                        h.number(
                            ui,
                            &mut s.proxy_cache_mb,
                            " MiB",
                            "First-view disk cache (type any size; 0 turns it off)",
                        );
                    });
                    h.check(
                        ui,
                        &mut s.proxy_cache_unlimited,
                        "No size limit for the first-view cache (only free disk space limits it)",
                    );
                    if s.proxy_cache_unlimited {
                        h.slider(
                            ui,
                            &mut s.proxy_keep_free_gb,
                            1..=500,
                            "Keep at least this much free space on the cache's disk (GiB)",
                        );
                    }
                    h.slider(
                        ui,
                        &mut s.proxy_min_side,
                        crate::thumbnail_cache::PROXY_SIDE..=8192,
                        "Keep a first view for images at least this long (px, longer side)",
                    );
                    let before = s.first_views_for_all;
                    h.check(
                        ui,
                        &mut s.first_views_for_all,
                        "Prepare first views for all images in the background (also smaller ones, and new images in watched folders)",
                    );
                    // Room for them: about 0.5–1 MiB an image.
                    if s.first_views_for_all && !before {
                        s.proxy_cache_unlimited = true;
                    }
                    if s.first_views_for_all {
                        ui.indent("first_view_places", |ui| {
                            h.check(ui, &mut s.first_views_everywhere, "In every folder");
                            ui.add_enabled_ui(!s.first_views_everywhere, |ui| {
                                h.check(ui, &mut s.first_views_watched, "In watched folders");
                                h.check(ui, &mut s.first_views_favorites, "In favorite folders");
                                h.check(ui, &mut s.first_views_selected, "In these folders:");
                                let mut remove = None;
                                for (i, folder) in s.first_view_folders.iter().enumerate() {
                                    // Watched: new images are prepared in the
                                    // background too; otherwise while it is open.
                                    let watched = s.watch_folders
                                        && s.watched_folders.iter().any(|w| {
                                            crate::model::path_under(folder, &w.path)
                                                && (w.subfolders
                                                    || crate::model::path_under(&w.path, folder))
                                        });
                                    let when = if watched {
                                        "watched: also in the background"
                                    } else {
                                        "while it is open (not watched)"
                                    };
                                    ui.horizontal(|ui| {
                                        let mut job =
                                            path_label(ui, "", folder, false, &tail, None);
                                        job.append(
                                            &format!(" · {when}"),
                                            0.,
                                            egui::text::TextFormat::simple(
                                                egui::TextStyle::Body.resolve(ui.style()),
                                                ui.visuals().text_color(),
                                            ),
                                        );
                                        ui.add(egui::Label::new(job).truncate());
                                        if h.button(ui, "Remove", false, true, false) {
                                            remove = Some(i);
                                        }
                                    });
                                }
                                if let Some(i) = remove {
                                    s.first_view_folders.remove(i);
                                }
                                if h.button(ui, "Add folder…", false, true, false) {
                                    actions.push("first_view_folder");
                                }
                            });
                        });
                    }
                });
                    h.note(ui, "Prepared first views make fast browsing sharp at once. Each image is read once in the background while the computer is idle; a first view takes about 0.5–1 MiB of the first-view cache (no size limit is set when this is turned on; put the cache on an SSD if you can). Outside the chosen folders, images opened in full still get a first view when they are at least as long as set above. Folders are prepared while they are open; watched folders also while NoirView is closed, when the watcher runs in the background.");
                    h.note(ui, "Without these options the background pass pauses 2 s after any input and while another program is in front. It always pauses during keyword indexing. The first view is a slightly compressed 2560 px copy shown until the exact image is ready; zero disables it. When one was shown, a note at the bottom left of the image reports its timing for a few seconds.");
                    let proxies = self.images.proxy_cache.stats();
                    if aggressive {
                        let cache = &self.images.proxy_cache;
                        let limit = if s.proxy_cache_unlimited {
                            "no limit".to_string()
                        } else {
                            format!("limit {} MiB", s.proxy_cache_mb)
                        };
                        let free = cache
                            .free_space()
                            .map(|b| {
                                format!(
                                    " · {:.1} GiB free on its disk",
                                    b as f64 / (1u64 << 30) as f64
                                )
                            })
                            .unwrap_or_default();
                        let general = cache.general_usage();
                        let room = if s.proxy_cache_unlimited {
                            String::new()
                        } else {
                            room_for(
                                s.proxy_cache_mb,
                                general,
                                (proxies.bytes, proxies.entries),
                                TYPICAL_FIRST_VIEW,
                            )
                        };
                        h.note(
                        ui,
                        format!(
                            "First-view cache: {} MiB in {} first views · other than watched folders {} MiB ({limit}{room}) · watched folders {} MiB (their own shares){free}",
                            proxies.bytes / (1024 * 1024),
                            proxies.entries,
                            general.0 >> 20,
                            proxies.bytes.saturating_sub(general.0) >> 20,
                        ),
                    );
                        if let Some(root) = cache.root() {
                            h.path_note(ui, "Location: ", root, false, &tail, None, false);
                        }
                        h.note(
                            ui,
                            format!(
                            "First views since NoirView started: {} shown, {} saved, {} not saved",
                            proxies.hits,
                            proxies.writes,
                            proxies.skipped + proxies.errors,
                        ),
                        );
                        if s.proxy_budget_mb() > 0 && !cache.space_ok() {
                            h.note(ui, RichText::new(format!(
                            "Less than {} GiB is free on the cache's disk: no more first views are saved.",
                            s.proxy_keep_free_gb
                        )).color(RED));
                        } else if s.first_views_for_all
                            && s.proxy_budget_mb() > 0
                            && !cache.has_room()
                        {
                            h.note(ui, RichText::new("The first-view cache is full (90 % of its limit): the background pass makes no more first views. Raise the limit or choose no size limit.").color(RED));
                        }
                        if let Some(summary) = self.view_timer.as_ref().and_then(|t| t.summary()) {
                            h.note(ui, format!("Last opened image: {summary}"));
                        }
                        if !s.jpeg_preview {
                            h.note(ui, RichText::new("First views are not shown: Settings > Display > \"Show a quick preview while the image loads\" is off.").color(RED));
                        }
                    }
                    h.slider(ui, &mut s.prefetch_ahead, 0..=32, "Prefetch ahead");
                    h.slider(ui, &mut s.prefetch_behind, 0..=32, "Prefetch behind");
                    h.note(ui, "Maximum images in and against the browsing direction. Memory limits may reduce these counts. Zero disables that side.");
                    h.slider(
                        ui,
                        &mut s.cache_alert_percent,
                        0..=100,
                        "Ask when a watched folder's cache share is this full (%; 0: never)",
                    );
                }
                if h.section(ui, "Unreadable images") {
                    h.check(
                        ui,
                        &mut s.notify_read_failures,
                        "Tell me when thumbnails, first views, keywords or images cannot be read",
                    );
                    let (counts, recent) = crate::failures::snapshot();
                    if counts.iter().sum::<u64>() == 0 {
                        h.note(ui, "Nothing unreadable since NoirView started.");
                    } else {
                        let files = crate::failures::by_file(&recent);
                        h.note(
                            ui,
                            RichText::new(format!(
                                "{} image(s) could not be read since NoirView started ({})",
                                files.len(),
                                crate::failures::describe(counts)
                            ))
                            .color(RED),
                        );
                        // The newest few here; all of them in their own window.
                        for file in files.iter().take(3) {
                            let job = small_path_label(
                                ui,
                                &file.path,
                                true,
                                &tail,
                                &format!(" · {}: {}", file.kinds(), file.reason),
                            );
                            h.job_note(ui, job, false);
                        }
                        ui.horizontal(|ui| {
                            if h.button(
                                ui,
                                format!("Show all ({} images)…", files.len()),
                                false,
                                true,
                                false,
                            ) {
                                actions.push("show_failures");
                            }
                            if h.button(ui, "Clear the list", false, true, false) {
                                actions.push("clear_failures");
                            }
                        });
                    }
                }
                if h.section(ui, "Thumbnail cache") {
                    h.number(
                        ui,
                        &mut s.thumbnail_cache_mb,
                        " MiB",
                        "Thumbnail disk cache (type any size; 0 turns it off)",
                    );
                    {
                        let all = self.images.disk_cache.stats();
                        let general = self.images.disk_cache.general_usage();
                        let room = room_for(
                            s.thumbnail_cache_mb,
                            general,
                            (all.bytes, all.entries),
                            typical_thumbnail(s.thumbnail_side()),
                        );
                        if !room.is_empty() {
                            h.note(
                                ui,
                                format!(
                                "Outside watched folders (their own shares are set there){room}",
                            ),
                            );
                        }
                    }
                    h.note(ui, "Speeds up reopening thumbnails. Zero disables disk caching; full image detail is preserved.");
                    ui.add_space(6.);
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "Thumbnail size (longer side)");
                        for side in crate::model::THUMBNAIL_SIDES {
                            if h.button(
                                ui,
                                format!("{side} px"),
                                s.thumbnail_side() == side,
                                true,
                                false,
                            ) {
                                s.thumbnail_side = side;
                            }
                        }
                    });
                    h.note(ui, RichText::new("Grid thumbnails are drawn from these, and so is the quick preview shown while an image loads. Smaller ones take less disk space and come from the disk a little faster, but look softer in large grid tiles. Images opened in full are not affected.").color(MUTED));
                    let side = s.thumbnail_side();
                    match &sample_image {
                        None => {
                            h.note(ui, RichText::new("Open a folder to see here how its thumbnails look at each size.").color(MUTED));
                        }
                        Some((path, which)) => {
                            let preview = &mut self.thumb_preview;
                            preview.want(ui.ctx(), path, s);
                            if let Some(error) = preview.error() {
                                h.note(
                                    ui,
                                    RichText::new(format!("No preview of this image: {error}"))
                                        .color(MUTED),
                                );
                            } else if preview.busy() {
                                h.note(ui, RichText::new("Making the preview…").color(MUTED));
                            } else if let Some(chosen) = preview.sample(side) {
                                let largest = *crate::model::THUMBNAIL_SIDES.last().unwrap();
                                let ppp = ui.ctx().pixels_per_point();
                                let mut shown = vec![chosen];
                                if side != largest {
                                    shown.extend(preview.sample(largest));
                                }
                                let cut = crate::thumb_sizes::row(ui, &shown, tile, |sample| {
                                    let what = if sample.side == side {
                                        "chosen"
                                    } else {
                                        "the largest"
                                    };
                                    RichText::new(format!(
                                        "{} px ({what}) · this image {}",
                                        sample.side,
                                        byte_size(sample.bytes as u64)
                                    ))
                                    .color(MUTED)
                                });
                                h.note(
                                    ui,
                                    RichText::new(format!(
                                        "As a grid tile is drawn now: {:.0} × {:.0} points, {:.0} × {:.0} screen pixels{}.",
                                        tile.x,
                                        tile.y,
                                        tile.x * ppp,
                                        tile.y * ppp,
                                        if cut { "; the middle of the tile is shown" } else { "" }
                                    ))
                                    .color(MUTED),
                                );
                                let sizes: Vec<String> = preview
                                    .samples()
                                    .iter()
                                    .map(|sample| {
                                        format!(
                                            "{} px {}",
                                            sample.side,
                                            byte_size(sample.bytes as u64)
                                        )
                                    })
                                    .collect();
                                h.note(
                                    ui,
                                    RichText::new(format!(
                                        "{} ({which}) stored: {}",
                                        path.file_name()
                                            .map(|n| n.to_string_lossy())
                                            .unwrap_or_default(),
                                        sizes.join(" · ")
                                    ))
                                    .color(MUTED),
                                );
                            }
                        }
                    }
                    // Thumbnails made before at other sizes.
                    let remake = self.images.disk_cache.remake_progress();
                    let running = remake.as_ref().is_some_and(|r| !r.finished);
                    if let Some(r) = &remake {
                        let changed = if r.shrunk > 0 {
                            format!(
                                " · {} made smaller (from {} to {})",
                                r.shrunk,
                                byte_size(r.bytes_before),
                                byte_size(r.bytes_after)
                            )
                        } else {
                            String::new()
                        };
                        let removed = if r.removed + r.failed > 0 {
                            format!(
                                " · {} to be made again from their images",
                                r.removed + r.failed
                            )
                        } else {
                            String::new()
                        };
                        let (place, looked) = match &r.only {
                            Some(name) => (format!(" in {name}"), " images"),
                            None => (String::new(), ""),
                        };
                        ui.horizontal_wrapped(|ui| {
                            if running {
                                h.note(
                                    ui,
                                    format!(
                                        "Making thumbnails {} px{place}: {} / {}{looked} looked at{changed}{removed}",
                                        r.side, r.examined, r.total
                                    ),
                                );
                                if h.button(ui, "Stop", false, true, false) {
                                    actions.push("remake_stop");
                                }
                            } else {
                                let how = if let Some(error) = &r.error {
                                    format!("stopped by an error: {error}")
                                } else if r.stopped {
                                    "stopped".to_owned()
                                } else {
                                    "done".to_owned()
                                };
                                h.note(
                                    ui,
                                    format!(
                                        "Thumbnails {} px{place}: {how} · {}{looked} looked at{changed}{removed}",
                                        r.side, r.examined
                                    ),
                                );
                                if h.button(ui, "OK", false, true, false) {
                                    actions.push("remake_forget");
                                }
                            }
                        });
                    }
                    let others: Vec<u32> = s
                        .thumbnail_sizes_made
                        .iter()
                        .copied()
                        .filter(|&made| made != side)
                        .collect();
                    if !running
                        && !others.is_empty()
                        && s.thumbnails_kept_at != side
                        && self.images.disk_cache.stats().entries > 0
                    {
                        let list: Vec<String> = others.iter().map(|o| format!("{o} px")).collect();
                        h.note(
                            ui,
                            format!(
                                "Thumbnails made before at {} ({} stored, from every folder) keep their size unless you choose:",
                                list.join(" and "),
                                self.images.disk_cache.stats().entries
                            ),
                        );
                        let open = self.files.len();
                        let open_name = open_name(self.folder.as_deref(), self.library.is_some());
                        ui.horizontal_wrapped(|ui| {
                            if h.button(
                                ui,
                                format!("Make them {side} px in every folder"),
                                false,
                                true,
                                false,
                            ) {
                                actions.push("remake_thumbnails");
                            }
                            if open > 0
                                && h.button(
                                    ui,
                                    format!("Only in {open_name} ({open} images)"),
                                    false,
                                    true,
                                    false,
                                )
                            {
                                actions.push("remake_folder");
                            }
                            if h.button(ui, "Keep them as they are", false, true, false) {
                                s.thumbnails_kept_at = side;
                            }
                        });
                        let mut how = Vec::new();
                        if others.iter().any(|&o| o > side) {
                            how.push("Larger ones are made smaller from their stored copies: no image files are read, and the disk space is freed as it goes.");
                        }
                        if others.iter().any(|&o| o < side) {
                            how.push("Smaller ones are removed and made again from their images when they are shown (in watched folders also in the background).");
                        }
                        if open > 0 {
                            how.push("Only in the open folder: the others keep their size, and you can choose for them later.");
                        }
                        how.push("Kept, they stay as they are, and only new thumbnails are made at the new size.");
                        h.note(ui, RichText::new(how.join(" ")).color(MUTED));
                    }
                    if let Some(p) = self.images.pregen_progress() {
                        h.note(
                            ui,
                            if p.full {
                                format!(
                                    "Pre-generation stopped: cache nearly full ({} / {} images)",
                                    p.done, p.total
                                )
                            } else {
                                let pause = match pregen_pause {
                                    Some(why) if p.done < p.total => format!(" · paused: {why}"),
                                    _ => String::new(),
                                };
                                format!(
                                    "Pre-generated: {} / {} images ({} new this pass) in {}{pause}",
                                    p.done,
                                    p.total,
                                    p.generated,
                                    spoken_duration(p.elapsed)
                                )
                            },
                        );
                        let wanted = p.first_views + p.first_views_missing;
                        if s.first_views_for_all && !first_views_here && wanted + p.small == 0 {
                            h.note(
                            ui,
                            "This folder: first views are not prepared here (it is not among the folders chosen above)",
                        );
                        } else if s.first_views_for_all && wanted + p.small > 0 {
                            let mut parts = vec![format!("{} made now", p.first_views_made)];
                            if p.small > 0 {
                                parts.push(format!("{} small enough to need none", p.small));
                            }
                            if p.first_views_missing > 0 {
                                parts.push(format!("{} not made", p.first_views_missing));
                            }
                            if p.failed > 0 {
                                parts.push(format!("{} unreadable", p.failed));
                            }
                            h.note(
                                ui,
                                format!(
                                    "This folder: {} of {} images have a first view ({})",
                                    p.first_views,
                                    wanted,
                                    parts.join(", ")
                                ),
                            );
                        }
                    }
                    let cache = self.images.disk_cache.stats();
                    h.note(
                    ui,
                    format!(
                        "Thumbnail cache: {} hits / {} saved since NoirView started · {} stored ({} MiB)",
                        cache.hits,
                        cache.writes,
                        cache.entries,
                        cache.bytes / (1024 * 1024)
                    ),
                );
                    h.note(
                        ui,
                        if cache.pending == 0 {
                            "Thumbnail cache: ready".to_owned()
                        } else {
                            format!("Thumbnail cache: saving {} image(s)…", cache.pending)
                        },
                    );
                    if cache.skipped > 0 || cache.errors > 0 {
                        h.note(ui, format!(
                        "Cache: {} older writes skipped under memory pressure / {} write errors this session",
                        cache.skipped, cache.errors
                    ));
                    }
                    if let Some(error) = &cache.last_error {
                        ui.colored_label(
                            RED,
                            format!("Thumbnail cache, last write error: {error}"),
                        );
                    }
                    if s.thumbnail_cache_dir.as_os_str().is_empty() {
                        h.note(
                            ui,
                            "Thumbnail cache folder: default (inside the NoirView data folder)",
                        );
                    } else {
                        h.path_note(
                            ui,
                            "Thumbnail cache folder: ",
                            &s.thumbnail_cache_dir.join(CACHE_FOLDER),
                            false,
                            &tail,
                            None,
                            false,
                        );
                    }
                    ui.horizontal(|ui| {
                        if h.button(ui, "Choose cache folder", false, true, false) {
                            actions.push("cache_dir");
                        }
                        if h.button(ui, "Use default folder", false, true, false) {
                            s.thumbnail_cache_dir = PathBuf::new();
                        }
                    });
                    if s.thumbnail_cache_dir != self.cache_dir_in_use {
                        h.note(
                            ui,
                            "The new cache folder is used after restarting NoirView.",
                        );
                    }
                    h.note(ui, "A folder outside the program folder keeps thumbnails when NoirView is replaced by a newer version.");
                    if h.button(
                        ui,
                        "Clear thumbnail cache (disk and memory)",
                        false,
                        true,
                        false,
                    ) {
                        actions.push("clear_thumbnails");
                    }
                }
                if h.section(ui, "Memory") {
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "Memory use");
                        for choice in crate::model::MemoryUse::ALL {
                            if h.button(ui, choice.label(), s.memory_use() == choice, true, false) {
                                s.memory_use = Some(choice);
                                s.cache_mb = crate::memory::image_budget_mb(
                                    choice,
                                    s.cache_mb,
                                    &self.machine,
                                );
                            }
                        }
                    });
                    h.note(
                    ui,
                    "Low, Balanced and High size the memory for images (full images, first views and thumbnails) from this computer's RAM and graphics card; Custom uses the value set below. When memory runs short, fewer images are kept ready, and at worst only the image on screen.",
                );
                    if s.memory_use() == crate::model::MemoryUse::Custom {
                        h.slider(ui, &mut s.cache_mb, 64..=8192, "Image memory budget (MiB)");
                    } else {
                        h.note(ui, format!("Image memory budget: {} MiB", s.cache_mb));
                    }
                    h.note(
                        ui,
                        format!(
                            "Images in memory now: {} MiB · memory now: {}",
                            self.images.memory_mb(),
                            self.memory_guard.level.label()
                        ),
                    );
                    let m = &self.machine;
                    let mut computer = format!(
                        "This computer: RAM {} ({} free)",
                        m.ram_total.map_or("unknown".into(), crate::memory::size),
                        m.ram_available
                            .map_or("unknown".into(), crate::memory::size)
                    );
                    if let Some(gpu) = &m.gpu {
                        computer.push_str(&format!(
                            " · {}: {}{}",
                            gpu.name,
                            crate::memory::size(gpu.dedicated),
                            match (gpu.usage, gpu.budget) {
                                (Some(u), Some(b)) => format!(
                                    " (NoirView uses {} of the {} it may use)",
                                    crate::memory::size(u),
                                    crate::memory::size(b)
                                ),
                                _ => String::new(),
                            }
                        ));
                    }
                    h.note(ui, computer);
                }
                if h.section(ui, "Display") {
                    h.check(
                    ui,
                    &mut s.low_latency_display,
                    "Low-latency display: the graphics driver queues one frame instead of two (after a restart)",
                );
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "Graphics backend (after a restart)");
                        for (value, label) in [
                            ("", "Automatic"),
                            ("dx12", "DirectX 12"),
                            ("vulkan", "Vulkan"),
                            ("opengl", "OpenGL"),
                        ] {
                            if h.button(ui, label, s.graphics_backend == value, true, false) {
                                s.graphics_backend = value.to_owned();
                            }
                        }
                    });
                    h.note(ui, RichText::new(format!("In use: {}. Automatic is OpenGL on Windows (Vulkan / DirectX 12 if OpenGL does not start). If a backend does not start, the next start uses the automatic choice.", self.gpu)).color(MUTED));
                    h.note(ui, RichText::new("Vulkan with NVIDIA: if a strip stays at the window's bottom and right after resizing and clicks land above, set NVIDIA Control Panel > Manage 3D settings > Vulkan/OpenGL present method > Prefer native, or use OpenGL.").color(MUTED));
                    h.check(
                        ui,
                        &mut s.remember_window,
                        "Remember the window's size and position (after a restart)",
                    );
                    h.note(ui, RichText::new("Off: NoirView opens at its default size each time. Try this if part of the window stays transparent or clicks land above where you click.").color(MUTED));
                }
            }
            7 => {
                h.note(ui, "MP3 · WAV · FLAC · Ogg Vorbis");
                ui.horizontal(|ui| {
                    if h.button(ui, "Add tracks", false, true, false) {
                        actions.push("tracks");
                    }
                    if h.button(ui, "Clear playlist", false, !s.music.is_empty(), false) {
                        s.music.clear();
                    }
                });
                h.check(ui, &mut s.music_shuffle, "Play tracks in random order");
                h.slider(ui, &mut s.volume, 0.0..=1.0, "Volume");
                let mut remove = None;
                for (i, p) in s.music.iter().enumerate() {
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            if h.button(ui, "×", false, true, false) {
                                remove = Some(i);
                            }
                            h.note(ui, p.file_name().unwrap_or_default().to_string_lossy());
                            let job = small_path_label(ui, p, true, &tail, "");
                            h.job_note(ui, job, false);
                        });
                    });
                }
                if let Some(i) = remove {
                    s.music.remove(i);
                }
                if let Some(track) = self.music.track() {
                    h.note(ui, format!("Current: {track}"));
                }
            }
            8 => {
                h.note(ui, &self.gpu);
                h.note(ui, RichText::new("Images are rendered by wgpu. Decoding, prefetching and image processing run off the UI thread.").color(MUTED));
                for mode in [
                    Upscale::Linear,
                    Upscale::Nearest,
                    Upscale::Lanczos,
                    Upscale::Cas,
                    Upscale::Onnx,
                ] {
                    if h.button(ui, mode.label(), s.upscale == mode, true, false) {
                        s.upscale = mode;
                        *invalidate = true;
                    }
                }
                h.slider(
                    ui,
                    &mut s.upscale_factor,
                    1..=4,
                    "Lanczos / sharpening scale",
                );
                h.slider(
                    ui,
                    &mut s.sharpen,
                    0.0..=1.0,
                    "Adaptive sharpening strength",
                );
                h.note(ui, "ONNX / ESRGAN model");
                h.path_note(
                    ui,
                    "",
                    &s.model_path,
                    true,
                    &s.path_tail_settings,
                    None,
                    false,
                );
                if h.button(ui, "Choose ONNX model", false, true, false) {
                    actions.push("model");
                }
                h.note(
                    ui,
                    "ONNX Runtime library (1.22; DirectML package on Windows)",
                );
                h.path_note(
                    ui,
                    "",
                    &s.ort_library,
                    true,
                    &s.path_tail_settings,
                    None,
                    false,
                );
                if h.button(ui, "Choose runtime library", false, true, false) {
                    actions.push("runtime");
                }
                h.slider(
                    ui,
                    &mut s.tile_size,
                    32..=512,
                    "AI tile size (px, plus 8 px overlap)",
                );
                h.note(ui, RichText::new("Compatible models: one float32 RGB NCHW input and output, range 0–1, dynamic spatial dimensions, integer 1×–4× scale. Windows uses DirectML adapter 0. Supply your own model and matching runtime DLLs; restart after changing the runtime.").color(MUTED));
                if h.button(ui, "Apply rendering settings / retry", false, true, false) {
                    *invalidate = true;
                }
            }
            9 => {
                if h.section(ui, "Backups & restore") {
                    if let Some(store) = &self.store {
                        h.path_note(
                            ui,
                            "State: ",
                            &crate::state::database_path(store),
                            true,
                            &tail,
                            None,
                            false,
                        );
                        h.path_note(
                            ui,
                            "Primary backups: ",
                            &store.exe_dir.join("backups"),
                            false,
                            &tail,
                            None,
                            false,
                        );
                    }
                    h.note(ui, "Primary backups are stored beside the executable. That folder must be writable.");
                    h.note(ui, "The library and its backups keep the settings, the keyword palette, Favorite / Elite marks and file identities. Keywords are in the images: NoirView reads them for the open folder (through the keyword index).");
                    ui.horizontal(|ui| {
                        if h.button(ui, "Back up now", false, !self.backup_busy, false) {
                            actions.push("backup_now");
                        }
                        if h.button(
                            ui,
                            "Restore backup…",
                            false,
                            !self.busy && !self.view_pending && !self.backup_busy,
                            false,
                        ) {
                            actions.push("restore");
                        }
                    });
                    ui.separator();
                    h.note(ui, "Additional backup location");
                    h.path_note(
                        ui,
                        "",
                        &s.backup_extra,
                        false,
                        &s.path_tail_settings,
                        None,
                        false,
                    );
                    ui.horizontal(|ui| {
                        if h.button(ui, "Choose backup folder", false, true, false) {
                            actions.push("backup");
                        }
                        if h.button(ui, "Clear extra location", false, true, false) {
                            s.backup_extra = PathBuf::new();
                        }
                    });
                    h.check(ui, &mut s.backup_exit, "Back up when closing NoirView");
                    h.check(
                        ui,
                        &mut s.backup_schedule,
                        "Enable scheduled backups (local time)",
                    );
                    ui.horizontal_wrapped(|ui| {
                        for (i, day) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
                            .iter()
                            .enumerate()
                        {
                            h.check(ui, &mut s.backup_days[i], day);
                        }
                    });
                    ui.horizontal(|ui| {
                        h.note(ui, "Time");
                        h.watch(
                            ui.add(egui::DragValue::new(&mut s.backup_hour).range(0..=23)),
                            false,
                        );
                        h.note(ui, ":");
                        h.watch(
                            ui.add(egui::DragValue::new(&mut s.backup_minute).range(0..=59)),
                            false,
                        );
                    });
                    h.slider(
                        ui,
                        &mut s.backup_keep,
                        1..=100,
                        "Backups to keep per location",
                    );
                    h.note(ui, "Missed schedules run at the next launch. Restore makes a safety copy of the current state first.");
                    h.note(ui, "Backups contain settings, tags, favorites and view state, not the image or music files.");
                }
            }
            10 => {
                if h.section(ui, "Keyboard shortcuts") {
                    h.note(ui, "Click a field and type an egui key name, for example ArrowRight, Space, F11, or T.");
                    for (action, key) in &mut s.shortcuts {
                        ui.horizontal(|ui| {
                            ui.set_min_width(280.);
                            h.note(ui, format!("{action:14}"));
                            let response =
                                ui.add(egui::TextEdit::singleline(key).desired_width(150.));
                            h.watch(response, false);
                            if egui::Key::from_name(key).is_none() {
                                ui.colored_label(RED, "Unknown key");
                            }
                        });
                    }
                    if h.button(ui, "Reset shortcuts", false, true, false) {
                        s.shortcuts = Settings::default().shortcuts;
                    }
                    ui.separator();
                    h.note(
                        ui,
                        "Escape closes the top dialog, settings or panel, then leaves fullscreen.",
                    );
                }
                if h.section(ui, "Mouse gestures") {
                    h.check(
                        ui,
                        &mut s.gestures,
                        "Gestures with the right mouse button (drag; a short click opens the menu)",
                    );
                    h.note(
                        ui,
                        "The gesture closes the big image and the hover preview.",
                    );
                    h.check(
                        ui,
                        &mut s.gesture_opens_tile,
                        "The same gesture over a grid image opens it big",
                    );
                    h.check(ui, &mut s.gesture_trail, "Show the gesture trail");
                    color_controls(ui, h, &mut s.gesture_trail_color, "Trail color");
                    h.slider(
                        ui,
                        &mut s.gesture_trail_width,
                        1.0..=12.0,
                        "Trail width (px)",
                    );
                    ui.horizontal_wrapped(|ui| {
                        h.note(ui, "Gesture");
                        for g in crate::gesture::Gesture::ALL {
                            if h.button(ui, g.label(), s.gesture == g, s.gestures, false) {
                                s.gesture = g;
                            }
                        }
                    });
                    h.slider(
                        ui,
                        &mut s.gesture_min_px,
                        40.0..=600.0,
                        "Gesture minimum distance (px)",
                    );
                    h.slider(
                        ui,
                        &mut s.gesture_max_ms,
                        200..=3000,
                        "Gesture maximum duration (ms)",
                    );
                }
            }
            _ => {
                if h.section(ui, "Settings window") {
                    h.slider(
                        ui,
                        &mut s.settings_search_opacity,
                        0.1..=1.0,
                        "Search outline opacity",
                    );
                    h.note(
                        ui,
                        "The outline round settings that match the search in the page column.",
                    );
                }
                if h.section(ui, "Diagnostics") {
                    h.check(
                        ui,
                        &mut s.diagnostic_log,
                        "Write a diagnostic log (data/noirview.log)",
                    );
                    h.check(
                    ui,
                    &mut s.window_diagnostics,
                    "Window size diagnostics: draw the window's edges and the pointer as NoirView sees them",
                );
                    h.note(
                    ui,
                    "Also writes window and surface sizes to data/noirview-window.log while on.",
                );
                }
            }
        }
        self.lib.settings.settings_folded = std::mem::take(&mut self.hover.folded);
    }
    /// The profile choices as shown: None, Default, then the saved ones.
    fn profile_names(&self) -> Vec<String> {
        [NO_PROFILE.to_owned(), DEFAULT_PROFILE.to_owned()]
            .into_iter()
            .chain(self.lib.settings.profiles.iter().map(|p| p.name.clone()))
            .collect()
    }
    /// The bars' Profile button: the profiles as text above it.
    fn profile_button(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context, tip: bool) {
        let open = self.popup.is_some_and(|(p, _)| p == Popup::Profiles);
        let active = self.lib.settings.active_profile.clone();
        let label = if tip {
            if active.is_empty() {
                "Profile: none".to_owned()
            } else {
                format!("Profile: {active}")
            }
        } else {
            "Profile".to_owned()
        };
        let r = self
            .hover
            .icon_response(ui, Icon::Profile, &label, open, true, None, false);
        if r.clicked() {
            self.toggle_profiles_popup(r.rect);
        }
    }
    fn toggle_profiles_popup(&mut self, button: Rect) {
        if self.popup.is_some_and(|(p, _)| p == Popup::Profiles) {
            self.popup = None;
        } else {
            self.open_popup(Popup::Profiles, button);
        }
    }
    /// Switches to a profile: its display and interaction settings, the
    /// rest as they are. "" is no profile (nothing changes), "Default" the
    /// default settings.
    fn apply_profile(&mut self, name: &str) {
        if name.is_empty() {
            self.lib.settings.active_profile.clear();
            self.changed();
            self.notify("No profile");
            return;
        }
        let Some(values) = self.lib.settings.profile_target(name) else {
            return;
        };
        let profile = Profile {
            name: name.to_owned(),
            values,
        };
        let sort_before = (
            self.lib.settings.sort_key,
            self.lib.settings.sort_descending,
        );
        self.lib.settings.apply_profile_values(&profile.values);
        self.lib.settings.active_profile = profile.name.clone();
        self.sync_history_limit();
        self.images.invalidate();
        if sort_before
            != (
                self.lib.settings.sort_key,
                self.lib.settings.sort_descending,
            )
        {
            self.sort_files();
            if !self.lib.settings.sort_key.needs_metadata() {
                self.rebuild();
            }
        }
        self.changed();
        self.notify(format!("Profile: {}", profile.name));
    }
    /// The settings in use saved as a profile: a new one, or over `name`.
    fn save_profile(&mut self, name: &str) {
        let values = self.lib.settings.profile_values();
        let profiles = &mut self.lib.settings.profiles;
        match profiles.iter_mut().find(|p| p.name == name) {
            Some(p) => p.values = values,
            None => profiles.push(Profile {
                name: name.to_owned(),
                values,
            }),
        }
        self.lib.settings.active_profile = name.to_owned();
        self.changed();
    }
    fn rename_profile(&mut self, from: &str, to: &str) {
        let s = &mut self.lib.settings;
        if s.profiles.iter().any(|p| p.name == to) {
            return;
        }
        if let Some(p) = s.profiles.iter_mut().find(|p| p.name == from) {
            p.name = to.to_owned();
            if s.active_profile == from {
                s.active_profile = to.to_owned();
            }
            self.changed();
        }
    }
    fn delete_profile(&mut self, name: &str) {
        let s = &mut self.lib.settings;
        s.profiles.retain(|p| p.name != name);
        if s.active_profile == name {
            s.active_profile.clear();
        }
        self.changed();
    }
    /// Settings' profile row: the profile in use (and how many settings now
    /// differ from it), Save, Save as new…, Rename…, Delete….
    fn profile_row(&mut self, ui: &mut egui::Ui) {
        let active = self.lib.settings.active_profile.clone();
        let names: Vec<String> = self
            .lib
            .settings
            .profiles
            .iter()
            .map(|p| p.name.clone())
            .collect();
        // None and Default cannot be saved over, renamed or deleted.
        let own = names.contains(&active);
        let choices = self.profile_names();
        let differences = self.lib.settings.profile_differences();
        let shown = if active.is_empty() {
            NO_PROFILE.to_owned()
        } else if differences > 0 {
            format!("{active} — {differences} changed")
        } else {
            active.clone()
        };
        // Labels centred on the buttons' line.
        let row = Vec2::new(ui.available_width(), 26.);
        let centred = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(row, centred, |ui| {
            ui.label("Profile");
            egui::ComboBox::from_id_salt("profile")
                .selected_text(shown)
                .width(220.)
                .show_ui(ui, |ui| {
                    for name in &choices {
                        let key = if name == NO_PROFILE {
                            String::new()
                        } else {
                            name.clone()
                        };
                        if ui.selectable_label(key == active, name).clicked() {
                            self.pending_profile = Some(key);
                        }
                    }
                });
            if self
                .hover
                .button(ui, "Save", false, own && differences > 0, false)
            {
                self.save_profile(&active);
            }
            if self.hover.button(ui, "Save as new…", false, true, false) {
                let mut n = names.len() + 1;
                while names.contains(&format!("Profile {n}")) {
                    n += 1;
                }
                self.profile_edit = Some((None, format!("Profile {n}")));
            }
            if self.hover.button(ui, "Rename…", false, own, false) {
                self.profile_edit = Some((Some(active.clone()), active.clone()));
            }
            if self.hover.button(ui, "Delete…", false, own, true) {
                self.dialog = Some(Dialog::DeleteProfile(active.clone()));
            }
        });
        let Some((renamed, mut text)) = self.profile_edit.clone() else {
            return;
        };
        let name = text.trim().to_owned();
        let reserved = [NO_PROFILE, DEFAULT_PROFILE]
            .iter()
            .any(|r| r.eq_ignore_ascii_case(&name));
        let taken = reserved
            || names
                .iter()
                .any(|n| *n == name && Some(n) != renamed.as_ref());
        let mut done = None;
        ui.allocate_ui_with_layout(row, centred, |ui| {
            ui.label(if renamed.is_some() {
                "New name"
            } else {
                "New profile"
            });
            let edit = ui.add(egui::TextEdit::singleline(&mut text).desired_width(200.));
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ok = !name.is_empty() && !taken;
            if (self.hover.button(ui, "OK", false, ok, false) || enter) && ok {
                done = Some(true);
            }
            if self.hover.button(ui, "Cancel", false, true, false) {
                done = Some(false);
            }
            if taken {
                ui.label(RichText::new("A profile has that name").color(MUTED));
            }
        });
        match done {
            Some(true) => {
                match renamed {
                    Some(from) => self.rename_profile(&from, &name),
                    None => self.save_profile(&name),
                }
                self.profile_edit = None;
            }
            Some(false) => self.profile_edit = None,
            None => self.profile_edit = Some((renamed, text)),
        }
    }
    /// Settings edit the grid's or the Move grid's grid settings. With the
    /// Move grid closed its values are swapped in while Settings show them.
    fn edit_grid_settings_of(&mut self, move_grid: bool) {
        if self.move_grid.is_some() || move_grid == self.settings_move_target {
            return;
        }
        self.settings_move_target = move_grid;
        if move_grid {
            self.lib.settings.enter_move_grid_settings();
        } else {
            self.lib.settings.leave_move_grid_settings();
        }
        self.images.invalidate();
        self.changed();
    }
    /// A finished run making thumbnails at another size: they are all at
    /// that size now (unless stopped), and thumbnails removed to be made
    /// again from their images leave memory too.
    fn follow_remake(&mut self) {
        if self.remake_followed {
            return;
        }
        let Some(done) = self.images.disk_cache.remake_progress() else {
            self.remake_followed = true;
            return;
        };
        if !done.finished {
            return;
        }
        self.remake_followed = true;
        // Every folder's are the new size now (one folder's: others may not be).
        if !done.stopped && done.error.is_none() && done.only.is_none() {
            self.lib.settings.thumbnail_sizes_made = vec![done.side];
            self.lib.settings.thumbnails_kept_at = 0;
            self.changed();
        }
        if done.removed > 0 || done.failed > 0 {
            self.images.forget_small();
        }
        // Room freed, or thumbnails to be made again: the background pass
        // goes over the images once more.
        if done.removed + done.failed + done.shrunk > 0 {
            self.pregen_key = None;
        }
        // The folder watcher makes removed ones again on a check of every image.
        if done.removed + done.failed > 0 {
            if let Some(handle) = &self.watch.handle {
                handle.check_now();
            }
        }
    }
    /// The open folder's thumbnails made at the size set (Settings' "Only
    /// in" button); other folders' keep theirs.
    fn remake_open_folder(&mut self) {
        let name = self.open_name();
        self.images.disk_cache.remake_images(
            self.lib.settings.thumbnail_side(),
            name,
            self.files.iter(),
        );
        self.remake_followed = false;
    }
    fn open_name(&self) -> String {
        open_name(self.folder.as_deref(), self.library.is_some())
    }
    /// The image the thumbnail size preview is made of: in the grid the
    /// first of the page on screen, else the image open; and which it is.
    fn preview_image(&mut self) -> Option<(PathBuf, &'static str)> {
        if self.grid {
            if let Some(first) = self.page_paths().0.into_iter().next() {
                return Some((first, "first on the grid page"));
            }
        }
        self.current.clone().map(|path| (path, "the image open"))
    }
    /// The grid's image box (points), or as it would be on this screen.
    fn preview_tile(&self, ctx: &egui::Context) -> Vec2 {
        if let Some(tile) = self.grid_tile {
            return tile;
        }
        let screen = ctx.screen_rect();
        let area = crate::grid_layout::Area {
            width: (screen.width() - 24.).max(100.),
            height: (screen.height() - 90.).max(100.),
            gap: 12.,
            caption: 34.,
        };
        let l = crate::grid_layout::layout(self.grid_count(), area);
        Vec2::new(l.image_w, l.image_h)
    }
    /// Settings' Cancel: back to the settings as they were when the window
    /// opened, and close it.
    fn cancel_settings(&mut self) {
        // The snapshot is from before any swap.
        self.settings_move_target = false;
        if let Some(before) = self.settings_snapshot.take() {
            let sort = (before.sort_key, before.sort_descending)
                != (
                    self.lib.settings.sort_key,
                    self.lib.settings.sort_descending,
                );
            // Profiles saved, renamed or deleted meanwhile stay.
            let mut before = *before;
            before.profiles = std::mem::take(&mut self.lib.settings.profiles);
            before.favorite_places = std::mem::take(&mut self.lib.settings.favorite_places);
            // What thumbnails were made at stays known.
            before.thumbnail_sizes_made =
                std::mem::take(&mut self.lib.settings.thumbnail_sizes_made);
            before.thumbnails_kept_at = self.lib.settings.thumbnails_kept_at;
            // Notes moved meanwhile stay where they were put.
            before.save_note_pos = self.lib.settings.save_note_pos;
            before.close_note_pos = self.lib.settings.close_note_pos;
            if !before
                .profiles
                .iter()
                .any(|p| p.name == before.active_profile)
            {
                before.active_profile.clear();
            }
            self.lib.settings = before;
            self.sync_history_limit();
            self.images.invalidate();
            if sort {
                self.sort_files();
                self.rebuild();
            }
            self.changed();
        }
        self.settings = false;
    }
    fn clear_thumbnail_cache(&mut self, ctx: &egui::Context) {
        // The watcher's folders are done; a full check refills them.
        if let Some(handle) = &self.watch.handle {
            handle.check_now();
        }
        let cache = self.images.disk_cache.clone();
        let proxies = self.images.proxy_cache.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = cache.clear().and(proxies.clear());
            let _ = tx.send(Event::ThumbnailCacheCleared(result));
            ctx.request_repaint();
        });
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(dialog) = self.dialog.clone() {
            let mut close = false;
            egui::Modal::new(Id::new("confirmation")).show(ctx,|ui|{ui.set_max_width(540.);match dialog.clone(){
            Dialog::RemovePreset(n)=>{ui.heading(format!("Remove the {n}-image page button?"));
ui.horizontal(|ui|{if self.hover.button(ui,"Remove",false,true,true){self.lib.settings.grid_presets.retain(|p|*p!=n);self.changed();close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::RemoveTags(tags)=>{ui.heading(format!("Remove {} tag(s) from the palette?",tags.len()));
ui.label(tags.iter().take(12).map(|t|tag_label(t).into_owned()).collect::<Vec<_>>().join(", ")+if tags.len()>12{", …"}else{""});
ui.label("Keywords already saved in images are not changed.");
ui.horizontal(|ui|{if self.hover.button(ui,"Remove",false,true,true){self.lib.hide_palette_tags(&tags);self.selected_tags.retain(|t|!tags.contains(t));self.changed();close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::Delete(paths)=>{ui.heading("Move to Recycle Bin?");
ui.label(format!("{} image(s) and their metadata sidecars will be moved to Recycle Bin.",paths.len()));for line in delete_dialog_lines(&paths){ui.label(line);}ui.horizontal(|ui|{if self.hover.button(ui,"Move to Recycle Bin",false,!self.busy && !self.view_pending,true){self.delete(paths);close=true;}
if self.hover.button(ui,"Cancel",false,true,false){if self.grid_ghosts.as_ref().is_some_and(|g|g.deleted.is_empty()){self.grid_ghosts=None;}close=true;}});},
            Dialog::RestoreDeleted(paths)=>{ui.heading("Restore from Recycle Bin?");
ui.label(format!("{} image(s) deleted last will be moved back to their folders.",paths.len()));for line in delete_dialog_lines(&paths){ui.label(line);}ui.horizontal(|ui|{if self.hover.button(ui,"Restore",false,!self.busy && !self.view_pending,false){self.restore_deleted();close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::ResetSettingsPage(page)=>{ui.heading(format!("Reset {}?", SETTINGS_PAGES[page]));
ui.label("The settings on this page go back to their defaults. Folder lists, chosen folders and files, and profiles stay.");
ui.horizontal(|ui|{if self.hover.button(ui,"Reset",false,true,true){self.lib.settings.reset_values(SETTINGS_RESET[page]);self.sync_history_limit();self.images.invalidate();self.changed();close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::DeleteProfile(name)=>{ui.heading(format!("Delete the profile \"{name}\"?"));
ui.label("The settings in use stay as they are.");
ui.horizontal(|ui|{if self.hover.button(ui,"Delete",false,true,true){self.delete_profile(&name);close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::RoundDone(n)=>{ui.heading("All images shown");
ui.label(format!("All {n} images of the list have been shown. Browsing goes on with a new round."));
if self.hover.button(ui,"OK",false,true,false){close=true;}},
            Dialog::Move(mut plan)=>{
                // One width whatever the names: long ones are cut, not widening it.
                // The marked images as a grid: wider with more images.
                ui.set_width(440.);
                ui.heading(if plan.one {
                    "Move this image?".to_owned()
                } else if plan.marked {
                    format!("Move {} marked images?", plan.sources.len())
                } else if plan.selected {
                    format!("Move {} selected images?", plan.sources.len())
                } else {
                    "Move all folder images?".to_owned()
                });
                ui.horizontal(|ui| {
                    let dest = self.lib.settings.destination.clone();
                    let tail = self.lib.settings.path_tail_other;
                    let text = if dest.as_os_str().is_empty() {
                        egui::WidgetText::from("Destination: (none)")
                    } else {
                        path_label(ui, "Destination: ", &dest, false, &tail, None).into()
                    };
                    // Long paths end in "…" instead of widening the dialog.
                    let width = (ui.available_width() - 190.).max(120.);
                    ui.allocate_ui(Vec2::new(width, 20.), |ui| {
                        ui.add(egui::Label::new(text).truncate())
                            .on_hover_text(dest.display().to_string());
                    });
                    if self.hover.button(ui, "Browse…", false, !self.busy, false) {
                        self.pick("destination");
                    }
                    // A favorite folder as the destination, listed above (or
                    // below) the button.
                    let open = self.popup.is_some_and(|(p, _)| p == Popup::Destination);
                    let r = ui.add_enabled(!self.busy, egui::Button::new("Favourites…").selected(open));
                    let rect = r.rect;
                    if self.hover.watch(r, false).clicked() {
                        if open {
                            self.popup = None;
                        } else {
                            self.open_popup(Popup::Destination, rect);
                        }
                    }
                });
                let mut keep = plan.keep_names;
                self.hover.check(ui, &mut keep, "Keep the original file names");
                if keep != plan.keep_names {
                    plan.keep_names = keep;
                    plan.replan(&self.lib.settings.destination);
                    self.dialog = Some(Dialog::Move(plan.clone()));
                }
                match &plan.items {
                    Ok(items) => {
                        ui.label(format!("{} image(s)", items.len()));
                        if let (Some(first), Some(last)) = (items.first(), items.last()) {
                            let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                            // Long original names end in "…" instead of widening the dialog.
                            // One image: its name once.
                            let line = if items.len() == 1 {
                                name(&first.target)
                            } else {
                                format!("{} — {}", name(&first.target), name(&last.target))
                            };
                            ui.add(egui::Label::new(line.clone()).truncate()).on_hover_text(line);
                        }
                    }
                    Err(e) => {
                        ui.colored_label(RED, e);
                    }
                }
                ui.label(if self.lib.settings.verified_move {
                    "SHA-256 verification and recovery journal are enabled."
                } else {
                    "Basic copy validation is enabled. SHA-256 verification and recovery journal are off."
                });
                if ui
                    .small_button("Move history…")
                    .on_hover_text("Where earlier moves took the images")
                    .clicked()
                {
                    self.show_move_history();
                }
                ui.horizontal(|ui| {
                    let ready = plan.items.as_ref().is_ok_and(|i| !i.is_empty());
                    let label = if plan.one { "Move image" } else { "Move images" };
                    if self.hover.button(ui, label, false, ready && !self.busy && !self.view_pending, true) {
                        if let Ok(items) = plan.items.clone() {
                            // The move starts before the view changes: a view
                            // being built holds moves back.
                            if operations::conflicts(&items) {
                                self.dialog = Some(Dialog::Conflict(items));
                            } else {
                                self.start_move(items, Conflict::Cancel);
                                close = true;
                            }
                            if plan.marked {
                                // The moved images leave the marks; the rest
                                // stay marked if only some were moved.
                                let moved: HashSet<&PathBuf> = plan.sources.iter().collect();
                                self.marked.retain(|p| !moved.contains(p));
                                if self.marked.is_empty() {
                                    self.stop_marking();
                                }
                                self.exit_move_grid();
                            } else if plan.selected && !plan.one {
                                self.move_mode = false;
                                self.move_selection.clear();
                                self.marks_changed(false);
                            }
                        }
                    }
                    if self.hover.button(ui, "Cancel", false, true, false) {
                        close = true;
                    }
                });
            }
            Dialog::Conflict(items)=>{ui.heading("Destination name conflict");
ui.label("A target image or sidecar already exists. Existing files will be preserved.");
ui.horizontal(|ui|{if self.hover.button(ui,"Skip",false,!self.busy && !self.view_pending,false){self.start_move(items.clone(),Conflict::Skip);close=true;}
if self.hover.button(ui,"Rename",false,!self.busy && !self.view_pending,false){self.start_move(items,Conflict::Rename);close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::Restore(path)=>{ui.heading("Restore this backup?");
ui.label(path_label(ui,"",&path,true,&self.lib.settings.path_tail_other,None));
ui.label("Current settings and library will be replaced after a safety copy is saved. Image files are unchanged.");
ui.horizontal(|ui|{if self.hover.button(ui,"Restore",false,!self.busy && !self.backup_busy,true){self.restore_backup(path);close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::Recover(folder)=>{ui.heading("Recover interrupted moves?");
ui.label("Recovery verifies copied files before removing any remaining source copies. The destination folder is locked for the duration of recovery.");
ui.label(path_label(ui,"",&folder,false,&self.lib.settings.path_tail_other,None));
ui.horizontal(|ui|{if self.hover.button(ui,"Recover moves",false,!self.busy && !self.view_pending,true){self.busy=true;
let tx=self.tx.clone();std::thread::spawn(move||{let r=operations::recover(&folder).map_err(|e|format!("{e:#}"));
let _=tx.send(Event::Recovered(r));});close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::ClearThumbnails=>{ui.heading("Clear the thumbnail cache?");
ui.label("Thumbnails and screen-sized first views are removed from disk and memory and made again when needed. Watched folders are checked again.");
ui.horizontal(|ui|{if self.hover.button(ui,"Clear thumbnail cache",false,true,true){self.clear_thumbnail_cache(ctx);close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::Rescan=>{ui.heading("Rescan the current folder?");
ui.label("The folder is listed again and changed images are read again. The view returns to the folder's start.");
ui.horizontal(|ui|{if self.hover.button(ui,"Rescan",false,!self.busy,false){if let Some(roots)=self.library.clone(){self.open_library(roots,self.current.clone(),false);}else if let Some(p)=self.folder.clone(){self.open(p);}close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::Reindex=>{ui.heading("Rebuild the keyword index?");
ui.label("Keywords of every image in the open folder are read again from the files. This can take a while for a large folder.");
ui.horizontal(|ui|{if self.hover.button(ui,"Rebuild",false,!self.busy,true){if let Some(roots)=self.library.clone(){self.open_library(roots,self.current.clone(),true);}else if let Some(path)=self.current.clone().or_else(||self.folder.clone()){self.open_indexed(path,true);}close=true;}
if self.hover.button(ui,"Cancel",false,true,false){close=true;}});},
            Dialog::Report(title, text) => {
                ui.heading(title.to_string());
                egui::ScrollArea::vertical().max_height(360.).show(ui, |ui| {
                    ui.label(text.as_str());
                });
                if self.hover.button(ui, "Close", false, true, false) {
                    close = true;
                }
            }
            Dialog::CacheFull { folder, first_views, percent, budget } => {
                let cache = if first_views { "first-view" } else { "thumbnail" };
                match &folder {
                    Some(folder) => {
                        ui.heading(format!("A watched folder's {cache} cache is {percent} % full"));
                        let tail = self.lib.settings.path_tail_other;
                        ui.label(path_label(ui, "", folder, false, &tail, None));
                        ui.label(format!(
                            "Its share is {} MiB. Nothing is removed from it, so new {} of this folder are not saved once it is full. Raise its share, or turn on \"Remove oldest when full\" for the folder (Settings > Folders & tags > Watched folders).",
                            budget >> 20,
                            if first_views { "first views" } else { "thumbnails" },
                        ));
                    }
                    None => {
                        ui.heading("The cache's disk is low on space");
                        ui.label(format!(
                            "Less than {} GiB is free on the disk of the {cache} cache, so nothing more is saved to it. Free some space, or lower \"Keep at least this much free space\" (Settings > Performance).",
                            budget >> 30
                        ));
                    }
                }
                ui.horizontal(|ui| {
                    if self.hover.button(ui, "OK", false, true, false) {
                        close = true;
                    }
                    if self.hover.button(ui, "Open settings", false, true, false) {
                        self.settings = true;
                        self.settings_tab = if folder.is_some() { SETTINGS_FOLDERS } else { SETTINGS_PERFORMANCE };
                        close = true;
                    }
                    if let Some(folder) = &folder {
                        if self.hover.button(ui, "Raise its share by half", false, true, false) {
                            if let Some(w) = self.lib.settings.watched_folders.iter_mut().find(|w| &w.path == folder) {
                                let mb = if first_views { &mut w.first_view_mb } else { &mut w.thumbnail_mb };
                                *mb = (*mb + *mb / 2).max(*mb + 256);
                            }
                            self.changed();
                            close = true;
                        }
                    }
                });
            }
            Dialog::RestoreMarks => {
                ui.heading(format!("Restore the {} marks cleared last?", self.previous_marks.len()));
                if !self.marked.is_empty() {
                    ui.label(format!(
                        "The {} images marked now are cleared first (they can be restored the same way).",
                        self.marked.len()
                    ));
                }
                ui.horizontal(|ui| {
                    if self.hover.button(ui, "Restore", false, true, false) {
                        self.restore_marks();
                        close = true;
                    }
                    if self.hover.button(ui, "Cancel", false, true, false) {
                        close = true;
                    }
                });
            }
            Dialog::Failures => {
                let (counts, recent) = crate::failures::snapshot();
                ui.heading("Unreadable images");
                ui.label(format!(
                    "Since NoirView started: {}",
                    if recent.is_empty() { "nothing".to_string() } else { crate::failures::describe(counts) }
                ));
                let files = crate::failures::by_file(&recent);
                egui::ScrollArea::vertical().max_height(420.).auto_shrink([false, true]).show(ui, |ui| {
                    for file in &files {
                        ui.label(path_label(ui, "", &file.path, true, &self.lib.settings.path_tail_other, Some(ui.visuals().strong_text_color())));
                        ui.label(RichText::new(format!("{}: {}", file.kinds(), file.reason)).small().color(MUTED));
                        ui.add_space(4.);
                    }
                });
                ui.horizontal(|ui| {
                    if self.hover.button(ui, "Copy the list", false, !recent.is_empty(), false) {
                        let text: String = files
                            .iter()
                            .map(|f| format!("{}\t{}\t{}\n", f.path.display(), f.kinds(), f.reason))
                            .collect();
                        ui.ctx().copy_text(text);
                    }
                    if self.hover.button(ui, "Clear the list", false, !recent.is_empty(), false) {
                        crate::failures::clear();
                        self.failure_counts = [0; 4];
                    }
                    if self.hover.button(ui, "Close", false, true, false) {
                        close = true;
                    }
                });
            }
            Dialog::Error(message)=>{ui.heading("Action needs attention");egui::ScrollArea::vertical().max_height(300.).show(ui,|ui|{ui.colored_label(RED,message);});if self.hover.button(ui,"Close",false,true,false){close=true;}},
        }});
            if close {
                self.dialog = None;
            }
        }
        if self.new_tag_open {
            let mut close = false;
            egui::Modal::new(Id::new("new_tag")).show(ctx, |ui| {
                ui.heading("Create My tag");
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.new_tag)
                        .id(Id::new("new_tag_name"))
                        .hint_text("Keyword or phrase")
                        .desired_width(320.),
                );
                if std::mem::take(&mut self.new_tag_focus) {
                    field.request_focus();
                }
                self.hover.watch(field, false);
                ui.horizontal(|ui| {
                    if self.hover.button(
                        ui,
                        "Create tag",
                        false,
                        !self.new_tag.trim().is_empty(),
                        false,
                    ) {
                        let tag = self.new_tag.trim().to_string();
                        if tag.len() > 1024 {
                            self.notify("Tag is too long (maximum 1024 bytes)");
                        } else {
                            self.lib.create_manual_tag(tag.clone());
                            self.selected_tags.insert(tag);
                            self.new_tag.clear();
                            self.changed();
                            close = true;
                        }
                    }
                    if self.hover.button(ui, "Cancel", false, true, false) {
                        close = true;
                    }
                });
            });
            if close {
                self.new_tag_open = false;
                self.new_tag_focus = false;
                self.new_tag.clear();
            }
        }
        if let Some(path) = self.keyword_loading.clone() {
            egui::Modal::new(Id::new("keyword_loading")).show(ctx, |ui| {
                ui.heading("Reading image keywords…");
                ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                ui.spinner();
                if self.hover.button(ui, "Cancel", false, true, false) {
                    self.keyword_loading = None;
                }
            });
        }
        if let Some((path, mut text)) = self.keyword_editor.clone() {
            let mut close = false;
            egui::Modal::new(Id::new("keyword_editor")).show(ctx, |ui| {
                ui.heading("Edit image keywords");
                ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                ui.label("One keyword or phrase per line. This only changes this image.");
                if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg")) {
                    ui.label("JPEG keywords also update Windows Tags and IPTC. Maximum 64 UTF-8 bytes per phrase; no semicolons.");
                }
                self.hover.watch(
                    ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .desired_width(420.)
                            .desired_rows(10),
                    ),
                    false,
                );
                ui.horizontal(|ui| {
                    if self.hover.button(
                        ui,
                        "Save image keywords",
                        false,
                        !self.busy && !self.view_pending,
                        false,
                    ) {
                        let tags = text
                            .lines()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect();
                        self.save_tags(Some((path.clone(), tags)));
                        close = true;
                    }
                    if self.hover.button(ui, "Cancel", false, true, false) {
                        close = true;
                    }
                });
            });
            self.keyword_editor = if close { None } else { Some((path, text)) };
        }
    }
    fn start_move(&mut self, items: Vec<MoveItem>, policy: Conflict) {
        if self.view_pending || self.keywords_pending(items.iter().map(|i| i.source.as_path())) {
            return;
        }
        self.busy = true;
        self.busy_what = "Moving…";
        let control = Arc::new(operations::MoveControl::default());
        control.total.store(items.len(), Ordering::SeqCst);
        self.move_control = Some(control.clone());
        let verify = self.lib.settings.verified_move;
        let tx = self.tx.clone();
        let history = self
            .tag_queue_dir
            .clone()
            .map(|dir| (dir, self.lib.settings.move_history_keep));
        std::thread::spawn(move || {
            let report = operations::move_batch_with(items, verify, policy, &control);
            // Kept, so that images moved somewhere unexpected can be found.
            if let Some((dir, keep)) = history.filter(|_| !report.moved.is_empty()) {
                let record = crate::move_history::Record {
                    at: chrono::Utc::now().timestamp(),
                    items: report.moved.clone(),
                };
                if let Err(e) = crate::move_history::add(&dir, record, keep) {
                    eprintln!("noirview: move history not kept: {e:#}");
                }
            }
            let _ = tx.send(Event::Moved(report));
        });
    }
    /// Moves images back where the move made at `at` took them from (Undo in
    /// the move history): each folder in a batch of its own, a name taken
    /// meanwhile gets " (2)"; the images moved back leave the history.
    fn undo_moves(&mut self, at: i64, items: Vec<(PathBuf, PathBuf)>) {
        if self.busy || self.view_pending {
            return;
        }
        let mut missing = 0;
        let mut batches: std::collections::BTreeMap<PathBuf, Vec<MoveItem>> = Default::default();
        for (a, b) in items {
            let Some(folder) = a.parent().map(Path::to_path_buf) else {
                continue;
            };
            if !b.is_file() {
                missing += 1;
                continue;
            }
            batches.entry(folder).or_default().push(MoveItem {
                source: b,
                target: a,
                done: false,
            });
        }
        if batches.is_empty() {
            self.notify("Nothing to move back: the images are no longer where the move took them");
            return;
        }
        for folder in batches.keys() {
            if let Err(e) = std::fs::create_dir_all(folder) {
                self.notify(format!("Cannot make {}: {e}", shown_path(folder)));
                return;
            }
        }
        if self.keywords_pending(batches.values().flatten().map(|i| i.source.as_path())) {
            return;
        }
        if missing > 0 {
            self.notify(format!(
                "{missing} image(s) are no longer where the move took them: left out"
            ));
        }
        self.busy = true;
        self.busy_what = "Moving back…";
        let control = Arc::new(operations::MoveControl::default());
        let total = batches.values().map(Vec::len).sum();
        control.total.store(total, Ordering::SeqCst);
        self.move_control = Some(control.clone());
        let verify = self.lib.settings.verified_move;
        let tx = self.tx.clone();
        let dir = self.tag_queue_dir.clone();
        std::thread::spawn(move || {
            let mut report = operations::MoveReport {
                undo: true,
                ..Default::default()
            };
            for batch in batches.into_values() {
                let r = operations::move_batch_with(batch, verify, Conflict::Rename, &control);
                report.moved.extend(r.moved);
                report.skipped += r.skipped;
                report.stopped += r.stopped;
                report.conflict.extend(r.conflict);
                if r.error.is_some() {
                    report.error = r.error;
                    break;
                }
            }
            if let Some(dir) = dir.filter(|_| !report.moved.is_empty()) {
                let back: Vec<PathBuf> = report.moved.iter().map(|(b, _)| b.clone()).collect();
                if let Err(e) = crate::move_history::forget(&dir, at, &back) {
                    eprintln!("noirview: move history not updated: {e:#}");
                }
            }
            let _ = tx.send(Event::Moved(report));
        });
    }
    /// The move history's window, or a note when there is none.
    fn show_move_history(&mut self) {
        self.open_move_history();
        if self.move_history.as_ref().is_some_and(Vec::is_empty) {
            self.move_history = None;
            self.notify(if self.lib.settings.move_history_keep == 0 {
                "Moves are not kept (Settings > Move & delete > Move history)"
            } else {
                "No moves kept yet"
            });
        }
    }
    fn open_move_history(&mut self) {
        self.move_history = Some(
            self.tag_queue_dir
                .as_deref()
                .map(crate::move_history::read)
                .unwrap_or_default(),
        );
    }
    /// The moves made, newest first: from where, to where, and each image's
    /// name before and after; the folders open from here.
    fn move_history_window(&mut self, ctx: &egui::Context) {
        let Some(records) = self.move_history.take() else {
            return;
        };
        let mut open = true;
        let mut go = None;
        let mut clear = false;
        let mut undo: Option<(i64, Vec<(PathBuf, PathBuf)>)> = None;
        let idle = !self.busy && !self.view_pending;
        let tail = self.lib.settings.path_tail_other;
        egui::Window::new("Move history")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(Vec2::new(680., 480.))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let keep = self.lib.settings.move_history_keep;
                if records.is_empty() {
                    ui.label(if keep == 0 {
                        "Moves are not kept (Settings > Move & delete > Move history)."
                    } else {
                        "No moves kept yet."
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "The newest moves, of at most {keep} images in all (Settings > Move & delete)."
                    ));
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(idle, egui::Button::new("Undo the last move").small())
                        .on_hover_text("Move the images of the newest move back where they were")
                        .clicked()
                    {
                        if let Some(r) = records.last() {
                            undo = Some((r.at, r.items.clone()));
                        }
                    }
                    if self.history_clear_ask {
                        ui.label("Clear the whole history?");
                        if ui.small_button("Clear").clicked() {
                            clear = true;
                        }
                        if ui.small_button("Keep").clicked() {
                            self.history_clear_ask = false;
                        }
                    } else if ui
                        .small_button("Clear…")
                        .on_hover_text("Forget every move kept (the images stay where they are)")
                        .clicked()
                    {
                        self.history_clear_ask = true;
                    }
                });
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        for (i, r) in records.iter().enumerate().rev() {
                            let when = chrono::DateTime::from_timestamp(r.at, 0)
                                .map(|t| {
                                    t.with_timezone(&chrono::Local)
                                        .format("%-d.%-m.%Y %H:%M:%S")
                                        .to_string()
                                })
                                .unwrap_or_default();
                            let (from, to) = r.folders();
                            let head = format!("{when} · {} image(s) to ", r.items.len());
                            let title: egui::WidgetText = match to.first() {
                                Some(dest) => {
                                    path_label(ui, &head, dest, false, &tail, None).into()
                                }
                                None => head.into(),
                            };
                            egui::CollapsingHeader::new(title)
                            .id_salt(("move_record", i, r.at))
                            .default_open(i + 1 == records.len())
                            .show(ui, |ui| {
                                let picked: Vec<(PathBuf, PathBuf)> = r
                                    .items
                                    .iter()
                                    .filter(|(_, b)| {
                                        self.history_picks.contains(&(r.at, b.clone()))
                                    })
                                    .cloned()
                                    .collect();
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(idle, egui::Button::new("Undo this move").small())
                                        .on_hover_text("Move all its images back where they were")
                                        .clicked()
                                    {
                                        undo = Some((r.at, r.items.clone()));
                                    }
                                    if ui
                                        .add_enabled(
                                            idle && !picked.is_empty(),
                                            egui::Button::new(format!(
                                                "Undo the ticked ({})",
                                                picked.len()
                                            ))
                                            .small(),
                                        )
                                        .on_hover_text("Move the ticked images back where they were")
                                        .clicked()
                                    {
                                        undo = Some((r.at, picked.clone()));
                                    }
                                });
                                for (label, folders) in [("From", &from), ("To", &to)] {
                                    for folder in folders {
                                        ui.horizontal(|ui| {
                                            ui.label(path_label(
                                                ui,
                                                &format!("{label}: "),
                                                folder,
                                                false,
                                                &tail,
                                                None,
                                            ));
                                            let first = r
                                                .items
                                                .iter()
                                                .map(|(a, b)| if label == "From" { a } else { b })
                                                .find(|p| p.parent() == Some(folder.as_path()))
                                                .cloned();
                                            if ui
                                                .small_button("Open")
                                                .on_hover_text("Open this folder in NoirView")
                                                .clicked()
                                            {
                                                go = Some((folder.clone(), first, false));
                                            }
                                            if ui.small_button("Copy path").clicked() {
                                                ui.ctx().copy_text(shown_path(folder));
                                            }
                                        });
                                    }
                                }
                                const SHOWN: usize = 300;
                                egui::Grid::new(("move_names", i, r.at))
                                    .striped(true)
                                    .min_col_width(0.)
                                    .show(
                                    ui,
                                    |ui| {
                                        let name = |p: &Path| {
                                            p.file_name()
                                                .unwrap_or_default()
                                                .to_string_lossy()
                                                .into_owned()
                                        };
                                        for (a, b) in r.items.iter().take(SHOWN) {
                                            let key = (r.at, b.clone());
                                            let mut on = self.history_picks.contains(&key);
                                            if ui
                                                .checkbox(&mut on, "")
                                                .on_hover_text("Tick for Undo the ticked")
                                                .changed()
                                            {
                                                if on {
                                                    self.history_picks.insert(key);
                                                } else {
                                                    self.history_picks.remove(&key);
                                                }
                                            }
                                            ui.label(name(a)).on_hover_text(shown_path(a));
                                            arrow_mark(ui);
                                            ui.label(name(b)).on_hover_text(shown_path(b));
                                            if ui
                                                .small_button("Show")
                                                .on_hover_text("Show the image where it is now")
                                                .clicked()
                                            {
                                                if let Some(folder) = b.parent() {
                                                    go = Some((
                                                        folder.to_path_buf(),
                                                        Some(b.clone()),
                                                        true,
                                                    ));
                                                }
                                            }
                                            ui.end_row();
                                        }
                                    },
                                );
                                if r.items.len() > SHOWN {
                                    ui.label(format!("…and {} more", r.items.len() - SHOWN));
                                }
                            });
                        }
                    });
            });
        if let Some((at, items)) = undo {
            self.history_picks.retain(|(t, _)| *t != at);
            self.move_history = Some(records);
            self.undo_moves(at, items);
        } else if clear {
            self.history_clear_ask = false;
            if let Some(dir) = &self.tag_queue_dir {
                if let Err(e) = crate::move_history::clear(dir) {
                    self.notify(format!("Move history not cleared: {e:#}"));
                }
            }
            self.history_picks.clear();
            self.move_history = None;
            self.notify("Move history cleared");
        } else if open {
            self.move_history = Some(records);
        } else {
            self.history_clear_ask = false;
            self.history_picks.clear();
        }
        if let Some((folder, image, show)) = go {
            self.history_go(folder, image, show);
        }
    }
    fn info_window(&mut self, ctx: &egui::Context) {
        if !self.info {
            return;
        }
        let mut open = true;
        let mut close = false;
        egui::Window::new("Image information")
            .title_bar(false)
            .open(&mut open)
            .default_width(400.)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Image information");
                    if self.hover.button(ui, "Close", false, true, false) {
                        close = true;
                    }
                });
                if let Some(p) = self.current.clone() {
                    let tail = self.lib.settings.path_tail_other;
                    ui.label(path_label(ui, "", &p, true, &tail, None));
                    if let Ok(m) = std::fs::metadata(&p) {
                        ui.label(format!("Size: {:.2} MiB", m.len() as f64 / 1048576.));
                        if let Ok(modified) = m.modified() {
                            let date: chrono::DateTime<chrono::Local> = modified.into();
                            ui.label(format!("Modified: {}", date.format("%Y-%m-%d %H:%M:%S")));
                        }
                    }
                    let key = self.images.key(p.clone(), false);
                    if let Some((_, dim)) = self.images.texture(&key) {
                        ui.label(format!("Dimensions (oriented): {} × {}", dim[0], dim[1]));
                    }
                    ui.label(format!(
                        "Format: {}",
                        p.extension()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_uppercase()
                    ));
                    let mut m = self.lib.photos.get(&p).cloned().unwrap_or_default();
                    ui.separator();
                    ui.label("Keywords");
                    ui.label(if m.tags.is_empty() {
                        "No keywords".into()
                    } else {
                        m.tags.iter().collect::<Vec<_>>().join(" · ")
                    });
                    let old = (m.favorite, m.elite);
                    ui.add_enabled_ui(!self.busy && !self.view_pending, |ui| {
                        self.hover.check(ui, &mut m.favorite, "Favorite");
                        self.hover.check(ui, &mut m.elite, "Elite");
                    });
                    if m.elite {
                        m.favorite = true;
                    }
                    if old != (m.favorite, m.elite) {
                        self.lib.photos.insert(p.clone(), m);
                        if self.filter.active() {
                            self.refresh_index_filter();
                        }
                        self.changed();
                    }
                    if self.hover.button(
                        ui,
                        "Edit image keywords",
                        false,
                        !self.busy && !self.view_pending,
                        false,
                    ) {
                        self.edit_keywords(p);
                    }
                }
            });
        self.info = open && !close;
    }
    fn help_window(&mut self, ctx: &egui::Context) {
        if !self.help {
            return;
        }
        let mut open = true;
        let mut close = false;
        egui::Window::new("Welcome to NoirView").title_bar(false).open(&mut open).default_width(460.).show(ctx,|ui|{ui.horizontal(|ui|{ui.heading("Your images, uninterrupted.");if self.hover.button(ui,"Close",false,true,false){close=true;}});
ui.label("Open a folder or drop an image into the window. Scroll to browse. Double-click the image for fullscreen.");
ui.separator();
ui.label("Move to the bottom activation edge to reveal the floating toolbar. Leave the edge and return to hide it.");
ui.label("Tags: + creates My tags. Additional includes image keywords with yellow borders. Tags wrap upward at the configured maximum width. Select words, then Save keywords. Lock keeps the panel visible across images.");
ui.label("Grid: click to mark images for deletion, or enable Tags to select images for batch tagging. Red-bordered images cannot receive tags.");
ui.label("Slideshow: the top edge pauses / resumes. Side edges and the mouse wheel still browse.");
ui.separator();for(action,key)in &self.lib.settings.shortcuts{ui.label(format!("{key:12}  {action}"));}ui.separator();
ui.label("Animated GIFs play in the single image view and in the big image from the grid; grid thumbnails show the first frame. AI upscaling requires a compatible model and ONNX Runtime supplied separately.");});
        self.help = open && !close;
    }
    fn keyboard(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.hover.pending = None;
            if self.recent_open {
                self.recent_open = false;
            } else if self.preview.is_some() {
                self.preview = None;
            } else if self.grid_viewer.is_some() {
                self.close_grid_viewer();
            } else if self.new_tag_open {
                self.new_tag_open = false;
                self.new_tag_focus = false;
                self.new_tag.clear();
            } else if self.keyword_loading.is_some() {
                self.keyword_loading = None;
            } else if self.keyword_editor.is_some() {
                self.keyword_editor = None;
            } else if self.dialog.is_some() {
                self.dialog = None;
            } else if self.settings {
                self.settings = false;
            } else if self.help {
                self.help = false;
            } else if self.info {
                self.info = false;
            } else if self.panel != Panel::None {
                self.panel = Panel::None;
            } else if self.bar && !self.bar_locked() {
                self.bar = false;
            } else if self.fullscreen {
                self.toggle_fullscreen(ctx);
            }
            return;
        }
        if ctx.wants_keyboard_input()
            || self.dialog.is_some()
            || self.new_tag_open
            || self.keyword_editor.is_some()
            || self.keyword_loading.is_some()
            || self.settings
        {
            return;
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z)) {
            self.request_restore();
            return;
        }
        let actions: Vec<_> = self
            .lib
            .settings
            .shortcuts
            .iter()
            .filter(|(_, key)| {
                egui::Key::from_name(key)
                    .map(|k| {
                        ctx.input(|i| i.key_pressed(k) && !i.modifiers.command && !i.modifiers.alt)
                    })
                    .unwrap_or(false)
            })
            .map(|(a, _)| a.clone())
            .collect();
        for action in actions {
            match action.as_str() {
                "next" => self.navigate(true),
                "previous" => self.navigate(false),
                "fullscreen" => self.toggle_fullscreen(ctx),
                "open" => self.pick("open"),
                "settings" => self.settings = true,
                "tags" => self.switch_panel(Panel::Tags),
                "thumbnails" => self.toggle_grid(),
                "delete" => {
                    let paths = if self.grid {
                        self.delete_selection.iter().cloned().collect()
                    } else {
                        self.current.iter().cloned().collect()
                    };
                    self.request_delete(paths);
                }
                "slideshow" => {
                    self.toggle_slideshow();
                }
                "info" => self.info = !self.info,
                "bar" => self.bar = !self.bar,
                _ => {}
            }
        }
    }
    /// Folder watcher upkeep, once per frame: take the watcher over from a
    /// background process, run the engine for the watched folders, keep the
    /// background configuration and the sign-in entry current.
    fn sync_watcher(&mut self, ctx: &egui::Context) {
        use crate::watch::{control, Handle, Setup};
        let Some(data) = self
            .store
            .as_ref()
            .filter(|_| self.persist_allowed)
            .and_then(|s| s.path.parent().map(Path::to_path_buf))
        else {
            return;
        };
        let Some(dir) = control::dir() else {
            return;
        };
        if !self.watch.requested {
            // Always: an older version's background process must let go of
            // its folder, and two writers must never share the caches.
            self.watch.requested = true;
            let (tx, ctx, dir) = (self.tx.clone(), ctx.clone(), dir.clone());
            let give_up = self.watch.give_up.clone();
            std::thread::spawn(move || {
                let mut lock = control::take_over(&dir, Duration::from_secs(15));
                if lock.is_none() {
                    // Shown as waiting; a background process may need longer
                    // to finish its work, another window keeps it until it
                    // closes: keep asking.
                    let _ = tx.send(Event::WatchOwner(None));
                    ctx.request_repaint();
                    while lock.is_none() {
                        if give_up.load(std::sync::atomic::Ordering::Relaxed) {
                            control::clear_stop(&dir);
                            return;
                        }
                        std::thread::sleep(Duration::from_secs(2));
                        lock = control::take_over(&dir, Duration::from_secs(3));
                    }
                }
                let _ = tx.send(Event::WatchOwner(lock));
                ctx.request_repaint();
            });
        }
        let s = &self.lib.settings;
        let enabled = s.watch_folders && !s.watched_folders.is_empty();
        let background = enabled && s.watch_background;
        let exe = std::env::current_exe().ok();
        if self.watch.autostart != Some(background) {
            self.watch.autostart = Some(background);
            if let Some(exe) = &exe {
                if let Err(e) = control::sync_autostart(exe, background) {
                    self.watch.error = Some(format!("{e:#}"));
                }
            }
        }
        let cache_root = thumbnail_cache_root(&self.cache_dir_in_use, Some(&data));
        let config = control::Config {
            version: env!("CARGO_PKG_VERSION").into(),
            exe: exe.clone().unwrap_or_default(),
            folders: s.watched_folders.clone(),
            settings: s.clone(),
            cache_root,
            keyword_db: Some(data.join("keyword-index.sqlite3")),
            state_db: data.join("watch-state.sqlite3"),
            background,
        };
        let bytes = serde_json::to_vec(&(
            &config.folders,
            config.background,
            &config.cache_root,
            s.watch_folders,
            s.thumbnail_cache_mb,
            s.watch_pace,
            s.thumbnail_side(),
            // The background process prepares first views by these too.
            (
                s.loading_mode,
                s.first_view_scope_key(),
                s.proxy_budget_mb(),
                s.proxy_keep_free_gb,
            ),
        ))
        .unwrap_or_default();
        if bytes != self.watch.config && self.watch.lock.is_some() {
            self.watch.config = bytes;
            if let Err(e) = control::write_config(&dir, &config) {
                self.watch.error = Some(format!("Watcher settings could not be saved: {e:#}"));
            }
        }
        let cache = self.images.disk_cache.clone();
        // Whether the journal would be used now (service installed later or
        // removed): checked every 30 s, the engine restarts on a change.
        if self
            .watch
            .journal_checked
            .is_none_or(|t| t.elapsed() > Duration::from_secs(30))
        {
            self.watch.journal_checked = Some(Instant::now());
            self.watch.journal = crate::watch::journal_wanted(&config.settings);
        }
        let journal = self.watch.journal && config.settings.watch_use_journal;
        let first_views = config.settings.first_views_for_all
            && config.settings.loading_mode == crate::model::LoadingMode::Aggressive;
        let first_view_key = first_views.then(|| config.settings.first_view_scope_key());
        // Images seen before need first views too: check every file once.
        let first_views_changed = self
            .watch
            .handle
            .as_ref()
            .is_some_and(|h| h.first_views != first_view_key && first_view_key.is_some());
        let current = self.watch.handle.as_ref().is_some_and(|h| {
            // Budgets change without a restart (the caches follow them).
            h.folders.len() == config.folders.len()
                && h.folders
                    .iter()
                    .zip(&config.folders)
                    .all(|(a, b)| a.same_place(b))
                && h.pace == config.settings.watch_pace
                && h.journal == journal
                && h.first_views == first_view_key
                && h.thumbnail_side == config.settings.thumbnail_side()
                && !h.finished()
                && self
                    .watch
                    .cache
                    .as_ref()
                    .is_some_and(|c| std::sync::Arc::ptr_eq(c, &cache))
        });
        let wanted = enabled && self.watch.lock.is_some() && !self.closing;
        if (!wanted || !current) && self.watch.handle.is_some() {
            let old = self.watch.handle.take().unwrap();
            std::thread::spawn(move || old.stop());
        }
        if wanted && self.watch.handle.is_none() {
            let setup = Setup {
                folders: config.folders.clone(),
                settings: config.settings.clone(),
                cache: cache.clone(),
                proxies: first_views.then(|| self.images.proxy_cache.clone()),
                keyword_db: config.keyword_db.clone(),
                state_db: config.state_db.clone(),
                owner: "NoirView",
                gate: self.images.background_gate(),
                stop_requested: std::sync::Arc::new(|| false),
            };
            let (source, warnings) = crate::watch::source_for(&config.folders, &config.settings);
            match Handle::start(setup, source) {
                Ok(handle) => {
                    handle.status.lock().unwrap().warnings.extend(warnings);
                    if first_views_changed {
                        handle.check_now();
                    }
                    self.watch.handle = Some(handle);
                    self.watch.cache = Some(cache);
                    self.watch.error = None;
                }
                Err(e) => {
                    // Not retried every frame; a settings change tries again.
                    self.lib.settings.watch_folders = false;
                    self.watch.error = Some(format!("Folder watcher could not start: {e:#}"));
                }
            }
        }
    }
    /// Asks Windows and the service for their state (in the background).
    fn usn_refresh(&mut self) {
        if self.usn.busy {
            return;
        }
        self.usn.busy = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let state = crate::usn::state();
            let version = match crate::usn::call(&crate::usn::protocol::Request::Hello) {
                // Another message protocol: shown as needing an update.
                Ok(crate::usn::protocol::Response::Hello { version, protocol }) => {
                    Some(if protocol == crate::usn::protocol::PROTOCOL {
                        version
                    } else {
                        format!("{version}, incompatible")
                    })
                }
                _ => None,
            };
            let _ = tx.send(Event::UsnStatus(state, version));
        });
    }
    /// Install / remove / test, reported in Settings when done.
    fn usn_action(&mut self, action: &'static str) {
        let Some(exe_dir) = self.store.as_ref().map(|s| s.exe_dir.clone()) else {
            return;
        };
        let volumes: Vec<String> = {
            let mut v: Vec<String> = self
                .lib
                .settings
                .watched_folders
                .iter()
                .filter_map(|f| crate::usn::protocol::volume_of(&f.path.to_string_lossy()))
                .collect();
            v.sort();
            v.dedup();
            if v.is_empty() {
                v.push("C:".into());
            }
            v
        };
        self.usn.busy = true;
        self.usn.message = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            use crate::usn::protocol::{Request, Response};
            let message = match action {
                "usn_install" => match crate::usn::install(&exe_dir) {
                    Ok(()) => "Service installed and started.".to_string(),
                    Err(e) => format!("{e:#}"),
                },
                "usn_remove" => match crate::usn::uninstall(&exe_dir) {
                    Ok(()) => "Service removed.".to_string(),
                    Err(e) => format!("{e:#}"),
                },
                _ => volumes
                    .iter()
                    .map(|volume| {
                        match crate::usn::call(&Request::Test {
                            volume: volume.clone(),
                        }) {
                            Ok(Response::Test {
                                journal,
                                records,
                                ms,
                            }) => format!(
                                "{volume} journal {} MiB: {records} records read in {ms} ms",
                                journal.max_size >> 20
                            ),
                            Ok(Response::Error { message }) => format!("{volume}: {message}"),
                            Ok(other) => format!("{volume}: unexpected answer {other:?}"),
                            Err(e) => format!("{volume}: {e:#}"),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            };
            let _ = tx.send(Event::UsnDone(message));
        });
    }
    /// The window drew with the chosen graphics backend: it works. If the
    /// last start with a chosen backend never got here, `main` used the
    /// automatic choice: say so and go back to it.
    fn check_backend(&mut self) {
        if self.backend_checked {
            return;
        }
        let Some(data) = self
            .store
            .as_ref()
            .and_then(|s| s.path.parent().map(Path::to_path_buf))
        else {
            return;
        };
        self.backend_checked = true;
        let _ = std::fs::remove_file(data.join("backend-trying"));
        // OpenGL started: the automatic choice may use it again.
        if self.gpu.contains("OpenGL") {
            let _ = std::fs::remove_file(data.join("opengl-unavailable"));
        }
        if let Ok(failed) = std::fs::read_to_string(data.join("backend-failed")) {
            let _ = std::fs::remove_file(data.join("backend-failed"));
            self.lib.settings.graphics_backend.clear();
            self.changed();
            self.notify(backend_failed_notice(&failed));
        }
    }
    /// Startup options that must be known before the window exists.
    fn sync_display_file(&mut self) {
        let low = self.lib.settings.low_latency_display;
        let backend = self.lib.settings.graphics_backend.clone();
        let remember = self.lib.settings.remember_window;
        let wanted = (low, backend.clone(), remember);
        if self.display_written.as_ref() == Some(&wanted) || !self.persist_allowed {
            return;
        }
        if let Some(data) = self.store.as_ref().and_then(|s| s.path.parent()) {
            self.display_written = Some(wanted);
            let display = crate::storage::Display {
                low_latency: low,
                backend,
                remember_window: remember,
            };
            let _ = crate::storage::write_display(data, &display);
        }
    }
    /// Closing: the background process takes over the watched folders.
    fn hand_watcher_to_background(&mut self) -> impl FnOnce() + Send + 'static {
        let handle = self.watch.handle.take();
        let lock = self.watch.lock.take();
        // A take-over still waiting stops asking the owner to stop.
        self.watch
            .give_up
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if lock.is_none() && self.watch.refused {
            if let Some(dir) = crate::watch::control::dir() {
                crate::watch::control::clear_stop(&dir);
            }
        }
        let s = &self.lib.settings;
        let start = s.watch_folders && s.watch_background && !s.watched_folders.is_empty();
        let exe = std::env::current_exe().ok();
        move || {
            if let Some(handle) = handle {
                handle.stop();
            }
            if let (Some(lock), Some(exe)) = (lock, exe) {
                drop(lock);
                if start {
                    if let Some(dir) = crate::watch::control::dir() {
                        crate::watch::control::log(
                            &dir,
                            "NoirView closed: starting the background watcher",
                        );
                    }
                    let _ = crate::watch::control::spawn_background(&exe);
                }
            }
        }
    }
    fn memory_tight(&self) -> bool {
        self.memory_guard.level >= crate::memory::Pressure::Tight
    }
    fn memory_critical(&self) -> bool {
        self.memory_guard.level == crate::memory::Pressure::Critical
    }
    /// The image budget for the chosen Memory use on this machine (Custom:
    /// the value set by hand).
    fn apply_memory_use(&mut self) {
        let s = &mut self.lib.settings;
        let choice = s.memory_use();
        s.cache_mb = crate::memory::image_budget_mb(choice, s.cache_mb, &self.machine);
    }
    /// Once a second: reads the machine's memory, sizes the image budget and
    /// sets how much of it may be used now (memory pressure).
    fn memory_check(&mut self) {
        let now = Instant::now();
        if self
            .memory_checked
            .is_some_and(|t| now.duration_since(t) < Duration::from_secs(1))
        {
            return;
        }
        self.memory_checked = Some(now);
        self.machine = self.memory_probe.read();
        self.apply_memory_use();
        let s = &self.lib.settings;
        let reading = crate::memory::Reading {
            process: crate::sysinfo::process_memory(),
            limit: crate::memory::process_limit(s.memory_use(), s.cache_mb, &self.machine),
            ram_total: self.machine.ram_total,
            ram_available: self.machine.ram_available,
            gpu_usage: self.machine.gpu.as_ref().and_then(|g| g.usage),
            gpu_budget: self.machine.gpu.as_ref().and_then(|g| g.budget),
        };
        if let Some(level) = self.memory_guard.update(reading, now) {
            use crate::memory::Pressure;
            match level {
                Pressure::Tight => self.notify(
                    "Memory is getting low: fewer images kept ready, background work paused",
                ),
                Pressure::Critical => self.notify(
                    "High memory use: only the image on screen is kept, background work paused",
                ),
                Pressure::Normal => {}
            }
            let summary = format!(
                "Memory {}: process {} of {}, RAM free {}, graphics card {}",
                level.label(),
                reading.process.map_or("-".into(), crate::memory::size),
                crate::memory::size(reading.limit),
                reading
                    .ram_available
                    .map_or("-".into(), crate::memory::size),
                match (reading.gpu_usage, reading.gpu_budget) {
                    (Some(u), Some(b)) =>
                        format!("{} of {}", crate::memory::size(u), crate::memory::size(b)),
                    _ => "-".into(),
                }
            );
            self.log_line(&summary);
        }
        self.images
            .set_pressure(self.memory_guard.level.budget_share());
    }
    /// Once a second: memory guard. Every five seconds, when enabled: one line in
    /// data/noirview.log (rotated at 4 MiB) for diagnosing slowdowns.
    fn health(&mut self) {
        let now = Instant::now();
        if now.duration_since(self.health_checked) < Duration::from_secs(1) {
            return;
        }
        self.health_checked = now;
        let memory = self.memory_guard.last.process;
        if !self.lib.settings.diagnostic_log
            || now.duration_since(self.health_logged) < Duration::from_secs(5)
        {
            return;
        }
        self.health_logged = now;
        let Some(path) = self
            .store
            .as_ref()
            .and_then(|s| s.path.parent())
            .map(|p| p.join("noirview.log"))
        else {
            return;
        };
        let page = match &self.grid_timer {
            Some((_, _, Some((took, prepared)))) => format!(
                "{} ms prepared {}",
                took.as_millis(),
                prepared.map_or("-".into(), |p| format!("{} ms", p.as_millis()))
            ),
            Some((_, started, None)) => format!("loading {} ms", started.elapsed().as_millis()),
            None => "-".into(),
        };
        let index = self.index_progress.as_ref().map_or("-".into(), |p| {
            format!("{}/{} read {}", p.done, p.total, p.read)
        });
        let thumbs = crate::decode_stats::take().unwrap_or_else(|| "-".into());
        let paint = paint_summary(&eframe::noirview_diag::take_paint_stats());
        let line = format!(
            "{} mem={}MiB textures={}MiB budget={}MiB grid={} page={} index={} memory_guard={} ram_free={} gpu={} prefetch=[ahead {} ({}) behind {} · {}] reads=[{}] thumbs=[{}] paint=[{}]\n",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            memory.map_or(0, |m| m / (1024 * 1024)),
            self.images.memory_mb(),
            self.lib.settings.cache_mb,
            self.grid,
            page,
            index,
            self.memory_guard.level.label(),
            self.machine
                .ram_available
                .map_or("-".into(), crate::memory::size),
            self.machine.gpu.as_ref().map_or("-".into(), |g| format!(
                "{}/{}",
                g.usage.map_or("-".into(), crate::memory::size),
                g.budget.map_or("-".into(), crate::memory::size)
            )),
            self.lib.settings.prefetch_ahead,
            if self.fast_browsing { "fast: previews" } else { "normal" },
            self.lib.settings.prefetch_behind,
            self.images.prefetch_summary(),
            crate::disk::take_read_stats(),
            thumbs,
            paint,
        );
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 4 * 1024 * 1024) {
            let _ = std::fs::rename(&path, path.with_extension("log.old"));
        }
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = file.write_all(line.as_bytes());
        }
    }
    /// Restart the background thumbnail pass when the image list or its
    /// settings change. Order: from the current page / image to the end, then
    /// the beginning.
    /// Why the background pass is waiting now, if it is.
    fn pregen_pause(&self) -> Option<&'static str> {
        if crate::pregen::quiet() {
            return None;
        }
        let s = &self.lib.settings;
        Some(if self.index_progress.is_some() {
            "keywords are being indexed"
        } else if self.memory_tight() {
            "memory is low"
        } else if !self.window_focused && !s.cache_when_unfocused {
            "the window is not active"
        } else {
            "you are using NoirView (it continues 2 s after the last input)"
        })
    }
    fn sync_pregen(&mut self) {
        let s = &self.lib.settings;
        let key = (
            self.visible.len(),
            self.visible.first(),
            self.visible.last(),
            s.loading_mode,
            // A pass that already covered the folder runs again for first views.
            s.first_view_scope_key(),
            // New thumbnails are made at the size set.
            s.thumbnail_side(),
        );
        // A cache size change restarts the pass only where it stopped short
        // (a full cache, first views not made), once the value has settled.
        let budgets = (
            s.thumbnail_cache_mb,
            s.proxy_budget_mb(),
            s.proxy_keep_free_gb,
        );
        if self.pregen_budgets != Some(budgets) {
            if self.pregen_budgets.is_some() {
                self.pregen_budget_changed = Some(Instant::now());
            }
            self.pregen_budgets = Some(budgets);
        }
        if self
            .pregen_budget_changed
            .is_some_and(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.pregen_budget_changed = None;
            let stopped_short = self
                .images
                .pregen_progress()
                .is_none_or(|p| p.full || p.first_views_missing > 0);
            if stopped_short {
                self.pregen_key = None;
            }
        } else if self.pregen_budget_changed.is_some() {
            self.tx
                .ctx
                .request_repaint_after(Duration::from_millis(250));
        }
        if self.pregen_key.as_ref() == Some(&key) {
            return;
        }
        self.pregen_key = Some(key);
        let start = if self.grid {
            self.grid_start
        } else {
            self.current
                .as_ref()
                .and_then(|p| self.visible.position_of_path(p))
                .unwrap_or(0)
        }
        .min(self.visible.len());
        // From the place shown on, then the images before it.
        let mut paths = self.visible.page(start, usize::MAX);
        paths.extend(self.visible.page(0, start));
        self.images.pregenerate(paths, &self.lib.settings);
    }
    /// A notice for images that could not be read since the last one (at
    /// most every 10 s, so a removed folder does not flood the screen).
    fn failure_notice(&mut self) {
        let serial = crate::failures::serial();
        if serial == self.failure_serial {
            return;
        }
        if self
            .failure_notice_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(10))
        {
            self.tx.ctx.request_repaint_after(Duration::from_secs(1));
            return;
        }
        self.failure_serial = serial;
        let (counts, _) = crate::failures::snapshot();
        let mut new = [0; 4];
        for (i, n) in counts.iter().enumerate() {
            new[i] = n.saturating_sub(self.failure_counts[i]);
        }
        self.failure_counts = counts;
        if self.lib.settings.notify_read_failures && new.iter().sum::<u64>() > 0 {
            self.failure_notice_at = Some(Instant::now());
            self.notify(format!(
                "Could not read {}. Details: Settings > Performance > Unreadable images.",
                crate::failures::describe(new)
            ));
        }
    }
    /// Full watched-folder shares and a low disk, asked one at a time.
    fn cache_alerts(&mut self) {
        // Write errors go to the diagnostic log with their reason.
        for (i, cache) in [
            self.images.disk_cache.clone(),
            self.images.proxy_cache.clone(),
        ]
        .into_iter()
        .enumerate()
        {
            let stats = cache.stats();
            if stats.errors > self.cache_errors_logged[i] {
                self.cache_errors_logged[i] = stats.errors;
                self.log_line(&format!(
                    "{} cache: {} write errors this session; last: {}",
                    ["thumbnail", "first-view"][i],
                    stats.errors,
                    stats.last_error.unwrap_or_default()
                ));
            }
        }
        for (cache, first_views) in [
            (self.images.disk_cache.clone(), false),
            (self.images.proxy_cache.clone(), true),
        ] {
            for alert in cache.take_alerts() {
                self.cache_alerts.push_back((alert, first_views));
            }
        }
        if self.dialog.is_none() {
            if let Some((alert, first_views)) = self.cache_alerts.pop_front() {
                self.dialog = Some(Dialog::CacheFull {
                    folder: alert.folder,
                    first_views,
                    percent: alert.percent,
                    budget: alert.budget,
                });
            }
        }
    }
    fn image_demand(&mut self, ctx: &egui::Context) -> HashSet<crate::imaging::Key> {
        self.failure_notice();
        if self.lib.settings.usn_autostart
            && !self.usn.auto_asked
            && self.startup.is_none()
            && cfg!(windows)
        {
            self.usn.auto_asked = true;
            self.usn_refresh();
        }
        self.cache_alerts();
        self.sync_history_limit();
        self.memory_check();
        self.images
            .configure(&self.lib.settings, ctx.input(|i| i.max_texture_side) as u32);
        self.sync_pregen();
        if self
            .grid_viewer
            .as_ref()
            .is_some_and(|p| !self.view_pending && self.visible.position_of_path(p).is_none())
        {
            self.close_grid_viewer();
        }
        let mut high = Vec::new();
        let mut low = Vec::new();
        if self.view_pending {
            if let Some(path) = &self.current {
                high.push(self.images.key(path.clone(), false));
            }
        } else if self.grid && self.grid_viewer.is_none() {
            let count = self.grid_count();
            if let Some(p) = &self.preview {
                high.push(self.images.key(p.clone(), false));
            }
            let (page, next) = self.page_paths();
            high.extend(page.into_iter().map(|p| self.images.key(p, true)));
            // Prepare the next page first, then the previous one, in the background.
            let next = next.iter().cloned();
            let previous = self.visible.page(
                self.grid_start.saturating_sub(count),
                self.grid_start.min(count),
            );
            low.extend(next.chain(previous).map(|p| self.images.key(p, true)));
        } else if let Some(path) = &self.current {
            let full = self.images.key(path.clone(), false);
            // Browsing fast: cached previews only; the full image is read when
            // browsing pauses (a hard disk cannot keep up with full images).
            let pause = Duration::from_millis(self.lib.settings.fast_browse_pause_ms);
            let fast = self.lib.settings.fast_browse_previews
                && !self.images.textures.contains_key(&full)
                && browsing_fast(
                    &self.recent_steps,
                    Instant::now(),
                    self.lib.settings.fast_browse_rate,
                    pause,
                );
            if fast {
                ctx.request_repaint_after(pause);
            }
            self.fast_browsing = fast;
            if (self.lib.settings.jpeg_preview || fast) && !self.images.textures.contains_key(&full)
            {
                let thumb = self.images.key(path.clone(), true);
                let aggressive =
                    self.lib.settings.loading_mode == crate::model::LoadingMode::Aggressive;
                // Aggressive: the preview may be a stored screen-sized proxy,
                // sharper than a grid tile already in memory.
                if self.images.textures.contains_key(&thumb) && !aggressive {
                    high.push(thumb);
                } else {
                    if self.images.textures.contains_key(&thumb) {
                        high.push(thumb);
                    }
                    high.push(self.images.preview_key(path.clone()));
                }
            }
            // The full image after its preview: a cached thumbnail is ready in
            // about a millisecond, a full decode can take a second on a hard disk.
            if !fast {
                high.push(full);
            }
            let order = if self.slideshow {
                self.lib.settings.slideshow_order
            } else {
                self.lib.settings.order
            };
            // Tight memory: only the nearest images ahead and behind.
            let (ahead, behind) = if self.memory_tight() {
                (
                    self.lib.settings.prefetch_ahead.min(2),
                    self.lib.settings.prefetch_behind.min(1),
                )
            } else {
                (
                    self.lib.settings.prefetch_ahead,
                    self.lib.settings.prefetch_behind,
                )
            };
            if fast {
                // Previews far ahead: small reads from the caches.
                let ahead = if ahead == 0 {
                    0
                } else {
                    self.lib.settings.fast_browse_ahead
                };
                let paths = self
                    .nav
                    .prefetch(&self.visible, Some(path), order, ahead, behind);
                low.extend(paths.into_iter().map(|p| self.images.preview_key(p)));
            } else {
                let paths = self
                    .nav
                    .prefetch(&self.visible, Some(path), order, ahead, behind);
                low.extend(paths.into_iter().map(|p| self.images.key(p, false)));
            }
        }
        if self.recent_open {
            let recent: Vec<PathBuf> = self.recent.iter().cloned().collect();
            high.extend(recent.into_iter().map(|p| self.images.key(p, true)));
        }
        self.health();
        if self.memory_critical() || self.grid_viewer.is_some() {
            // Safety guard: keep showing what is on screen, skip speculative work.
            low.clear();
        }
        self.images.plan(
            &high,
            &low,
            &self.lib.settings,
            ctx.input(|i| i.max_texture_side) as u32,
        );
        high.into_iter().collect()
    }
    fn edges(&mut self, ctx: &egui::Context) {
        // A locked toolbar is open in its view, also right after switching
        // views and at start.
        if self.bar_locked() {
            self.bar = true;
        }
        let now = Instant::now();
        let pos = ctx.pointer_hover_pos();
        let screen = ctx.screen_rect();
        let s = self.lib.settings.clone();
        let popup = ctx.memory(|m| m.any_popup_open());
        let magnifying = s.magnifier && ctx.input(|i| i.pointer.primary_down());
        let blocked = self.settings
            || self.dialog.is_some()
            || self.keyword_editor.is_some()
            || self.keyword_loading.is_some()
            || self.new_tag_open
            || self.busy
            || self.view_pending
            || self.help
            || self.info
            || popup;
        // In a window the pointer easily overshoots the bottom edge (no
        // screen edge stops it): leaving through the bottom strip also opens
        // the bar (but never closes it).
        let left_bottom = pos.is_none()
            && !self.fullscreen
            && !self.bar
            && self
                .last_pointer
                .is_some_and(|p| p.y >= screen.bottom() - s.bar_edge_px.max(BAR_EXIT_PX));
        if pos.is_some() {
            self.last_pointer = pos;
        }
        if pos.is_some_and(|p| p.y < screen.bottom() - s.bar_edge_px) {
            self.bar_edge_spent = false;
        }
        if self.bar_dwell.update(
            !blocked
                && !magnifying
                && !self.bar_edge_spent
                && (left_bottom
                    || pos
                        .map(|p| p.y >= screen.bottom() - s.bar_edge_px)
                        .unwrap_or(false)),
            Duration::from_millis(s.bar_delay_ms),
            now,
        ) && !(self.bar && self.bar_locked())
        {
            self.bar = !self.bar;
            self.bar_edge_spent = true;
        }
        // The edges work with the bar open too, but not while the pointer is
        // over the bar or another floating control (like the wheel).
        let over_ui = pos
            .and_then(|p| ctx.layer_id_at(p))
            .is_some_and(|layer| layer.order != egui::Order::Background);
        let side = !blocked && !magnifying && !over_ui && (s.edges || self.slideshow);
        // Large strips stay apart: each at most 45 % of the window.
        let width = if self.slideshow {
            s.slideshow_side_px
        } else {
            s.side_px
        }
        .min(screen.width() * EDGE_MAX_SHARE);
        let delay = Duration::from_millis(if self.slideshow {
            s.slideshow_side_ms
        } else {
            s.side_ms
        });
        if self.left_dwell.update(
            side && pos.map(|p| p.x <= screen.left() + width).unwrap_or(false),
            delay,
            now,
        ) {
            self.navigate(false);
        }
        if self.right_dwell.update(
            side && pos.map(|p| p.x >= screen.right() - width).unwrap_or(false),
            delay,
            now,
        ) {
            self.navigate(true);
        }
        let top_width = if self.slideshow {
            s.slideshow_top_px
        } else {
            s.top_px
        }
        .min(screen.height() * EDGE_MAX_SHARE);
        // The corners belong to the side strips only while those are on.
        let corner = if s.edges || self.slideshow { width } else { 0. };
        let top_delay = Duration::from_millis(if self.slideshow {
            s.slideshow_top_ms
        } else {
            s.top_ms
        });
        if self.top_dwell.update(
            !blocked
                && !magnifying
                && !over_ui
                && (self.slideshow || s.top_delete)
                && pos
                    .map(|p| {
                        p.y <= screen.top() + top_width
                            && p.x > screen.left() + corner
                            && p.x < screen.right() - corner
                    })
                    .unwrap_or(false),
            top_delay,
            now,
        ) {
            if self.slideshow {
                self.paused = !self.paused;
                self.last_slide = now;
            } else if let Some(p) = self
                .current
                .clone()
                .filter(|_| !self.grid && self.grid_viewer.is_none())
            {
                self.request_delete(vec![p]);
            }
        }
        let big = self.grid_viewer.is_some();
        let wheel_active = !blocked
            && (!big || self.big_browse())
            && (!self.grid || big || s.grid_wheel_pages || self.move_grid_all())
            && !self.visible.is_empty()
            && pos.and_then(|p| ctx.layer_id_at(p)).is_some_and(|layer| {
                // Also over the floating buttons: the wheel browses there.
                layer.order == egui::Order::Background
                    || layer.id == Id::new(("floating_move", self.move_area_revision))
                    || layer.id == Id::new(("floating_trash", self.delete_area_revision))
            });
        // The grid's own direction, if chosen: down for the next row / page.
        let grid_pages = self.grid && !big;
        self.wheel
            .set_up_next(s.wheel_up_next && !(grid_pages && s.grid_wheel_down_next));
        self.wheel.set_sideways(
            (grid_pages && s.grid_wheel_sideways).then_some(!s.grid_sideways_left_next),
        );
        let points_per_line = ctx.options(|options| options.line_scroll_speed);
        let steps = ctx.input(|input| {
            self.wheel
                .steps(&input.events, wheel_active, points_per_line)
        });
        let order = if self.slideshow {
            s.slideshow_order
        } else {
            s.order
        };
        // Random and Shuffle order can give a new image in both directions.
        let always_next = s.random_wheel_both
            && matches!(
                order,
                crate::model::Order::Random | crate::model::Order::Shuffle
            );
        for next in steps {
            if self.grid && !big {
                self.grid_page(next);
            } else {
                self.navigate(next || always_next);
            }
        }
        if self.wheel.has_pending() {
            ctx.request_repaint();
        }
        for (dwell, interval) in [
            (&self.bar_dwell, Duration::from_millis(s.bar_delay_ms)),
            (&self.left_dwell, delay),
            (&self.right_dwell, delay),
            (&self.top_dwell, top_delay),
        ] {
            if let Some(after) = dwell.timer(interval, now) {
                ctx.request_repaint_after(after);
            }
        }
        let suspended = self.paused || magnifying || blocked || self.grid;
        if self.slide_suspended && !suspended {
            self.last_slide = now;
        }
        self.slide_suspended = suspended;
        if self.slideshow && !suspended {
            let interval = crate::repaint::slide_interval(s.slideshow_secs);
            if now.saturating_duration_since(self.last_slide) >= interval {
                self.navigate(true);
            }
            ctx.request_repaint_after(crate::repaint::remaining(
                self.last_slide,
                interval,
                Instant::now(),
            ));
        }
        if blocked {
            self.last_slide = now;
        }
    }
}
fn color_controls(ui: &mut egui::Ui, h: &mut Hover, value: &mut [u8; 4], label: &str) {
    ui.push_id(label, |ui| {
        let id = ui.make_persistent_id("expanded");
        let mut open = ui.data_mut(|d| d.get_temp::<bool>(id).unwrap_or(false));
        ui.horizontal(|ui| {
            // A swatch with a colour picker, or the sliders.
            let mut color = Color32::from_rgba_unmultiplied(value[0], value[1], value[2], value[3]);
            let picker = egui::widgets::color_picker::color_edit_button_srgba(
                ui,
                &mut color,
                egui::widgets::color_picker::Alpha::OnlyBlend,
            );
            if picker.changed() {
                *value = color.to_srgba_unmultiplied();
            }
            if h.button(ui, label, open, true, false) {
                open = !open;
                ui.data_mut(|d| d.insert_temp(id, open));
            }
        });
        if open {
            for (i, name) in ["Red", "Green", "Blue", "Alpha"].iter().enumerate() {
                h.slider(ui, &mut value[i], 0..=255, name);
            }
        }
    });
}

fn order_controls(ui: &mut egui::Ui, h: &mut Hover, order: &mut Order, id: &str) {
    ui.push_id(id, |ui| {
        ui.horizontal_wrapped(|ui| {
            for mode in [Order::Sequential, Order::Random, Order::Shuffle] {
                if h.button(ui, mode.label(), *order == mode, true, false) {
                    *order = mode;
                }
            }
        });
    });
}
impl eframe::App for Viewer {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.frame_input = !raw.events.is_empty();
        if raw.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key { pressed: true, .. }
                    | egui::Event::PointerButton { pressed: true, .. }
                    | egui::Event::MouseWheel { .. }
            )
        }) {
            self.auto_first = None;
        }
        self.window_focused = raw.focused;
        // Unit tests drive these process-wide gates themselves.
        if !cfg!(test) {
            let s = &self.lib.settings;
            if !raw.events.is_empty() && !s.cache_while_active {
                crate::pregen::note_activity();
            }
            crate::pregen::set_blocked(
                (!raw.focused && !s.cache_when_unfocused)
                    || self.index_progress.is_some()
                    || self.memory_tight(),
            );
            crate::pregen::note_frame(
                !raw.events.is_empty(),
                raw.focused,
                self.index_progress.is_some() || self.memory_tight(),
                s.watch_while_active,
                s.watch_when_unfocused,
            );
        }
        if let Some(pos) = self.hover.pending.take() {
            // The click lands where the dwell finished, also when the pointer
            // kept moving (a quick pass over a control); a real press or
            // leaving the window cancels it.
            let cancelled = raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::PointerButton { .. } | egui::Event::PointerGone
                )
            });
            if !cancelled && self.hover.enabled {
                let now = raw.events.iter().rev().find_map(|e| match e {
                    egui::Event::PointerMoved(p) => Some(*p),
                    _ => None,
                });
                raw.events.push(egui::Event::PointerMoved(pos));
                for pressed in [true, false] {
                    raw.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: raw.modifiers,
                    });
                }
                if let Some(now) = now {
                    raw.events.push(egui::Event::PointerMoved(now));
                }
            }
        }
    }
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.parent_window.is_none() {
            use wgpu::rwh::{HasDisplayHandle as _, HasWindowHandle as _};
            if let (Ok(w), Ok(d)) = (frame.window_handle(), frame.display_handle()) {
                self.parent_window = Some(ParentWindow {
                    window: w.as_raw(),
                    display: d.as_raw(),
                });
            }
        }
        if std::env::var_os("NOIRVIEW_FRAME_TRACE").is_some() {
            eprintln!("noirview frame");
        }
        if self.startup_frame(ctx) {
            return;
        }
        self.rekey_selections();
        // After the window's size changes draw once more: the graphics
        // driver can show a frame of the old size (seen on Windows as a
        // transparent strip and clicks below the buttons).
        self.check_backend();
        let screen = ctx.screen_rect().size();
        if screen != self.last_screen {
            self.last_screen = screen;
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        self.retire.pump();
        self.poll(ctx);
        self.begin_open();
        if self.closing || self.close_allowed || self.restoring {
            // Freeze edits after the final snapshot and while a restore replaces state.
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
            });
            if ctx.input(|i| i.viewport().close_requested()) && !self.close_allowed {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            return;
        }
        self.poll_folder(ctx);
        self.sync_watcher(ctx);
        self.sync_display_file();
        self.queue_identity(ctx);
        self.poll_view(ctx);
        self.hover.begin(&self.lib.settings);
        self.keyboard(ctx);
        let dropped = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()));
        if let Some(p) = dropped {
            self.open(p);
        }
        self.music.configure(
            &self.lib.settings.music,
            self.lib.settings.music_shuffle,
            self.lib.settings.volume,
        );
        self.music.tick();
        if let Some(e) = self.music.error.take() {
            self.notify(e);
        }
        self.edges(ctx);
        let keep = self.image_demand(ctx);
        self.images.poll(ctx, &self.lib.settings, &keep);
        if let Some(w) = self.images.warning.take() {
            self.notify(w);
        }
        self.central(ctx);
        self.animation_player.end_frame();
        self.gesture_frame(ctx);
        self.toolbar(ctx);
        self.order_chooser(ctx);
        self.button_popups(ctx, false);
        self.prompt_window(ctx);
        self.grid_icon_bar(ctx);
        self.panels(ctx);
        self.tag_favorite_chooser(ctx);
        self.floating_delete(ctx);
        self.floating_move(ctx);
        self.floating_back(ctx);
        self.float_lock.end_frame();
        self.move_grid_frame(ctx);
        self.record_place();
        self.info_window(ctx);
        self.recent_window(ctx);
        self.move_history_window(ctx);
        self.help_window(ctx);
        self.hover.area = HoverArea::Settings;
        self.settings_window(ctx);
        if let Some(name) = self.pending_profile.take() {
            self.apply_profile(&name);
        }
        self.hover.area = HoverArea::General;
        self.dialogs(ctx);
        self.button_popups(ctx, true);
        self.window_diagnostics(ctx);
        // Toolbar/page/settings actions can change demand during UI construction.
        // Publish the whole batch atomically, with foreground before prefetch.
        self.image_demand(ctx);
        self.draw_save_note(ctx);
        self.draw_close_notice(ctx);
        if let Some((text, stoppable)) = self.busy_status(ctx) {
            egui::Area::new(Id::new("busy"))
                .anchor(egui::Align2::LEFT_BOTTOM, Vec2::new(20., -20.))
                .order(egui::Order::Tooltip)
                .show(ctx, |ui| {
                    // On a frame of its own: readable over any image.
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let paused = self
                                .move_control
                                .as_ref()
                                .is_some_and(|c| c.paused.load(Ordering::SeqCst));
                            if paused {
                                ui.add_space(4.);
                            } else {
                                ui.spinner();
                            }
                            ui.label(text);
                            if let Some(c) = self.move_control.clone() {
                                // Shows the images moved meanwhile.
                                ui.ctx().request_repaint_after(Duration::from_millis(200));
                                let size = ui.text_style_height(&egui::TextStyle::Body);
                                let (icon, hint) = if paused {
                                    (NoteIcon::Play, "Go on moving")
                                } else {
                                    (NoteIcon::Pause, "Pause the move (after the image being moved)")
                                };
                                if note_button(ui, size, icon).on_hover_text(hint).clicked() {
                                    c.paused.store(!paused, Ordering::SeqCst);
                                }
                                if note_button(ui, size, NoteIcon::Stop)
                                    .on_hover_text("Stop the move: the images not yet moved stay where they are")
                                    .clicked()
                                {
                                    c.stop.store(true, Ordering::SeqCst);
                                }
                            }
                            if stoppable
                                && self
                                    .hover
                                    .button(ui, "Stop indexing", false, !self.busy, false)
                            {
                                self.folders.cancel();
                                if self.loading {
                                    self.view_pending = false;
                                }
                                self.loading = false;
                                self.index_progress = None;
                            }
                        });
                    });
                });
        }
        if self
            .toast
            .as_ref()
            .map(|(_, t)| t.elapsed() >= crate::repaint::TOAST_LIFETIME)
            .unwrap_or(false)
        {
            self.toast = None;
        }
        self.draw_big_toast(ctx);
        self.draw_center_notice(ctx);
        self.draw_round_message(ctx);
        if let Some((message, _)) = self.toast.as_ref().filter(|_| !self.image_only()) {
            egui::Area::new(Id::new("toast"))
                .anchor(egui::Align2::CENTER_TOP, Vec2::new(0., 65.))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .corner_radius(12.)
                        .inner_margin(12.)
                        .show(ui, |ui| {
                            ui.set_max_width(700.);
                            ui.label(message);
                        });
                });
        }
        self.hover.finish(ctx);
        if self.image_seen != self.current {
            self.image_seen = self.current.clone();
            self.image_changed = Instant::now();
            self.recent_steps.push_back(self.image_changed);
            while self.recent_steps.len() > 16 {
                self.recent_steps.pop_front();
            }
        }
        if self.dirty
            && !self.restoring
            && !self.closing
            && crate::repaint::save_due(self.last_save, self.image_changed, Instant::now())
                .is_zero()
            && self.persist_allowed
        {
            if let Some(writer) = &mut self.writer {
                match writer.save(&mut self.lib) {
                    Ok(()) => self.dirty = false,
                    // Retried with the next save; nothing for the user to do.
                    Err(e) if e.is::<crate::state::WriterBusy>() => {
                        self.log_line(&format!("Save postponed: {e}"))
                    }
                    Err(e) => self.notify(format!("Cannot save settings: {e:#}")),
                }
            }
            self.last_save = Instant::now();
        }
        if !self.backup_busy
            && !self.busy
            && !self.view_pending
            && Instant::now() >= self.next_backup_attempt
        {
            if let Some(slot) = storage::due_slot(&self.lib, chrono::Local::now()) {
                if self.dialog.is_none() {
                    self.backup(Some(slot));
                }
            }
        }
        self.handle_close(ctx);
        let now = Instant::now();
        let suspended = self.paused
            || self.grid
            || self.settings
            || self.dialog.is_some()
            || self.keyword_editor.is_some()
            || self.keyword_loading.is_some()
            || self.new_tag_open
            || self.busy
            || self.view_pending
            || self.help
            || self.info
            || ctx.memory(|m| m.any_popup_open())
            || (self.lib.settings.magnifier && ctx.input(|i| i.pointer.primary_down()));
        if self.slide_suspended && !suspended {
            self.last_slide = now;
        }
        self.slide_suspended = suspended;
        if self.slideshow && !suspended {
            ctx.request_repaint_after(crate::repaint::remaining(
                self.last_slide,
                crate::repaint::slide_interval(self.lib.settings.slideshow_secs),
                now,
            ));
        }
        if self.dirty && self.persist_allowed && self.writer.is_some() {
            ctx.request_repaint_after(crate::repaint::save_due(
                self.last_save,
                self.image_changed,
                now,
            ));
        }
        if let Some((_, start)) = &self.toast {
            ctx.request_repaint_after(crate::repaint::remaining(
                *start,
                crate::repaint::TOAST_LIFETIME,
                now,
            ));
        }
        if self.music.playing {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if self.lib.settings.backup_schedule && self.lib.settings.backup_days.iter().any(|v| *v) {
            let mut delay = crate::repaint::next_minute(chrono::Local::now());
            if self.next_backup_attempt > now {
                delay = delay.min(self.next_backup_attempt.duration_since(now));
            }
            ctx.request_repaint_after(delay);
        }
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(writer) = self.writer.take() {
            writer.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_budget_estimate_uses_the_average_seen_so_far() {
        // 100 thumbnails of 50 KiB: 1000 MiB holds 20 480.
        assert_eq!(
            room_for(1000, ((100 * 50) << 10, 100), (0, 0), TYPICAL_THUMBNAIL),
            " · room for about 20 000"
        );
        // Too few of its own: the whole cache's average, then the typical size.
        assert_eq!(
            room_for(10, (5, 1), ((40 * 256) << 10, 40), 1),
            " · room for about 40"
        );
        assert_eq!(
            room_for(4096, (0, 0), (0, 0), 1 << 20),
            " · room for about 4 000"
        );
        assert_eq!(room_for(0, (0, 0), (0, 0), 1), "");
        assert_eq!(round_count(1_234_567), "1.2 million");
        assert_eq!(round_count(1234), "1 200");
        assert_eq!(round_count(987), "987");
    }
    use crossbeam_channel::bounded;
    fn viewer(ctx: &egui::Context) -> Viewer {
        let startup = Startup::with_reader(
            || Loaded {
                store: None,
                library: Ok(Library::default()),
            },
            || {},
        );
        let mut viewer = Viewer::bootstrap(ctx.clone(), "test GPU".into(), None, startup);
        viewer.startup = None;
        viewer
    }
    #[test]
    fn thumbnails_made_at_another_size_are_asked_about_and_made_again() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let dir = tempfile::tempdir().unwrap();
        v.images = crate::imaging::Images::new(ctx.clone(), Some(dir.path().join("cache")), 64);
        let photo = dir.path().join("photo.jpg");
        image::RgbImage::from_fn(1600, 1200, |x, y| {
            image::Rgb([(x / 7) as u8, (y / 5) as u8, 90])
        })
        .save(&photo)
        .unwrap();
        let cache = v.images.disk_cache.clone();
        crate::imaging::generate_thumbnail(&cache, &photo, &v.lib.settings);
        cache.wait_idle(Duration::from_secs(10)).unwrap();
        let side_of = |cache: &crate::thumbnail_cache::ThumbnailCache| {
            let token = cache
                .token(&photo, crate::thumbnail_cache::Kind::Thumbnail)
                .unwrap();
            cache
                .load(&token, |_| true)
                .unwrap()
                .map(|(p, _)| p.width())
        };
        assert_eq!(side_of(&cache), Some(512));
        let frame = |v: &mut Viewer| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| v.settings_window(ctx));
        };
        v.settings = true;
        frame(&mut v);
        assert_eq!(v.lib.settings.thumbnail_sizes_made, vec![512]);
        // A smaller size: the thumbnails made before are still 512 px.
        v.lib.settings.thumbnail_side = 256;
        frame(&mut v);
        assert_eq!(v.lib.settings.thumbnail_sizes_made, vec![512, 256]);
        assert_eq!(side_of(&cache), Some(512));
        // Made 256 px now (Settings' button).
        cache.remake(256);
        v.remake_followed = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        while !cache.remake_progress().unwrap().finished && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        frame(&mut v);
        assert_eq!(v.lib.settings.thumbnail_sizes_made, vec![256]);
        assert_eq!(side_of(&cache), Some(256));
        // Kept at another size: no question while it is set.
        v.lib.settings.thumbnail_side = 384;
        v.lib.settings.thumbnails_kept_at = 384;
        frame(&mut v);
        assert_eq!(v.lib.settings.thumbnail_sizes_made, vec![256, 384]);
        // Cancel puts the size back but what was made stays known.
        v.cancel_settings();
        assert_eq!(v.lib.settings.thumbnail_side, 512);
        assert_eq!(v.lib.settings.thumbnail_sizes_made, vec![256, 384]);
        frame(&mut v);
        assert_eq!(v.lib.settings.thumbnail_sizes_made, vec![256, 384, 512]);
    }
    #[test]
    fn thumbnails_can_be_made_again_in_the_open_folder_only() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let dir = tempfile::tempdir().unwrap();
        v.images = crate::imaging::Images::new(ctx.clone(), Some(dir.path().join("cache")), 64);
        let cache = v.images.disk_cache.clone();
        let make = |folder: &Path| {
            std::fs::create_dir_all(folder).unwrap();
            let photo = folder.join("photo.jpg");
            image::RgbImage::from_fn(1600, 1200, |x, y| {
                image::Rgb([(x / 7) as u8, (y / 5) as u8, 90])
            })
            .save(&photo)
            .unwrap();
            crate::imaging::generate_thumbnail(&cache, &photo, &v.lib.settings);
            photo
        };
        let open = make(&dir.path().join("Holiday"));
        let other = make(&dir.path().join("Other"));
        cache.wait_idle(Duration::from_secs(10)).unwrap();
        let side_of = |photo: &Path| {
            let token = cache
                .token(photo, crate::thumbnail_cache::Kind::Thumbnail)
                .unwrap();
            cache
                .load(&token, |_| true)
                .unwrap()
                .map(|(p, _)| p.width())
        };
        let frame = |v: &mut Viewer| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| v.settings_window(ctx));
        };
        v.folder = Some(dir.path().join("Holiday"));
        v.files = vec![open.clone()].into();
        assert_eq!(v.open_name(), "Holiday");
        v.settings = true;
        frame(&mut v);
        v.lib.settings.thumbnail_side = 256;
        frame(&mut v);
        assert_eq!(v.lib.settings.thumbnail_sizes_made, vec![512, 256]);

        v.remake_open_folder();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !cache.remake_progress().unwrap().finished && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let done = cache.remake_progress().unwrap();
        assert_eq!(done.only.as_deref(), Some("Holiday"));
        assert_eq!((done.examined, done.shrunk), (1, 1));
        frame(&mut v);
        assert_eq!(side_of(&open), Some(256));
        assert_eq!(side_of(&other), Some(512));
        // Other folders' are still 512 px: the question stays for them.
        assert_eq!(v.lib.settings.thumbnail_sizes_made, vec![512, 256]);
        assert_eq!(v.lib.settings.thumbnails_kept_at, 0);
        // Names for what else can be open.
        assert_eq!(open_name(None, true), "the watched folders open");
        assert_eq!(open_name(None, false), "the open list");
    }
    #[test]
    fn the_thumbnail_size_preview_is_made_of_what_is_on_screen() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.current = None;
        v.visible = Default::default();
        assert_eq!(v.preview_image(), None);
        let paths: Vec<PathBuf> = (0..30)
            .map(|i| PathBuf::from(format!("{i:02}.jpg")))
            .collect();
        v.visible = paths.clone().into();
        v.current = Some(paths[25].clone());
        // The image view: the image open.
        v.grid = false;
        assert_eq!(
            v.preview_image(),
            Some((paths[25].clone(), "the image open"))
        );
        // The grid: the first image of the page on screen.
        v.grid = true;
        v.lib.settings.grid_page_order = crate::model::Order::Sequential;
        v.grid_start = v.grid_count();
        assert_eq!(
            v.preview_image(),
            Some((paths[v.grid_count()].clone(), "first on the grid page"))
        );
    }
    #[test]
    fn the_grid_scrolls_on_with_in_order_pages_only() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        assert!(!v.move_grid_all());
        v.lib.settings.grid_scroll_on = true;
        v.lib.settings.grid_page_order = crate::model::Order::Sequential;
        assert!(v.move_grid_all());
        v.lib.settings.grid_scroll_row = true;
        assert!(v.grid_scroll_row());
        // Random pages have no next row.
        v.lib.settings.grid_page_order = crate::model::Order::Random;
        assert!(!v.move_grid_all());
    }
    #[test]
    fn closing_marking_clears_the_marks_and_restore_brings_them_back() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let (a, b, c) = (
            PathBuf::from("a.jpg"),
            PathBuf::from("b.jpg"),
            PathBuf::from("c.jpg"),
        );
        v.marking = true;
        v.marked = vec![a.clone(), b.clone()];
        v.stop_marking();
        assert!(!v.marking && v.marked.is_empty());
        assert_eq!(v.previous_marks, vec![a.clone(), b.clone()]);
        // New marks, then a restore: they are cleared first and can come back.
        v.marking = true;
        v.marked = vec![c.clone()];
        v.restore_marks();
        assert_eq!(v.marked, vec![a, b]);
        assert_eq!(v.previous_marks, vec![c]);
        assert!(v.marking);
    }
    #[test]
    fn turning_on_first_views_restarts_the_background_pass() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.sync_pregen();
        let before = v.pregen_key.clone();
        v.sync_pregen();
        assert_eq!(v.pregen_key, before);
        v.lib.settings.first_views_for_all = true;
        v.sync_pregen();
        assert_ne!(v.pregen_key, before);
        // A size change while the pass is not short of room changes nothing.
        let on = v.pregen_key.clone();
        v.lib.settings.proxy_cache_mb += 1024;
        v.sync_pregen();
        assert_eq!(v.pregen_key, on);
    }
    #[test]
    fn browsing_fast_needs_four_changes_a_second_and_no_pause() {
        let now = Instant::now();
        let pause = Duration::from_millis(150);
        let steps = |ms: &[u64]| -> std::collections::VecDeque<Instant> {
            ms.iter()
                .rev()
                .map(|m| now - Duration::from_millis(*m))
                .collect()
        };
        assert!(browsing_fast(&steps(&[50, 200, 400, 700]), now, 4, pause));
        // Paused for 150 ms or more: the full image may load.
        assert!(!browsing_fast(&steps(&[160, 400, 500, 700]), now, 4, pause));
        // Too few changes in the last second.
        assert!(!browsing_fast(
            &steps(&[50, 200, 1100, 1200]),
            now,
            4,
            pause
        ));
        assert!(!browsing_fast(&steps(&[]), now, 4, pause));
        // The settings: a higher rate and a longer pause.
        assert!(!browsing_fast(&steps(&[50, 200, 400, 700]), now, 6, pause));
        assert!(browsing_fast(
            &steps(&[160, 400, 500, 700]),
            now,
            4,
            Duration::from_millis(300)
        ));
    }
    #[test]
    fn view_timer_reports_a_first_view_only_when_one_was_shown() {
        let mut timer = ViewTimer {
            path: "a.png".into(),
            opened: Instant::now(),
            at_open: "in memory".into(),
            first: None,
            better: None,
            sharp: None,
        };
        assert_eq!(timer.summary(), None);
        timer.sharp = Some(Duration::from_millis(180));
        assert_eq!(
            timer.summary().unwrap(),
            "full detail after 180 ms, no first view needed [in memory]"
        );
        timer.first = Some((Duration::from_millis(35), 2560));
        assert_eq!(
            timer.summary().unwrap(),
            "First view 2560 px after 35 ms · full detail after 180 ms [in memory]"
        );
        assert!(timer.had_first_view());
        // The grid thumbnail first, then the stored first view, then detail.
        timer.first = None;
        timer.reduced(512);
        assert!(!timer.had_first_view());
        timer.reduced(2560);
        timer.reduced(512);
        assert!(timer.had_first_view());
        assert_eq!(timer.better.unwrap().1, 2560);
        let summary = timer.summary().unwrap();
        assert!(summary.starts_with("Preview 512 px after "));
        assert!(summary.contains(" · First view 2560 px after "));
        assert!(summary.ends_with(" · full detail after 180 ms [in memory]"));
    }
    #[test]
    fn real_watcher_state_worker_and_view_preserve_marks_after_external_rename() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("images");
        std::fs::create_dir(&root).unwrap();
        let old = root.join("old.jpg");
        let new = root.join("renamed.jpg");
        let copy = root.join("copy.jpg");
        std::fs::write(&old, include_bytes!("../tests/fixtures/iptc-keywords.jpg")).unwrap();
        let store = Store {
            path: dir.path().join("data/library.json"),
            exe_dir: dir.path().into(),
        };
        let mut lib = Library::default();
        lib.photos.entry(old.clone()).or_default().favorite = true;
        lib.photos.entry(old.clone()).or_default().elite = true;
        store.save(&lib).unwrap();
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.lib = store.load().unwrap();
        v.store = Some(store.clone());
        v.persist_allowed = true;
        let tx = v.tx.clone();
        v.writer = Some(StateWriter::new(store, move |n| {
            let _ = tx.send(Event::State(n));
        }));
        v.open(root);
        let pump = |v: &mut Viewer, check: &dyn Fn(&Viewer) -> bool| {
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                v.poll(&ctx);
                v.retire.pump();
                v.begin_open();
                v.poll_folder(&ctx);
                v.queue_identity(&ctx);
                v.poll_view(&ctx);
                if check(v) {
                    break;
                }
                assert!(Instant::now() < end, "identity/view pipeline stalled: pending={} inflight={} serial={:?}/{} photos={:?}",v.identity_pending,v.identity_inflight,v.identity_snapshot.as_ref().map(|s|s.serial),v.folders.identity_serial(),v.lib.photos);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        pump(&mut v, &|v| {
            v.last_index.is_some() && !v.identity_inflight && !v.view_pending
        });
        v.filter.favorite = true;
        v.rebuild();
        pump(&mut v, &|v| !v.view_pending);
        assert_eq!(v.visible.len(), 1);
        std::fs::rename(&old, &new).unwrap();
        std::fs::copy(&new, &copy).unwrap();
        pump(&mut v, &|v| {
            v.lib.photos.get(&new).is_some_and(|m| m.elite)
                && !v.view_pending
                && v.visible.as_slice().iter().any(|p| p == &new)
        });
        assert!(!v.lib.photos.contains_key(&old));
        assert!(!v.lib.photos.get(&copy).is_some_and(|m| m.favorite));
        assert_eq!(v.visible.len(), 1);
        v.writer.take().unwrap().shutdown();
    }
    #[test]
    fn chosen_cache_folder_gets_its_own_subfolder_and_falls_back_to_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        assert_eq!(
            thumbnail_cache_root(Path::new(""), Some(&data)),
            Some(data.join("thumbnails"))
        );
        let chosen = dir.path().join("elsewhere");
        let root = thumbnail_cache_root(&chosen, Some(&data)).unwrap();
        assert_eq!(root, chosen.join(CACHE_FOLDER));
        assert!(root.is_dir());
        // A location that cannot be created (a file is in the way) keeps the default.
        let blocked = dir.path().join("file");
        std::fs::write(&blocked, b"x").unwrap();
        assert_eq!(
            thumbnail_cache_root(&blocked, Some(&data)),
            Some(data.join("thumbnails"))
        );
        assert_eq!(thumbnail_cache_root(&blocked, None), None);
    }
    fn grid_frame(ctx: &egui::Context, v: &mut Viewer) {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| v.draw_grid(ui));
        });
    }
    fn pointer(ctx: &egui::Context, v: &mut Viewer, pos: Pos2, pressed: Option<bool>) {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
        let mut input = egui::RawInput {
            screen_rect: Some(area),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let _ = ctx.run(input, |ctx| v.grid_viewer_input(ctx, area));
    }
    #[test]
    fn grid_big_image_short_click_or_gesture_returns_and_hold_or_browse_does_not() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let (a, b) = (PathBuf::from("a.jpg"), PathBuf::from("b.jpg"));
        v.visible = vec![a.clone(), b.clone()].into();
        v.grid = true;
        v.grid_normal = true;
        v.open_grid_viewer(b.clone());
        assert_eq!(v.current.as_ref(), Some(&b));
        // No browsing while the big image is open.
        v.navigate(false);
        assert_eq!(v.current.as_ref(), Some(&b));
        // A long hold is the magnifier's: the view stays open.
        let p = Pos2::new(400., 300.);
        pointer(&ctx, &mut v, p, Some(true));
        std::thread::sleep(Duration::from_millis(v.lib.settings.grid_hold_ms + 50));
        pointer(&ctx, &mut v, p, Some(false));
        assert!(v.grid_viewer.is_some());
        // A short click returns to the grid.
        pointer(&ctx, &mut v, p, Some(true));
        pointer(&ctx, &mut v, p, Some(false));
        assert!(v.grid_viewer.is_none());
        // A left drag is not a click: the view stays open.
        v.open_grid_viewer(b.clone());
        pointer(&ctx, &mut v, Pos2::new(100., 300.), Some(true));
        pointer(&ctx, &mut v, Pos2::new(300., 310.), Some(false));
        assert!(v.grid_viewer.is_some());
    }
    fn right(ctx: &egui::Context, v: &mut Viewer, pos: Pos2, pressed: Option<bool>) {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let _ = ctx.run(input, |ctx| v.gesture_frame(ctx));
    }
    fn right_drag(ctx: &egui::Context, v: &mut Viewer, from: Pos2, to: Pos2) {
        right(ctx, v, from, Some(true));
        right(ctx, v, from.lerp(to, 0.5), None);
        right(ctx, v, to, None);
        right(ctx, v, to, Some(false));
        right(ctx, v, to, None);
    }
    #[test]
    fn right_button_gesture_closes_views_or_opens_a_tile_and_a_click_does_not() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let (a, b) = (PathBuf::from("a.jpg"), PathBuf::from("b.jpg"));
        v.visible = vec![a.clone(), b.clone()].into();
        v.grid = true;
        v.lib.settings.gestures = true;
        v.open_grid_viewer(b.clone());
        // Short right click: the context menu's, no gesture.
        right(&ctx, &mut v, Pos2::new(100., 100.), Some(true));
        right(&ctx, &mut v, Pos2::new(101., 100.), Some(false));
        right(&ctx, &mut v, Pos2::new(101., 100.), None);
        assert!(v.grid_viewer.is_some());
        // Wrong direction does nothing; the configured one closes.
        right_drag(&ctx, &mut v, Pos2::new(400., 300.), Pos2::new(200., 300.));
        assert!(v.grid_viewer.is_some());
        right_drag(&ctx, &mut v, Pos2::new(200., 300.), Pos2::new(400., 310.));
        assert!(v.grid_viewer.is_none());
        // The hover preview closes first.
        v.preview = Some(a.clone());
        right_drag(&ctx, &mut v, Pos2::new(200., 300.), Pos2::new(400., 310.));
        assert!(v.preview.is_none());
        // Over a tile, with the option on, it opens that image big.
        v.grid_tiles = vec![(
            Rect::from_min_size(Pos2::new(150., 250.), Vec2::new(100., 100.)),
            a.clone(),
        )];
        right_drag(&ctx, &mut v, Pos2::new(200., 300.), Pos2::new(400., 310.));
        assert!(v.grid_viewer.is_none());
        v.lib.settings.gesture_opens_tile = true;
        right_drag(&ctx, &mut v, Pos2::new(200., 300.), Pos2::new(400., 310.));
        assert_eq!(v.grid_viewer.as_ref(), Some(&a));
        // Gestures off: nothing happens.
        v.close_grid_viewer();
        v.lib.settings.gestures = false;
        right_drag(&ctx, &mut v, Pos2::new(200., 300.), Pos2::new(400., 310.));
        assert!(v.grid_viewer.is_none());
    }
    #[test]
    fn normal_mode_keeps_or_clears_the_selection_and_it_can_be_remembered() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let a = PathBuf::from("a.jpg");
        v.visible = vec![a.clone()].into();
        v.grid = true;
        v.delete_selection.insert(a.clone());
        v.toggle_grid_normal();
        assert!(
            v.grid_normal && v.delete_selection.contains(&a),
            "kept by default"
        );
        v.toggle_grid_normal();
        v.lib.settings.normal_keeps_selection = false;
        v.toggle_grid_normal();
        assert!(v.delete_selection.is_empty());
        assert_eq!(
            v.last_selection
                .as_ref()
                .map(|s| s.0.iter().cloned().collect()),
            Some(HashSet::from([a.clone()]))
        );
    }
    #[test]
    fn big_message_box_uses_the_set_size_within_the_window() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let rect = |ctx: &egui::Context, v: &mut Viewer| {
            v.big_toast = Some(("Selection cleared".into(), Instant::now()));
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 800.))),
                ..Default::default()
            };
            for _ in 0..2 {
                let _ = ctx.run(input.clone(), |ctx| v.draw_big_toast(ctx));
            }
            ctx.memory(|m| m.area_rect(Id::new("big_toast"))).unwrap()
        };
        v.lib.settings.selection_toast_width = 700.;
        v.lib.settings.selection_toast_height = 200.;
        let r = rect(&ctx, &mut v);
        // Within the frame's stroke width.
        assert!(
            (r.width() - 700.).abs() < 4. && (r.height() - 200.).abs() < 4.,
            "{r:?}"
        );
        assert!((r.center().x - 600.).abs() < 2. && (r.center().y - 400.).abs() < 2.);
        v.lib.settings.selection_toast_width = 1600.;
        let r = rect(&ctx, &mut v);
        assert!(r.width() <= 1160. + 4., "{r:?}");
    }
    #[test]
    fn normal_mode_keeps_the_tag_selection_and_resumes_tag_mode() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let (a, b) = (PathBuf::from("a.jpg"), PathBuf::from("b.jpg"));
        v.visible = vec![a.clone(), b.clone()].into();
        v.grid = true;
        v.tag_mode = true;
        v.panel = Panel::Tags;
        v.tag_selection.insert(a.clone());
        v.delete_selection.insert(b.clone());
        v.toggle_grid_normal();
        assert!(v.grid_normal && !v.tag_mode && v.panel != Panel::Tags);
        // A frame with the palette closed must not drop the kept selection.
        grid_frame(&ctx, &mut v);
        assert!(v.tag_selection.contains(&a) && v.delete_selection.contains(&b));
        v.toggle_grid_normal();
        assert!(!v.grid_normal && v.tag_mode && v.panel == Panel::Tags);
        grid_frame(&ctx, &mut v);
        assert!(v.tag_selection.contains(&a));
        // Setting off: both cleared, and Restore selection has them.
        v.lib.settings.normal_keeps_selection = false;
        v.toggle_grid_normal();
        grid_frame(&ctx, &mut v);
        assert!(v.tag_selection.is_empty() && v.delete_selection.is_empty());
        let (trash, tags) = v.last_selection.clone().unwrap();
        assert_eq!(trash, HashSet::from([b.clone()]));
        assert_eq!(tags, HashSet::from([a.clone()]));
        v.toggle_grid_normal();
        assert!(!v.tag_mode);
    }
    #[test]
    fn preview_closes_from_enabled_strips_or_a_left_click() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let a = PathBuf::from("a.jpg");
        v.visible = vec![a.clone()].into();
        v.grid = true;
        v.lib.settings.preview_close_ms = 0;
        let frame = |ctx: &egui::Context, v: &mut Viewer, pos: Pos2, click: bool| {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(pos));
            if click {
                for pressed in [true, false] {
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    });
                }
            }
            let area = Rect::from_min_size(Pos2::new(50., 50.), Vec2::new(700., 500.));
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| v.grid_overlays(ui, area, None));
            });
        };
        // Left strip off by default: resting there keeps the preview.
        v.preview = Some(a.clone());
        frame(&ctx, &mut v, Pos2::new(5., 300.), false);
        frame(&ctx, &mut v, Pos2::new(5., 300.), false);
        assert!(v.preview.is_some());
        v.lib.settings.preview_close_left = true;
        frame(&ctx, &mut v, Pos2::new(5., 300.), false);
        frame(&ctx, &mut v, Pos2::new(5., 300.), false);
        assert!(v.preview.is_none());
        // Right strip and the top strip together; a click only when enabled.
        v.preview = Some(a.clone());
        frame(&ctx, &mut v, Pos2::new(400., 300.), true);
        assert!(v.preview.is_some());
        v.lib.settings.preview_close_click = true;
        frame(&ctx, &mut v, Pos2::new(400., 300.), true);
        assert!(v.preview.is_none());
        v.preview = Some(a.clone());
        v.lib.settings.preview_close_right = true;
        frame(&ctx, &mut v, Pos2::new(795., 300.), false);
        frame(&ctx, &mut v, Pos2::new(795., 300.), false);
        assert!(v.preview.is_none());
    }
    #[test]
    fn select_all_buttons_replace_the_selection() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let all: Vec<PathBuf> = (0..5).map(|n| PathBuf::from(format!("{n}"))).collect();
        v.active_selection().clear();
        v.select_paths(all.clone());
        assert_eq!(v.delete_selection.len(), 5);
        // "view" after "folder": only the page remains selected.
        v.active_selection().clear();
        v.select_paths(all[..2].to_vec());
        assert_eq!(
            v.delete_selection,
            all[..2].iter().cloned().collect::<HashSet<_>>()
        );
    }
    #[test]
    fn select_all_marks_every_shown_image_and_tags_skip_those_to_delete() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let paths: Vec<PathBuf> = (0..6).map(|n| PathBuf::from(format!("{n}.jpg"))).collect();
        let files: crate::model::Files = paths.clone().into();
        // Shown: every other image, in reverse.
        let mut visible = crate::model::VisibleFiles::over(files.clone());
        for i in [4, 2, 0] {
            visible.push(i);
        }
        v.files = files;
        v.visible = visible;
        v.rekey_selections();
        v.select_all_shown();
        let shown = HashSet::from([paths[0].clone(), paths[2].clone(), paths[4].clone()]);
        assert_eq!(v.delete_selection, shown);
        // Tags: the images to delete are left out.
        v.delete_selection.clear();
        v.delete_selection.insert(paths[2].clone());
        v.tag_mode = true;
        v.select_all_shown();
        assert_eq!(
            v.tag_selection,
            HashSet::from([paths[0].clone(), paths[4].clone()])
        );
        // A selection over another list (not yet moved) gives the same.
        v.tag_selection = crate::model::Selection::default();
        v.delete_selection = [paths[2].clone()].into_iter().collect();
        v.select_all_shown();
        assert_eq!(
            v.tag_selection,
            HashSet::from([paths[0].clone(), paths[4].clone()])
        );
    }
    #[test]
    fn the_scrolling_grid_keeps_deleted_tiles_marked_until_it_scrolls() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let paths: Vec<PathBuf> = (0..12)
            .map(|n| PathBuf::from(format!("{n:02}.jpg")))
            .collect();
        v.visible = paths.clone().into();
        v.files = paths.clone().into();
        v.grid = true;
        v.lib.settings.grid_scroll_on = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 3;
        v.grid_columns = 3;
        v.grid_row_height = 100.;
        assert!(v.move_grid_all());
        v.remove_from_view(std::slice::from_ref(&paths[1]));
        let g = v.grid_ghosts.as_ref().expect("marked like a page");
        assert!(g.deleted.contains(&paths[1]) && g.start == v.grid_start);
        // Scrolling on: the list goes on without them.
        v.visible = paths
            .iter()
            .filter(|p| *p != &paths[1])
            .cloned()
            .collect::<Vec<_>>()
            .into();
        v.grid_page(true);
        assert!(v.grid_ghosts.is_none());
        assert_eq!(v.grid_start, 3);
        // A row at a time: the marked tile stays until its row leaves.
        v.lib.settings.grid_scroll_row = true;
        v.lib.settings.thumbnail_count = 6;
        v.grid_start = 0;
        v.visible = paths.clone().into();
        v.remove_from_view(std::slice::from_ref(&paths[4]));
        v.visible = paths
            .iter()
            .filter(|p| *p != &paths[4])
            .cloned()
            .collect::<Vec<_>>()
            .into();
        v.grid_page(true);
        let g = v.grid_ghosts.as_ref().expect("its row is still on screen");
        assert_eq!(v.grid_start, 3);
        assert_eq!(g.page[..3], paths[3..6]);
        assert!(g.deleted.contains(&paths[4]));
        // The next row follows the last image still in the list (06, 07, 08).
        assert_eq!(g.page[3..], paths[6..9]);
        v.grid_page(true);
        let g = v.grid_ghosts.as_ref().expect("sliding out");
        assert!(g.above[3..6] == paths[3..6] && g.deleted.contains(&paths[4]));
        // Its row has left the screen: the rows stay as laid out at the
        // deletion (06 07 08 / 09 10 11), no row comes back or moves.
        v.move_grid_scroll = 0.;
        v.settle_ghosts();
        let g = v.grid_ghosts.as_ref().expect("rows kept");
        assert_eq!(v.grid_start, 6);
        assert_eq!(g.page, paths[6..12]);
        // Left another way (the bar, keys): given up.
        v.grid_start = 0;
        v.settle_ghosts();
        assert!(v.grid_ghosts.is_none());
        v.grid_start = 3;
        // A page of 10 shown as 3 full rows of 4: the last tiles on screen
        // are marked too.
        let mut w = viewer(&ctx);
        let many: Vec<PathBuf> = (0..20)
            .map(|n| PathBuf::from(format!("{n:02}.jpg")))
            .collect();
        w.visible = many.clone().into();
        w.grid = true;
        w.lib.settings.grid_scroll_on = true;
        w.lib.settings.grid_round_full = false;
        w.lib.settings.thumbnail_count = 10;
        w.grid_columns = 4;
        w.grid_rows = 3;
        w.remove_from_view(&[many[1].clone(), many[11].clone()]);
        let g = w.grid_ghosts.as_ref().unwrap();
        assert_eq!(g.page, many[..12].to_vec());
        assert!(g.deleted.contains(&many[11]) && g.deleted.contains(&many[1]));
        // Near the end, a short last row: 4 rows of 3 show 03..13 (11).
        let paths: Vec<PathBuf> = (0..14)
            .map(|n| PathBuf::from(format!("{n:02}.jpg")))
            .collect();
        v.lib.settings.thumbnail_count = 12;
        v.visible = paths.clone().into();
        v.grid_start = 3;
        v.move_grid_scroll = 0.;
        v.remove_from_view(std::slice::from_ref(&paths[7]));
        let rest: Vec<PathBuf> = paths.iter().filter(|p| *p != &paths[7]).cloned().collect();
        v.visible = rest.clone().into();
        assert_eq!(v.grid_ghosts.as_ref().unwrap().page.len(), 11);
        // Next at the end: the list now ends earlier; the page does not go back.
        v.grid_page(true);
        assert_eq!(v.grid_start, 3);
        assert!(v.grid_ghosts.is_some());
        // Up a row: only the short row (12, 13) leaves; 11 stays.
        v.grid_page(false);
        let g = v.grid_ghosts.as_ref().unwrap();
        assert_eq!(v.grid_start, 0);
        assert_eq!(g.page[..3], paths[0..3]);
        assert_eq!(g.page[3..], paths[3..12]);
        assert_eq!(g.below, paths[12..14]);
    }
    #[test]
    fn a_short_list_on_one_page_keeps_its_marked_page_after_deletions() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let paths: Vec<PathBuf> = (0..11)
            .map(|n| PathBuf::from(format!("{n:02}.jpg")))
            .collect();
        v.visible = paths.clone().into();
        v.files = paths.clone().into();
        v.grid = true;
        v.lib.settings.grid_round_full = true;
        v.lib.settings.thumbnail_count = 12;
        // Rounded to the list: one page of 11.
        assert_eq!(v.grid_count(), 11);
        v.remove_from_view(std::slice::from_ref(&paths[4]));
        let without = |gone: &[usize]| -> VisibleFiles {
            paths
                .iter()
                .enumerate()
                .filter(|(i, _)| !gone.contains(i))
                .map(|(_, p)| p.clone())
                .collect::<Vec<_>>()
                .into()
        };
        v.visible = without(&[4]);
        // The page would shrink to 10: the marked page keeps 11.
        assert_eq!(v.grid_count(), 10);
        assert_eq!(v.shown_count(), 11);
        // A second deletion keeps the first mark.
        v.remove_from_view(std::slice::from_ref(&paths[7]));
        v.visible = without(&[4, 7]);
        let g = v.grid_ghosts.as_ref().unwrap();
        assert!(g.deleted.contains(&paths[4]) && g.deleted.contains(&paths[7]));
        assert_eq!(g.page, paths);
        assert_eq!(v.shown_count(), 11);
    }
    #[test]
    fn the_marked_page_stays_when_a_deletion_ends_the_rounding_to_a_full_grid() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.grid_area = Some(crate::grid_layout::Area {
            width: 1904.,
            height: 980.,
            gap: 12.,
            caption: 36.,
        });
        v.grid = true;
        v.lib.settings.grid_round_full = true;
        // A setting that is not a full grid, rounded up to one only while
        // the list has enough images for it.
        let area = v.grid_area.unwrap();
        let setting = (13..60)
            .find(|n| !crate::grid_layout::is_full(*n, area))
            .unwrap();
        let full = crate::grid_layout::round_up(setting, usize::MAX, area);
        v.lib.settings.thumbnail_count = setting;
        let paths: Vec<PathBuf> = (0..full)
            .map(|n| PathBuf::from(format!("{n:03}.jpg")))
            .collect();
        v.visible = paths.clone().into();
        assert_eq!(v.grid_count(), full);
        let gone = [paths[4].clone(), paths[6].clone(), paths[11].clone()];
        v.freeze_grid_page(&gone);
        // The folder watcher reports the first one before the deletion ends:
        // the list no longer fills the full grid.
        v.visible = paths
            .iter()
            .filter(|p| *p != &gone[0])
            .cloned()
            .collect::<Vec<_>>()
            .into();
        assert_ne!(v.grid_count(), full);
        assert_eq!(v.shown_count(), full);
        v.remove_from_view(&gone);
        let g = v.grid_ghosts.as_ref().unwrap();
        assert_eq!(g.page, paths);
        assert_eq!(g.deleted, gone.iter().cloned().collect());
        // The scrolling grid, a row at a time: the kept page is not given up
        // while the deletion runs (nothing is marked yet).
        v.grid_ghosts = None;
        v.lib.settings.grid_scroll_on = true;
        v.lib.settings.grid_scroll_row = true;
        v.visible = paths.clone().into();
        v.freeze_grid_page(&gone);
        v.visible = paths
            .iter()
            .filter(|p| *p != &gone[0])
            .cloned()
            .collect::<Vec<_>>()
            .into();
        v.move_grid_scroll = 0.;
        v.settle_ghosts();
        assert!(v.grid_ghosts.is_some(), "kept while the deletion runs");
        v.remove_from_view(&gone);
        let g = v.grid_ghosts.as_ref().unwrap();
        assert_eq!(g.deleted, gone.iter().cloned().collect());
        assert!(g.page.contains(&gone[0]));
    }
    #[test]
    fn deleted_tiles_stay_until_the_page_changes_and_next_page_skips_nothing() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let paths: Vec<PathBuf> = (0..6).map(|n| PathBuf::from(format!("{n}.jpg"))).collect();
        v.visible = paths.clone().into();
        v.files = paths.clone().into();
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 3;
        v.remove_from_view(std::slice::from_ref(&paths[1]));
        let g = v.grid_ghosts.as_ref().unwrap();
        assert_eq!(g.page, paths[..3].to_vec());
        assert!(g.deleted.contains(&paths[1]));
        // After the deletion the list is 0,2,3,4,5; page one showed 0,(1),2.
        v.visible = vec![
            paths[0].clone(),
            paths[2].clone(),
            paths[3].clone(),
            paths[4].clone(),
            paths[5].clone(),
        ]
        .into();
        v.grid_page(true);
        assert!(v.grid_ghosts.is_none());
        assert_eq!(v.visible.as_slice()[v.grid_start], paths[3]);
    }
    #[test]
    fn select_all_respects_the_active_mode_and_deletion_marks() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let (a, b, c) = (PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c"));
        v.delete_selection.insert(a.clone());
        v.tag_mode = true;
        v.select_paths(vec![a.clone(), b.clone(), c.clone()]);
        assert_eq!(v.tag_selection, HashSet::from([b.clone(), c.clone()]));
        v.tag_mode = false;
        v.select_paths(vec![b.clone()]);
        assert_eq!(v.delete_selection, HashSet::from([a, b.clone()]));
        v.active_selection().clear();
        assert!(v.delete_selection.is_empty());
        // Move on: Select all chooses images to move (not for the Recycle
        // Bin), leaving out those marked for it.
        v.delete_selection.insert(PathBuf::from("a"));
        v.move_mode = true;
        v.select_paths(vec![PathBuf::from("a"), b.clone(), c.clone()]);
        assert_eq!(v.move_selection, HashSet::from([b, c]));
        assert_eq!(v.delete_selection.len(), 1);
        v.active_selection().clear();
        assert!(v.move_selection.is_empty() && v.delete_selection.len() == 1);
    }
    #[test]
    fn saving_keywords_shows_its_own_progress_and_short_rereads_show_nothing() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let reread = Progress {
            done: 0,
            total: 1,
            ..Default::default()
        };
        // A just written file read again: no note while it is short.
        v.index_progress = Some(reread);
        v.index_since = Instant::now();
        assert_eq!(v.busy_status(&ctx), None);
        v.index_since = Instant::now() - Duration::from_secs(1);
        assert_eq!(
            v.busy_status(&ctx),
            Some(("Indexing keywords… 0 / 1 · 0 cached".to_owned(), true))
        );
        // Saving: its own count, not the re-reads it causes.
        v.tag_saving = Some((0, 1000));
        v.tag_control.processed.store(250, Ordering::SeqCst);
        v.tx.send(Event::TagProgress).unwrap();
        v.poll(&ctx);
        assert_eq!(v.busy_status(&ctx), None, "the save's own note instead");
        assert_eq!(
            v.save_note_text().as_deref(),
            Some("Saving keywords 250 / 1000…")
        );
        // Queued saves count together: the first job of 600 is done, the
        // next one goes on from there.
        let done = |n: usize| {
            (0..n)
                .map(|i| (PathBuf::from(format!("{i}.jpg")), Ok(BTreeSet::new())))
                .collect::<Vec<_>>()
        };
        v.tx.send(Event::Tagged(done(600))).unwrap();
        v.poll(&ctx);
        assert_eq!(v.tag_saving, Some((600, 1000)));
        v.tag_control.processed.store(700, Ordering::SeqCst);
        v.tx.send(Event::TagProgress).unwrap();
        v.poll(&ctx);
        assert_eq!(v.tag_saving, Some((700, 1000)));
        v.pause_tag_saving(true);
        assert_eq!(
            v.save_note_text().as_deref(),
            Some("Keyword saving paused 700 / 1000")
        );
        v.tx.send(Event::Tagged(done(400))).unwrap();
        v.poll(&ctx);
        assert_eq!(v.tag_saving, None);
        assert_eq!(v.tag_completed, 0);
        assert!(!v.tag_control.paused.load(Ordering::SeqCst));
        // *(paused)* stays a moment after the last pause, so it does not blink.
        let now = Instant::now();
        assert!(paused_shown(Some(now - Duration::from_millis(500)), now));
        assert!(!paused_shown(Some(now - PAUSED_HELD), now));
        assert!(!paused_shown(None, now));
    }
    #[test]
    fn grid_tag_mode_ends_with_its_palette_unless_kept_by_setting() {
        let ctx = egui::Context::default();
        for keep in [false, true] {
            let mut v = viewer(&ctx);
            let (a, b) = (PathBuf::from("a.jpg"), PathBuf::from("b.jpg"));
            v.visible = vec![a.clone(), b.clone()].into();
            v.grid = true;
            v.lib.settings.grid_keep_tag_mode = keep;
            v.tag_mode = true;
            v.panel = Panel::Tags;
            v.tag_selection.insert(a.clone());
            grid_frame(&ctx, &mut v);
            assert!(v.tag_mode && v.tag_selection.contains(&a));
            // Saving keywords: the palette closes unless the setting keeps it.
            v.close_tagging();
            grid_frame(&ctx, &mut v);
            assert_eq!(v.tag_mode, keep);
            assert_eq!(v.panel == Panel::Tags, keep);
            assert!(v.tag_selection.is_empty());
        }
        // Escape (or any other close) ends tag mode and clears the selection.
        let mut v = viewer(&ctx);
        v.visible = vec![PathBuf::from("c.jpg")].into();
        v.grid = true;
        v.tag_mode = true;
        v.panel = Panel::Tags;
        v.tag_selection.insert(PathBuf::from("c.jpg"));
        v.panel = Panel::None;
        grid_frame(&ctx, &mut v);
        assert!(!v.tag_mode && v.tag_selection.is_empty());
    }
    #[test]
    fn a_deletion_is_remembered_and_restoring_brings_marks_and_the_image_back() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let folder = PathBuf::from("/photos");
        v.folder = Some(folder.clone());
        v.files = (0..4).map(|n| folder.join(format!("{n}.jpg"))).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        let (a, b) = (v.files[1].clone(), v.files[2].clone());
        v.lib.photos.insert(
            a.clone(),
            crate::model::PhotoMeta {
                favorite: true,
                ..Default::default()
            },
        );
        assert_eq!(v.restorable(), 0);
        v.deleting_since = 1_000;
        v.tx.send(Event::Deleted(vec![a.clone(), b.clone()], vec![]))
            .unwrap();
        v.poll(&ctx);
        let deletion = v.lib.last_deletion.clone().expect("remembered");
        assert_eq!(deletion.at, 1_000);
        assert_eq!(v.restorable(), 2);
        assert!(v.lib.photos.get(&a).is_none(), "removed with the file");
        // The view drops them (the folder watcher would also send a new list).
        v.files.retain(|p| p != &a && p != &b);
        v.rebuild();
        finish_view(&mut v, &ctx);
        // Only `a` comes back: its marks return, it is listed and shown;
        // `b` stays to be tried again.
        v.restored(vec![a.clone()], vec!["b failed".into()]);
        finish_view(&mut v, &ctx);
        assert!(v.lib.photos[&a].favorite);
        assert!(v.visible.position_of_path(&a).is_some());
        assert_eq!(v.current.as_ref(), Some(&a));
        assert_eq!(v.restorable(), 1);
        assert!(matches!(v.dialog, Some(Dialog::Error(_))));
        // An empty move (nothing deleted) keeps what can be restored.
        v.dialog = None;
        v.tx.send(Event::Deleted(vec![], vec!["x".into()])).unwrap();
        v.poll(&ctx);
        assert_eq!(v.restorable(), 1);
        v.restored(vec![b.clone()], vec![]);
        assert!(v.lib.last_deletion.is_none());
    }
    #[test]
    fn grid_controls_follow_the_arrangement_with_the_group_behind_more() {
        use crate::bar_layout::{placed, Place};
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let (items, bar) = v.grid_items(true);
        assert_eq!(
            &items[bar..],
            [GridItem::GoTo, GridItem::Profile],
            "Go to and Profiles in the group by default"
        );
        assert_eq!(items[bar - 1], GridItem::Status);
        let d = grid_defaults();
        let slots = placed(&d, None, "trash", Place::Hidden);
        let slots = placed(&d, Some(&slots), "sort", Place::Group);
        let slots = crate::bar_layout::moved(&d, Some(&slots), "tags", true);
        v.lib.settings.bar_buttons.insert("grid".into(), slots);
        let (items, bar) = v.grid_items(true);
        assert!(!items.contains(&GridItem::Trash), "hidden");
        assert_eq!(items[bar - 1], GridItem::Status, "the status ends the bar");
        assert_eq!(
            &items[bar..],
            [GridItem::Sort, GridItem::GoTo, GridItem::Profile],
            "the group after it"
        );
        let tags = items.iter().position(|i| *i == GridItem::Tags).unwrap();
        let undo = items.iter().position(|i| *i == GridItem::Undo).unwrap();
        assert!(tags < undo, "moved up past Restore deleted");
        // A grouped item opens behind » even when everything else fits.
        v.files = (0..30).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.grid = true;
        v.grid_overflow = true;
        for _ in 0..4 {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(2400., 820.))),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                v.central(ctx);
                v.grid_icon_bar(ctx);
            });
        }
        assert!(v.grid_overflow, "» is there for the group");
        assert!(ctx
            .memory(|m| m.area_rect(Id::new(("grid_overflow", true))))
            .is_some());
    }
    #[test]
    fn the_toolbar_group_bar_opens_above_the_bar_and_a_press_elsewhere_closes_it() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..3).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.bar = true;
        // Image only, the round notice, Go to and Profiles are in the group
        // by default.
        let (_, grouped) = split_places(&v.bar_items("toolbar", &tool_defaults()));
        assert_eq!(grouped, ["image_only", "round", "goto", "profile"]);
        v.group_open = Some("toolbar");
        let frame = |v: &mut Viewer, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| v.toolbar(ctx));
        };
        frame(&mut v, vec![]);
        frame(&mut v, vec![]);
        let bar = ctx.memory(|m| m.area_rect(Id::new("toolbar"))).unwrap();
        let group = ctx.memory(|m| m.area_rect(Id::new("group_bar"))).unwrap();
        assert!(group.bottom() <= bar.top(), "{group:?} above {bar:?}");
        let at = Pos2::new(100., 100.);
        frame(&mut v, vec![egui::Event::PointerMoved(at)]);
        frame(
            &mut v,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(v.group_open, None);
        // Nothing grouped: no » and no group bar.
        let d = tool_defaults();
        let mut slots = None;
        for key in ["image_only", "round", "goto", "profile"] {
            slots = Some(crate::bar_layout::placed(
                &d,
                slots.as_deref(),
                key,
                Place::Hidden,
            ));
        }
        v.lib
            .settings
            .bar_buttons
            .insert("toolbar".into(), slots.unwrap());
        let (_, grouped) = split_places(&v.bar_items("toolbar", &d));
        assert!(grouped.is_empty());
    }
    #[test]
    fn restoring_deleted_images_asks_first_unless_turned_off() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.request_restore();
        assert!(v.dialog.is_none() && !v.busy, "nothing to restore");
        v.lib.last_deletion = Some(crate::model::Deletion {
            at: 1,
            items: vec![("/x/a.jpg".into(), None)],
        });
        v.request_restore();
        assert!(matches!(&v.dialog, Some(Dialog::RestoreDeleted(p)) if p.len() == 1));
        assert!(!v.busy, "only after Restore");
        v.dialog = None;
        v.lib.settings.confirm_restore = false;
        v.request_restore();
        assert!(v.dialog.is_none() && v.busy, "straight to the Recycle Bin");
    }
    fn browsing_viewer(ctx: &egui::Context, n: usize) -> Viewer {
        let mut v = viewer(ctx);
        v.files = (0..n).map(|i| format!("/p/{i:02}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, ctx);
        v
    }
    #[test]
    fn deleting_the_image_shown_goes_on_with_one_not_shown_yet() {
        let ctx = egui::Context::default();
        for watcher_first in [false, true] {
            let mut v = browsing_viewer(&ctx, 20);
            v.lib.settings.order = crate::model::Order::Shuffle;
            let mut shown = vec![v.current.clone().unwrap()];
            for _ in 0..9 {
                v.navigate(true);
                shown.push(v.current.clone().unwrap());
            }
            let gone = v.current.clone().unwrap();
            if watcher_first {
                // The folder watcher reports it before the deletion ends.
                let mut rest = v.files.clone();
                rest.retain(|p| *p != gone);
                v.files_arrived(rest);
            }
            v.files.retain(|p| *p != gone);
            v.remove_from_view(std::slice::from_ref(&gone));
            finish_view(&mut v, &ctx);
            let now = v.current.clone().unwrap();
            assert!(
                !shown.contains(&now),
                "{now:?} was shown already ({watcher_first})"
            );
        }
        // In order: the image at its place.
        let mut v = browsing_viewer(&ctx, 20);
        v.lib.settings.order = crate::model::Order::Sequential;
        for _ in 0..5 {
            v.navigate(true);
        }
        let all = v.visible.all();
        let gone = v.current.clone().unwrap();
        let mut rest = v.files.clone();
        rest.retain(|p| *p != gone);
        v.files_arrived(rest);
        finish_view(&mut v, &ctx);
        assert_eq!(v.current, Some(all[6].clone()), "not image 1");
    }
    #[test]
    fn the_grids_big_image_can_browse_in_the_grids_page_order() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 30);
        v.lib.settings.order = crate::model::Order::Shuffle;
        v.lib.settings.grid_page_order = crate::model::Order::Sequential;
        v.lib.settings.grid_viewer_browse = true;
        v.lib.settings.grid_viewer_grid_order = true;
        v.grid = true;
        let all = v.visible.all();
        v.open_grid_viewer(all[4].clone());
        for expected in &all[5..9] {
            v.navigate(true);
            assert_eq!(v.current.as_ref(), Some(expected), "in order");
        }
        // Off: the single image view's order (Shuffle) again.
        v.lib.settings.grid_viewer_grid_order = false;
        assert_eq!(v.browse_order(), crate::model::Order::Shuffle);
        v.close_grid_viewer();
        v.lib.settings.grid_viewer_grid_order = true;
        assert_eq!(
            v.browse_order(),
            crate::model::Order::Shuffle,
            "only in the big image"
        );
    }
    #[test]
    fn browsing_goes_on_while_keywords_are_saved_and_the_page_stays() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 40);
        let first = v.current.clone();
        // Deleting or moving stops browsing; saving keywords does not, but
        // work on the same files waits for it.
        v.busy = true;
        v.navigate(true);
        assert_eq!(v.current, first);
        v.busy = false;
        v.tag_saving = Some((0, 40));
        v.navigate(true);
        assert_ne!(v.current, first);
        let shown = v.current.clone().unwrap();
        // Other images can be deleted; the ones being saved wait.
        v.tag_pending.insert(shown.clone(), 1);
        v.request_delete(vec![shown.clone()]);
        assert!(v.dialog.is_none() && v.files.contains(&shown));
        assert!(v
            .toast
            .as_ref()
            .is_some_and(|(t, _)| t.starts_with("Wait until")));
        // Saved with a filter on: the matches are refreshed, the grid page
        // and the history stay.
        v.filter = Filter {
            favorite: true,
            ..Default::default()
        };
        for p in v.files.clone().iter() {
            v.lib.photos.entry(p.clone()).or_default().favorite = true;
        }
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.grid_start = 30;
        let history = v.nav.history_len();
        v.tx.send(Event::Tagged(vec![(shown.clone(), Ok(BTreeSet::new()))]))
            .unwrap();
        v.poll(&ctx);
        finish_view(&mut v, &ctx);
        assert_eq!(v.grid_start, 30);
        assert_eq!(v.nav.history_len(), history);
    }
    /// Polls until the queued keyword saves are written or skipped.
    fn finish_saving(v: &mut Viewer, ctx: &egui::Context) {
        let end = Instant::now() + Duration::from_secs(10);
        while v.tag_saving.is_some() {
            v.poll(ctx);
            assert!(Instant::now() < end, "keyword saving stalled");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn tagged_images(n: usize) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let paths = (0..n)
            .map(|i| {
                let p = dir.path().join(format!("{i}.png"));
                image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
                    .save(&p)
                    .unwrap();
                p
            })
            .collect();
        (dir, paths)
    }
    #[test]
    fn paused_keyword_saves_are_kept_on_disk_and_go_on_at_the_next_start() {
        let ctx = egui::Context::default();
        let data = tempfile::tempdir().unwrap();
        let (_dir, images) = tagged_images(3);
        let word = BTreeSet::from(["sky".to_string()]);
        let entries: Vec<_> = images.iter().map(|p| (p.clone(), word.clone())).collect();
        let mut v = viewer(&ctx);
        v.tag_queue_dir = Some(data.path().to_path_buf());
        v.pause_tag_saving(true);
        v.queue_tag_job(entries, false, true);
        assert_eq!(
            v.save_note_text().as_deref(),
            Some("Keyword saving paused 0 / 3")
        );
        // Paused before any file: NoirView may close at once.
        let end = Instant::now() + Duration::from_secs(5);
        while !v.tag_control.idle() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(data.path().join(TAG_QUEUE_FILE).exists());
        // The first image had been written before the pause.
        std::fs::write(data.path().join(TAG_QUEUE_DONE), "1").unwrap();
        // The next start: the rest is saved, and the queue's files go.
        let mut w = viewer(&ctx);
        w.tag_queue_dir = Some(data.path().to_path_buf());
        w.resume_tag_queue();
        // The count goes on from the image written before.
        assert_eq!(w.tag_saving, Some((1, 3)));
        assert!(w.tag_done() >= 1);
        assert!(w
            .toast
            .as_ref()
            .is_some_and(|(t, _)| t.starts_with("Saving the keywords left unsaved")));
        finish_saving(&mut w, &ctx);
        assert!(metadata::read(&images[0]).unwrap().is_empty(), "skipped");
        assert_eq!(metadata::read(&images[1]).unwrap(), word);
        assert_eq!(metadata::read(&images[2]).unwrap(), word);
        assert!(!data.path().join(TAG_QUEUE_FILE).exists());
        assert!(!data.path().join(TAG_QUEUE_DONE).exists());
        assert!(w.tag_pending.is_empty());
        // The first window's writer, cancelled, writes nothing.
        v.cancel_tag_saving();
        finish_saving(&mut v, &ctx);
        assert!(metadata::read(&images[0]).unwrap().is_empty());
    }
    #[test]
    fn the_saving_note_stays_where_it_was_put_after_a_small_first_frame() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.tag_saving = Some((0, 10));
        v.lib.settings.save_note_pos = Some([700., 500.]);
        let id = Id::new(("save_note", v.note_layout));
        let mut frame = |w: f32, h: f32| {
            ctx.begin_pass(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
                ..Default::default()
            });
            v.draw_save_note(&ctx);
            let _ = ctx.end_pass();
            ctx.memory(|m| m.area_rect(id)).unwrap().min
        };
        // The window starts small: the note is kept on it for that frame...
        assert!(frame(400., 300.).x <= 400.);
        // ...and is back in its place when the window is full size.
        assert_eq!(frame(1600., 900.), Pos2::new(700., 500.));
    }
    #[test]
    fn a_move_is_kept_in_the_move_history_with_its_folders_and_names() {
        let ctx = egui::Context::default();
        let data = tempfile::tempdir().unwrap();
        let (dir, images) = tagged_images(2);
        let dest = dir.path().join("kept");
        std::fs::create_dir(&dest).unwrap();
        let mut v = viewer(&ctx);
        v.tag_queue_dir = Some(data.path().to_path_buf());
        let items = operations::plan_names(&images, &dest, false, 4, false).unwrap();
        v.start_move(items, Conflict::Cancel);
        let end = Instant::now() + Duration::from_secs(10);
        while v.busy {
            v.poll(&ctx);
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(v.toast.as_ref().is_some_and(|(t, _)| t.contains("kept")));
        v.open_move_history();
        let records = v.move_history.clone().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].items.len(), 2);
        let (from, to) = records[0].folders();
        assert_eq!(
            (from, to),
            (
                vec![dir.path().to_path_buf()],
                vec![dest.canonicalize().unwrap()]
            )
        );
        assert!(records[0].items.iter().all(|(_, b)| b.exists()));
        // Undo one ticked image: it goes back, and leaves the history.
        let (a0, b0) = records[0].items[0].clone();
        // (No folder is open here: the view the move scheduled never builds.)
        v.view_pending = false;
        v.undo_moves(records[0].at, vec![(a0.clone(), b0.clone())]);
        let end = Instant::now() + Duration::from_secs(10);
        while v.busy {
            v.poll(&ctx);
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(a0.exists() && !b0.exists());
        assert!(v.toast.as_ref().is_some_and(|(t, _)| t.contains("back")));
        let records = v.move_history.clone().unwrap();
        assert_eq!(records[0].items.len(), 1);
        // The rest: the move is gone from the history (and its window).
        let rest = records[0].items.clone();
        v.view_pending = false;
        v.undo_moves(records[0].at, rest);
        while v.busy {
            v.poll(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(images.iter().all(|p| p.exists()));
        assert!(v.move_history.is_none());
        v.show_move_history();
        assert!(v.move_history.is_none());
        assert!(v
            .toast
            .as_ref()
            .is_some_and(|(t, _)| t.contains("No moves")));
    }
    #[test]
    fn a_move_tells_what_it_does_and_can_be_paused_and_stopped() {
        let ctx = egui::Context::default();
        let (dir, images) = tagged_images(2);
        let dest = dir.path().join("kept");
        std::fs::create_dir(&dest).unwrap();
        let mut v = viewer(&ctx);
        let items = operations::plan_names(&images, &dest, false, 4, false).unwrap();
        v.start_move(items, Conflict::Cancel);
        let c = v.move_control.clone().unwrap();
        c.paused.store(true, Ordering::SeqCst);
        let text = v.busy_status(&ctx).unwrap().0;
        assert!(
            text.starts_with("Move paused") && text.ends_with("/ 2"),
            "{text}"
        );
        c.stop.store(true, Ordering::SeqCst);
        assert!(v
            .busy_status(&ctx)
            .unwrap()
            .0
            .starts_with("Stopping the move"));
        let end = Instant::now() + Duration::from_secs(10);
        while v.busy {
            v.poll(&ctx);
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(v.move_control.is_none());
        // Stopped between two images: each is in one place only.
        let moved = std::fs::read_dir(&dest).unwrap().count();
        let left = images.iter().filter(|p| p.exists()).count();
        assert_eq!(moved + left, 2);
        // Other work says what it is.
        v.view_pending = false;
        v.busy = true;
        v.busy_what = "Moving to the Recycle Bin…";
        assert_eq!(v.busy_status(&ctx).unwrap().0, "Moving to the Recycle Bin…");
    }
    #[test]
    fn a_lock_zone_holds_the_pointer_acts_on_a_left_click_and_lets_go_on_a_right() {
        let mut lock = FloatLock::default();
        let zone = (Pos2::new(100., 100.), 10.);
        let none = (false, false);
        // Outside: nothing.
        let r = lock.step(0, zone, Some(Pos2::new(150., 100.)), none, true);
        assert_eq!(r, (LockStep::Nothing, None));
        // Entering holds the pointer at the zone's centre.
        lock.step(0, zone, Some(Pos2::new(104., 100.)), none, true);
        assert!(lock.holds(0));
        let r = lock.step(0, zone, Some(Pos2::new(120., 90.)), none, true);
        assert_eq!(r, (LockStep::Nothing, Some(Pos2::new(100., 100.))));
        // Off the window (a fast move): put back too.
        let r = lock.step(0, zone, None, none, true);
        assert_eq!(r, (LockStep::Nothing, Some(Pos2::new(100., 100.))));
        // A left click acts, the hold stays.
        let r = lock.step(0, zone, Some(Pos2::new(100., 100.)), (true, false), true);
        assert_eq!(r.0, LockStep::Act);
        assert!(lock.holds(0));
        // A right click lets go; still inside, it does not hold again.
        let r = lock.step(0, zone, Some(Pos2::new(100., 100.)), (false, true), true);
        assert_eq!(r.0, LockStep::Released);
        lock.step(0, zone, Some(Pos2::new(101., 100.)), none, true);
        assert!(!lock.holds(0));
        // Out and in again: held.
        lock.step(0, zone, Some(Pos2::new(130., 100.)), none, true);
        lock.step(0, zone, Some(Pos2::new(100., 100.)), none, true);
        assert!(lock.holds(0));
        lock.end_frame();
        // A window opening lets go.
        let r = lock.step(0, zone, Some(Pos2::new(100., 100.)), none, false);
        assert_eq!(r.0, LockStep::Released);
        // Both buttons shown: a right press on one lets go for good, though
        // the other's zone (the pointer not in it) is stepped after it.
        let mut lock = FloatLock::default();
        let other = (Pos2::new(300., 100.), 10.);
        let at = Some(Pos2::new(100., 100.));
        lock.step(0, zone, at, none, true);
        lock.step(1, other, at, none, true);
        assert!(lock.holds(0));
        lock.step(0, zone, at, (false, true), true);
        lock.step(1, other, at, none, true);
        for _ in 0..3 {
            lock.step(0, zone, at, none, true);
            lock.step(1, other, at, none, true);
        }
        assert!(!lock.holds(0) && !lock.holds(1));
        // The button hidden (its zone not drawn): let go after the frame.
        let mut lock = FloatLock::default();
        lock.step(1, zone, Some(Pos2::new(100., 100.)), none, true);
        lock.end_frame();
        assert!(lock.holds(1));
        lock.end_frame();
        assert!(!lock.holds(1));
    }
    #[test]
    fn marks_kept_apart_refuse_an_image_marked_the_other_way() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 6);
        let f = v.files.clone();
        v.delete_selection.insert(f[1].clone());
        // Off: both marks are allowed.
        v.toggle_mark(&f[1]);
        assert!(v.marked.contains(&f[1]));
        v.toggle_mark(&f[1]);
        v.lib.settings.exclusive_marks = true;
        v.toggle_mark(&f[1]);
        assert!(!v.marked.contains(&f[1]));
        assert!(v
            .toast
            .as_ref()
            .is_some_and(|(t, _)| t.contains("Recycle Bin")));
        v.toggle_mark(&f[2]);
        assert!(v.mark_blocked(true, &f[2]));
        assert!(!v.mark_blocked(true, &f[3]));
        // Select all for the Recycle Bin leaves the marked to move out.
        v.select_all_shown();
        assert!(!v.delete_selection.contains(&f[2]));
        assert_eq!(v.delete_selection.len(), 5);
    }
    #[test]
    fn images_marked_with_the_floating_trash_button_are_deleted_together() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 10);
        let files = v.files.clone();
        v.toggle_delete_marking();
        assert!(v.delete_marking && v.delete_float_single);
        v.delete_selection.insert(files[7].clone());
        v.delete_selection.insert(files[2].clone());
        assert_eq!(v.delete_marked(), vec![files[2].clone(), files[7].clone()]);
        v.request_delete(v.delete_marked());
        assert!(matches!(&v.dialog, Some(Dialog::Delete(p)) if p.len() == 2));
        // Marking ends: the marks go.
        v.dialog = None;
        v.toggle_delete_marking();
        assert!(!v.delete_marking && v.delete_selection.is_empty());
    }
    #[test]
    fn cancelled_keyword_saves_leave_the_images_and_later_saves_go_on() {
        let ctx = egui::Context::default();
        let (_dir, images) = tagged_images(3);
        let word = BTreeSet::from(["sea".to_string()]);
        let mut v = viewer(&ctx);
        v.pause_tag_saving(true);
        v.queue_tag_job(
            images[..2]
                .iter()
                .map(|p| (p.clone(), word.clone()))
                .collect(),
            false,
            true,
        );
        v.close_when_saved = true;
        v.cancel_tag_saving();
        assert!(!v.close_when_saved, "cancelling keeps NoirView open");
        // Queued after the cancel: written.
        v.queue_tag_job(vec![(images[2].clone(), word.clone())], false, true);
        finish_saving(&mut v, &ctx);
        assert!(metadata::read(&images[0]).unwrap().is_empty());
        assert!(metadata::read(&images[1]).unwrap().is_empty());
        assert_eq!(metadata::read(&images[2]).unwrap(), word);
        assert!(v.tag_pending.is_empty());
    }
    #[test]
    fn a_list_sorted_on_a_worker_after_a_change_keeps_the_round() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 20);
        v.lib.settings.order = crate::model::Order::Shuffle;
        for _ in 0..6 {
            v.navigate(true);
        }
        let seen = v.round_seen.len();
        let history = v.nav.history_len();
        let current = v.current.clone();
        let start = v.files[0].clone();
        // Images removed while closed: the folder's listing arrives after
        // the catalog's list, and (sorted by date) is sorted on a worker.
        let gone = v
            .files
            .iter()
            .find(|p| Some(*p) != current.as_ref() && **p != start && !v.round_seen.contains(*p))
            .unwrap()
            .clone();
        let mut rest = v.files.clone();
        rest.retain(|p| *p != gone);
        v.files_arrived(rest);
        finish_view(&mut v, &ctx);
        let sorted = v.files.clone();
        v.tx.send(Event::Sorted(v.sort_request, sorted)).unwrap();
        v.poll(&ctx);
        finish_view(&mut v, &ctx);
        assert_eq!(v.current, current);
        assert_eq!(v.round_seen.len(), seen, "the Shuffle round stays");
        assert_eq!(v.nav.history_len(), history);
        // The folder's first list sorted on a worker starts the view anew.
        v.sort_files();
        let sorted = v.files.clone();
        v.tx.send(Event::Sorted(v.sort_request, sorted)).unwrap();
        v.poll(&ctx);
        finish_view(&mut v, &ctx);
        assert!(v.nav.history_len() < history);
    }
    #[test]
    fn a_folder_can_be_opened_while_keywords_are_saved_and_closing_waits() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 10);
        v.tag_saving = Some((3, 10));
        let other = tempfile::tempdir().unwrap();
        v.open_request(other.path().to_path_buf(), false, None);
        assert!(v.dialog.is_none());
        assert!(v.pending_open.is_some(), "not held back by the saves");
        // Closing waits for the saves, then goes on by itself.
        ctx.begin_pass(egui::RawInput {
            viewports: std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    events: vec![egui::ViewportEvent::Close],
                    ..Default::default()
                },
            ))
            .collect(),
            ..Default::default()
        });
        v.handle_close(&ctx);
        let _ = ctx.end_pass();
        assert!(
            v.close_when_saved && !v.close_notice_hidden,
            "the notice shows"
        );
        // Close now pauses: with no file being written, closing goes ahead.
        v.pause_tag_saving(true);
        ctx.begin_pass(egui::RawInput::default());
        v.handle_close(&ctx);
        let _ = ctx.end_pass();
        assert!(!v.close_when_saved);
    }
    #[test]
    fn a_new_image_under_a_freed_name_is_not_counted_as_seen() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 8);
        v.lib.settings.order = crate::model::Order::Sequential;
        let files = v.files.clone();
        for p in &files[..6] {
            v.count_round(p);
        }
        assert_eq!(v.round_seen.len(), 6);
        // Deleted in NoirView.
        v.remove_from_view(&files[..2]);
        assert_eq!(v.round_seen.len(), 4);
        // Gone from the folder, then new images under the same names.
        v.files_arrived(files[4..].to_vec().into());
        assert_eq!(v.round_seen.len(), 2);
        v.files_arrived(files.to_vec().into());
        assert_eq!(v.round_seen.len(), 2);
    }
    #[test]
    fn a_round_notice_comes_once_every_image_has_been_shown() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        v.lib.settings.order = crate::model::Order::Sequential;
        let files = v.files.clone();
        for p in &files[..2] {
            v.count_round(p);
        }
        v.count_round(&files[1]);
        assert!(
            v.round_message.is_none(),
            "two of three, the same image twice"
        );
        v.count_round(&files[2]);
        assert!(v
            .round_message
            .as_ref()
            .is_some_and(|(t, _, _)| t.starts_with("All 3 images")));
        // A new round has begun with the image shown.
        assert_eq!(v.round_seen.len(), 1);
        // As a dialog; Random never counts; off never tells.
        v.round_message = None;
        v.lib.settings.round_notice_dialog = true;
        v.count_round(&files[0]);
        v.count_round(&files[1]);
        assert!(matches!(v.dialog, Some(Dialog::RoundDone(3))));
        v.dialog = None;
        v.lib.settings.order = crate::model::Order::Random;
        for p in &files {
            v.count_round(p);
        }
        assert!(v.dialog.is_none() && v.round_seen.is_empty());
        v.lib.settings.order = crate::model::Order::Shuffle;
        v.lib.settings.round_notice = false;
        for p in files.iter().chain(&files) {
            v.count_round(p);
        }
        assert!(v.dialog.is_none());
        // The grid's tiles do not count, its big image does.
        v.lib.settings.round_notice = true;
        v.round_seen.clear();
        v.round_last = None;
        v.grid = true;
        v.count_round(&files[0]);
        assert!(v.round_seen.is_empty());
        v.open_grid_viewer(files[1].clone());
        assert!(v.round_seen.contains(&files[1]));
    }
    #[test]
    fn images_browsed_past_count_for_the_round_without_being_drawn() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 6);
        v.lib.settings.order = crate::model::Order::Sequential;
        v.lib.settings.round_notice_images = 3;
        let first = v.files[0].clone();
        // The first image is drawn; the wheel then passes the other five
        // within frames that draw only some of them.
        v.count_round(&first);
        for _ in 0..4 {
            v.navigate(true);
        }
        assert!(v.round_message.is_none(), "five of six");
        assert_eq!(v.images_shown, 5);
        v.navigate(true);
        assert!(v
            .round_message
            .as_ref()
            .is_some_and(|(t, _, _)| t.starts_with("All 6 images")));
        // Drawing the image browsed to does not count it twice.
        let last = v.current.clone().unwrap();
        v.count_round(&last);
        assert_eq!(v.images_shown, 6);
        // Browsing on counts towards the notice going away.
        for _ in 0..3 {
            v.navigate(true);
        }
        let _ = ctx.run(egui::RawInput::default(), |ctx| v.draw_round_message(ctx));
        assert!(v.round_message.is_none(), "gone after three new images");
    }
    #[test]
    fn the_round_notice_can_fade_out_before_it_goes() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        v.lib.settings.order = crate::model::Order::Sequential;
        v.lib.settings.round_notice_images = 1;
        v.lib.settings.round_notice_fade = true;
        v.lib.settings.round_notice_fade_ms = 400;
        let files = v.files.clone();
        for p in &files {
            v.count_round(p);
        }
        let frame = |v: &mut Viewer| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| v.draw_round_message(ctx));
        };
        frame(&mut v);
        assert!(v.round_message.is_some() && v.round_fade_out.is_none());
        // One new image: the notice fades out instead of vanishing.
        v.count_round(&files[0]);
        frame(&mut v);
        assert!(v.round_message.is_some() && v.round_fade_out.is_some());
        v.round_fade_out = Instant::now().checked_sub(Duration::from_millis(500));
        frame(&mut v);
        assert!(v.round_message.is_none() && v.round_fade_out.is_none());
        // Without the fade it goes at once.
        v.lib.settings.round_notice_fade = false;
        v.count_round(&files[1]);
        assert!(v.round_message.is_some(), "the third of the next round");
        v.count_round(&files[0]);
        frame(&mut v);
        assert!(v.round_message.is_none());
    }
    #[test]
    fn the_round_notice_shows_in_fullscreen_showing_only_the_image() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        v.lib.settings.order = crate::model::Order::Sequential;
        v.fullscreen = true;
        v.lib.settings.fullscreen_image_only = true;
        let files = v.files.clone();
        for p in &files {
            v.count_round(p);
        }
        let shown = |v: &mut Viewer| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| v.draw_round_message(ctx));
            ctx.memory(|m| m.area_rect(Id::new("round_message")).is_some())
        };
        assert!(shown(&mut v), "shown by default");
        let ctx2 = egui::Context::default();
        let mut w = browsing_viewer(&ctx2, 3);
        w.lib.settings.order = crate::model::Order::Sequential;
        w.fullscreen = true;
        w.lib.settings.fullscreen_image_only = true;
        w.lib.settings.round_notice_image_only = false;
        for p in &files {
            w.count_round(p);
        }
        let _ = ctx2.run(egui::RawInput::default(), |ctx| w.draw_round_message(ctx));
        assert!(
            ctx2.memory(|m| m.area_rect(Id::new("round_message")).is_none()),
            "hidden when turned off"
        );
        assert!(w.round_message.is_some());
    }
    #[test]
    fn after_go_to_browsing_back_shows_the_previous_image_in_order() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 21);
        v.lib.settings.order = crate::model::Order::Sequential;
        v.navigate(true);
        assert_eq!(v.current.as_deref(), Some(Path::new("/p/01.jpg")));
        v.go_to(7);
        v.navigate(false);
        assert_eq!(
            v.current.as_deref(),
            Some(Path::new("/p/05.jpg")),
            "6, not back to 1"
        );
        v.navigate(false);
        assert_eq!(v.current.as_deref(), Some(Path::new("/p/04.jpg")));
    }
    #[test]
    fn show_from_the_move_history_finds_the_image_with_random_pages() {
        let ctx = egui::Context::default();
        for order in [crate::model::Order::Random, crate::model::Order::Shuffle] {
            let mut v = browsing_viewer(&ctx, 200);
            v.grid = true;
            v.lib.settings.grid_page_order = order;
            v.lib.settings.thumbnail_count = 10;
            let wanted = PathBuf::from("/p/137.jpg");
            v.grid_jump_to = Some(wanted.clone());
            v.grid_jump_any = true;
            for _ in 0..3 {
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| v.draw_grid(ui));
                });
            }
            let (page, _) = v.page_paths();
            assert!(page.contains(&wanted), "{order:?}: {page:?}");
            assert!(v.grid_jump_to.is_none());
        }
    }
    #[test]
    fn images_copied_into_an_emptied_folder_show_the_first_of_the_list() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        // As the app: a new list only once the old ones can be let go.
        let wait = |v: &mut Viewer| {
            let end = Instant::now() + Duration::from_secs(10);
            while !v.retire.available() {
                v.retire.pump();
                assert!(Instant::now() < end, "retire stalled");
                std::thread::yield_now();
            }
        };
        let arrive = |v: &mut Viewer, files: crate::model::Files| {
            wait(v);
            v.files_arrived(files);
            finish_view(v, &ctx);
        };
        // Everything deleted in NoirView: nothing is shown.
        let all = v.files.to_vec();
        arrive(&mut v, crate::model::Files::default());
        wait(&mut v);
        v.files.retain(|_| false);
        v.remove_from_view(&all);
        finish_view(&mut v, &ctx);
        assert_eq!(v.current, None);
        let list = |names: &[u32]| -> crate::model::Files {
            names
                .iter()
                .map(|n| PathBuf::from(format!("/p/{n:03}.jpg")))
                .collect()
        };
        // Copied in from Explorer: the 114th comes first, the others after.
        arrive(&mut v, list(&[114]));
        assert_eq!(v.current.as_deref(), Some(Path::new("/p/114.jpg")));
        arrive(&mut v, list(&[100, 114, 120]));
        arrive(&mut v, list(&(1..=150).collect::<Vec<_>>()));
        assert_eq!(v.current.as_deref(), Some(Path::new("/p/001.jpg")));
        // Once the user does something, the image shown stays.
        let key = egui::Event::Key {
            key: egui::Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let mut raw = egui::RawInput {
            events: vec![key],
            ..Default::default()
        };
        eframe::App::raw_input_hook(&mut v, &ctx, &mut raw);
        v.navigate(true);
        assert_eq!(v.current.as_deref(), Some(Path::new("/p/002.jpg")));
        let mut more = list(&(1..=150).collect::<Vec<_>>()).to_vec();
        more.push(PathBuf::from("/p/000.jpg"));
        arrive(&mut v, more.into());
        assert_eq!(v.current.as_deref(), Some(Path::new("/p/002.jpg")));
    }
    #[test]
    fn the_round_notice_goes_after_new_images_and_turning_it_off_starts_over() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 5);
        v.lib.settings.order = crate::model::Order::Sequential;
        v.lib.settings.round_notice_images = 2;
        let files = v.files.clone();
        for p in &files {
            v.count_round(p);
        }
        assert!(v.round_message.is_some());
        let frame = |v: &mut Viewer| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| v.draw_round_message(ctx));
        };
        v.count_round(&files[0]);
        frame(&mut v);
        assert!(v.round_message.is_some(), "one new image");
        v.count_round(&files[1]);
        frame(&mut v);
        assert!(v.round_message.is_none(), "two new images");
        // Turned off: what was seen is forgotten.
        assert!(!v.round_seen.is_empty());
        v.lib.settings.round_notice = false;
        v.count_round(&files[2]);
        assert!(v.round_seen.is_empty());
    }
    #[test]
    fn go_to_shows_an_image_or_a_page_and_grid_pages_can_wrap() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 25);
        v.go_to(7);
        assert_eq!(v.current.as_deref(), Some(Path::new("/p/06.jpg")));
        v.go_to(999);
        assert_eq!(
            v.current.as_deref(),
            Some(Path::new("/p/24.jpg")),
            "kept within"
        );
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 10;
        let count = v.grid_count();
        v.go_to(2);
        assert_eq!(v.grid_start, count);
        v.go_to(99);
        let last = 24 / count * count;
        assert_eq!(v.grid_start, last);
        // Without wrapping the last page stays; with it, on to the first.
        v.grid_page(true);
        assert_eq!(v.grid_start, last);
        v.lib.settings.grid_page_wrap = true;
        v.grid_page(true);
        assert_eq!(v.grid_start, 0);
        v.grid_page(false);
        assert_eq!(v.grid_start, last, "back from the first to the last");
    }
    #[test]
    fn paging_back_after_a_jump_ignores_the_page_frozen_before_it() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 250);
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 12;
        let count = v.grid_count();
        // A deletion froze page 1; the view then moved to page 7 another way.
        v.freeze_grid_page(&[v.files[0].clone()]);
        assert!(v.grid_ghosts.is_some());
        v.grid_start = 6 * count;
        v.grid_page(false);
        assert_eq!(
            v.grid_start,
            5 * count,
            "page 6, not from the frozen page 1"
        );
    }
    #[test]
    fn moved_images_leave_the_grid_page_without_deleted_tiles() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 30);
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 12;
        let moved: Vec<_> = v.files[3..6]
            .iter()
            .map(|p| (p.clone(), p.with_extension("moved")))
            .collect();
        v.tx.send(Event::Moved(crate::operations::MoveReport {
            moved,
            ..Default::default()
        }))
        .unwrap();
        v.poll(&ctx);
        assert!(v.grid_ghosts.is_none());
    }
    #[test]
    fn the_image_title_can_show_the_folder_with_forward_slashes() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        assert_eq!(v.top_title(false).as_deref(), Some("00.jpg"));
        v.lib.settings.image_title_folder = true;
        v.lib.settings.path_forward_slashes = true;
        // "/p" + the platform's separator, then turned to "/".
        assert_eq!(v.top_title(false).as_deref(), Some("/p/00.jpg"));
    }
    #[test]
    fn the_big_image_from_the_grid_can_be_browsed_when_chosen() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 25);
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 10;
        v.lib.settings.order = crate::model::Order::Sequential;
        let count = v.grid_count();
        let p = v.files[count - 1].clone();
        v.current = Some(p.clone());
        v.grid_viewer = Some(p.clone());
        v.navigate(true);
        assert_eq!(v.grid_viewer.as_ref(), Some(&p), "off: stays");
        v.lib.settings.grid_viewer_browse = true;
        v.navigate(true);
        let next = v.files[count].clone();
        assert_eq!(v.grid_viewer.as_ref(), Some(&next));
        assert_eq!(v.current.as_ref(), Some(&next));
        assert_eq!(v.grid_start, count, "the grid page follows");
    }
    #[test]
    fn the_grid_page_title_names_its_images() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 25);
        assert_eq!(v.top_title(false).as_deref(), Some("00.jpg"));
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 10;
        let count = v.grid_count();
        let last = format!("{:02}.jpg", count - 1);
        assert_eq!(v.top_title(true), Some(format!("00.jpg – {last}")));
        v.lib.settings.grid_caption_range = false;
        assert_eq!(v.top_title(true).as_deref(), Some("00.jpg – ..."));
        v.lib.settings.grid_caption_folder = true;
        v.lib.settings.grid_caption_count = true;
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            v.top_title(true),
            Some(format!(
                "{}{sep}00.jpg – ... (25 images)",
                Path::new("/p").display()
            ))
        );
    }
    #[test]
    fn a_chosen_favorite_folder_is_added_once_or_replaces_the_one_changed() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        for p in ["/a", "/b", "/a"] {
            v.tx.send(Event::FavoriteFolder(p.into())).unwrap();
            v.poll(&ctx);
        }
        let paths = |v: &Viewer| {
            v.lib
                .settings
                .favorite_folders
                .iter()
                .map(|f| f.path.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(&v), [PathBuf::from("/a"), PathBuf::from("/b")]);
        v.favorite_pick = Some(0);
        v.tx.send(Event::FavoriteFolder("/c".into())).unwrap();
        v.poll(&ctx);
        assert_eq!(paths(&v), [PathBuf::from("/c"), PathBuf::from("/b")]);
        assert_eq!(v.lib.settings.favorite_folders[0].label(), "c");
    }
    #[test]
    fn fullscreen_can_show_only_the_image() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..3).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        let texts = |v: &mut Viewer| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                ..Default::default()
            };
            let out = ctx.run(raw, |ctx| v.central(ctx));
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let shown = texts(&mut v);
        assert!(shown.iter().any(|t| t.starts_with("1 / 3")), "{shown:?}");
        assert!(shown.iter().any(|t| t == "Settings"), "{shown:?}");
        v.fullscreen = true;
        assert!(texts(&mut v).iter().any(|t| t.starts_with("1 / 3")));
        v.lib.settings.fullscreen_image_only = true;
        let shown = texts(&mut v);
        assert!(
            !shown
                .iter()
                .any(|t| t.starts_with("1 / 3") || t == "Settings"),
            "{shown:?}"
        );
        v.fullscreen = false;
        assert!(texts(&mut v).iter().any(|t| t == "Settings"));
    }
    #[test]
    fn successful_image_keyword_edit_does_not_promote_discovered_words_to_manual_tags() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.lib.create_manual_tag("own".into());
        let path = PathBuf::from("edited.jpg");
        let tags = BTreeSet::from(["own".into(), "from image".into()]);
        v.tx.send(Event::Tagged(vec![(path.clone(), Ok(tags.clone()))]))
            .unwrap();
        v.poll(&ctx);
        assert_eq!(v.lib.photos[&path].tags, tags);
        assert!(v.lib.is_manual_tag("own"));
        assert!(!v.lib.is_manual_tag("from image"));
        v.tag_picker.refresh(&v.lib);
        assert_eq!(v.tag_picker.len(), 1);
        v.tag_picker.show_additional = true;
        v.tag_picker.refresh(&v.lib);
        assert_eq!(v.tag_picker.len(), 2);
    }
    #[test]
    fn restore_replaces_both_palette_caches_and_clears_old_save_selections() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.lib.create_manual_tag("obsolete".into());
        v.tag_picker.show_additional = true;
        v.tag_picker.refresh(&v.lib);
        v.filter_picker.refresh(&v.lib);
        v.selected_tags.insert("obsolete".into());
        let mut replacement = Library::default();
        replacement.create_manual_tag("restored".into());
        replacement.learn_tags(&BTreeSet::from(["from image".into()]));
        v.tx.send(Event::State(Notice::Restored(Ok(Box::new(replacement)))))
            .unwrap();
        v.poll(&ctx);
        assert!(v.selected_tags.is_empty());
        assert!(!v.tag_picker.show_additional);
        v.tag_picker.refresh(&v.lib);
        assert_eq!(v.tag_picker.choices()[0].name, "restored");
        v.filter_picker.refresh(&v.lib);
        assert_eq!(v.filter_picker.len(), 2);
    }
    fn finish_view(viewer: &mut Viewer, ctx: &egui::Context) {
        let end = Instant::now() + Duration::from_secs(10);
        while viewer.view_pending {
            viewer.retire.pump();
            viewer.poll_view(ctx);
            assert!(Instant::now() < end, "view build stalled");
            std::thread::yield_now();
        }
    }
    #[test]
    fn real_viewer_waits_for_bootstrap_before_creating_writer_and_restores_settings() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            path: dir.path().join("library.json"),
            exe_dir: dir.path().into(),
        };
        let mut lib = Library {
            schema: 1,
            ..Default::default()
        };
        lib.settings.prefetch_ahead = 17;
        lib.last_grid = true;
        lib.photos.entry("saved.jpg".into()).or_default().favorite = true;
        store.save(&lib).unwrap();
        let (release, wait) = bounded(1);
        let (ready, received) = bounded(1);
        let startup = Startup::with_reader(
            move || {
                wait.recv().unwrap();
                Loaded {
                    library: store.load().map_err(|e| e.to_string()),
                    store: Some(store),
                }
            },
            move || {
                ready.send(()).unwrap();
            },
        );
        let ctx = egui::Context::default();
        let mut v = Viewer::bootstrap(ctx.clone(), "test GPU".into(), None, startup);
        for _ in 0..5 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                assert!(v.startup_frame(ctx))
            });
            assert!(v.writer.is_none());
            assert!(!v.persist_allowed);
            assert!(!v.dirty);
        }
        release.send(()).unwrap();
        received.recv_timeout(Duration::from_secs(5)).unwrap();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(!v.startup_frame(ctx))
        });
        assert!(v.writer.is_some());
        assert!(v.persist_allowed);
        assert_eq!(v.lib.settings.prefetch_ahead, 17);
        assert!(v.grid);
        assert!(v.lib.photos[Path::new("saved.jpg")].favorite);
        v.writer.take().unwrap().shutdown();
    }
    #[test]
    fn viewer_replaces_partial_filter_and_rejects_old_image_actions_until_commit() {
        // One image per filter step, so a frame leaves the build part way.
        crate::model::view_build::TEST_FILTER_STEP.with(|step| step.set(1));
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..12_000).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.lib
            .photos
            .entry(v.files[11_999].clone())
            .or_default()
            .favorite = true;
        v.rebuild();
        v.poll_view(&ctx);
        assert!(v.view_pending);
        assert!(v.visible.is_empty());
        v.navigate(true);
        assert_eq!(v.current, Some(v.files[0].clone()));
        v.request_delete(vec![v.files[0].clone()]);
        assert!(v.dialog.is_none());
        assert!(!v.busy);
        v.filter = Filter {
            favorite: true,
            ..Default::default()
        };
        v.rebuild();
        v.poll_view(&ctx);
        assert!(v.visible.is_empty());
        // An index update changes the matching row while the new predicate is pending.
        v.lib
            .photos
            .entry(v.files[11_999].clone())
            .or_default()
            .favorite = false;
        v.lib
            .photos
            .entry(v.files[11_998].clone())
            .or_default()
            .favorite = true;
        v.refresh_index_filter();
        finish_view(&mut v, &ctx);
        assert_eq!(&v.visible.as_slice(), &[v.files[11_998].clone()]);
        assert_eq!(v.current, Some(v.files[11_998].clone()));
        assert_eq!(v.lib.last_image, v.current);
        // The following folder generation replaces both pending requests and old rows.
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("old");
        let second = dir.path().join("latest");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        v.open(first);
        v.open(second.clone());
        while v.pending_open.is_some() {
            v.retire.pump();
            v.begin_open();
            std::thread::yield_now();
        }
        assert_eq!(v.folder, Some(second));
        assert!(v.visible.is_empty());
        assert!(v.current.is_none());
        v.folders.cancel();
    }
    #[test]
    fn the_last_image_in_a_subfolder_opens_in_the_last_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("photos");
        let sub = root.join("trip");
        std::fs::create_dir_all(&sub).unwrap();
        let image = sub.join("a.jpg");
        std::fs::write(&image, b"x").unwrap();
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 1);
        v.lib.settings.recursive = true;
        v.open_in(root.clone(), image.clone());
        while v.pending_open.is_some() {
            v.retire.pump();
            v.begin_open();
            std::thread::yield_now();
        }
        assert_eq!(v.folder, Some(root.clone()));
        assert_eq!(v.current, Some(image.clone()));
        // An image outside the folder is not shown there.
        v.open_in(root.clone(), dir.path().join("elsewhere.jpg"));
        while v.pending_open.is_some() {
            v.retire.pump();
            v.begin_open();
            std::thread::yield_now();
        }
        assert_eq!(v.folder, Some(root));
        assert_eq!(v.current, None);
        v.folders.cancel();
    }
    #[test]
    fn watched_folders_open_as_one_list_that_filters_and_follows_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        // As a folder chooser gives it (long names, no `\\?\`).
        let base = crate::model::plain_path(&dir.path().canonicalize().unwrap());
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        // The same name in both folders, with keywords; one more without.
        let keyworded = include_bytes!("../tests/fixtures/iptc-keywords.jpg");
        std::fs::write(a.join("same.jpg"), keyworded).unwrap();
        std::fs::write(b.join("same.jpg"), keyworded).unwrap();
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
            .save(b.join("other.jpg"))
            .unwrap();
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        for path in [&a, &b] {
            v.lib
                .settings
                .watched_folders
                .push(crate::model::WatchedFolder {
                    path: path.clone(),
                    subfolders: false,
                    ..Default::default()
                });
        }
        let pump = |v: &mut Viewer, check: &dyn Fn(&Viewer) -> bool| {
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                v.retire.pump();
                v.begin_open();
                v.poll_folder(&ctx);
                v.poll_view(&ctx);
                if check(v) {
                    break;
                }
                assert!(Instant::now() < end, "the watched folders did not open");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        v.open_library(v.watched_roots(None), None, false);
        pump(&mut v, &|v| {
            v.pending_open.is_none() && v.last_index.is_some() && !v.view_pending
        });
        assert_eq!(v.folder, None);
        assert_eq!(v.lib.last_library, vec![a.clone(), b.clone()]);
        let mut listed = v.files.to_vec();
        listed.sort();
        assert_eq!(
            listed,
            vec![a.join("same.jpg"), b.join("other.jpg"), b.join("same.jpg")]
        );
        let (title, _) = v.top_title_parts(false).unwrap();
        assert!(title.starts_with("Watched: a, b · "), "{title}");
        assert!(v.in_open_list(&a.join("new.jpg")));
        assert!(!v.in_open_list(&base.join("c/x.jpg")));
        assert!(v.in_open_list(&a.canonicalize().unwrap().join("new.jpg")));
        // A keyword finds its images in both folders.
        v.filter.tags.insert("järvi".into());
        v.rebuild();
        pump(&mut v, &|v| !v.view_pending);
        let mut found = v.visible.as_slice().to_vec();
        found.sort();
        assert_eq!(found, vec![a.join("same.jpg"), b.join("same.jpg")]);
        // The move history's Show of an image the filter hides: the watched
        // folders open again (not its folder alone), with the Back button.
        // The history has the path as the move made it (canonical: `\\?\`
        // on Windows).
        let moved = b.canonicalize().unwrap();
        v.history_go(moved.clone(), Some(moved.join("other.jpg")), true);
        assert!(v.back.is_some());
        pump(&mut v, &|v| {
            v.pending_open.is_none() && v.last_index.is_some() && !v.view_pending
        });
        assert_eq!(v.library.as_ref().map(Vec::len), Some(2));
        assert_eq!(v.current, Some(b.join("other.jpg")));
        v.back = None;
        v.filter = Filter::default();
        v.rebuild();
        pump(&mut v, &|v| !v.view_pending);
        // Shown in the list as it is: no opening; Back stays in the list.
        v.history_go(moved.clone(), Some(moved.join("same.jpg")), true);
        assert!(v.pending_open.is_none());
        assert!(v.back.as_ref().is_some_and(|b| v.in_this_list(b)));
        assert_eq!(v.current, Some(b.join("same.jpg")));
        v.back = None;
        // The Shuffle round goes on when the list opens again.
        v.lib.settings.order = crate::model::Order::Shuffle;
        v.rebuild();
        pump(&mut v, &|v| !v.view_pending);
        v.navigate(true);
        v.keep_round();
        let round = v.lib.last_round.clone().unwrap();
        assert!(round.folder.as_os_str().is_empty() && !round.seen.is_empty());
        v.open_library(v.watched_roots(None), v.current.clone(), false);
        pump(&mut v, &|v| {
            v.pending_open.is_none()
                && v.restore_place.is_none()
                && v.last_index.is_some()
                && !v.view_pending
        });
        assert!(v.lib.last_round.is_none(), "used once");
        for seen in &round.seen {
            assert!(v.nav.round_seen().contains(seen), "{seen:?}");
        }
        v.lib.settings.order = crate::model::Order::Sequential;
        v.rebuild();
        pump(&mut v, &|v| !v.view_pending);
        // A watched folder removed: its images leave the list.
        v.lib.settings.watched_folders.remove(1);
        v.follow_watched_folders();
        pump(&mut v, &|v| {
            v.pending_open.is_none() && !v.view_pending && v.files.len() == 1
        });
        assert_eq!(v.files.to_vec(), vec![a.join("same.jpg")]);
        assert_eq!(v.library, Some(vec![(a.clone(), false)]));
        // Started again: the list opens as it was.
        assert_eq!(v.library_to_reopen(), vec![(a.clone(), false)]);
        // None left: the shown image's folder opens.
        v.lib.settings.watched_folders.clear();
        v.follow_watched_folders();
        pump(&mut v, &|v| v.pending_open.is_none());
        assert_eq!(v.library, None);
        assert_eq!(v.folder, Some(a.clone()));
        assert!(v.lib.last_library.is_empty());
        v.folders.cancel();
    }
    #[test]
    fn back_returns_to_the_folder_page_filter_and_round_left_by_show() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        for i in 0..40 {
            std::fs::write(one.join(format!("{i:03}.jpg")), b"x").unwrap();
        }
        for i in 0..5 {
            std::fs::write(two.join(format!("{i:03}.jpg")), b"x").unwrap();
        }
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.lib.settings.grid_page_order = crate::model::Order::Random;
        v.lib.settings.thumbnail_count = 10;
        v.lib.settings.order = crate::model::Order::Shuffle;
        let pump = |v: &mut Viewer| {
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                v.retire.pump();
                v.begin_open();
                v.poll_folder(&ctx);
                v.poll_view(&ctx);
                if v.grid {
                    let _ = ctx.run(egui::RawInput::default(), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| v.draw_grid(ui));
                    });
                }
                if v.pending_open.is_none()
                    && v.last_index.is_some()
                    && !v.view_pending
                    && v.restore_place.is_none()
                    && v.grid_jump_to.is_none()
                {
                    break;
                }
                assert!(Instant::now() < end, "the folder did not open");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        v.open(one.clone());
        pump(&mut v);
        // Browsing the first folder: favorites in both views, a Shuffle round
        // in the image view, then the grid with a page further on.
        for i in 0..20 {
            v.lib
                .photos
                .entry(one.join(format!("{i:03}.jpg")))
                .or_default()
                .favorite = true;
        }
        v.filter.favorite = true;
        v.other_filter.favorite = true;
        v.rebuild();
        pump(&mut v);
        for _ in 0..3 {
            v.navigate(true);
        }
        let image = v.current.clone().unwrap();
        v.toggle_grid();
        pump(&mut v);
        let seen = v.nav.round_seen();
        assert!(seen.len() >= 3, "{seen:?}");
        v.grid_pages.step(true);
        let (page, _) = v.page_paths();
        assert!(page.len() >= 10 && page.len() < 20, "{}", page.len());
        // Show opens the other folder at the image, with the Back button.
        let shown = two.join("003.jpg");
        v.history_go(two.clone(), Some(shown.clone()), true);
        assert!(v.back.is_some());
        pump(&mut v);
        assert_eq!(v.folder, Some(two.clone()));
        assert!(v.page_paths().0.contains(&shown));
        assert!(!v.filter.favorite);
        // Show of another image there: no opening, and Back still leads to
        // the first folder.
        v.history_go(two.clone(), Some(two.join("001.jpg")), true);
        assert!(v.pending_open.is_none());
        assert_eq!(v.back.as_ref().unwrap().folder, Some(one.clone()));
        pump(&mut v);
        // Back: the folder, the filter, the page and the round as they were.
        v.go_back();
        assert!(v.back.is_none());
        pump(&mut v);
        assert_eq!(v.folder, Some(one.clone()));
        assert!(v.grid && v.filter.favorite);
        assert_eq!(v.page_paths().0, page);
        assert_eq!(v.current, Some(image.clone()));
        for p in &seen {
            assert!(v.nav.round_seen().contains(p), "{p:?}");
        }
        // Show of an image already in the list: no opening; Back returns to
        // the page and the image left, in place.
        let here = one
            .read_dir()
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| v.lib.photos.get(p).is_some_and(|m| m.favorite))
            .find(|p| !page.contains(p))
            .unwrap();
        v.history_go(one.clone(), Some(here.clone()), true);
        assert!(v.pending_open.is_none());
        assert_eq!(v.back.as_ref().unwrap().page, page);
        pump(&mut v);
        assert!(v.page_paths().0.contains(&here));
        assert_ne!(v.page_paths().0, page);
        // Another Show right after (nothing browsed): Back still leads to
        // where the Shows began.
        let there = one
            .read_dir()
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| v.lib.photos.get(p).is_some_and(|m| m.favorite))
            .find(|p| !page.contains(p) && *p != here)
            .unwrap();
        v.history_go(one.clone(), Some(there.clone()), true);
        assert_eq!(v.back.as_ref().unwrap().page, page);
        assert_eq!(v.back.as_ref().unwrap().image, Some(image.clone()));
        pump(&mut v);
        assert!(v.page_paths().0.contains(&there));
        v.go_back();
        assert!(v.back.is_none() && v.pending_open.is_none());
        pump(&mut v);
        assert_eq!(v.folder, Some(one.clone()));
        assert_eq!(v.page_paths().0, page);
        assert_eq!(v.current, Some(image.clone()));
        // In the image view the same; browsing between the Shows: Back leads
        // to the image browsed to.
        v.toggle_grid();
        pump(&mut v);
        v.history_go(one.clone(), Some(here.clone()), true);
        v.history_go(one.clone(), Some(there.clone()), true);
        assert_eq!(v.current, Some(there.clone()));
        assert_eq!(v.back.as_ref().unwrap().image, Some(image.clone()));
        v.navigate(true);
        let browsed = v.current.clone().unwrap();
        assert_ne!(browsed, there);
        v.history_go(one.clone(), Some(here.clone()), true);
        assert_eq!(v.back.as_ref().unwrap().image, Some(browsed));
        assert_eq!(v.current, Some(here.clone()));
    }
    #[test]
    fn keywords_are_kept_for_the_open_folder_only_and_come_back_when_it_opens_again() {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::model::plain_path(&dir.path().canonicalize().unwrap());
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let keyworded = include_bytes!("../tests/fixtures/iptc-keywords.jpg");
        let (tagged, marked) = (a.join("tagged.jpg"), a.join("marked.jpg"));
        std::fs::write(&tagged, keyworded).unwrap();
        std::fs::write(&marked, keyworded).unwrap();
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
            .save(b.join("other.jpg"))
            .unwrap();
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.lib.photos.entry(marked.clone()).or_default().favorite = true;
        v.lib.photos.clear_changes();
        let pump = |v: &mut Viewer, check: &dyn Fn(&Viewer) -> bool| {
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                v.retire.pump();
                v.begin_open();
                v.poll_folder(&ctx);
                v.poll_view(&ctx);
                if check(v) {
                    break;
                }
                assert!(Instant::now() < end, "the folder did not open");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let opened = |folder: &PathBuf| {
            let folder = folder.clone();
            move |v: &Viewer| {
                v.folder.as_ref() == Some(&folder)
                    && v.pending_open.is_none()
                    && v.last_index.is_some()
                    && !v.view_pending
            }
        };
        v.open(a.clone());
        pump(&mut v, &opened(&a));
        assert!(v.lib.photos[&tagged].tags.contains("järvi"));
        assert!(v.lib.photos[&marked].tags.contains("järvi"));
        // Keywords are not a change to save.
        let changes = v.lib.photos.take_changes();
        assert!(!changes.contains_key(&tagged), "{changes:?}");
        v.filter.tags.insert("järvi".into());
        v.rebuild();
        pump(&mut v, &|v| !v.view_pending);
        assert_eq!(v.visible.len(), 2);
        // Another folder: the first one's keywords go, its marks stay.
        v.open(b.clone());
        pump(&mut v, &opened(&b));
        assert!(!v.lib.photos.contains_key(&tagged));
        assert!(v.lib.photos[&marked].favorite);
        assert!(v.lib.photos[&marked].tags.is_empty());
        // Opened again: the keywords are back and the filter finds them.
        v.open(a.clone());
        pump(&mut v, &opened(&a));
        assert!(v.lib.photos[&tagged].tags.contains("järvi"));
        assert!(v.lib.photos[&marked].tags.contains("järvi"));
        v.filter.tags.insert("järvi".into());
        v.rebuild();
        pump(&mut v, &|v| !v.view_pending);
        assert_eq!(v.visible.len(), 2);
    }
    #[test]
    fn marks_stay_when_a_folder_and_the_watched_list_open_again() {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::model::plain_path(&dir.path().canonicalize().unwrap());
        let (a, b, c) = (base.join("a"), base.join("b"), base.join("c"));
        for f in [&a, &b, &c] {
            std::fs::create_dir_all(f).unwrap();
        }
        let keyworded = include_bytes!("../tests/fixtures/iptc-keywords.jpg");
        let (m1, m2) = (a.join("m1.jpg"), a.join("m2.jpg"));
        std::fs::write(&m1, keyworded).unwrap();
        std::fs::write(&m2, keyworded).unwrap();
        std::fs::write(b.join("x.jpg"), keyworded).unwrap();
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
            .save(c.join("y.jpg"))
            .unwrap();
        let store = Store {
            path: base.join("data/library.json"),
            exe_dir: base.clone(),
        };
        let mut lib = Library::default();
        lib.photos.entry(m1.clone()).or_default().favorite = true;
        lib.photos.entry(m2.clone()).or_default().elite = true;
        for path in [&a, &b] {
            lib.settings
                .watched_folders
                .push(crate::model::WatchedFolder {
                    path: path.clone(),
                    subfolders: false,
                    ..Default::default()
                });
        }
        store.save(&lib).unwrap();
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.lib = store.load().unwrap();
        v.store = Some(store.clone());
        v.persist_allowed = true;
        v.dirty = true;
        let tx = v.tx.clone();
        v.writer = Some(StateWriter::new(store, move |n| {
            let _ = tx.send(Event::State(n));
        }));
        let pump = |v: &mut Viewer, check: &dyn Fn(&Viewer) -> bool| {
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                v.poll(&ctx);
                v.retire.pump();
                v.begin_open();
                v.poll_folder(&ctx);
                v.queue_identity(&ctx);
                v.poll_view(&ctx);
                if let Some(writer) = &mut v.writer {
                    let _ = writer.save(&mut v.lib);
                }
                if check(v) {
                    break;
                }
                assert!(Instant::now() < end, "stalled");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let settled = |v: &Viewer| {
            v.pending_open.is_none()
                && v.last_index.is_some()
                && !v.view_pending
                && !v.identity_inflight
                && !v.identity_pending
        };
        let marked = |v: &Viewer| {
            v.lib.photos.get(&m1).is_some_and(|m| m.favorite)
                && v.lib.photos.get(&m2).is_some_and(|m| m.elite)
        };
        v.open(a.clone());
        pump(&mut v, &settled);
        assert!(marked(&v), "a");
        v.open(c.clone());
        pump(&mut v, &settled);
        assert!(marked(&v), "c");
        v.open(a.clone());
        pump(&mut v, &settled);
        assert!(marked(&v), "a again");
        v.open_library(v.watched_roots(None), None, false);
        pump(&mut v, &settled);
        assert!(marked(&v), "library");
        assert!(v.lib.photos[&m1].tags.contains("järvi"));
        v.filter.favorite = true;
        v.rebuild();
        pump(&mut v, &|v| !v.view_pending);
        assert_eq!(v.visible.as_slice(), std::slice::from_ref(&m1));
        v.writer.take().unwrap().shutdown();
    }
    #[test]
    fn marks_follow_a_move_to_the_path_the_folder_lists() {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::model::plain_path(&dir.path().canonicalize().unwrap());
        let (one, two) = (base.join("one"), base.join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let source = one.join("a.jpg");
        v.lib.photos.entry(source.clone()).or_default().favorite = true;
        // The move's target as the plan makes it (canonical: `\\?\` on
        // Windows).
        let target = two.canonicalize().unwrap().join("001.jpg");
        v.tx.send(Event::Moved(crate::operations::MoveReport {
            moved: vec![(source.clone(), target)],
            ..Default::default()
        }))
        .unwrap();
        v.poll(&ctx);
        assert!(v
            .lib
            .photos
            .get(&two.join("001.jpg"))
            .is_some_and(|m| m.favorite));
        assert!(v.lib.photos.get(&source).is_none());
    }
    #[test]
    fn the_back_button_counts_down_and_pauses() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        v.folder = Some(PathBuf::from("/p"));
        let frame = |v: &mut Viewer| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| v.floating_back(ctx));
        };
        let point = v.back_point().unwrap();
        // Running out: gone.
        v.back = Some(BackPoint {
            left: 1.,
            since: Instant::now().checked_sub(Duration::from_secs(2)),
            ..point.clone()
        });
        frame(&mut v);
        assert!(v.back.is_none());
        // Paused: stays, however long.
        v.back = Some(BackPoint {
            left: 1.,
            since: None,
            paused: true,
            ..point.clone()
        });
        frame(&mut v);
        assert!(v.back.as_ref().is_some_and(|b| b.since.is_none()));
        // Running: counted from when it is first drawn.
        v.back = Some(point.clone());
        frame(&mut v);
        assert!(v.back.as_ref().is_some_and(|b| b.since.is_some()));
        // Turned off in Settings: gone.
        v.lib.settings.back_button = false;
        frame(&mut v);
        assert!(v.back.is_none());
    }
    #[test]
    fn images_chosen_for_moving_are_dropped_when_another_folder_opens() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 4);
        v.grid = true;
        v.move_mode = true;
        v.move_selection = v.files[..2].iter().cloned().collect();
        v.delete_selection.insert(v.files[2].clone());
        // Images removed from the open folder leave the selection.
        let gone = v.files[0].clone();
        v.remove_from_view(std::slice::from_ref(&gone));
        assert!(!v.move_selection.contains(&gone) && v.move_selection.len() == 1);
        // Another folder: nothing chosen there, Move mode ends.
        v.open(second.clone());
        while v.pending_open.is_some() {
            v.retire.pump();
            v.begin_open();
            std::thread::yield_now();
        }
        assert_eq!(v.folder, Some(second));
        assert!(v.move_selection.is_empty() && !v.move_mode);
        assert!(v.delete_selection.is_empty());
        v.folders.cancel();
    }
    #[test]
    fn every_kind_of_file_dialog_keeps_its_own_state() {
        let kinds = [
            "open",
            "file",
            "destination",
            "tracks",
            "model",
            "runtime",
            "backup",
            "cache_dir",
            "favorite",
            "watch",
            "restore",
            "first_view_folder",
        ];
        let guids: HashSet<u128> = kinds.iter().map(|k| dialog_guid(k)).collect();
        assert_eq!(guids.len(), kinds.len());
        // Fixed across versions, so Windows finds the saved place again.
        assert_eq!(
            dialog_guid("open"),
            0x6e6f_6972_7669_4577_9d4c_3a51_7e20_0000
        );
        assert_eq!(dialog_guid("unknown"), dialog_guid("other"));
    }
    #[test]
    fn profiles_are_saved_switched_renamed_and_deleted() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        v.lib.settings.fit = true;
        v.lib.settings.round_notice_size = 40.;
        v.save_profile("Day");
        assert_eq!(v.lib.settings.active_profile, "Day");
        v.lib.settings.fit = false;
        v.lib.settings.round_notice_size = 20.;
        v.lib.settings.destination = "/moved-to".into();
        assert_eq!(v.lib.settings.profile_differences(), 2);
        v.save_profile("Night");
        v.apply_profile("Day");
        assert!(v.lib.settings.fit && v.lib.settings.round_notice_size == 40.);
        assert_eq!(v.lib.settings.active_profile, "Day");
        assert_eq!(v.lib.settings.destination, PathBuf::from("/moved-to"));
        v.pending_profile = Some("Night".into());
        let name = v.pending_profile.take().unwrap();
        v.apply_profile(&name);
        assert!(!v.lib.settings.fit);
        // Rename keeps it in use; a taken name is refused.
        v.rename_profile("Night", "Evening");
        assert_eq!(v.lib.settings.active_profile, "Evening");
        v.rename_profile("Evening", "Day");
        assert_eq!(v.lib.settings.profiles.len(), 2);
        assert!(v.lib.settings.profiles.iter().any(|p| p.name == "Evening"));
        // Cancel in Settings keeps the profiles saved meanwhile.
        v.settings = true;
        v.settings_snapshot = Some(Box::new(v.lib.settings.clone()));
        v.save_profile("Third");
        v.lib.settings.fit = true;
        v.cancel_settings();
        assert!(!v.lib.settings.fit);
        assert_eq!(v.lib.settings.profiles.len(), 3);
        v.delete_profile("Evening");
        assert!(v.lib.settings.active_profile.is_empty());
        assert_eq!(v.lib.settings.profiles.len(), 2);
    }
    #[test]
    fn a_file_dialog_place_is_kept_per_kind() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.tx.send(Event::DialogPlace("open".into(), [120, 80]))
            .unwrap();
        v.poll(&ctx);
        assert_eq!(v.lib.settings.dialog_places.get("open"), Some(&[120, 80]));
        // Not part of profiles.
        assert!(!v
            .lib
            .settings
            .profile_values()
            .contains_key("dialog_places"));
    }
    #[test]
    fn raising_the_title_does_not_move_noirview() {
        let ctx = egui::Context::default();
        let row = |raise: f32| {
            let mut rect = Rect::NOTHING;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rect = ui
                        .horizontal(|ui| {
                            title_line(
                                ui,
                                Some(("a title.jpg".into(), 0)),
                                &PathTail::default(),
                                600.,
                                raise,
                            )
                        })
                        .response
                        .rect;
                });
            });
            rect
        };
        assert_eq!(row(0.), row(6.));
        assert_eq!(row(0.), row(-6.));
    }
    #[test]
    fn the_floating_move_button_moves_one_image_or_marks_several() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 5);
        let files = v.files.clone();
        // Not marking: a Move dialog for the image shown.
        v.open_one_move(files[0].clone());
        match &v.dialog {
            Some(Dialog::Move(plan)) => {
                assert!(plan.one && !plan.marked);
                assert_eq!(plan.sources, vec![files[0].clone()]);
            }
            _ => panic!("no Move dialog"),
        }
        v.dialog = None;
        // Marking: nothing marked yet says so; marks toggle, kept in the
        // order marked.
        v.marking = true;
        v.enter_move_grid();
        assert!(v.move_grid.is_none());
        v.toggle_mark(&files[3]);
        v.toggle_mark(&files[1]);
        v.toggle_mark(&files[2]);
        v.toggle_mark(&files[2]);
        assert_eq!(v.marked, vec![files[3].clone(), files[1].clone()]);
        // A marked image deleted meanwhile leaves the marks.
        v.remove_from_view(std::slice::from_ref(&files[3]));
        assert_eq!(v.marked, vec![files[1].clone()]);
        // The mark is drawn at the image's corner while marking.
        v.current = Some(files[1].clone());
        v.stop_marking();
        assert!(!v.marking && v.marked.is_empty());
    }
    #[test]
    fn the_shuffle_round_goes_on_after_a_restart_with_images_deleted_meanwhile() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = (1..=20)
            .map(|i| {
                let p = dir.path().join(format!("{i:02}.jpg"));
                std::fs::write(&p, b"x").unwrap();
                p
            })
            .collect();
        let open = |v: &mut Viewer, image: Option<PathBuf>, list: &[PathBuf]| {
            v.lib.settings.order = crate::model::Order::Shuffle;
            v.open_request(dir.path().to_path_buf(), false, image);
            v.begin_open();
            v.files_arrived(list.iter().cloned().collect());
            finish_view(v, &ctx);
        };
        let mut v = viewer(&ctx);
        open(&mut v, None, &files);
        let mut shown = HashSet::from([v.current.clone().unwrap()]);
        for _ in 0..11 {
            v.navigate(true);
            shown.insert(v.current.clone().unwrap());
        }
        assert_eq!(shown.len(), 12);
        v.keep_round();
        let last = v.current.clone().unwrap();
        assert_eq!(v.lib.last_round.as_ref().unwrap().seen.len(), 12);
        // Closed; one image shown and one not shown yet deleted.
        let seen_gone = shown.iter().find(|p| **p != last).unwrap().clone();
        let unseen_gone = files.iter().find(|p| !shown.contains(*p)).unwrap().clone();
        let mut w = viewer(&ctx);
        w.lib.last_round = v.lib.last_round.clone();
        // The catalog's list first, then the folder's listing.
        open(&mut w, Some(last.clone()), &files);
        assert_eq!(w.current.as_ref(), Some(&last));
        assert_eq!(w.round_seen.len(), 12, "the count goes on");
        assert!(w.lib.last_round.is_none(), "used once");
        let rest: Vec<_> = files
            .iter()
            .filter(|p| **p != seen_gone && **p != unseen_gone)
            .cloned()
            .collect();
        w.files_arrived(rest.iter().cloned().collect());
        finish_view(&mut w, &ctx);
        assert_eq!(w.round_seen.len(), 11);
        let mut next = HashSet::new();
        for _ in 0..7 {
            w.navigate(true);
            next.insert(w.current.clone().unwrap());
        }
        assert_eq!(next.len(), 7, "the images not shown yet");
        assert!(next.iter().all(|p| !shown.contains(p)));
    }
    #[test]
    fn a_favorite_folder_opens_where_browsing_left_it_per_profile() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 12);
        let folder = PathBuf::from("/p");
        v.folder = Some(folder.clone());
        v.loading = false;
        v.lib
            .settings
            .favorite_folders
            .push(crate::model::FavoriteFolder {
                name: String::new(),
                path: folder.clone(),
            });
        v.lib.settings.remember_favorite_places = true;
        v.lib.settings.order = crate::model::Order::Shuffle;
        let mut shown = vec![v.current.clone().unwrap()];
        v.nav.jump(&v.visible, &shown[0]);
        for _ in 0..5 {
            v.navigate(true);
            shown.push(v.current.clone().unwrap());
            v.record_place();
        }
        let place = v.lib.settings.favorite_places[""][&folder].clone();
        assert_eq!(place.image, shown[5]);
        assert_eq!(place.seen.len(), 6);
        // Another profile keeps its own place.
        v.lib.settings.active_profile = "Evening".into();
        v.place_recorded = None;
        v.record_place();
        assert_eq!(v.lib.settings.favorite_places.len(), 2);
        v.lib.settings.active_profile.clear();
        // Opened again (one image deleted, one added meanwhile): the same
        // image, and the round shows only the images not shown yet.
        let mut w = browsing_viewer(&ctx, 12);
        w.files.retain(|p| *p != shown[2]);
        w.files.push("/p/new.jpg".into());
        w.rebuild();
        finish_view(&mut w, &ctx);
        w.lib.settings = v.lib.settings.clone();
        w.folder = Some(folder.clone());
        w.loading = false;
        let place = w.favorite_place(&folder).cloned().unwrap();
        w.resume_place(place, false);
        assert_eq!(w.current.as_ref(), Some(&shown[5]));
        let mut rest = HashSet::new();
        for _ in 0..7 {
            w.navigate(true);
            rest.insert(w.current.clone().unwrap());
        }
        assert_eq!(rest.len(), 7, "the 6 not shown and the new one");
        assert!(rest.contains(Path::new("/p/new.jpg")));
        assert!(shown.iter().all(|p| !rest.contains(p)));
        // Go to image 1 starts over, also the round of the notice.
        w.round_seen.insert(shown[0].clone());
        w.go_to(1);
        assert!(w.favorite_place(&folder).is_none());
        assert!(w.round_seen.is_empty());
        // Off: nothing is kept or used.
        w.lib.settings.remember_favorite_places = false;
        w.place_recorded = None;
        w.record_place();
        assert!(w.favorite_place(&folder).is_none());
    }
    #[test]
    fn no_profile_and_the_default_profile_can_be_chosen() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        assert_eq!(v.profile_names()[..2], ["None", "Default"]);
        v.lib.settings.lens_zoom = 7.;
        v.lib.settings.destination = "/kept".into();
        v.apply_profile(DEFAULT_PROFILE);
        assert_eq!(v.lib.settings.active_profile, "Default");
        assert_eq!(v.lib.settings.lens_zoom, Settings::default().lens_zoom);
        assert_eq!(v.lib.settings.destination, PathBuf::from("/kept"));
        assert_eq!(v.lib.settings.profile_differences(), 0);
        v.lib.settings.lens_zoom = 7.;
        assert_eq!(v.lib.settings.profile_differences(), 1);
        v.apply_profile("");
        assert!(v.lib.settings.active_profile.is_empty());
        assert_eq!(v.lib.settings.lens_zoom, 7., "no profile changes nothing");
    }
    #[test]
    fn a_popup_without_room_above_its_button_opens_below() {
        let ctx = egui::Context::default();
        let show = |anchor: Pos2| {
            let mut rect = Rect::NOTHING;
            for _ in 0..3 {
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    rect = near(
                        ctx,
                        Id::new(("p", anchor.y as i32)),
                        anchor,
                        anchor + Vec2::new(0., 20.),
                        |ui| {
                            ui.add_space(120.);
                            ui.label("entries");
                        },
                    );
                });
            }
            rect
        };
        assert!(show(Pos2::new(400., 500.)).bottom() <= 500.);
        assert!(show(Pos2::new(400., 40.)).top() >= 60.);
    }
    #[test]
    fn the_marked_and_selected_to_move_filters_show_only_those_images() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 6);
        let files = v.files.clone();
        v.toggle_mark(&files[1]);
        v.toggle_mark(&files[4]);
        v.filter.marked = true;
        v.rebuild();
        finish_view(&mut v, &ctx);
        assert_eq!(&v.visible.as_slice(), &[files[1].clone(), files[4].clone()]);
        // A mark taken off while the filter is on leaves the view.
        v.toggle_mark(&files[4]);
        finish_view(&mut v, &ctx);
        assert_eq!(&v.visible.as_slice(), &[files[1].clone()]);
        // The grid's Move selection, and both together.
        v.filter.marked = false;
        v.filter.chosen = true;
        v.move_selection = [files[1].clone(), files[2].clone()].into_iter().collect();
        v.rebuild();
        finish_view(&mut v, &ctx);
        assert_eq!(&v.visible.as_slice(), &[files[1].clone(), files[2].clone()]);
        v.filter.marked = true;
        v.rebuild();
        finish_view(&mut v, &ctx);
        assert_eq!(&v.visible.as_slice(), &[files[1].clone()]);
        assert!(v.filter.active());
    }
    #[test]
    fn a_press_in_a_popup_from_the_group_bar_keeps_the_group_open() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        v.bar = true;
        v.group_open = Some("toolbar");
        let frame = |v: &mut Viewer, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                v.toolbar(ctx);
                v.button_popups(ctx, false);
            });
        };
        frame(&mut v, vec![]);
        frame(&mut v, vec![]);
        let group = ctx.memory(|m| m.area_rect(Id::new("group_bar"))).unwrap();
        // The Profile button is the group's last.
        let button =
            Rect::from_center_size(group.right_center() - Vec2::new(30., 0.), Vec2::splat(30.));
        v.toggle_profiles_popup(button);
        frame(&mut v, vec![]);
        frame(&mut v, vec![]);
        let popup = v.popup_rect.unwrap();
        let at = Pos2::new(popup.center().x, popup.top() + 8.);
        frame(&mut v, vec![egui::Event::PointerMoved(at)]);
        frame(
            &mut v,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(
            v.group_open,
            Some("toolbar"),
            "the group waits for the popup"
        );
        assert!(v.popup.is_some());
    }
    #[test]
    fn the_trash_grid_shows_the_images_marked_for_the_recycle_bin() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 6);
        let files = v.files.clone();
        v.current = Some(files[4].clone());
        v.toggle_delete_marking();
        for p in [&files[1], &files[3], &files[5]] {
            v.delete_selection.insert(p.clone());
        }
        v.enter_trash_grid();
        finish_view(&mut v, &ctx);
        assert!(v.grid && v.trash_grid());
        assert_eq!(
            &v.visible.as_slice(),
            &[files[1].clone(), files[3].clone(), files[5].clone()]
        );
        // Trash and Cancel; nothing of moving or selecting.
        let (items, _) = v.grid_items(true);
        assert!(items.contains(&GridItem::Trash) && items.contains(&GridItem::CancelMarked));
        for item in [
            GridItem::Destination,
            GridItem::KeepNames,
            GridItem::MoveMarked,
            GridItem::SelectBoth,
            GridItem::Clear,
        ] {
            assert!(!items.contains(&item), "{item:?}");
        }
        // × takes a mark off.
        v.take_off_marked(&files[3]);
        finish_view(&mut v, &ctx);
        assert_eq!(&v.visible.as_slice(), &[files[1].clone(), files[5].clone()]);
        // Cancel: back to the image; the marks stay.
        v.exit_move_grid();
        finish_view(&mut v, &ctx);
        assert!(!v.grid && v.move_grid.is_none());
        assert_eq!(v.current, Some(files[4].clone()));
        assert_eq!(v.delete_selection.len(), 2);
        // Trash from the grid: a confirmation of the marked images.
        v.enter_trash_grid();
        finish_view(&mut v, &ctx);
        v.request_delete(v.delete_marked());
        assert!(matches!(&v.dialog, Some(Dialog::Delete(p)) if p.len() == 2));
    }
    #[test]
    fn the_move_grid_shows_the_marked_images_and_goes_back_to_the_image() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 6);
        let files = v.files.clone();
        v.current = Some(files[4].clone());
        v.lib.settings.thumbnail_count = 9;
        v.lib.settings.move_grid_count = 2;
        v.lib.settings.move_grid_round_full = false;
        v.marking = true;
        for p in [&files[0], &files[2], &files[3]] {
            v.toggle_mark(p);
        }
        v.enter_move_grid();
        finish_view(&mut v, &ctx);
        assert!(v.grid && v.move_grid.is_some());
        assert_eq!(
            &v.visible.as_slice(),
            &[files[0].clone(), files[2].clone(), files[3].clone()]
        );
        // Its own page size; the grid's is kept.
        assert_eq!(v.grid_count(), 2);
        v.set_grid_count(3);
        assert_eq!(v.lib.settings.move_grid_count, 3);
        assert_eq!(v.lib.settings.thumbnail_count, 9);
        // Its bar: the grid's controls that apply and its own.
        let (items, _) = v.grid_items(true);
        for item in [
            GridItem::SelectBoth,
            GridItem::Destination,
            GridItem::KeepNames,
            GridItem::MoveMarked,
            GridItem::CancelMarked,
            GridItem::HoverPreview,
            GridItem::Trash,
        ] {
            assert!(items.contains(&item), "{item:?}");
        }
        // × takes one off; Move moves the selected (none: all).
        v.take_off_marked(&files[2]);
        finish_view(&mut v, &ctx);
        assert_eq!(&v.visible.as_slice(), &[files[0].clone(), files[3].clone()]);
        v.move_marked();
        match &v.dialog {
            Some(Dialog::Move(plan)) => {
                assert!(plan.marked);
                assert_eq!(plan.sources, vec![files[0].clone(), files[3].clone()]);
            }
            _ => panic!("no Move dialog"),
        }
        v.dialog = None;
        // Images chosen for deleting are not moved; Move selected mode (as
        // in the grid) moves the chosen ones.
        v.delete_selection.insert(files[0].clone());
        v.move_clicked();
        let Some(Dialog::Move(plan)) = &v.dialog else {
            panic!("no Move dialog");
        };
        assert_eq!(plan.sources.len(), 2, "all, not the ones to delete");
        v.dialog = None;
        v.delete_selection.clear();
        v.toggle_move_mode();
        v.move_selection.insert(files[3].clone());
        v.move_clicked();
        let Some(Dialog::Move(plan)) = &v.dialog else {
            panic!("no Move dialog");
        };
        assert!(plan.marked);
        assert_eq!(plan.sources, vec![files[3].clone()]);
        v.dialog = None;
        v.toggle_move_mode();
        // All on one page: the page goes on, a page or a row at a time.
        for p in &files {
            if !v.marked.contains(p) {
                v.toggle_mark(p);
            }
        }
        finish_view(&mut v, &ctx);
        v.lib.settings.move_grid_all = true;
        v.lib.settings.move_grid_count = 2;
        let (items, _) = v.grid_items(true);
        assert!(items.contains(&GridItem::Size) && items.contains(&GridItem::NextPage));
        let frame = |v: &mut Viewer| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| v.central(ctx));
        };
        frame(&mut v);
        let columns = v.grid_columns;
        assert!(columns >= 1 && v.grid_count() == 2);
        let page = 2usize.div_ceil(columns) * columns;
        v.grid_page(true);
        assert_eq!(
            v.grid_start,
            page.min(
                6usize
                    .div_ceil(columns)
                    .saturating_sub(2usize.div_ceil(columns))
                    * columns
            )
        );
        assert!(v.move_grid_scroll > 0., "slides up into place");
        v.grid_page(false);
        assert_eq!(v.grid_start, 0);
        v.lib.settings.move_grid_row = true;
        v.grid_page(true);
        assert!(v.grid_start <= columns, "one row");
        for _ in 0..40 {
            frame(&mut v);
        }
        // Cancel: the image view as it was, the marks kept.
        v.exit_move_grid();
        finish_view(&mut v, &ctx);
        assert!(!v.grid && v.move_grid.is_none());
        assert_eq!(v.visible.len(), 6);
        assert_eq!(v.current.as_ref(), Some(&files[4]));
        assert_eq!(v.marked.len(), 6, "all marked for the scrolling page");
        assert!(v.delete_selection.is_empty());
    }
    #[test]
    fn the_x_and_the_mark_go_to_their_corner_moved_in_as_set() {
        let inner = Rect::from_min_size(Pos2::new(100., 100.), Vec2::new(300., 200.));
        let size = Vec2::new(20., 20.);
        assert_eq!(
            corner_place(inner, size, "top_left", [0., 0.]),
            Pos2::new(100., 100.)
        );
        assert_eq!(
            corner_place(inner, size, "top_left", [0., 30.]),
            Pos2::new(100., 130.)
        );
        assert_eq!(
            corner_place(inner, size, "top_right", [5., 0.]),
            Pos2::new(375., 100.)
        );
        assert_eq!(
            corner_place(inner, size, "bottom_right", [0., 0.]),
            Pos2::new(380., 280.)
        );
        assert_eq!(
            corner_place(inner, size, "bottom_left", [10., 10.]),
            Pos2::new(110., 270.)
        );
        // Kept inside however far.
        assert_eq!(
            corner_place(inner, size, "top_left", [999., 999.]),
            Pos2::new(380., 280.)
        );
        let d = Settings::default();
        assert_eq!(
            (d.move_x_corner.as_str(), d.move_mark_corner.as_str()),
            ("top_left", "top_left")
        );
        assert!(
            d.move_mark_offset[1] >= d.move_x_size,
            "the mark below the × by default"
        );
    }
    #[test]
    fn the_move_grids_settings_can_be_changed_without_it() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        v.lib.settings.hover_preview_ms = 400;
        v.settings = true;
        v.edit_grid_settings_of(true);
        assert_eq!(
            v.lib.settings.hover_preview_ms, 400,
            "first time: the grid's"
        );
        v.lib.settings.hover_preview_ms = 1200;
        v.edit_grid_settings_of(false);
        assert_eq!(v.lib.settings.hover_preview_ms, 400);
        // Settings closed while showing the Move grid's: they are kept.
        v.edit_grid_settings_of(true);
        assert_eq!(v.lib.settings.hover_preview_ms, 1200);
        v.settings = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| v.settings_window(ctx));
        assert_eq!(v.lib.settings.hover_preview_ms, 400);
        assert!(!v.settings_move_target);
        // And used when the Move grid opens.
        v.marking = true;
        let first = v.files[0].clone();
        v.toggle_mark(&first);
        v.enter_move_grid();
        assert_eq!(v.lib.settings.hover_preview_ms, 1200);
        v.exit_move_grid();
        assert_eq!(v.lib.settings.hover_preview_ms, 400);
    }
    #[test]
    fn paths_on_the_settings_pages_have_their_last_folders_coloured() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        v.lib.settings.destination = PathBuf::from("/home/a/Kuvat/Kesa");
        v.lib.settings.thumbnail_cache_dir = PathBuf::from("/home/a/Cache");
        v.lib.settings.path_tail_settings.folders = 2;
        v.lib.settings.path_tail_settings.no_slashes = true;
        let yellow = {
            let [r, g, b, a] = v.lib.settings.path_tail_settings.color;
            Color32::from_rgba_unmultiplied(r, g, b, a)
        };
        // The coloured parts of the texts drawn on a page.
        let coloured = |v: &mut Viewer, page: usize| {
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    v.settings_controls(ui, page, &mut false, &mut vec![]);
                });
            });
            let mut parts = vec![];
            for shape in &out.shapes {
                if let egui::epaint::Shape::Text(t) = &shape.shape {
                    for section in &t.galley.job.sections {
                        if section.format.color == yellow {
                            parts.push(t.galley.job.text[section.byte_range.clone()].to_owned());
                        }
                    }
                }
            }
            parts
        };
        assert!(coloured(&mut v, 4).contains(&"Kuvat Kesa".to_owned()));
        assert!(coloured(&mut v, 6).iter().any(|p| p.starts_with("Cache ")));
        v.lib.settings.path_tail_settings.on = false;
        assert!(coloured(&mut v, 4).is_empty());
    }
    #[test]
    fn settings_sections_fold_and_stay_folded() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        // The page's height with its sections as they are.
        let height = |v: &mut Viewer| {
            let mut h = 0.;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    h = ui
                        .vertical(|ui| v.settings_controls(ui, 3, &mut false, &mut vec![]))
                        .response
                        .rect
                        .height();
                });
            });
            v.settings_sections = std::mem::take(&mut v.hover.fold_seen);
            h
        };
        let open = height(&mut v);
        let keys: Vec<String> = v.settings_sections.iter().map(|(k, _)| k.clone()).collect();
        assert!(
            keys.contains(&"3/Floating trash button".to_owned()),
            "{keys:?}"
        );
        assert!(v.settings_sections.iter().all(|(_, o)| *o));
        v.lib
            .settings
            .settings_folded
            .insert("3/Floating trash button".into());
        let one = height(&mut v);
        assert!(one < open - 100., "{one} {open}");
        // Kept in the settings after the page is drawn.
        assert!(v
            .lib
            .settings
            .settings_folded
            .contains("3/Floating trash button"));
        // All folded: only the titles.
        v.lib.settings.settings_folded.extend(keys.iter().cloned());
        let all = height(&mut v);
        assert!(all < one, "{all} {one}");
        assert!(v.settings_sections.iter().all(|(_, o)| !*o));
        // Searching shows every section.
        v.hover.search = "trash".into();
        let searched = height(&mut v);
        assert!(searched > all + 100., "{searched} {all}");
        v.hover.search.clear();
        // Not a profile's setting.
        assert!(!v
            .lib
            .settings
            .profile_values()
            .contains_key("settings_folded"));
    }
    #[test]
    fn settings_pages_draw_search_and_reset() {
        let ctx = egui::Context::default();
        let mut v = browsing_viewer(&ctx, 3);
        // Every page draws.
        for page in 0..SETTINGS_PAGES.len() {
            let mut invalidate = false;
            let mut actions = vec![];
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    v.settings_controls(ui, page, &mut invalidate, &mut actions);
                });
            });
            // Folders & tags asks for the service's state when shown.
            actions.retain(|a| *a != "usn_refresh");
            assert!(
                actions.is_empty(),
                "page {page} acted by itself: {actions:?}"
            );
        }
        // Search: "circle" is on the Grid page only; "lens" on Image view.
        let count = |v: &mut Viewer, q: &str| {
            v.settings_query = q.into();
            let mut counts = vec![];
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    counts = v.settings_search_counts(ui);
                });
            });
            counts
        };
        let circle = count(&mut v, "Circle");
        assert_eq!(circle.len(), SETTINGS_PAGES.len());
        assert!(circle[2] >= 3, "{circle:?}");
        assert_eq!(circle.iter().sum::<usize>(), circle[2]);
        assert!(count(&mut v, "lens")[0] >= 1);
        // Words in any order; texts and section titles count too.
        assert!(count(&mut v, "grid wrap")[2] >= 1);
        assert!(
            count(&mut v, "mp3")[7] >= 1,
            "the Music page's formats line"
        );
        assert!(count(&mut v, "slideshow")[1] >= 1);
        // Looser matching: a letter wrong or missing, the start of a word.
        assert!(count(&mut v, "magnifer").iter().all(|n| *n == 0));
        assert!(v.settings_nothing_found());
        v.lib.settings.settings_search_loose = true;
        assert!(count(&mut v, "magnifer")[0] >= 1);
        assert!(count(&mut v, "slidesh")[1] >= 1);
        assert!(!v.settings_nothing_found());
        v.lib.settings.settings_search_loose = false;
        assert!(count(&mut v, "").is_empty(), "no search");
        assert!(!v.settings_nothing_found());
        assert!(v.hover.search.is_empty() && v.hover.found.is_empty());
        // Reset: the page's settings back, folders and lists kept.
        let all = serde_json::to_value(Settings::default()).unwrap();
        let keep = [
            "destination",
            "favorite_folders",
            "watched_folders",
            "music",
            "profiles",
            "thumbnail_cache_dir",
            "model_path",
            "ort_library",
            "backup_extra",
            "delete_pos",
        ];
        for keys in SETTINGS_RESET {
            for key in keys {
                assert!(all.get(*key).is_some(), "{key} is not a setting");
                assert!(!keep.contains(key), "{key} is not reset");
            }
        }
        v.lib.settings.lens_zoom = 9.;
        v.lib.settings.destination = "/kept".into();
        v.lib.settings.reset_values(SETTINGS_RESET[0]);
        assert_eq!(v.lib.settings.lens_zoom, Settings::default().lens_zoom);
        assert_eq!(v.lib.settings.destination, PathBuf::from("/kept"));
    }
    #[test]
    fn search_words_match_in_any_order_and_loosely_with_typos() {
        assert!(search_matches("Grid pages wrap around", "grid wrap", false));
        assert!(search_matches("Grid pages wrap around", "wrap grid", false));
        assert!(!search_matches(
            "Grid pages wrap around",
            "grid wrap circle",
            false
        ));
        assert!(!search_matches("Magnifier border", "magnifer", false));
        assert!(search_matches("Magnifier border", "magnifer", true));
        assert!(search_matches("Magnifier border", "magn", true));
        assert!(search_matches(
            "Thumbnail disk cache (MiB)",
            "thumbnial",
            true
        ));
        assert!(!search_matches("Volume", "colour", true), "too far");
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("wrap", "wrpa"), 2);
        assert_eq!(
            Settings::default().watch_pace,
            crate::model::WatchPace::Balanced
        );
    }
    #[test]
    fn unreadable_startup_cannot_backup_or_save_default_state_over_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            path: dir.path().join("library.json"),
            exe_dir: dir.path().into(),
        };
        std::fs::write(&store.path, b"malformed original").unwrap();
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.install_library(
            Loaded {
                library: store.load().map_err(|e| e.to_string()),
                store: Some(store.clone()),
            },
            &ctx,
        );
        assert!(!v.persist_allowed);
        assert!(v.dialog.is_some());
        v.backup(None);
        v.flush_before_close(&ctx);
        v.writer.take().unwrap().shutdown();
        assert_eq!(std::fs::read(&store.path).unwrap(), b"malformed original");
        assert!(!crate::state::database_path(&store).exists());
        assert!(!dir.path().join("backups").exists());
    }
    #[test]
    fn unreadable_library_error_is_painted_inside_the_viewport() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.dialog = Some(Dialog::Error(
            "Cannot read library; original preserved".into(),
        ));
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.));
        let mut seen = false;
        for _ in 0..4 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    v.hover.begin(&v.lib.settings);
                    v.central(ctx);
                    v.dialogs(ctx);
                },
            );
            for clipped in output.shapes {
                if let egui::Shape::Text(text) = clipped.shape {
                    if text.galley.job.text.contains("Action needs attention") {
                        let rect = Rect::from_min_size(text.pos, text.galley.size());
                        seen |= screen.intersects(rect) && clipped.clip_rect.intersects(rect);
                    }
                }
            }
        }
        assert!(
            seen,
            "load error must be visible, modal rect={:?}",
            ctx.memory(|m| m.area_rect(Id::new("confirmation")))
        );
    }
    #[test]
    fn raw_wheel_in_the_viewer_scrolls_up_to_next_and_setting_reversal_takes_effect() {
        use egui::{Event, Modifiers, MouseWheelUnit};
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..5000).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        let raw = |events| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
            events,
            ..Default::default()
        };
        for _ in 0..2 {
            let _ = ctx.run(
                raw(vec![Event::PointerMoved(Pos2::new(640., 410.))]),
                |ctx| {
                    v.central(ctx);
                    v.edges(ctx);
                },
            );
        }
        for i in 1..=4 {
            let _ = ctx.run(
                raw(vec![Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: Vec2::new(0., 1.),
                    modifiers: Modifiers::NONE,
                }]),
                |ctx| {
                    v.central(ctx);
                    v.edges(ctx);
                },
            );
            assert_eq!(v.current, Some(v.files[i].clone()));
        }
        let _ = ctx.run(
            raw(vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0., -1.),
                modifiers: Modifiers::NONE,
            }]),
            |ctx| {
                v.central(ctx);
                v.edges(ctx);
            },
        );
        assert_eq!(v.current, Some(v.files[3].clone()));
        v.lib.settings.wheel_up_next = false;
        let _ = ctx.run(
            raw(vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0., -1.),
                modifiers: Modifiers::NONE,
            }]),
            |ctx| {
                v.central(ctx);
                v.edges(ctx);
            },
        );
        assert_eq!(v.current, Some(v.files[4].clone()));
    }
    #[test]
    fn the_wheel_browses_over_the_floating_buttons_too() {
        use egui::{Event, Modifiers, MouseWheelUnit};
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..50).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.delete_float_single = true;
        v.lib.settings.delete_pos = Some([600., 300.]);
        let over = Pos2::new(600. + v.lib.settings.delete_size / 2. + 20., 320.);
        let raw = |events| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
            events,
            ..Default::default()
        };
        let run = |v: &mut Viewer, events| {
            let _ = ctx.run(raw(events), |ctx| {
                v.central(ctx);
                v.floating_delete(ctx);
                v.edges(ctx);
            });
        };
        for _ in 0..2 {
            run(&mut v, vec![Event::PointerMoved(over)]);
        }
        assert_eq!(
            ctx.layer_id_at(over).map(|l| l.id),
            Some(Id::new(("floating_trash", v.delete_area_revision)))
        );
        run(
            &mut v,
            vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0., 1.),
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(v.current, Some(v.files[1].clone()));
    }
    #[test]
    fn random_and_shuffle_order_can_give_a_new_image_for_both_wheel_directions() {
        use egui::{Event, Modifiers, MouseWheelUnit};
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..500).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.lib.settings.order = crate::model::Order::Random;
        v.rebuild();
        finish_view(&mut v, &ctx);
        let wheel = |v: &mut Viewer, delta: f32| {
            let events = if delta == 0. {
                vec![Event::PointerMoved(Pos2::new(640., 410.))]
            } else {
                vec![Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: Vec2::new(0., delta),
                    modifiers: Modifiers::NONE,
                }]
            };
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                v.central(ctx);
                v.edges(ctx);
            });
        };
        wheel(&mut v, 0.);
        wheel(&mut v, 0.);
        // Default: up gives a new image, down walks back through the history.
        wheel(&mut v, 1.);
        let first = v.current.clone();
        wheel(&mut v, 1.);
        let seen = v.nav.history_len();
        wheel(&mut v, -1.);
        assert_eq!(v.current, first);
        assert_eq!(v.nav.history_len(), seen);
        // Setting on: down also asks for a new random image.
        v.lib.settings.random_wheel_both = true;
        wheel(&mut v, 1.);
        wheel(&mut v, 1.);
        let before = v.nav.history_len();
        wheel(&mut v, -1.);
        wheel(&mut v, -1.);
        assert_eq!(v.nav.history_len(), before + 2);
        // Shuffle too: down gives the deck's next, not yet shown image.
        v.lib.settings.order = crate::model::Order::Shuffle;
        wheel(&mut v, 1.);
        let mut seen: Vec<_> = vec![v.current.clone().unwrap()];
        let before = v.nav.history_len();
        for _ in 0..3 {
            wheel(&mut v, -1.);
            let now = v.current.clone().unwrap();
            assert!(!seen.contains(&now), "shuffle repeated {now:?}");
            seen.push(now);
        }
        assert_eq!(v.nav.history_len(), before + 3);
        // Setting off: Shuffle's down walks back again.
        v.lib.settings.random_wheel_both = false;
        let at = v.current.clone();
        wheel(&mut v, 1.);
        assert_ne!(v.current, at);
        wheel(&mut v, -1.);
        assert_eq!(v.current, at);
        // Sequential order is not affected by the setting.
        v.lib.settings.random_wheel_both = true;
        v.lib.settings.order = crate::model::Order::Sequential;
        let at = v.current.clone().unwrap();
        wheel(&mut v, -1.);
        let i = v.visible.position_of_path(&at).unwrap();
        let back = (i + v.visible.len() - 1) % v.visible.len();
        assert_eq!(v.current, Some(v.visible.as_slice()[back].clone()));
    }
    fn delete_dialog(v: &Viewer) -> Option<Vec<PathBuf>> {
        match &v.dialog {
            Some(Dialog::Delete(paths)) => Some(paths.clone()),
            _ => None,
        }
    }
    #[test]
    fn floating_trash_deletes_the_grid_selection_the_big_image_or_the_current_image() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..8).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        let f = v.visible.all();
        v.lib.settings.confirm_delete = true;
        v.delete_float_single = true;
        v.delete_float_grid = true;
        let frame = |v: &mut Viewer, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| v.floating_delete(ctx));
        };
        let click = |v: &mut Viewer| {
            frame(v, vec![]);
            frame(v, vec![]);
            let min = v.lib.settings.delete_pos.unwrap();
            let size = v.lib.settings.delete_size;
            let at = Pos2::new(min[0], min[1])
                + Vec2::splat(close_margin(v.lib.settings.close_size) + size / 2.);
            frame(v, vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                frame(
                    v,
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };
        // Grid, current image 6, images 1 and 4 selected: those two.
        v.grid = true;
        v.current = Some(f[6].clone());
        click(&mut v);
        assert_eq!(delete_dialog(&v), None, "no selection: nothing to delete");
        v.delete_selection.insert(f[4].clone());
        v.delete_selection.insert(f[1].clone());
        assert_eq!(
            v.floating_delete_targets(),
            vec![f[1].clone(), f[4].clone()]
        );
        click(&mut v);
        assert_eq!(delete_dialog(&v), Some(vec![f[1].clone(), f[4].clone()]));
        v.dialog = None;
        // Normal mode: like the grid's own Trash button, nothing.
        v.grid_normal = true;
        assert!(v.floating_delete_targets().is_empty());
        v.grid_normal = false;
        // The big image opened from the grid: that image.
        v.grid_viewer = Some(f[2].clone());
        assert_eq!(v.floating_delete_targets(), vec![f[2].clone()]);
        // Single image view: the current image.
        v.grid_viewer = None;
        v.grid = false;
        assert_eq!(v.floating_delete_targets(), vec![f[6].clone()]);
        click(&mut v);
        assert_eq!(delete_dialog(&v), Some(vec![f[6].clone()]));
    }
    #[test]
    fn deleted_tiles_stay_marked_when_the_folder_reports_the_removal_first() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let paths: Vec<PathBuf> = (0..8).map(|n| PathBuf::from(format!("{n}.jpg"))).collect();
        v.visible = paths.clone().into();
        v.files = paths.clone().into();
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 6;
        let gone = [paths[1].clone(), paths[4].clone()];
        // The deletion starts: the page is kept as it is now.
        v.freeze_grid_page(&gone);
        // The folder watcher reports both removals before the deletion ends.
        v.visible = paths
            .iter()
            .filter(|p| !gone.contains(p))
            .cloned()
            .collect::<Vec<_>>()
            .into();
        v.files.retain(|p| !gone.contains(p));
        v.remove_from_view(&gone);
        let g = v.grid_ghosts.as_ref().unwrap();
        assert_eq!(g.page, paths[..6].to_vec());
        assert_eq!(g.deleted, gone.iter().cloned().collect());
        // With a confirmation the page is kept when it opens (its tiles are
        // on screen then), not after the answer.
        let mut c = viewer(&ctx);
        c.visible = paths.clone().into();
        c.grid = true;
        c.lib.settings.grid_round_full = false;
        c.lib.settings.thumbnail_count = 6;
        c.lib.settings.confirm_delete = true;
        c.request_delete(gone.to_vec());
        assert!(matches!(c.dialog, Some(Dialog::Delete(_))));
        assert_eq!(c.grid_ghosts.as_ref().unwrap().page, paths[..6].to_vec());
        // A deletion that removed nothing leaves no frozen page behind.
        let mut v = viewer(&ctx);
        v.visible = paths.clone().into();
        v.grid = true;
        v.freeze_grid_page(&gone);
        v.remove_from_view(&[]);
        assert!(v.grid_ghosts.is_none());
    }
    #[test]
    fn floating_trash_over_the_big_image_from_the_grid_deletes_instead_of_returning() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..4).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        let f = v.visible.all();
        v.lib.settings.confirm_delete = true;
        v.delete_float_single = true;
        v.delete_float_grid = true;
        v.grid = true;
        v.grid_viewer = Some(f[2].clone());
        v.current = Some(f[2].clone());
        let frame = |v: &mut Viewer, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                v.central(ctx);
                v.floating_delete(ctx);
            });
        };
        let click = |v: &mut Viewer, at: Pos2| {
            frame(v, vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                frame(
                    v,
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };
        frame(&mut v, vec![]);
        frame(&mut v, vec![]);
        let min = v.lib.settings.delete_pos.unwrap();
        let trash = Pos2::new(min[0], min[1])
            + Vec2::splat(
                close_margin(v.lib.settings.close_size) + v.lib.settings.delete_size / 2.,
            );
        click(&mut v, trash);
        assert_eq!(delete_dialog(&v), Some(vec![f[2].clone()]));
        assert_eq!(v.grid_viewer, Some(f[2].clone()), "stayed on the big image");
        // A click on the image itself still returns to the grid.
        v.dialog = None;
        click(&mut v, Pos2::new(400., 400.));
        assert_eq!(v.grid_viewer, None);
    }
    #[test]
    fn favorites_on_the_grid_page_apply_only_to_the_tag_selection() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let paths: Vec<PathBuf> = (0..4).map(|n| PathBuf::from(format!("{n}.jpg"))).collect();
        v.visible = paths.clone().into();
        v.files = paths.clone().into();
        v.current = Some(paths[0].clone());
        v.grid = true;
        // Tags from the toolbar on the grid page: tag mode, nothing selected.
        v.toggle_grid_tags();
        assert!(v.tag_mode && v.panel == Panel::Tags);
        assert!(
            v.favorite_targets().is_empty(),
            "not the page's first image"
        );
        v.tag_selection.insert(paths[2].clone());
        assert_eq!(v.favorite_targets(), vec![paths[2].clone()]);
        // Without tag mode the grid page has no target either.
        v.toggle_grid_tags();
        assert!(!v.tag_mode && v.favorite_targets().is_empty());
        // The big image from the grid and the single view: the shown image.
        v.grid_viewer = Some(paths[1].clone());
        v.current = Some(paths[1].clone());
        assert_eq!(v.favorite_targets(), vec![paths[1].clone()]);
        v.grid = false;
        v.grid_viewer = None;
        assert_eq!(v.favorite_targets(), vec![paths[1].clone()]);
    }
    #[test]
    fn grid_icon_bar_is_fixed_or_opens_like_the_toolbar_and_its_icons_work() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..15).map(|n| format!("{n:02}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 12;
        v.lib.settings.grid_bar_icons = true;
        let frame = |v: &mut Viewer, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                v.central(ctx);
                v.edges(ctx);
                v.toolbar(ctx);
                v.grid_icon_bar(ctx);
            });
        };
        let rect = |name: &str| ctx.memory(|m| m.area_rect(Id::new(name)));
        // Always shown: the tiles end above it; the toolbar is hidden.
        v.bar = true;
        for _ in 0..3 {
            frame(&mut v, vec![]);
        }
        let bar = rect("grid_icon_bar").unwrap();
        assert!(v.grid_icon_bar_shown() && !v.toolbar_shown());
        let grid = v.grid_area.unwrap();
        assert!(grid.height <= bar.top(), "{} vs {bar:?}", grid.height);
        assert!(bar.height() < 70., "one row: {bar:?}");
        // Its Next page icon pages forward (second icon of the bar).
        let step = 38. + ctx.style().spacing.item_spacing.x;
        let next = Pos2::new(bar.left() + 12. + 19. + step, bar.center().y);
        frame(&mut v, vec![egui::Event::PointerMoved(next)]);
        for pressed in [true, false] {
            frame(
                &mut v,
                vec![egui::Event::PointerButton {
                    pos: next,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert_eq!(v.grid_start, 12, "Next page from the icon bar");
        // The page order choice opens above its icon.
        v.grid_menu = Some((GridMenu::Pages, bar));
        frame(&mut v, vec![]);
        frame(&mut v, vec![]);
        let menu = rect("grid_bar_menu").unwrap();
        assert!(menu.bottom() <= bar.top());
        v.grid_menu = None;
        // Like the toolbar, with the toolbar stacked above it.
        v.lib.settings.grid_bar_fixed = false;
        v.lib.settings.grid_hide_toolbar = false;
        v.bar = false;
        frame(
            &mut v,
            vec![egui::Event::PointerMoved(Pos2::new(640., 300.))],
        );
        assert!(!v.grid_icon_bar_shown());
        v.bar = true;
        for _ in 0..3 {
            frame(&mut v, vec![]);
        }
        assert!(v.grid_icon_bar_shown() && v.toolbar_shown());
        let (bar, toolbar) = (rect("grid_icon_bar").unwrap(), rect("toolbar").unwrap());
        assert!(
            toolbar.bottom() <= bar.top() - 7.,
            "{toolbar:?} above {bar:?}"
        );
        assert_eq!(v.bars_top(&ctx), Some(toolbar.top()));
        // Outside the grid page the icon bar is not shown.
        v.grid_viewer = Some(v.files[0].clone());
        assert!(!v.grid_icon_bar_shown() && v.toolbar_shown());
    }
    #[test]
    fn filters_are_kept_per_view_or_shared_and_random_pages_need_more_than_one_page() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..30).map(|n| format!("{n:02}.jpg").into()).collect();
        for p in &v.files[..2] {
            v.lib.photos.entry(p.clone()).or_default().favorite = true;
        }
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.toggle_grid();
        finish_view(&mut v, &ctx);
        // A favorites filter in the grid.
        v.filter.favorite = true;
        v.rebuild();
        finish_view(&mut v, &ctx);
        assert_eq!(v.visible.len(), 2);
        // Random order with everything on one page: no paging.
        v.lib.settings.grid_page_order = crate::model::Order::Random;
        v.lib.settings.thumbnail_count = 12;
        v.lib.settings.grid_round_full = false;
        let _ = v.page_paths();
        v.grid_page(true);
        v.grid_page(true);
        assert_eq!(v.grid_pages.number(), 1, "one page: the page stays");
        // The image view has its own (no) filter; the grid gets its back.
        v.toggle_grid();
        finish_view(&mut v, &ctx);
        assert!(!v.filter.active());
        assert_eq!(v.visible.len(), 30);
        v.toggle_grid();
        finish_view(&mut v, &ctx);
        assert!(v.filter.favorite);
        assert_eq!(v.visible.len(), 2);
        // One filter for both views.
        v.lib.settings.filter_per_view = false;
        v.toggle_grid();
        finish_view(&mut v, &ctx);
        assert!(v.filter.favorite && v.visible.len() == 2);
        v.toggle_grid();
        // No history: Previous also draws a new page.
        v.filter = Filter::default();
        v.rebuild();
        finish_view(&mut v, &ctx);
        let _ = v.page_paths();
        let before = v.grid_pages.number();
        v.grid_page(false);
        assert_eq!(
            v.grid_pages.number(),
            before,
            "history: Previous stays at the start"
        );
        v.lib.settings.grid_random_both = true;
        v.grid_page(false);
        assert_eq!(v.grid_pages.number(), before + 1);
    }
    #[test]
    fn the_grid_opens_at_the_page_of_the_image_being_viewed() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..30).map(|n| format!("{n:02}.jpg").into()).collect();
        v.current = Some(v.files[13].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.lib.settings.thumbnail_count = 12;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.grid_open_at_current = true;
        v.toggle_grid();
        finish_view(&mut v, &ctx);
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| v.central(ctx));
        assert_eq!(v.grid_start, 12);
    }
    #[test]
    fn slipping_out_of_a_window_at_the_bottom_does_not_close_the_bar_it_opened() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..3).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.lib.settings.bar_delay_ms = 0;
        let run = |v: &mut Viewer, event: egui::Event| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                events: vec![event],
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| v.edges(ctx));
        };
        let bottom = || egui::Event::PointerMoved(Pos2::new(640., 818.));
        run(&mut v, bottom());
        assert!(v.bar);
        // Out through the bottom and straight back in: stays open.
        for _ in 0..3 {
            run(&mut v, egui::Event::PointerGone);
            run(&mut v, bottom());
            assert!(v.bar);
        }
        // Up into the window, then back to the edge: closes as before.
        run(&mut v, egui::Event::PointerMoved(Pos2::new(640., 500.)));
        run(&mut v, bottom());
        assert!(!v.bar);
    }
    #[test]
    fn settings_cancel_goes_back_to_the_settings_when_the_window_opened() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let frame = |v: &mut Viewer| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| v.settings_window(ctx));
        };
        v.lib.settings.side_px = 30.;
        v.lib.settings.grid_bar_icons = false;
        v.settings = true;
        frame(&mut v);
        v.lib.settings.side_px = 400.;
        v.lib.settings.grid_bar_icons = true;
        frame(&mut v);
        v.cancel_settings();
        assert!(!v.settings);
        assert_eq!(v.lib.settings.side_px, 30.);
        assert!(!v.lib.settings.grid_bar_icons);
        // Done keeps changes; the next opening takes a new snapshot.
        v.settings = true;
        frame(&mut v);
        v.lib.settings.side_px = 50.;
        v.settings = false;
        frame(&mut v);
        v.settings = true;
        frame(&mut v);
        v.cancel_settings();
        assert_eq!(v.lib.settings.side_px, 50.);
    }
    #[test]
    fn an_open_tag_panel_stays_put_when_the_bars_below_it_hide() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..15).map(|n| format!("{n:02}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.grid = true;
        v.lib.settings.grid_bar_icons = true;
        v.lib.settings.grid_bar_fixed = false;
        v.lib.settings.grid_bar_bottom = 200.;
        v.toggle_grid_tags();
        let frame = |v: &mut Viewer| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                v.central(ctx);
                v.toolbar(ctx);
                v.grid_icon_bar(ctx);
                v.panels(ctx);
            });
        };
        let panel = || {
            ctx.memory(|m| m.area_rect(Id::new("action_panel")))
                .unwrap()
        };
        v.bar = true;
        for _ in 0..3 {
            frame(&mut v);
        }
        let open = panel();
        let bar = ctx
            .memory(|m| m.area_rect(Id::new("grid_icon_bar")))
            .unwrap();
        assert!(open.bottom() <= bar.top());
        v.bar = false;
        for _ in 0..3 {
            frame(&mut v);
        }
        assert_eq!(panel().bottom(), open.bottom(), "stays where it was");
    }
    #[test]
    fn move_selected_plans_only_the_chosen_images_and_keeps_names_on_request() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let dir = tempfile::tempdir().unwrap();
        let (src, dest) = (dir.path().join("src"), dir.path().join("dest"));
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir(&dest).unwrap();
        let paths: Vec<PathBuf> = (0..4).map(|n| src.join(format!("img{n}.jpg"))).collect();
        for p in &paths {
            std::fs::write(p, b"x").unwrap();
        }
        v.visible = paths.clone().into();
        v.files = paths.clone().into();
        v.grid = true;
        v.lib.settings.destination = dest.clone();
        // A click without the mode: the whole folder.
        v.move_clicked();
        match &v.dialog {
            Some(Dialog::Move(plan)) => {
                assert!(!plan.selected && plan.sources.len() == 4);
                let first = &plan.items.as_ref().unwrap()[0];
                assert_eq!(first.target.file_name().unwrap(), "001.jpg");
            }
            _ => panic!("no Move dialog"),
        }
        v.dialog = None;
        // Move selected: images 3 and 1, in the grid's order, original names.
        v.lib.settings.move_keep_names = true;
        v.move_mode = true;
        v.move_selection = [paths[3].clone(), paths[1].clone()].into_iter().collect();
        v.move_clicked();
        match &v.dialog {
            Some(Dialog::Move(plan)) => {
                assert!(plan.selected && plan.keep_names);
                assert_eq!(plan.sources, vec![paths[1].clone(), paths[3].clone()]);
                let items = plan.items.as_ref().unwrap();
                // The plan uses the canonical destination (\\?\ on Windows).
                assert_eq!(
                    items[0].target,
                    dest.canonicalize().unwrap().join("img1.jpg")
                );
            }
            _ => panic!("no Move dialog"),
        }
        // Nothing chosen: the click leaves the mode.
        v.dialog = None;
        v.move_selection.clear();
        v.move_clicked();
        assert!(!v.move_mode && v.dialog.is_none());
    }
    #[test]
    fn the_big_image_from_the_grid_has_its_own_bar_and_delete_always_asks() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..3).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[1].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.grid = true;
        v.grid_viewer = Some(v.files[1].clone());
        v.lib.settings.confirm_delete = false;
        v.bar = true;
        let frame = |v: &mut Viewer, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                v.toolbar(ctx);
                v.prompt_window(ctx);
            });
        };
        frame(&mut v, vec![]);
        frame(&mut v, vec![]);
        let bar = ctx.memory(|m| m.area_rect(Id::new("toolbar"))).unwrap();
        let step = 38. + ctx.style().spacing.item_spacing.x;
        let icon = |n: f32| Pos2::new(bar.left() + 12. + 19. + n * step, bar.center().y);
        let click = |v: &mut Viewer, at: Pos2| {
            frame(v, vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                frame(
                    v,
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };
        // First icon: delete, with the dialog although confirmation is off.
        click(&mut v, icon(0.));
        assert_eq!(delete_dialog(&v), Some(vec![v.files[1].clone()]));
        v.dialog = None;
        // Fourth icon: the prompt window for this image.
        click(&mut v, icon(3.));
        assert_eq!(v.prompt_window, Some(v.files[1].clone()));
        frame(&mut v, vec![]);
        assert!(ctx
            .memory(|m| m.area_rect(Id::new("Prompt and seed")))
            .is_some());
    }
    #[test]
    fn grid_controls_keep_their_width_and_overflow_behind_more_in_a_narrow_window() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..300).map(|n| format!("{n:03}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        // Nothing in the group: only what does not fit goes behind ».
        let slots = crate::bar_layout::placed(&grid_defaults(), None, "goto", Place::Bar);
        let slots =
            crate::bar_layout::placed(&grid_defaults(), Some(&slots), "profile", Place::Bar);
        v.lib.settings.bar_buttons.insert("grid".into(), slots);
        v.lib.settings.grid_bar_icons = true;
        v.lib.settings.thumbnail_count = 9;
        let frame = |v: &mut Viewer, width: f32, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 820.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                v.central(ctx);
                v.grid_icon_bar(ctx);
            });
        };
        let bar = || {
            ctx.memory(|m| m.area_rect(Id::new("grid_icon_bar")))
                .unwrap()
        };
        for _ in 0..4 {
            frame(&mut v, 1600., vec![]);
        }
        let wide = bar();
        // 9 → 10 images per page (and 34 → 30 pages): the bar keeps its width.
        v.lib.settings.thumbnail_count = 10;
        for _ in 0..3 {
            frame(&mut v, 1600., vec![]);
        }
        assert!(
            (bar().width() - wide.width()).abs() < 0.5,
            "{wide:?} > {:?}",
            bar()
        );
        assert!(!v.grid_overflow);
        // A narrow window: one line, the rest behind » at the right end.
        for _ in 0..4 {
            frame(&mut v, 700., vec![]);
        }
        let narrow = bar();
        assert!(narrow.height() < 70., "one line: {narrow:?}");
        assert!(narrow.width() <= 700. - 20., "fits the window: {narrow:?}");
        let more = Pos2::new(narrow.right() - 12. - 19., narrow.center().y);
        frame(&mut v, 700., vec![egui::Event::PointerMoved(more)]);
        for pressed in [true, false] {
            frame(
                &mut v,
                700.,
                vec![egui::Event::PointerButton {
                    pos: more,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(v.grid_overflow, "» opens the rest");
        frame(&mut v, 700., vec![]);
        frame(&mut v, 700., vec![]);
        let rest = ctx
            .memory(|m| m.area_rect(Id::new(("grid_overflow", true))))
            .unwrap();
        assert!(rest.bottom() <= bar().top(), "{rest:?} above {:?}", bar());
        // Wide again: everything fits, nothing to open.
        for _ in 0..3 {
            frame(&mut v, 1600., vec![]);
        }
        assert!(!v.grid_overflow);
    }
    #[test]
    fn text_controls_overflow_in_rows_above_them_and_keep_their_width() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..12).map(|n| format!("{n:02}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.grid = true;
        // The text buttons (the icon bar is the default).
        v.lib.settings.grid_bar_icons = false;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 5;
        let frame = |v: &mut Viewer, width: f32, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 1000.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                v.central(ctx);
                v.panels(ctx);
            });
        };
        // Wide: 3 pages, then 12 pages (one image each): same width.
        for _ in 0..4 {
            frame(&mut v, 2600., vec![]);
        }
        let wide = v.controls_rect.unwrap();
        v.lib.settings.thumbnail_count = 1;
        for _ in 0..3 {
            frame(&mut v, 2600., vec![]);
        }
        let one = v.controls_rect.unwrap();
        assert!(
            (one.width() - wide.width()).abs() < 0.5,
            "{wide:?} > {one:?}"
        );
        // Narrow: open the overflow; it stays low (rows of controls), starts
        // at the controls' left edge and ends above them.
        v.lib.settings.thumbnail_count = 5;
        for _ in 0..4 {
            frame(&mut v, 760., vec![]);
        }
        v.grid_overflow = true;
        for _ in 0..3 {
            frame(&mut v, 760., vec![]);
        }
        let bar = v.controls_rect.unwrap();
        let rest = ctx
            .memory(|m| m.area_rect(Id::new(("grid_overflow", false))))
            .unwrap();
        assert!(rest.height() < 3. * CONTROLS_ROW + 40., "{rest:?}");
        assert!(rest.bottom() <= bar.top(), "{rest:?} above {bar:?}");
        // Ends where the bar (and its » button) ends.
        assert!(
            (rest.right() - bar.right()).abs() < 1.,
            "{rest:?} vs {bar:?}"
        );
        // The tag panel opens above the text controls.
        v.grid_overflow = false;
        v.toggle_grid_tags();
        for _ in 0..3 {
            frame(&mut v, 760., vec![]);
        }
        let panel = ctx
            .memory(|m| m.area_rect(Id::new("action_panel")))
            .unwrap();
        let bar = v.controls_rect.unwrap();
        // Centred on the Tags button (as far as the window allows).
        let tags = v.tags_anchor.unwrap();
        let half = panel.width() / 2.;
        let centre = tags.clamp(half + 8., 760. - half - 8.);
        assert!(
            (panel.center().x - centre).abs() < 2.,
            "{panel:?} vs Tags at {tags}"
        );
        assert!(
            panel.bottom() <= bar.top() && bar.top() - panel.bottom() < 30.,
            "{panel:?} {bar:?}"
        );
    }
    #[test]
    fn the_prompt_window_from_a_tile_menu_stays_and_the_big_images_closes_with_it() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let frame = |v: &mut Viewer| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| v.prompt_window(ctx));
        };
        v.grid = true;
        // From a grid tile's menu: stays open on the grid page.
        v.prompt_window = Some(PathBuf::from("tile.png"));
        v.prompt_follows = false;
        frame(&mut v);
        frame(&mut v);
        assert_eq!(v.prompt_window, Some(PathBuf::from("tile.png")));
        // From the big image's bar: closes when the big image does.
        v.prompt_follows = true;
        v.grid_viewer = Some(PathBuf::from("big.png"));
        frame(&mut v);
        assert!(v.prompt_window.is_some());
        v.grid_viewer = None;
        frame(&mut v);
        assert_eq!(v.prompt_window, None);
    }
    #[test]
    fn the_previous_image_stays_on_screen_while_the_next_loads_when_chosen() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..3).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        let first = v.images.insert_full_texture(&ctx, &v.files[0].clone());
        let draws = |v: &mut Viewer| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                ..Default::default()
            };
            let out = ctx.run(raw, |ctx| v.central(ctx));
            out.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Mesh(m) => m.texture_id == first,
                _ => false,
            })
        };
        for keep in [false, true] {
            v.lib.settings.keep_previous_image = keep;
            v.current = Some(v.files[0].clone());
            assert!(draws(&mut v), "the loaded image is drawn");
            v.current = Some(v.files[1].clone());
            assert_eq!(
                draws(&mut v),
                keep,
                "while the next image loads the previous one is drawn only when chosen"
            );
        }
        // Not once it has left the list (deleted or filtered out).
        v.current = Some(v.files[0].clone());
        draws(&mut v);
        let gone = v.files[0].clone();
        v.files.retain(|p| p != &gone);
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.current = Some(v.files[0].clone());
        assert!(!draws(&mut v), "{gone:?} is no longer in the list");
    }
    #[test]
    fn the_paint_summary_separates_frames_with_uploads() {
        let p = eframe::noirview_diag::PaintStats {
            upload_frames: 2,
            upload_bytes: 3 * 1_048_576,
            upload_ms: 30.,
            upload_max_ms: 20.,
            plain_frames: 4,
            plain_ms: 2.,
        };
        assert_eq!(
            paint_summary(&p),
            "2 uploads 3.0 MB avg 15.0 ms max 20.0 ms · 4 frames avg 0.50 ms"
        );
        assert_eq!(
            paint_summary(&Default::default()),
            "0 uploads 0.0 MB avg 0.0 ms max 0.0 ms · 0 frames avg 0.00 ms"
        );
    }
    #[test]
    fn a_click_on_the_big_image_closes_its_panel_first_and_returning_hides_the_bar() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..3).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[1].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.grid = true;
        v.grid_viewer = Some(v.files[1].clone());
        v.bar = true;
        v.panel = Panel::Tags;
        let click = |v: &mut Viewer, at: Pos2| {
            for events in [
                vec![egui::Event::PointerMoved(at)],
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            ] {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(raw, |ctx| v.central(ctx));
            }
        };
        let image = Pos2::new(300., 300.);
        click(&mut v, image);
        assert!(
            v.panel == Panel::None,
            "the first click closes the tag panel"
        );
        assert!(v.grid_viewer.is_some(), "still on the big image");
        click(&mut v, image);
        assert!(
            v.grid_viewer.is_none() && !v.bar,
            "back to the grid, toolbar hidden"
        );
    }
    #[test]
    fn holding_move_switches_move_selected_mode_directly() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..3).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.grid = true;
        v.tag_mode = true;
        v.toggle_move_mode();
        assert!(v.move_mode && !v.tag_mode && !v.grid_normal);
        v.move_selection.insert(v.files[1].clone());
        v.toggle_move_mode();
        assert!(!v.move_mode && v.move_selection.is_empty());
    }
    #[test]
    fn the_recycle_bin_dialog_lists_three_names_and_an_ellipsis_beyond_four() {
        let p = |n: usize| {
            (0..n)
                .map(|i| PathBuf::from(format!("d/{i}.jpg")))
                .collect::<Vec<_>>()
        };
        assert_eq!(delete_dialog_lines(&p(2)), ["0.jpg", "1.jpg"]);
        assert_eq!(
            delete_dialog_lines(&p(4)),
            ["0.jpg", "1.jpg", "2.jpg", "3.jpg"]
        );
        assert_eq!(delete_dialog_lines(&p(9)), ["0.jpg", "1.jpg", "2.jpg", "…"]);
    }
    #[test]
    fn clear_selection_for_the_page_keeps_selections_elsewhere() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let paths: Vec<PathBuf> = (0..6).map(|n| PathBuf::from(format!("{n}.jpg"))).collect();
        v.visible = paths.clone().into();
        v.grid = true;
        v.lib.settings.grid_round_full = false;
        v.lib.settings.thumbnail_count = 3;
        v.delete_selection = [0, 2, 4].iter().map(|i| paths[*i].clone()).collect();
        v.clear_selection(true);
        assert_eq!(v.delete_selection, HashSet::from([paths[4].clone()]));
        v.tag_mode = true;
        v.tag_selection = [1, 5].iter().map(|i| paths[*i].clone()).collect();
        v.clear_selection(false);
        assert!(v.tag_selection.is_empty());
        assert_eq!(
            v.delete_selection.len(),
            1,
            "the other mode's selection stays"
        );
        assert!(
            v.last_selection.is_some(),
            "Restore selection brings it back"
        );
    }
    #[test]
    fn toolbar_keeps_a_place_and_a_lock_per_view_or_one_universal_lock() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..3).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        // Settings from before 0.1.46: the grid takes the old distance.
        let mut old: Settings = serde_json::from_str(r#"{"bar_bottom":60}"#).unwrap();
        old.initialize_after_load();
        assert_eq!(old.bar_bottom_grid, Some(60.));
        v.lib.settings.initialize_after_load();
        v.lib.settings.bar_delay_ms = 0;
        v.lib.settings.bar_bottom = 100.;
        v.lib.settings.bar_bottom_grid = Some(300.);
        let frame = |v: &mut Viewer, at: Pos2| {
            for events in [vec![egui::Event::PointerMoved(at)], vec![]] {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(raw, |ctx| {
                    v.edges(ctx);
                    v.toolbar(ctx);
                });
            }
        };
        let middle = Pos2::new(640., 300.);
        let bottom_edge = Pos2::new(640., 815.);
        let bar = || ctx.memory(|m| m.area_rect(Id::new("toolbar"))).unwrap();
        // With the text buttons the toolbar is shown in the grid too.
        v.lib.settings.grid_bar_icons = false;
        // Each view has its own distance from the bottom.
        v.bar = true;
        frame(&mut v, middle);
        assert!((820. - bar().bottom() - 100.).abs() < 1., "{:?}", bar());
        v.grid = true;
        frame(&mut v, middle);
        assert!((820. - bar().bottom() - 300.).abs() < 1., "{:?}", bar());
        // A lock in the grid keeps it open there, not in the image view.
        v.set_bar_locked(true);
        assert!(v.lib.settings.bar_locked_grid && !v.lib.settings.bar_locked);
        frame(&mut v, bottom_edge);
        frame(&mut v, middle);
        assert!(
            v.bar,
            "locked in the grid: the bottom edge does not close it"
        );
        v.grid = false;
        frame(&mut v, bottom_edge);
        frame(&mut v, middle);
        assert!(!v.bar, "the image view has no lock");
        // Back in the grid the locked toolbar is open at once.
        v.grid = true;
        frame(&mut v, middle);
        assert!(v.bar);
        // Universal: the image view's lock applies everywhere.
        v.lib.settings.bar_lock_universal = true;
        v.lib.settings.bar_locked_grid = false;
        v.set_bar_locked(true);
        assert!(v.lib.settings.bar_locked);
        v.grid = false;
        v.bar = false;
        frame(&mut v, middle);
        assert!(v.bar, "universal lock opens it in the image view too");
        // It never leaves the screen.
        v.lib.settings.bar_bottom = 5000.;
        frame(&mut v, middle);
        assert!(bar().top() >= 0.);
    }
    #[test]
    fn the_tag_palettes_favorite_chooser_opens_above_its_button() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.panel = Panel::Tags;
        let anchor = Pos2::new(500., 600.);
        v.tag_favorite_popup = Some(anchor);
        let frame = |v: &mut Viewer| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| v.tag_favorite_chooser(ctx));
        };
        frame(&mut v);
        frame(&mut v);
        let rect = ctx
            .memory(|m| m.area_rect(Id::new("tag_favorite_chooser")))
            .unwrap();
        assert!(rect.bottom() <= anchor.y - 5.9, "{rect:?}");
        assert!((rect.center().x - anchor.x).abs() < 1., "{rect:?}");
        assert!(v.panel == Panel::Tags, "the palette stays");
        // Closing the palette closes the chooser.
        v.panel = Panel::None;
        frame(&mut v);
        assert_eq!(v.tag_favorite_popup, None);
    }
    #[test]
    fn close_button_sits_outside_the_trash_circle_and_inside_its_area() {
        for (size, close) in [(40., 16.), (100., 26.), (300., 64.)] {
            let margin = close_margin(close);
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::splat(size + margin * 2.));
            let center = area.center();
            let radius = size / 2.;
            for angle in (0..360).step_by(15) {
                let c = close_center(center, radius, close, angle as f32);
                let gap = (c - center).length() - radius - close / 2.;
                assert!(gap > 0.5, "close button touches the circle at {angle}°");
                assert!(area.contains_rect(Rect::from_center_size(c, Vec2::splat(close))));
            }
        }
    }
    #[test]
    fn hover_activation_is_set_per_area_and_old_settings_keep_their_behaviour() {
        let ctx = egui::Context::default();
        let mut s = Settings {
            hover: false,
            hover_trash: Some(true),
            hover_settings: Some(false),
            ..Default::default()
        };
        let mut h = Hover::default();
        let count = |h: &mut Hover, s: &Settings, settings_window: bool| {
            h.begin(s);
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if settings_window {
                        h.area = HoverArea::Settings;
                    }
                    h.watch(ui.button("general or settings"), false);
                    h.watch_in(HoverArea::Trash, ui.button("trash"), true);
                    h.area = HoverArea::General;
                });
            });
            h.responses.len()
        };
        assert_eq!(count(&mut h, &s, false), 1, "only the trash button");
        assert!(h.enabled && h.allows(HoverArea::Trash) && !h.allows(HoverArea::General));
        assert_eq!(count(&mut h, &s, true), 1, "the Settings window is off");
        s.hover_settings = Some(true);
        assert_eq!(count(&mut h, &s, true), 2);
        s.hover_trash = Some(false);
        assert_eq!(count(&mut h, &s, false), 0, "general controls are off");
        s.hover = true;
        assert_eq!(count(&mut h, &s, false), 1);
        s = Settings {
            hover: false,
            hover_trash: Some(false),
            hover_settings: Some(false),
            ..Default::default()
        };
        assert_eq!(count(&mut h, &s, true), 0);
        assert!(!h.enabled);
        // Settings saved before 0.1.45 had one switch for everything.
        for hover in [true, false] {
            let mut old: Settings =
                serde_json::from_str(&format!("{{\"hover\":{hover}}}")).unwrap();
            assert_eq!((old.hover_trash, old.hover_settings), (None, None));
            old.initialize_after_load();
            assert_eq!(old.hover_trash, Some(hover));
            assert_eq!(old.hover_settings, Some(hover));
        }
        let mut new: Settings =
            serde_json::from_str(r#"{"hover":true,"hover_trash":false}"#).unwrap();
        new.initialize_after_load();
        assert_eq!((new.hover_trash(), new.hover_settings()), (false, true));
    }
    #[test]
    fn edges_work_with_the_bar_open_but_not_over_it() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..5).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        let s = &mut v.lib.settings;
        s.edges = true;
        s.side_ms = 0;
        s.top_delete = true;
        s.top_ms = 0;
        s.confirm_delete = true;
        s.side_px = 800.;
        v.bar = true;
        let run = |v: &mut Viewer, at: Pos2| {
            for events in [vec![egui::Event::PointerMoved(at)], vec![]] {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(raw, |ctx| {
                    v.toolbar(ctx);
                    v.edges(ctx);
                });
                finish_view(v, &ctx);
            }
        };
        let away = Pos2::new(640., 300.);
        run(&mut v, away);
        let bar = ctx.memory(|m| m.area_rect(Id::new("toolbar"))).unwrap();
        // 800 px is limited to 45 % of the window: the middle stays free.
        run(&mut v, Pos2::new(600., 300.));
        assert_eq!(v.current, Some(v.files[0].clone()));
        // Over the bar inside the (wide) left strip: nothing.
        run(&mut v, Pos2::new(bar.left() + 6., bar.center().y));
        assert!(bar.left() + 6. < 1280. * EDGE_MAX_SHARE);
        assert_eq!(v.current, Some(v.files[0].clone()));
        // Left edge with the bar open: previous image, at once (0 ms).
        run(&mut v, Pos2::new(4., 300.));
        assert_eq!(v.current, Some(v.files[4].clone()));
        run(&mut v, away);
        run(&mut v, Pos2::new(1276., 300.));
        assert_eq!(v.current, Some(v.files[0].clone()));
        run(&mut v, away);
        // Top edge with the bar open: the Recycle Bin dialog for the image.
        v.lib.settings.side_px = 24.;
        run(&mut v, Pos2::new(640., 4.));
        assert_eq!(delete_dialog(&v), Some(vec![v.files[0].clone()]));
        v.dialog = None;
        run(&mut v, away);
        // The corner belongs to the side strip while side browsing is on ...
        run(&mut v, Pos2::new(4., 4.));
        assert_eq!(delete_dialog(&v), None);
        assert_eq!(v.current, Some(v.files[4].clone()));
        run(&mut v, away);
        // ... and to the top strip when it is off.
        v.lib.settings.edges = false;
        run(&mut v, Pos2::new(4., 4.));
        assert_eq!(delete_dialog(&v), Some(vec![v.files[4].clone()]));
    }
    #[test]
    fn leaving_a_window_through_the_bottom_opens_the_bar_but_not_in_fullscreen() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..5).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        v.lib.settings.bar_delay_ms = 0;
        let run = |v: &mut Viewer, event: egui::Event| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                events: vec![event],
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| v.edges(ctx));
        };
        // Leaving from the middle of the window does nothing.
        run(&mut v, egui::Event::PointerMoved(Pos2::new(640., 400.)));
        run(&mut v, egui::Event::PointerGone);
        run(&mut v, egui::Event::PointerGone);
        assert!(!v.bar);
        // Overshooting the bottom edge opens the bar once; it stays open.
        run(&mut v, egui::Event::PointerMoved(Pos2::new(640., 790.)));
        run(&mut v, egui::Event::PointerGone);
        run(&mut v, egui::Event::PointerGone);
        assert!(v.bar);
        run(&mut v, egui::Event::PointerGone);
        assert!(v.bar);
        // Fullscreen: the screen edge stops the pointer, leaving does nothing.
        v.bar = false;
        v.fullscreen = true;
        run(&mut v, egui::Event::PointerMoved(Pos2::new(640., 790.)));
        run(&mut v, egui::Event::PointerGone);
        run(&mut v, egui::Event::PointerGone);
        assert!(!v.bar);
    }
    #[test]
    fn big_image_magnifier_waits_for_a_hold_unless_moved_or_set_to_start_at_once() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        let hold = Duration::from_millis(v.lib.settings.grid_hold_ms);
        let at = |ctx: &egui::Context, v: &Viewer, pos: Pos2| {
            let raw = egui::RawInput {
                events: vec![egui::Event::PointerMoved(pos)],
                ..Default::default()
            };
            let mut delay = Duration::MAX;
            let _ = ctx.run(raw, |ctx| delay = v.magnifier_delay(ctx));
            delay
        };
        // The ordinary viewer never waits.
        assert_eq!(at(&ctx, &v, Pos2::new(100., 100.)), Duration::ZERO);
        v.grid_viewer = Some(PathBuf::from("a.jpg"));
        v.viewer_press = Some((Instant::now(), Pos2::new(100., 100.)));
        // Pressed in place: the hold time; moved beyond the click slop: at once.
        assert_eq!(at(&ctx, &v, Pos2::new(103., 100.)), hold);
        assert_eq!(at(&ctx, &v, Pos2::new(130., 100.)), Duration::ZERO);
        v.lib.settings.magnify_on_move = false;
        assert_eq!(at(&ctx, &v, Pos2::new(130., 100.)), hold);
        // Magnify at once: no wait even in place.
        v.lib.settings.magnify_at_once = true;
        assert_eq!(at(&ctx, &v, Pos2::new(100., 100.)), Duration::ZERO);
    }
    #[test]
    fn hover_circle_ring_appears_near_it_and_fades_in() {
        // Inside: full opacity.
        assert_eq!(ring_alpha(-5., 60., true, 1.), Some(255));
        // Beyond the reveal distance: hidden; 0 px = only inside.
        assert_eq!(ring_alpha(61., 60., true, 1.), None);
        assert_eq!(ring_alpha(1., 0., true, 1.), None);
        // Fading in on the way, steadily brighter.
        let far = ring_alpha(50., 60., true, 1.).unwrap_or(0);
        let near = ring_alpha(10., 60., true, 1.).unwrap();
        assert!(far < near && near < 255, "{far} {near}");
        // Without fading: the same faint ring anywhere in range.
        assert_eq!(
            ring_alpha(50., 60., false, 1.),
            ring_alpha(1., 60., false, 1.)
        );
        // Opacity scales everything.
        assert_eq!(ring_alpha(-1., 60., true, 0.5), Some(127));
        // Down to the faintest visible step.
        assert_eq!(ring_alpha(-1., 60., true, 0.004), Some(1));
    }
    #[test]
    fn recently_viewed_keeps_the_last_five_newest_first_without_repeats() {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        for name in ["a", "b", "c", "b", "d", "e", "f", "f", "g"] {
            v.record_recent(Path::new(name));
        }
        let names: Vec<_> = v.recent.iter().map(|p| p.to_string_lossy()).collect();
        assert_eq!(names, ["g", "f", "e", "d", "b"]);
    }
    #[test]
    fn changing_history_limit_restarts_a_partial_view_without_losing_current_image() {
        // One image per step, so a frame leaves the build part way.
        crate::model::view_build::TEST_FILTER_STEP.with(|step| step.set(1));
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.files = (0..5000).map(|n| format!("{n}.jpg").into()).collect();
        v.current = Some(v.files[0].clone());
        v.rebuild();
        finish_view(&mut v, &ctx);
        for _ in 0..100 {
            v.navigate(true);
        }
        assert_eq!(v.nav.history_len(), 101);
        let current = v.current.clone();
        v.refresh_index_filter();
        v.poll_view(&ctx);
        assert!(v.view_pending);
        v.lib.settings.history_limit = 4;
        v.sync_history_limit();
        assert!(v.view_dirty);
        assert!(v.nav.history_len() <= 4);
        finish_view(&mut v, &ctx);
        assert_eq!(v.current, current);
        assert_eq!(v.nav.history_limit(), 4);
        assert!(v.nav.history_len() <= 4);
        v.navigate(false);
        assert_eq!(v.current, Some(v.files[99].clone()));
        v.navigate(true);
        assert_eq!(v.current, current);
    }
    #[test]
    fn history_preference_during_folder_loading_does_not_publish_an_empty_view_or_lose_preferred_image(
    ) {
        let ctx = egui::Context::default();
        let mut v = viewer(&ctx);
        v.lib.settings.history_limit = 24;
        v.loading = true;
        v.view_pending = true;
        v.current = Some("chosen.jpg".into());
        v.sync_history_limit();
        assert!(!v.view_dirty);
        assert!(v.view_build.is_none());
        v.poll_view(&ctx);
        assert!(v.loading && v.view_pending);
        assert_eq!(v.current, Some("chosen.jpg".into()));
        assert_eq!(v.nav.history_limit(), 24);
    }
}
