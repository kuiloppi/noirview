//! Image order for both the grid and the single-image view.
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering, collections::HashMap, fs::Metadata, path::Path, path::PathBuf, time::SystemTime,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortKey {
    /// Natural order: "img2" before "img10".
    #[default]
    Name,
    Modified,
    Created,
    Size,
    Type,
}

impl SortKey {
    pub const ALL: [SortKey; 5] = [
        SortKey::Name,
        SortKey::Modified,
        SortKey::Created,
        SortKey::Size,
        SortKey::Type,
    ];
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Modified => "Date modified",
            SortKey::Created => "Date created",
            SortKey::Size => "File size",
            SortKey::Type => "File type",
        }
    }
    /// Keys that need file metadata (read on a background thread).
    pub fn needs_metadata(self) -> bool {
        matches!(self, SortKey::Modified | SortKey::Created | SortKey::Size)
    }
}

/// Case-insensitive comparison where digit runs compare by value. Ties fall
/// back to the plain string order. Allocates nothing.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut i, mut j) = (0, 0);
    loop {
        match (a[i..].chars().next(), b[j..].chars().next()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let end = |s: &str, from: usize| {
                    from + s.as_bytes()[from..]
                        .iter()
                        .take_while(|b| b.is_ascii_digit())
                        .count()
                };
                let (ie, je) = (end(a, i), end(b, j));
                let (m, n) = (
                    a[i..ie].trim_start_matches('0'),
                    b[j..je].trim_start_matches('0'),
                );
                let order = m.len().cmp(&n.len()).then_with(|| m.cmp(n));
                if order != Ordering::Equal {
                    return order;
                }
                (i, j) = (ie, je);
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                i += c.len_utf8();
                j += d.len_utf8();
            }
        }
    }
}

fn name(p: &Path) -> std::borrow::Cow<'_, str> {
    p.file_name().unwrap_or_default().to_string_lossy()
}
fn extension(p: &Path) -> String {
    p.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}
/// Name order: natural file name, then the whole path.
fn name_order(a: (&str, &Path), b: (&str, &Path)) -> Ordering {
    natural(a.0, b.0).then_with(|| a.1.cmp(b.1))
}

/// Whether `paths` are already in the order `sort` gives for Name or Type
/// (one pass; other keys answer false).
pub fn is_sorted(paths: &[PathBuf], key: SortKey, descending: bool) -> bool {
    if !matches!(key, SortKey::Name | SortKey::Type) {
        return false;
    }
    paths.windows(2).all(|w| {
        let (a, b) = if descending {
            (&w[1], &w[0])
        } else {
            (&w[0], &w[1])
        };
        let names = name_order((&name(a), a), (&name(b), b));
        let order = if key == SortKey::Type {
            extension(a).cmp(&extension(b)).then(names)
        } else {
            names
        };
        order != Ordering::Greater
    })
}

fn value(m: &Metadata, key: SortKey) -> Option<u128> {
    let time = match key {
        SortKey::Modified => m.modified(),
        SortKey::Created => m.created(),
        _ => return Some(m.len() as u128),
    };
    let since = time.ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    Some(since.as_nanos())
}
/// Each file's date or size, `None` once `stop` says so. A folder with many
/// of them is listed: on Windows the listing has them all, and asking file
/// by file opens every one (seconds in a large folder, much longer over a
/// network).
fn values(paths: &[PathBuf], key: SortKey, stop: impl Fn() -> bool) -> Option<Vec<Option<u128>>> {
    const MANY: usize = 8;
    let mut values = vec![None; paths.len()];
    let mut folders = HashMap::<_, HashMap<_, usize>>::new();
    for (n, path) in paths.iter().enumerate() {
        if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
            folders.entry(folder).or_default().insert(name, n);
        }
    }
    let mut asked = vec![false; paths.len()];
    for (folder, names) in folders.iter().filter(|(_, names)| names.len() >= MANY) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if stop() {
                return None;
            }
            let Some(&n) = names.get(entry.file_name().as_os_str()) else {
                continue;
            };
            // (A link has the date and size of its file.)
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                if let Ok(m) = entry.metadata() {
                    (values[n], asked[n]) = (value(&m, key), true);
                }
            }
        }
    }
    for (n, path) in paths.iter().enumerate().filter(|(n, _)| !asked[*n]) {
        if stop() {
            return None;
        }
        values[n] = std::fs::metadata(path).ok().and_then(|m| value(&m, key));
    }
    Some(values)
}

/// Sort in place. Metadata keys read each file's metadata once; unreadable
/// files sort last. Ties fall back to the natural name order.
pub fn sort(paths: &mut [PathBuf], key: SortKey, descending: bool) {
    sort_until(paths, key, descending, || false);
}

/// `sort`, given up (false) once `stop` says so: the metadata of a large
/// folder takes time to read. What was given up has no order to speak of.
pub fn sort_until(
    paths: &mut [PathBuf],
    key: SortKey,
    descending: bool,
    stop: impl Fn() -> bool,
) -> bool {
    let by_name = |a: &PathBuf, b: &PathBuf| name_order((&name(a), a), (&name(b), b));
    // Name and Type: keys made once per path, not on every comparison.
    let decorated = |paths: &mut [PathBuf], with_type: bool| {
        let mut keyed: Vec<(String, String, PathBuf)> = paths
            .iter_mut()
            .map(|p| {
                let ext = if with_type {
                    extension(p)
                } else {
                    String::new()
                };
                (ext, name(p).into_owned(), std::mem::take(p))
            })
            .collect();
        keyed.sort_by(|(xa, na, a), (xb, nb, b)| {
            xa.cmp(xb).then_with(|| name_order((na, a), (nb, b)))
        });
        for (slot, (_, _, p)) in paths.iter_mut().zip(keyed) {
            *slot = p;
        }
    };
    match key {
        SortKey::Name => decorated(paths, false),
        SortKey::Type => decorated(paths, true),
        _ => {
            let Some(values) = values(paths, key, stop) else {
                return false;
            };
            let mut keyed: Vec<(Option<u128>, PathBuf)> =
                (values.into_iter()).zip(paths.iter().cloned()).collect();
            keyed.sort_by(|(x, a), (y, b)| match (x, y) {
                (Some(x), Some(y)) => {
                    let o = x.cmp(y);
                    if descending { o.reverse() } else { o }.then_with(|| by_name(a, b))
                }
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => by_name(a, b),
            });
            for (slot, (_, p)) in paths.iter_mut().zip(keyed) {
                *slot = p;
            }
            return true;
        }
    }
    if descending {
        paths.reverse();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_sizes_of_a_listing_are_those_of_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = vec![];
        for folder in ["many", "few", "many/below"] {
            let folder = dir.path().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            let many = !folder.ends_with("few");
            for n in 0..if many { 40u64 } else { 3 } {
                let path = folder.join(format!("{n} ä.jpg"));
                std::fs::write(&path, vec![0; (n * 7 % 11) as usize]).unwrap();
                let date = SystemTime::UNIX_EPOCH
                    + std::time::Duration::from_secs(1_000_000_000 + n * 13 % 17);
                let file = std::fs::File::options().write(true).open(&path).unwrap();
                file.set_modified(date).unwrap();
                paths.push(path);
            }
            // Gone since, and one that is no file at all.
            paths.push(folder.join("gone.jpg"));
            std::fs::write(folder.join("other.txt"), b"other").unwrap();
        }
        #[cfg(unix)]
        {
            let link = dir.path().join("many/link.jpg");
            std::os::unix::fs::symlink(&paths[3], &link).unwrap();
            paths.push(link);
        }
        for key in [SortKey::Modified, SortKey::Created, SortKey::Size] {
            let each: Vec<_> = (paths.iter())
                .map(|p| value(&std::fs::metadata(p).ok()?, key))
                .collect();
            assert_eq!(values(&paths, key, || false).unwrap(), each, "{key:?}");
        }
        let asked = std::cell::Cell::new(0);
        let stop = || asked.replace(asked.get() + 1) > 5;
        assert!(values(&paths, SortKey::Size, stop).is_none());
    }
    /// `cargo test bench_sort -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_sort_by_date() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = vec![];
        for n in 0..10_000 {
            let path = dir.path().join(format!("image {n}.jpg"));
            std::fs::write(&path, b"image").unwrap();
            paths.push(path);
        }
        for round in 0..3 {
            let start = std::time::Instant::now();
            for path in &paths {
                std::hint::black_box(std::fs::metadata(path).unwrap());
            }
            let each = start.elapsed();
            let start = std::time::Instant::now();
            values(&paths, SortKey::Modified, || false).unwrap();
            let listed = start.elapsed();
            println!("round {round}: 10 000 dates file by file {each:.1?}, from the listing {listed:.1?}");
        }
    }
    /// The comparator before keys were made once (reference for the order).
    fn old_natural(a: &str, b: &str) -> Ordering {
        let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
        loop {
            match (x.peek().copied(), y.peek().copied()) {
                (None, None) => return a.cmp(b),
                (None, Some(_)) => return Ordering::Less,
                (Some(_), None) => return Ordering::Greater,
                (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                    let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                        let mut s = String::new();
                        while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                            s.push(c);
                            it.next();
                        }
                        s
                    };
                    let (m, n) = (take(&mut x), take(&mut y));
                    let (mt, nt) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                    let order = mt.len().cmp(&nt.len()).then_with(|| mt.cmp(nt));
                    if order != Ordering::Equal {
                        return order;
                    }
                }
                (Some(c), Some(d)) => {
                    let order = c.to_lowercase().cmp(d.to_lowercase());
                    if order != Ordering::Equal {
                        return order;
                    }
                    x.next();
                    y.next();
                }
            }
        }
    }
    fn old_sort(paths: &mut [PathBuf], key: SortKey, descending: bool) {
        let name = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().into_owned();
        let by_name =
            |a: &PathBuf, b: &PathBuf| old_natural(&name(a), &name(b)).then_with(|| a.cmp(b));
        let ext = |p: &PathBuf| {
            p.extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
        };
        match key {
            SortKey::Name => paths.sort_by(by_name),
            _ => paths.sort_by(|a, b| ext(a).cmp(&ext(b)).then_with(|| by_name(a, b))),
        }
        if descending {
            paths.reverse();
        }
    }

    #[test]
    fn a_sorting_that_is_not_wanted_any_more_stops_reading_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = vec![];
        for n in 0..9 {
            let path = dir.path().join(format!("{n}.jpg"));
            std::fs::write(&path, vec![0; 20 - n]).unwrap();
            paths.push(path);
        }
        let asked = std::cell::Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() == 4
        };
        let mut some = paths.clone();
        assert!(!sort_until(&mut some, SortKey::Size, false, stop));
        assert_eq!(asked.get(), 4);
        assert!(sort_until(&mut some, SortKey::Size, false, || false));
        paths.reverse();
        assert_eq!(some, paths);
    }
    #[test]
    fn keyed_name_and_type_sorting_gives_the_same_order_as_before() {
        use rand::{seq::SliceRandom, Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);
        let parts = [
            "img", "IMG", "Img", "a", "Z", "äiti", "Ärla", "ß", "photo_", "x-", " ", ".", "é",
            "日本",
        ];
        let exts = ["jpg", "JPG", "png", "Png", "webp", "gif", ""];
        let folders = ["/p", "/p/sub", "/P", "/q/2"];
        for round in 0..40 {
            let mut paths: Vec<PathBuf> = (0..200)
                .map(|_| {
                    let mut name = String::new();
                    for _ in 0..rng.gen_range(1..4) {
                        name.push_str(parts.choose(&mut rng).unwrap());
                        if rng.gen_bool(0.7) {
                            let zeros = "0".repeat(rng.gen_range(0..3));
                            name.push_str(&format!("{zeros}{}", rng.gen_range(0..120)));
                        }
                    }
                    let ext = exts.choose(&mut rng).unwrap();
                    if !ext.is_empty() {
                        name = format!("{name}.{ext}");
                    }
                    Path::new(folders.choose(&mut rng).unwrap()).join(name)
                })
                .collect();
            // Equal names in different folders.
            paths.push(PathBuf::from("/p/same.jpg"));
            paths.push(PathBuf::from("/q/2/same.jpg"));
            for key in [SortKey::Name, SortKey::Type] {
                for descending in [false, true] {
                    let mut new = paths.clone();
                    let mut old = paths.clone();
                    sort(&mut new, key, descending);
                    old_sort(&mut old, key, descending);
                    assert_eq!(new, old, "round {round}, {key:?}, descending {descending}");
                    assert!(is_sorted(&new, key, descending));
                }
            }
            // Pairwise as well (every outcome, not only the sorted result).
            for w in paths.windows(2) {
                let (a, b) = (name(&w[0]), name(&w[1]));
                assert_eq!(natural(&a, &b), old_natural(&a, &b), "{a} / {b}");
            }
        }
        let mut shuffled = vec![PathBuf::from("/b2.jpg"), PathBuf::from("/b10.jpg")];
        assert!(is_sorted(&shuffled, SortKey::Name, false));
        shuffled.reverse();
        assert!(!is_sorted(&shuffled, SortKey::Name, false));
        assert!(is_sorted(&shuffled, SortKey::Name, true));
        assert!(!is_sorted(&shuffled, SortKey::Size, false));
    }

    #[test]
    fn natural_order_compares_numbers_by_value_and_ignores_case() {
        let mut v = vec!["img10.jpg", "IMG2.jpg", "img1.jpg", "img02b.jpg", "a.jpg"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(
            v,
            ["a.jpg", "img1.jpg", "IMG2.jpg", "img02b.jpg", "img10.jpg"]
        );
        assert_eq!(natural("00000011.png", "00000002.png"), Ordering::Greater);
    }

    #[test]
    fn metadata_and_type_keys_sort_both_ways() {
        let dir = tempfile::tempdir().unwrap();
        let mk = |n: &str, len: usize| {
            let p = dir.path().join(n);
            std::fs::write(&p, vec![0u8; len]).unwrap();
            p
        };
        let (a, b, c) = (mk("a.png", 30), mk("b.jpg", 10), mk("c.jpg", 20));
        let mut v = vec![a.clone(), b.clone(), c.clone()];
        sort(&mut v, SortKey::Size, false);
        assert_eq!(v, [b.clone(), c.clone(), a.clone()]);
        sort(&mut v, SortKey::Size, true);
        assert_eq!(v, [a.clone(), c.clone(), b.clone()]);
        sort(&mut v, SortKey::Type, false);
        assert_eq!(v, [b.clone(), c.clone(), a.clone()]);
        sort(&mut v, SortKey::Name, true);
        assert_eq!(v, [c.clone(), b.clone(), a.clone()]);
        // Unreadable files go last whichever the direction.
        let gone = dir.path().join("0-missing.jpg");
        let mut v = vec![gone.clone(), a.clone(), b.clone()];
        sort(&mut v, SortKey::Modified, true);
        assert_eq!(v.last(), Some(&gone));
    }
}
