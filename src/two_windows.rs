//! Several windows use one library, and only one at a time saves in it. A
//! window that gets its turn takes in what the one before it has changed:
//! the settings and the tags are joined one by one, and only what both have
//! changed is this window's.
use crate::model::{Library, Settings};
use serde_json::{Map, Value};

/// Lists whose items are each their own (the others are kept whole).
const LISTS: [&str; 9] = [
    "tags",
    "hidden_tags",
    "manual_tags",
    "favorite_folders",
    "watched_folders",
    "first_view_folders",
    "profiles",
    "music",
    "thumbnail_sizes_made",
];
/// What each window has open: the last one closed says it.
const OPEN: [&str; 6] = [
    "last_folder",
    "last_library",
    "last_image",
    "last_grid",
    "last_round",
    "last_page",
];

/// Another window has saved the library since this one read it.
#[derive(Clone)]
pub struct Elsewhere {
    base: Value,
    theirs: Value,
}
fn value(library: &Library) -> Option<Value> {
    let header = library.header();
    (serde_json::to_value(&header))
        .or_else(|_| serde_json::to_value(header.without_unsavable_paths()))
        .ok()
}
impl Elsewhere {
    /// `read`: the library as this window read it, `base`: as it began to use
    /// it, `now`: as it is saved. None: nobody has changed it.
    pub fn new(read: &Library, base: &Library, now: &Library) -> Option<Self> {
        let (read, base) = (value(read)?, value(base)?);
        if read == value(now)? {
            return None;
        }
        let mut theirs = now.header();
        theirs.settings.initialize_after_load();
        theirs.settings.leave_move_grid_settings();
        // What a window sets by itself as it starts is there too, though the
        // other has not saved it.
        let theirs = join("", Some(&read), &value(&theirs)?, Some(&base));
        (base != theirs).then_some(Self { base, theirs })
    }
    /// The settings, tags and such of `mine` with what the other has changed.
    pub fn joined(&self, mine: &Library) -> Option<Library> {
        let mine = value(mine)?;
        let mut joined = join("", Some(&self.base), &mine, Some(&self.theirs));
        for name in OPEN {
            joined[name] = mine[name].clone();
        }
        serde_json::from_value(joined).ok()
    }
    pub fn settings(&self, mine: &Settings) -> Option<Settings> {
        let mine = serde_json::to_value(mine).ok()?;
        let [base, theirs] = [&self.base, &self.theirs].map(|v| v.get("settings"));
        serde_json::from_value(join("", base, &mine, theirs)).ok()
    }
}
fn join(name: &str, base: Option<&Value>, mine: &Value, theirs: Option<&Value>) -> Value {
    let Some(theirs) = theirs.filter(|t| Some(*t) != base) else {
        return mine.clone();
    };
    if Some(mine) == base {
        return theirs.clone();
    }
    match (mine, theirs) {
        (Value::Object(mine), Value::Object(theirs)) => {
            let base = base.and_then(Value::as_object);
            Value::Object(join_maps(base, mine, theirs))
        }
        (Value::Array(mine), Value::Array(theirs)) if LISTS.contains(&name) => {
            let base = base
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            Value::Array(join_lists(base, mine, theirs).unwrap_or_else(|| mine.clone()))
        }
        _ => mine.clone(),
    }
}
fn join_maps(
    base: Option<&Map<String, Value>>,
    mine: &Map<String, Value>,
    theirs: &Map<String, Value>,
) -> Map<String, Value> {
    let before = |name: &String| base.and_then(|b| b.get(name));
    let mut joined = Map::new();
    for (name, value) in mine {
        let other = theirs.get(name);
        // (Taken off there, and as it was here.)
        if other.is_some() || before(name) != Some(value) {
            joined.insert(name.clone(), join(name, before(name), value, other));
        }
    }
    for (name, value) in theirs {
        if !mine.contains_key(name) && before(name).is_none() {
            joined.insert(name.clone(), value.clone());
        }
    }
    joined
}
/// What an item of a list is known by.
fn known_by(item: &Value) -> &Value {
    item.get("path").or(item.get("name")).unwrap_or(item)
}
/// None: an item is there twice.
fn join_lists(base: &[Value], mine: &[Value], theirs: &[Value]) -> Option<Vec<Value>> {
    fn find<'a>(list: &'a [Value], item: &Value) -> Option<&'a Value> {
        list.iter().find(|i| known_by(i) == known_by(item))
    }
    for list in [mine, theirs] {
        let twice = |(at, item): (usize, &Value)| find(&list[..at], item).is_some();
        if list.iter().enumerate().any(twice) {
            return None;
        }
    }
    let mut joined = vec![];
    for item in mine {
        match (find(base, item), find(theirs, item)) {
            (before, Some(other)) => joined.push(join("", before, item, Some(other))),
            (Some(before), None) if before == item => {}
            (_, None) => joined.push(item.clone()),
        }
    }
    let new = |item: &&Value| find(mine, item).is_none() && find(base, item).is_none();
    joined.extend(theirs.iter().filter(new).cloned());
    Some(joined)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FavoriteFolder;
    fn folder(name: &str) -> FavoriteFolder {
        FavoriteFolder {
            name: name.into(),
            path: format!("/photos/{name}").into(),
        }
    }
    #[test]
    fn what_each_window_changed_is_kept() {
        let mut base = Library::default();
        base.settings.favorite_folders = ["a", "b", "c"].map(folder).into();
        base.tags = ["one", "two", "three"].map(str::to_owned).into();
        base.settings.initialize_after_load();
        assert!(Elsewhere::new(&base, &base, &base).is_none());

        let mut theirs = base.clone();
        theirs.settings.slideshow_secs = 11.;
        theirs.settings.lens_zoom = 3.5;
        theirs.settings.favorite_folders = ["a", "c", "d"].map(folder).into();
        theirs.settings.favorite_folders[0].name = "their a".into();
        theirs.tags = ["one", "three", "theirs"].map(str::to_owned).into();
        theirs.last_image = Some("/theirs.jpg".into());
        theirs.last_backup_slot = Some("today".into());
        let there = Elsewhere::new(&base, &base, &theirs).unwrap();

        // Nothing changed here: all that is theirs, but what is open.
        let mut mine = base.clone();
        mine.last_image = Some("/mine.jpg".into());
        let joined = there.joined(&mine).unwrap();
        let mut expected = theirs.header();
        expected.last_image = mine.last_image.clone();
        assert_eq!(value(&joined), value(&expected));

        mine.settings.lens_zoom = 2.5;
        mine.settings.hover_ms += 1;
        mine.settings.favorite_folders = ["b", "c", "a", "e"].map(folder).into();
        mine.settings.favorite_folders[1].name = "my c".into();
        mine.tags = ["two", "three", "mine"].map(str::to_owned).into();
        let joined = there.joined(&mine).unwrap();
        assert_eq!(joined.settings.slideshow_secs, 11.);
        assert_eq!(joined.settings.lens_zoom, 2.5);
        assert_eq!(joined.settings.hover_ms, mine.settings.hover_ms);
        assert_eq!(joined.last_backup_slot.as_deref(), Some("today"));
        let folders = joined.settings.favorite_folders.iter();
        let folders: Vec<_> = folders.map(|f| f.name.as_str()).collect();
        assert_eq!(folders, ["my c", "their a", "e", "d"]);
        let tags: Vec<_> = joined.tags.iter().map(String::as_str).collect();
        assert_eq!(tags, ["mine", "theirs", "three"]);
        let settings = there.settings(&mine.settings).unwrap();
        assert_eq!(settings.slideshow_secs, 11.);
        assert_eq!(settings.lens_zoom, 2.5);
        // Joined twice is the same.
        let mine = there.joined(&mine).unwrap();
        assert_eq!(value(&there.joined(&mine).unwrap()), value(&mine));
        // What this window set by itself is not taken off by the other.
        let mut begun = base.clone();
        begun.settings.ort_library = "/its/own".into();
        begun.settings.cache_mb = 1234;
        theirs.settings.cache_mb = 999;
        let joined = Elsewhere::new(&base, &begun, &theirs)
            .and_then(|there| there.joined(&begun))
            .unwrap();
        assert_eq!(joined.settings.ort_library, begun.settings.ort_library);
        assert_eq!(joined.settings.cache_mb, 999);
        assert_eq!(joined.settings.slideshow_secs, 11.);
    }
}
