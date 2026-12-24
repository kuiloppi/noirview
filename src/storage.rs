use crate::model::Library;
use anyhow::{bail, Context, Result};
use chrono::{Datelike, Local, Timelike};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// Display options read before the window is created (`display.json` in
/// the data folder, written by the program when they change).
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    pub low_latency: bool,
    /// Graphics backend: "dx12", "vulkan", "opengl" or empty for automatic.
    pub backend: String,
    /// Restore the window's size and position from the last run (eframe's
    /// `app.ron`). Missing in older files: on.
    #[serde(default = "yes")]
    pub remember_window: bool,
}
fn yes() -> bool {
    true
}
/// The data folder (next to the library), for files read before the window
/// exists.
pub fn data_dir() -> Option<PathBuf> {
    Store::discover()
        .ok()
        .and_then(|s| s.path.parent().map(Path::to_path_buf))
}
pub fn write_display(data: &Path, display: &Display) -> Result<()> {
    // Never half written: unreadable, it would mean the defaults (and a
    // graphics backend that may not work on this computer).
    atomic_write(&data.join("display.json"), &serde_json::to_vec(display)?)
}
pub fn read_display() -> Display {
    data_dir()
        .and_then(|d| fs::read(d.join("display.json")).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Display {
            remember_window: true,
            low_latency: true,
            ..Default::default()
        })
}

#[derive(Clone)]
pub struct Store {
    pub path: PathBuf,
    pub exe_dir: PathBuf,
}
#[derive(Serialize, Deserialize)]
struct Backup {
    format: String,
    version: u32,
    created: String,
    library: Library,
}
/// A backup written, and what of it did not succeed (the additional location,
/// removing old backups).
#[derive(Debug)]
pub struct Written {
    pub path: PathBuf,
    pub problem: Option<String>,
}
/// Safety copies kept from before a restore.
const SAFETY_COPIES: usize = 10;
impl Store {
    pub fn discover() -> Result<Self> {
        let exe_dir = std::env::current_exe()?
            .parent()
            .context("Executable has no parent")?
            .to_path_buf();
        let data = if exe_dir.join("portable.marker").exists() {
            exe_dir.join("data")
        } else {
            directories::ProjectDirs::from("org", "NoirView", "NoirView")
                .context("Cannot locate application data")?
                .data_local_dir()
                .to_path_buf()
        };
        fs::create_dir_all(&data)
            .with_context(|| format!("Cannot make the folder {}", data.display()))?;
        Ok(Self {
            path: data.join("library.json"),
            exe_dir,
        })
    }
    /// Why nothing can be saved in the data folder: this user may not write
    /// there (unpacked in Program Files, say). Other faults, a full disk for
    /// one, can pass and are told of when something is saved.
    pub fn refused(&self) -> Option<String> {
        let data = self.path.parent()?;
        let error = tempfile::NamedTempFile::new_in(crate::model::long_path(data)).err()?;
        matches!(
            error.kind(),
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
        )
        .then(|| format!("{}\n{error}", data.display()))
    }
    pub fn load(&self) -> Result<Library> {
        let database = crate::state::database_path(self);
        if database.exists() {
            return crate::state::load(self);
        }
        self.load_legacy()
    }
    pub(crate) fn load_legacy(&self) -> Result<Library> {
        if !self.path.exists() {
            return Ok(Library {
                schema: 1,
                ..Default::default()
            });
        }
        let library: Library = serde_json::from_slice(&fs::read(&self.path)?)
            .context("Cannot read library; the original file has been preserved")?;
        if library.schema > 1 {
            bail!("This library was created by a newer version of NoirView");
        }
        Ok(library)
    }
    pub fn save(&self, library: &Library) -> Result<()> {
        crate::state::replace(self, library)
    }
    #[cfg(test)]
    pub fn backup(&self, library: &Library) -> Result<PathBuf> {
        let written = self.back_up(library)?;
        assert_eq!(written.problem, None);
        Ok(written.path)
    }
    /// A backup beside the executable, and a copy in the additional location.
    /// An error means that no backup was written; a missing additional
    /// location is a `Written::problem`.
    pub fn back_up(&self, library: &Library) -> Result<Written> {
        let bytes = backup_bytes(library)?;
        let time = Local::now().format("%Y%m%d-%H%M%S-%3f");
        let name = format!("{BACKUP_PREFIX}{time}.json");
        let primary = self.exe_dir.join("backups");
        fs::create_dir_all(&primary).context(
            "Cannot write backups beside the executable. Use a writable portable installation",
        )?;
        let path = primary.join(&name);
        atomic_write(&path, &bytes)?;
        let keep = library.settings.backup_keep;
        let mut problems = vec![];
        if let Err(e) = prune(&primary, BACKUP_PREFIX, keep) {
            problems.push(format!("Old backups could not be removed: {e:#}"));
        }
        // Several installations may use the same additional location (two
        // computers, an older version kept): each keeps and removes its own.
        let extra = &library.settings.backup_extra;
        let installation = self.installation();
        if !extra.as_os_str().is_empty() {
            let copied = fs::create_dir_all(extra)
                .map_err(anyhow::Error::from)
                .and_then(|()| {
                    atomic_write(
                        &extra.join(format!("{BACKUP_PREFIX}{installation}-{time}.json")),
                        &bytes,
                    )
                });
            match copied {
                Err(e) => problems.push(format!(
                    "No copy in the additional location {}: {e:#}",
                    extra.display()
                )),
                Ok(()) => {
                    if let Err(e) = prune_own(extra, &installation, keep) {
                        problems.push(format!(
                            "Old backups in the additional location could not be removed: {e:#}"
                        ));
                    }
                }
            }
        }
        Ok(Written {
            path,
            problem: (!problems.is_empty()).then(|| problems.join("\n")),
        })
    }
    /// This installation in the names of its backups in the additional
    /// location: 'i' and seven hex digits, by the computer and the library's
    /// place.
    fn installation(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for name in ["COMPUTERNAME", "HOSTNAME"] {
            if let Some(computer) = std::env::var_os(name) {
                hash.update(computer.as_encoded_bytes());
            }
        }
        hash.update(self.path.as_os_str().as_encoded_bytes());
        let digest: String = hash
            .finalize()
            .iter()
            .take(4)
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("i{}", &digest[..7])
    }
    /// A backup that the usual pruning leaves alone (`<prefix>-<time>.json`),
    /// in the primary backup folder or, when that cannot be written, beside
    /// the library. *Restore backup…* reads it like any other.
    pub fn backup_before(&self, library: &Library, prefix: &str) -> Result<PathBuf> {
        let bytes = backup_bytes(library)?;
        let name = format!("{prefix}-{}.json", Local::now().format("%Y%m%d-%H%M%S-%3f"));
        let primary = self.exe_dir.join("backups").join(&name);
        match atomic_write(&primary, &bytes) {
            Ok(()) => Ok(primary),
            Err(first) => {
                let beside = self
                    .path
                    .parent()
                    .context("Missing state directory")?
                    .join(&name);
                atomic_write(&beside, &bytes)
                    .with_context(|| format!("{first:#}"))
                    .map(|()| beside)
            }
        }
    }
    /// The library in a backup file, ready to be used: an older backup's
    /// keyword copies are not kept, and the marks stay with their paths (an
    /// image may have been written again, or copied to a new disk, since) or
    /// follow the images NoirView has moved since (the move history).
    pub fn read_backup(&self, path: &Path) -> Result<Library> {
        let bytes = fs::read(path)?;
        let mut made = None;
        let mut library = match serde_json::from_slice::<Backup>(&bytes) {
            Ok(backup) => {
                if backup.format != "noirview-backup"
                    || backup.version != 1
                    || backup.library.schema > 1
                {
                    bail!("Unsupported backup format");
                }
                made = chrono::DateTime::parse_from_rfc3339(&backup.created).ok();
                backup.library
            }
            // The safety copies of 0.1.164 and earlier are the library alone.
            Err(e) => safety_copy(&bytes)
                .ok_or(e)
                .context("Invalid NoirView backup")?,
        };
        library.photos.forget_keywords();
        library.keep_all_marks_by_path();
        if let (Some(made), Some(data)) = (made, self.path.parent()) {
            let plain = |p: &PathBuf| crate::model::plain_path(p);
            library.follow_moves(
                crate::move_history::read(data)
                    .iter()
                    .filter(|r| r.at >= made.timestamp())
                    .flat_map(|r| r.items.iter().map(|(a, b)| (plain(a), plain(b)))),
            );
        }
        library.photos.clear_changes();
        library.tracked_marks.clear_changes();
        library.ratings.clear_changes();
        Ok(library)
    }
    pub fn restore(&self, path: &Path, current: &Library) -> Result<Library> {
        let mut library = self.read_backup(path)?;
        // How backups are restored is chosen now, not by the backup.
        library.settings.restore_keeps_marks = current.settings.restore_keeps_marks;
        if library.settings.restore_keeps_marks {
            library.keep_newer_marks(current);
        }
        // A verified safety copy is written before changing any active state.
        let safety = self.path.with_file_name(format!(
            "before-restore-{}.json",
            Local::now().format("%Y%m%d-%H%M%S-%f")
        ));
        atomic_write(&safety, &backup_bytes(current)?)?;
        self.save(&library)?;
        if let Some(folder) = safety.parent() {
            let _ = prune(folder, "before-restore-", SAFETY_COPIES);
        }
        Ok(library)
    }
}
const BACKUP_PREFIX: &str = "noirview-";
fn backup_bytes(library: &Library) -> Result<Vec<u8>> {
    let backup = |library| {
        serde_json::to_vec_pretty(&Backup {
            format: "noirview-backup".into(),
            version: 1,
            created: Local::now().to_rfc3339(),
            library,
        })
    };
    match backup(library.clone()) {
        Ok(bytes) => Ok(bytes),
        // A path that cannot be written as text is left out, not the backup.
        Err(_) => Ok(backup(library.clone().without_unsavable_paths())?),
    }
}
fn safety_copy(bytes: &[u8]) -> Option<Library> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let library = ["schema", "settings", "photos", "tracked_marks"];
    if !library.iter().all(|key| value.get(key).is_some()) {
        return None;
    }
    serde_json::from_value::<Library>(value)
        .ok()
        .filter(|l| l.schema <= 1)
}
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("Missing parent directory")?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(crate::model::long_path(parent))?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(crate::model::long_path(path))
        .map_err(|e| e.error)?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
fn prune(folder: &Path, prefix: &str, keep: usize) -> Result<()> {
    let mut backups: Vec<_> = fs::read_dir(folder)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.starts_with(prefix) && s.ends_with(".json"))
                .unwrap_or(false)
        })
        .collect();
    backups.sort();
    let remove = backups.len().saturating_sub(keep.max(1));
    for path in backups.into_iter().take(remove) {
        fs::remove_file(path)?;
    }
    Ok(())
}
/// The oldest backups of `installation` beyond `keep` leave the additional
/// location. Those without an installation in their name (0.1.165 and
/// earlier) count as its own while no other installation's are there.
fn prune_own(folder: &Path, installation: &str, keep: usize) -> Result<()> {
    // (time, file) of the installation's own and of the older kind.
    let (mut own, mut older) = (Vec::new(), Vec::new());
    let mut others = false;
    for path in fs::read_dir(folder)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
    {
        let Some(rest) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix(BACKUP_PREFIX))
            .and_then(|s| s.strip_suffix(".json"))
        else {
            continue;
        };
        match rest.split_once('-') {
            Some((id, time)) if id == installation => own.push((time.to_owned(), path.clone())),
            Some((id, _)) if id.len() == 8 && id.starts_with('i') => others = true,
            Some((day, _)) if day.len() == 8 && day.bytes().all(|b| b.is_ascii_digit()) => {
                older.push((rest.to_owned(), path.clone()))
            }
            _ => {}
        }
    }
    if !others {
        own.append(&mut older);
    }
    own.sort();
    let remove = own.len().saturating_sub(keep.max(1));
    for (_, path) in own.into_iter().take(remove) {
        fs::remove_file(path)?;
    }
    Ok(())
}
/// Latest due local-time slot, including slots missed while the app was closed.
pub fn due_slot(lib: &Library, now: chrono::DateTime<Local>) -> Option<String> {
    let s = &lib.settings;
    if !s.backup_schedule || !s.backup_days.iter().any(|v| *v) {
        return None;
    }
    for back in 0..8 {
        let day = now.date_naive() - chrono::Duration::days(back);
        if !s.backup_days[day.weekday().num_days_from_monday() as usize] {
            continue;
        }
        if back == 0 && (now.hour(), now.minute()) < (s.backup_hour, s.backup_minute) {
            continue;
        }
        let slot = format!("{}T{:02}:{:02}", day, s.backup_hour, s.backup_minute);
        return if lib
            .last_backup_slot
            .as_ref()
            .map(|s| s < &slot)
            .unwrap_or(true)
        {
            Some(slot)
        } else {
            None
        };
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ratings::Mark;
    use std::collections::BTreeMap;
    #[test]
    fn palette_provenance_and_legacy_mixed_tags_survive_backup_restore() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            path: dir.path().join("data/library.json"),
            exe_dir: dir.path().into(),
        };
        fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        let mut lib = Library {
            schema: 1,
            ..Default::default()
        };
        lib.tags.insert("old mixed".into());
        let legacy_created = store.backup(&lib).unwrap();
        let legacy = dir.path().join("legacy-backup.json");
        fs::rename(legacy_created, &legacy).unwrap();
        lib.create_manual_tag("oma järvi".into());
        lib.settings.tags_max_width = Some(900.);
        lib.learn_tags(&std::collections::BTreeSet::from(["camera".into()]));
        lib.photos.entry("photo.jpg".into()).or_default().elite = true;
        let modern = store.backup(&lib).unwrap();
        let restored = store.restore(&modern, &Library::default()).unwrap();
        assert!(restored.is_manual_tag("oma järvi"));
        assert_eq!(restored.settings.tag_width(), 900.);
        assert!(!restored.is_manual_tag("camera"));
        assert!(!restored.is_manual_tag("old mixed"));
        assert_eq!(restored.tags, lib.tags);
        assert!(restored.photos[std::path::Path::new("photo.jpg")].elite);
        let restored = store.load().unwrap();
        assert!(restored.is_manual_tag("oma järvi"));
        // Old envelopes remain compatible; no origin is invented for the mixed palette.
        let legacy_restore = store.restore(&legacy, &lib).unwrap();
        assert_eq!(
            legacy_restore.tags,
            std::collections::BTreeSet::from(["old mixed".into()])
        );
        assert!(!legacy_restore.is_manual_tag("old mixed"));
        assert!(!store.load().unwrap().is_manual_tag("old mixed"));
    }
    #[test]
    fn installations_sharing_a_location_remove_only_their_own_backups() {
        let dir = tempfile::tempdir().unwrap();
        let extra = dir.path().join("shared");
        fs::create_dir_all(&extra).unwrap();
        for day in 1..=3 {
            // From before installations were in the names.
            fs::write(
                extra.join(format!("noirview-2026010{day}-120000-000.json")),
                b"x",
            )
            .unwrap();
        }
        fs::write(extra.join("noirview-notes.json"), b"mine").unwrap();
        let store = |name: &str| Store {
            path: dir.path().join(name).join("data/library.json"),
            exe_dir: dir.path().join(name),
        };
        let (one, two) = (store("one"), store("two"));
        assert_ne!(one.installation(), two.installation());
        let mut lib = Library {
            schema: 1,
            ..Default::default()
        };
        lib.settings.backup_extra = extra.clone();
        lib.settings.backup_keep = 2;
        let count = |part: &str| {
            fs::read_dir(&extra)
                .unwrap()
                .filter(|e| {
                    let name = e.as_ref().unwrap().file_name();
                    name.to_string_lossy().starts_with(part)
                })
                .count()
        };
        let back_up = |store: &Store| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            assert!(store.back_up(&lib).unwrap().problem.is_none());
        };
        // Alone: the older backups make room as before.
        back_up(&one);
        assert_eq!(count("noirview-20260103"), 1);
        assert_eq!(count("noirview-2026010"), 1);
        // With another there: each only its own.
        for _ in 0..3 {
            back_up(&two);
            back_up(&one);
        }
        assert_eq!(count(&format!("noirview-{}", one.installation())), 2);
        assert_eq!(count(&format!("noirview-{}", two.installation())), 2);
        assert_eq!(count("noirview-notes"), 1);
    }
    #[test]
    fn backup_roundtrip_preserves_favorites_tags_and_settings() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            path: dir.path().join("data/library.json"),
            exe_dir: dir.path().to_path_buf(),
        };
        let mut lib = Library {
            schema: 1,
            ..Default::default()
        };
        lib.tags.insert("Test & 日本語".into());
        lib.settings.hover = true;
        let path = store.backup(&lib).unwrap();
        let restored = store.restore(&path, &Library::default()).unwrap();
        assert_eq!(restored.tags, lib.tags);
        assert!(restored.settings.hover);
    }
    /// Marks restored from a backup are on the images NoirView has moved
    /// since, not where they were.
    #[test]
    fn restored_marks_follow_the_images_moved_since_the_backup() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let store = Store {
            path: data.join("library.json"),
            exe_dir: dir.path().to_path_buf(),
        };
        let at = |name: &str| dir.path().join(name);
        let mut lib = Library {
            schema: 1,
            ..Default::default()
        };
        for (name, elite) in [
            ("stays", false),
            ("moved", true),
            ("next", false),
            ("back by hand", false),
            ("before", false),
        ] {
            let m = lib.photos.entry(at(name)).or_default();
            m.favorite = true;
            m.elite = elite;
            m.identity = Some(format!("id of {name}"));
        }
        lib.sync_marks(None);
        assert_eq!(lib.tracked_marks.iter().count(), 5);
        let now = chrono::Utc::now().timestamp();
        let moved = |when: i64, items: &[(&str, &str)]| {
            let record = crate::move_history::Record {
                at: when,
                items: items.iter().map(|(a, b)| (at(a), at(b))).collect(),
            };
            crate::move_history::add(&data, record, 100).unwrap();
        };
        // A move the backup already knows of.
        moved(now - 100, &[("before", "elsewhere")]);
        let backup = store.backup(&lib).unwrap();
        // Twice; to where another marked image was; one moved back since.
        moved(
            now + 5,
            &[("moved", "on the way"), ("back by hand", "gone")],
        );
        moved(now + 6, &[("on the way", "end")]);
        moved(now + 7, &[("next", "moved")]);
        for name in [
            "stays",
            "end",
            "moved",
            "back by hand",
            "before",
            "elsewhere",
        ] {
            fs::write(at(name), b"x").unwrap();
        }
        let restored = store.restore(&backup, &lib).unwrap();
        let marks: Vec<_> = restored
            .photos
            .iter()
            .filter(|(_, m)| m.favorite)
            .map(|(p, m)| (p.file_name().unwrap().to_str().unwrap(), m.elite))
            .collect();
        assert_eq!(
            marks,
            [
                ("back by hand", false),
                ("before", false),
                ("end", true),
                ("moved", false),
                ("stays", false),
            ]
        );
        // The moved images are other files: found by their path.
        assert!(restored.photos[&at("end")].identity.is_none());
        assert!(restored.tracked_marks.get("id of moved").is_none());
        assert!(restored.tracked_marks.get("id of stays").unwrap().by_path);
        // Saved so, too.
        let saved = store.load().unwrap();
        assert!(saved.photos[&at("end")].elite && !saved.photos[&at("moved")].elite);
        assert_eq!(saved.photos.values().filter(|m| m.favorite).count(), 5);
    }
    /// Settings → Backup: marks made after the backup stay, those taken off
    /// after it come back.
    #[test]
    fn a_restored_backup_can_keep_the_marks_made_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let store = Store {
            path: data.join("library.json"),
            exe_dir: dir.path().to_path_buf(),
        };
        let at = |name: &str| dir.path().join(name);
        let mark = |lib: &mut Library, name: &str, id: &str, mark| {
            lib.set_mark(&at(name), mark);
            lib.photos.entry(at(name)).or_default().identity = Some(id.into());
        };
        let (favorite, elite) = (Some(Mark::Favorite), Some(Mark::Elite));
        let mut lib = Library {
            schema: 1,
            ..Default::default()
        };
        lib.settings.prefetch_ahead = 17;
        mark(&mut lib, "same", "1", favorite);
        mark(&mut lib, "raised", "2", favorite);
        mark(&mut lib, "taken off", "3", elite);
        mark(&mut lib, "renamed", "4", favorite);
        mark(&mut lib, "written again", "5", favorite);
        mark(&mut lib, "moved", "6", elite);
        lib.sync_marks(None);
        let backup = store.backup(&lib).unwrap();
        // What has happened since.
        lib.settings.prefetch_ahead = 3;
        mark(&mut lib, "raised", "2", elite);
        mark(&mut lib, "taken off", "3", None);
        lib.photos.remove(&at("renamed"));
        lib.sync_marks(None);
        mark(&mut lib, "new name", "4", favorite);
        lib.photos.remove(&at("written again"));
        lib.sync_marks(None);
        mark(&mut lib, "written again", "7", favorite);
        // Another image with the old name of the renamed one.
        mark(&mut lib, "renamed", "8", elite);
        lib.photos.remove(&at("moved"));
        mark(&mut lib, "moved to", "9", favorite);
        let record = crate::move_history::Record {
            at: chrono::Utc::now().timestamp() + 5,
            items: vec![(at("moved"), at("moved to"))],
        };
        crate::move_history::add(&data, record, 100).unwrap();
        mark(&mut lib, "new", "10", favorite);
        lib.sync_marks(None);
        // Replaced by another file: its mark is kept aside.
        let aside = crate::identity::MarkRecord {
            path: at("replaced"),
            favorite: true,
            elite: false,
            by_path: false,
        };
        lib.tracked_marks.set("11".into(), Some(aside.clone()));
        store.save(&lib).unwrap();
        let marks = |lib: &Library| {
            let marks = lib.photos.iter().filter_map(|(path, meta)| {
                let name = path.file_name()?.to_str()?.to_string();
                Some((name, Mark::of(meta)?, meta.identity.clone()?))
            });
            marks.collect::<Vec<_>>()
        };
        let row = |name: &str, mark: Option<Mark>, id: &str| {
            (name.to_string(), mark.unwrap(), id.to_string())
        };
        // Off: as in the backup (the moved image is seen when it is opened).
        let restored = store.restore(&backup, &lib).unwrap();
        let old = [
            row("raised", favorite, "2"),
            row("renamed", favorite, "4"),
            row("same", favorite, "1"),
            row("taken off", elite, "3"),
            row("written again", favorite, "5"),
        ];
        assert_eq!(marks(&restored), old);
        assert_eq!(restored.mark(&at("moved to")), elite);
        assert!(!restored.settings.restore_keeps_marks);

        lib.settings.restore_keeps_marks = true;
        let restored = store.restore(&backup, &lib).unwrap();
        let kept = [
            row("moved to", favorite, "9"),
            row("new", favorite, "10"),
            row("new name", favorite, "4"),
            row("raised", elite, "2"),
            row("renamed", elite, "8"),
            row("same", favorite, "1"),
            row("taken off", elite, "3"),
            row("written again", favorite, "7"),
        ];
        assert_eq!(marks(&restored), kept);
        // The settings are the backup's, but for this one.
        assert_eq!(restored.settings.prefetch_ahead, 17);
        assert!(restored.settings.restore_keeps_marks);
        // Saved so; each mark is tied to one file.
        let saved = store.load().unwrap();
        assert_eq!(marks(&saved), kept);
        let tied: BTreeMap<_, _> = (saved.tracked_marks.iter())
            .map(|(id, record)| (record.path.clone(), id.clone()))
            .collect();
        for (name, _, id) in kept {
            assert_eq!(tied[&at(&name)], id, "{name}");
        }
        assert_eq!(saved.tracked_marks.get("11"), Some(&aside));
        assert_eq!(saved.tracked_marks.iter().count(), 9);
    }
    #[test]
    fn safety_copies_can_be_restored_and_only_the_newest_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            path: dir.path().join("data/library.json"),
            exe_dir: dir.path().to_path_buf(),
        };
        let mut lib = Library {
            schema: 1,
            ..Default::default()
        };
        lib.settings.prefetch_ahead = 17;
        let backup = store.backup(&Library::default()).unwrap();
        for _ in 0..SAFETY_COPIES + 3 {
            store.restore(&backup, &lib).unwrap();
        }
        let copies: Vec<_> = fs::read_dir(dir.path().join("data"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        assert_eq!(copies.len(), SAFETY_COPIES);
        let back = store.restore(&copies[0], &Library::default()).unwrap();
        assert_eq!(back.settings.prefetch_ahead, 17);
        // As 0.1.164 and earlier wrote them: the library alone.
        let old = dir.path().join("old.json");
        fs::write(&old, serde_json::to_vec(&lib).unwrap()).unwrap();
        let back = store.restore(&old, &Library::default()).unwrap();
        assert_eq!(back.settings.prefetch_ahead, 17);
    }
    #[test]
    fn malformed_restore_never_replaces_library() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            path: dir.path().join("library.json"),
            exe_dir: dir.path().into(),
        };
        store.save(&Library::default()).unwrap();
        let old = serde_json::to_value(store.load().unwrap()).unwrap();
        let bad = dir.path().join("bad.json");
        fs::write(&bad, b"not json").unwrap();
        assert!(store.restore(&bad, &Library::default()).is_err());
        assert_eq!(old, serde_json::to_value(store.load().unwrap()).unwrap());
    }
    #[test]
    fn missed_schedule_runs_once_after_restart() {
        use chrono::TimeZone;
        let now = Local.with_ymd_and_hms(2026, 11, 6, 21, 30, 0).unwrap();
        let mut lib = Library::default();
        lib.settings.backup_schedule = true;
        lib.settings.backup_hour = 20;
        lib.settings.backup_days = [false; 7];
        lib.settings.backup_days[4] = true;
        let slot = due_slot(&lib, now).unwrap();
        assert_eq!(slot, "2026-11-06T20:00");
        lib.last_backup_slot = Some(slot);
        assert!(due_slot(&lib, now).is_none());
        let next = now + chrono::Duration::days(10);
        assert!(due_slot(&lib, next).unwrap() > lib.last_backup_slot.unwrap());
    }
}
