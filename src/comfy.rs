//! Generation parameters stored by image generators: the user's positive and
//! negative prompt and the seed. ComfyUI stores its API graph as JSON in a PNG
//! text chunk named `prompt` (and as `prompt:{…}` in the EXIF of JPEG/WebP
//! saves); Automatic1111-style tools store a plain `parameters` text. Only the
//! prompt texts the user typed are returned, not the graph itself.
use serde_json::{Map, Value};
use std::{
    cell::Cell,
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Generation {
    pub positive: String,
    pub negative: String,
    pub seed: Option<String>,
    /// The prompt is a template (Dynamic Prompts without its result saved):
    /// `{a|b}` choices, not the text the image was made with.
    pub positive_template: bool,
    pub negative_template: bool,
    /// The index input of the Combinatorial Prompts node behind the prompt
    /// (which combination it picked).
    pub combination: Option<String>,
    /// The save branch the image came from (its `filename_prefix`), when the
    /// graph saves more than one.
    pub branch: Option<String>,
    /// The branch could not be told from the file name: the other branches'
    /// data (this one is the first branch's).
    pub branches: Vec<Generation>,
}
impl Generation {
    /// Positive and negative prompt, then the seed, for the clipboard.
    pub fn clipboard(&self) -> String {
        let template = |t: bool| if t { " (template)" } else { "" };
        let mut out = format!(
            "Positive prompt{}:\n{}\n\nNegative prompt{}:\n{}",
            template(self.positive_template),
            self.positive,
            template(self.negative_template),
            self.negative
        );
        if let Some(seed) = &self.seed {
            out.push_str(&format!("\n\nSeed: {seed}"));
        }
        if let Some(index) = &self.combination {
            out.push_str(&format!("\nCombination index: {index}"));
        }
        if let Some(branch) = &self.branch {
            out = format!("Branch: {branch}\n\n{out}");
        }
        for other in &self.branches {
            out.push_str("\n\n---\n\n");
            out.push_str(&other.clipboard());
        }
        out
    }
    /// The same prompts and seed (whichever branch).
    fn same_data(&self, other: &Generation) -> bool {
        (
            &self.positive,
            &self.negative,
            &self.seed,
            self.positive_template,
            self.negative_template,
            &self.combination,
        ) == (
            &other.positive,
            &other.negative,
            &other.seed,
            other.positive_template,
            other.negative_template,
            &other.combination,
        )
    }
    fn is_empty(&self) -> bool {
        self.positive.is_empty() && self.negative.is_empty() && self.seed.is_none()
    }
}

/// Text chunks larger than this are skipped (workflows are well below it).
const MAX_TEXT: u32 = 16 << 20;
/// JPEG/WebP: how much of the file start is searched for an EXIF prompt.
const MAX_SCAN: u64 = 4 << 20;

pub fn read(path: &Path) -> Option<Generation> {
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned());
    from_texts_named(&file_texts(path)?, name.as_deref())
}

/// The generation text entries of an image (`prompt`, `dynamicprompts`,
/// `parameters`…; not the large `workflow`), as stored, for a bug report.
pub fn raw_metadata(path: &Path) -> Option<String> {
    let texts = file_texts(path)?;
    let out: Vec<String> = texts
        .iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("workflow"))
        .map(|(k, v)| format!("[{k}]\n{v}"))
        .collect();
    (!out.is_empty()).then(|| out.join("\n\n"))
}

fn file_texts(path: &Path) -> Option<BTreeMap<String, String>> {
    let mut file = File::open(path).ok()?;
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic).ok()?;
    let texts = if magic == *b"\x89PNG\r\n\x1a\n" {
        png_texts(&mut file)
    } else {
        let mut texts = BTreeMap::new();
        if let Some(exif) = exif_block(&mut file) {
            exif_texts(&exif, &mut texts);
        }
        if texts.is_empty() {
            // Written in some other way: looked for in the file's beginning.
            file.seek(SeekFrom::Start(0)).ok()?;
            let mut head = Vec::new();
            file.take(MAX_SCAN).read_to_end(&mut head).ok()?;
            texts = embedded_texts(&head);
        }
        texts
    };
    Some(texts)
}

/// Generation parameters from text entries (keyword → text).
#[cfg(test)]
pub fn from_texts(texts: &BTreeMap<String, String>) -> Option<Generation> {
    from_texts_named(texts, None)
}

/// A text entry by its keyword, ignoring case, `_`, `-` and spaces.
fn entry<'a>(texts: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    let plain = |k: &str| {
        k.chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .collect::<String>()
            .to_ascii_lowercase()
    };
    texts
        .get(key)
        .or_else(|| texts.iter().find(|(k, _)| plain(k) == key).map(|(_, v)| v))
        .map(String::as_str)
}

/// JSON as Python writes it: `NaN` and `Infinity` (not JSON) become null;
/// JSON kept as a JSON string is opened.
fn lenient_json(text: &str) -> Option<Value> {
    let value = serde_json::from_str::<Value>(text).ok().or_else(|| {
        let mut out = String::with_capacity(text.len());
        let (mut in_string, mut escaped) = (false, false);
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            if in_string {
                out.push(c);
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_string = false;
                }
                rest = &rest[c.len_utf8()..];
                continue;
            }
            if c == '"' {
                in_string = true;
            }
            if let Some(word) = ["-Infinity", "Infinity", "NaN"]
                .into_iter()
                .find(|w| rest.starts_with(w))
            {
                out.push_str("null");
                rest = &rest[word.len()..];
                continue;
            }
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
        serde_json::from_str::<Value>(&out).ok()
    })?;
    match value {
        Value::String(inner) => serde_json::from_str(&inner).ok(),
        v => Some(v),
    }
}

/// `name`: the image's file name without the extension, to tell which save
/// branch it came from.
pub fn from_texts_named(
    texts: &BTreeMap<String, String>,
    name: Option<&str>,
) -> Option<Generation> {
    let workflow = entry(texts, "workflow").and_then(lenient_json);
    let dynamic = entry(texts, "dynamicprompts").and_then(lenient_json);
    if let Some(found) = entry(texts, "prompt")
        .and_then(lenient_json)
        .map(|graph| with_titles(graph, workflow.as_ref()))
        .map(|graph| with_dynamic_prompts(graph, dynamic.as_ref()))
        .and_then(|graph| from_graph_named(&graph, name))
    {
        return Some(found);
    }
    entry(texts, "parameters")
        .and_then(from_parameters)
        .filter(|g| !g.is_empty())
}

fn png_texts(file: &mut File) -> BTreeMap<String, String> {
    let mut texts = BTreeMap::new();
    let mut header = [0u8; 8];
    while file.read_exact(&mut header).is_ok() {
        let len = u32::from_be_bytes(header[..4].try_into().unwrap());
        let kind = &header[4..8];
        if kind == b"IEND" {
            break;
        }
        let text = matches!(kind, b"tEXt" | b"iTXt" | b"zTXt");
        if text && len <= MAX_TEXT {
            let mut body = vec![0; len as usize];
            if file.read_exact(&mut body).is_err() {
                break;
            }
            if let Some((key, value)) = text_chunk(kind, &body) {
                texts.entry(key).or_insert(value);
            }
            if file.seek(SeekFrom::Current(4)).is_err() {
                break;
            }
        } else if file.seek(SeekFrom::Current(i64::from(len) + 4)).is_err() {
            break;
        }
    }
    texts
}

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data)
        .take(u64::from(MAX_TEXT))
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

/// Latin-1 by the PNG standard, and so Pillow writes it (Automatic1111 and
/// its kin) when the letters allow; others write UTF-8 there anyway.
fn letters(text: &[u8]) -> String {
    match std::str::from_utf8(text) {
        Ok(text) => text.into(),
        Err(_) => text.iter().map(|b| char::from(*b)).collect(),
    }
}
fn text_chunk(kind: &[u8], body: &[u8]) -> Option<(String, String)> {
    let z = body.iter().position(|b| *b == 0)?;
    let key = String::from_utf8_lossy(&body[..z]).into_owned();
    let rest = &body[z + 1..];
    let value = match kind {
        b"tEXt" => letters(rest),
        b"zTXt" => letters(&inflate(rest.get(1..)?)?),
        _ => {
            let compressed = *rest.first()? == 1;
            let rest = rest.get(2..)?;
            let lang = rest.iter().position(|b| *b == 0)?;
            let rest = &rest[lang + 1..];
            let label = rest.iter().position(|b| *b == 0)?;
            let text = &rest[label + 1..];
            if compressed {
                String::from_utf8_lossy(&inflate(text)?).into_owned()
            } else {
                String::from_utf8_lossy(text).into_owned()
            }
        }
    };
    Some((key, value))
}

/// The EXIF of a JPEG (a segment at its beginning) or a WebP (a chunk after
/// the pixels, often megabytes away).
fn exif_block(file: &mut File) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head).ok()?;
    if &head[..4] == b"RIFF" && &head[8..] == b"WEBP" {
        let mut chunk = [0u8; 8];
        while file.read_exact(&mut chunk).is_ok() {
            let len = u32::from_le_bytes(chunk[4..].try_into().unwrap());
            if &chunk[..4] == b"EXIF" {
                if len > MAX_TEXT {
                    return None;
                }
                let mut body = Vec::new();
                file.take(u64::from(len)).read_to_end(&mut body).ok()?;
                return Some(body);
            }
            let next = i64::from(len) + i64::from(len % 2);
            file.seek(SeekFrom::Current(next)).ok()?;
        }
        return None;
    }
    if head[..2] != [0xff, 0xd8] {
        return None;
    }
    file.seek(SeekFrom::Start(2)).ok()?;
    let mut marker = [0u8; 2];
    loop {
        file.read_exact(&mut marker).ok()?;
        while marker[1] == 0xff {
            // Fill bytes before a marker.
            file.read_exact(&mut marker[1..]).ok()?;
        }
        if marker[0] != 0xff || matches!(marker[1], 0xda | 0xd9) {
            return None;
        }
        let mut len = [0u8; 2];
        file.read_exact(&mut len).ok()?;
        let len = usize::from(u16::from_be_bytes(len)).checked_sub(2)?;
        if marker[1] == 0xe1 {
            let mut body = vec![0; len];
            file.read_exact(&mut body).ok()?;
            if body.starts_with(b"Exif\0\0") {
                return Some(body);
            }
        } else {
            file.seek(SeekFrom::Current(len as i64)).ok()?;
        }
    }
}
/// The texts image generators keep in EXIF: ComfyUI `prompt:{json}` and
/// `workflow:{json}` in text fields (camera model, maker…), Automatic1111
/// and its kin their `parameters` in the user comment.
fn exif_texts(data: &[u8], texts: &mut BTreeMap<String, String>) {
    let tiff = data.strip_prefix(b"Exif\0\0").unwrap_or(data);
    let little = match tiff.get(..4) {
        Some(b"II*\0") => true,
        Some(b"MM\0*") => false,
        _ => return,
    };
    let short = |at: usize| {
        let b: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let long = |at: usize| {
        let b: [u8; 4] = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        } as usize)
    };
    // The first directory, and the EXIF one it points to.
    let mut directory = long(4);
    for _ in 0..2 {
        let Some(at) = directory.take() else {
            return;
        };
        for n in 0..usize::from(short(at).unwrap_or(0)) {
            let field = at + 2 + n * 12;
            let (Some(tag), Some(kind), Some(len), Some(value)) = (
                short(field),
                short(field + 2),
                long(field + 4),
                long(field + 8),
            ) else {
                break;
            };
            if tag == 0x8769 {
                directory = Some(value);
                continue;
            }
            // Text, or bytes with a meaning of their own (7, or 1 as Pillow
            // writes them).
            if !matches!(kind, 1 | 2 | 7) {
                continue;
            }
            let start = if len <= 4 { field + 8 } else { value };
            let Some(bytes) = tiff.get(start..start.saturating_add(len)) else {
                continue;
            };
            if tag == 0x9286 {
                if let Some(text) = user_comment(bytes, little) {
                    texts.entry("parameters".into()).or_insert(text);
                }
            } else if kind == 2 {
                let text = String::from_utf8_lossy(bytes);
                let text = text.trim_end_matches('\0');
                if let Some((key, value)) = text.split_once(':') {
                    let named = (1..=32).contains(&key.len())
                        && key
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
                    if named && value.trim_start().starts_with('{') {
                        texts.entry(key.into()).or_insert_with(|| value.into());
                    }
                }
            }
        }
    }
}
/// The generation parameters in an EXIF user comment: eight bytes naming the
/// character set, then the text (UTF-16 in either byte order, whatever the
/// EXIF's own is). A comment of another kind is left alone.
fn user_comment(bytes: &[u8], little: bool) -> Option<String> {
    let (set, body) = bytes.split_at_checked(8)?;
    let zeros = |odd: usize| {
        (body.iter().skip(odd).step_by(2))
            .filter(|b| **b == 0)
            .count()
    };
    let text = match set {
        b"UNICODE\0" if zeros(0) + zeros(1) > 0 => {
            // Latin letters have a zero byte: first when the high one is.
            let (first, second) = (zeros(0), zeros(1));
            let little = if first == second {
                little
            } else {
                second > first
            };
            let units: Vec<u16> = (body.as_chunks::<2>().0.iter())
                .map(|b| match little {
                    true => u16::from_le_bytes(*b),
                    false => u16::from_be_bytes(*b),
                })
                .collect();
            String::from_utf16_lossy(&units)
        }
        b"UNICODE\0" | b"ASCII\0\0\0" | [0, 0, 0, 0, 0, 0, 0, 0] => {
            String::from_utf8_lossy(body).into_owned()
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    let text = text.trim_matches(['\0', '\u{feff}']);
    let parameters = text.contains("Negative prompt:")
        || text.contains("\nSteps:")
        || text.starts_with("Steps:");
    parameters.then(|| text.to_owned())
}

/// ComfyUI JPEG/WebP saves keep `prompt:{json}` in an EXIF string; some tools
/// keep Automatic1111 `parameters` text in the EXIF user comment.
fn embedded_texts(data: &[u8]) -> BTreeMap<String, String> {
    let mut texts = BTreeMap::new();
    for key in ["prompt", "Prompt"] {
        let needle = format!("{key}:{{");
        if let Some(at) = find(data, needle.as_bytes()) {
            let json = &data[at + key.len() + 1..];
            let mut stream = serde_json::Deserializer::from_slice(json).into_iter::<Value>();
            if let Some(Ok(value)) = stream.next() {
                texts.insert("prompt".into(), value.to_string());
                break;
            }
        }
    }
    if let Some(at) = find(data, b"Negative prompt:") {
        // UserComment: an 8-byte charset header, then ASCII or UTF-16.
        let start = data[..at]
            .windows(8)
            .rposition(|w| w == b"ASCII\0\0\0" || w == b"UNICODE\0")
            .map_or(at, |p| p + 8);
        let end = data[at..]
            .iter()
            .position(|b| *b == 0)
            .map_or(data.len(), |e| at + e);
        texts.insert(
            "parameters".into(),
            String::from_utf8_lossy(&data[start..end]).into_owned(),
        );
    }
    texts
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    memchr::memmem::find(haystack, needle)
}

/// Settings kept as JSON (Fooocus; SwarmUI one level deeper).
fn from_settings(settings: &Value) -> Option<Generation> {
    let fields = settings.as_object()?;
    let fields = (fields.get("sui_image_params").and_then(Value::as_object)).unwrap_or(fields);
    let text = |keys: &[&str]| {
        keys.iter().find_map(|k| match fields.get(*k)? {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
    };
    let found = Generation {
        positive: text(&["prompt", "positive_prompt"])?,
        negative: text(&["negative_prompt", "negativeprompt"]).unwrap_or_default(),
        seed: text(&["seed"]).filter(|s| !s.is_empty()),
        ..Default::default()
    };
    (!found.is_empty()).then_some(found)
}

/// `positive\nNegative prompt: negative\nSteps: …, Seed: 123, …`
pub fn from_parameters(text: &str) -> Option<Generation> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.starts_with('{') {
        if let Some(found) = lenient_json(text).as_ref().and_then(from_settings) {
            return Some(found);
        }
    }
    let settings_at = text
        .rfind("\nSteps:")
        .or_else(|| text.starts_with("Steps:").then_some(0));
    let (prompts, settings) = match settings_at {
        Some(at) => (&text[..at], &text[at..]),
        None => (text, ""),
    };
    let (positive, negative) = match prompts.find("Negative prompt:") {
        Some(at) => (&prompts[..at], &prompts[at + "Negative prompt:".len()..]),
        None => (prompts, ""),
    };
    let seed = settings
        .split(',')
        .filter_map(|part| part.trim().strip_prefix("Seed:"))
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty());
    Some(Generation {
        positive: positive.trim().to_string(),
        negative: negative.trim().to_string(),
        seed,
        ..Default::default()
    })
}

/// The nodes by their ids. Real graphs are gone through in thousands of
/// looks; one whose nodes lead to each other in many ways (or in a circle)
/// would never end, so the looks are counted.
struct Graph<'a> {
    nodes: &'a Map<String, Value>,
    looks: Cell<u32>,
}
const MAX_LOOKS: u32 = 300_000;
impl<'a> Graph<'a> {
    fn new(nodes: &'a Map<String, Value>) -> Self {
        Self {
            nodes,
            looks: Cell::new(MAX_LOOKS),
        }
    }
    /// One more node may be looked at.
    fn look(&self) -> bool {
        let left = self.looks.get();
        self.looks.set(left.saturating_sub(1));
        left > 0
    }
}
impl std::ops::Deref for Graph<'_> {
    type Target = Map<String, Value>;
    fn deref(&self) -> &Self::Target {
        self.nodes
    }
}

/// Which prompt a link leads to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Positive,
    Negative,
}
impl Side {
    /// Fields that hold this side's prompt on nodes that take both
    /// (Efficient Loader, prompt stylers, ControlNet apply, guiders…).
    fn keys(self) -> &'static [&'static str] {
        match self {
            Side::Positive => &[
                "positive",
                "text_positive",
                "positive_prompt",
                "prompt_positive",
                "positive_text",
                "pos",
            ],
            Side::Negative => &[
                "negative",
                "text_negative",
                "negative_prompt",
                "prompt_negative",
                "negative_text",
                "neg",
            ],
        }
    }
    /// Nodes with both a positive and a negative output give the positive
    /// one first.
    fn of_output(output: u64) -> Self {
        if output == 1 {
            Side::Negative
        } else {
            Side::Positive
        }
    }
}

/// Marks a Dynamic Prompts template whose result was not saved, through
/// the graph walk to the prompt it ends up in.
const TEMPLATE_MARK: &str = "\u{1}template\u{1}";
/// Dynamic Prompts nodes (`DPCombinatorialGenerator`, `DPRandomGenerator`,
/// `DPJinja`, …) output a text made from the template in their `text`. With
/// *save_to_metadata* the image has a `dynamicprompts` text: each node's id
/// with the text it really gave. That text replaces the template; without
/// it the template is kept and marked as one.
fn with_dynamic_prompts(mut graph: Value, dynamic: Option<&Value>) -> Value {
    fn text_of(value: &Value) -> Option<String> {
        match value {
            Value::String(s) => Some(s.clone()),
            // A list of the texts of one run: the image's is the only one.
            Value::Array(items) if items.len() == 1 => text_of(&items[0]),
            Value::Object(fields) => ["text", "prompt", "positive", "populated_text", "value"]
                .iter()
                .find_map(|k| fields.get(*k).and_then(text_of)),
            _ => None,
        }
    }
    let used = |id: &str| -> Option<String> { text_of(dynamic?.get(id)?) };
    let Some(nodes) = graph.as_object_mut() else {
        return graph;
    };
    for (id, node) in nodes.iter_mut() {
        let class = node
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let dynamic_node = class.starts_with("DP") || dynamic.is_some_and(|d| d.get(id).is_some());
        if !dynamic_node {
            continue;
        }
        let Some(inputs) = node.get_mut("inputs").and_then(Value::as_object_mut) else {
            continue;
        };
        match used(id) {
            Some(text) => {
                // The text used replaces every template field (a node may
                // keep its template in `prompt` or `template`).
                for key in ["prompt", "template", "wildcard_text", "populated_text"] {
                    if inputs.get(key).is_some_and(Value::is_string) {
                        inputs.remove(key);
                    }
                }
                inputs.insert("text".into(), Value::String(text));
            }
            None => {
                if let Some(Value::String(template)) = inputs.get("text") {
                    let marked = format!("{TEMPLATE_MARK}{template}");
                    inputs.insert("text".into(), Value::String(marked));
                }
            }
        }
    }
    graph
}
/// The marks of unsaved templates become the template flags.
fn unmark_templates(mut found: Generation) -> Generation {
    if found.positive.contains(TEMPLATE_MARK) {
        found.positive = found.positive.replace(TEMPLATE_MARK, "");
        found.positive_template = true;
    }
    if found.negative.contains(TEMPLATE_MARK) {
        found.negative = found.negative.replace(TEMPLATE_MARK, "");
        found.negative_template = true;
    }
    found
}
struct Node<'a> {
    class: &'a str,
    title: &'a str,
    inputs: &'a Map<String, Value>,
    output: u64,
}
fn node<'a>(graph: &'a Graph<'_>, link: &Value) -> Option<Node<'a>> {
    let pair = link.as_array().filter(|a| a.len() == 2)?;
    if !graph.look() {
        return None;
    }
    let id = match &pair[0] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let output = pair[1].as_u64()?;
    let entry = graph.get(&id)?;
    Some(Node {
        class: entry
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or(""),
        title: entry
            .get("_meta")
            .and_then(|m| m.get("title"))
            .and_then(Value::as_str)
            .unwrap_or(""),
        inputs: entry.get("inputs")?.as_object()?,
        output,
    })
}

fn is_link(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|a| a.len() == 2 && a[1].is_u64() && (a[0].is_string() || a[0].is_u64()))
}

/// Has both a positive and a negative field (so one side must be chosen).
fn two_sided(inputs: &Map<String, Value>) -> bool {
    [Side::Positive, Side::Negative]
        .iter()
        .all(|side| side.keys().iter().any(|k| inputs.contains_key(*k)))
}

/// A literal value, or the value a link leads to through primitive / string
/// nodes (`Primitive`, `String Literal`, `Seed`, text concatenation, prompt
/// stylers…).
fn scalar(graph: &Graph, value: &Value, keys: &[&str], depth: usize) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        v if is_link(v) && depth < 16 => {
            let node = node(graph, v)?;
            let inputs = node.inputs;
            // A styler's positive / negative string outputs.
            if two_sided(inputs) {
                let side = Side::of_output(node.output);
                return side
                    .keys()
                    .iter()
                    .find_map(|k| inputs.get(*k))
                    .and_then(|v| scalar(graph, v, keys, depth + 1));
            }
            for key in keys {
                if let Some(found) = inputs
                    .get(*key)
                    .and_then(|v| scalar(graph, v, keys, depth + 1))
                {
                    return Some(found);
                }
            }
            // Text joining nodes: text_a / text_b / string_1 …
            let parts: Vec<String> = inputs
                .iter()
                .filter(|(k, _)| k.starts_with("text") || k.starts_with("string"))
                .filter_map(|(_, v)| scalar(graph, v, keys, depth + 1))
                .filter(|s| !s.is_empty())
                .collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        _ => None,
    }
}

const TEXT_KEYS: [&str; 9] = [
    "populated_text",
    "text",
    "string",
    "value",
    "prompt",
    "t5xxl",
    "clip_l",
    "text_g",
    "wildcard_text",
];
/// Prompt fields of text encoders, in order of preference. A wildcard
/// node's `populated_text` is what was really used; `wildcard_text` is
/// the template.
const PROMPT_FIELDS: [&str; 8] = [
    "populated_text",
    "text",
    "text_g",
    "text_l",
    "clip_l",
    "t5xxl",
    "prompt",
    "wildcard_text",
];
const SEED_KEYS: [&str; 4] = ["seed", "noise_seed", "value", "int"];

fn push(out: &mut Vec<String>, text: String) {
    let text = text.trim().to_string();
    if !text.is_empty() && !out.contains(&text) {
        out.push(text);
    }
}

/// Prompt texts reaching a conditioning input of one side.
fn texts(graph: &Graph, link: &Value, side: Side, depth: usize, out: &mut Vec<String>) {
    if depth > 24 {
        return;
    }
    let Some(node) = node(graph, link) else {
        return;
    };
    let inputs = node.inputs;
    // A zeroed conditioning (Flux negative) has no text of its own.
    if node.class.contains("ZeroOut") {
        return;
    }
    let mut found = false;
    for key in PROMPT_FIELDS {
        if key == "wildcard_text" && found {
            break;
        }
        if let Some(text) = inputs
            .get(key)
            .and_then(|v| scalar(graph, v, &TEXT_KEYS, 0))
        {
            found = true;
            push(out, text);
        }
    }
    if found {
        return;
    }
    // Both sides on one node: take this side's field (a text, or a link to
    // a text or to more conditioning).
    if let Some(value) = side.keys().iter().find_map(|k| inputs.get(*k)) {
        if let Some(text) = value.as_str() {
            push(out, text.to_string());
        } else if is_link(value) {
            let before = out.len();
            texts(graph, value, side, depth + 1, out);
            if out.len() == before {
                if let Some(text) = scalar(graph, value, &TEXT_KEYS, 0) {
                    push(out, text);
                }
            }
        }
        return;
    }
    let mut followed = false;
    for (key, value) in inputs {
        if key.contains("conditioning") && is_link(value) {
            followed = true;
            texts(graph, value, side, depth + 1, out);
        }
    }
    if followed {
        return;
    }
    // Unknown encoder: any text-like field (never a system node's).
    let title = node.title;
    for (key, value) in inputs {
        if is_system_node(key, title, node.class) {
            continue;
        }
        let key = key.to_ascii_lowercase();
        if (key.contains("text") || key.contains("prompt"))
            && !key.contains("negative")
            && !key.contains("system")
            && !key.contains("template")
        {
            if let Some(text) = scalar(graph, value, &TEXT_KEYS, 0) {
                push(out, text);
            }
        }
    }
}

/// Prompt-like field names: used when the structured walk finds nothing.
const PROMPT_KEYS: [&str; 19] = [
    "text",
    "prompt",
    "positive",
    "negative",
    "positive_prompt",
    "negative_prompt",
    "caption",
    "instruction",
    "edit_prompt",
    "user_prompt",
    "prompt_text",
    "text_positive",
    "text_negative",
    "image_prompt",
    "description",
    "input_text",
    "input_prompt",
    "main_prompt",
    "scene_prompt",
];
const MODEL_FILES: [&str; 5] = [".safetensors", ".ckpt", ".gguf", ".pt", ".pth"];

/// Node titles from the saved workflow for nodes whose API entry has none
/// (older ComfyUI versions); titles tell a "System Prompt" node from a
/// "User Prompt" one.
fn with_titles(mut graph: Value, workflow: Option<&Value>) -> Value {
    let Some(nodes) = workflow
        .and_then(|w| w.get("nodes"))
        .and_then(Value::as_array)
    else {
        return graph;
    };
    let Some(map) = graph.as_object_mut() else {
        return graph;
    };
    for node in nodes {
        let (Some(id), Some(title)) = (
            node.get("id").map(|i| match i {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            }),
            node.get("title").and_then(Value::as_str),
        ) else {
            continue;
        };
        if let Some(entry) = map.get_mut(&id).and_then(Value::as_object_mut) {
            let meta = entry
                .entry("_meta")
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(meta) = meta.as_object_mut() {
                meta.entry("title")
                    .or_insert_with(|| Value::String(title.to_string()));
            }
        }
    }
    graph
}

/// Lower-case words of a label (`user_prompt`, `UserPrompt`, `user-prompt`).
fn words(label: &str) -> Vec<String> {
    let mut spaced = String::new();
    let mut previous: Option<char> = None;
    for c in label.chars() {
        if c.is_uppercase() && previous.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit()) {
            spaced.push(' ');
        }
        spaced.push(if c.is_alphanumeric() { c } else { ' ' });
        previous = Some(c);
    }
    spaced
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}
const USER_KEYS: [&str; 6] = [
    "user prompt",
    "prompt user",
    "user text",
    "user input",
    "user instruction",
    "user message",
];
/// The user's own text (not an enhancer's or a system instruction).
fn is_user_field(key: &str, title: &str) -> bool {
    let key = words(key).join(" ");
    let title = words(title).join(" ");
    if USER_KEYS.contains(&key.as_str()) {
        return true;
    }
    if title.split(' ').any(|w| w == "system") {
        return false;
    }
    [
        "original prompt",
        "input prompt",
        "main prompt",
        "scene prompt",
    ]
    .contains(&key.as_str())
        || ["user prompt", "original prompt", "user input"]
            .iter()
            .any(|t| title.contains(t))
}
/// A system/instruction node, whatever its field is called.
fn is_system_node(key: &str, title: &str, class: &str) -> bool {
    if words(key).iter().any(|w| w == "system") {
        return true;
    }
    [title, class].iter().any(|label| {
        let w = words(label);
        w.iter().any(|w| w == "system") && !w.iter().any(|w| w == "user" || w == "negative")
    })
}

struct Field {
    key: String,
    text: String,
    user: bool,
}
/// Text fields of one node that look like a prompt.
fn prompt_fields(node: &Value) -> Vec<Field> {
    let class_name = node.get("class_type").and_then(Value::as_str).unwrap_or("");
    let class = class_name.to_ascii_lowercase();
    let title = node
        .get("_meta")
        .and_then(|m| m.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(inputs) = node.get("inputs").and_then(Value::as_object) else {
        return vec![];
    };
    let mut out = vec![];
    for (key, value) in inputs {
        let key = key.to_ascii_lowercase();
        if key.contains("template") || key == "filename_prefix" {
            continue;
        }
        let user = is_user_field(&key, title);
        if !user && is_system_node(&key, title, class_name) {
            continue;
        }
        let allowed = PROMPT_KEYS.contains(&key.as_str())
            || key.ends_with("_prompt")
            || key.ends_with("_text")
            || ((key == "string" || key == "value")
                && ["text", "string", "prompt"]
                    .iter()
                    .any(|t| class.contains(t)));
        let Some(text) = value.as_str() else { continue };
        let lower = text.trim().to_ascii_lowercase();
        if !allowed || lower.is_empty() || text.len() > 150_000 {
            continue;
        }
        if MODEL_FILES.iter().any(|e| lower.ends_with(e)) {
            continue;
        }
        out.push(Field {
            key,
            text: text.trim().to_string(),
            user,
        });
    }
    out
}
/// When the user's own prompt is recognised, the positive side is only that.
fn prefer_user(fields: Vec<Field>) -> Vec<String> {
    let only_user = fields.iter().any(|f| f.user);
    let mut out = vec![];
    for field in fields.into_iter().filter(|f| f.user || !only_user) {
        push(&mut out, field.text);
    }
    out
}

/// Every node a link leads back to, nearest first.
fn upstream(graph: &Graph, link: Option<&Value>) -> Vec<String> {
    let mut seen: Vec<String> = vec![];
    let mut known = HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    if let Some(id) = link.filter(|l| is_link(l)).and_then(|l| l.get(0)) {
        queue.push_back(match id {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        });
    }
    while let Some(id) = queue.pop_front() {
        if !known.insert(id.clone()) {
            continue;
        }
        if !graph.look() {
            break;
        }
        let Some(inputs) = graph
            .get(&id)
            .and_then(|n| n.get("inputs"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        seen.push(id);
        for value in inputs.values() {
            if is_link(value) {
                queue.push_back(match &value[0] {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                });
            }
        }
    }
    seen
}

/// Fallback: prompt fields of the nodes behind one side of a sampler (and not
/// behind the other side).
fn side_fields(graph: &Graph, side: &[String], other: &[String], negative: bool) -> Vec<String> {
    let mut fields = vec![];
    for id in side.iter().filter(|id| !other.contains(id)) {
        for field in prompt_fields(&graph[id]) {
            let says_negative = field.key.contains("negative") || field.key.starts_with("neg");
            if says_negative == negative {
                fields.push(field);
            }
        }
    }
    if negative {
        let mut out = vec![];
        for field in fields {
            push(&mut out, field.text);
        }
        out
    } else {
        prefer_user(fields)
    }
}

fn numeric_id(id: &str) -> (u64, &str) {
    let head = id.split(':').next().unwrap_or(id);
    (head.parse().unwrap_or(u64::MAX), id)
}

/// The first sampler of a ComfyUI API graph (by node id), its prompts and seed.
#[cfg(test)]
pub fn from_graph(graph: &Value) -> Option<Generation> {
    from_graph_named(graph, None).map(unmark_templates)
}

/// Save nodes (`SaveImage` and the like): id, file name prefix (its last
/// path part) and the images link.
fn save_nodes(graph: &Graph) -> Vec<(String, String, Value)> {
    let mut ids: Vec<&String> = graph.keys().collect();
    ids.sort_by(|a, b| numeric_id(a).cmp(&numeric_id(b)));
    ids.into_iter()
        .filter_map(|id| {
            let inputs = graph[id].get("inputs")?.as_object()?;
            let prefix = inputs.get("filename_prefix")?.as_str()?;
            let images = inputs.get("images").filter(|l| is_link(l))?;
            let last = prefix.rsplit(['/', '\\']).next().unwrap_or(prefix);
            Some((id.clone(), last.to_string(), images.clone()))
        })
        .collect()
}

/// ComfyUI names its files `<prefix>_00042_.png`.
fn saved_by(name: &str, prefix: &str) -> bool {
    let Some(rest) = name.strip_prefix(prefix) else {
        return false;
    };
    let rest = rest.strip_prefix('_').unwrap_or(rest);
    let rest = rest.strip_suffix('_').unwrap_or(rest);
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

/// The sampler nearest behind a link (through VAE Decode, upscalers,
/// refiners…).
fn sampler_behind(graph: &Graph, link: &Value) -> Option<String> {
    let behind = upstream(graph, Some(link));
    let class = |id: &str| {
        graph[id]
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    let has = |id: &str, key: &str| {
        graph[id]
            .get("inputs")
            .and_then(|i| i.get(key))
            .is_some_and(is_link)
    };
    let usable = |id: &&String| from_sampler(graph, id).is_some_and(|g| !g.positive.is_empty());
    behind
        .iter()
        .filter(|id| has(id, "guider") || (class(id).contains("Sampler") && has(id, "positive")))
        .find(usable)
        .or_else(|| {
            behind
                .iter()
                .filter(|id| is_sampler(graph, id))
                .find(usable)
        })
        .cloned()
}

fn is_sampler(graph: &Graph, id: &str) -> bool {
    let Some(inputs) = graph[id].get("inputs").and_then(Value::as_object) else {
        return false;
    };
    let class = graph[id]
        .get("class_type")
        .and_then(Value::as_str)
        .unwrap_or("");
    class.contains("Sampler")
        || ["seed", "noise_seed", "noise"]
            .iter()
            .any(|k| inputs.contains_key(*k))
}

/// With several save branches: the one named like the file, else each
/// branch's data (one, when they all agree).
pub fn from_graph_named(graph: &Value, name: Option<&str>) -> Option<Generation> {
    let graph_map = &Graph::new(graph.as_object()?);
    let saves = save_nodes(graph_map);
    if !saves.is_empty() {
        let named: Vec<_> = name
            .map(|name| {
                let fits: Vec<_> = saves.iter().filter(|(_, p, _)| saved_by(name, p)).collect();
                // The longest prefix: `x_First` does not take `x_FirstAndRefined`.
                let longest = fits.iter().map(|(_, p, _)| p.len()).max().unwrap_or(0);
                fits.into_iter()
                    .filter(|(_, p, _)| p.len() == longest)
                    .collect()
            })
            .unwrap_or_default();
        let told = !named.is_empty();
        let candidates: Vec<_> = if told { named } else { saves.iter().collect() };
        let mut found: Vec<Generation> = vec![];
        for (_, prefix, images) in candidates {
            let Some(sampler) = sampler_behind(graph_map, images) else {
                continue;
            };
            let Some(mut g) = from_sampler(graph_map, &sampler).map(unmark_templates) else {
                continue;
            };
            g.branch = (saves.len() > 1).then(|| prefix.clone());
            if !found.iter().any(|f| f.same_data(&g)) {
                found.push(g);
            }
        }
        if found.len() == 1 && !told {
            // Every branch agrees: no branch to name.
            found[0].branch = None;
        }
        if !found.is_empty() {
            let mut first = found.remove(0);
            first.branches = found;
            return Some(first);
        }
    }
    let graph = graph_map;
    let mut ids: Vec<&String> = graph.keys().collect();
    ids.sort_by(|a, b| numeric_id(a).cmp(&numeric_id(b)));
    let mut fallback = None;
    for id in ids {
        // Only samplers: guiders and ControlNet nodes also take prompts.
        if !is_sampler(graph, id) {
            continue;
        }
        let Some(found) = from_sampler(graph, id).map(unmark_templates) else {
            continue;
        };
        if found.positive.is_empty() {
            fallback = fallback.or(Some(found).filter(|f| !f.is_empty()));
            continue;
        }
        return Some(found);
    }
    fallback
        .or_else(|| whole_graph(graph))
        .map(unmark_templates)
}

/// The seed behind a sampler or noise node: `seed` / `noise_seed` (through
/// links), else through its `noise` link (CoupledInitialization,
/// RandomNoise…).
fn seed_of(graph: &Graph, inputs: &Map<String, Value>, depth: usize) -> Option<String> {
    if depth > 8 {
        return None;
    }
    ["seed", "noise_seed"]
        .iter()
        .find_map(|k| inputs.get(*k))
        .and_then(|v| scalar(graph, v, &SEED_KEYS, 0))
        .or_else(|| {
            let noise = inputs.get("noise").and_then(|n| node(graph, n))?;
            seed_of(graph, noise.inputs, depth + 1)
        })
}

/// One sampler's prompts and seed.
fn from_sampler(graph: &Graph, id: &str) -> Option<Generation> {
    let inputs = graph[id].get("inputs").and_then(Value::as_object)?;
    // SamplerCustomAdvanced: the guider holds the prompts, the noise the seed.
    let guider = inputs
        .get("guider")
        .and_then(|g| node(graph, g))
        .map(|g| g.inputs);
    let source = guider.unwrap_or(inputs);
    let positive_link = source
        .get("positive")
        .or_else(|| source.get("conditioning"))?;
    if !is_link(positive_link) {
        return None;
    }
    let mut positive = vec![];
    texts(graph, positive_link, Side::Positive, 0, &mut positive);
    let mut negative = vec![];
    if let Some(link) = source.get("negative") {
        texts(graph, link, Side::Negative, 0, &mut negative);
    }
    let behind_positive = upstream(graph, Some(positive_link));
    // Unknown nodes (MOSS-Image, prompt enhancers…): take the prompt
    // fields of the nodes behind each side instead.
    if positive.is_empty() || negative.is_empty() {
        let behind_negative = upstream(graph, source.get("negative"));
        if positive.is_empty() {
            positive = side_fields(graph, &behind_positive, &behind_negative, false);
        }
        if negative.is_empty() {
            negative = side_fields(graph, &behind_negative, &behind_positive, true);
        }
    }
    // The Combinatorial Prompts node's index: which combination it gave.
    let combination = behind_positive.iter().find_map(|id| {
        let node = &graph[id];
        let class = node.get("class_type").and_then(Value::as_str)?;
        let dynamic =
            class.starts_with("DP") || class.to_ascii_lowercase().contains("combinatorial");
        let index = node.get("inputs")?.get("index")?;
        dynamic
            .then(|| scalar(graph, index, &SEED_KEYS, 0))
            .flatten()
    });
    Some(Generation {
        positive: positive.join("\n"),
        negative: negative.join("\n"),
        seed: seed_of(graph, inputs, 0),
        combination,
        ..Default::default()
    })
}

/// No usable sampler: prompt fields of every node, negative by name.
fn whole_graph(graph: &Graph) -> Option<Generation> {
    let mut ids: Vec<&String> = graph.keys().collect();
    ids.sort_by(|a, b| numeric_id(a).cmp(&numeric_id(b)));
    let (mut positive, mut negative, mut seed) = (vec![], vec![], None::<String>);
    for id in ids {
        let node = &graph[id];
        let title = node
            .get("_meta")
            .and_then(|m| m.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        for field in prompt_fields(node) {
            if field.key.contains("negative") || title.contains("negative") {
                push(&mut negative, field.text);
            } else {
                positive.push(field);
            }
        }
        if seed.is_none() {
            seed = node
                .get("inputs")
                .and_then(|i| i.get("seed").or_else(|| i.get("noise_seed")))
                .and_then(|v| scalar(graph, v, &SEED_KEYS, 0));
        }
    }
    let found = Generation {
        positive: prefer_user(positive).join("\n"),
        negative: negative.join("\n"),
        seed,
        ..Default::default()
    };
    (!found.is_empty()).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dynamic_prompts_give_the_text_used_or_a_marked_template() {
        let graph = r#"{
            "3": {"class_type": "KSampler", "inputs": {"seed": 42, "positive": ["6", 0], "negative": ["7", 0]}},
            "5": {"class_type": "DPCombinatorialGenerator", "inputs": {"text": "A samurai holding a {katana|knife|axe}", "max_images": 3}},
            "8": {"class_type": "DPRandomGenerator", "inputs": {"text": "{blurry|ugly}", "seed": 7}},
            "6": {"class_type": "CLIPTextEncode", "inputs": {"text": ["5", 0], "clip": ["4", 1]}},
            "7": {"class_type": "CLIPTextEncode", "inputs": {"text": ["8", 0], "clip": ["4", 1]}}
        }"#;
        let texts = |dynamic: Option<&str>| {
            let mut t = BTreeMap::from([("prompt".to_string(), graph.to_string())]);
            if let Some(d) = dynamic {
                t.insert("dynamicprompts".into(), d.into());
            }
            from_texts(&t).unwrap()
        };
        // Saved: each node's own text, by its id (not the first value).
        let g = texts(Some(r#"{"8": "ugly", "5": "A samurai holding a katana"}"#));
        assert_eq!(g.positive, "A samurai holding a katana");
        assert_eq!(g.negative, "ugly");
        assert!(!g.positive_template && !g.negative_template);
        assert_eq!(g.seed.as_deref(), Some("42"));
        // Not saved: the template, marked as one.
        let g = texts(None);
        assert_eq!(g.positive, "A samurai holding a {katana|knife|axe}");
        assert!(g.positive_template && g.negative_template);
        assert!(g.clipboard().contains("Positive prompt (template):"));
        // Only one saved: the other stays a template.
        let g = texts(Some(r#"{"5": ["A samurai holding a knife"]}"#));
        assert_eq!(g.positive, "A samurai holding a knife");
        assert!(!g.positive_template && g.negative_template);
    }
    /// MOSS-Image with Coupled Initialization, Combinatorial Prompts and
    /// Kandinsky: two save branches with their own noise.
    const MOSS: &str = r#"{
        "4": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": "moss.safetensors"}},
        "31": {"class_type": "DPCombinatorialGenerator", "inputs": {"text": "On a wooden table lies a {brass key|red apple|pocket watch}", "index": 4071, "max_images": 1, "strength": NaN}},
        "6": {"class_type": "CLIPTextEncode", "inputs": {"text": ["31", 0], "clip": ["4", 1]}},
        "7": {"class_type": "CLIPTextEncode", "inputs": {"text": "blurry, lowres", "clip": ["4", 1]}},
        "20": {"class_type": "CFGGuider", "inputs": {"positive": ["6", 0], "negative": ["7", 0], "cfg": 4.5, "model": ["4", 0]}},
        "40": {"class_type": "CoupledInitialization", "inputs": {"seed": 1125899906842624123, "positive": ["6", 0], "model": ["4", 0]}},
        "41": {"class_type": "RandomNoise", "inputs": {"noise_seed": 5}},
        "50": {"class_type": "SamplerCustomAdvanced", "inputs": {"noise": ["41", 0], "guider": ["20", 0], "latent_image": ["40", 1]}},
        "51": {"class_type": "VAEDecode", "inputs": {"samples": ["50", 0], "vae": ["4", 2]}},
        "52": {"class_type": "SaveImage", "inputs": {"images": ["51", 0], "filename_prefix": "render_First"}},
        "60": {"class_type": "SamplerCustomAdvanced", "inputs": {"noise": ["40", 0], "guider": ["20", 0], "latent_image": ["40", 1]}},
        "61": {"class_type": "VAEDecode", "inputs": {"samples": ["60", 0], "vae": ["4", 2]}},
        "62": {"class_type": "KandinskyRefine", "inputs": {"image": ["61", 0], "seed": 3, "strength": 0.3}},
        "63": {"class_type": "SaveImage", "inputs": {"images": ["62", 0], "filename_prefix": "out/render_FirstAndRefined"}},
        "70": {"class_type": "PreviewImage", "inputs": {"images": ["51", 0]}}
    }"#;
    fn moss(dynamic: Option<&str>, name: Option<&str>) -> Generation {
        let mut t = BTreeMap::from([("prompt".to_string(), MOSS.to_string())]);
        if let Some(d) = dynamic {
            t.insert("dynamicprompts".into(), d.into());
        }
        from_texts_named(&t, name).unwrap()
    }
    #[test]
    fn the_save_branch_named_like_the_file_gives_its_own_seed_and_the_text_used() {
        let saved = Some(r#"{"31": "On a wooden table lies a brass key"}"#);
        let g = moss(saved, Some("render_FirstAndRefined_00042_"));
        assert_eq!(g.positive, "On a wooden table lies a brass key");
        assert!(!g.positive_template);
        assert_eq!(g.negative, "blurry, lowres");
        // The Coupled Initialization seed, every digit (not the index, not
        // Kandinsky's).
        assert_eq!(g.seed.as_deref(), Some("1125899906842624123"));
        assert_eq!(g.combination.as_deref(), Some("4071"));
        assert_eq!(g.branch.as_deref(), Some("render_FirstAndRefined"));
        assert!(g.branches.is_empty());
        // The other branch: its RandomNoise seed (`render_First` is
        // not taken for `…FirstAndRefined`, nor the other way round).
        let g = moss(saved, Some("render_First_00012_"));
        assert_eq!(g.seed.as_deref(), Some("5"));
        assert_eq!(g.branch.as_deref(), Some("render_First"));
        // A renamed file: each branch's data.
        let g = moss(saved, Some("renamed"));
        let seeds: Vec<_> = std::iter::once(&g)
            .chain(&g.branches)
            .map(|b| (b.branch.clone().unwrap(), b.seed.clone().unwrap()))
            .collect();
        assert_eq!(
            seeds,
            [
                ("render_First".to_string(), "5".to_string()),
                (
                    "render_FirstAndRefined".to_string(),
                    "1125899906842624123".to_string()
                )
            ]
        );
        assert!(g.clipboard().contains("Branch: render_FirstAndRefined"));
        // Not saved: the template, marked.
        let g = moss(None, Some("render_FirstAndRefined_00042_"));
        assert!(g.positive_template);
        assert!(g.positive.contains("{brass key|red apple|pocket watch}"));
        // Kept as a JSON string, under another spelling of the key.
        let mut t = BTreeMap::from([("prompt".to_string(), MOSS.to_string())]);
        t.insert(
            "dynamic_prompts".into(),
            serde_json::to_string(r#"{"31": {"prompt": "On a wooden table lies a brass key"}}"#)
                .unwrap(),
        );
        let g = from_texts_named(&t, Some("render_FirstAndRefined_00042_")).unwrap();
        assert_eq!(g.positive, "On a wooden table lies a brass key");
    }
    #[test]
    fn a_plain_ksampler_graph_with_one_save_node_reads_as_before() {
        let mut graph = basic_graph();
        graph["8"] = json!({"class_type": "VAEDecode", "inputs": {"samples": ["3", 0]}});
        graph["9"] = json!({"class_type": "SaveImage", "inputs": {"images": ["8", 0], "filename_prefix": "ComfyUI"}});
        let t = BTreeMap::from([("prompt".to_string(), graph.to_string())]);
        let g = from_texts_named(&t, Some("ComfyUI_00001_")).unwrap();
        assert_eq!(g.positive, "a cat on a sofa");
        assert_eq!(g.seed.as_deref(), Some("156680208700286"));
        assert_eq!((g.branch.as_deref(), g.branches.len()), (None, 0));
        // KSamplerAdvanced keeps its seed in noise_seed.
        graph["3"]["class_type"] = json!("KSamplerAdvanced");
        let seed = graph["3"]["inputs"]
            .as_object_mut()
            .unwrap()
            .remove("seed")
            .unwrap();
        graph["3"]["inputs"]["noise_seed"] = seed;
        let t = BTreeMap::from([("prompt".to_string(), graph.to_string())]);
        let g = from_texts_named(&t, Some("renamed")).unwrap();
        assert_eq!(g.seed.as_deref(), Some("156680208700286"));
    }
    use serde_json::json;

    fn png_with(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut put = |kind: &[u8; 4], data: &[u8]| {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            let mut crc = crc32fast::Hasher::new();
            crc.update(kind);
            crc.update(data);
            out.extend_from_slice(&crc.finalize().to_be_bytes());
        };
        put(b"IHDR", &[0; 13]);
        for (kind, data) in chunks {
            put(kind, data);
        }
        put(b"IDAT", &[1, 2, 3]);
        put(b"IEND", &[]);
        out
    }

    fn basic_graph() -> Value {
        json!({
            "3": {"class_type": "KSampler", "inputs": {
                "seed": 156680208700286u64, "steps": 20,
                "positive": ["6", 0], "negative": ["7", 0], "model": ["4", 0]}},
            "4": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": "x.safetensors"}},
            "6": {"class_type": "CLIPTextEncode", "inputs": {"text": "a cat on a sofa", "clip": ["4", 1]}},
            "7": {"class_type": "CLIPTextEncode", "inputs": {"text": "blurry, text", "clip": ["4", 1]}}
        })
    }

    #[test]
    fn reads_prompts_and_seed_from_a_comfyui_png_and_ignores_the_workflow() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ComfyUI_00001_.png");
        let mut prompt = b"prompt\0".to_vec();
        prompt.extend_from_slice(basic_graph().to_string().as_bytes());
        let mut workflow = b"workflow\0".to_vec();
        workflow.extend_from_slice(br#"{"nodes":[]}"#);
        std::fs::write(&path, png_with(&[(b"tEXt", prompt), (b"tEXt", workflow)])).unwrap();
        let g = read(&path).unwrap();
        assert_eq!(g.positive, "a cat on a sofa");
        assert_eq!(g.negative, "blurry, text");
        assert_eq!(g.seed.as_deref(), Some("156680208700286"));
        assert_eq!(
            g.clipboard(),
            "Positive prompt:\na cat on a sofa\n\nNegative prompt:\nblurry, text\n\nSeed: 156680208700286"
        );
    }

    #[test]
    fn compressed_itxt_and_parameters_text_are_read() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(
            b"red fox\nNegative prompt: ugly\nSteps: 30, Sampler: Euler, Seed: 42, Size: 512x512",
        )
        .unwrap();
        let mut body = b"parameters\0\x01\0\0\0".to_vec();
        body.extend_from_slice(&z.finish().unwrap());
        std::fs::write(&path, png_with(&[(b"iTXt", body)])).unwrap();
        let g = read(&path).unwrap();
        assert_eq!(
            (g.positive.as_str(), g.negative.as_str()),
            ("red fox", "ugly")
        );
        assert_eq!(g.seed.as_deref(), Some("42"));
    }

    #[test]
    fn follows_links_through_primitives_guiders_and_conditioning_nodes() {
        let graph = json!({
            "10": {"class_type": "PrimitiveString", "inputs": {"value": "portrait, soft light"}},
            "11": {"class_type": "CLIPTextEncode", "inputs": {"text": ["10", 0]}},
            "12": {"class_type": "FluxGuidance", "inputs": {"conditioning": ["11", 0], "guidance": 3.5}},
            "13": {"class_type": "CLIPTextEncode", "inputs": {"text": "lowres"}},
            "14": {"class_type": "ControlNetApplyAdvanced", "inputs": {"positive": ["12", 0], "negative": ["13", 0]}},
            "15": {"class_type": "CFGGuider", "inputs": {"positive": ["14", 0], "negative": ["14", 1]}},
            "16": {"class_type": "RandomNoise", "inputs": {"noise_seed": ["17", 0]}},
            "17": {"class_type": "Seed", "inputs": {"seed": 777}},
            "20": {"class_type": "SamplerCustomAdvanced", "inputs": {"noise": ["16", 0], "guider": ["15", 0]}}
        });
        let g = from_graph(&graph).unwrap();
        assert_eq!(g.positive, "portrait, soft light");
        assert_eq!(g.negative, "lowres");
        assert_eq!(g.seed.as_deref(), Some("777"));
    }

    #[test]
    fn prompts_in_loader_styler_and_wildcard_nodes_are_found() {
        // Efficient Loader: the prompts are plain fields of the loader.
        let efficient = json!({
            "4": {"class_type": "Efficient Loader", "inputs": {
                "ckpt_name": "x", "positive": "moss on old stones, macro", "negative": "blurry"}},
            "5": {"class_type": "KSampler (Efficient)", "inputs": {
                "seed": 42, "positive": ["4", 1], "negative": ["4", 2], "model": ["4", 0]}}
        });
        let g = from_graph(&efficient).unwrap();
        assert_eq!(
            (g.positive.as_str(), g.negative.as_str(), g.seed.as_deref()),
            ("moss on old stones, macro", "blurry", Some("42"))
        );
        // Prompt styler: string outputs 0 = positive, 1 = negative.
        let styler = json!({
            "1": {"class_type": "SDXLPromptStyler", "inputs": {
                "text_positive": "moss forest", "text_negative": "ugly", "style": "photo"}},
            "2": {"class_type": "CLIPTextEncode", "inputs": {"text": ["1", 0]}},
            "3": {"class_type": "CLIPTextEncode", "inputs": {"text": ["1", 1]}},
            "9": {"class_type": "KSampler", "inputs": {"seed": 7, "positive": ["2", 0], "negative": ["3", 0]}}
        });
        let g = from_graph(&styler).unwrap();
        assert_eq!(
            (g.positive.as_str(), g.negative.as_str()),
            ("moss forest", "ugly")
        );
        // Wildcards: the populated text, not the template; Flux zeroed negative.
        let wildcard = json!({
            "1": {"class_type": "ImpactWildcardEncode", "inputs": {
                "wildcard_text": "__plants__ on rocks", "populated_text": "moss on rocks"}},
            "2": {"class_type": "ConditioningZeroOut", "inputs": {"conditioning": ["1", 0]}},
            "3": {"class_type": "KSampler", "inputs": {"seed": 1, "positive": ["1", 0], "negative": ["2", 0]}}
        });
        let g = from_graph(&wildcard).unwrap();
        assert_eq!(
            (g.positive.as_str(), g.negative.as_str()),
            ("moss on rocks", "")
        );
    }

    #[test]
    fn unknown_prompt_nodes_are_read_from_the_fields_behind_each_side() {
        // A MOSS-Image style graph: the positive text sits in a field the
        // structured walk does not know, next to a system prompt.
        let moss = json!({
            "2": {"class_type": "MossImagePromptEnhancer", "inputs": {
                "instruction": "a quiet lake at dawn, mist",
                "system_prompt": "You are a helpful prompt writer.",
                "model": "moss-image.safetensors"}},
            "3": {"class_type": "MossImageEncode", "inputs": {"enhanced": ["2", 0], "clip": ["9", 0]}},
            "4": {"class_type": "CLIPTextEncode", "inputs": {"text": "lowres, watermark"}},
            "9": {"class_type": "CLIPLoader", "inputs": {"clip_name": "t5.safetensors"}},
            "10": {"class_type": "KSampler", "inputs": {"seed": 1234, "positive": ["3", 0], "negative": ["4", 0]}}
        });
        let g = from_graph(&moss).unwrap();
        assert_eq!(g.positive, "a quiet lake at dawn, mist");
        assert_eq!(g.negative, "lowres, watermark");
        assert_eq!(g.seed.as_deref(), Some("1234"));
        // No sampler at all: every prompt field, negative by name.
        let single = json!({
            "1": {"class_type": "MossImageGenerate", "inputs": {
                "prompt": "red fox in snow", "negative_prompt": "blurry", "seed": 9}}
        });
        let g = from_graph(&single).unwrap();
        assert_eq!(
            (g.positive.as_str(), g.negative.as_str(), g.seed.as_deref()),
            ("red fox in snow", "blurry", Some("9"))
        );
    }

    #[test]
    fn only_the_users_prompt_is_taken_not_a_system_prompt() {
        // Two string nodes feed an enhancer: titled "System Prompt" and
        // "User Prompt", both with a plain `text` field.
        let graph = json!({
            "1": {"class_type": "PrimitiveStringMultiline", "_meta": {"title": "System Prompt"},
                  "inputs": {"value": "You are an expert prompt writer. Expand the idea."}},
            "2": {"class_type": "PrimitiveStringMultiline", "_meta": {"title": "User Prompt"},
                  "inputs": {"value": "a mossy stone bridge in fog"}},
            "3": {"class_type": "MossImagePromptEnhancer", "inputs": {
                  "system": ["1", 0], "instruction": ["2", 0], "enhanced_text": "a mossy stone bridge in fog, cinematic, ultra detailed"}},
            "4": {"class_type": "MossImageEncode", "inputs": {"prompt": ["3", 0]}},
            "5": {"class_type": "CLIPTextEncode", "inputs": {"text": "lowres"}},
            "6": {"class_type": "KSampler", "inputs": {"seed": 3, "positive": ["4", 0], "negative": ["5", 0]}}
        });
        let g = from_graph(&graph).unwrap();
        assert_eq!(g.positive, "a mossy stone bridge in fog");
        assert_eq!(g.negative, "lowres");
        // Titles from the saved workflow when the API graph has none.
        let mut bare = graph.clone();
        for id in ["1", "2"] {
            bare[id].as_object_mut().unwrap().remove("_meta");
        }
        let texts = BTreeMap::from([
            ("prompt".to_string(), bare.to_string()),
            (
                "workflow".to_string(),
                json!({"nodes": [{"id": 1, "title": "System Prompt"}, {"id": 2, "title": "User Prompt"}]})
                    .to_string(),
            ),
        ]);
        assert_eq!(
            from_texts(&texts).unwrap().positive,
            "a mossy stone bridge in fog"
        );
        // Without any user label, ordinary positive text is still kept, but
        // a node titled as a system prompt is not.
        assert_eq!(words("UserPrompt"), ["user", "prompt"]);
        assert!(is_system_node("text", "System Instruction", "StringNode"));
        assert!(!is_system_node(
            "text",
            "User + System prompt",
            "StringNode"
        ));
    }

    #[test]
    fn exif_prompt_in_a_jpeg_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        let mut data = b"\xff\xd8\xff\xe1\0\x10Exif\0\0MM\0*Model\0prompt:".to_vec();
        data.extend_from_slice(basic_graph().to_string().as_bytes());
        data.extend_from_slice(b"\0\xff\xd9");
        std::fs::write(&path, data).unwrap();
        assert_eq!(read(&path).unwrap().negative, "blurry, text");
    }

    /// EXIF with texts in its first directory and a user comment.
    fn exif(little: bool, texts: &[(u16, &str)], comment: Option<&[u8]>) -> Vec<u8> {
        exif_of_kind(7, little, texts, comment)
    }
    fn exif_of_kind(
        kind: usize,
        little: bool,
        texts: &[(u16, &str)],
        comment: Option<&[u8]>,
    ) -> Vec<u8> {
        let short = |n: usize| match little {
            true => (n as u16).to_le_bytes(),
            false => (n as u16).to_be_bytes(),
        };
        let long = |n: usize| match little {
            true => (n as u32).to_le_bytes(),
            false => (n as u32).to_be_bytes(),
        };
        let count = texts.len() + 1;
        let second = 8 + 2 + count * 12 + 4;
        let mut data = second + 2 + 12 + 4;
        let mut out = if little {
            b"II*\0".to_vec()
        } else {
            b"MM\0*".to_vec()
        };
        out.extend(long(8));
        out.extend(short(count));
        let mut after = vec![];
        let mut field = |out: &mut Vec<u8>, tag: usize, kind: usize, bytes: &[u8]| {
            out.extend(short(tag));
            out.extend(short(kind));
            out.extend(long(bytes.len()));
            out.extend(long(data));
            data += bytes.len();
            after.extend_from_slice(bytes);
        };
        for (tag, text) in texts {
            field(&mut out, *tag as usize, 2, format!("{text}\0").as_bytes());
        }
        out.extend(short(0x8769));
        out.extend(short(4));
        out.extend(long(1));
        out.extend(long(second));
        out.extend(long(0));
        out.extend(short(1));
        field(
            &mut out,
            0x9286,
            kind,
            comment.unwrap_or(b"ASCII\0\0\0a comment"),
        );
        out.extend(long(0));
        out.extend(after);
        out
    }
    /// A real JPEG or WebP with the EXIF put in.
    fn image_with(ext: &str, side: u32, exif: &[u8]) -> Vec<u8> {
        let mut noise = 7u32;
        let image = image::RgbImage::from_fn(side, side, |_, _| {
            noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12345);
            image::Rgb([(noise >> 16) as u8, (noise >> 8) as u8, noise as u8])
        });
        let mut data = std::io::Cursor::new(vec![]);
        let format = image::ImageFormat::from_extension(ext).unwrap();
        image.write_to(&mut data, format).unwrap();
        let mut data = data.into_inner();
        if ext == "jpg" {
            let mut segment = b"\xff\xe1".to_vec();
            segment.extend(((exif.len() + 8) as u16).to_be_bytes());
            segment.extend(b"Exif\0\0");
            segment.extend(exif);
            data.splice(2..2, segment);
        } else {
            data.extend(b"EXIF");
            data.extend((exif.len() as u32).to_le_bytes());
            data.extend(exif);
            data.resize(data.len().next_multiple_of(2), 0);
            let len = (data.len() - 8) as u32;
            data[4..8].copy_from_slice(&len.to_le_bytes());
        }
        data
    }
    #[test]
    fn a_webps_prompt_is_found_after_megabytes_of_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.webp");
        let prompt = format!("prompt:{}", basic_graph());
        let exif = exif(
            false,
            &[(0x10f, r#"workflow:{"nodes":[]}"#), (0x110, &prompt)],
            None,
        );
        let data = image_with("webp", 1300, &exif);
        assert!(data.len() as u64 > MAX_SCAN + 100_000, "{}", data.len());
        std::fs::write(&path, data).unwrap();
        let found = read(&path).unwrap();
        assert_eq!(found.positive, "a cat on a sofa");
        assert_eq!(found.seed.as_deref(), Some("156680208700286"));
        assert!(!raw_metadata(&path).unwrap().contains("nodes"));
    }
    #[test]
    fn parameters_in_a_user_comment_are_read_in_every_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let text = "a crêpe, 猫 on a sofa\nNegative prompt: blurry\nSteps: 20, Seed: 42, Size: 1x1";
        let plain = "a fox\nSteps: 20, Seed: 43, Size: 1x1";
        let wide = |text: &str, little: bool| {
            let mut out = b"UNICODE\0".to_vec();
            for unit in text.encode_utf16() {
                out.extend(match little {
                    true => unit.to_le_bytes(),
                    false => unit.to_be_bytes(),
                });
            }
            out
        };
        for ext in ["jpg", "webp"] {
            for little in [false, true] {
                for (order, kind) in [(false, 7), (true, 7), (false, 1)] {
                    let path = dir.path().join(format!("a.{ext}"));
                    let exif = exif_of_kind(kind, little, &[], Some(&wide(text, order)));
                    std::fs::write(&path, image_with(ext, 8, &exif)).unwrap();
                    let found = read(&path).unwrap();
                    assert_eq!(found.positive, "a crêpe, 猫 on a sofa", "{little} {order}");
                    assert_eq!(found.negative, "blurry");
                    assert_eq!(found.seed.as_deref(), Some("42"));
                    // Still there once keywords and a mark are in the image.
                    let words = std::collections::BTreeSet::from(["sea".to_string()]);
                    crate::metadata::write(&path, &words).unwrap();
                    crate::metadata::write_mark(&path, Some(crate::ratings::Mark::Elite)).unwrap();
                    assert_eq!(read(&path), Some(found), "{ext}");
                }
            }
            // No negative prompt; plain letters.
            for set in [&b"ASCII\0\0\0"[..], &[0; 8], b"UNICODE\0"] {
                let path = dir.path().join(format!("b.{ext}"));
                let comment = [set, plain.as_bytes()].concat();
                std::fs::write(&path, image_with(ext, 8, &exif(true, &[], Some(&comment))))
                    .unwrap();
                let found = read(&path).unwrap();
                assert_eq!(
                    (found.positive.as_str(), found.seed.as_deref()),
                    ("a fox", Some("43"))
                );
            }
            // A camera's comment is no prompt.
            let path = dir.path().join(format!("c.{ext}"));
            std::fs::write(
                &path,
                image_with(ext, 8, &exif(true, &[(0x110, "Camera: X")], None)),
            )
            .unwrap();
            assert_eq!(read(&path), None);
        }
    }

    #[test]
    fn damaged_exif_is_read_without_harm() {
        use rand::SeedableRng;
        let prompt = format!("prompt:{}", basic_graph());
        let comment = b"UNICODE\0a\0:\0\n\0S\0t\0e\0p\0s\0:\0";
        let whole = [true, false].map(|little| exif(little, &[(0x110, &prompt)], Some(comment)));
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        let mut found = 0;
        for n in 0..20_000 {
            let mut data = whole[n % 2].clone();
            crate::fuzz::damage(&mut data, &mut rng);
            let mut texts = BTreeMap::new();
            exif_texts(&data, &mut texts);
            found += usize::from(!texts.is_empty());
        }
        assert!(found > 1000, "{found}");
    }

    /// Pillow keeps a PNG text in Latin-1 when its letters allow it.
    #[test]
    fn a_text_in_latin_1_keeps_its_letters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        let text = "a café in Nîmes, 5°\nNegative prompt: naïve\nSteps: 20, Seed: 7";
        let latin: Vec<u8> = text.chars().map(|c| u32::from(c) as u8).collect();
        let packed = |text: &[u8]| {
            use std::io::Write;
            let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
            z.write_all(text).unwrap();
            [b"parameters\0\0".to_vec(), z.finish().unwrap()].concat()
        };
        for (kind, body) in [
            (b"tEXt", [b"parameters\0", &latin[..]].concat()),
            (b"tEXt", [b"parameters\0", text.as_bytes()].concat()),
            (b"zTXt", packed(&latin)),
            (b"zTXt", packed(text.as_bytes())),
        ] {
            std::fs::write(&path, png_with(&[(kind, body)])).unwrap();
            let found = read(&path).unwrap();
            assert_eq!(found.positive, "a café in Nîmes, 5°");
            assert_eq!(found.negative, "naïve");
            assert_eq!(found.seed.as_deref(), Some("7"));
        }
    }
    #[test]
    fn parameters_kept_as_json_give_their_prompts() {
        let of = |text: &str| from_texts(&BTreeMap::from([("parameters".into(), text.into())]));
        let fooocus =
            r#"{"base_model": "x", "negative_prompt": "blurry", "prompt": "a fox", "seed": "123"}"#;
        let swarm = r#"{"sui_image_params": {"prompt": "a fox", "negativeprompt": "blurry", "seed": 123, "steps": 20}, "sui_extra_data": {}}"#;
        for text in [fooocus, swarm] {
            let found = of(text).unwrap();
            assert_eq!((&*found.positive, &*found.negative), ("a fox", "blurry"));
            assert_eq!(found.seed.as_deref(), Some("123"));
        }
        // A prompt that begins with a choice is no JSON.
        let found = of("{red|blue} fox\nNegative prompt: {a}\nSteps: 2, Seed: 5").unwrap();
        assert_eq!(
            (&*found.positive, &*found.negative),
            ("{red|blue} fox", "{a}")
        );
    }
    /// Nodes that lead to each other in many ways are gone through once in a
    /// while, not for ever.
    #[test]
    fn tangled_nodes_do_not_take_long() {
        let time = |graph: Value| {
            let start = std::time::Instant::now();
            let found = from_graph(&graph);
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
            found
        };
        let mut nodes = Map::new();
        let node = |class: &str, inputs: Value| json!({"class_type": class, "inputs": inputs});
        nodes.insert(
            "s".into(),
            node(
                "KSampler",
                json!({"seed": 3, "positive": ["c40", 0], "negative": ["l1", 0]}),
            ),
        );
        nodes.insert(
            "c0".into(),
            node("CLIPTextEncode", json!({"text": ["t12", 0]})),
        );
        for n in 1..=40 {
            let from = json!([format!("c{}", n - 1), 0]);
            let inputs =
                json!({"conditioning_1": from, "conditioning_2": from, "conditioning_3": from});
            nodes.insert(format!("c{n}"), node("ConditioningCombine", inputs));
        }
        nodes.insert("t0".into(), node("String", json!({"string": "a fox"})));
        for n in 1..=12 {
            let from = json!([format!("t{}", n - 1), 0]);
            let mut inputs = Map::new();
            for key in ["text_a", "text_b", "text_c", "text_d", "text_e", "text_f"] {
                inputs.insert(key.into(), from.clone());
            }
            nodes.insert(format!("t{n}"), node("Join", inputs.into()));
        }
        // Round and round.
        for (a, b) in [("l1", "l2"), ("l2", "l1")] {
            let mut inputs = Map::new();
            for key in TEXT_KEYS.iter().chain(&PROMPT_FIELDS) {
                inputs.insert((*key).into(), json!([b, 0]));
            }
            nodes.insert(a.into(), node("Encode", inputs.into()));
        }
        time(nodes.clone().into());
        // One sampler after another.
        let mut nodes = Map::new();
        for n in 0..3000 {
            let inputs = json!({"seed": n, "positive": [format!("{}", n + 1), 0], "latent_image": [format!("{}", n + 1), 0]});
            nodes.insert(n.to_string(), node("KSampler", inputs));
        }
        let save = json!({"filename_prefix": "x", "images": ["0", 0]});
        nodes.insert("save".into(), node("SaveImage", save));
        time(nodes.into());
    }
    /// A photo without a prompt is looked through quickly (its menu opens
    /// after that).
    #[test]
    fn a_photo_without_a_prompt_is_looked_through_quickly() {
        use rand::{RngCore, SeedableRng};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        let mut data = vec![0u8; 8 << 20];
        rand::rngs::StdRng::seed_from_u64(1).fill_bytes(&mut data);
        data[..4].copy_from_slice(&[0xff, 0xd8, 0xff, 0xda]);
        std::fs::write(&path, data).unwrap();
        let start = std::time::Instant::now();
        assert_eq!(read(&path), None);
        println!("looked through in {:?}", start.elapsed());
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
    }

    #[test]
    fn images_without_generation_data_give_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain.png");
        std::fs::write(&path, png_with(&[])).unwrap();
        assert_eq!(read(&path), None);
        assert_eq!(from_graph(&json!({"1": {"inputs": {"x": 1}}})), None);
    }
}
