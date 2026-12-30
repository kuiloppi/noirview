//! Durable user state. One bounded writer serializes changes, backups and restore.
//! This database is not the disposable keyword index.
use crate::{
    identity::{self, MarkRecord, Snapshot},
    model::{Library, PhotoMeta},
    ratings::Mark,
    storage::Store,
    two_windows::Elsewhere,
};
use anyhow::{bail, ensure, Context, Result};
use crossbeam_channel::{bounded, RecvTimeoutError, Sender, TrySendError};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Deserialize as _;
use serde_json::Value;
#[cfg(test)]
#[path = "identity_state_tests.rs"]
mod identity_state_tests;
#[cfg(test)]
mod scale_bench;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    thread::JoinHandle,
    time::Duration,
};

pub fn database_path(store: &Store) -> PathBuf {
    store.path.with_file_name("library.sqlite3")
}

fn configure(connection: &Connection) -> Result<()> {
    connection.busy_timeout(Duration::from_secs(2))?;
    connection.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(())
}
fn version(connection: &Connection) -> Result<i64> {
    Ok(connection.pragma_query_value(None, "user_version", |r| r.get(0))?)
}
fn open(store: &Store) -> Result<Connection> {
    along_with_others(|| open_with_seed(store, None))
}
/// Another window is at the database at this very moment: it is locked, or a
/// column was added there just before it was here.
pub fn others_at_it(e: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    e.chain()
        .filter_map(|e| e.downcast_ref::<rusqlite::Error>())
        .any(|e| {
            matches!(e.sqlite_error_code(), Some(DatabaseBusy | DatabaseLocked))
                || e.to_string().contains("duplicate column name")
        })
}
/// Opens a database that other windows may be making or opening too. SQLite
/// does not wait for them while the file is turned into one with a write-ahead
/// log: tried again for a moment.
pub fn along_with_others<T>(mut open: impl FnMut() -> Result<T>) -> Result<T> {
    let begun = std::time::Instant::now();
    loop {
        let done = open();
        // (A lock that was waited for in vain has taken this long already.)
        if begun.elapsed() > Duration::from_secs(2) || !done.as_ref().is_err_and(others_at_it) {
            return done;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}
fn open_with_seed(store: &Store, seed: Option<&Library>) -> Result<Connection> {
    let database = database_path(store);
    std::fs::create_dir_all(database.parent().context("Missing state directory")?)?;
    let mut connection = Connection::open(database)?;
    configure(&connection)?;
    let v = version(&connection)?;
    ensure!(v <= 1, "User database belongs to a newer NoirView version");
    connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
    if v == 0 {
        // An interrupted import is retried from the untouched legacy file.
        let legacy;
        let initial = if let Some(seed) = seed {
            seed
        } else {
            legacy = store.load_legacy()?;
            &legacy
        };
        let tx = connection.transaction()?;
        tx.execute_batch("CREATE TABLE app_state(id INTEGER PRIMARY KEY CHECK(id=1), header TEXT NOT NULL);
            CREATE TABLE images(id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE,
                favorite INTEGER NOT NULL, elite INTEGER NOT NULL);
            CREATE TABLE keywords(id INTEGER PRIMARY KEY, keyword TEXT NOT NULL UNIQUE);
            CREATE TABLE image_keywords(image_id INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
                keyword_id INTEGER NOT NULL REFERENCES keywords(id), PRIMARY KEY(image_id,keyword_id)) WITHOUT ROWID;
            CREATE INDEX image_keywords_by_keyword ON image_keywords(keyword_id,image_id);
            CREATE TABLE image_identity(image_id INTEGER PRIMARY KEY REFERENCES images(id) ON DELETE CASCADE, identity TEXT NOT NULL);
            CREATE INDEX images_by_identity ON image_identity(identity);
            CREATE TABLE file_marks(identity TEXT PRIMARY KEY, record TEXT NOT NULL) WITHOUT ROWID;
            CREATE TABLE image_ratings(path TEXT PRIMARY KEY, rating INTEGER NOT NULL) WITHOUT ROWID;
            PRAGMA user_version=1;")?;
        write_header(&tx, initial)?;
        for (path, meta) in initial.photos.iter() {
            write_photo(&tx, path, Some(meta))?;
        }
        for (id, record) in initial.tracked_marks.iter() {
            write_mark(&tx, id, Some(record))?;
        }
        for (path, mark) in initial.ratings.iter() {
            write_rating(&tx, path, Some(*mark))?;
        }
        tx.commit()?;
    } else {
        // Missing state is corruption, never permission to replace user data.
        let _: String =
            connection.query_row("SELECT header FROM app_state WHERE id=1", [], |r| r.get(0))?;
        let tx = connection.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS image_identity(image_id INTEGER PRIMARY KEY REFERENCES images(id) ON DELETE CASCADE, identity TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS images_by_identity ON image_identity(identity);
            CREATE TABLE IF NOT EXISTS file_marks(identity TEXT PRIMARY KEY, record TEXT NOT NULL) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS image_ratings(path TEXT PRIMARY KEY, rating INTEGER NOT NULL) WITHOUT ROWID;")?;
        tx.commit()?;
    }
    Ok(connection)
}
/// What `read` gives of a database. A disk error can pass (another program
/// looks at the file, the one who had it open is just closing it): tried again
/// a few times, as NoirView does without a database it could not read.
pub fn patiently<T>(mut read: impl FnMut() -> Result<T>) -> Result<T> {
    let passing = |e: &anyhow::Error| {
        use rusqlite::ErrorCode::{CannotOpen, SystemIoFailure};
        e.chain()
            .filter_map(|e| e.downcast_ref::<rusqlite::Error>()?.sqlite_error_code())
            .any(|code| matches!(code, CannotOpen | SystemIoFailure))
    };
    let mut tries = 0;
    loop {
        let done = read();
        if tries == 4 || !done.as_ref().is_err_and(passing) {
            return done;
        }
        tries += 1;
        std::thread::sleep(Duration::from_millis(50 * tries));
    }
}
/// SQLite says that the file is not as it should be.
fn damaged(e: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    e.chain()
        .filter_map(|e| e.downcast_ref::<rusqlite::Error>()?.sqlite_error_code())
        .any(|code| matches!(code, DatabaseCorrupt | NotADatabase))
}
pub fn load(store: &Store) -> Result<Library> {
    patiently(|| load_once(store))
}
fn load_once(store: &Store) -> Result<Library> {
    let connection =
        Connection::open_with_flags(database_path(store), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    configure(&connection)?;
    // Both as they are at one moment: another window may be making the library.
    let at_once = connection.unchecked_transaction()?;
    let v = version(&at_once)?;
    if v == 0 {
        let tables: i64 = at_once.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table'",
            [],
            |r| r.get(0),
        )?;
        ensure!(
            tables == 0,
            "Incomplete user database; the original has been preserved"
        );
        return store.load_legacy();
    }
    drop(at_once);
    ensure!(v == 1, "Unsupported user database version");
    read_library(&connection)
}
/// The library in a new database in place of one that cannot be read. The
/// new one is complete before the old one goes (its files were kept first,
/// `preserve_unreadable`).
pub fn rebuild(store: &Store, library: &Library) -> Result<()> {
    let database = database_path(store);
    let parent = database.parent().context("Missing state directory")?;
    std::fs::create_dir_all(parent)?;
    let dir = tempfile::Builder::new()
        .prefix("restoring-")
        .tempdir_in(parent)?;
    let fresh = Store {
        path: dir.path().join("library.json"),
        exe_dir: store.exe_dir.clone(),
    };
    {
        let mut connection = open_with_seed(&fresh, Some(library))?;
        replace_connection(&mut connection, library)?;
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    }
    // The old write-ahead log must not be read into the new file.
    for ext in ["sqlite3-wal", "sqlite3-shm"] {
        match std::fs::remove_file(database.with_extension(ext)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    std::fs::rename(database_path(&fresh), &database)?;
    Ok(())
}
/// The library as NoirView uses it: the header, the rows that are favorite,
/// Elite or carry an identity, and the tracked marks. Keywords live in the
/// images and the keyword index, not here.
/// The settings, tags and such, without the marks.
fn header(connection: &Connection) -> Result<Library> {
    let header: String =
        connection.query_row("SELECT header FROM app_state WHERE id=1", [], |r| r.get(0))?;
    Ok(serde_json::from_str(&header)?)
}
fn read_library(connection: &Connection) -> Result<Library> {
    read_rows(connection, false)
}
/// Every row with its keyword copies (stored before 0.1.152): what the backup
/// taken before the cleanup keeps.
fn read_whole_library(connection: &Connection) -> Result<Library> {
    read_rows(connection, true)
}
fn read_rows(connection: &Connection, whole: bool) -> Result<Library> {
    // Header and rows are one read snapshot, even if another instance saves.
    let tx = connection.unchecked_transaction()?;
    let header: String =
        tx.query_row("SELECT header FROM app_state WHERE id=1", [], |r| r.get(0))?;
    let mut library: Library = serde_json::from_str(&header)?;
    ensure!(library.schema <= 1, "Unsupported library version");
    {
        let identities: bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='image_identity' AND type='table')",[],|r|r.get(0))?;
        let sql = match (whole, identities) {
            (true, true) => {
                "SELECT i.path,i.favorite,i.elite,k.keyword,fi.identity FROM images i
            LEFT JOIN image_identity fi ON fi.image_id=i.id
            LEFT JOIN image_keywords ik ON ik.image_id=i.id
            LEFT JOIN keywords k ON k.id=ik.keyword_id ORDER BY i.id"
            }
            (true, false) => {
                "SELECT i.path,i.favorite,i.elite,k.keyword,NULL FROM images i
            LEFT JOIN image_keywords ik ON ik.image_id=i.id
            LEFT JOIN keywords k ON k.id=ik.keyword_id ORDER BY i.id"
            }
            (false, true) => {
                "SELECT i.path,i.favorite,i.elite,NULL,fi.identity FROM images i
            LEFT JOIN image_identity fi ON fi.image_id=i.id
            WHERE i.favorite=1 OR i.elite=1 OR fi.identity IS NOT NULL ORDER BY i.id"
            }
            (false, false) => {
                "SELECT i.path,i.favorite,i.elite,NULL,NULL FROM images i
            WHERE i.favorite=1 OR i.elite=1 ORDER BY i.id"
            }
        };
        let mut query = tx.prepare(sql)?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let encoded: String = row.get(0)?;
            let path: PathBuf = serde_json::from_str(&encoded)?;
            let meta = library.photos.entry(path).or_default();
            meta.favorite = row.get(1)?;
            meta.elite = row.get(2)?;
            meta.identity = row.get(4)?;
            if let Some(keyword) = row.get::<_, Option<String>>(3)? {
                meta.tags.insert(keyword);
            }
        }
    }
    let tracked: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='file_marks' AND type='table')",
        [],
        |r| r.get(0),
    )?;
    if tracked {
        let mut q = tx.prepare("SELECT identity,record FROM file_marks")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let record: String = row.get(1)?;
            library
                .tracked_marks
                .set(id, Some(serde_json::from_str(&record)?));
        }
    }
    // Made since 0.1.169.
    let rated: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='image_ratings' AND type='table')",
        [],
        |r| r.get(0),
    )?;
    if rated {
        let mut q = tx.prepare("SELECT path,rating FROM image_ratings")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let path: PathBuf = serde_json::from_str(row.get_ref(0)?.as_str()?)?;
            let mark = i8::try_from(row.get::<_, i64>(1)?)
                .ok()
                .and_then(Mark::from_rating);
            library.ratings.set(&path, mark);
        }
    }
    library.sync_marks(None);
    library.photos.clear_changes();
    library.tracked_marks.clear_changes();
    library.ratings.clear_changes();
    tx.commit()?;
    Ok(library)
}
/// What `identity::plan` reads, without the rest of the library: the header,
/// the tracked marks, every photo row that is favorite, Elite or carries an
/// identity, and the complete rows at each tracked record's path and at each
/// path the snapshot reports for a tracked identity. The plan made from it is
/// the one the whole library would give.
fn read_identity_library(
    connection: &Connection,
    snapshot: &identity::Snapshot,
) -> Result<Library> {
    let tx = connection.unchecked_transaction()?;
    let header: String =
        tx.query_row("SELECT header FROM app_state WHERE id=1", [], |r| r.get(0))?;
    let mut library: Library = serde_json::from_str(&header)?;
    ensure!(library.schema <= 1, "Unsupported library version");
    let exists = |name: &str| -> Result<bool> {
        Ok(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name=?1 AND type='table')",
            [name],
            |r| r.get(0),
        )?)
    };
    if exists("file_marks")? {
        let mut q = tx.prepare("SELECT identity,record FROM file_marks")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let record: String = row.get(1)?;
            library
                .tracked_marks
                .set(id, Some(serde_json::from_str(&record)?));
        }
    }
    let identities = exists("image_identity")?;
    let select = if identities {
        "SELECT i.path,i.favorite,i.elite,fi.identity FROM images i
        LEFT JOIN image_identity fi ON fi.image_id=i.id"
    } else {
        "SELECT i.path,i.favorite,i.elite,NULL FROM images i"
    };
    fn add(library: &mut Library, rows: &mut rusqlite::Rows) -> Result<()> {
        while let Some(row) = rows.next()? {
            let encoded: String = row.get(0)?;
            let path: PathBuf = serde_json::from_str(&encoded)?;
            let meta = library.photos.entry(path).or_default();
            meta.favorite = row.get(1)?;
            meta.elite = row.get(2)?;
            meta.identity = row.get(3)?;
        }
        Ok(())
    }
    {
        let marked = if identities {
            format!(
                "{select} WHERE i.favorite=1 OR i.elite=1 OR fi.identity IS NOT NULL ORDER BY i.id"
            )
        } else {
            format!("{select} WHERE i.favorite=1 OR i.elite=1 ORDER BY i.id")
        };
        let mut query = tx.prepare(&marked)?;
        add(&mut library, &mut query.query([])?)?;
    }
    // The records the marked images lack (before what is asked by them).
    library.sync_marks(None);
    // The tracked records' paths and the paths where their identities are
    // found now (move sources and targets).
    let mut paths: std::collections::BTreeSet<PathBuf> = Default::default();
    for (_, record) in library.tracked_marks.iter() {
        paths.insert(record.path.clone());
    }
    // (By each image's identity: comparing every record with every image
    // took seconds with tens of thousands of both.)
    let mut moved = Vec::new();
    for (path, o) in &snapshot.paths {
        let id = o.identity.as_ref();
        // (And those whose file is another one than it was.)
        let known = library.photos.get(path).and_then(|m| m.identity.as_ref());
        if known.is_some() && id.is_some() && known != id {
            moved.push(path.clone());
        }
        if let Some(record) = id.and_then(|id| library.tracked_marks.get(id)) {
            paths.insert(path.clone());
            if &record.path != path {
                moved.push(record.path.clone());
            }
        }
    }
    // What the images found elsewhere, or as a new file, were last known to
    // say of their marks.
    if !moved.is_empty() && exists("image_ratings")? {
        let mut query = tx.prepare("SELECT rating FROM image_ratings WHERE path=?1")?;
        for path in moved {
            let key = serde_json::to_string(&path)?;
            let rating: Option<i8> = query.query_row([key], |r| r.get(0)).optional()?;
            let mark = rating.and_then(Mark::from_rating);
            library.ratings.set(&path, mark);
        }
        library.ratings.clear_changes();
    }
    {
        let mut query = tx.prepare(&format!("{select} WHERE i.path=?1"))?;
        for path in paths {
            if library.photos.contains_key(&path) {
                continue;
            }
            add(
                &mut library,
                &mut query.query([serde_json::to_string(&path)?])?,
            )?;
        }
    }
    library.sync_marks(None);
    library.photos.clear_changes();
    library.tracked_marks.clear_changes();
    tx.commit()?;
    Ok(library)
}
fn write_header(connection: &Connection, library: &Library) -> Result<()> {
    connection.execute(
        "INSERT INTO app_state(id,header) VALUES(1,?1)
        ON CONFLICT(id) DO UPDATE SET header=excluded.header",
        [match serde_json::to_string(&library.header()) {
            Ok(header) => header,
            // One path that cannot be written as text must not stop every
            // other change from being saved.
            Err(_) => serde_json::to_string(&library.header().without_unsavable_paths())?,
        }],
    )?;
    Ok(())
}
/// Returns the identity of the file whose own record was written.
fn write_photo(
    connection: &Connection,
    path: &Path,
    meta: Option<&PhotoMeta>,
) -> Result<Option<String>> {
    let real_path = path;
    if !crate::model::savable(path) {
        return Ok(None);
    }
    // JSON path encoding retains the existing backup format's platform behavior.
    let path = serde_json::to_string(path)?;
    let previous=connection.query_row("SELECT fi.identity,i.favorite,i.elite FROM images i JOIN image_identity fi ON fi.image_id=i.id WHERE i.path=?1",[&path],|r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?,r.get::<_,bool>(2)?))).optional()?;
    // The library keeps marks and identities only: a record with neither
    // (keywords alone) has no row.
    let Some(meta) = meta.filter(|m| PhotoMeta::is_durable(m)) else {
        if let Some((id, _, _)) = &previous {
            remove_owned_mark(connection, id, real_path)?;
        }
        connection
            .prepare_cached("DELETE FROM images WHERE path=?1")?
            .execute([path])?;
        return Ok(None);
    };
    connection
        .prepare_cached(
            "INSERT INTO images(path,favorite,elite) VALUES(?1,?2,?3)
        ON CONFLICT(path) DO UPDATE SET favorite=excluded.favorite,elite=excluded.elite",
        )?
        .execute(params![path, meta.favorite, meta.elite])?;
    let id: i64 = connection
        .prepare_cached("SELECT id FROM images WHERE path=?1")?
        .query_row([&path], |r| r.get(0))?;
    let identity = if meta.rebound_from.is_some() {
        // The file NoirView wrote, also when another one has its name now.
        (meta.identity.clone()).or_else(|| identity::capture(real_path))
    } else {
        meta.identity.clone().or_else(|| {
            (meta.favorite || meta.elite)
                .then(|| {
                    previous
                        .as_ref()
                        .map(|p| p.0.clone())
                        .or_else(|| identity::capture(real_path))
                })
                .flatten()
        })
    };
    if let Some(old) = &meta.rebound_from {
        for old in std::iter::once(old).chain(previous.as_ref().map(|p| &p.0)) {
            if identity.as_ref() != Some(old) {
                remove_owned_mark(connection, old, real_path)?;
            }
        }
    }
    if let Some(identity) = identity {
        connection.execute("INSERT INTO image_identity(image_id,identity) VALUES(?1,?2) ON CONFLICT(image_id) DO UPDATE SET identity=excluded.identity",params![id,identity])?;
        let owned: Option<String> = connection
            .query_row(
                "SELECT record FROM file_marks WHERE identity=?1",
                [&identity],
                |r| r.get(0),
            )
            .optional()?;
        let owned = owned
            .map(|s| serde_json::from_str::<MarkRecord>(&s))
            .transpose()?;
        let eligible =
            meta.rebound_from.is_some() || owned.as_ref().is_none_or(|m| m.path == real_path);
        // (Unmarked here, but marked where the file has been renamed to.)
        let elsewhere = owned.as_ref().is_some_and(|m| m.path != real_path);
        let by_path = meta.rebound_from.is_none() && owned.is_some_and(|m| m.by_path);
        if eligible {
            if meta.favorite || meta.elite {
                write_mark(
                    connection,
                    &identity,
                    Some(&MarkRecord {
                        path: real_path.into(),
                        favorite: meta.favorite,
                        elite: meta.elite,
                        by_path,
                    }),
                )?;
                return Ok(Some(identity));
            } else if !elsewhere {
                write_mark(connection, &identity, None)?;
            }
        }
    } else {
        connection.execute("DELETE FROM image_identity WHERE image_id=?1", [id])?;
        if let Some((identity, favorite, elite)) = previous {
            if favorite || elite {
                remove_owned_mark(connection, &identity, real_path)?;
            }
        }
    }
    Ok(None)
}
/// Keyword copies or rows with neither marks nor an identity (stored before
/// 0.1.152, or again by an older NoirView).
fn needs_cleanup(connection: &Connection) -> Result<bool> {
    let identities: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='image_identity' AND type='table')",
        [],
        |r| r.get(0),
    )?;
    let sql = if identities {
        "SELECT EXISTS(SELECT 1 FROM image_keywords) OR EXISTS(SELECT 1 FROM keywords)
        OR EXISTS(SELECT 1 FROM images i WHERE i.favorite=0 AND i.elite=0
            AND NOT EXISTS(SELECT 1 FROM image_identity fi WHERE fi.image_id=i.id))"
    } else {
        "SELECT EXISTS(SELECT 1 FROM image_keywords) OR EXISTS(SELECT 1 FROM keywords)
        OR EXISTS(SELECT 1 FROM images WHERE favorite=0 AND elite=0)"
    };
    Ok(connection.query_row(sql, [], |r| r.get(0))?)
}
/// What the cleanup removed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cleanup {
    /// The backup written just before.
    pub backup: PathBuf,
    /// Rows without marks or an identity.
    pub rows: usize,
    /// Keyword copies (image–keyword pairs).
    pub keywords: usize,
}
/// The library keeps marks and identities only: a backup of everything first
/// (with the keyword copies), then the keyword copies and the rows with
/// neither go. Nothing happens unless the backup was written.
fn clean_up(store: &Store, connection: &mut Connection) -> Result<Option<Cleanup>> {
    if !needs_cleanup(connection)? {
        return Ok(None);
    }
    let whole = read_whole_library(connection)?;
    let backup = store
        .backup_before(&whole, "before-keyword-cleanup")
        .context("The backup before removing the library's keyword copies could not be written; nothing was removed")?;
    drop(whole);
    let tx = connection.transaction()?;
    let keywords: usize = tx.query_row("SELECT count(*) FROM image_keywords", [], |r| {
        r.get::<_, i64>(0)
    })? as usize;
    tx.execute_batch("DELETE FROM image_keywords; DELETE FROM keywords;")?;
    let rows = tx.execute(
        "DELETE FROM images WHERE favorite=0 AND elite=0
        AND NOT EXISTS(SELECT 1 FROM image_identity fi WHERE fi.image_id=images.id)",
        [],
    )?;
    tx.commit()?;
    // The space back on disk; the rows are gone either way.
    let _ = connection.execute_batch("VACUUM;");
    Ok(Some(Cleanup {
        backup,
        rows,
        keywords,
    }))
}
thread_local! {
    /// The files whose own records `write_mark` removed (for `Patch::apply`).
    static LET_GO: std::cell::RefCell<std::collections::BTreeSet<String>> = const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
}
fn write_mark(connection: &Connection, id: &str, record: Option<&MarkRecord>) -> Result<()> {
    if record.is_some_and(|r| !crate::model::savable(&r.path)) {
        return Ok(());
    }
    if let Some(record) = record {
        connection.execute("INSERT INTO file_marks(identity,record) VALUES(?1,?2) ON CONFLICT(identity) DO UPDATE SET record=excluded.record",params![id,serde_json::to_string(record)?])?;
    } else {
        connection.execute("DELETE FROM file_marks WHERE identity=?1", [id])?;
        LET_GO.with_borrow_mut(|gone| gone.insert(id.to_owned()));
    }
    Ok(())
}
/// The Favorite/Elite that the library has for the image at `path`, and the
/// one the image was last known to say itself.
fn saved_marks(connection: &Connection, path: &Path) -> Result<(Option<Mark>, Option<Mark>)> {
    if !crate::model::savable(path) {
        return Ok((None, None));
    }
    let path = serde_json::to_string(path)?;
    let mut mark = connection.prepare_cached("SELECT favorite,elite FROM images WHERE path=?1")?;
    let mark = mark.query_row([&path], |r| Ok(Mark::new(r.get(0)?, r.get(1)?)));
    let mut known = connection.prepare_cached("SELECT rating FROM image_ratings WHERE path=?1")?;
    let known = known.query_row([&path], |r| Ok(Mark::from_rating(r.get(0)?)));
    Ok((mark.optional()?.flatten(), known.optional()?.flatten()))
}
/// The mark the image at `path` was last known to say itself.
fn write_rating(connection: &Connection, path: &Path, mark: Option<Mark>) -> Result<()> {
    if !crate::model::savable(path) {
        return Ok(());
    }
    let path = serde_json::to_string(path)?;
    match mark {
        Some(mark) => connection.execute(
            "INSERT INTO image_ratings(path,rating) VALUES(?1,?2)
            ON CONFLICT(path) DO UPDATE SET rating=excluded.rating",
            params![path, mark.rating()],
        )?,
        None => connection.execute("DELETE FROM image_ratings WHERE path=?1", [path])?,
    };
    Ok(())
}
fn remove_owned_mark(connection: &Connection, id: &str, path: &Path) -> Result<()> {
    let record: Option<String> = connection
        .query_row(
            "SELECT record FROM file_marks WHERE identity=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if record
        .map(|s| serde_json::from_str::<MarkRecord>(&s))
        .transpose()?
        .is_some_and(|r| r.path == path)
    {
        write_mark(connection, id, None)?;
    }
    Ok(())
}
pub fn replace(store: &Store, library: &Library) -> Result<()> {
    let mut connection = open_with_seed(store, Some(library))?;
    replace_connection(&mut connection, library)
}
fn replace_connection(connection: &mut Connection, library: &Library) -> Result<()> {
    let tx = connection.transaction()?;
    tx.execute_batch("DELETE FROM image_keywords; DELETE FROM images; DELETE FROM keywords; DELETE FROM file_marks; DELETE FROM image_ratings;")?;
    write_header(&tx, library)?;
    for (path, meta) in library.photos.iter() {
        write_photo(&tx, path, Some(meta))?;
    }
    for (id, record) in library.tracked_marks.iter() {
        write_mark(&tx, id, Some(record))?;
    }
    for (path, mark) in library.ratings.iter() {
        write_rating(&tx, path, Some(*mark))?;
    }
    tx.commit()?;
    Ok(())
}
/// The settings and lists of a header, without the values that cannot be
/// read (one of another kind than expected takes only itself along).
fn readable_header(header: &str) -> Option<Library> {
    if let Ok(library) = serde_json::from_str(header) {
        return Some(library);
    }
    let saved: Value = serde_json::from_str(header).ok()?;
    let default = serde_json::to_value(Library::default()).ok()?;
    let ok = |v: &Value| Library::deserialize(v).is_ok();
    Library::deserialize(readable_part(saved, default, &ok)).ok()
}
/// `saved` when it is `ok`, otherwise as much of it as is, over `default`.
fn readable_part(saved: Value, default: Value, ok: &dyn Fn(&Value) -> bool) -> Value {
    if ok(&saved) {
        return saved;
    }
    match saved {
        Value::Object(saved) => {
            let mut out = match default {
                Value::Object(_) => default,
                _ => Value::Object(Default::default()),
            };
            for (key, value) in saved {
                let old = out.get(&key).cloned();
                let with = |v: &Value| {
                    let mut out = out.clone();
                    out[key.as_str()] = v.clone();
                    ok(&out)
                };
                let part = readable_part(value, old.unwrap_or(Value::Null), &with);
                if with(&part) {
                    out[key.as_str()] = part;
                }
            }
            out
        }
        Value::Array(saved) => {
            let mut out = vec![];
            for value in saved {
                let with = |v: &Value| ok(&Value::Array(vec![v.clone()]));
                let part = readable_part(value, Value::Null, &with);
                if with(&part) {
                    out.push(part);
                }
            }
            Value::Array(out)
        }
        _ => default,
    }
}
/// What can still be read of a library that cannot be read as a whole:
/// the settings, and the marks on both sides of a broken place.
fn salvage(store: &Store) -> Library {
    let mut library = Library {
        schema: 1,
        ..Default::default()
    };
    let read_only = OpenFlags::SQLITE_OPEN_READ_ONLY;
    let Ok(connection) = Connection::open_with_flags(database_path(store), read_only) else {
        return library;
    };
    let _ = configure(&connection);
    let header = connection.query_row("SELECT header FROM app_state WHERE id=1", [], |r| {
        r.get::<_, String>(0)
    });
    if let Some(read) = (header.ok())
        .and_then(|header| readable_header(&header))
        .filter(|read| read.schema <= 1)
    {
        library = read;
    }
    // As many rows as there are before one that cannot be read.
    let rows = |sql: String, take: &mut dyn FnMut(&rusqlite::Row) -> Result<()>| {
        let Ok(mut query) = connection.prepare(&sql) else {
            return;
        };
        let Ok(mut rows) = query.query([]) else {
            return;
        };
        while let Ok(Some(row)) = rows.next() {
            let _ = take(row);
        }
    };
    for order in ["ASC", "DESC"] {
        rows(
            format!(
                "SELECT path,favorite,elite FROM images WHERE favorite=1 OR elite=1 ORDER BY id {order}"
            ),
            &mut |row| {
                let path: PathBuf = serde_json::from_str(row.get_ref(0)?.as_str()?)?;
                let (favorite, elite) = (row.get(1)?, row.get(2)?);
                let meta = library.photos.entry(path).or_default();
                (meta.favorite, meta.elite) = (favorite, elite);
                Ok(())
            },
        );
        rows(
            format!("SELECT identity,record FROM file_marks ORDER BY identity {order}"),
            &mut |row| {
                let record = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
                library.tracked_marks.set(row.get(0)?, Some(record));
                Ok(())
            },
        );
        rows(
            format!("SELECT path,rating FROM image_ratings ORDER BY path {order}"),
            &mut |row| {
                let path: PathBuf = serde_json::from_str(row.get_ref(0)?.as_str()?)?;
                let mark = i8::try_from(row.get::<_, i64>(1)?).ok();
                library.ratings.set(&path, mark.and_then(Mark::from_rating));
                Ok(())
            },
        );
    }
    library
}
fn preserve_unreadable(store: &Store) -> Result<()> {
    let parent = store.path.parent().context("Missing state directory")?;
    let copy = tempfile::Builder::new()
        .prefix("before-restore-unreadable-")
        .tempdir_in(parent)?;
    for path in [
        store.path.clone(),
        database_path(store),
        database_path(store).with_extension("sqlite3-wal"),
        database_path(store).with_extension("sqlite3-shm"),
    ] {
        if path.exists() {
            let target = copy
                .path()
                .join(path.file_name().context("Missing filename")?);
            std::fs::copy(path, &target)?;
            std::fs::OpenOptions::new()
                .write(true)
                .open(target)?
                .sync_all()?;
        }
    }
    let _ = copy.keep();
    Ok(())
}
#[derive(Default)]
struct Patch {
    header: Option<Library>,
    photos: BTreeMap<PathBuf, Option<PhotoMeta>>,
    marks: BTreeMap<String, Option<MarkRecord>>,
    ratings: BTreeMap<PathBuf, Option<Mark>>,
    /// The mark that the images changed here have in themselves.
    known: BTreeMap<PathBuf, Option<Mark>>,
    /// Images whose mark was taken off.
    taken_off: BTreeSet<PathBuf>,
    /// Images whose marks are as they were saved (`Photos::marks_kept`).
    marks_kept: BTreeSet<PathBuf>,
    /// Files no longer needed once this is saved (the keyword queue whose
    /// rewritten images' marks are in it).
    remove: Vec<PathBuf>,
}
impl Patch {
    fn capture(&mut self, library: &mut Library) {
        library.sync_marks(None);
        self.header = Some(library.header());
        let marks_kept = std::mem::take(&mut library.photos.marks_kept);
        let photos = library.photos.take_changes();
        let marks = library.tracked_marks.take_changes();
        let records = marks.values().flatten().map(|record| &record.path);
        for path in photos.keys().chain(records) {
            (self.known).insert(path.clone(), library.ratings.get(path));
        }
        self.taken_off.append(&mut library.photos.taken_off);
        self.merge_photos(photos, &marks_kept);
        self.marks.extend(marks);
        self.ratings.extend(library.ratings.take_changes());
    }
    /// Whether marks would be lost with it. One that the image itself says
    /// is found there again, and so is one taken off there.
    fn has_marks(&self) -> bool {
        let known = |path: &Path| match self.ratings.get(path) {
            Some(changed) => Some(changed),
            None => self.known.get(path),
        };
        let mark = |path: &Path| self.photos.get(path)?.as_ref().and_then(Mark::of);
        let photos = self.photos.keys().map(|path| (path, mark(path)));
        let records = (self.marks.values().flatten()).map(|r| (&r.path, r.mark()));
        let marked = (photos.chain(records))
            .filter(|(path, mark)| mark.is_some() && known(path) != Some(mark));
        // (Not in the image, and not told by it: it was in the library only.)
        let taken_off = (self.taken_off.iter())
            .map(|path| (path, mark(path)))
            .filter(|(path, mark)| mark.is_none() && self.ratings.get(*path) != Some(&None));
        let lost = marked.chain(taken_off).next();
        if let Some((path, mark)) = &lost {
            if std::env::var_os("NOIRVIEW_FRAME_TRACE").is_some() {
                let (changed, known) = (self.ratings.get(*path), self.known.get(*path));
                eprintln!("noirview only here: {mark:?} of {path:?} ({changed:?}, {known:?})");
                let files: Vec<_> = (self.marks.iter())
                    .filter(|(_, r)| r.as_ref().is_some_and(|r| r.path == **path))
                    .collect();
                let photo = self.photos.get(*path);
                eprintln!(
                    "noirview of it: {photo:?}, files {files:?}, kept {}",
                    self.marks_kept.contains(*path)
                );
            }
        }
        lost.is_some()
    }
    fn is_empty(&self) -> bool {
        self.photos.is_empty() && self.marks.is_empty() && self.ratings.is_empty()
    }
    /// What waits here against what another window has `saved` since (each
    /// image's mark, and the one it is known to have in itself). An image
    /// whose mark was not changed here (`marks_kept`) has the mark saved:
    /// nothing of it is to be saved from here. A mark changed here goes with
    /// what the image was known to say then: it tells the rest when read.
    fn let_go_of_older(
        &mut self,
        saved: impl Fn(&Path) -> Result<(Option<Mark>, Option<Mark>)>,
    ) -> Result<()> {
        let (mut older, mut known) = (Vec::new(), Vec::new());
        for (path, meta) in &self.photos {
            let (mark, says) = saved(path)?;
            if self.marks_kept.contains(path) && meta.as_ref().and_then(Mark::of) != mark {
                older.push(path.clone());
            } else if !self.ratings.contains_key(path) {
                let then = self.known.get(path).copied().flatten();
                if then != says {
                    known.push((path.clone(), then));
                }
            }
        }
        self.ratings.extend(known);
        // A mark noted here for the image's file, the mark itself not changed
        // here (`Library::keep_marks_by_path`).
        let mut noted = Vec::new();
        for (id, record) in &self.marks {
            let Some(record) = record
                .as_ref()
                .filter(|r| !self.photos.contains_key(&r.path))
            else {
                continue;
            };
            if saved(&record.path)?.0 != record.mark() {
                noted.push(id.clone());
            }
        }
        for id in noted {
            self.marks.remove(&id);
        }
        for path in older {
            self.marks_kept.remove(&path);
            self.photos.remove(&path);
            self.ratings.remove(&path);
            (self.marks).retain(|_, record| record.as_ref().is_none_or(|r| r.path != path));
        }
        Ok(())
    }
    /// `library` with these changes in it.
    fn lay_on(&self, library: &mut Library) {
        for (path, meta) in &self.photos {
            match meta {
                Some(meta) => library.photos.insert(path.clone(), meta.clone()),
                None => library.photos.remove(path),
            };
        }
        for (id, record) in &self.marks {
            library.tracked_marks.set(id.clone(), record.clone());
        }
        for (path, mark) in &self.ratings {
            library.ratings.set(path, *mark);
        }
    }
    fn merge(&mut self, newer: Self) {
        if newer.header.is_some() {
            self.header = newer.header;
        }
        self.merge_photos(newer.photos, &newer.marks_kept);
        self.marks.extend(newer.marks);
        self.ratings.extend(newer.ratings);
        self.known.extend(newer.known);
        self.taken_off.extend(newer.taken_off);
        self.remove.extend(newer.remove);
    }
    fn merge_photos(
        &mut self,
        photos: BTreeMap<PathBuf, Option<PhotoMeta>>,
        marks_kept: &BTreeSet<PathBuf>,
    ) {
        for (path, mut meta) in photos {
            if !marks_kept.contains(&path) {
                self.marks_kept.remove(&path);
            } else if !self.photos.contains_key(&path) {
                self.marks_kept.insert(path.clone());
            }
            if let Some(new) = meta.as_mut() {
                if new.rebound_from.is_none() {
                    if let Some(older) = (self.photos.get(&path))
                        .and_then(|m| m.as_ref())
                        .filter(|m| m.rebound_from.is_some())
                    {
                        new.rebound_from = older.rebound_from.clone();
                        new.identity = older.identity.clone();
                    }
                }
            }
            self.photos.insert(path, meta);
        }
    }
    fn apply(&self, connection: &mut Connection) -> Result<()> {
        LET_GO.take();
        let tx = connection.transaction()?;
        if let Some(header) = &self.header {
            write_header(&tx, header)?;
        }
        let mut rebound = std::collections::BTreeSet::new();
        let mut written = std::collections::BTreeSet::new();
        // What goes, first: a moved image's file is its old place's until then.
        let (kept, gone): (Vec<_>, Vec<_>) = (self.photos.iter())
            .partition(|(_, meta)| meta.as_ref().is_some_and(PhotoMeta::is_durable));
        for (path, meta) in gone.into_iter().chain(kept) {
            if let Some(old) = meta.as_ref().and_then(|m| m.rebound_from.as_ref()) {
                rebound.insert(old.clone());
                let prior:Option<String>=tx.query_row("SELECT fi.identity FROM images i JOIN image_identity fi ON fi.image_id=i.id WHERE i.path=?1",[serde_json::to_string(path)?],|r|r.get(0)).optional()?;
                if let Some(prior) = prior {
                    rebound.insert(prior);
                }
            }
            written.extend(write_photo(&tx, path, meta.as_ref())?);
        }
        for (id, record) in &self.marks {
            // Let go when the file was saved: that is done above, or the
            // file was found to be the same. One that has a place is there,
            // also when the file has been renamed since it was saved.
            let done = rebound.contains(id) || written.contains(id);
            if record.is_some() || !done {
                write_mark(&tx, id, record.as_ref())?;
            }
        }
        // A file's record let go for one place of it is written again for
        // another that is marked (renamed twice before anything was saved).
        let mut lost = tx.prepare(
            "SELECT i.path,i.favorite,i.elite FROM image_identity fi JOIN images i ON i.id=fi.image_id
            WHERE fi.identity=?1 AND (i.favorite=1 OR i.elite=1)
            AND NOT EXISTS(SELECT 1 FROM file_marks m WHERE m.identity=?1) LIMIT 1",
        )?;
        for id in LET_GO.take() {
            let place = lost.query_row([&id], |r| {
                Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))
            });
            if let Some((path, favorite, elite)) = place.optional()? {
                let record = MarkRecord {
                    path: serde_json::from_str(&path)?,
                    favorite,
                    elite,
                    by_path: false,
                };
                write_mark(&tx, &id, Some(&record))?;
            }
        }
        drop(lost);
        for (path, mark) in &self.ratings {
            write_rating(&tx, path, *mark)?;
        }
        tx.commit()?;
        for file in &self.remove {
            let _ = std::fs::remove_file(file);
        }
        Ok(())
    }
}
enum Action {
    Identify(Arc<Snapshot>, u64),
    Save,
    Flush,
    Backup(Option<String>),
    Restore(PathBuf, bool),
    /// A new library in place of one that cannot be read, with what can
    /// still be read of it.
    Renew,
}
struct Request {
    patch: Patch,
    action: Action,
    /// The window has taken in what `Notice::Elsewhere` told.
    joined: bool,
    /// How many of them have had marks to save, and whether the marks of the
    /// last `Notice::Marks` were older than those asked to be saved by then.
    serial: u64,
    marks_again: bool,
}
/// Whether another window has saved something: how the library was when last
/// looked at.
#[derive(Default)]
struct Watched(
    Option<[u8; 48]>,
    Option<(u64, Option<std::time::SystemTime>)>,
);
impl Watched {
    fn changed(&mut self, store: &Store) -> bool {
        let database = database_path(store);
        // SQLite counts each transaction at the beginning of this file. (The
        // times of files that are being written are not told at once on
        // Windows. This window has no connection open while it waits: closing
        // the file would end its locks elsewhere than on Windows.)
        let count = || {
            let mut head = [0; 48];
            let mut file = std::fs::File::open(database.with_extension("sqlite3-shm")).ok()?;
            std::io::Read::read_exact(&mut file, &mut head).ok()?;
            Some(head)
        };
        let file = std::fs::metadata(&database).ok();
        let now = Self(count(), file.map(|f| (f.len(), f.modified().ok())));
        let changed = (self.0, self.1) != (now.0, now.1);
        *self = now;
        changed
    }
}
pub enum Notice {
    /// Another window has saved the library since this one read it.
    Elsewhere(Box<Elsewhere>),
    /// The marks as another window has saved them, with what waits here (up
    /// to `Request::serial`).
    Marks(Box<Library>, u64),
    Identified(Result<Box<identity::Plan>, String>, u64),
    Saved(Result<(), String>, bool),
    /// Another NoirView window has the library: nothing was saved (`flush`:
    /// before closing), and `marks` or identities changed here wait for it.
    OtherWindow {
        flush: bool,
        marks: bool,
    },
    BackedUp(Result<crate::storage::Written, String>, Option<String>),
    Restored(Result<Box<Library>, String>),
    /// The library was damaged on the disk but whole to read: written anew,
    /// the damaged files kept beside it.
    Mended,
    /// The library's keyword copies removed (once, after a backup), or why not.
    Cleaned(Result<Cleanup, String>),
}
/// The writer still has two requests to finish (a slow disk); the changes
/// stay queued and go with the next request.
#[derive(Debug)]
pub struct WriterBusy;
impl std::fmt::Display for WriterBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("State writer is busy; changes remain queued for retry")
    }
}
impl std::error::Error for WriterBusy {}
/// What `Notice::Identified` says when another window has the library.
pub const OTHER_WINDOW: &str = "Another NoirView window is using this library";
/// The library is another NoirView window's.
#[derive(Debug)]
struct OtherWindow;
impl std::fmt::Display for OtherWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(OTHER_WINDOW)
    }
}
impl std::error::Error for OtherWindow {}
pub struct StateWriter {
    tx: Sender<Request>,
    pending: Patch,
    joined: bool,
    serial: u64,
    marks_again: bool,
    thread: Option<JoinHandle<()>>,
}
impl StateWriter {
    #[cfg(test)]
    pub fn new(store: Store, notify: impl Fn(Notice) + Send + 'static) -> Self {
        Self::of_window(store, None, notify)
    }
    /// `opened`: the library as the window read it and as it began to use it
    /// (without the marks).
    pub fn of_window(
        store: Store,
        mut opened: Option<Box<[Library; 2]>>,
        notify: impl Fn(Notice) + Send + 'static,
    ) -> Self {
        let (tx, rx) = bounded::<Request>(2);
        let thread = std::thread::spawn(move || {
            let mut lock = None;
            let mut connection = None;
            let mut pending = Patch::default();
            let mut mended = 0;
            // Another window has the library: tried again here, without a word
            // to the window until it is free.
            let mut held = false;
            // What it had changed by then, until the window has taken it in.
            let mut elsewhere: Option<Box<Elsewhere>> = None;
            let mut watched = Watched::default();
            let mut serial = 0;
            loop {
                let (request, again) = if held {
                    match rx.recv_timeout(crate::repaint::HELD_INTERVAL) {
                        Ok(request) => (request, false),
                        Err(RecvTimeoutError::Timeout) => {
                            let (patch, action) = (Patch::default(), Action::Save);
                            let (joined, marks_again) = (false, false);
                            #[rustfmt::skip]
                            let request = Request { patch, action, joined, serial, marks_again };
                            (request, true)
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(request) => (request, false),
                        Err(_) => break,
                    }
                };
                pending.merge(request.patch);
                serial = request.serial;
                if request.joined {
                    elsewhere = None;
                }
                if request.marks_again {
                    watched = Watched::default();
                }
                let lock_result = (|| -> Result<()> {
                    if lock.is_none() {
                        let path = store.path.with_file_name("library.lock");
                        std::fs::create_dir_all(path.parent().context("Missing state directory")?)?;
                        let file = std::fs::OpenOptions::new()
                            .create(true)
                            .truncate(false)
                            .read(true)
                            .write(true)
                            .open(path)?;
                        if let Err(e) = fs2::FileExt::try_lock_exclusive(&file) {
                            let held =
                                e.raw_os_error() == fs2::lock_contended_error().raw_os_error();
                            return Err(if held {
                                OtherWindow.into()
                            } else {
                                anyhow::Error::new(e).context("The library could not be locked")
                            });
                        }
                        lock = Some(file);
                    }
                    Ok(())
                })();
                if let Err(e) = lock_result {
                    let error = format!("{e:#}");
                    let other = e.is::<OtherWindow>();
                    held = other;
                    // What the other saves is shown here too.
                    let closing = matches!(request.action, Action::Flush);
                    if other && !closing && watched.changed(&store) {
                        if let Ok(mut library) = load(&store) {
                            let _ = pending
                                .let_go_of_older(|p| Ok((library.mark(p), library.ratings.get(p))));
                            pending.lay_on(&mut library);
                            notify(Notice::Marks(Box::new(library), serial));
                        }
                    }
                    if other && again {
                        continue;
                    }
                    let marks = pending.has_marks();
                    match request.action {
                        Action::Save | Action::Flush if other => notify(Notice::OtherWindow {
                            flush: matches!(request.action, Action::Flush),
                            marks,
                        }),
                        Action::Identify(_, token) => notify(Notice::Identified(Err(error), token)),
                        Action::Save => notify(Notice::Saved(Err(error), false)),
                        Action::Flush => notify(Notice::Saved(Err(error), true)),
                        Action::Backup(slot) => notify(Notice::BackedUp(Err(error), slot)),
                        Action::Restore(_, _) | Action::Renew => {
                            notify(Notice::Restored(Err(error)))
                        }
                    }
                    continue;
                }
                // The last of what the other saved is looked at once this is.
                let mut waited = std::mem::take(&mut held) || request.marks_again;
                let repair = match &request.action {
                    Action::Restore(path, true) => Some(Some(path)),
                    Action::Renew => Some(None),
                    _ => None,
                };
                if let Some(from) = repair {
                    connection = None;
                    (opened, elsewhere) = (None, None);
                    let result = (|| -> Result<Box<Library>> {
                        // A backup that cannot be read changes nothing.
                        let library = match from {
                            Some(backup) => store.read_backup(backup)?,
                            None => salvage(&store),
                        };
                        // Explicit repair preserves raw files before touching an unreadable state.
                        preserve_unreadable(&store)?;
                        rebuild(&store, &library)?;
                        Ok(Box::new(library))
                    })()
                    .map_err(|e| format!("{e:#}"));
                    if result.is_ok() {
                        pending = Patch::default();
                    }
                    notify(Notice::Restored(result));
                    continue;
                }
                let mut save = |connection: &mut Option<Connection>, pending: &mut Patch| {
                    if connection.is_none() {
                        let there = database_path(&store).exists();
                        let mut library = open(&store)?;
                        // Before any change is written: the backup then has
                        // the library as it was.
                        match clean_up(&store, &mut library) {
                            Ok(Some(done)) => notify(Notice::Cleaned(Ok(done))),
                            Ok(None) => {}
                            Err(e) => notify(Notice::Cleaned(Err(format!("{e:#}")))),
                        }
                        // (One made just now has nobody's changes.)
                        let opened = opened.take().filter(|_| there);
                        if let Some([read, base]) = opened.as_deref() {
                            let now = header(&library).ok();
                            elsewhere = now
                                .and_then(|now| Elsewhere::new(read, base, &now))
                                .map(Box::new);
                            waited |= elsewhere.is_some();
                            if let Some(there) = &elsewhere {
                                notify(Notice::Elsewhere(there.clone()));
                            }
                        }
                        pending.let_go_of_older(|path| saved_marks(&library, path))?;
                        *connection = Some(library);
                    }
                    if let (Some(there), Some(mine)) = (&elsewhere, &mut pending.header) {
                        if let Some(joined) = there.joined(mine) {
                            *mine = joined;
                        }
                    }
                    pending.apply(connection.as_mut().unwrap())?;
                    *pending = Patch::default();
                    anyhow::Ok(())
                };
                let mut result = save(&mut connection, &mut pending);
                // Damaged where only a change looks (an index), though all of
                // it can be read: nothing would be saved ever again. Written
                // anew. (Not again and again: the disk may be failing.)
                if result.as_ref().is_err_and(damaged) && mended < 3 {
                    mended += 1;
                    connection = None;
                    let anew = (|| -> Result<()> {
                        let library = load_once(&store)?;
                        preserve_unreadable(&store)?;
                        rebuild(&store, &library)
                    })();
                    if anew.is_ok() {
                        notify(Notice::Mended);
                        result = save(&mut connection, &mut pending);
                    }
                }
                let result = result.map_err(|e| format!("{e:#}"));
                if let (true, Ok(()), Some(library)) = (waited, &result, &connection) {
                    if let Ok(library) = read_library(library) {
                        notify(Notice::Marks(Box::new(library), serial));
                    }
                }
                match request.action {
                    Action::Identify(snapshot, token) => {
                        let plan = result.and_then(|()| {
                            read_identity_library(connection.as_ref().unwrap(), &snapshot)
                                .map(|lib| Box::new(identity::plan(&lib, snapshot)))
                                .map_err(|e| format!("{e:#}"))
                        });
                        notify(Notice::Identified(plan, token));
                    }
                    Action::Save => notify(Notice::Saved(result, false)),
                    Action::Flush => notify(Notice::Saved(result, true)),
                    Action::Backup(slot) => {
                        let result = result.and_then(|()| {
                            (|| -> Result<crate::storage::Written> {
                                let mut library = read_library(connection.as_ref().unwrap())?;
                                if let Some(slot) = &slot {
                                    library.last_backup_slot = Some(slot.clone());
                                }
                                store.back_up(&library)
                            })()
                            .map_err(|e| format!("{e:#}"))
                        });
                        notify(Notice::BackedUp(result, slot));
                    }
                    // Done above.
                    Action::Renew => {}
                    Action::Restore(path, _) => {
                        let result = result.and_then(|()| {
                            (|| -> Result<Box<Library>> {
                                let current = read_library(connection.as_ref().unwrap())?;
                                // Restore uses the same sole writer and transaction path as saves.
                                Ok(Box::new(store.restore(&path, &current)?))
                            })()
                            .map_err(|e| format!("{e:#}"))
                        });
                        notify(Notice::Restored(result));
                    }
                }
            }
        });
        Self {
            tx,
            pending: Patch::default(),
            joined: false,
            serial: 0,
            marks_again: false,
            thread: Some(thread),
        }
    }
    /// From now on what is saved has what `Notice::Elsewhere` told.
    pub fn joined(&mut self) {
        self.joined = true;
    }
    /// The marks of `Notice::Marks` are taken in; false: more was to be saved
    /// since, and they are told again with the next request.
    pub fn marks_are_new(&mut self, serial: u64) -> bool {
        let new = serial == self.serial && self.pending.is_empty();
        self.marks_again |= !new;
        new
    }
    fn request(&mut self, library: &mut Library, action: Action) -> Result<()> {
        self.pending.capture(library);
        let request = Request {
            serial: self.serial + u64::from(!self.pending.is_empty()),
            patch: std::mem::take(&mut self.pending),
            action,
            joined: self.joined,
            marks_again: self.marks_again,
        };
        let serial = request.serial;
        match self.tx.try_send(request) {
            Ok(()) => {
                self.serial = serial;
                self.marks_again = false;
                Ok(())
            }
            Err(TrySendError::Full(request)) => {
                self.pending = request.patch;
                Err(WriterBusy.into())
            }
            Err(TrySendError::Disconnected(request)) => {
                self.pending = request.patch;
                bail!("State writer stopped; changes could not be saved")
            }
        }
    }
    /// The next request would be refused (`WriterBusy`).
    pub fn is_busy(&self) -> bool {
        self.tx.is_full()
    }
    pub fn save(&mut self, library: &mut Library) -> Result<()> {
        self.request(library, Action::Save)
    }
    /// `file` goes once the changes made until now are saved.
    pub fn remove_after_save(&mut self, file: PathBuf) {
        self.pending.remove.push(file);
    }
    pub fn identify(
        &mut self,
        library: &mut Library,
        snapshot: Arc<Snapshot>,
        token: u64,
    ) -> Result<()> {
        self.request(library, Action::Identify(snapshot, token))
    }
    pub fn flush(&mut self, library: &mut Library) -> Result<()> {
        self.request(library, Action::Flush)
    }
    pub fn backup(&mut self, library: &mut Library, slot: Option<String>) -> Result<()> {
        self.request(library, Action::Backup(slot))
    }
    pub fn restore(&mut self, library: &mut Library, path: PathBuf, repair: bool) -> Result<()> {
        if repair {
            let request = Request {
                patch: Patch::default(),
                action: Action::Restore(path, true),
                joined: false,
                serial: self.serial,
                marks_again: false,
            };
            self.tx
                .try_send(request)
                .map_err(|_| anyhow::anyhow!("State writer is busy; try restore again"))
        } else {
            self.request(library, Action::Restore(path, false))
        }
    }
    /// A new library in place of the unreadable one (its files are kept);
    /// `Notice::Restored` tells when it is in use.
    pub fn renew(&mut self) -> Result<()> {
        let request = Request {
            patch: Patch::default(),
            action: Action::Renew,
            joined: false,
            serial: self.serial,
            marks_again: false,
        };
        self.tx
            .try_send(request)
            .map_err(|_| anyhow::anyhow!("State writer is busy; try again"))
    }
    pub fn shutdown(mut self) {
        drop(self.tx);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PhotoMeta;
    use crossbeam_channel::{unbounded, Receiver};

    #[test]
    fn a_disk_error_that_passes_is_waited_out() {
        let failing = |errors: usize, code: i32| {
            let mut asked = 0;
            let done = patiently(|| {
                asked += 1;
                if asked > errors {
                    return Ok(());
                }
                let error = rusqlite::ffi::Error::new(code);
                Err(rusqlite::Error::SqliteFailure(error, None)).context("Cannot open")
            });
            (done.is_ok(), asked)
        };
        use rusqlite::ffi;
        assert_eq!(failing(0, 0), (true, 1));
        assert_eq!(failing(2, ffi::SQLITE_IOERR_DELETE_NOENT), (true, 3));
        assert_eq!(failing(2, ffi::SQLITE_CANTOPEN), (true, 3));
        assert_eq!(failing(9, ffi::SQLITE_IOERR), (false, 5));
        assert_eq!(failing(9, ffi::SQLITE_NOTADB), (false, 1));
        assert_eq!(failing(9, ffi::SQLITE_CORRUPT), (false, 1));
    }
    /// Another program holds the library just when NoirView starts.
    #[test]
    fn a_library_that_cannot_be_read_for_a_moment_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            path: dir.path().join("library.json"),
            exe_dir: dir.path().into(),
        };
        let mut library = Library::default();
        library.settings.volume = 0.25;
        store.save(&library).unwrap();
        let (database, aside) = (database_path(&store), dir.path().join("aside"));
        std::fs::rename(&database, &aside).unwrap();
        std::fs::create_dir(&database).unwrap();
        let back = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            std::fs::remove_dir(&database).unwrap();
            std::fs::rename(&aside, &database).unwrap();
        });
        let read = store.load();
        back.join().unwrap();
        assert_eq!(read.unwrap().settings.volume, 0.25);
    }
    #[test]
    fn a_value_that_cannot_be_read_takes_no_other_settings_along() {
        let mut library = Library {
            schema: 1,
            ..Default::default()
        };
        library.settings.order = crate::model::Order::Shuffle;
        library.settings.destination = "/kept".into();
        library.settings.watched_folders = ["/a", "/b"]
            .map(|path| serde_json::from_value(serde_json::json!({ "path": path })).unwrap())
            .into();
        library.create_manual_tag("sky".into());
        library.last_folder = Some("/a".into());
        let whole = serde_json::to_value(&library).unwrap();
        let read = |header: &Value| readable_header(&header.to_string()).unwrap();
        assert_eq!(serde_json::to_value(read(&whole)).unwrap(), whole);
        // Values of another kind: one setting, one folder of a list, one of
        // the library's own.
        let mut broken = whole.clone();
        broken["settings"]["slideshow_secs"] = "five".into();
        broken["settings"]["watched_folders"][0] = "/a".into();
        broken["last_grid"] = 7.into();
        let new = read(&broken);
        let mut wanted = library.clone();
        wanted.settings.slideshow_secs = Library::default().settings.slideshow_secs;
        wanted.settings.watched_folders.remove(0);
        wanted.last_grid = Library::default().last_grid;
        assert_eq!(
            serde_json::to_value(new).unwrap(),
            serde_json::to_value(wanted).unwrap()
        );
        assert!(readable_header("{\"schema\": 1, \"sett").is_none());
    }
    /// Damaged in an index, which only changes look at.
    #[test]
    fn a_library_that_can_be_read_but_not_changed_is_written_anew() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let mut library = Library {
            schema: 1,
            ..Default::default()
        };
        library.settings.volume = 0.25;
        let path = |n: usize| PathBuf::from(format!("/images/{n:05}.jpg"));
        for n in 0..300 {
            library.photos.entry(path(n)).or_default().favorite = true;
        }
        rebuild(&store, &library).unwrap();
        let damage = || {
            let database = database_path(&store);
            let root: i64 = Connection::open(&database)
                .unwrap()
                .query_row(
                    "SELECT rootpage FROM sqlite_master WHERE name='sqlite_autoindex_images_1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let mut data = std::fs::read(&database).unwrap();
            data[(root as usize - 1) * 4096..root as usize * 4096].fill(0xa5);
            std::fs::write(&database, data).unwrap();
        };
        damage();
        let mut library = load(&store).unwrap();
        let kept = || {
            let names = std::fs::read_dir(dir.path()).unwrap();
            names
                .filter(|e| {
                    let name = e.as_ref().unwrap().file_name();
                    (name.to_string_lossy()).starts_with("before-restore-unreadable-")
                })
                .count()
        };
        let (mut writer, rx) = writer(&store);
        library.photos.entry(path(7)).or_default().elite = true;
        library.photos.entry(path(400)).or_default().favorite = true;
        writer.save(&mut library).unwrap();
        let next = || rx.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(next(), Notice::Mended));
        assert!(matches!(next(), Notice::Saved(Ok(()), false)));
        assert_eq!(kept(), 1);
        // And saved as usual from now on.
        library.photos.entry(path(401)).or_default().favorite = true;
        writer.flush(&mut library).unwrap();
        assert!(matches!(next(), Notice::Saved(Ok(()), true)));
        writer.shutdown();
        assert_eq!(kept(), 1);
        let read = load(&store).unwrap();
        assert_eq!(read.settings.volume, 0.25);
        assert_eq!(read.photos.iter().filter(|(_, m)| m.favorite).count(), 302);
        assert!(read.photos.get(&path(7)).unwrap().elite);
    }
    #[test]
    fn a_new_library_keeps_what_can_be_read_of_a_broken_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let mut library = Library {
            schema: 1,
            ..Default::default()
        };
        library.settings.order = crate::model::Order::Shuffle;
        library.create_manual_tag("sky".into());
        for n in 0..4000 {
            let path = PathBuf::from(format!("/images/{n:05}-with-a-longer-name.jpg"));
            library.photos.entry(path).or_default().favorite = true;
        }
        rebuild(&store, &library).unwrap();
        // A page in the middle of the images' table is gone.
        let database = database_path(&store);
        let page: usize = {
            let connection = Connection::open(&database).unwrap();
            let read = |sql: &str| {
                connection
                    .query_row(sql, [], |r| r.get::<_, i64>(0))
                    .unwrap()
            };
            assert_eq!(read("PRAGMA page_size"), 4096);
            let root = read("SELECT rootpage FROM sqlite_master WHERE name='images'");
            // The root's cells name the leaves: one in the middle.
            let data = std::fs::read(&database).unwrap();
            let root = &data[(root as usize - 1) * 4096..][..4096];
            assert_eq!(root[0], 5, "a page of pages");
            let cells = u16::from_be_bytes([root[3], root[4]]) as usize;
            assert!(cells > 10, "{cells}");
            let at = 12 + cells / 2 * 2;
            let cell = u16::from_be_bytes([root[at], root[at + 1]]) as usize;
            u32::from_be_bytes(root[cell..cell + 4].try_into().unwrap()) as usize
        };
        let mut data = std::fs::read(&database).unwrap();
        data[(page - 1) * 4096..page * 4096].fill(0xa5);
        std::fs::write(&database, &data).unwrap();
        assert!(load(&store).is_err());
        let (mut writer, rx) = writer(&store);
        writer.renew().unwrap();
        let new = match rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap() {
            Notice::Restored(Ok(library)) => library,
            Notice::Restored(Err(e)) => panic!("{e}"),
            _ => panic!("another notice"),
        };
        writer.shutdown();
        assert!(
            (3800..4000).contains(&new.photos.len()),
            "{}",
            new.photos.len()
        );
        assert!(new
            .photos
            .contains_key(Path::new("/images/00000-with-a-longer-name.jpg")));
        assert!(new
            .photos
            .contains_key(Path::new("/images/03999-with-a-longer-name.jpg")));
        assert_eq!(new.settings.order, crate::model::Order::Shuffle);
        assert!(new.tags.contains("sky"));
        // Read as any library now, and the broken file is kept as it was.
        assert_eq!(load(&store).unwrap().photos.len(), new.photos.len());
        let kept = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.to_string_lossy().contains("before-restore-unreadable-"))
            .unwrap();
        assert_eq!(std::fs::read(kept.join("library.sqlite3")).unwrap(), data);
    }

    fn store(dir: &Path) -> Store {
        Store {
            path: dir.join("library.json"),
            exe_dir: dir.into(),
        }
    }
    fn writer(store: &Store) -> (StateWriter, Receiver<Notice>) {
        let (tx, rx) = unbounded();
        (
            StateWriter::new(store.clone(), move |notice| {
                tx.send(notice).unwrap();
            }),
            rx,
        )
    }
    fn saved(rx: &Receiver<Notice>, flush: bool) -> Result<(), String> {
        match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Notice::Saved(result, actual) => {
                assert_eq!(actual, flush);
                result
            }
            // (Told once another window has saved.)
            Notice::Marks(..) => saved(rx, flush),
            _ => panic!("Expected save result"),
        }
    }
    fn fixture() -> Library {
        let mut lib = Library {
            schema: 1,
            ..Default::default()
        };
        lib.photos.insert(
            "日本語 & night.png".into(),
            PhotoMeta {
                identity: None,
                rebound_from: None,
                favorite: true,
                elite: true,
                tags: ["night", "日本語"].into_iter().collect(),
            },
        );
        lib.tags.insert("night".into());
        lib.hidden_tags.insert("hidden".into());
        lib.settings.hover = true;
        lib
    }
    /// Marked, moved, saved again and renamed in any order, with the library
    /// saved now and then: every marked image in the library whose file is
    /// known has the file's record, and all marks are read back as they are.
    #[test]
    fn marks_and_the_records_of_their_files_stay_together() {
        use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
        let number = |name: &str, usual: u64| {
            let set = std::env::var(name).ok().and_then(|n| n.parse().ok());
            set.unwrap_or(usual)
        };
        let first = number("NOIRVIEW_STATE_SEED", 0);
        for seed in first..first + number("NOIRVIEW_STATE_ROUNDS", 60) {
            let mut rng = StdRng::seed_from_u64(seed);
            let dir = tempfile::tempdir().unwrap();
            let store = store(dir.path());
            let mut connection = open(&store).unwrap();
            let mut lib = Library {
                schema: 1,
                ..Default::default()
            };
            lib.settings.marks_in_images = false;
            let paths: Vec<PathBuf> = (0..5)
                .map(|n| dir.path().join(format!("{n}.jpg")))
                .collect();
            for path in &paths[..3] {
                std::fs::write(path, b"image").unwrap();
            }
            let mut pending = Patch::default();
            let mut plan: Option<identity::Plan> = None;
            let mut log = Vec::<String>::new();
            let look = |rng: &mut StdRng, all: bool| {
                let seen = (paths.iter())
                    .filter(|p| p.exists() && (all || rng.gen_bool(0.8)))
                    .map(|p| {
                        let identity = identity::capture(p);
                        (p.clone(), identity::Observation { identity })
                    })
                    .collect();
                Arc::new(identity::Snapshot {
                    paths: seen,
                    serial: 0,
                })
            };
            let rewrite = |path: &Path| {
                let new = path.with_extension("new");
                std::fs::write(&new, b"image, again").unwrap();
                let id = identity::capture(&new);
                std::fs::rename(new, path).unwrap();
                id
            };
            let whole = |connection: &Connection, log: &[String]| {
                let mut q = connection
                    .prepare(
                        "SELECT i.path FROM images i JOIN image_identity fi ON fi.image_id=i.id
                        WHERE (i.favorite=1 OR i.elite=1)
                        AND NOT EXISTS(SELECT 1 FROM file_marks m WHERE m.identity=fi.identity)",
                    )
                    .unwrap();
                let lacking = q.query_map([], |r| r.get::<_, String>(0)).unwrap();
                let lacking: Vec<_> = lacking.map(Result::unwrap).collect();
                assert!(
                    lacking.is_empty(),
                    "seed {seed}: no record of the files of {lacking:?}\n{}",
                    log.join("\n")
                );
            };
            for _ in 0..rng.gen_range(3..40) {
                let path = paths.choose(&mut rng).unwrap();
                let other = paths.choose(&mut rng).unwrap();
                let name = |p: &Path| p.file_stem().unwrap().to_string_lossy().into_owned();
                match rng.gen_range(0..12) {
                    0..=2 if path.exists() => {
                        let mark = rng.gen_bool(0.7);
                        log.push(format!("mark {} {mark}", name(path)));
                        lib.photos.entry(path.clone()).or_default().favorite = mark;
                    }
                    3 if path.exists() && !other.exists() => {
                        log.push(format!("move {} to {}", name(path), name(other)));
                        std::fs::rename(path, other).unwrap();
                        if let Some(mut meta) = lib.photos.remove(path) {
                            meta.identity = None;
                            lib.photos.insert(other.clone(), meta);
                        }
                    }
                    4 if path.exists() => {
                        let written = rewrite(path);
                        let id = rng.gen::<bool>().then_some(written);
                        log.push(format!("saved {} ({})", name(path), id.is_some()));
                        lib.rebind_file(path, id.flatten());
                    }
                    5 if path.exists() && !other.exists() => {
                        log.push(format!("renamed {} to {}", name(path), name(other)));
                        std::fs::rename(path, other).unwrap();
                    }
                    6 if path.exists() && rng.gen_ratio(1, 2) => {
                        log.push(format!("saved elsewhere {}", name(path)));
                        rewrite(path);
                    }
                    7 => {
                        log.push("queued".into());
                        let mut patch = Patch::default();
                        patch.capture(&mut lib);
                        pending.merge(patch);
                    }
                    8 => {
                        log.push("library saved".into());
                        let mut patch = Patch::default();
                        patch.capture(&mut lib);
                        pending.merge(patch);
                        std::mem::take(&mut pending).apply(&mut connection).unwrap();
                        whole(&connection, &log);
                    }
                    9 => {
                        log.push("looked".into());
                        let mut patch = Patch::default();
                        patch.capture(&mut lib);
                        pending.merge(patch);
                        std::mem::take(&mut pending).apply(&mut connection).unwrap();
                        whole(&connection, &log);
                        let seen = look(&mut rng, false);
                        let known = read_identity_library(&connection, &seen).unwrap();
                        plan = Some(identity::plan(&known, seen));
                    }
                    _ => {
                        if let Some(plan) = plan.take() {
                            let done = plan.apply(&mut lib).is_ok();
                            log.push(format!("what was seen is taken: {done}"));
                        }
                    }
                }
            }
            for round in 0..3 {
                log.push(format!("at the end {round}"));
                let mut patch = Patch::default();
                patch.capture(&mut lib);
                pending.merge(patch);
                std::mem::take(&mut pending).apply(&mut connection).unwrap();
                whole(&connection, &log);
                let marks = |lib: &Library| -> std::collections::BTreeSet<PathBuf> {
                    let marked = lib.photos.iter().filter(|(_, m)| m.favorite);
                    marked.map(|(p, _)| p.clone()).collect()
                };
                let read = read_library(&connection).unwrap();
                assert_eq!(marks(&read), marks(&lib), "seed {seed}\n{}", log.join("\n"));
                let seen = look(&mut rng, true);
                let known = read_identity_library(&connection, &seen).unwrap();
                let taken = identity::plan(&known, seen).apply(&mut lib).is_ok();
                log.push(format!("what is there is taken: {taken}"));
                // (Refused once when the library differs from what is here:
                // that is saved again for the next look.)
                assert!(taken || round == 0, "seed {seed}\n{}", log.join("\n"));
            }
        }
    }
    #[test]
    fn manual_and_additional_palette_sources_survive_writer_flush_without_rewriting_legacy_json() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let mut lib = fixture();
        lib.create_manual_tag("own crème brûlée".into());
        lib.learn_tags(&std::collections::BTreeSet::from(["camera".into()]));
        let legacy = serde_json::to_vec(&lib).unwrap();
        std::fs::write(&store.path, &legacy).unwrap();
        let (mut writer, rx) = writer(&store);
        writer.flush(&mut lib).unwrap();
        saved(&rx, true).unwrap();
        drop(writer);
        let restored = store.load().unwrap();
        assert!(restored.is_manual_tag("own crème brûlée"));
        assert!(!restored.is_manual_tag("camera"));
        assert!(!restored.is_manual_tag("night"));
        assert_eq!(restored.tags, lib.tags);
        assert_eq!(restored.hidden_tags, lib.hidden_tags);
        assert!(restored.photos[std::path::Path::new("日本語 & night.png")].favorite);
        assert_eq!(std::fs::read(store.path).unwrap(), legacy);
    }
    #[test]
    fn display_and_prefetch_settings_survive_writer_flush_and_store_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let mut lib = fixture();
        lib.settings.prefetch_ahead = 0;
        lib.settings.wheel_up_next = false;
        lib.settings.history_limit = 24;
        lib.settings.tags_max_width = Some(1012.);
        lib.settings.prefetch_behind = 32;
        lib.settings.lens_border = false;
        lib.settings.lens_soft_edges = true;
        lib.settings.lens_feather_px = 28.;
        lib.settings.lens_full_window = true;
        lib.settings.jpeg_preview = false;
        lib.settings.display_mode = Some(crate::model::DisplayMode::Fill);
        lib.settings.thumbnail_cache_mb = 64;
        let (mut writer, rx) = writer(&store);
        writer.flush(&mut lib).unwrap();
        saved(&rx, true).unwrap();
        drop(writer);
        let restored = store.load().unwrap();
        assert_eq!(
            restored.settings.view_mode(),
            crate::model::DisplayMode::Fill
        );
        assert_eq!(restored.settings.thumbnail_cache_mb, 64);
        assert!(!restored.settings.wheel_up_next);
        assert_eq!(restored.settings.history_limit, 24);
        assert_eq!(restored.settings.tags_max_width, Some(1012.));
        assert!(!restored.settings.lens_border && !restored.settings.jpeg_preview);
        assert!(restored.settings.lens_soft_edges && restored.settings.lens_full_window);
        assert_eq!(restored.settings.lens_feather_px, 28.);
        assert_eq!(
            (
                restored.settings.prefetch_ahead,
                restored.settings.prefetch_behind
            ),
            (0, 32)
        );
        assert!(restored.photos.values().any(|p| p.favorite && p.elite));
    }
    #[test]
    fn legacy_import_preserves_original_and_normalizes_user_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let lib = fixture();
        let original = serde_json::to_vec_pretty(&lib).unwrap();
        std::fs::write(&store.path, &original).unwrap();
        let connection = open(&store).unwrap();
        // The marks come in; the keyword copies do not (the library keeps
        // marks only; the original file keeps them).
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM keywords", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        let mut expected = Library {
            manual_tags: Some(Default::default()),
            ..lib.clone()
        };
        expected.photos.forget_keywords();
        assert_eq!(
            serde_json::to_value(store.load().unwrap()).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        assert_eq!(std::fs::read(&store.path).unwrap(), original);
        assert!(store.load().unwrap().photos.take_changes().is_empty());
    }
    #[test]
    fn navigation_patch_writes_no_photo_rows_and_one_edit_preserves_ids() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let mut lib = fixture();
        for i in 0..5000 {
            lib.photos.insert(
                format!("{i}.jpg").into(),
                PhotoMeta {
                    elite: true,
                    ..Default::default()
                },
            );
        }
        store.save(&lib).unwrap();
        lib.photos.clear_changes();
        let mut connection = open(&store).unwrap();
        let id: i64 = connection
            .query_row(
                "SELECT id FROM images WHERE path=?1",
                [serde_json::to_string(Path::new("123.jpg")).unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        let before = connection.total_changes();
        lib.last_image = Some("4000.jpg".into());
        let mut patch = Patch::default();
        patch.capture(&mut lib);
        assert!(patch.photos.is_empty());
        patch.apply(&mut connection).unwrap();
        assert_eq!(connection.total_changes() - before, 1);
        lib.photos.entry("123.jpg".into()).or_default().favorite = true;
        patch.capture(&mut lib);
        assert_eq!(patch.photos.len(), 1);
        patch.apply(&mut connection).unwrap();
        assert!(store.load().unwrap().photos[Path::new("123.jpg")].favorite);
        let after: i64 = connection
            .query_row(
                "SELECT id FROM images WHERE path=?1",
                [serde_json::to_string(Path::new("123.jpg")).unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(id, after);
    }
    #[test]
    fn failed_transaction_rolls_back_and_retries_all_record_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        store.save(&Library::default()).unwrap();
        let control = open(&store).unwrap();
        control.execute_batch("CREATE TRIGGER fail_save BEFORE INSERT ON images BEGIN SELECT RAISE(ABORT,'injected write failure'); END;").unwrap();
        let (mut writer, rx) = writer(&store);
        let mut lib = fixture();
        writer.save(&mut lib).unwrap();
        assert!(saved(&rx, false).is_err());
        assert!(store.load().unwrap().photos.is_empty());
        assert!(!store.load().unwrap().settings.hover);
        control.execute_batch("DROP TRIGGER fail_save;").unwrap();
        // Photo dirty flags were already drained; the worker retains the failed delta.
        assert!(lib.photos.take_changes().is_empty());
        writer.flush(&mut lib).unwrap();
        saved(&rx, true).unwrap();
        assert_eq!(store.load().unwrap().photos.len(), 1);
        assert!(store.load().unwrap().settings.hover);
        writer.shutdown();
    }
    #[test]
    fn bounded_writer_coalesces_changes_without_waiting_for_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (tx, rx) = unbounded();
        let (entered_tx, entered_rx) = bounded(1);
        let (release_tx, release_rx) = bounded(1);
        let mut first = true;
        // Block the first completion after commit to deterministically simulate a busy disk worker.
        let first_call = std::sync::Mutex::new(move || {
            if first {
                first = false;
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            }
        });
        let mut writer = StateWriter::new(store.clone(), move |notice| {
            first_call.lock().unwrap()();
            tx.send(notice).unwrap();
        });
        let mut lib = fixture();
        writer.save(&mut lib).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        lib.photos.insert("added.jpg".into(), PhotoMeta::default());
        writer.save(&mut lib).unwrap();
        lib.photos.remove(Path::new("日本語 & night.png"));
        writer.save(&mut lib).unwrap();
        for i in 0..100 {
            lib.photos.entry("added.jpg".into()).or_default().favorite = i % 2 == 1;
            lib.last_image = Some(format!("{i}.jpg").into());
            assert!(writer.save(&mut lib).unwrap_err().is::<WriterBusy>());
        }
        assert_eq!(writer.pending.photos.len(), 1);
        release_tx.send(()).unwrap();
        for _ in 0..3 {
            saved(&rx, false).unwrap();
        }
        writer.flush(&mut lib).unwrap();
        saved(&rx, true).unwrap();
        let actual = store.load().unwrap();
        assert_eq!(actual.last_image, lib.last_image);
        assert_eq!(*actual.photos, *lib.photos);
        writer.shutdown();
    }
    #[test]
    fn a_mark_that_the_image_says_itself_does_not_wait_for_the_library() {
        let (image, other) = (Path::new("a.jpg"), Path::new("b.jpg"));
        let waits = |change: &dyn Fn(&mut Library)| {
            let mut lib = Library::default();
            change(&mut lib);
            let mut patch = Patch::default();
            patch.capture(&mut lib);
            patch.has_marks()
        };
        assert!(!waits(&|_| {}));
        assert!(!waits(&|lib| assert!(lib.rating_read(image, Some(5)))));
        assert!(waits(&|lib| lib.set_mark(image, Some(Mark::Favorite))));
        assert!(waits(&|lib| {
            lib.rating_read(image, Some(5));
            lib.set_mark(other, Some(Mark::Favorite));
        }));
        assert!(waits(&|lib| {
            lib.rating_read(image, Some(5));
            lib.set_mark(image, None);
        }));
        // Taken off in the image too.
        assert!(!waits(&|lib| {
            lib.rating_read(image, Some(5));
            lib.set_mark(image, None);
            lib.rating_read(image, Some(0));
        }));
        // Its file changed (a keyword): it has no mark, nor had one.
        assert!(!waits(&|lib| {
            lib.photos.entry(image.into()).or_default().identity = Some("id".into());
        }));
        // In two savings: the image of the first is known by the second.
        let mut lib = Library::default();
        let mut pending = Patch::default();
        let mut waits = |change: &dyn Fn(&mut Library)| {
            change(&mut lib);
            let mut patch = Patch::default();
            patch.capture(&mut lib);
            pending.merge(patch);
            pending.has_marks()
        };
        assert!(!waits(&|lib| assert!(lib.rating_read(image, Some(4)))));
        // (Its file has become known.)
        let known = |lib: &mut Library| {
            lib.photos.entry(image.into()).or_default().identity = Some("id".into());
        };
        assert!(!waits(&known));
        assert!(waits(&|lib| lib.set_mark(image, None)));
        assert!(!waits(&|lib| assert!(!lib.rating_read(image, Some(0)))));
        assert!(!waits(&known));
        // One in the library only, taken off.
        let mut lib = Library::default();
        lib.set_mark(image, Some(Mark::Elite));
        lib.photos.clear_changes();
        lib.set_mark(image, None);
        let mut patch = Patch::default();
        patch.capture(&mut lib);
        assert!(patch.has_marks());
    }
    #[test]
    fn another_instance_cannot_write_and_retry_retains_unsaved_edits() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.path().join("library.lock"))
            .unwrap();
        fs2::FileExt::lock_exclusive(&lock).unwrap();
        let (mut writer, rx) = writer(&store);
        let mut lib = fixture();
        writer.save(&mut lib).unwrap();
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            Notice::OtherWindow {
                flush: false,
                marks: true
            }
        ));
        // Tried again without asking the window, and without a word to it.
        assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err());
        fs2::FileExt::unlock(&lock).unwrap();
        saved(&rx, false).unwrap();
        lib.photos.forget_keywords();
        assert_eq!(*store.load().unwrap().photos, *lib.photos);
        writer.shutdown();
    }
    #[test]
    fn a_waiting_window_follows_the_marks_that_another_saves() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let [a, b, c, d] = ["a.jpg", "b.jpg", "c.jpg", "d.jpg"].map(Path::new);
        let marks = |lib: &Library| [a, b, c, d].map(|path| lib.mark(path));
        let (elite, favorite) = (Some(Mark::Elite), Some(Mark::Favorite));
        let (mut first, first_rx) = writer(&store);
        let mut one = Library::default();
        one.set_mark(a, elite);
        first.save(&mut one).unwrap();
        saved(&first_rx, false).unwrap();
        // Another window opens, and has a keyword and a mark of its own.
        let (mut second, second_rx) = writer(&store);
        let mut two = store.load().unwrap();
        two.photos
            .set_keywords(a.into(), [String::from("sea")].into_iter().collect());
        two.set_mark(b, favorite);
        second.save(&mut two).unwrap();
        // What the other saves from now on is shown.
        one.set_mark(a, None);
        one.set_mark(c, favorite);
        first.save(&mut one).unwrap();
        saved(&first_rx, false).unwrap();
        // (Changed after the last request: told again later.)
        let follow = |second: &mut StateWriter, two: &mut Library, expected: [_; 4]| {
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while marks(two) != expected {
                assert!(std::time::Instant::now() < end, "{:?}", marks(two));
                match second_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    Notice::Marks(saved, serial) if second.marks_are_new(serial) => {
                        two.follow_marks(*saved);
                    }
                    Notice::Marks(..) => second.save(two).unwrap(),
                    _ => {}
                }
            }
        };
        follow(&mut second, &mut two, [None, favorite, favorite, None]);
        assert_eq!(two.photos[a].tags.len(), 1);
        // Also when this one has something to save all the time.
        one.set_mark(a, elite);
        first.save(&mut one).unwrap();
        saved(&first_rx, false).unwrap();
        let start = std::time::Instant::now();
        while two.mark(a).is_none() {
            assert!(start.elapsed() < Duration::from_secs(10));
            let _ = second.save(&mut two);
            for notice in second_rx.try_iter() {
                if let Notice::Marks(saved, serial) = notice {
                    if second.marks_are_new(serial) {
                        two.follow_marks(*saved);
                    }
                }
            }
            std::thread::sleep(crate::repaint::HELD_INTERVAL / 4);
        }
        one.set_mark(a, None);
        first.save(&mut one).unwrap();
        saved(&first_rx, false).unwrap();
        // The last thing the other saved is seen once it has closed, and
        // everything is saved.
        one.set_mark(d, elite);
        first.save(&mut one).unwrap();
        saved(&first_rx, false).unwrap();
        first.shutdown();
        follow(&mut second, &mut two, [None, favorite, favorite, elite]);
        second.flush(&mut two).unwrap();
        while !matches!(
            second_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            Notice::Saved(Ok(()), true)
        ) {}
        second.shutdown();
        assert_eq!(marks(&store.load().unwrap()), marks(&two));
    }
    /// A waiting window that has only written keywords into an image does not
    /// keep the mark that another window takes off (or gives) after that, nor
    /// save it once it can.
    #[test]
    fn a_mark_changed_in_another_window_is_newer_than_an_image_written_again_here() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let paths = ["off.jpg", "on.jpg", "own.jpg"].map(Path::new);
        let [off, on, own] = paths;
        let marks = |lib: &Library| paths.map(|path| (lib.mark(path), lib.ratings.get(path)));
        let (elite, favorite) = (Some(Mark::Elite), Some(Mark::Favorite));
        // The mark is in the image too.
        let mark = |lib: &mut Library, path: &Path, mark| {
            lib.set_mark(path, mark);
            lib.ratings.set(path, mark);
        };
        // It has asked to save its own before, not yet, or never heard of
        // the other's.
        for way in ["asked", "not yet", "never"] {
            let (mut first, first_rx) = writer(&store);
            let mut one = store.load().unwrap();
            for (path, n) in [(off, 1), (on, 2), (own, 3)] {
                mark(&mut one, path, favorite.filter(|_| path != on));
                one.photos.entry(path.into()).or_default().identity = Some(format!("{n} {way}"));
            }
            first.save(&mut one).unwrap();
            saved(&first_rx, false).unwrap();
            let (mut second, second_rx) = writer(&store);
            let mut two = store.load().unwrap();
            for path in paths {
                two.rebind_file(path, Some(format!("again {path:?} {way}")));
            }
            mark(&mut two, own, elite);
            if way == "asked" {
                second.save(&mut two).unwrap();
            }
            mark(&mut one, off, None);
            mark(&mut one, on, favorite);
            first.save(&mut one).unwrap();
            saved(&first_rx, false).unwrap();
            let expected = [(None, None), (favorite, favorite), (elite, elite)];
            if way == "asked" {
                let end = std::time::Instant::now() + Duration::from_secs(10);
                while marks(&two) != expected {
                    assert!(std::time::Instant::now() < end, "{:?}", marks(&two));
                    match second_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                        Notice::Marks(saved, serial) if second.marks_are_new(serial) => {
                            two.follow_marks(*saved);
                        }
                        Notice::Marks(..) => second.save(&mut two).unwrap(),
                        _ => {}
                    }
                }
            } else if way == "not yet" {
                two.follow_marks(store.load().unwrap());
                assert_eq!(marks(&two), expected);
            }
            first.shutdown();
            second.flush(&mut two).unwrap();
            while !matches!(
                second_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                Notice::Saved(Ok(()), true)
            ) {}
            second.shutdown();
            assert_eq!(marks(&store.load().unwrap()), expected, "{way}");
        }
    }
    /// A waiting window notes as it starts which marks stay with their paths
    /// (`keep_marks_by_path`). What another window makes of one after that is
    /// newer: it is not asked about on closing, nor saved from here.
    #[test]
    fn a_mark_noted_for_its_file_is_older_than_one_changed_in_another_window() {
        let paths = ["changed.jpg", "off.jpg", "same.jpg"].map(Path::new);
        let (elite, favorite) = (Some(Mark::Elite), Some(Mark::Favorite));
        let noted = |lib: &Library| {
            let records: BTreeMap<_, _> = (lib.tracked_marks.iter())
                .map(|(_, r)| (r.path.clone(), (r.mark(), r.by_path)))
                .collect();
            paths.map(|path| records.get(path).copied())
        };
        for way in ["asked", "not yet", "never"] {
            let dir = tempfile::tempdir().unwrap();
            let store = store(dir.path());
            let (mut first, first_rx) = writer(&store);
            let mut one = Library::default();
            for (n, path) in paths.into_iter().enumerate() {
                one.photos.entry(path.into()).or_default().identity = Some(format!("{n}"));
                one.set_mark(path, elite);
                one.ratings.set(path, elite);
            }
            first.save(&mut one).unwrap();
            saved(&first_rx, false).unwrap();
            let (mut second, second_rx) = writer(&store);
            let mut two = store.load().unwrap();
            for path in paths {
                two.keep_marks_by_path(path);
            }
            assert_eq!(noted(&two), [Some((elite, true)); 3]);
            if way == "asked" {
                second.save(&mut two).unwrap();
            }
            for (path, mark) in [(paths[0], favorite), (paths[1], None)] {
                one.set_mark(path, mark);
                one.ratings.set(path, mark);
            }
            first.save(&mut one).unwrap();
            saved(&first_rx, false).unwrap();
            let expected = [Some((favorite, false)), None, Some((elite, true))];
            if way == "asked" {
                let end = std::time::Instant::now() + Duration::from_secs(10);
                while noted(&two) != expected {
                    assert!(std::time::Instant::now() < end, "{:?}", noted(&two));
                    match second_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                        Notice::Marks(saved, serial) if second.marks_are_new(serial) => {
                            two.follow_marks(*saved);
                        }
                        Notice::Marks(..) => second.save(&mut two).unwrap(),
                        _ => {}
                    }
                }
            } else if way == "not yet" {
                two.follow_marks(store.load().unwrap());
                assert_eq!(noted(&two), expected);
            }
            if way != "never" {
                second.flush(&mut two).unwrap();
                loop {
                    let notice = second_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                    if let Notice::OtherWindow { flush: true, marks } = notice {
                        assert!(!marks, "{way}");
                        break;
                    }
                }
            }
            first.shutdown();
            second.flush(&mut two).unwrap();
            while !matches!(
                second_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                Notice::Saved(Ok(()), true)
            ) {}
            second.shutdown();
            let after = store.load().unwrap();
            assert_eq!(noted(&after), expected, "{way}");
            assert_eq!(paths.map(|p| after.mark(p)), [favorite, None, elite]);
        }
    }
    /// An image without a mark was deleted in a waiting window; it is back,
    /// and another window marks it. A mark changed in the waiting window
    /// stays, but not what is known of the image without it: the image is
    /// read again, and says what the other window has written into it.
    #[test]
    fn a_deleted_image_that_is_back_has_the_mark_another_window_gives_it() {
        let paths = ["plain.jpg", "marked.jpg", "here.jpg"].map(Path::new);
        let [plain, marked, here] = paths;
        let (elite, favorite) = (Some(Mark::Elite), Some(Mark::Favorite));
        let marks = |lib: &Library| paths.map(|p| (lib.mark(p), lib.ratings.get(p)));
        let expected = [(elite, elite), (None, None), (favorite, None)];
        for asked in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let store = store(dir.path());
            let (mut first, first_rx) = writer(&store);
            let mut one = Library::default();
            for (n, path) in paths.into_iter().enumerate() {
                one.photos.entry(path.into()).or_default().identity = Some(format!("{n}"));
            }
            one.set_mark(marked, favorite);
            one.ratings.set(marked, favorite);
            first.save(&mut one).unwrap();
            saved(&first_rx, false).unwrap();
            let (mut second, second_rx) = writer(&store);
            let mut two = store.load().unwrap();
            for path in [plain, marked] {
                two.photos.remove(path);
                two.ratings.set(path, None);
            }
            two.set_mark(here, favorite);
            if asked {
                second.save(&mut two).unwrap();
                while !matches!(
                    second_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                    Notice::OtherWindow { .. }
                ) {}
            }
            for path in paths {
                one.set_mark(path, elite);
                one.ratings.set(path, elite);
            }
            first.save(&mut one).unwrap();
            saved(&first_rx, false).unwrap();
            if !asked {
                let (_, again) = two.follow_marks(store.load().unwrap());
                assert_eq!(marks(&two), expected);
                assert!(again.contains(&here.to_path_buf()), "{again:?}");
            }
            first.shutdown();
            second.flush(&mut two).unwrap();
            while !matches!(
                second_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                Notice::Saved(Ok(()), true)
            ) {}
            second.shutdown();
            let mut after = store.load().unwrap();
            assert_eq!(marks(&after), expected, "{asked}");
            for path in [marked, here] {
                assert!(after.rating_read(path, Some(5)));
                assert_eq!(after.mark(path), elite);
            }
        }
    }
    #[test]
    fn keyword_copies_go_after_a_backup_and_the_marks_stay_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        // A library as 0.1.151 stored it: marks, an identity with its tracked
        // record, keyword copies and rows with keywords only (or nothing).
        let mut lib = fixture();
        lib.photos.insert(
            "tracked.jpg".into(),
            PhotoMeta {
                favorite: true,
                identity: Some("id-1".into()),
                ..Default::default()
            },
        );
        lib.sync_marks(None);
        store.save(&lib).unwrap();
        let connection = open(&store).unwrap();
        let image = |path: &str| serde_json::to_string(Path::new(path)).unwrap();
        for (path, keywords) in [
            ("日本語 & night.png", &["night", "日本語"][..]),
            ("plain.jpg", &["sea"]),
            ("bare.jpg", &[]),
        ] {
            connection
                .execute(
                    "INSERT INTO images(path,favorite,elite) VALUES(?1,0,0) ON CONFLICT(path) DO NOTHING",
                    [image(path)],
                )
                .unwrap();
            for keyword in keywords {
                connection
                    .execute(
                        "INSERT INTO keywords(keyword) VALUES(?1) ON CONFLICT DO NOTHING",
                        [keyword],
                    )
                    .unwrap();
                connection
                    .execute(
                        "INSERT INTO image_keywords(image_id,keyword_id) SELECT i.id,k.id
                        FROM images i, keywords k WHERE i.path=?1 AND k.keyword=?2",
                        params![image(path), keyword],
                    )
                    .unwrap();
            }
        }
        type Kept = (
            Vec<(String, bool, bool, Option<String>)>,
            Vec<(String, String)>,
        );
        let kept = |c: &Connection| -> Kept {
            let mut q = c
                .prepare(
                    "SELECT i.path,i.favorite,i.elite,fi.identity FROM images i
                    LEFT JOIN image_identity fi ON fi.image_id=i.id
                    WHERE i.favorite=1 OR i.elite=1 OR fi.identity IS NOT NULL ORDER BY i.path",
                )
                .unwrap();
            let rows = q
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            let mut q = c
                .prepare("SELECT identity,record FROM file_marks ORDER BY identity")
                .unwrap();
            let marks = q
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            (rows, marks)
        };
        let count = |c: &Connection, table: &str| -> i64 {
            c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        let before = kept(&connection);
        assert_eq!(before.0.len(), 2);
        assert_eq!(before.1.len(), 1);
        assert!(needs_cleanup(&connection).unwrap());
        drop(connection);
        // Startup reads the marked rows only, without keywords.
        let mut loaded = store.load().unwrap();
        assert_eq!(loaded.photos.len(), 2);
        assert!(loaded.photos.values().all(|m| m.tags.is_empty()));
        // The first write cleans up, after the backup.
        let (mut first, rx) = writer(&store);
        first.save(&mut loaded).unwrap();
        let done = match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Notice::Cleaned(Ok(done)) => done,
            _ => panic!("Expected the cleanup"),
        };
        saved(&rx, false).unwrap();
        assert_eq!((done.rows, done.keywords), (2, 3));
        let connection = open(&store).unwrap();
        assert_eq!(kept(&connection), before);
        assert!(!needs_cleanup(&connection).unwrap());
        assert_eq!(
            (
                count(&connection, "images"),
                count(&connection, "keywords"),
                count(&connection, "image_keywords")
            ),
            (2, 0, 0)
        );
        // The backup holds the library as it was, keyword copies included,
        // under a name the pruning leaves alone.
        assert_eq!(
            done.backup.parent(),
            Some(dir.path().join("backups").as_path())
        );
        assert!(done
            .backup
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("before-keyword-cleanup-"));
        let backup: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&done.backup).unwrap()).unwrap();
        let whole: Library = serde_json::from_value(backup["library"].clone()).unwrap();
        assert_eq!(whole.photos.len(), 4);
        assert!(whole.photos[Path::new("plain.jpg")].tags.contains("sea"));
        assert!(whole.photos[Path::new("日本語 & night.png")]
            .tags
            .contains("night"));
        first.shutdown();
        // A later start has nothing to clean.
        let (mut later, rx) = writer(&store);
        later.save(&mut loaded).unwrap();
        saved(&rx, false).unwrap();
        // The backup from before restores: the marks as they were, the
        // keyword copies left out.
        later
            .restore(&mut loaded, done.backup.clone(), false)
            .unwrap();
        let restored = match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Notice::Restored(Ok(lib)) => lib,
            _ => panic!("Restore failed"),
        };
        assert_eq!(restored.photos.len(), 2);
        assert!(restored.photos.values().all(|m| m.tags.is_empty()));
        // The same but for the marks staying with their paths until seen.
        let mut expected = before.clone();
        for (_, record) in &mut expected.1 {
            *record = record.replace('}', ",\"by_path\":true}");
        }
        assert_eq!(kept(&connection), expected);
        assert_eq!(count(&connection, "image_keywords"), 0);
        later.shutdown();
    }
    /// Two windows opened at the very first start: one makes the library as
    /// the other reads it.
    #[test]
    fn a_library_just_being_made_can_be_read() {
        let mut failed = BTreeMap::<String, usize>::new();
        for _ in 0..60 {
            let dir = tempfile::tempdir().unwrap();
            let store = Store {
                path: dir.path().join("library.json"),
                exe_dir: dir.path().into(),
            };
            let made = std::thread::spawn({
                let store = store.clone();
                move || open(&store).map(drop)
            });
            loop {
                let ready = made.is_finished();
                if let Err(e) = store.load() {
                    *failed.entry(format!("read: {e:#}")).or_default() += 1;
                }
                if ready {
                    break;
                }
            }
            if let Err(e) = made.join().unwrap() {
                *failed.entry(format!("made: {e:#}")).or_default() += 1;
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }
    #[test]
    fn the_backup_before_the_cleanup_goes_beside_the_library_when_the_backup_folder_fails() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("not-a-folder");
        std::fs::write(&blocked, b"a file").unwrap();
        let store = Store {
            path: dir.path().join("data/library.json"),
            exe_dir: blocked,
        };
        let path = store
            .backup_before(&fixture(), "before-keyword-cleanup")
            .unwrap();
        assert_eq!(path.parent(), Some(dir.path().join("data").as_path()));
        assert!(path.exists());
    }
    #[test]
    fn backup_and_restore_are_ordered_with_saves_and_preserve_safety_copy() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (mut writer, rx) = writer(&store);
        let mut lib = fixture();
        writer
            .backup(&mut lib, Some("2026-11-07T20:00".into()))
            .unwrap();
        let backup = match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Notice::BackedUp(Ok(written), _) => written.path,
            _ => panic!("Backup failed"),
        };
        lib.photos.remove(Path::new("日本語 & night.png"));
        lib.settings.hover = false;
        writer.save(&mut lib).unwrap();
        saved(&rx, false).unwrap();
        writer.restore(&mut lib, backup, false).unwrap();
        let restored = match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Notice::Restored(Ok(lib)) => lib,
            _ => panic!("Restore failed"),
        };
        assert!(restored.settings.hover);
        assert_eq!(restored.photos.len(), 1);
        assert_eq!(
            restored.last_backup_slot.as_deref(),
            Some("2026-11-07T20:00")
        );
        let safety = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("before-restore-")
            })
            .unwrap();
        // Restored like any backup.
        let before = store.read_backup(&safety).unwrap();
        assert!(before.photos.is_empty());
        assert!(!before.settings.hover);
        writer.shutdown();
    }
    #[test]
    fn repair_restore_replaces_a_database_that_cannot_be_read_and_keeps_its_files() {
        let garbage =
            |store: &Store| std::fs::write(database_path(store), b"not a database at all").unwrap();
        let no_header = |store: &Store| {
            let c = Connection::open(database_path(store)).unwrap();
            c.execute("DELETE FROM app_state", []).unwrap();
        };
        for damage in [&garbage as &dyn Fn(&Store), &no_header] {
            let dir = tempfile::tempdir().unwrap();
            let store = store(dir.path());
            store.save(&fixture()).unwrap();
            let backup = store.backup(&fixture()).unwrap();
            damage(&store);
            let damaged = std::fs::read(database_path(&store)).unwrap();
            assert!(store.load().is_err());
            let (mut writer, rx) = writer(&store);
            let mut lib = Library::default();
            let mut restore = |file: PathBuf| {
                writer.restore(&mut lib, file, true).unwrap();
                match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    Notice::Restored(result) => result,
                    _ => panic!("not a restore"),
                }
            };
            // Not a backup: nothing changes.
            let bad = dir.path().join("bad.json");
            std::fs::write(&bad, b"{}").unwrap();
            assert!(restore(bad).is_err());
            assert_eq!(std::fs::read(database_path(&store)).unwrap(), damaged);
            restore(backup).unwrap();
            assert_eq!(store.load().unwrap().photos.len(), 1);
            // The changes after it are saved, and the damaged file is kept.
            let mut lib = store.load().unwrap();
            lib.photos.entry("new.jpg".into()).or_default().favorite = true;
            writer.flush(&mut lib).unwrap();
            saved(&rx, true).unwrap();
            assert_eq!(store.load().unwrap().photos.len(), 2);
            writer.shutdown();
            let kept: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.is_dir() && p.file_name().unwrap() != "backups")
                .collect();
            assert_eq!(kept.len(), 1, "{kept:?}");
            assert_eq!(
                std::fs::read(kept[0].join("library.sqlite3")).unwrap(),
                damaged
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_text_does_not_stop_the_rest_from_being_saved() {
        use std::os::unix::ffi::OsStringExt as _;
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let bad = PathBuf::from(std::ffi::OsString::from_vec(b"/x/bad\xff.png".to_vec()));
        let (mut writer, rx) = writer(&store);
        let mut lib = fixture();
        lib.photos.insert(
            bad.clone(),
            PhotoMeta {
                favorite: true,
                identity: Some("id".into()),
                ..Default::default()
            },
        );
        lib.last_image = Some(bad.clone());
        lib.last_folder = Some("/x".into());
        lib.settings.music = vec![bad.clone(), "/x/a.mp3".into()];
        lib.last_deletion = Some(crate::model::Deletion {
            at: 1,
            known: vec![(bad.clone(), Mark::Favorite)],
            items: vec![(bad, None)],
        });
        writer.flush(&mut lib).unwrap();
        saved(&rx, true).unwrap();
        let read = store.load().unwrap();
        assert_eq!(read.photos.len(), 1);
        assert_eq!(read.last_folder.as_deref(), Some(Path::new("/x")));
        assert_eq!(read.last_image, None);
        assert_eq!(read.settings.music.len(), 1);
        let backup = store.backup(&lib).unwrap();
        assert_eq!(store.read_backup(&backup).unwrap().photos.len(), 1);
        writer.shutdown();
    }
    #[test]
    fn explicit_restore_recovers_malformed_legacy_without_overwriting_original() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        std::fs::write(&store.path, b"broken legacy").unwrap();
        let backup = store.backup(&fixture()).unwrap();
        assert!(store.load().is_err());
        let (mut writer, rx) = writer(&store);
        let mut lib = Library::default();
        writer.restore(&mut lib, backup, true).unwrap();
        match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Notice::Restored(Ok(_)) => {}
            _ => panic!("Repair failed"),
        }
        assert_eq!(store.load().unwrap().photos.len(), 1);
        assert_eq!(std::fs::read(&store.path).unwrap(), b"broken legacy");
        writer.shutdown();
    }
}
