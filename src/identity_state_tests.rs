use super::*;
use crate::identity::{Observation, Snapshot};
use crossbeam_channel::{unbounded, Receiver};
use std::{fs, sync::Arc};
fn setup() -> (
    tempfile::TempDir,
    Store,
    PathBuf,
    Library,
    StateWriter,
    Receiver<Notice>,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.jpg");
    fs::write(&path, include_bytes!("../tests/fixtures/iptc-keywords.jpg")).unwrap();
    let store = Store {
        path: dir.path().join("data/library.json"),
        exe_dir: dir.path().into(),
    };
    let mut lib = Library {
        schema: 1,
        ..Default::default()
    };
    lib.photos.entry(path.clone()).or_default().favorite = true;
    lib.photos.entry(path.clone()).or_default().elite = true;
    store.save(&lib).unwrap();
    let lib = store.load().unwrap();
    assert!(lib.photos[&path].identity.is_some());
    let (tx, rx) = unbounded();
    let writer = StateWriter::new(store.clone(), move |n| {
        let _ = tx.send(n);
    });
    (dir, store, path, lib, writer, rx)
}
fn flush(w: &mut StateWriter, lib: &mut Library, rx: &Receiver<Notice>) {
    w.flush(lib).unwrap();
    match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
        Notice::Saved(r, true) => r.unwrap(),
        _ => panic!("expected flush"),
    }
}
fn snapshot(paths: &[&Path]) -> Arc<Snapshot> {
    Arc::new(Snapshot {
        serial: 0,
        paths: paths
            .iter()
            .map(|p| {
                (
                    p.to_path_buf(),
                    Observation {
                        identity: identity::capture(p),
                    },
                )
            })
            .collect(),
    })
}
#[test]
fn offline_rename_persists_reconciled_owner_across_real_writer_reopen() {
    let (dir, store, a, mut lib, mut w, rx) = setup();
    let b = dir.path().join("renamed.jpg");
    fs::rename(&a, &b).unwrap();
    w.identify(&mut lib, snapshot(&[&b]), 9).unwrap();
    match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
        Notice::Identified(Ok(p), 9) => {
            assert_eq!(p.relocated, 1);
            p.apply(&mut lib).unwrap();
        }
        _ => panic!("expected identity plan"),
    }
    flush(&mut w, &mut lib, &rx);
    w.shutdown();
    let reopened = store.load().unwrap();
    assert!(reopened.photos[&b].elite);
    assert!(!reopened.photos.contains_key(&a));
    assert_eq!(reopened.tracked_marks.iter().next().unwrap().1.path, b);
}
#[test]
fn path_reuse_archives_survive_sql_backup_restore_then_find_original() {
    let (dir, store, a, mut lib, mut w, rx) = setup();
    let b = dir.path().join("outside.jpg");
    let old = identity::capture(&a).unwrap();
    fs::rename(&a, &b).unwrap();
    fs::write(&a, b"new object").unwrap();
    identity::plan(&lib, snapshot(&[&a]))
        .apply(&mut lib)
        .unwrap();
    flush(&mut w, &mut lib, &rx);
    w.shutdown();
    let mut lib = store.load().unwrap();
    assert!(!lib.photos[&a].favorite);
    assert!(lib.tracked_marks.get(&old).unwrap().elite);
    let backup = store.backup(&lib).unwrap();
    lib.tracked_marks.set(old.clone(), None);
    store.save(&lib).unwrap();
    let mut restored = store.restore(&backup, &lib).unwrap();
    identity::plan(&restored, snapshot(&[&b]))
        .apply(&mut restored)
        .unwrap();
    restored.sync_marks(None);
    store.save(&restored).unwrap();
    let reopened = store.load().unwrap();
    assert!(reopened.photos[&b].elite);
    assert!(!reopened.photos[&a].favorite);
}
#[test]
fn metadata_replacement_rebinds_marks_and_same_object_rebind_does_not_erase_them() {
    let (_dir, store, a, mut lib, mut w, rx) = setup();
    let old = identity::capture(&a).unwrap();
    crate::metadata::write(&a, &std::collections::BTreeSet::from(["changed".into()])).unwrap();
    let new = identity::capture(&a).unwrap();
    assert_ne!(old, new);
    lib.rebind_file(&a, None);
    lib.photos
        .entry(a.clone())
        .or_default()
        .tags
        .insert("changed");
    flush(&mut w, &mut lib, &rx);
    let db = store.load().unwrap();
    assert!(db.photos[&a].elite);
    assert_eq!(db.photos[&a].identity.as_deref(), Some(new.as_str()));
    assert!(db.tracked_marks.get(&old).is_none());
    assert!(db.tracked_marks.get(&new).unwrap().elite);
    lib = db;
    lib.rebind_file(&a, None);
    flush(&mut w, &mut lib, &rx);
    w.shutdown();
    assert!(store.load().unwrap().tracked_marks.get(&new).unwrap().elite);
}
#[test]
fn explicit_internal_move_retains_marks_with_new_object_and_with_rename() {
    for copy in [true, false] {
        let (dir, store, a, mut lib, mut w, rx) = setup();
        let b = dir.path().join("a-first.jpg");
        if copy {
            fs::copy(&a, &b).unwrap();
            fs::remove_file(&a).unwrap();
        } else {
            fs::rename(&a, &b).unwrap();
        }
        let mut m = lib.photos.remove(&a).unwrap();
        m.rebound_from = Some(m.identity.take().unwrap_or_default());
        lib.photos.insert(b.clone(), m);
        flush(&mut w, &mut lib, &rx);
        w.shutdown();
        let db = store.load().unwrap();
        let id = identity::capture(&b).unwrap();
        assert!(db.photos[&b].elite);
        assert_eq!(db.photos[&b].identity.as_ref(), Some(&id));
        assert_eq!(db.tracked_marks.get(&id).unwrap().path, b);
    }
}
#[test]
fn unmark_and_explicit_deletion_do_not_resurrect_after_rename() {
    let (dir, store, a, mut lib, mut w, rx) = setup();
    let id = identity::capture(&a).unwrap();
    let m = lib.photos.entry(a.clone()).or_default();
    m.favorite = false;
    m.elite = false;
    flush(&mut w, &mut lib, &rx);
    let b = dir.path().join("renamed.jpg");
    fs::rename(&a, &b).unwrap();
    lib = store.load().unwrap();
    assert!(lib.tracked_marks.get(&id).is_none());
    let p = identity::plan(&lib, snapshot(&[&b]));
    assert_eq!(p.relocated, 0);
    p.apply(&mut lib).unwrap();
    assert!(!lib.photos.get(&b).is_some_and(|m| m.favorite));
    lib.photos.remove(&a);
    flush(&mut w, &mut lib, &rx);
    w.shutdown();
    assert!(store.load().unwrap().tracked_marks.get(&id).is_none());
}
#[test]
fn optional_tables_upgrade_old_sql_without_touching_legacy_bytes() {
    let (_dir, store, a, lib, w, _) = setup();
    w.shutdown();
    let raw = b"legacy preserved";
    fs::write(&store.path, raw).unwrap();
    let c = Connection::open(database_path(&store)).unwrap();
    c.execute_batch("DROP TABLE image_identity; DROP TABLE file_marks;")
        .unwrap();
    drop(c);
    let mut old = store.load().unwrap();
    assert!(old.photos[&a].identity.is_none());
    assert_eq!(old.photos[&a].favorite, lib.photos[&a].favorite);
    let (tx, rx) = unbounded();
    let mut w = StateWriter::new(store.clone(), move |n| {
        let _ = tx.send(n);
    });
    old.photos.entry(a.clone()).or_default().favorite = true;
    flush(&mut w, &mut old, &rx);
    w.shutdown();
    assert!(store.load().unwrap().photos[&a].identity.is_some());
    assert_eq!(fs::read(&store.path).unwrap(), raw);
}
#[test]
fn mark_ownership_and_photo_changes_rollback_together_on_sql_failure() {
    let (_dir, store, a, mut lib, mut w, rx) = setup();
    let c = Connection::open(database_path(&store)).unwrap();
    c.execute_batch("CREATE TRIGGER reject_marks BEFORE DELETE ON file_marks BEGIN SELECT RAISE(ABORT,'test ownership failure'); END;").unwrap();
    let m = lib.photos.entry(a.clone()).or_default();
    m.favorite = false;
    m.elite = false;
    w.flush(&mut lib).unwrap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(10)).unwrap(),
        Notice::Saved(Err(_), true)
    ));
    let unchanged = store.load().unwrap();
    assert!(unchanged.photos[&a].elite);
    assert!(unchanged.tracked_marks.iter().next().unwrap().1.elite);
    c.execute_batch("DROP TRIGGER reject_marks;").unwrap();
    flush(&mut w, &mut lib, &rx);
    w.shutdown();
    let db = store.load().unwrap();
    assert!(!db.photos[&a].elite);
    assert_eq!(db.tracked_marks.iter().count(), 0);
}
#[test]
fn coalescing_later_mark_edits_retains_pending_metadata_rebinding() {
    for worker_merge in [false, true] {
        let (_dir, store, a, mut lib, w, _) = setup();
        w.shutdown();
        let old = identity::capture(&a).unwrap();
        crate::metadata::write(&a, &std::collections::BTreeSet::from(["new".into()])).unwrap();
        let new = identity::capture(&a).unwrap();
        lib.rebind_file(&a, None);
        let mut pending = Patch::default();
        pending.capture(&mut lib);
        lib.photos.entry(a.clone()).or_default().elite = false;
        if worker_merge {
            let mut newer = Patch::default();
            newer.capture(&mut lib);
            pending.merge(newer);
        } else {
            pending.capture(&mut lib);
        }
        let mut connection = open(&store).unwrap();
        pending.apply(&mut connection).unwrap();
        drop(connection);
        let result = store.load().unwrap();
        assert_eq!(result.photos[&a].identity.as_ref(), Some(&new));
        assert!(result.photos[&a].favorite);
        assert!(!result.photos[&a].elite);
        assert!(result.tracked_marks.get(&old).is_none());
    }
}
/// The plan from the restricted reader equals the one from the whole library.
fn plans_match(store: &Store, snapshot: Arc<Snapshot>) -> usize {
    let c = open(store).unwrap();
    let full = identity::plan(&read_library(&c).unwrap(), snapshot.clone());
    let part = identity::plan(&read_identity_library(&c, &snapshot).unwrap(), snapshot);
    assert_eq!(full.guard, part.guard);
    assert_eq!(full.photos, part.photos);
    assert_eq!(full.marks, part.marks);
    assert_eq!(full.relocated, part.relocated);
    assert_eq!(full.replaced, part.replaced);
    // The restricted library is smaller than the whole one.
    assert!(
        read_identity_library(&c, &part.snapshot)
            .unwrap()
            .photos
            .len()
            <= read_library(&c).unwrap().photos.len()
    );
    full.relocated
}
#[test]
fn the_restricted_reader_plans_like_the_whole_library() {
    let (dir, store, a, mut lib, w, _rx) = setup();
    w.shutdown();
    // Unmarked keyword-only records, one of them at the move target (guard).
    let b = dir.path().join("renamed.jpg");
    let other = dir.path().join("other.jpg");
    fs::write(&other, b"other").unwrap();
    for (path, tag) in [(&b, "target"), (&other, "plain")] {
        lib.photos.entry(path.clone()).or_default().tags.insert(tag);
    }
    store.save(&lib).unwrap();
    // Unchanged: nothing to do, the same (empty) plan.
    assert_eq!(plans_match(&store, snapshot(&[&a, &other])), 0);
    // Renamed onto the keyword-only record's path.
    fs::rename(&a, &b).unwrap();
    plans_match(&store, snapshot(&[&b, &other]));
    // The old path reused by another file.
    fs::write(&a, b"a new file at the old path").unwrap();
    plans_match(&store, snapshot(&[&a, &b, &other]));
}
/// An editor saved the image again (a new file) with its rating in it: the
/// marks stay. Without it, they are kept aside.
#[test]
fn an_image_saved_again_with_its_mark_in_it_is_the_same_image() {
    use crate::ratings::Mark;
    for (in_images, rated, stays) in [
        (true, true, true),
        (true, false, false),
        (false, true, false),
    ] {
        let (dir, _store, a, mut lib, _w, _rx) = setup();
        lib.settings.marks_in_images = in_images;
        let new = dir.path().join("new.jpg");
        fs::copy(&a, &new).unwrap();
        if rated {
            crate::metadata::write_mark(&new, Some(Mark::Elite)).unwrap();
        }
        fs::rename(&new, &a).unwrap();
        let plan = identity::plan(&lib, snapshot(&[&a]));
        assert_eq!(plan.replaced, usize::from(!stays));
        plan.apply(&mut lib).unwrap();
        assert_eq!(lib.mark(&a), stays.then_some(Mark::Elite));
        assert_eq!(lib.marks_aside([&a].into_iter()).is_empty(), stays);
    }
}
/// Its mark was changed or taken off in another window (or by another
/// program): the image is the same, and says itself what it is now.
#[test]
fn an_image_whose_mark_was_changed_elsewhere_is_no_other_file() {
    use crate::ratings::Mark;
    for now in [Some(Mark::Favorite), None] {
        let (dir, store, a, mut lib, w, _rx) = setup();
        w.shutdown();
        lib.settings.marks_in_images = true;
        crate::metadata::write_mark(&a, Some(Mark::Elite)).unwrap();
        lib.rebind_file(&a, identity::capture(&a));
        let meta = lib.photos.entry(a.clone()).or_default();
        (meta.favorite, meta.elite, meta.rebound_from) = (true, true, None);
        lib.sync_marks(None);
        lib.ratings.set(&a, Some(Mark::Elite));
        store.save(&lib).unwrap();
        // As the other window writes it: a new file in its place.
        let new = dir.path().join("new.jpg");
        fs::copy(&a, &new).unwrap();
        crate::metadata::write_mark(&new, now).unwrap();
        fs::rename(&new, &a).unwrap();
        plans_match(&store, snapshot(&[&a]));
        let plan = identity::plan(&lib, snapshot(&[&a]));
        assert_eq!(plan.replaced, 0, "{now:?}");
        plan.apply(&mut lib).unwrap();
        assert_eq!(lib.photos[&a].identity, identity::capture(&a));
        assert!(lib.marks_aside([&a].into_iter()).is_empty());
    }
}
/// What the images say of themselves is kept with the library, by path.
#[test]
fn known_ratings_are_saved_and_reach_a_backup() {
    use crate::ratings::Mark;
    let (_dir, store, a, mut lib, mut w, rx) = setup();
    let gone = a.with_file_name("gone ä.png");
    lib.ratings.set(&a, Some(Mark::Elite));
    lib.ratings.set(&gone, Some(Mark::Favorite));
    flush(&mut w, &mut lib, &rx);
    lib.ratings.set(&a, Some(Mark::Favorite));
    lib.ratings.set(&gone, None);
    flush(&mut w, &mut lib, &rx);
    w.shutdown();
    let mut loaded = store.load().unwrap();
    assert_eq!(loaded.ratings.get(&a), Some(Mark::Favorite));
    assert_eq!(loaded.ratings.iter().count(), 1);
    assert!(loaded.ratings.take_changes().is_empty());
    let backup = store.backup(&loaded).unwrap();
    loaded.ratings.set(&a, None);
    store.save(&loaded).unwrap();
    assert!(store.load().unwrap().ratings.get(&a).is_none());
    let restored = store.restore(&backup, &loaded).unwrap();
    assert_eq!(restored.ratings.get(&a), Some(Mark::Favorite));
    assert_eq!(store.load().unwrap().ratings.get(&a), Some(Mark::Favorite));
}

/// Renamed and its mark taken off elsewhere while its folder was not open;
/// also when NoirView was closed right after marking, before the file behind
/// the mark was looked at.
#[test]
fn a_mark_taken_off_at_a_new_name_does_not_come_back_from_the_library() {
    use crate::ratings::Mark;
    // (A library of 0.1.172 or before can lack the file's record.)
    for (looked_at, recorded) in [(true, true), (false, true), (true, false)] {
        let (dir, store, _a, mut lib, mut w, rx) = setup();
        let (a, b) = (dir.path().join("x.bmp"), dir.path().join("rx.bmp"));
        image::RgbImage::new(4, 4).save(&a).unwrap();
        crate::metadata::write_mark(&a, Some(Mark::Elite)).unwrap();
        lib.set_mark(&a, Some(Mark::Elite));
        lib.ratings.set(&a, Some(Mark::Elite));
        if looked_at {
            lib.sync_marks(Some(&snapshot(&[&a])));
        }
        flush(&mut w, &mut lib, &rx);
        drop(w);
        std::fs::rename(&a, &b).unwrap();
        std::fs::rename(crate::metadata::sidecar(&a), crate::metadata::sidecar(&b)).unwrap();
        crate::metadata::write_mark(&b, None).unwrap();
        let c = open(&store).unwrap();
        if !recorded {
            c.execute("DELETE FROM file_marks", []).unwrap();
        }
        let snapshot = snapshot(&[&b]);
        let read = read_identity_library(&c, &snapshot).unwrap();
        let known = read.ratings.get(&a);
        assert_eq!(known, Some(Mark::Elite), "{looked_at} {recorded}");
        let plan = identity::plan(&read, snapshot);
        assert_eq!(plan.gone, [a]);
        assert_eq!(plan.relocated, 0);
    }
}
/// Its mark saved beside the image twice (the file itself unchanged) before
/// the library was.
#[test]
fn an_image_saved_again_before_the_library_keeps_the_record_of_its_file() {
    for between in [true, false] {
        let (dir, store, _a, mut lib, w, _rx) = setup();
        drop(w);
        let a = dir.path().join("x.bmp");
        image::RgbImage::new(4, 4).save(&a).unwrap();
        lib.photos.entry(a.clone()).or_default().favorite = true;
        lib.sync_marks(Some(&snapshot(&[&a])));
        let mut patch = Patch::default();
        for _ in 0..2 {
            lib.rebind_file(&a, None);
            if between {
                patch.capture(&mut lib);
            }
        }
        patch.capture(&mut lib);
        let mut c = open(&store).unwrap();
        patch.apply(&mut c).unwrap();
        let read = read_identity_library(&c, &snapshot(&[&a])).unwrap();
        let id = identity::capture(&a).unwrap();
        let rows: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM file_marks WHERE identity=?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1, "{between}");
        assert_eq!(read.tracked_marks.get(&id).unwrap().path, a);
    }
}
/// NoirView writes the mark in the image, and the image is renamed before the
/// library is saved; its mark is read at the new name.
#[test]
fn an_image_renamed_right_after_its_mark_was_written_is_at_one_place() {
    for (between, told) in [(true, true), (true, false), (false, true), (false, false)] {
        let (dir, store, a, mut lib, w, _rx) = setup();
        drop(w);
        let mut patch = Patch::default();
        lib.rebind_file(&a, identity::capture(&a).filter(|_| told));
        if between {
            patch.capture(&mut lib);
        }
        let b = dir.path().join("new.jpg");
        fs::rename(&a, &b).unwrap();
        lib.photos.entry(b.clone()).or_default().elite = true;
        let seen = snapshot(&[&b]);
        lib.sync_marks(Some(&seen));
        patch.capture(&mut lib);
        let mut c = open(&store).unwrap();
        patch.apply(&mut c).unwrap();
        let id = identity::capture(&b).unwrap();
        let read = read_identity_library(&c, &seen).unwrap();
        assert_eq!(read.tracked_marks.get(&id).unwrap().path, b);
        let done = identity::plan(&read, seen).apply(&mut lib);
        assert!(done.is_ok(), "{between} {told}");
        // (Not told what was written, NoirView cannot know that the image at
        // the new name is it: the mark waits at the old one.)
        assert_eq!(lib.photos.contains_key(&a), !told, "{between}");
        assert!(lib.photos[&b].elite);
    }
}
/// Whatever the library has instead of what is known here, the plan after the
/// refused one is made of what is known here.
#[test]
fn a_plan_refused_once_is_not_refused_again() {
    let other = |path: &Path| MarkRecord {
        path: path.into(),
        favorite: true,
        elite: false,
        by_path: false,
    };
    for wrong in 0..4 {
        let (dir, store, a, mut lib, w, _rx) = setup();
        drop(w);
        let id = identity::capture(&a).unwrap();
        lib.sync_marks(Some(&snapshot(&[&a])));
        let mut c = open(&store).unwrap();
        let save = |lib: &mut Library, c: &mut Connection| {
            let mut patch = Patch::default();
            patch.capture(lib);
            patch.apply(c).unwrap();
        };
        save(&mut lib, &mut c);
        let row = serde_json::to_string(&a).unwrap();
        match wrong {
            0 => write_mark(&c, &id, Some(&other(&a))).unwrap(),
            1 => write_mark(&c, &id, Some(&other(&dir.path().join("away.jpg")))).unwrap(),
            2 => {
                (c.execute("UPDATE images SET elite=0 WHERE path=?1", [&row])).unwrap();
            }
            _ => {
                (c.execute("UPDATE image_identity SET identity='x'", [])).unwrap();
            }
        }
        // The image renamed: there is something to plan.
        let b = dir.path().join("new.jpg");
        fs::rename(&a, &b).unwrap();
        let mut went = false;
        for _ in 0..2 {
            save(&mut lib, &mut c);
            let seen = snapshot(&[&b]);
            let read = read_identity_library(&c, &seen).unwrap();
            went = identity::plan(&read, seen).apply(&mut lib).is_ok();
            if went {
                break;
            }
        }
        assert!(went, "{wrong}");
        assert!(lib.photos[&b].elite, "{wrong}");
        assert!(!lib.photos.contains_key(&a), "{wrong}");
    }
}
/// Another program saves its own image under the name just after NoirView
/// wrote the marked one, before the library is saved.
#[test]
fn an_image_put_in_place_of_one_just_marked_does_not_take_its_mark() {
    for told in [true, false] {
        let (dir, store, a, mut lib, mut w, rx) = setup();
        crate::metadata::write(&a, &std::collections::BTreeSet::from(["sky".into()])).unwrap();
        let written = identity::capture(&a);
        assert!(written.is_some());
        lib.rebind_file(&a, written.clone().filter(|_| told));
        let new = dir.path().join("new.jpg");
        fs::write(&new, include_bytes!("../tests/fixtures/iptc-keywords.jpg")).unwrap();
        fs::rename(&new, &a).unwrap();
        flush(&mut w, &mut lib, &rx);
        w.shutdown();
        let mut db = store.load().unwrap();
        let known = db.photos[&a].identity.clone();
        assert_eq!(known, if told { written } else { identity::capture(&a) });
        let plan = identity::plan(&db, snapshot(&[&a]));
        assert_eq!(plan.replaced, usize::from(told));
        plan.apply(&mut db).unwrap();
        // (Not told, it cannot be known.)
        assert_eq!(db.photos[&a].elite, !told);
        assert_eq!(db.marks_aside([&a].into_iter()).len(), usize::from(told));
    }
}
/// Another program puts its image under the name of a marked one, and NoirView
/// writes keywords in it before it has seen that.
#[test]
fn keywords_written_in_an_image_just_put_in_place_do_not_bring_it_the_mark() {
    for (put, by_path) in [(true, false), (true, true), (false, false)] {
        let (dir, store, a, mut lib, mut w, rx) = setup();
        let known = lib.photos[&a].identity.clone();
        assert!(known.is_some());
        if by_path {
            lib.keep_marks_by_path(&a);
        }
        if put {
            let new = dir.path().join("new.jpg");
            fs::write(&new, include_bytes!("../tests/fixtures/iptc-keywords.jpg")).unwrap();
            fs::rename(&new, &a).unwrap();
        }
        let was = identity::capture(&a);
        assert_eq!(was != known, put);
        crate::metadata::write(&a, &std::collections::BTreeSet::from(["sky".into()])).unwrap();
        let another = lib.another_file(&a, was.as_ref());
        assert_eq!(another, put && !by_path);
        if !another {
            lib.rebind_file(&a, identity::capture(&a));
        }
        flush(&mut w, &mut lib, &rx);
        w.shutdown();
        let mut db = store.load().unwrap();
        let plan = identity::plan(&db, snapshot(&[&a]));
        assert_eq!(plan.replaced, usize::from(another));
        plan.apply(&mut db).unwrap();
        assert_eq!(db.photos[&a].elite, !another);
        assert_eq!(db.marks_aside([&a].into_iter()).len(), usize::from(another));
    }
}
/// And puts it there right after a mark was written in the one before, before
/// NoirView has looked at anything.
#[test]
fn an_image_put_in_place_right_after_a_mark_was_written_does_not_get_it() {
    use crate::metadata::{write_mark, Wrote};
    use crate::ratings::Mark;
    let (dir, store, a, mut lib, mut w, rx) = setup();
    lib.set_mark(&a, Some(Mark::Favorite));
    let (now, wrote) = write_mark(&a, Some(Mark::Favorite)).unwrap();
    let Wrote::Image(file) = wrote else {
        panic!("{wrote:?}")
    };
    assert_eq!(file, identity::capture(&a));
    let new = dir.path().join("new.jpg");
    fs::write(&new, include_bytes!("../tests/fixtures/iptc-keywords.jpg")).unwrap();
    fs::rename(&new, &a).unwrap();
    lib.rebind_file(&a, file);
    lib.ratings.set(&a, now.rating.and_then(Mark::from_rating));
    flush(&mut w, &mut lib, &rx);
    w.shutdown();
    let mut db = store.load().unwrap();
    let plan = identity::plan(&db, snapshot(&[&a]));
    assert_eq!(plan.replaced, 1);
    plan.apply(&mut db).unwrap();
    assert_eq!(db.mark(&a), None);
    let aside = db.marks_aside([&a].into_iter());
    assert!(aside.len() == 1 && aside[0].favorite && !aside[0].elite);
}
/// An image moved away in one window, marked anew there and moved back in
/// another: the file's record there has the mark from before.
#[test]
fn a_mark_given_since_is_newer_than_the_files_record_at_the_same_place() {
    let (_dir, store, a, mut lib, mut w, rx) = setup();
    let id = lib.photos[&a].identity.clone().unwrap();
    assert!(lib.photos[&a].elite);
    let meta = lib.photos.entry(a.clone()).or_default();
    (meta.elite, meta.identity) = (false, None);
    lib.sync_marks(None);
    assert!(lib.tracked_marks.get(&id).unwrap().elite, "as it was");
    let plan = identity::plan(&lib, snapshot(&[&a]));
    plan.apply(&mut lib).unwrap();
    let right = |lib: &Library| {
        assert_eq!(lib.mark(&a), Some(crate::ratings::Mark::Favorite));
        assert_eq!(lib.photos[&a].identity.as_ref(), Some(&id));
        let record = lib.tracked_marks.get(&id).unwrap();
        assert!(record.favorite && !record.elite);
    };
    right(&lib);
    flush(&mut w, &mut lib, &rx);
    w.shutdown();
    right(&store.load().unwrap());
}
