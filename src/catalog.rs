//! Rebuildable catalog of folders and images. The keyword cache stores its rows
//! here (`keyword_index.rs`).
//!
//! One row per folder and one per image, with integer ids. An image's path is its
//! folder's path plus its file name, so the folder prefix is stored once. Keywords
//! are kept twice inside this one database and one transaction: as text on the
//! image row for fast loading, and as a relation for keyword queries.
//!
//! Everything here can be rebuilt from the image files. Marks and settings stay in
//! the durable user database (`state.rs`). Ids are stable while the file exists
//! but are not a durable identity: a rebuilt catalog assigns new ones.
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf, MAIN_SEPARATOR},
    time::{Duration, UNIX_EPOCH},
};

#[cfg(test)]
mod scale_bench;

/// Size and modification time of one file. `modified_ns` is `None` when the time
/// is unavailable or outside the signed 64-bit nanosecond range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub modified_ns: Option<i64>,
}
/// A time as signed nanoseconds since 1970, `None` outside the i64 range.
pub fn nanos(time: std::time::SystemTime) -> Option<i64> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).ok(),
        Err(before) => i64::try_from(before.duration().as_nanos())
            .ok()
            .map(|ns| -ns),
    }
}
impl Stamp {
    pub fn from_metadata(metadata: &fs::Metadata) -> Self {
        let modified_ns =
            metadata
                .modified()
                .ok()
                .and_then(|time| match time.duration_since(UNIX_EPOCH) {
                    Ok(after) => i64::try_from(after.as_nanos()).ok(),
                    Err(before) => i64::try_from(before.duration().as_nanos())
                        .ok()
                        .map(|ns| -ns),
                });
        Self {
            size: metadata.len(),
            modified_ns,
        }
    }
}
/// What is known about one image: the file state its keywords were read at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub image: Stamp,
    pub sidecar: Option<Stamp>,
    pub tags: crate::model::Tags,
    /// The image's own rating (`xmp:Rating`).
    pub rating: Option<i8>,
}
impl Entry {
    /// Both timestamps are known, so equality with a fresh stamp proves "unchanged".
    pub fn reusable(&self) -> bool {
        self.image.modified_ns.is_some()
            && self.sidecar.is_none_or(|side| side.modified_ns.is_some())
    }
}
/// Images grouped by folder: the folder's path bytes and, for each image, its id
/// and file-name bytes.
pub type Listing = Vec<(Vec<u8>, Vec<(u32, Vec<u8>)>)>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// Images directly inside the folder.
    Children,
    /// Images in the folder and in every folder below it.
    Subtree,
}

/// Full-path bytes in the platform encoding, identical to `keyword_index::key`.
pub fn key(path: &Path) -> Vec<u8> {
    path.as_os_str().as_encoded_bytes().to_vec()
}
/// The inverse of `key` for bytes this module stored.
pub fn path_of(bytes: Vec<u8>) -> PathBuf {
    // SAFETY: every stored value was produced by `as_encoded_bytes` on this
    // platform, or by joining two such values with the ASCII separator.
    unsafe { std::ffi::OsString::from_encoded_bytes_unchecked(bytes) }.into()
}
fn split(path: &Path) -> Result<(Vec<u8>, Vec<u8>)> {
    let folder = path.parent().context("Image path has no folder")?;
    let name = path.file_name().context("Image path has no file name")?;
    Ok((key(folder), name.as_encoded_bytes().to_vec()))
}
pub(crate) fn join(folder: &[u8], name: &[u8]) -> Vec<u8> {
    let mut full = Vec::with_capacity(folder.len() + 1 + name.len());
    full.extend_from_slice(folder);
    if folder.last() != Some(&(MAIN_SEPARATOR as u8)) {
        full.push(MAIN_SEPARATOR as u8);
    }
    full.extend_from_slice(name);
    full
}
/// Half-open byte range that contains exactly the paths below `folder`.
fn below(folder: &Path) -> (Vec<u8>, Vec<u8>) {
    let mut low = key(folder);
    if low.last() != Some(&(MAIN_SEPARATOR as u8)) {
        low.push(MAIN_SEPARATOR as u8);
    }
    let mut high = low.clone();
    *high.last_mut().unwrap() += 1;
    (low, high)
}
fn encode_tags(tags: &crate::model::Tags) -> Result<String> {
    // Sorted words, the same list a `BTreeSet<String>` writes.
    Ok(serde_json::to_string(&tags.iter().collect::<Vec<_>>())?)
}
/// The stored list as shared words, borrowing the text where no word needs
/// unescaping (a folder's cache is read a million rows at a time).
fn decode_shared(text: &str) -> Result<crate::model::Tags> {
    if text == "[]" {
        return Ok(crate::model::Tags::default());
    }
    match serde_json::from_str::<Vec<&str>>(text) {
        Ok(words) => Ok(words.into_iter().collect()),
        Err(_) => Ok(serde_json::from_str::<Vec<String>>(text)?
            .into_iter()
            .collect()),
    }
}
fn decode_tags(text: &str) -> Result<BTreeSet<String>> {
    if text == "[]" {
        return Ok(BTreeSet::new());
    }
    Ok(serde_json::from_str(text)?)
}
fn as_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// 2: `images.created` (creation time in nanoseconds, from the listing).
const SCHEMA: i64 = 2;
/// Pages written to the write-ahead log before SQLite checkpoints on its own.
/// Every checkpoint waits for the disk; with the default of 1,000 pages a batch
/// of 64 images triggers one almost every time, which a hard disk answers in
/// about a tenth of a second (measured: 100,000 images took 200 s on an HDD
/// against 6 s on an SSD). 16,384 pages are 64 MiB of log.
const CHECKPOINT_PAGES: i64 = 16_384;
/// The log file is cut back to this size after a checkpoint.
const LOG_LIMIT_BYTES: i64 = 128 * 1024 * 1024;

pub struct Catalog {
    connection: Connection,
    /// Keyword ids are stable while a keyword has rows; cleared when keywords are deleted.
    keyword_ids: HashMap<String, i64>,
}
impl Catalog {
    pub fn open(path: &Path) -> Result<Self> {
        crate::state::along_with_others(|| Self::open_once(path))
    }
    fn open_once(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path).context("Cannot open the catalog")?;
        connection.busy_timeout(Duration::from_secs(2))?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            version <= SCHEMA,
            "Catalog belongs to a newer NoirView version"
        );
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS folders(
                id INTEGER PRIMARY KEY,
                path BLOB NOT NULL UNIQUE);
            CREATE TABLE IF NOT EXISTS images(
                id INTEGER PRIMARY KEY,
                folder INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
                name BLOB NOT NULL,
                size INTEGER NOT NULL,
                modified INTEGER,
                sidecar_size INTEGER,
                sidecar_modified INTEGER,
                identity TEXT,
                keywords_current INTEGER NOT NULL DEFAULT 1,
                tags TEXT NOT NULL,
                created INTEGER,
                rating INTEGER,
                UNIQUE(folder,name));
            CREATE INDEX IF NOT EXISTS images_by_identity ON images(identity)
                WHERE identity IS NOT NULL;
            CREATE TABLE IF NOT EXISTS keywords(
                id INTEGER PRIMARY KEY,
                keyword TEXT NOT NULL UNIQUE);
            CREATE TABLE IF NOT EXISTS image_keywords(
                image INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
                keyword INTEGER NOT NULL REFERENCES keywords(id),
                PRIMARY KEY(image,keyword)) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS image_keywords_by_keyword
                ON image_keywords(keyword,image);
            CREATE TABLE IF NOT EXISTS facts(name TEXT PRIMARY KEY, value TEXT NOT NULL)
                WITHOUT ROWID;",
        )?;
        if version == 1 {
            // Version 1 had no creation time; its rows stay as they are.
            connection.execute_batch("ALTER TABLE images ADD COLUMN created INTEGER;")?;
        }
        // Since 0.1.169, without a new version: earlier NoirView versions can
        // use the catalog as before (their rows count as unread here).
        let rated: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('images') WHERE name='rating')",
            [],
            |r| r.get(0),
        )?;
        if !rated {
            connection.execute_batch("ALTER TABLE images ADD COLUMN rating INTEGER;")?;
        }
        connection.pragma_update(None, "user_version", SCHEMA)?;
        connection.pragma_update(None, "wal_autocheckpoint", CHECKPOINT_PAGES)?;
        // This pragma answers with the value it set.
        connection.query_row(
            &format!("PRAGMA journal_size_limit={LOG_LIMIT_BYTES}"),
            [],
            |_| Ok(()),
        )?;
        Ok(Self {
            connection,
            keyword_ids: HashMap::new(),
        })
    }
    /// A stored fact (small values kept with the catalog).
    pub fn fact(&self, name: &str) -> Result<Option<String>> {
        Ok(self
            .connection
            .query_row("SELECT value FROM facts WHERE name=?1", [name], |r| {
                r.get(0)
            })
            .optional()?)
    }
    pub fn set_fact(&mut self, name: &str, value: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO facts(name,value) VALUES(?1,?2)
            ON CONFLICT(name) DO UPDATE SET value=excluded.value",
            [name, value],
        )?;
        Ok(())
    }
    /// Record the metadata-reader revision. When it differs from the stored one,
    /// every image keeps its row and id but its keywords count as unread.
    pub fn set_reader_revision(&mut self, revision: i64) -> Result<()> {
        if self.fact("reader_revision")? == Some(revision.to_string()) {
            return Ok(());
        }
        // Read and written at once: another window may be at it too.
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let stored: Option<String> = tx
            .query_row(
                "SELECT value FROM facts WHERE name='reader_revision'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if stored.as_deref() != Some(revision.to_string().as_str()) {
            tx.execute("UPDATE images SET keywords_current=0", [])?;
            tx.execute(
                "INSERT INTO facts(name,value) VALUES('reader_revision',?1)
                ON CONFLICT(name) DO UPDATE SET value=excluded.value",
                [revision.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    /// Insert or update images with the keywords read at the given file state.
    /// An existing image keeps its id.
    pub fn store(&mut self, rows: &[(PathBuf, Entry)]) -> Result<()> {
        let stored = self.store_rows(rows);
        if stored.is_err() {
            // Ids cached during a rolled-back transaction do not exist (or
            // will be another keyword's).
            self.keyword_ids.clear();
        }
        stored
    }
    fn store_rows(&mut self, rows: &[(PathBuf, Entry)]) -> Result<()> {
        let tx = self.connection.transaction()?;
        {
            let mut folders: HashMap<Vec<u8>, i64> = HashMap::new();
            let mut add_folder = tx.prepare_cached(
                "INSERT INTO folders(path) VALUES(?1) ON CONFLICT(path) DO NOTHING",
            )?;
            let mut folder_id = tx.prepare_cached("SELECT id FROM folders WHERE path=?1")?;
            let mut upsert = tx.prepare_cached(
                "INSERT INTO images(folder,name,size,modified,sidecar_size,sidecar_modified,keywords_current,tags,rating)
                VALUES(?1,?2,?3,?4,?5,?6,1,?7,?8)
                ON CONFLICT(folder,name) DO UPDATE SET
                    identity=CASE WHEN size=excluded.size AND modified IS excluded.modified
                        THEN identity END,
                    size=excluded.size,modified=excluded.modified,
                    sidecar_size=excluded.sidecar_size,sidecar_modified=excluded.sidecar_modified,
                    keywords_current=1,tags=excluded.tags,rating=excluded.rating
                RETURNING id",
            )?;
            let mut unlink = tx.prepare_cached("DELETE FROM image_keywords WHERE image=?1")?;
            let mut add_keyword = tx.prepare_cached(
                "INSERT INTO keywords(keyword) VALUES(?1) ON CONFLICT(keyword) DO NOTHING",
            )?;
            let mut keyword_id = tx.prepare_cached("SELECT id FROM keywords WHERE keyword=?1")?;
            let mut link = tx.prepare_cached(
                "INSERT INTO image_keywords(image,keyword) VALUES(?1,?2) ON CONFLICT DO NOTHING",
            )?;
            for (path, entry) in rows {
                let (folder, name) = split(path)?;
                let folder = match folders.get(&folder) {
                    Some(id) => *id,
                    None => {
                        add_folder.execute([&folder])?;
                        let id: i64 = folder_id.query_row([&folder], |r| r.get(0))?;
                        folders.insert(folder, id);
                        id
                    }
                };
                let image: i64 = upsert.query_row(
                    params![
                        folder,
                        name,
                        as_i64(entry.image.size),
                        entry.image.modified_ns,
                        entry.sidecar.map(|side| as_i64(side.size)),
                        entry.sidecar.and_then(|side| side.modified_ns),
                        encode_tags(&entry.tags)?,
                        entry.rating
                    ],
                    |r| r.get(0),
                )?;
                unlink.execute([image])?;
                for tag in entry.tags.iter() {
                    let keyword = match self.keyword_ids.get(tag) {
                        Some(id) => *id,
                        None => {
                            add_keyword.execute([tag])?;
                            let id: i64 = keyword_id.query_row([tag], |r| r.get(0))?;
                            self.keyword_ids.insert(tag.to_owned(), id);
                            id
                        }
                    };
                    link.execute(params![image, keyword])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
    /// Make the scope's rows match a directory listing (full path, file state
    /// and creation time from the listing): a row for each listed file that has
    /// none, unread (`keywords_current = 0`, so never a cache hit), and no rows
    /// for files no longer listed. Existing rows keep their id and keywords,
    /// and a missing creation time is filled in; one listed with another
    /// creation time is another file now (perhaps of the same size and
    /// modification time, as a copy marked otherwise is): to be read again.
    /// One transaction. Returns (added, removed).
    pub fn reconcile_listing(
        &mut self,
        folder: &Path,
        depth: Depth,
        listed: &[(PathBuf, Stamp, Option<i64>)],
    ) -> Result<(usize, usize)> {
        // What the scope holds: per full path, the row id and its creation
        // time (one query per folder).
        let scope = self.folders(folder, depth)?;
        let mut existing: HashMap<Vec<u8>, (i64, Option<i64>)> = HashMap::new();
        {
            let mut query = self
                .connection
                .prepare_cached("SELECT id,name,created FROM images WHERE folder=?1")?;
            for (id, path) in &scope {
                let mut rows = query.query([id])?;
                while let Some(row) = rows.next()? {
                    existing.insert(
                        join(path, &row.get::<_, Vec<u8>>(1)?),
                        (row.get(0)?, row.get(2)?),
                    );
                }
            }
        }
        let mut added = 0;
        let tx = self.connection.transaction()?;
        {
            let mut add_folder = tx.prepare_cached(
                "INSERT INTO folders(path) VALUES(?1) ON CONFLICT(path) DO NOTHING",
            )?;
            let mut folder_id = tx.prepare_cached("SELECT id FROM folders WHERE path=?1")?;
            // (Another window, or the background watching, may have added one
            // since the rows were asked for: it stays as it is.)
            let mut insert = tx.prepare_cached(
                "INSERT INTO images(folder,name,size,modified,keywords_current,tags,created)
                VALUES(?1,?2,?3,?4,0,'[]',?5) ON CONFLICT(folder,name) DO NOTHING",
            )?;
            let mut set_created = tx.prepare_cached("UPDATE images SET created=?2 WHERE id=?1")?;
            let mut replaced =
                tx.prepare_cached("UPDATE images SET created=?2,keywords_current=0 WHERE id=?1")?;
            let mut folders: HashMap<Vec<u8>, i64> = HashMap::new();
            for (path, stamp, born) in listed {
                // Listed: no longer stale.
                match existing.remove(&key(path)) {
                    Some((id, known)) => match (known, born) {
                        (None, Some(_)) => {
                            set_created.execute(params![id, born])?;
                        }
                        (Some(known), Some(now)) if known != *now => {
                            replaced.execute(params![id, born])?;
                        }
                        _ => {}
                    },
                    None => {
                        let (parent, name) = split(path)?;
                        let id = match folders.get(&parent) {
                            Some(id) => *id,
                            None => {
                                add_folder.execute([&parent])?;
                                let id: i64 = folder_id.query_row([&parent], |r| r.get(0))?;
                                folders.insert(parent, id);
                                id
                            }
                        };
                        added += insert.execute(params![
                            id,
                            name,
                            as_i64(stamp.size),
                            stamp.modified_ns,
                            born
                        ])?;
                    }
                }
            }
            // What is left was not listed.
            let mut delete = tx.prepare_cached("DELETE FROM images WHERE id=?1")?;
            for (id, _) in existing.values() {
                delete.execute([id])?;
            }
            if !existing.is_empty() {
                let mut empty = tx.prepare_cached(
                    "DELETE FROM folders WHERE id=?1
                    AND NOT EXISTS(SELECT 1 FROM images WHERE folder=?1)",
                )?;
                for (id, _) in &scope {
                    empty.execute([id])?;
                }
            }
        }
        tx.commit()?;
        Ok((added, existing.len()))
    }
    /// Images whose keywords are current, keyed by full-path bytes.
    pub fn load(&self, folder: &Path, depth: Depth) -> Result<HashMap<Vec<u8>, Entry>> {
        let mut result = HashMap::new();
        self.scan(folder, depth, true, |_, path, entry| {
            result.insert(path, entry);
        })?;
        Ok(result)
    }
    /// Every image of the scope with its id, including images whose keywords are
    /// not current. Order is unspecified.
    pub fn ids(&self, folder: &Path, depth: Depth) -> Result<Vec<(u32, Vec<u8>)>> {
        let mut result = Vec::new();
        self.scan(folder, depth, false, |id, path, _| {
            result.push((id, path));
        })?;
        Ok(result)
    }
    /// Every image of the scope grouped by folder. Order is unspecified.
    pub fn listing(&self, folder: &Path, depth: Depth) -> Result<Listing> {
        let mut result = Vec::new();
        for (folder_id, folder_path) in self.folders(folder, depth)? {
            let mut query = self
                .connection
                .prepare_cached("SELECT id,name FROM images WHERE folder=?1")?;
            let mut rows = query.query([folder_id])?;
            let mut images = Vec::new();
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                images.push((
                    u32::try_from(id).context("Catalog id out of range; rebuild the catalog")?,
                    row.get(1)?,
                ));
            }
            result.push((folder_path, images));
        }
        Ok(result)
    }
    /// Catalog id and the value `key` sorts by, for each image of the scope
    /// (file size, modification or creation time in nanoseconds); nothing for
    /// Name and Type.
    pub fn sort_values(
        &self,
        folder: &Path,
        depth: Depth,
        key: crate::sorting::SortKey,
    ) -> Result<Vec<(u32, Option<i64>)>> {
        use crate::sorting::SortKey;
        let column = match key {
            SortKey::Size => "size",
            SortKey::Modified => "modified",
            SortKey::Created => "created",
            SortKey::Name | SortKey::Type => return Ok(Vec::new()),
        };
        let mut result = Vec::new();
        let mut query = self
            .connection
            .prepare_cached(&format!("SELECT id,{column} FROM images WHERE folder=?1"))?;
        for (folder_id, _) in self.folders(folder, depth)? {
            let mut rows = query.query([folder_id])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                result.push((
                    u32::try_from(id).context("Catalog id out of range; rebuild the catalog")?,
                    row.get(1)?,
                ));
            }
        }
        Ok(result)
    }
    fn scan(
        &self,
        folder: &Path,
        depth: Depth,
        current_only: bool,
        mut each: impl FnMut(u32, Vec<u8>, Entry),
    ) -> Result<()> {
        for (folder_id, folder_path) in self.folders(folder, depth)? {
            let mut query = self.connection.prepare_cached(
                "SELECT id,name,size,modified,sidecar_size,sidecar_modified,tags,keywords_current,rating
                FROM images WHERE folder=?1",
            )?;
            let mut rows = query.query([folder_id])?;
            while let Some(row) = rows.next()? {
                if current_only && !row.get::<_, bool>(7)? {
                    continue;
                }
                let id: i64 = row.get(0)?;
                let name: Vec<u8> = row.get(1)?;
                let sidecar_size: Option<i64> = row.get(4)?;
                each(
                    u32::try_from(id).context("Catalog id out of range; rebuild the catalog")?,
                    join(&folder_path, &name),
                    Entry {
                        image: Stamp {
                            size: row.get::<_, i64>(2)? as u64,
                            modified_ns: row.get(3)?,
                        },
                        sidecar: match sidecar_size {
                            Some(size) => Some(Stamp {
                                size: size as u64,
                                modified_ns: row.get(5)?,
                            }),
                            None => None,
                        },
                        tags: decode_shared(row.get_ref(6)?.as_str()?)?,
                        rating: row.get(8)?,
                    },
                );
            }
        }
        Ok(())
    }
    fn folders(&self, folder: &Path, depth: Depth) -> Result<Vec<(i64, Vec<u8>)>> {
        let mut found = Vec::new();
        let exact = key(folder);
        if let Some(id) = self
            .connection
            .prepare_cached("SELECT id FROM folders WHERE path=?1")?
            .query_row([&exact], |r| r.get::<_, i64>(0))
            .optional()?
        {
            found.push((id, exact));
        }
        if depth == Depth::Subtree {
            let (low, high) = below(folder);
            let mut query = self
                .connection
                .prepare_cached("SELECT id,path FROM folders WHERE path>=?1 AND path<?2")?;
            let mut rows = query.query(params![low, high])?;
            while let Some(row) = rows.next()? {
                found.push((row.get(0)?, row.get(1)?));
            }
        }
        Ok(found)
    }
    /// For a consistency check: every image in the scope with current
    /// keywords, its `tags` text and its keyword relation (read only).
    pub fn tag_rows(&self, folder: &Path, depth: Depth) -> Result<TagRows> {
        let mut found = HashMap::new();
        for (id, path) in self.folders(folder, depth)? {
            let mut names = HashMap::new();
            let mut images = self.connection.prepare_cached(
                "SELECT id,name,tags FROM images WHERE folder=?1 AND keywords_current=1",
            )?;
            let mut rows = images.query([id])?;
            while let Some(row) = rows.next()? {
                let full = join(&path, &row.get::<_, Vec<u8>>(1)?);
                names.insert(row.get::<_, i64>(0)?, full.clone());
                found.insert(
                    full,
                    (decode_tags(&row.get::<_, String>(2)?)?, BTreeSet::new()),
                );
            }
            let mut relation = self.connection.prepare_cached(
                "SELECT ik.image,k.keyword FROM image_keywords ik
                JOIN keywords k ON k.id=ik.keyword JOIN images i ON i.id=ik.image
                WHERE i.folder=?1 AND i.keywords_current=1",
            )?;
            let mut rows = relation.query([id])?;
            while let Some(row) = rows.next()? {
                if let Some(entry) = names
                    .get(&row.get::<_, i64>(0)?)
                    .and_then(|full| found.get_mut(full))
                {
                    entry.1.insert(row.get(1)?);
                }
            }
        }
        Ok(found)
    }
    /// One image with current keywords, or `None`.
    pub fn get(&self, path: &Path) -> Result<Option<Entry>> {
        let (folder, name) = split(path)?;
        let row = self
            .connection
            .prepare_cached(
                "SELECT i.size,i.modified,i.sidecar_size,i.sidecar_modified,i.tags,i.rating
                FROM images i JOIN folders f ON f.id=i.folder
                WHERE f.path=?1 AND i.name=?2 AND i.keywords_current=1",
            )?
            .query_row(params![folder, name], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<i8>>(5)?,
                ))
            })
            .optional()?;
        row.map(
            |(size, modified_ns, sidecar_size, sidecar_modified, tags, rating)| {
                Ok(Entry {
                    image: Stamp {
                        size: size as u64,
                        modified_ns,
                    },
                    sidecar: sidecar_size.map(|size| Stamp {
                        size: size as u64,
                        modified_ns: sidecar_modified,
                    }),
                    tags: decode_shared(&tags)?,
                    rating,
                })
            },
        )
        .transpose()
    }
    /// Delete the scope's images that are not in `valid` (full-path bytes) and
    /// folders left without images. Returns the number of images deleted.
    pub fn retain(
        &mut self,
        folder: &Path,
        depth: Depth,
        valid: &HashSet<Vec<u8>>,
    ) -> Result<usize> {
        let stale: Vec<u32> = self
            .ids(folder, depth)?
            .into_iter()
            .filter(|(_, path)| !valid.contains(path))
            .map(|(id, _)| id)
            .collect();
        let scope = self.folders(folder, depth)?;
        let tx = self.connection.transaction()?;
        {
            let mut delete = tx.prepare_cached("DELETE FROM images WHERE id=?1")?;
            for id in &stale {
                delete.execute([id])?;
            }
            let mut empty = tx.prepare_cached(
                "DELETE FROM folders WHERE id=?1
                AND NOT EXISTS(SELECT 1 FROM images WHERE folder=?1)",
            )?;
            for (id, _) in &scope {
                empty.execute([id])?;
            }
        }
        tx.commit()?;
        Ok(stale.len())
    }
    pub fn remove(&mut self, path: &Path) -> Result<bool> {
        let (folder, name) = split(path)?;
        Ok(self.connection.execute(
            "DELETE FROM images WHERE name=?2 AND folder=(SELECT id FROM folders WHERE path=?1)",
            params![folder, name],
        )? > 0)
    }
    /// Forget everything in the scope.
    pub fn clear(&mut self, folder: &Path, depth: Depth) -> Result<()> {
        self.retain(folder, depth, &HashSet::new()).map(|_| ())
    }
    /// Move the write-ahead log into the database file and wait for the disk.
    /// Call at a natural pause, such as the end of an indexing pass; closing the
    /// last connection does the same.
    /// Whether the database file is sound (SQLite's quick check). Only a
    /// finding of damage says no: a check that could not run (the file
    /// busy in another NoirView process) says nothing.
    pub fn sound(&self) -> bool {
        damage_found(&self.connection) != Some(true)
    }
    pub fn checkpoint(&self) -> Result<()> {
        self.connection
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }
    /// Remove keywords no image uses. Call occasionally, not per batch.
    pub fn drop_unused_keywords(&mut self) -> Result<usize> {
        self.keyword_ids.clear();
        Ok(self.connection.execute(
            "DELETE FROM keywords WHERE NOT EXISTS
                (SELECT 1 FROM image_keywords WHERE keyword=keywords.id)",
            [],
        )?)
    }
    /// The remembered file identities of the scope with the file state they
    /// belong to (an identity is cleared when that state changes).
    pub fn identities(
        &self,
        folder: &Path,
        depth: Depth,
    ) -> Result<HashMap<Vec<u8>, (String, Stamp)>> {
        let mut found = HashMap::new();
        let mut query = self.connection.prepare_cached(
            "SELECT name,identity,size,modified FROM images
            WHERE folder=?1 AND identity IS NOT NULL",
        )?;
        for (id, path) in self.folders(folder, depth)? {
            let mut rows = query.query([id])?;
            while let Some(row) = rows.next()? {
                found.insert(
                    join(&path, &row.get::<_, Vec<u8>>(0)?),
                    (
                        row.get(1)?,
                        Stamp {
                            size: row.get::<_, i64>(2)? as u64,
                            modified_ns: row.get(3)?,
                        },
                    ),
                );
            }
        }
        Ok(found)
    }
    /// Remember identities (or forget them, `None`) in one transaction.
    /// Returns how many rows existed to take them.
    pub fn set_identities(&mut self, rows: &[(PathBuf, Option<String>)]) -> Result<usize> {
        let tx = self.connection.transaction()?;
        let mut changed = 0;
        {
            let mut update = tx.prepare_cached(
                "UPDATE images SET identity=?3
                WHERE name=?2 AND folder=(SELECT id FROM folders WHERE path=?1)",
            )?;
            for (path, identity) in rows {
                let (folder, name) = split(path)?;
                changed += update.execute(params![folder, name, identity])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }
    pub fn set_identity(&mut self, path: &Path, identity: Option<&str>) -> Result<bool> {
        let (folder, name) = split(path)?;
        Ok(self.connection.execute(
            "UPDATE images SET identity=?3
            WHERE name=?2 AND folder=(SELECT id FROM folders WHERE path=?1)",
            params![folder, name, identity],
        )? > 0)
    }
    /// Ids of all images carrying the keyword, ascending.
    pub fn ids_with_keyword(&self, keyword: &str) -> Result<Vec<u32>> {
        let mut query = self.connection.prepare_cached(
            "SELECT ik.image FROM image_keywords ik JOIN keywords k ON k.id=ik.keyword
            WHERE k.keyword=?1 ORDER BY ik.image",
        )?;
        let rows = query.query_map([keyword], |r| r.get::<_, i64>(0))?;
        rows.map(|id| u32::try_from(id?).context("Catalog id out of range"))
            .collect()
    }
    /// Copy rows from a version-1 `keyword-index.sqlite3` whose reader revision is
    /// `reader_revision`. The source is opened read-only and never changed. When
    /// several scopes hold the same path, a row with known timestamps wins.
    pub fn import_keyword_index(&mut self, source: &Path, reader_revision: i64) -> Result<usize> {
        #[derive(serde::Deserialize)]
        struct OldStamp {
            len: u64,
            modified: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct OldFingerprint {
            image: OldStamp,
            sidecar: Option<OldStamp>,
        }
        fn stamp(old: OldStamp) -> Stamp {
            Stamp {
                size: old.len,
                modified_ns: old.modified.and_then(|text| text.parse().ok()),
            }
        }
        let old = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let revision: Option<i64> = old
            .query_row("SELECT revision FROM reader_revision LIMIT 1", [], |r| {
                r.get(0)
            })
            .optional()
            .unwrap_or(None);
        if revision != Some(reader_revision) {
            return Ok(0);
        }
        let mut merged: HashMap<Vec<u8>, Entry> = HashMap::new();
        {
            let mut query = old.prepare("SELECT path,stamp,tags FROM keyword_index")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let path: Vec<u8> = row.get(0)?;
                let Ok(fingerprint) =
                    serde_json::from_str::<OldFingerprint>(&row.get::<_, String>(1)?)
                else {
                    continue;
                };
                let Ok(tags) = decode_shared(&row.get::<_, String>(2)?) else {
                    continue;
                };
                let entry = Entry {
                    rating: None,
                    image: stamp(fingerprint.image),
                    sidecar: fingerprint.sidecar.map(stamp),
                    tags,
                };
                if entry.reusable() || !merged.contains_key(&path) {
                    merged.insert(path, entry);
                }
            }
        }
        let rows: Vec<_> = merged
            .into_iter()
            .map(|(path, entry)| (path_of(path), entry))
            .collect();
        for batch in rows.chunks(1024) {
            self.store(batch)?;
        }
        Ok(rows.len())
    }
}

/// Per image (full-path bytes): its keyword text and its keyword relation.
pub type TagRows = HashMap<Vec<u8>, (BTreeSet<String>, BTreeSet<String>)>;
/// What a consistency check found (`Settings → Folders & tags`).
#[derive(Debug, Default, PartialEq)]
pub struct Check {
    pub images: usize,
    /// Keywords shown in NoirView differ from the catalog's.
    pub shown_differs: Vec<(PathBuf, BTreeSet<String>, BTreeSet<String>)>,
    /// The catalog's keyword text and keyword relation disagree.
    pub relation_differs: Vec<PathBuf>,
    /// In the folder's list, not (or not yet) in the catalog.
    pub missing: Vec<PathBuf>,
    /// In the catalog, not in the folder's list.
    pub extra: Vec<PathBuf>,
}
impl Check {
    /// Compares the folder's images and their shown keywords with the
    /// catalog's rows. Changes nothing.
    pub fn compare(files: &[(PathBuf, BTreeSet<String>)], mut rows: TagRows) -> Self {
        let mut check = Self {
            images: files.len(),
            ..Self::default()
        };
        for (path, shown) in files {
            match rows.remove(&key(path)) {
                None => check.missing.push(path.clone()),
                Some((tags, relation)) => {
                    if &tags != shown {
                        check
                            .shown_differs
                            .push((path.clone(), shown.clone(), tags.clone()));
                    }
                    if tags != relation {
                        check.relation_differs.push(path.clone());
                    }
                }
            }
        }
        check.extra = rows.into_keys().map(path_of).collect();
        check.extra.sort();
        check
    }
    /// Another folder's check added (the watched folders checked one by
    /// one).
    pub fn merge(&mut self, other: Self) {
        self.images += other.images;
        self.shown_differs.extend(other.shown_differs);
        self.relation_differs.extend(other.relation_differs);
        self.missing.extend(other.missing);
        self.extra.extend(other.extra);
        self.extra.sort();
        self.extra.dedup();
    }
    pub fn is_clean(&self) -> bool {
        self.shown_differs.is_empty()
            && self.relation_differs.is_empty()
            && self.missing.is_empty()
            && self.extra.is_empty()
    }
    /// A short report with the first few differences of each kind.
    pub fn report(&self) -> String {
        let mut text = format!(
            "{} image(s) checked.\nKeywords shown ≠ catalog: {}\nCatalog keywords ≠ keyword relation: {}\nNot in the catalog: {}\nIn the catalog, not in the folder: {}",
            self.images,
            self.shown_differs.len(),
            self.relation_differs.len(),
            self.missing.len(),
            self.extra.len()
        );
        let name = |p: &PathBuf| p.display().to_string();
        let list = |text: &mut String, title: &str, items: Vec<String>| {
            if !items.is_empty() {
                text.push_str(&format!("\n\n{title}:"));
                for item in items.iter().take(5) {
                    text.push_str(&format!("\n  {item}"));
                }
                if items.len() > 5 {
                    text.push_str(&format!("\n  … and {} more", items.len() - 5));
                }
            }
        };
        let tags = |t: &BTreeSet<String>| t.iter().cloned().collect::<Vec<_>>().join(", ");
        list(
            &mut text,
            "Keywords shown ≠ catalog",
            self.shown_differs
                .iter()
                .map(|(p, shown, tags_)| {
                    format!(
                        "{} — shown [{}], catalog [{}]",
                        name(p),
                        tags(shown),
                        tags(tags_)
                    )
                })
                .collect(),
        );
        list(
            &mut text,
            "Catalog keywords ≠ keyword relation",
            self.relation_differs.iter().map(name).collect(),
        );
        list(
            &mut text,
            "Not in the catalog",
            self.missing.iter().map(name).collect(),
        );
        list(
            &mut text,
            "In the catalog, not in the folder",
            self.extra.iter().map(name).collect(),
        );
        if self.is_clean() {
            text.push_str("\n\nNo differences.");
        }
        text
    }
}

/// Rows waiting to be stored together. Each commit rewrites every index page it
/// touches, and keyword relations of a few images are spread over many pages, so
/// many small commits write far more than the data they add: measured on a hard
/// disk, 100,000 images took 55 s in batches of 64 and 10 s in batches of 1,024.
/// Rows held here are not visible to `Catalog::load` or `get` until flushed, and
/// are lost if the program stops first; they are then simply read again.
#[derive(Default)]
pub struct Pending {
    rows: Vec<(PathBuf, Entry)>,
    oldest: Option<std::time::Instant>,
}
impl Pending {
    pub const ROWS: usize = 1024;
    pub const AGE: Duration = Duration::from_secs(2);

    pub fn push(&mut self, path: PathBuf, entry: Entry, now: std::time::Instant) {
        self.oldest.get_or_insert(now);
        self.rows.push((path, entry));
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    /// Enough rows have gathered, or the oldest has waited long enough.
    pub fn due(&self, now: std::time::Instant) -> bool {
        self.rows.len() >= Self::ROWS
            || self
                .oldest
                .is_some_and(|oldest| now.duration_since(oldest) >= Self::AGE)
    }
    /// Store everything in one transaction. On failure the rows are kept.
    pub fn flush(&mut self, catalog: &mut Catalog) -> Result<usize> {
        if self.rows.is_empty() {
            return Ok(0);
        }
        catalog.store(&self.rows)?;
        self.oldest = None;
        Ok(std::mem::take(&mut self.rows).len())
    }
}

/// SQLite's quick check of a database: `Some(true)` when it finds damage
/// (or the file is not a database), `Some(false)` when sound, `None` when
/// the check could not run (busy or locked by another process, an I/O
/// error): then nothing may be removed.
pub fn damage_found(connection: &Connection) -> Option<bool> {
    match connection.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0)) {
        Ok(answer) => Some(answer != "ok"),
        Err(rusqlite::Error::SqliteFailure(e, _))
            if matches!(
                e.code,
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
            ) =>
        {
            Some(true)
        }
        Err(_) => None,
    }
}

/// Another connection (or process) holds the database for a moment.
pub fn is_busy(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(cause.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::SqliteFailure(e, _))
            if matches!(
                e.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ))
    })
}
/// `damage_found`, given up (`None`) after `limit`: the check reads the
/// whole file.
pub fn damage_found_within(connection: &Connection, limit: Duration) -> Option<bool> {
    let handle = connection.get_interrupt_handle();
    let (done, waiting) = std::sync::mpsc::channel::<()>();
    let timer = std::thread::spawn(move || {
        if waiting.recv_timeout(limit) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            handle.interrupt();
        }
    });
    let found = damage_found(connection);
    drop(done);
    let _ = timer.join();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(size: u64, tags: &[&str]) -> Entry {
        Entry {
            rating: None,
            image: Stamp {
                size,
                modified_ns: Some(1_700_000_000_000_000_000),
            },
            sidecar: None,
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
        }
    }
    fn catalog(dir: &Path) -> Catalog {
        Catalog::open(&dir.join("catalog.sqlite3")).unwrap()
    }
    fn paths(found: &[(u32, Vec<u8>)]) -> BTreeSet<PathBuf> {
        found.iter().map(|(_, p)| path_of(p.clone())).collect()
    }
    /// The window and the background watching, or two windows, list the same
    /// new folder at the same moment.
    #[test]
    fn a_folder_listed_twice_at_once_is_catalogued_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut both = [catalog(dir.path()), catalog(dir.path())];
        let stamp = Stamp {
            size: 1,
            modified_ns: Some(1),
        };
        for round in 0..60 {
            let folder = dir.path().join(format!("{round}"));
            let listed: Vec<_> = (0..40)
                .map(|i| (folder.join(format!("{i}.jpg")), stamp, Some(1)))
                .collect();
            let begin = std::sync::Barrier::new(2);
            let added: usize = std::thread::scope(|s| {
                let threads = both.each_mut().map(|c| {
                    let (begin, folder, listed) = (&begin, &folder, &listed);
                    s.spawn(move || {
                        begin.wait();
                        c.reconcile_listing(folder, Depth::Children, listed)
                    })
                });
                (threads.into_iter())
                    .map(|t| t.join().unwrap().unwrap().0)
                    .sum()
            });
            assert_eq!(added, 40);
            assert_eq!(both[0].ids(&folder, Depth::Children).unwrap().len(), 40);
        }
    }
    #[test]
    fn a_store_that_fails_in_the_middle_leaves_no_stale_keyword_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite3");
        let mut catalog = Catalog::open(&path).unwrap();
        let control = Connection::open(&path).unwrap();
        control
            .execute_batch(
                "CREATE TRIGGER full BEFORE INSERT ON image_keywords
                WHEN (SELECT count(*) FROM image_keywords)>=1
                BEGIN SELECT RAISE(ABORT,'disk full'); END",
            )
            .unwrap();
        let rows = [
            (PathBuf::from("/x/a.jpg"), entry(1, &["alpha"])),
            (PathBuf::from("/x/b.jpg"), entry(1, &["beta"])),
        ];
        assert!(catalog.store(&rows).is_err());
        control.execute_batch("DROP TRIGGER full").unwrap();
        catalog.store(&rows[1..]).unwrap();
        catalog.store(&rows).unwrap();
        let (alpha, beta) = (
            catalog.ids_with_keyword("alpha").unwrap(),
            catalog.ids_with_keyword("beta").unwrap(),
        );
        assert!(alpha.len() == 1 && beta.len() == 1 && alpha != beta);
    }
    #[test]
    fn children_and_subtree_scopes_do_not_leak_into_similarly_named_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("photos");
        let files = [
            root.join("a.jpg"),
            root.join("trip").join("b.jpg"),
            root.join("trip").join("day 1").join("c.jpg"),
            dir.path().join("photos-old").join("d.jpg"),
        ];
        let mut c = catalog(dir.path());
        c.store(
            &files
                .iter()
                .map(|p| (p.clone(), entry(1, &["x"])))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            paths(&c.ids(&root, Depth::Children).unwrap()),
            BTreeSet::from([files[0].clone()])
        );
        assert_eq!(
            paths(&c.ids(&root, Depth::Subtree).unwrap()),
            files[..3].iter().cloned().collect()
        );
        assert_eq!(
            paths(&c.ids(&root.join("trip"), Depth::Subtree).unwrap()),
            files[1..3].iter().cloned().collect()
        );
        assert_eq!(c.load(&root, Depth::Subtree).unwrap().len(), 3);
        assert!(c
            .ids(&dir.path().join("missing"), Depth::Subtree)
            .unwrap()
            .is_empty());
    }
    #[test]
    fn storing_again_keeps_the_id_and_replaces_stamps_and_keyword_relations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("夜 & city").join("kuva ä.png");
        let mut c = catalog(dir.path());
        c.store(&[(path.clone(), entry(10, &["night", "日本語"]))])
            .unwrap();
        let id = c.ids(path.parent().unwrap(), Depth::Children).unwrap()[0].0;
        assert_eq!(c.ids_with_keyword("night").unwrap(), vec![id]);
        let mut changed = entry(11, &["city"]);
        changed.sidecar = Some(Stamp {
            size: 7,
            modified_ns: None,
        });
        c.store(&[(path.clone(), changed.clone())]).unwrap();
        assert_eq!(
            c.ids(path.parent().unwrap(), Depth::Children).unwrap()[0].0,
            id
        );
        assert_eq!(c.get(&path).unwrap(), Some(changed.clone()));
        assert!(!changed.reusable());
        assert!(c.ids_with_keyword("night").unwrap().is_empty());
        assert_eq!(c.ids_with_keyword("city").unwrap(), vec![id]);
        assert_eq!(c.drop_unused_keywords().unwrap(), 2);
        // The keyword-id cache was reset with the deletion.
        c.store(&[(path.clone(), entry(12, &["night"]))]).unwrap();
        assert_eq!(c.ids_with_keyword("night").unwrap(), vec![id]);
    }
    #[test]
    fn keywords_needing_escapes_come_back_as_the_same_shared_words() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        let mut c = catalog(dir.path());
        let odd = entry(1, &["say \"hi\"", "back\\slash", "line\nbreak", "plain"]);
        c.store(&[(path.clone(), odd.clone())]).unwrap();
        let back = c.get(&path).unwrap().unwrap();
        assert_eq!(back, odd);
        assert!(back.tags.contains("say \"hi\""));
        assert!(back.tags.contains("plain"));
        // The stored text is the list a set of strings writes.
        assert_eq!(
            encode_tags(&odd.tags).unwrap(),
            serde_json::to_string(&odd.tags.iter().collect::<BTreeSet<_>>()).unwrap()
        );
    }
    #[test]
    fn retain_remove_and_clear_respect_the_scope() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("photos");
        let (a, b, deep) = (
            root.join("a.jpg"),
            root.join("b.jpg"),
            root.join("sub").join("c.jpg"),
        );
        let mut c = catalog(dir.path());
        c.store(&[
            (a.clone(), entry(1, &["t"])),
            (b.clone(), entry(1, &["t"])),
            (deep.clone(), entry(1, &["t"])),
        ])
        .unwrap();
        // Non-recursive pruning with only `a` valid must not touch the subfolder.
        assert_eq!(
            c.retain(&root, Depth::Children, &HashSet::from([key(&a)]))
                .unwrap(),
            1
        );
        assert_eq!(
            paths(&c.ids(&root, Depth::Subtree).unwrap()),
            BTreeSet::from([a.clone(), deep.clone()])
        );
        assert_eq!(c.ids_with_keyword("t").unwrap().len(), 2);
        assert!(c.remove(&deep).unwrap());
        assert!(!c.remove(&deep).unwrap());
        c.clear(&root, Depth::Subtree).unwrap();
        assert!(c.ids(&root, Depth::Subtree).unwrap().is_empty());
        assert!(c.ids_with_keyword("t").unwrap().is_empty());
        let folders: i64 = c
            .connection
            .query_row("SELECT count(*) FROM folders", [], |r| r.get(0))
            .unwrap();
        assert_eq!(folders, 0); // clearing a scope also drops its emptied folders
    }
    #[test]
    fn a_new_reader_revision_hides_keywords_but_keeps_rows_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        {
            let mut c = catalog(dir.path());
            c.set_reader_revision(3).unwrap();
            c.store(&[(path.clone(), entry(1, &["t"]))]).unwrap();
            c.set_identity(&path, Some("unix:1:2:3")).unwrap();
            c.set_reader_revision(3).unwrap();
            assert!(c.get(&path).unwrap().is_some());
        }
        let mut c = catalog(dir.path());
        let id = c.ids(dir.path(), Depth::Children).unwrap()[0].0;
        c.set_reader_revision(4).unwrap();
        assert!(c.get(&path).unwrap().is_none());
        assert!(c.load(dir.path(), Depth::Children).unwrap().is_empty());
        assert_eq!(c.ids(dir.path(), Depth::Children).unwrap()[0].0, id);
        c.store(&[(path.clone(), entry(1, &["t"]))]).unwrap();
        assert!(c.get(&path).unwrap().is_some());
        let identity: Option<String> = c
            .connection
            .query_row("SELECT identity FROM images", [], |r| r.get(0))
            .unwrap();
        assert_eq!(identity.as_deref(), Some("unix:1:2:3"));
    }
    #[test]
    fn reconciling_a_listing_adds_and_drops_exactly_those_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = catalog(dir.path());
        let folder = dir.path().join("photos");
        let path = |n: &str| folder.join(n);
        c.store(&[
            (path("kept.jpg"), entry(1, &["a"])),
            (path("gone.jpg"), entry(2, &["b"])),
        ])
        .unwrap();
        let kept_id = c
            .ids(&folder, Depth::Children)
            .unwrap()
            .into_iter()
            .find(|(_, p)| *p == key(&path("kept.jpg")))
            .unwrap()
            .0;
        let stamp = |size| Stamp {
            size,
            modified_ns: Some(5),
        };
        let listed = vec![
            (path("kept.jpg"), stamp(1), Some(111)),
            (path("new1.jpg"), stamp(3), Some(222)),
            (path("new2.jpg"), stamp(4), None),
        ];
        assert_eq!(
            c.reconcile_listing(&folder, Depth::Children, &listed)
                .unwrap(),
            (2, 1)
        );
        let ids = c.ids(&folder, Depth::Children).unwrap();
        let names: BTreeSet<Vec<u8>> = ids.iter().map(|(_, p)| p.clone()).collect();
        assert_eq!(
            names,
            ["kept.jpg", "new1.jpg", "new2.jpg"]
                .iter()
                .map(|n| key(&path(n)))
                .collect()
        );
        // The kept image keeps its id and keywords; new rows are unread.
        assert!(ids.contains(&(kept_id, key(&path("kept.jpg")))));
        let loaded = c.load(&folder, Depth::Children).unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[&key(&path("kept.jpg"))].tags.contains("a"));
        assert!(c.get(&path("new1.jpg")).unwrap().is_none());
        // Creation times: filled for the kept row, stored for the new ones.
        let created = |n: &str| -> Option<i64> {
            c.connection
                .query_row(
                    "SELECT created FROM images WHERE name=?1",
                    [n.as_bytes()],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(created("kept.jpg"), Some(111));
        assert_eq!(created("new1.jpg"), Some(222));
        assert_eq!(created("new2.jpg"), None);
        // Another file in its place (its creation time tells, not its size or
        // date): the row stays, to be read again.
        let mut other = listed.clone();
        other[0].2 = Some(112);
        let reconcile = |c: &mut Catalog, listed: &[(PathBuf, Stamp, Option<i64>)]| {
            c.reconcile_listing(&folder, Depth::Children, listed)
                .unwrap()
        };
        assert_eq!(reconcile(&mut c, &other), (0, 0));
        assert!(c.get(&path("kept.jpg")).unwrap().is_none());
        c.store(&[(path("kept.jpg"), entry(1, &["a"]))]).unwrap();
        // The same one, or no creation time told: as it was.
        assert_eq!(reconcile(&mut c, &other), (0, 0));
        other[0].2 = None;
        assert_eq!(reconcile(&mut c, &other), (0, 0));
        assert!(c.get(&path("kept.jpg")).unwrap().is_some());
        let created = |n: &str| -> Option<i64> {
            c.connection
                .query_row(
                    "SELECT created FROM images WHERE name=?1",
                    [n.as_bytes()],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(created("kept.jpg"), Some(112));
        // Reading an unread row's keywords makes it current, same id.
        let new_id = ids
            .iter()
            .find(|(_, p)| *p == key(&path("new1.jpg")))
            .unwrap()
            .0;
        c.store(&[(path("new1.jpg"), entry(3, &["c"]))]).unwrap();
        assert!(c.get(&path("new1.jpg")).unwrap().is_some());
        assert!(c
            .ids(&folder, Depth::Children)
            .unwrap()
            .contains(&(new_id, key(&path("new1.jpg")))));
        // Nothing changed: nothing added or removed.
        assert_eq!(
            c.reconcile_listing(&folder, Depth::Children, &listed)
                .unwrap(),
            (0, 0)
        );
    }
    #[test]
    fn a_version_1_catalog_gains_creation_times_and_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("catalog.sqlite3");
        {
            let c = Connection::open(&file).unwrap();
            c.execute_batch(
                "CREATE TABLE folders(id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE);
                CREATE TABLE images(id INTEGER PRIMARY KEY,
                    folder INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
                    name BLOB NOT NULL, size INTEGER NOT NULL, modified INTEGER,
                    sidecar_size INTEGER, sidecar_modified INTEGER, identity TEXT,
                    keywords_current INTEGER NOT NULL DEFAULT 1, tags TEXT NOT NULL,
                    UNIQUE(folder,name));
                PRAGMA user_version=1;",
            )
            .unwrap();
            c.execute(
                "INSERT INTO folders(id,path) VALUES(1,?1)",
                [key(dir.path())],
            )
            .unwrap();
            c.execute(
                "INSERT INTO images(folder,name,size,modified,tags) VALUES(1,?1,7,9,'[\"old\"]')",
                [b"a.jpg".as_slice()],
            )
            .unwrap();
        }
        let c = Catalog::open(&file).unwrap();
        let row = c.get(&dir.path().join("a.jpg")).unwrap().unwrap();
        assert!(row.tags.contains("old") && row.image.size == 7);
        let version: i64 = c
            .connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA);
        let created: Option<i64> = c
            .connection
            .query_row("SELECT created FROM images", [], |r| r.get(0))
            .unwrap();
        assert_eq!(created, None);
    }
    #[test]
    fn identities_are_remembered_and_dropped_when_the_file_state_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = catalog(dir.path());
        let folder = dir.path().join("photos");
        let (a, b) = (folder.join("a.jpg"), folder.join("b.jpg"));
        c.store(&[(a.clone(), entry(1, &[])), (b.clone(), entry(2, &[]))])
            .unwrap();
        let rows = vec![
            (a.clone(), Some("unix:1:2:3".to_string())),
            (b.clone(), Some("unix:1:4:5".to_string())),
            (folder.join("missing.jpg"), Some("x".to_string())),
        ];
        assert_eq!(c.set_identities(&rows).unwrap(), 2);
        let ids = c.identities(&folder, Depth::Children).unwrap();
        assert_eq!(ids[&key(&a)].0, "unix:1:2:3");
        assert_eq!(ids[&key(&a)].1, entry(1, &[]).image);
        // The same file state stored again keeps the identity; another one
        // (read by someone who did not capture it) drops it.
        c.store(&[(a.clone(), entry(1, &["k"])), (b.clone(), entry(9, &[]))])
            .unwrap();
        let ids = c.identities(&folder, Depth::Children).unwrap();
        assert!(ids.contains_key(&key(&a)) && !ids.contains_key(&key(&b)));
    }
    #[test]
    fn a_desynchronised_catalog_is_reported_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = catalog(dir.path());
        let folder = dir.path().join("photos");
        let path = |n: &str| folder.join(n);
        c.store(&[
            (path("same.jpg"), entry(1, &["a", "b"])),
            (path("differs.jpg"), entry(2, &["old"])),
            (path("broken.jpg"), entry(3, &["x"])),
            (path("extra.jpg"), entry(4, &[])),
        ])
        .unwrap();
        // The keyword relation of one image no longer matches its text.
        c.connection
            .execute(
                "DELETE FROM image_keywords WHERE image=(SELECT id FROM images WHERE name=?1)",
                [b"broken.jpg".as_slice()],
            )
            .unwrap();
        let set = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        let files = vec![
            (path("same.jpg"), set(&["a", "b"])),
            (path("differs.jpg"), set(&["new"])),
            (path("broken.jpg"), set(&["x"])),
            (path("missing.jpg"), set(&[])),
        ];
        let check = Check::compare(&files, c.tag_rows(&folder, Depth::Children).unwrap());
        assert_eq!(
            check,
            Check {
                images: 4,
                shown_differs: vec![(path("differs.jpg"), set(&["new"]), set(&["old"]))],
                relation_differs: vec![path("broken.jpg")],
                missing: vec![path("missing.jpg")],
                extra: vec![path("extra.jpg")],
            }
        );
        let report = check.report();
        assert!(report.contains("4 image(s) checked"));
        assert!(report.contains("differs.jpg — shown [new], catalog [old]"));
        assert!(!check.is_clean());
        // In agreement: clean.
        let agree = vec![(path("same.jpg"), set(&["a", "b"]))];
        let mut rows = c.tag_rows(&folder, Depth::Children).unwrap();
        rows.retain(|k, _| *k == key(&path("same.jpg")));
        let clean = Check::compare(&agree, rows);
        assert!(clean.is_clean() && clean.report().ends_with("No differences."));
    }
    #[test]
    fn rows_of_the_existing_keyword_index_import_with_matching_stamps() {
        use crate::keyword_index::{CachedKeywords, Fingerprint};
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("photos");
        fs::create_dir_all(&folder).unwrap();
        let (plain, with_sidecar) = (folder.join("a.png"), folder.join("b.png"));
        fs::write(&plain, b"pixels").unwrap();
        fs::write(&with_sidecar, b"more pixels").unwrap();
        let sidecar = crate::metadata::sidecar(&with_sidecar);
        fs::write(&sidecar, b"xmp").unwrap();
        let old = dir.path().join("keyword-index.sqlite3");
        {
            // The keyword index as NoirView before 0.1.79 wrote it.
            let c = Connection::open(&old).unwrap();
            c.execute_batch(
                "CREATE TABLE keyword_index (folder BLOB NOT NULL, recursive INTEGER NOT NULL,
                    path BLOB NOT NULL, stamp TEXT NOT NULL, tags TEXT NOT NULL,
                    PRIMARY KEY(folder,recursive,path)) WITHOUT ROWID;
                CREATE TABLE reader_revision (revision INTEGER NOT NULL);
                INSERT INTO reader_revision VALUES(3); PRAGMA user_version=1;",
            )
            .unwrap();
            // The same files under two scopes, as the viewer and the watcher store them.
            for (scope, recursive) in [(&folder, false), (&dir.path().to_path_buf(), true)] {
                for p in [&plain, &with_sidecar] {
                    let row = CachedKeywords {
                        rating: None,
                        stamp: Fingerprint::capture(p).unwrap(),
                        tags: BTreeSet::from(["moss".to_string()]).into(),
                    };
                    c.execute(
                        "INSERT INTO keyword_index VALUES(?1,?2,?3,?4,?5)",
                        params![
                            key(scope),
                            recursive,
                            key(p),
                            serde_json::to_string(&row.stamp).unwrap(),
                            serde_json::to_string(&row.tags).unwrap()
                        ],
                    )
                    .unwrap();
                }
            }
        }
        let mut c = catalog(dir.path());
        assert_eq!(c.import_keyword_index(&old, 2).unwrap(), 0);
        assert_eq!(c.import_keyword_index(&old, 3).unwrap(), 2);
        let found = c.get(&plain).unwrap().unwrap();
        assert_eq!(
            found.image,
            Stamp::from_metadata(&fs::metadata(&plain).unwrap())
        );
        assert!(found.sidecar.is_none() && found.reusable());
        assert!(found.tags.contains("moss"));
        let found = c.get(&with_sidecar).unwrap().unwrap();
        assert_eq!(
            found.sidecar,
            Some(Stamp::from_metadata(&fs::metadata(&sidecar).unwrap()))
        );
        assert_eq!(c.ids_with_keyword("moss").unwrap().len(), 2);
    }
    #[test]
    fn checkpoints_are_rare_and_unflushed_batches_survive_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        {
            let mut c = catalog(dir.path());
            let pages: i64 = c
                .connection
                .pragma_query_value(None, "wal_autocheckpoint", |r| r.get(0))
                .unwrap();
            assert_eq!(pages, CHECKPOINT_PAGES);
            let limit: i64 = c
                .connection
                .pragma_query_value(None, "journal_size_limit", |r| r.get(0))
                .unwrap();
            assert_eq!(limit, LOG_LIMIT_BYTES);
            c.store(&[(path.clone(), entry(1, &["t"]))]).unwrap();
            // A second connection sees the committed row while it is still in the log.
            assert!(catalog(dir.path()).get(&path).unwrap().is_some());
            c.checkpoint().unwrap();
        }
        assert!(catalog(dir.path()).get(&path).unwrap().is_some());
    }
    #[test]
    fn pending_rows_flush_by_count_or_age_and_the_latest_row_for_a_path_wins() {
        use std::time::Instant;
        let dir = tempfile::tempdir().unwrap();
        let mut c = catalog(dir.path());
        let path = dir.path().join("a.jpg");
        let start = Instant::now();
        let mut pending = Pending::default();
        assert!(!pending.due(start) && pending.flush(&mut c).unwrap() == 0);
        pending.push(path.clone(), entry(1, &["old"]), start);
        pending.push(
            path.clone(),
            entry(2, &["new"]),
            start + Duration::from_secs(1),
        );
        assert!(!pending.due(start + Duration::from_secs(1)));
        // Not stored yet, so not visible.
        assert!(c.get(&path).unwrap().is_none());
        assert!(pending.due(start + Pending::AGE));
        assert_eq!(pending.flush(&mut c).unwrap(), 2);
        assert!(pending.is_empty() && !pending.due(start + Duration::from_secs(60)));
        assert_eq!(c.get(&path).unwrap(), Some(entry(2, &["new"])));
        assert!(c.ids_with_keyword("old").unwrap().is_empty());
        for index in 0..Pending::ROWS {
            pending.push(
                dir.path().join(format!("{index}.jpg")),
                entry(1, &[]),
                start,
            );
        }
        assert!(pending.due(start));
    }
    #[test]
    fn a_newer_catalog_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite3");
        drop(Catalog::open(&path).unwrap());
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", SCHEMA + 1)
            .unwrap();
        assert!(Catalog::open(&path).is_err());
    }
}
