//! Lossless metadata editing: image payload bytes are never re-encoded.
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
use xmltree::{Element, XMLNode};
const XMP_KEY: &str = "XML:com.adobe.xmp";
const JPEG_XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The longest keyword a JPEG image takes (IPTC's limit), in UTF-8 bytes.
pub const JPEG_TAG_BYTES: usize = 64;
pub fn sidecar(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".xmp");
    name.into()
}
fn is_element(e: &Element, name: &str) -> bool {
    e.name == name || e.name.rsplit(':').next() == Some(name)
}
fn extract(e: &Element, tags: &mut BTreeSet<String>, subject: bool) {
    let in_subject = subject || is_element(e, "subject");
    if in_subject && is_element(e, "li") {
        if let Some(text) = e.get_text() {
            let t = text.trim();
            if !t.is_empty() {
                tags.insert(t.into());
            }
        }
    }
    for n in &e.children {
        if let XMLNode::Element(child) = n {
            extract(child, tags, in_subject);
        }
    }
}
/// What an image says of itself: its keywords and its rating (`xmp:Rating`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub tags: BTreeSet<String>,
    pub rating: Option<i8>,
}
impl From<BTreeSet<String>> for Found {
    fn from(tags: BTreeSet<String>) -> Self {
        Self { tags, rating: None }
    }
}
/// What a save changes; the rest of the metadata stays as it is.
#[derive(Clone, Copy, Default)]
struct Edit<'a> {
    tags: Option<&'a BTreeSet<String>>,
    rating: Option<i8>,
}
impl<'a> Edit<'a> {
    fn tags(tags: &'a BTreeSet<String>) -> Self {
        Self {
            tags: Some(tags),
            rating: None,
        }
    }
}
const XMP_NS: &[u8] = b"http://ns.adobe.com/xap/1.0/";
/// (And a version.) Its Rating is a percentage, written by Windows Explorer.
const MICROSOFT_NS: &[u8] = b"http://ns.microsoft.com/photo/";
/// The packet's `xmp:Rating` (other ratings, such as Microsoft's percentage,
/// are something else).
fn rating_of(xmp: &[u8]) -> Option<i8> {
    rating_in(xmp, |ns| ns == XMP_NS)
}
/// The Rating of a namespace, an attribute or an element of its own.
fn rating_in(xmp: &[u8], wanted: fn(&[u8]) -> bool) -> Option<i8> {
    use quick_xml::{events::Event, name::ResolveResult, NsReader};
    // Most images have none: nothing more to parse.
    if !xmp.windows(6).any(|w| w == b"Rating") {
        return None;
    }
    fn number(text: &[u8]) -> Option<i8> {
        let value: f32 = std::str::from_utf8(text).ok()?.trim().parse().ok()?;
        value
            .is_finite()
            .then(|| value.round().clamp(-1., 127.) as i8)
    }
    let mut reader = NsReader::from_reader(xmp);
    let mut inside = false;
    loop {
        let (ns, event) = reader.read_resolved_event().ok()?;
        let own = matches!(&ns, ResolveResult::Bound(n) if wanted(n.as_ref()));
        let start = matches!(event, Event::Start(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                for attribute in e.attributes().flatten() {
                    let (ns, name) = reader.resolver().resolve_attribute(attribute.key);
                    if matches!(ns, ResolveResult::Bound(n) if wanted(n.as_ref()))
                        && name.as_ref() == b"Rating"
                    {
                        return number(&attribute.value);
                    }
                }
                inside = start && own && e.local_name().as_ref() == b"Rating";
            }
            Event::Text(text) if inside => return number(&text),
            Event::End(_) => inside = false,
            Event::Eof => return None,
            _ => {}
        }
    }
}
fn merge_xmp(old: Option<&[u8]>, edit: Edit) -> Result<Vec<u8>> {
    use quick_xml::{
        events::{BytesEnd, BytesStart, BytesText, Event},
        name::ResolveResult,
        NsReader, Writer,
    };
    // In its wrapper, by which some programs look for it.
    let base = "<?xpacket begin='\u{feff}' id='W5M0MpCehiHzreSzNTczkc9d'?><x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='' xmlns:dc='http://purl.org/dc/elements/1.1/'/></rdf:RDF></x:xmpmeta><?xpacket end='w'?>".as_bytes();
    // An empty keyword file has nothing to keep.
    let input = old.filter(|o| !o.trim_ascii().is_empty()).unwrap_or(base);
    Element::parse(input).context("Existing XMP is malformed; no changes were made")?;
    let mut reader = NsReader::from_reader(input);
    let mut writer = Writer::new(Vec::new());
    let mut skip = 0usize;
    let mut inserted = false;
    fn subject(writer: &mut Writer<Vec<u8>>, tags: &BTreeSet<String>) -> Result<()> {
        let mut start = BytesStart::new("dc:subject");
        start.push_attribute(("xmlns:dc", "http://purl.org/dc/elements/1.1/"));
        start.push_attribute(("xmlns:rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"));
        writer.write_event(Event::Start(start))?;
        writer.write_event(Event::Start(BytesStart::new("rdf:Bag")))?;
        for tag in tags {
            writer.write_event(Event::Start(BytesStart::new("rdf:li")))?;
            writer.write_event(Event::Text(BytesText::new(tag)))?;
            writer.write_event(Event::End(BytesEnd::new("rdf:li")))?;
        }
        writer.write_event(Event::End(BytesEnd::new("rdf:Bag")))?;
        writer.write_event(Event::End(BytesEnd::new("dc:subject")))?;
        Ok(())
    }
    fn added(writer: &mut Writer<Vec<u8>>, edit: Edit) -> Result<()> {
        // (An empty list is not what other programs expect.)
        if let Some(tags) = edit.tags.filter(|tags| !tags.is_empty()) {
            subject(writer, tags)?;
        }
        if let Some(rating) = edit.rating {
            let mut start = BytesStart::new("xmp:Rating");
            start.push_attribute(("xmlns:xmp", "http://ns.adobe.com/xap/1.0/"));
            writer.write_event(Event::Start(start))?;
            writer.write_event(Event::Text(BytesText::new(&rating.to_string())))?;
            writer.write_event(Event::End(BytesEnd::new("xmp:Rating")))?;
        }
        Ok(())
    }
    // For a packet that describes nothing yet.
    fn description(writer: &mut Writer<Vec<u8>>, edit: Edit) -> Result<()> {
        let mut start = BytesStart::new("rdf:Description");
        start.push_attribute(("xmlns:rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"));
        start.push_attribute(("rdf:about", ""));
        writer.write_event(Event::Start(start))?;
        added(writer, edit)?;
        writer.write_event(Event::End(BytesEnd::new("rdf:Description")))?;
        Ok(())
    }
    loop {
        let (ns, event) = reader.read_resolved_event()?;
        let xmp = matches!(&ns,ResolveResult::Bound(n) if n.as_ref()==XMP_NS);
        let microsoft =
            matches!(&ns,ResolveResult::Bound(n) if n.as_ref().starts_with(MICROSOFT_NS));
        let dc = matches!(&ns,ResolveResult::Bound(n) if n.as_ref()==b"http://purl.org/dc/elements/1.1/");
        let rdf = matches!(&ns,ResolveResult::Bound(n) if n.as_ref()==b"http://www.w3.org/1999/02/22-rdf-syntax-ns#");
        if skip > 0 {
            match event {
                Event::Start(_) => skip += 1,
                Event::End(_) => skip -= 1,
                Event::Eof => bail!("Incomplete XMP"),
                _ => {}
            }
            continue;
        }
        // Written anew at the first Description: a rating given as an
        // attribute (as most programs do) goes.
        let unrated = |e: BytesStart<'static>| -> Result<BytesStart<'static>> {
            let rating_in = |key, own: fn(&[u8]) -> bool| {
                let (ns, name) = reader.resolver().resolve_attribute(key);
                matches!(ns, ResolveResult::Bound(n) if own(n.as_ref()))
                    && name.as_ref() == b"Rating"
            };
            let rated = |key| rating_in(key, |ns| ns == XMP_NS);
            let percent = |key| rating_in(key, |ns| ns.starts_with(MICROSOFT_NS));
            let Some(rating) = edit
                .rating
                .filter(|_| (e.attributes().flatten()).any(|a| rated(a.key) || percent(a.key)))
            else {
                return Ok(e);
            };
            let mut kept = BytesStart::new(std::str::from_utf8(e.name().as_ref())?.to_owned());
            for attribute in e.attributes() {
                let mut attribute = attribute?;
                if percent(attribute.key) {
                    let value = crate::xpkeywords::percent(rating).to_string();
                    attribute.value = value.into_bytes().into();
                }
                if !rated(attribute.key) {
                    kept.push_attribute(attribute);
                }
            }
            Ok(kept)
        };
        let (tags, rating) = (edit.tags.is_some(), edit.rating.is_some());
        let replaced = |name: &[u8]| {
            (tags && dc && name == b"subject") || (rating && xmp && name == b"Rating")
        };
        match event {
            Event::Start(e) if replaced(e.local_name().as_ref()) => skip = 1,
            // The same rating for Windows Explorer, which wrote one here.
            Event::Start(e) if rating && microsoft && e.local_name().as_ref() == b"Rating" => {
                let value = crate::xpkeywords::percent(edit.rating.unwrap_or(0)).to_string();
                let end = e.to_end().into_owned();
                writer.write_event(Event::Start(e.borrow()))?;
                writer.write_event(Event::Text(BytesText::new(&value)))?;
                writer.write_event(Event::End(end))?;
                skip = 1;
            }
            Event::Empty(e) if replaced(e.local_name().as_ref()) => {}
            Event::Start(e) if !inserted && rdf && e.local_name().as_ref() == b"Description" => {
                let e = unrated(e.into_owned())?;
                writer.write_event(Event::Start(e))?;
                added(&mut writer, edit)?;
                inserted = true;
            }
            Event::Empty(e) if !inserted && rdf && e.local_name().as_ref() == b"Description" => {
                let end = e.to_end().into_owned();
                let e = unrated(e.into_owned())?;
                writer.write_event(Event::Start(e))?;
                added(&mut writer, edit)?;
                writer.write_event(Event::End(end))?;
                inserted = true;
            }
            Event::Start(e) => {
                let e = unrated(e.into_owned())?;
                writer.write_event(Event::Start(e))?;
            }
            Event::Empty(e) if !inserted && rdf && e.local_name().as_ref() == b"RDF" => {
                let end = e.to_end().into_owned();
                writer.write_event(Event::Start(e.borrow()))?;
                description(&mut writer, edit)?;
                writer.write_event(Event::End(end))?;
                inserted = true;
            }
            Event::End(e) if !inserted && rdf && e.local_name().as_ref() == b"RDF" => {
                description(&mut writer, edit)?;
                writer.write_event(Event::End(e))?;
                inserted = true;
            }
            Event::Empty(e) => {
                let e = unrated(e.into_owned())?;
                writer.write_event(Event::Empty(e))?;
            }
            Event::Eof => break,
            other => writer.write_event(other)?,
        }
    }
    ensure!(inserted, "XMP has no RDF Description; original preserved");
    Ok(writer.into_inner())
}

// Keep existing reconciliation hints current without adding a new XMP property.
// Namespace resolution matters: unrelated properties with this local name survive.
fn sync_iptc_digest(input: &[u8], digest: Option<&str>) -> Result<Vec<u8>> {
    use quick_xml::{
        events::{BytesStart, BytesText, Event},
        name::ResolveResult,
        NsReader, Writer,
    };
    let Some(digest) = digest else {
        return Ok(input.to_vec());
    };
    let digest = digest.to_ascii_uppercase();
    let mut reader = NsReader::from_reader(input);
    let mut writer = Writer::new(Vec::new());
    let mut skip = 0usize;
    loop {
        let (namespace, event) = reader.read_resolved_event()?;
        let photoshop = matches!(&namespace, ResolveResult::Bound(n) if n.as_ref() == b"http://ns.adobe.com/photoshop/1.0/");
        if skip > 0 {
            match event {
                Event::Start(_) | Event::Empty(_) => {
                    bail!("Structured XMP IPTC digest is unsupported; original preserved")
                }
                Event::End(_) => skip -= 1,
                Event::Eof => bail!("Incomplete XMP digest property"),
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(event, Event::Empty(_));
                let property = photoshop && e.local_name().as_ref() == b"LegacyIPTCDigest";
                let mut changed =
                    BytesStart::new(std::str::from_utf8(e.name().as_ref())?.to_owned());
                for attribute in e.attributes() {
                    let attribute = attribute?;
                    if property {
                        ensure!(
                            attribute.key.as_ref() == b"xmlns"
                                || attribute.key.as_ref().starts_with(b"xmlns:"),
                            "Qualified XMP IPTC digest is unsupported; original preserved"
                        );
                    }
                    let (namespace, name) = reader.resolver().resolve_attribute(attribute.key);
                    if matches!(namespace, ResolveResult::Bound(n) if n.as_ref() == b"http://ns.adobe.com/photoshop/1.0/")
                        && name.as_ref() == b"LegacyIPTCDigest"
                    {
                        changed.push_attribute((attribute.key.as_ref(), digest.as_bytes()));
                    } else {
                        changed.push_attribute(attribute);
                    }
                }
                if property {
                    writer.write_event(Event::Start(changed.clone()))?;
                    writer.write_event(Event::Text(BytesText::new(&digest)))?;
                    writer.write_event(Event::End(changed.to_end()))?;
                    if !empty {
                        skip = 1;
                    }
                } else if empty {
                    writer.write_event(Event::Empty(changed))?;
                } else {
                    writer.write_event(Event::Start(changed))?;
                }
            }
            Event::Eof => break,
            other => writer.write_event(other)?,
        }
    }
    Ok(writer.into_inner())
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = crc32fast::Hasher::new();
    crc.update(kind);
    crc.update(data);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
}
fn png_parts(data: &[u8]) -> Result<Vec<(&[u8], &[u8])>> {
    ensure!(data.starts_with(PNG_SIG), "Invalid PNG signature");
    let mut i = 8;
    let mut parts = vec![];
    let mut ended = false;
    while i + 12 <= data.len() {
        let len = u32::from_be_bytes(data[i..i + 4].try_into()?) as usize;
        let end = i.checked_add(len + 12).context("PNG chunk overflow")?;
        ensure!(end <= data.len(), "Truncated PNG chunk");
        let kind = &data[i + 4..i + 8];
        let body = &data[i + 8..i + 8 + len];
        let mut crc = crc32fast::Hasher::new();
        crc.update(kind);
        crc.update(body);
        ensure!(
            crc.finalize() == u32::from_be_bytes(data[end - 4..end].try_into()?),
            "PNG CRC mismatch"
        );
        parts.push((kind, body));
        i = end;
        if kind == b"IEND" {
            ended = true;
            break;
        }
    }
    ensure!(
        ended && i == data.len(),
        "This PNG is cut short or has something after its end, so its keywords are left alone. Saving it again in an image editor usually fixes that"
    );
    Ok(parts)
}
fn png_xmp<'a>(parts: &[(&[u8], &'a [u8])]) -> Result<Option<&'a [u8]>> {
    for (kind, body) in parts {
        if *kind == b"iTXt" {
            if let Some(z) = body.iter().position(|b| *b == 0) {
                if &body[..z] == XMP_KEY.as_bytes() {
                    ensure!(
                        body.get(z + 1) == Some(&0),
                        "Compressed XMP is not supported; original preserved"
                    );
                    let rest = body.get(z + 3..).context("Malformed iTXt")?;
                    let lang = rest
                        .iter()
                        .position(|b| *b == 0)
                        .context("Malformed iTXt language")?;
                    let rest = &rest[lang + 1..];
                    let translated = rest
                        .iter()
                        .position(|b| *b == 0)
                        .context("Malformed iTXt label")?;
                    return Ok(Some(&rest[translated + 1..]));
                }
            }
        }
    }
    Ok(None)
}
struct JpegSegment<'a> {
    marker: u8,
    raw: &'a [u8],
    body: &'a [u8],
}
fn jpeg_parts(data: &[u8]) -> Result<(Vec<JpegSegment<'_>>, &[u8])> {
    ensure!(data.starts_with(b"\xff\xd8"), "Invalid JPEG");
    let mut i = 2;
    let mut parts = vec![];
    loop {
        let start = i;
        ensure!(data.get(i) == Some(&0xff), "Invalid JPEG marker");
        while data.get(i) == Some(&0xff) {
            i += 1;
        }
        let marker = *data.get(i).context("Truncated JPEG marker")?;
        i += 1;
        if marker == 0xda || marker == 0xd9 {
            return Ok((parts, &data[start..]));
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            parts.push(JpegSegment {
                marker,
                raw: &data[start..i],
                body: &[],
            });
            continue;
        }
        ensure!(marker != 0 && marker != 0xd8, "Invalid JPEG marker");
        let len = u16::from_be_bytes(
            data.get(i..i + 2)
                .context("Truncated JPEG length")?
                .try_into()?,
        ) as usize;
        ensure!(len >= 2 && i + len <= data.len(), "Invalid JPEG segment");
        parts.push(JpegSegment {
            marker,
            raw: &data[start..i + len],
            body: &data[i + 2..i + len],
        });
        i += len;
    }
}
const MPF: &[u8] = b"MPF\0";
/// Phones and cameras keep other pictures after the main one (the light of an
/// HDR photo, a preview) and tell in an MPF segment how far from it they are.
/// `new` is `old` with other metadata before the picture: they are told anew.
/// Those told wrong in `old` (as versions before 0.1.186 left them) are found.
fn tell_other_pictures(old: &[u8], new: &mut [u8]) -> Result<()> {
    let places = |data: &[u8]| -> Result<Vec<std::ops::Range<usize>>> {
        let (parts, _) = jpeg_parts(data)?;
        let parts = parts.iter();
        Ok(parts
            .filter(|p| p.marker == 0xe2 && p.body.starts_with(MPF))
            .map(|p| {
                let start = p.body.as_ptr() as usize - data.as_ptr() as usize;
                start + MPF.len()..start + p.body.len()
            })
            .collect())
    };
    for (was, is) in places(old)?.into_iter().zip(places(new)?) {
        let Some((little, entries)) = mpf_entries(&old[was.clone()]) else {
            continue;
        };
        let number = |at: usize| {
            let bytes = old[was.start + at..][..4].try_into().unwrap();
            if little {
                u32::from_le_bytes(bytes)
            } else {
                u32::from_be_bytes(bytes)
            }
        };
        // The main picture is at 0.
        let others: Vec<usize> = (entries.iter())
            .map(|e| number(e + 8) as usize)
            .filter(|o| *o != 0)
            .collect();
        let Some(last) = others.iter().max() else {
            continue;
        };
        let late = (0..old.len().saturating_sub(was.start + last))
            .find(|late| {
                (others.iter()).all(|o| old[was.start + o + late..].starts_with(b"\xff\xd8\xff"))
            })
            .unwrap_or(0);
        // What follows the metadata is as far from the end as it was.
        let grown = late as i64 + new.len() as i64 - old.len() as i64;
        let nearer = is.start as i64 - was.start as i64;
        for e in entries {
            let (at, by) = match number(e + 8) {
                0 => (e + 4, grown),
                _ => (e + 8, grown - nearer),
            };
            let value = u32::try_from(i64::from(number(at)) + by)?;
            let bytes = if little {
                value.to_le_bytes()
            } else {
                value.to_be_bytes()
            };
            new[is.start + at..][..4].copy_from_slice(&bytes);
        }
    }
    Ok(())
}
/// Where the entries (of 16 bytes) of an MPF segment's pictures begin, and
/// whether its numbers are little-endian.
fn mpf_entries(tiff: &[u8]) -> Option<(bool, Vec<usize>)> {
    let little = tiff.starts_with(b"II*\0");
    if !little && !tiff.starts_with(b"MM\0*") {
        return None;
    }
    let number = |at: usize, length: usize| {
        let bytes = tiff.get(at..at.checked_add(length)?)?;
        let add = |sum: usize, b: &u8| sum << 8 | usize::from(*b);
        Some(if little {
            bytes.iter().rev().fold(0, add)
        } else {
            bytes.iter().fold(0, add)
        })
    };
    let start = number(4, 4)?;
    let mut fields = (0..number(start, 2)?).map(|n| start + 2 + n * 12);
    let field = fields.find(|at| number(*at, 2) == Some(0xb002))?;
    let (length, first) = (number(field + 4, 4)?, number(field + 8, 4)?);
    tiff.get(first..first.checked_add(length)?)?;
    Some((little, (0..length / 16).map(|n| first + n * 16).collect()))
}
fn jpeg_app1(out: &mut Vec<u8>, body: &[u8]) -> Result<()> {
    jpeg_app(out, 0xe1, body)
}
fn jpeg_app(out: &mut Vec<u8>, marker: u8, body: &[u8]) -> Result<()> {
    ensure!(
        body.len() <= 65533,
        "Keywords exceed JPEG metadata capacity"
    );
    out.extend_from_slice(&[0xff, marker]);
    out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(body);
    Ok(())
}
fn webp_xmp(data: &[u8]) -> Result<Option<&[u8]>> {
    ensure!(
        data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP",
        "Invalid WebP"
    );
    let mut i = 12;
    while i + 8 <= data.len() {
        let len = u32::from_le_bytes(data[i + 4..i + 8].try_into()?) as usize;
        ensure!(i + 8 + len <= data.len(), "Truncated WebP");
        if &data[i..i + 4] == b"XMP " {
            return Ok(Some(&data[i + 8..i + 8 + len]));
        }
        i += 8 + len + (len % 2);
    }
    Ok(None)
}
// Keyword indexing must never read or CRC-check compressed image payloads.
// The full validation path in write() is intentionally separate.
const MAX_XMP_BYTES: u64 = 4 * 1024 * 1024;
fn stream_len(reader: &mut (impl std::io::Read + std::io::Seek)) -> Result<u64> {
    use std::io::SeekFrom;
    let end = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(0))?;
    Ok(end)
}
fn bounded_xmp(reader: &mut impl std::io::Read, length: u64) -> Result<Vec<u8>> {
    ensure!(
        length <= MAX_XMP_BYTES,
        "XMP exceeds the 4 MiB indexing limit"
    );
    let mut bytes = vec![0; length as usize];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn side_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::File::open(path) {
        Ok(mut file) => {
            let length = file.metadata()?.len();
            Ok(Some(bounded_xmp(&mut file, length)?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn png_stream(reader: &mut (impl std::io::Read + std::io::Seek)) -> Result<Option<Vec<u8>>> {
    use std::io::SeekFrom;
    let end = stream_len(reader)?;
    let mut signature = [0; 8];
    reader.read_exact(&mut signature)?;
    ensure!(signature == PNG_SIG, "Invalid PNG signature");
    loop {
        let start = reader.stream_position()?;
        ensure!(start + 12 <= end, "Incomplete PNG");
        let mut header = [0; 8];
        reader.read_exact(&mut header)?;
        let length = u32::from_be_bytes(header[..4].try_into()?) as u64;
        let next = start
            .checked_add(12 + length)
            .context("PNG chunk overflow")?;
        ensure!(next <= end, "Truncated PNG chunk");
        let kind = &header[4..];
        if kind == b"iTXt" && length > XMP_KEY.len() as u64 {
            let mut prefix = vec![0; XMP_KEY.len() + 1];
            reader.read_exact(&mut prefix)?;
            if prefix[..XMP_KEY.len()] == *XMP_KEY.as_bytes() && prefix[XMP_KEY.len()] == 0 {
                let rest = bounded_xmp(reader, length - prefix.len() as u64)?;
                let mut body = prefix;
                body.extend(rest);
                let mut crc_bytes = [0; 4];
                reader.read_exact(&mut crc_bytes)?;
                let mut crc = crc32fast::Hasher::new();
                crc.update(kind);
                crc.update(&body);
                ensure!(
                    crc.finalize() == u32::from_be_bytes(crc_bytes),
                    "PNG XMP CRC mismatch"
                );
                return Ok(png_xmp(&[(b"iTXt".as_slice(), body.as_slice())])?.map(Vec::from));
            }
        }
        if kind == b"IEND" {
            ensure!(length == 0, "Invalid PNG end chunk");
            return Ok(None);
        }
        reader.seek(SeekFrom::Start(next))?;
    }
}
/// Why a JPEG with two blocks of `kind` has no readable keywords, and what helps.
pub fn twice(kind: &str) -> String {
    format!("This JPEG has two {kind} blocks, so its keywords are left alone: which ones are right is not known. Saving it again in an image editor usually fixes that")
}
fn jpeg_stream(
    reader: &mut (impl std::io::Read + std::io::Seek),
) -> Result<(Option<Vec<u8>>, BTreeSet<String>)> {
    use std::io::SeekFrom;
    let end = stream_len(reader)?;
    let mut signature = [0; 2];
    reader.read_exact(&mut signature)?;
    ensure!(signature == [0xff, 0xd8], "Invalid JPEG signature");
    let mut xmp = None;
    let mut tags = BTreeSet::new();
    let mut exif_seen = false;
    let mut photoshop = vec![];
    let mut metadata_bytes = 0;
    loop {
        let mut marker = [0; 2];
        reader.read_exact(&mut marker)?;
        ensure!(marker[0] == 0xff, "Invalid JPEG marker");
        while marker[1] == 0xff {
            reader.read_exact(&mut marker[1..])?;
        }
        if marker[1] == 0xda || marker[1] == 0xd9 {
            let photoshop: Vec<&[u8]> = photoshop.iter().map(Vec::as_slice).collect();
            tags.extend(crate::iptc::read(&photoshop)?.into_iter().flatten());
            return Ok((xmp, tags));
        }
        if marker[1] == 0x01 || (0xd0..=0xd7).contains(&marker[1]) {
            continue;
        }
        let mut length_bytes = [0; 2];
        reader.read_exact(&mut length_bytes)?;
        let length = u16::from_be_bytes(length_bytes) as u64;
        ensure!(length >= 2, "Invalid JPEG segment length");
        let start = reader.stream_position()?;
        let next = start + length - 2;
        ensure!(next <= end, "Truncated JPEG segment");
        if matches!(marker[1], 0xe1 | 0xed) {
            metadata_bytes += length - 2;
            ensure!(
                metadata_bytes <= MAX_XMP_BYTES,
                "JPEG metadata exceeds the 4 MiB indexing limit"
            );
            let body = bounded_xmp(reader, length - 2)?;
            if marker[1] == 0xed {
                if body.starts_with(crate::iptc::PHOTOSHOP) {
                    photoshop.push(body);
                }
            } else if body.starts_with(JPEG_XMP) {
                ensure!(xmp.is_none(), "{}", twice("XMP"));
                xmp = Some(body[JPEG_XMP.len()..].to_vec());
            } else if body.starts_with(crate::xpkeywords::EXIF) {
                ensure!(!exif_seen, "{}", twice("EXIF"));
                exif_seen = true;
                tags.extend(crate::xpkeywords::read(&body)?);
            }
        }
        reader.seek(SeekFrom::Start(next))?;
    }
}
fn webp_stream(reader: &mut (impl std::io::Read + std::io::Seek)) -> Result<Option<Vec<u8>>> {
    use std::io::SeekFrom;
    let file_end = stream_len(reader)?;
    let mut header = [0; 12];
    reader.read_exact(&mut header)?;
    ensure!(
        &header[..4] == b"RIFF" && &header[8..] == b"WEBP",
        "Invalid WebP signature"
    );
    let end = 8 + u32::from_le_bytes(header[4..8].try_into()?) as u64;
    ensure!(end >= 12 && end <= file_end, "Truncated WebP");
    while reader.stream_position()? + 8 <= end {
        let mut chunk = [0; 8];
        reader.read_exact(&mut chunk)?;
        let length = u32::from_le_bytes(chunk[4..].try_into()?) as u64;
        let next = reader.stream_position()? + length + length % 2;
        ensure!(next <= end, "Truncated WebP chunk");
        if &chunk[..4] == b"XMP " {
            return Ok(Some(bounded_xmp(reader, length)?));
        }
        reader.seek(SeekFrom::Start(next))?;
    }
    Ok(None)
}
pub fn read(path: &Path) -> Result<BTreeSet<String>> {
    Ok(read_all(path)?.tags)
}
/// The image's keywords and rating: its `.xmp` file's, if it has one.
pub fn read_all(path: &Path) -> Result<Found> {
    let side = side_bytes(&sidecar(path))?;
    found_in(&extension(path), side, || Ok(fs::File::open(path)?))
}
/// What an image of the type `ext` says, `side` being its `.xmp` file.
fn found_in<R: std::io::Read + std::io::Seek>(
    ext: &str,
    side: Option<Vec<u8>>,
    open: impl FnOnce() -> Result<R>,
) -> Result<Found> {
    use std::io::Read;
    let mut found = Found::default();
    let xmp = match side.filter(|side| !side.is_empty()) {
        Some(side) => Some(side),
        // Formats using sidecars need no access to image pixels at all.
        None if !embeds(ext) => None,
        None => {
            let mut file = open()?;
            let mut head = Vec::with_capacity(HEAD as usize);
            file.by_ref().take(HEAD).read_to_end(&mut head)?;
            ensure!(!head.is_empty(), EMPTY);
            file.rewind()?;
            match kind(ext, &head) {
                "png" => png_stream(&mut file).map_err(cut_short)?,
                "jpg" => {
                    let (xmp, words) = jpeg_stream(&mut file).map_err(cut_short)?;
                    found.tags.extend(words);
                    xmp
                }
                "webp" => webp_stream(&mut file).map_err(cut_short)?,
                _ => None,
            }
        }
    };
    if let Some(bytes) = xmp {
        let root = Element::parse(bytes.as_slice())?;
        extract(&root, &mut found.tags, false);
        found.rating = rating_of(&bytes);
    }
    Ok(found)
}
const EMPTY: &str = "The image file is empty";
/// "failed to fill whole buffer" says nothing of the image.
fn cut_short(error: anyhow::Error) -> anyhow::Error {
    // (Told by several decoders, each with an error type of its own.)
    let ended = std::io::Read::read_exact(&mut std::io::empty(), &mut [0])
        .is_err_and(|e| format!("{error:#}").contains(&e.to_string()));
    if ended {
        anyhow::anyhow!("The image file is cut short")
    } else {
        error
    }
}
/// Keywords and the rating of images with this extension are in the image.
fn embeds(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "jfif" | "jpe" | "webp")
}
/// The bytes `kind` needs from the start of a file.
const HEAD: u64 = 16;
/// The format of a file that begins with `head`: a `.jpg` from the web can be
/// a PNG or a WebP inside. Empty: one that has its keywords in an `.xmp` file.
fn kind<'a>(ext: &'a str, head: &[u8]) -> &'a str {
    if !embeds(ext) {
        return "";
    }
    match image::guess_format(head) {
        Ok(image::ImageFormat::Png) => "png",
        Ok(image::ImageFormat::Jpeg) => "jpg",
        Ok(image::ImageFormat::WebP) => "webp",
        Ok(_) => "",
        // Damaged or empty: an error of the format it should be.
        Err(_) if matches!(ext, "jpeg" | "jfif" | "jpe") => "jpg",
        Err(_) => ext,
    }
}
fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
/// The context of an error met after the image file was already replaced
/// (its sidecar locked, say): the path holds a new file all the same.
#[derive(Debug)]
pub struct ImageReplaced;
impl std::fmt::Display for ImageReplaced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The change is in the image, but saving it was not finished")
    }
}
/// Another program changed the file between its reading and its writing:
/// nothing was written.
#[derive(Debug)]
struct Collided(&'static str);
impl std::fmt::Display for Collided {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Collided {}
/// The turn to change `path`, among all of NoirView's windows: two that read
/// an image and write it at the same moment would lose what one of them
/// wrote. Over once dropped. None: the other takes long, or there can be no
/// turns (the check right before the writing has to do then).
pub fn turn(path: &Path) -> Option<fs::File> {
    // An image has always the same lock of a few: a long save elsewhere
    // seldom has it.
    let path = crate::model::plain_path(path);
    let letters = path.as_os_str().as_encoded_bytes();
    let sum = (letters.iter()).fold(7u32, |sum, b| sum.wrapping_mul(31) + u32::from(*b));
    turn_of(&format!("{}", sum % 32))
}
/// The turn to change what `name` stands for, as `turn` is for an image.
pub fn turn_of(name: &str) -> Option<fs::File> {
    let folder = std::env::temp_dir().join("noirview-turns");
    fs::create_dir_all(&folder).ok()?;
    let lock = (fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true))
    .open(folder.join(format!("{name}.lock")))
    .ok()?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while let Err(e) = fs2::FileExt::try_lock_exclusive(&lock) {
        let taken = e.raw_os_error() == fs2::lock_contended_error().raw_os_error();
        if !taken || std::time::Instant::now() > end {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    Some(lock)
}
/// Does `work` (which reads the file and writes it) again, for a moment, when
/// another program changed the file in between.
pub fn again<T>(mut work: impl FnMut() -> Result<T>) -> Result<T> {
    for wait in [20, 50, 100, 200] {
        match work() {
            Err(e) if e.is::<Collided>() => {
                std::thread::sleep(std::time::Duration::from_millis(wait));
            }
            done => return done,
        }
    }
    work()
}
pub fn write(path: &Path, tags: &BTreeSet<String>) -> Result<Wrote> {
    ensure!(
        tags.iter().all(|t| !t.is_empty()
            && t.trim() == t
            && t.len() <= 1024
            && t.chars().all(|c| matches!(c, '\t' | '\n' | '\r')
                || (c >= ' ' && c != '\u{fffe}' && c != '\u{ffff}'))),
        "Tags must contain 1–1024 bytes, without surrounding spaces or invalid XML characters"
    );
    write_with_check(path, Edit::tags(tags), || {})
}
/// What a save wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wrote {
    Nothing,
    /// The `.xmp` beside the image only: the image is the file it was.
    Beside,
    /// The image itself: a new file in its place, as `identity::capture`
    /// knows it. (Asked at once: another program can put its own image under
    /// the name right after.)
    Image(Option<String>),
}
/// For a test: an image that another program renames just as a mark is being
/// written into it.
#[cfg(test)]
pub static RENAMED_WHILE_MARKED: std::sync::Mutex<Option<(PathBuf, PathBuf)>> =
    std::sync::Mutex::new(None);
/// Favorite/Elite as the image's rating (`xmp:Rating`; none: 0, if the image
/// has one of those). What the image says then, and whether it was written:
/// one that says so already is not touched.
pub fn write_mark(path: &Path, mark: Option<crate::ratings::Mark>) -> Result<(Found, Wrote)> {
    let now = read_all(path)?;
    let marked = (now.rating).is_some_and(|r| crate::ratings::Mark::from_rating(r).is_some());
    let rating = match mark {
        Some(mark) => mark.rating(),
        None if marked => 0,
        None => return Ok((now, Wrote::Nothing)),
    };
    if now.rating == Some(rating)
        && !crate::failures::guarded(|| other_stars(path, rating)).unwrap_or(false)
    {
        return Ok((now, Wrote::Nothing));
    }
    let edit = Edit {
        tags: None,
        rating: Some(rating),
    };
    let wrote = write_with_check(path, edit, || {
        #[cfg(test)]
        if let Some((_, to)) = RENAMED_WHILE_MARKED
            .lock()
            .unwrap()
            .take_if(|(from, _)| from == path)
        {
            fs::rename(path, to).unwrap();
        }
    })?;
    let rating = Some(rating);
    Ok((Found { rating, ..now }, wrote))
}
/// Whether the image has another number of stars where Windows Explorer looks
/// for them (a program that changed the XMP only leaves them so).
fn other_stars(path: &Path, stars: i8) -> Result<bool> {
    let data = fs::read(path)?;
    let ext = extension(path);
    let ext = kind(&ext, &data[..data.len().min(HEAD as usize)]);
    let mut reader = std::io::Cursor::new(&data[..]);
    let xmp = match ext {
        "png" => png_stream(&mut reader)?,
        "jpg" => jpeg_stream(&mut reader)?.0,
        "webp" => webp_stream(&mut reader)?,
        _ => return Ok(false),
    };
    let xmp = xmp.unwrap_or_default();
    let percent = rating_in(&xmp, |ns| ns.starts_with(MICROSOFT_NS));
    Ok(rating_of(&xmp).is_some_and(|there| there != stars)
        || percent.is_some_and(|there| there as u16 != crate::xpkeywords::percent(stars))
        || payload(ext, &data, Some(stars))? != payload(ext, &data, None)?)
}
/// The parts of an image file that a mark leaves as they are, but for the
/// stars in its EXIF, which are changed to `stars`.
fn payload<'a>(
    ext: &str,
    data: &'a [u8],
    stars: Option<i8>,
) -> Result<Vec<std::borrow::Cow<'a, [u8]>>> {
    let rated = |body: &'a [u8]| match stars {
        Some(stars) => crate::xpkeywords::rated(body, stars).into(),
        None => std::borrow::Cow::from(body),
    };
    Ok(match ext {
        "png" => png_parts(data)?
            .into_iter()
            .filter(|(kind, body)| *kind != b"iTXt" || !body.starts_with(XMP_KEY.as_bytes()))
            .flat_map(|(kind, body)| match kind {
                b"eXIf" => [kind.into(), rated(body)],
                _ => [kind.into(), body.into()],
            })
            .collect(),
        "jpg" => {
            let (parts, scan) = jpeg_parts(data)?;
            parts
                .iter()
                .filter(|p| p.marker != 0xe1 || !p.body.starts_with(JPEG_XMP))
                .filter(|p| p.marker != 0xe2 || !p.body.starts_with(MPF))
                .map(|p| match p.body.starts_with(crate::xpkeywords::EXIF) {
                    true => rated(p.body),
                    false => p.raw.into(),
                })
                .chain([scan.into()])
                .collect()
        }
        _ => {
            let mut chunks = vec![];
            let mut i = 12;
            while i + 8 <= data.len() {
                let len = u32::from_le_bytes(data[i + 4..i + 8].try_into()?) as usize;
                let end = i + 8 + len + len % 2;
                let chunk = data.get(i..end).context("Invalid WebP chunk")?;
                // The header (VP8X) says that there is XMP now.
                match &chunk[..4] {
                    b"XMP " | b"VP8X" => {}
                    b"EXIF" => chunks.push(rated(&chunk[8..])),
                    _ => chunks.push(chunk.into()),
                }
                i = end;
            }
            chunks
        }
    })
}
fn write_with_check(path: &Path, edit: Edit, before_commit: impl FnOnce()) -> Result<Wrote> {
    crate::failures::guarded(|| write_checked(path, edit, before_commit))
}
fn write_checked(path: &Path, edit: Edit, before_commit: impl FnOnce()) -> Result<Wrote> {
    use std::io::{Read, Write};
    let mut source = fs::File::open(path)?;
    let before = source.metadata()?;
    let mut original = vec![];
    source.read_to_end(&mut original)?;
    // Windows cannot replace a destination while this source handle remains open.
    // Keep the snapshot, then reopen independently for the final content check.
    drop(source);
    // Parse and stage every sidecar before publishing any image changes.
    let side = sidecar(path);
    let old_side = side_bytes(&side)?;
    let ext = extension(path);
    ensure!(!original.is_empty() || !embeds(&ext), EMPTY);
    let ext = kind(&ext, &original[..original.len().min(HEAD as usize)]);
    let mut jpeg_digest = None;
    let output = match ext {
        "png" => {
            let parts = png_parts(&original)?;
            let xmp = merge_xmp(png_xmp(&parts)?, edit)?;
            let mut out = PNG_SIG.to_vec();
            let mut body = XMP_KEY.as_bytes().to_vec();
            body.extend_from_slice(&[0, 0, 0, 0, 0]);
            body.extend_from_slice(&xmp);
            // Before the picture: some programs look no further.
            let mut written = false;
            for (kind, data) in parts {
                if !written && (kind == b"IDAT" || kind == b"IEND") {
                    chunk(&mut out, b"iTXt", &body);
                    written = true;
                }
                if kind == b"iTXt"
                    && data.starts_with(XMP_KEY.as_bytes())
                    && data.get(XMP_KEY.len()) == Some(&0)
                {
                    continue;
                }
                match edit.rating.filter(|_| kind == b"eXIf") {
                    Some(stars) => chunk(&mut out, b"eXIf", &crate::xpkeywords::rated(data, stars)),
                    None => chunk(&mut out, kind.try_into()?, data),
                }
            }
            Some(out)
        }
        "jpg" => {
            let (parts, scan) = jpeg_parts(&original)?;
            let mut old_xmp = None;
            let mut old_exif = None;
            for p in &parts {
                if p.marker == 0xe1 && p.body.starts_with(JPEG_XMP) {
                    ensure!(old_xmp.is_none(), "{}", twice("XMP"));
                    old_xmp = Some(&p.body[JPEG_XMP.len()..]);
                } else if p.marker == 0xe1 && p.body.starts_with(crate::xpkeywords::EXIF) {
                    ensure!(old_exif.is_none(), "{}", twice("EXIF"));
                    old_exif = Some(p.body);
                }
            }
            let mut xmp = merge_xmp(old_xmp, edit)?;
            let photoshop = parts
                .iter()
                .filter(|p| p.marker == 0xed && p.body.starts_with(crate::iptc::PHOTOSHOP))
                .map(|p| p.body)
                .collect::<Vec<_>>();
            // Keywords are in the EXIF and IPTC too; a rating leaves them be.
            let mut exif = None;
            let mut iptc = None;
            if let Some(tags) = edit.tags {
                exif = Some(crate::xpkeywords::write(old_exif, tags)?);
                let written = crate::iptc::write(&photoshop, tags)?;
                jpeg_digest = written.digest;
                xmp = sync_iptc_digest(&xmp, jpeg_digest.as_deref())?;
                iptc = Some(written.bodies);
            }
            if let (Some(rating), Some(old)) = (edit.rating, old_exif) {
                exif = Some(crate::xpkeywords::rated(
                    exif.as_deref().unwrap_or(old),
                    rating,
                ));
            }
            let mut photoshop_out = iptc.iter().flatten();
            let mut xmp_body = JPEG_XMP.to_vec();
            xmp_body.extend(xmp);
            let mut out = b"\xff\xd8".to_vec();
            // Preserve JFIF/ICC and EXIF placement; add missing metadata before the scan.
            let mut wrote_exif = false;
            let mut wrote_xmp = false;
            for p in parts {
                if p.marker == 0xe1 && p.body.starts_with(JPEG_XMP) {
                    jpeg_app1(&mut out, &xmp_body)?;
                    wrote_xmp = true;
                } else if let Some(exif) = exif
                    .as_ref()
                    .filter(|_| p.marker == 0xe1 && p.body.starts_with(crate::xpkeywords::EXIF))
                {
                    jpeg_app1(&mut out, exif)?;
                    wrote_exif = true;
                } else if iptc.is_some()
                    && p.marker == 0xed
                    && p.body.starts_with(crate::iptc::PHOTOSHOP)
                {
                    // (Resources of several segments can fit in fewer.)
                    if let Some(body) = photoshop_out.next() {
                        jpeg_app(&mut out, 0xed, body)?;
                    }
                } else {
                    out.extend_from_slice(p.raw);
                }
            }
            if let Some(exif) = exif.filter(|_| !wrote_exif) {
                jpeg_app1(&mut out, &exif)?;
            }
            if !wrote_xmp {
                jpeg_app1(&mut out, &xmp_body)?;
            }
            for body in photoshop_out {
                jpeg_app(&mut out, 0xed, body)?;
            }
            out.extend_from_slice(scan);
            tell_other_pictures(&original, &mut out)?;
            Some(out)
        }
        "webp" => {
            let xmp = merge_xmp(webp_xmp(&original)?, edit)?;
            let (w, h) = image::ImageReader::with_format(
                std::io::Cursor::new(&original),
                image::ImageFormat::WebP,
            )
            .into_dimensions()
            .map_err(|e| cut_short(e.into()))?;
            ensure!(
                w > 0 && h > 0 && w <= 0x1000000 && h <= 0x1000000,
                "WebP dimensions out of range"
            );
            let mut payload = b"WEBP".to_vec();
            let mut i = 12;
            let has_vp8x = original.get(12..16) == Some(b"VP8X");
            if !has_vp8x {
                let alpha = if image::load_from_memory(&original)?.color().has_alpha() {
                    0x10
                } else {
                    0
                };
                let mut vp = vec![0x04 | alpha, 0, 0, 0];
                vp.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
                vp.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
                payload.extend_from_slice(b"VP8X");
                payload.extend_from_slice(&10u32.to_le_bytes());
                payload.extend_from_slice(&vp);
            }
            while i + 8 <= original.len() {
                let len = u32::from_le_bytes(original[i + 4..i + 8].try_into()?) as usize;
                ensure!(
                    i + 8 + len + (len % 2) <= original.len(),
                    "Invalid WebP chunk"
                );
                let kind = &original[i..i + 4];
                if kind != b"XMP " {
                    let start = payload.len();
                    payload.extend_from_slice(&original[i..i + 8 + len + (len % 2)]);
                    if kind == b"VP8X" && len >= 10 {
                        payload[start + 8] |= 0x04;
                    }
                    if let Some(stars) = edit.rating.filter(|_| kind == b"EXIF") {
                        let exif = crate::xpkeywords::rated(&payload[start + 8..], stars);
                        payload[start + 8..].copy_from_slice(&exif);
                    }
                }
                i += 8 + len + (len % 2);
            }
            payload.extend_from_slice(b"XMP ");
            payload.extend_from_slice(&(xmp.len() as u32).to_le_bytes());
            payload.extend_from_slice(&xmp);
            if xmp.len() % 2 == 1 {
                payload.push(0);
            }
            let mut out = b"RIFF".to_vec();
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&payload);
            Some(out)
        }
        _ => None,
    };
    let side_output = if output.is_none() || old_side.is_some() {
        Some(sync_iptc_digest(
            &merge_xmp(old_side.as_deref(), edit)?,
            jpeg_digest.as_deref(),
        )?)
    } else {
        None
    };
    ensure!(
        output.is_none() || !before.permissions().readonly(),
        "Image is read-only; originals preserved"
    );
    if side_output.is_some() && old_side.is_some() {
        ensure!(
            !fs::metadata(&side)?.permissions().readonly(),
            "XMP sidecar is read-only; originals preserved"
        );
    }
    // Verify what the image will say before publishing either file. What it
    // said may be unreadable only where new keywords replace it.
    let said = found_in(ext, old_side.clone(), || {
        Ok(std::io::Cursor::new(&original[..]))
    });
    let expected = match (edit.tags, said) {
        (Some(tags), said) => Found {
            tags: tags.clone(),
            rating: said.ok().and_then(|said| said.rating),
        },
        (None, said) => Found {
            rating: edit.rating,
            ..said?
        },
    };
    if let Some(xmp) = &side_output {
        ensure!(
            xmp.len() as u64 <= MAX_XMP_BYTES,
            "XMP exceeds the 4 MiB editing limit"
        );
    }
    let prepared = found_in(ext, side_output.clone(), || {
        Ok(std::io::Cursor::new(output.as_deref().unwrap_or_default()))
    })?;
    ensure!(
        prepared == expected,
        "Prepared keyword verification failed; originals preserved"
    );
    if let (None, Some(bytes)) = (edit.tags, &output) {
        // Nothing but the XMP differs: no need to decode the image.
        ensure!(
            payload(ext, &original, Some(0))? == payload(ext, bytes, Some(0))?,
            "Image data changed during metadata update; original preserved"
        );
    } else if let Some(bytes) = &output {
        let a = image::load_from_memory(&original).context("Cannot validate original image")?;
        let b =
            image::load_from_memory(bytes).context("Metadata output failed image validation")?;
        ensure!(
            a.to_rgba8() == b.to_rgba8(),
            "Image pixels changed during metadata update; original preserved"
        );
    }
    fn stage(path: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
        let folder = path.parent().context("Missing parent directory")?;
        let mut temp = tempfile::NamedTempFile::new_in(crate::model::long_path(folder))?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        Ok(temp)
    }
    let image_temp = output
        .as_ref()
        .map(|bytes| stage(path, bytes))
        .transpose()?;
    let side_temp = side_output
        .as_ref()
        .map(|bytes| stage(&side, bytes))
        .transpose()?;
    before_commit();
    // A byte comparison also detects same-size/time replacements by another editor.
    ensure_unchanged(path, &before, &original)?;
    match &old_side {
        Some(bytes) => ensure!(
            side_bytes(&side)?.as_ref() == Some(bytes),
            Collided("XMP sidecar changed while editing; retry")
        ),
        None => ensure!(
            !side.try_exists()?,
            Collided("XMP sidecar appeared while editing; retry")
        ),
    }
    // The new files are as readable as the ones they replace (a temporary
    // file is its owner's alone).
    #[cfg(unix)]
    for (temp, old) in [
        (&image_temp, None),
        (&side_temp, old_side.as_ref().map(|_| &side)),
    ] {
        if let Some(temp) = temp {
            let old = old.map_or(Ok(before.clone()), fs::metadata)?;
            // Not every file system keeps permissions.
            let _ = temp.as_file().set_permissions(old.permissions());
        }
    }
    // They were created when the ones they replace were: the order by date
    // created stays. (The modification time is now.)
    #[cfg(windows)]
    {
        if let Some(temp) = &image_temp {
            keep_created(temp.as_file(), &before);
        }
        if let (Some(temp), Some(_)) = (&side_temp, &old_side) {
            keep_created(temp.as_file(), &fs::metadata(&side)?);
        }
    }
    // A mark is no edit of the picture: its place in the order by date
    // modified stays. A moment later all the same, so that other programs
    // (and NoirView's own index) see that the file changed.
    if let (None, Some(temp), Ok(modified)) = (edit.tags, &image_temp, before.modified()) {
        for later in [1, 2000] {
            let time = modified + std::time::Duration::from_millis(later);
            let set = temp
                .as_file()
                .set_times(fs::FileTimes::new().set_modified(time));
            // Some file systems count in two seconds.
            if set.is_err() || temp.as_file().metadata()?.modified()? != modified {
                break;
            }
        }
    }
    let replaced = image_temp.is_some();
    if let Some(temp) = image_temp {
        // Looked at once more right before: an image deleted or renamed by
        // another program since the comparison must not come back.
        let there = || {
            let now = fs::metadata(path)?;
            ensure!(
                now.len() == before.len() && now.modified()? == before.modified()?,
                Collided("Image changed while editing; retry")
            );
            Ok(())
        };
        put_in_place(temp, path, there, || {
            ensure_unchanged(path, &before, &original)
        })?;
        #[cfg(windows)]
        keep_attributes(path, &before);
    }
    // Before what the image says is looked at: that tells that it is ours.
    let file = replaced.then(|| crate::identity::capture(path)).flatten();
    let finished = (|| -> Result<()> {
        if let Some(temp) = side_temp {
            // (No keyword file for an image that has gone.)
            let there = || Ok(fs::metadata(path).map(drop)?);
            put_in_place(temp, &side, there, || Ok(()))?;
        }
        #[cfg(unix)]
        fs::File::open(path.parent().context("Missing parent directory")?)?.sync_all()?;
        if read_all(path)? != expected {
            bail!("Keyword verification failed");
        }
        Ok(())
    })();
    if replaced {
        finished.context(ImageReplaced)?;
        return Ok(Wrote::Image(file));
    }
    finished?;
    Ok(Wrote::Beside)
}
/// A copy of the file `old` is of has its dates: the modification time and,
/// where files have one that can be set (Windows), the creation time.
pub fn keep_dates(new: &fs::File, old: &fs::Metadata) {
    if let Ok(modified) = old.modified() {
        // Not every file system keeps it: the copy itself is good.
        let _ = new.set_times(fs::FileTimes::new().set_modified(modified));
    }
    #[cfg(windows)]
    keep_created(new, old);
}
/// `new`, about to replace the file `old` is of, gets its creation time.
#[cfg(windows)]
fn keep_created(new: &fs::File, old: &fs::Metadata) {
    use std::os::windows::fs::FileTimesExt;
    if let Ok(created) = old.created() {
        // Not every file system keeps it.
        let _ = new.set_times(fs::FileTimes::new().set_created(created));
    }
}
/// The file now at `path` is hidden or write-protected if the one `old` is of
/// was.
#[cfg(windows)]
pub fn keep_attributes(path: &Path, old: &fs::Metadata) {
    use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
    use windows_sys::Win32::Storage::FileSystem::{
        SetFileAttributesW, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_SYSTEM,
    };
    let kept = old.file_attributes()
        & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_READONLY);
    if kept == 0 {
        return;
    }
    let name = crate::model::long_path(path);
    let name: Vec<u16> = name.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: a path that ends in a null, alive over the call. (A file that
    // stays visible or unprotected is as good otherwise.)
    unsafe { SetFileAttributesW(name.as_ptr(), kept | FILE_ATTRIBUTE_ARCHIVE) };
}
/// `temp` takes the place of `path`. Windows refuses that while a program has
/// the file open (reading its thumbnail, say): tried for a while, as long as
/// the file is still the one that was read (`unchanged`). `there` is the
/// quick check made right before each try.
fn put_in_place(
    mut temp: tempfile::NamedTempFile,
    path: &Path,
    there: impl Fn() -> Result<()>,
    unchanged: impl Fn() -> Result<()>,
) -> Result<()> {
    let mut tries = 0;
    loop {
        there()?;
        match temp.persist(crate::model::long_path(path)) {
            Ok(_) => return Ok(()),
            Err(e) if cfg!(windows) && tries < 20 && in_use(&e.error) => {
                tries += 1;
                temp = e.file;
                std::thread::sleep(std::time::Duration::from_millis(100));
                unchanged()?;
            }
            Err(e) => return Err(e.error.into()),
        }
    }
}
/// Access denied, a sharing violation or a lock violation.
fn in_use(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32 | 33))
}
fn ensure_unchanged(path: &Path, before: &fs::Metadata, original: &[u8]) -> Result<()> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let after = file.metadata()?;
    ensure!(
        before.len() == after.len() && before.modified()? == after.modified()?,
        Collided("Image changed while editing; retry")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            (
                before.dev(),
                before.ino(),
                before.ctime(),
                before.ctime_nsec()
            ) == (after.dev(), after.ino(), after.ctime(), after.ctime_nsec()),
            Collided("Image replaced while editing; retry")
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            before.creation_time() == after.creation_time(),
            Collided("Image replaced while editing; retry")
        );
    }
    let mut offset = 0;
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ensure!(
            original.get(offset..offset + n) == Some(&buf[..n]),
            Collided("Image contents changed while editing; retry")
        );
        offset += n;
    }
    ensure!(
        offset == original.len(),
        Collided("Image contents changed while editing; retry")
    );
    let current = fs::metadata(path)?;
    ensure!(
        current.len() == after.len() && current.modified()? == after.modified()?,
        Collided("Image changed during final check; retry")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            (
                current.dev(),
                current.ino(),
                current.ctime(),
                current.ctime_nsec()
            ) == (after.dev(), after.ino(), after.ctime(), after.ctime_nsec()),
            Collided("Image replaced during final check; retry")
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            current.creation_time() == after.creation_time(),
            Collided("Image replaced during final check; retry")
        );
    }
    Ok(())
}
/// A keyword file's contents.
#[cfg(test)]
pub fn packet(tags: &BTreeSet<String>) -> Vec<u8> {
    merge_xmp(None, Edit::tags(tags)).unwrap()
}
#[cfg(test)]
mod tests {
    use super::*;
    fn jpeg(path: &Path) {
        image::RgbImage::from_fn(31, 23, |x, y| {
            image::Rgb([(x * 7) as u8, (y * 9) as u8, 67])
        })
        .save(path)
        .unwrap();
    }
    fn insert(path: &Path, body: &[u8]) {
        let original = fs::read(path).unwrap();
        let mut out = original[..2].to_vec();
        jpeg_app1(&mut out, body).unwrap();
        out.extend_from_slice(&original[2..]);
        fs::write(path, out).unwrap();
    }
    /// Two blocks of the same kind: nothing is guessed, and the message says
    /// what helps.
    #[test]
    fn windows_that_write_into_an_image_at_once_lose_nothing() {
        use crate::ratings::Mark;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        image::RgbImage::new(8, 8).save(&path).unwrap();
        let word = |by: usize, n: usize| format!("w{by} {n}");
        std::thread::scope(|scope| {
            for by in 0..3 {
                let path = &path;
                scope.spawn(move || {
                    for n in 0..25 {
                        let turn = turn(path);
                        assert!(turn.is_some());
                        let mut words = read(path).unwrap();
                        words.insert(word(by, n));
                        write(path, &words).unwrap();
                        write_mark(path, [None, Some(Mark::Elite)][n % 2]).unwrap();
                        drop(turn);
                        std::thread::sleep(std::time::Duration::from_micros(300));
                    }
                });
            }
        });
        let all = (0..3).flat_map(|by| (0..25).map(move |n| word(by, n)));
        assert_eq!(read(&path).unwrap(), all.collect());
    }
    #[test]
    fn a_jpeg_with_two_keyword_blocks_says_so_and_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let words = BTreeSet::from(["one".to_owned()]);
        let exif = crate::xpkeywords::write(None, &words).unwrap();
        let xmp = [JPEG_XMP, &merge_xmp(None, Edit::tags(&words)).unwrap()[..]].concat();
        for (kind, block) in [("EXIF", exif), ("XMP", xmp)] {
            let path = dir.path().join(format!("{kind}.jpg"));
            jpeg(&path);
            insert(&path, &block);
            insert(&path, &block);
            let before = fs::read(&path).unwrap();
            for error in [read(&path).unwrap_err(), write(&path, &words).unwrap_err()] {
                let text = format!("{error:#}");
                assert!(
                    text.contains(&format!("two {kind} blocks")) && text.contains("image editor"),
                    "{text}"
                );
            }
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }
    /// Saving keywords writes the files again; they stay as old as they were.
    #[cfg(windows)]
    #[test]
    fn saving_keywords_keeps_the_creation_time() {
        use std::os::windows::fs::FileTimesExt;
        let dir = tempfile::tempdir().unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_200_000_000);
        let age = |path: &Path| {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_created(old).set_modified(old))
                .unwrap();
        };
        let words = |word: &str| BTreeSet::from([word.to_owned()]);
        let path = dir.path().join("a.jpg");
        jpeg(&path);
        age(&path);
        write(&path, &words("one")).unwrap();
        assert_eq!(read(&path).unwrap(), words("one"));
        assert_eq!(fs::metadata(&path).unwrap().created().unwrap(), old);
        // Keywords in a file of their own: that file too.
        let path = dir.path().join("b.bmp");
        image::RgbImage::new(2, 2).save(&path).unwrap();
        write(&path, &words("one")).unwrap();
        let side = sidecar(&path);
        age(&path);
        age(&side);
        write(&path, &words("two")).unwrap();
        assert_eq!(read(&path).unwrap(), words("two"));
        for file in [&path, &side] {
            assert_eq!(fs::metadata(file).unwrap().created().unwrap(), old);
        }
    }
    #[test]
    fn jpeg_xp_and_xmp_union_add_replace_clear_and_exact_payload_preservation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("windows.jpg");
        jpeg(&path);
        let xp = BTreeSet::from(["järvi".into(), "日本語".into(), "😀".into()]);
        insert(&path, &crate::xpkeywords::write(None, &xp).unwrap());
        let old_xmp = merge_xmp(None, Edit::tags(&BTreeSet::from(["XMP only".into()]))).unwrap();
        insert(&path, &[JPEG_XMP, &old_xmp].concat());
        let original = fs::read(&path).unwrap();
        let (old_parts, old_scan) = jpeg_parts(&original).unwrap();
        let mut expected = xp;
        expected.insert("XMP only".into());
        assert_eq!(read(&path).unwrap(), expected);
        // The same fresh-read additive merge used by save_tags.
        let mut additive = read(&path).unwrap();
        additive.insert("naïve é ç".into());
        for tags in [
            additive,
            BTreeSet::from(["korvattu".into()]),
            BTreeSet::new(),
        ] {
            write(&path, &tags).unwrap();
            assert_eq!(read(&path).unwrap(), tags);
            let bytes = fs::read(&path).unwrap();
            let (parts, scan) = jpeg_parts(&bytes).unwrap();
            assert_eq!(scan, old_scan);
            let keep = |p: &&JpegSegment<'_>| {
                !(p.marker == 0xe1
                    && (p.body.starts_with(JPEG_XMP)
                        || p.body.starts_with(crate::xpkeywords::EXIF))
                    || p.marker == 0xed && p.body.starts_with(crate::iptc::PHOTOSHOP))
            };
            assert_eq!(
                parts.iter().filter(keep).map(|p| p.raw).collect::<Vec<_>>(),
                old_parts
                    .iter()
                    .filter(keep)
                    .map(|p| p.raw)
                    .collect::<Vec<_>>()
            );
            let exif = parts
                .iter()
                .find(|p| p.body.starts_with(crate::xpkeywords::EXIF))
                .unwrap();
            assert_eq!(crate::xpkeywords::read(exif.body).unwrap(), tags);
        }
    }
    #[test]
    fn a_jpeg_with_a_full_exif_block_takes_new_keywords_again_and_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        jpeg(&path);
        let image = image::open(&path).unwrap();
        // A generator's workflow in a text field, and keywords.
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x10\x01\x02\0".to_vec();
        exif.extend(64_000u32.to_le_bytes());
        exif.extend([26, 0, 0, 0, 0, 0, 0, 0]);
        exif.extend([b'w'; 63_999]);
        exif.push(0);
        insert(&path, &exif);
        for n in 0..120 {
            let tags = (0..n % 30).map(|i| format!("word {n} {i}")).collect();
            write(&path, &tags).unwrap();
            assert_eq!(read(&path).unwrap(), tags, "{n}");
        }
        assert_eq!(image::open(&path).unwrap(), image);
        let now = fs::read(&path).unwrap();
        assert!(now.windows(64_000).any(|w| *w == exif[32..]));
    }
    #[test]
    fn sidecar_is_authoritative_and_both_keyword_fields_are_synchronized() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpeg");
        jpeg(&path);
        insert(
            &path,
            &crate::xpkeywords::write(None, &BTreeSet::from(["embedded".into()])).unwrap(),
        );
        fs::write(
            sidecar(&path),
            merge_xmp(None, Edit::tags(&BTreeSet::from(["sidecar".into()]))).unwrap(),
        )
        .unwrap();
        assert_eq!(read(&path).unwrap(), BTreeSet::from(["sidecar".into()]));
        write(&path, &BTreeSet::new()).unwrap();
        assert!(read(&path).unwrap().is_empty());
        fs::remove_file(sidecar(&path)).unwrap();
        assert!(read(&path).unwrap().is_empty());
    }
    #[test]
    fn independent_iptc_fixture_add_replace_delete_clear_reopen_and_preserve() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("iptc.jpg");
        let original = include_bytes!("../tests/fixtures/iptc-keywords.jpg");
        fs::write(&path, original).unwrap();
        let mut expected = BTreeSet::from([
            "järvi".into(),
            "日本語".into(),
            "😀".into(),
            "XMP only".into(),
            "XP only".into(),
        ]);
        assert_eq!(read(&path).unwrap(), expected);
        expected.insert("ajouté".into());
        let mut removed = expected.clone();
        removed.remove("järvi");
        let (_, old_scan) = jpeg_parts(original).unwrap();
        for tags in [
            expected,
            removed,
            BTreeSet::from(["korvattu".into()]),
            BTreeSet::new(),
        ] {
            write(&path, &tags).unwrap();
            assert_eq!(read(&path).unwrap(), tags);
            let bytes = fs::read(&path).unwrap();
            let (parts, scan) = jpeg_parts(&bytes).unwrap();
            assert_eq!(scan, old_scan);
            let iptc = parts
                .iter()
                .find(|p| p.marker == 0xed && p.body.starts_with(crate::iptc::PHOTOSHOP))
                .unwrap();
            assert_eq!(crate::iptc::read(&[iptc.body]).unwrap(), Some(tags.clone()));
            assert!(iptc
                .body
                .windows("Säilytä kuvateksti".len())
                .any(|w| w == "Säilytä kuvateksti".as_bytes()));
            assert!(iptc
                .body
                .windows(b"Test Photographer".len())
                .any(|w| w == b"Test Photographer"));
            let exif = parts
                .iter()
                .find(|p| p.marker == 0xe1 && p.body.starts_with(crate::xpkeywords::EXIF))
                .unwrap();
            assert_eq!(crate::xpkeywords::read(exif.body).unwrap(), tags);
            let xmp = parts
                .iter()
                .find(|p| p.marker == 0xe1 && p.body.starts_with(JPEG_XMP))
                .unwrap();
            let mut xmp_words = BTreeSet::new();
            extract(
                &Element::parse(&xmp.body[JPEG_XMP.len()..]).unwrap(),
                &mut xmp_words,
                false,
            );
            assert_eq!(xmp_words, tags);
            assert!(!String::from_utf8_lossy(xmp.body).contains("00000000000000000000000000000000"));
        }
        // A valid, authoritative empty subject must not let IPTC words reappear.
        fs::write(&path, original).unwrap();
        fs::write(
            sidecar(&path),
            merge_xmp(None, Edit::tags(&BTreeSet::new())).unwrap(),
        )
        .unwrap();
        assert!(read(&path).unwrap().is_empty());
        write(&path, &BTreeSet::new()).unwrap();
        fs::remove_file(sidecar(&path)).unwrap();
        assert!(read(&path).unwrap().is_empty());
    }
    #[test]
    fn an_image_a_decoder_stops_at_is_an_error_and_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.webp");
        // An animation whose frame is larger than its transparency.
        let plain = crate::webp_animation::tests::LOSSY_WEBP;
        let mut data = b"RIFF\0\0\0\0WEBP".to_vec();
        data.extend(b"VP8X\x0a\0\0\0\x12\0\0\0\x3c\0\0\x2a\0\0");
        data.extend(b"ANIM\x06\0\0\0\0\0\0\0\0\0ANMF");
        let alpha = 1 + 61 * 20;
        data.extend((16 + 8 + alpha + 1 + plain.len() as u32 - 12).to_le_bytes());
        data.extend(b"\0\0\0\0\0\0\x3c\0\0\x13\0\0\x32\0\0\0ALPH");
        data.extend(alpha.to_le_bytes());
        data.extend(vec![0; alpha as usize + 1]);
        data.extend(&plain[12..]);
        let len = data.len() as u32 - 8;
        data[4..8].copy_from_slice(&len.to_le_bytes());
        fs::write(&path, &data).unwrap();
        let read = std::panic::catch_unwind(|| image::load_from_memory(&data).is_ok());
        assert!(read.is_err(), "not needed");
        let words = BTreeSet::from(["sky".to_string()]);
        let error = write(&path, &words).unwrap_err();
        assert_eq!(error.to_string(), "The image is damaged");
        assert_eq!(fs::read(&path).unwrap(), data);
    }
    #[test]
    fn unknown_malformed_duplicate_and_oversized_iptc_preserve_image_and_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("iptc.jpg");
        let original = include_bytes!("../tests/fixtures/iptc-keywords.jpg");
        let (parts, scan) = jpeg_parts(original).unwrap();
        let body = parts.iter().find(|p| p.marker == 0xed).unwrap().body;
        // A character set that is not known here.
        let mut unknown = body.to_vec();
        let charset = unknown.windows(3).position(|w| w == [0x1c, 1, 90]).unwrap();
        unknown[charset + 7] = b'A';
        for bodies in [
            vec![unknown.as_slice()],
            vec![&body[..body.len() - 1]],
            vec![body, body],
            vec![body],
        ] {
            let mut input = b"\xff\xd8".to_vec();
            for p in parts.iter().filter(|p| p.marker != 0xed) {
                input.extend_from_slice(p.raw);
            }
            for b in &bodies {
                jpeg_app(&mut input, 0xed, b).unwrap();
            }
            input.extend_from_slice(scan);
            fs::write(&path, &input).unwrap();
            let side =
                merge_xmp(None, Edit::tags(&BTreeSet::from(["authoritative".into()]))).unwrap();
            fs::write(sidecar(&path), &side).unwrap();
            let tags = if bodies.len() == 1 && bodies[0] == body {
                BTreeSet::from(["ä".repeat(33)])
            } else {
                BTreeSet::new()
            };
            assert!(write(&path, &tags).is_err());
            assert_eq!(fs::read(&path).unwrap(), input);
            assert_eq!(fs::read(sidecar(&path)).unwrap(), side);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        }
    }
    #[test]
    fn digest_sync_resolves_namespaces_and_handles_attributes_and_elements() {
        let input = br#"<x:xmpmeta xmlns:x='adobe:ns:meta/' xmlns:p='http://ns.adobe.com/photoshop/1.0/' xmlns:o='urn:other'><root p:LegacyIPTCDigest='OLD' o:LegacyIPTCDigest='KEEP'><p:LegacyIPTCDigest>OLD</p:LegacyIPTCDigest><p:LegacyIPTCDigest/><o:LegacyIPTCDigest>KEEP</o:LegacyIPTCDigest></root></x:xmpmeta>"#;
        let output = sync_iptc_digest(input, Some("aabbcc")).unwrap();
        Element::parse(output.as_slice()).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert_eq!(text.matches("AABBCC").count(), 3);
        assert_eq!(text.matches("KEEP").count(), 2);
        assert!(!text.contains("OLD"));
        for input in [
            br#"<p:LegacyIPTCDigest xmlns:p='http://ns.adobe.com/photoshop/1.0/'><other>keep</other></p:LegacyIPTCDigest>"#.as_slice(),
            br#"<p:LegacyIPTCDigest xmlns:p='http://ns.adobe.com/photoshop/1.0/' resource='keep'/>"#,
        ] {
            assert!(sync_iptc_digest(input, Some("new")).is_err());
        }
    }
    /// A sidecar that cannot be replaced after the image was: the error says
    /// so. Before that, nothing is replaced and it says nothing of the kind.
    #[cfg(unix)]
    #[test]
    fn an_error_tells_whether_the_image_was_already_replaced_and_modes_stay() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jpg");
        jpeg(&p);
        fs::set_permissions(&p, fs::Permissions::from_mode(0o664)).unwrap();
        let inode = fs::metadata(&p).unwrap().ino();
        let tags = BTreeSet::from(["sky".to_string()]);
        write(&p, &tags).unwrap();
        let after = fs::metadata(&p).unwrap();
        assert_ne!(after.ino(), inode);
        assert_eq!(after.mode() & 0o777, 0o664);
        // A folder in the sidecar's place, made just before the commit's
        // checks: refused, the image untouched.
        let side = sidecar(&p);
        let e =
            write_with_check(&p, Edit::tags(&tags), || fs::create_dir(&side).unwrap()).unwrap_err();
        assert!(e.downcast_ref::<ImageReplaced>().is_none());
        assert_eq!(fs::metadata(&p).unwrap().ino(), after.ino());
        // As the commit reports a sidecar that failed after the image.
        let e = Err::<(), _>(anyhow::anyhow!("locked"))
            .context(ImageReplaced)
            .unwrap_err();
        assert!(e.downcast_ref::<ImageReplaced>().is_some());
        assert!(format!("{e:#}").ends_with("locked"));
    }
    #[test]
    fn invalid_sidecar_never_partially_edits_any_embedded_format() {
        let dir = tempfile::tempdir().unwrap();
        for ext in ["png", "jpg", "webp", "bmp"] {
            let path = dir.path().join(format!("photo.{ext}"));
            image::RgbImage::new(8, 8).save(&path).unwrap();
            let before = fs::read(&path).unwrap();
            fs::write(sidecar(&path), b"<broken").unwrap();
            let error = write(&path, &BTreeSet::from(["new".into()])).unwrap_err();
            assert!(error.to_string().contains("malformed"), "{error}");
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(fs::read(sidecar(&path)).unwrap(), b"<broken");
            assert_eq!(
                fs::read_dir(dir.path())
                    .unwrap()
                    .filter_map(Result::ok)
                    .count(),
                2 * (1 + ["png", "jpg", "webp", "bmp"]
                    .iter()
                    .position(|e| *e == ext)
                    .unwrap())
            );
        }
    }
    /// The light of an HDR photo is found after a save, also where an earlier
    /// version left it told wrong.
    #[test]
    fn the_other_pictures_of_a_jpeg_are_found_after_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hdr.jpg");
        jpeg(&path);
        let main = fs::read(&path).unwrap();
        for little in [true, false] {
            let u16s = |n: u16| {
                if little {
                    n.to_le_bytes()
                } else {
                    n.to_be_bytes()
                }
            };
            let u32s = |n: u32| {
                if little {
                    n.to_le_bytes()
                } else {
                    n.to_be_bytes()
                }
            };
            // Two others after the main picture, told from the segment.
            let segment = |main_size: u32, others: [u32; 2]| {
                let mut body = MPF.to_vec();
                body.extend(if little { b"II*\0" } else { b"MM\0*" });
                body.extend(u32s(8));
                body.extend(u16s(1));
                body.extend(u16s(0xb002));
                body.extend(u16s(7));
                body.extend(u32s(48));
                body.extend(u32s(26));
                body.extend(u32s(0));
                for (size, offset) in [(main_size, 0), (9, others[0]), (9, others[1])] {
                    body.extend([0; 4]);
                    body.extend(u32s(size));
                    body.extend(u32s(offset));
                    body.extend([0; 4]);
                }
                body
            };
            let others = [b"\xff\xd8\xffFIRST!".as_slice(), b"\xff\xd8\xffOTHER!"];
            let size = 4 + segment(0, [0; 2]).len();
            let end = main.len() + size;
            // (The segment is the first one: its TIFF part begins at 10.)
            let make = |wrong: u32| {
                let at = end as u32 - 10 - wrong;
                let mut data = main[..2].to_vec();
                jpeg_app(&mut data, 0xe2, &segment(end as u32 - wrong, [at, at + 9])).unwrap();
                data.extend_from_slice(&main[2..]);
                data.extend_from_slice(&others.concat());
                data
            };
            // Where the pictures are, by the file itself.
            let told = |data: &[u8]| {
                let place = data.windows(4).position(|w| w == MPF).unwrap() + 4;
                let (_, entries) = mpf_entries(&data[place..]).unwrap();
                let number = |at: usize| {
                    let bytes = data[place + at..][..4].try_into().unwrap();
                    if little {
                        u32::from_le_bytes(bytes) as usize
                    } else {
                        u32::from_be_bytes(bytes) as usize
                    }
                };
                assert_eq!(data.len(), number(entries[0] + 4) + 18);
                for (entry, other) in entries[1..].iter().zip(others) {
                    assert_eq!(&data[place + number(entry + 8)..][..9], other);
                }
            };
            told(&make(0));
            for wrong in [0, 40] {
                fs::write(&path, make(wrong)).unwrap();
                write_mark(&path, Some(crate::ratings::Mark::Elite)).unwrap();
                told(&fs::read(&path).unwrap());
                write(&path, &BTreeSet::from(["järvi".into()])).unwrap();
                told(&fs::read(&path).unwrap());
                write(&path, &BTreeSet::new()).unwrap();
                told(&fs::read(&path).unwrap());
            }
        }
    }
    #[test]
    fn a_jpeg_with_photoshop_data_in_many_segments_takes_keywords_and_a_mark() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        jpeg(&path);
        let main = fs::read(&path).unwrap();
        let name = crate::iptc::PHOTOSHOP;
        // A path of 150 000 bytes, then the caption "old".
        let mut data = b"8BIM\x07\xd0\0\0".to_vec();
        data.extend(150_000u32.to_be_bytes());
        data.resize(data.len() + 150_000, 5);
        data.extend(b"8BIM\x04\x04\0\0\0\0\0\x08\x1c\x02\x78\0\x03old");
        let mut image = main[..2].to_vec();
        for part in data.chunks(65_519) {
            jpeg_app(&mut image, 0xed, &[name, part].concat()).unwrap();
        }
        image.extend_from_slice(&main[2..]);
        fs::write(&path, image).unwrap();
        write_mark(&path, Some(crate::ratings::Mark::Favorite)).unwrap();
        for tags in [BTreeSet::from(["järvi".to_string()]), BTreeSet::new()] {
            write(&path, &tags).unwrap();
            let found = read_all(&path).unwrap();
            assert_eq!((found.tags, found.rating), (tags, Some(4)));
            let image = fs::read(&path).unwrap();
            let (parts, _) = jpeg_parts(&image).unwrap();
            let kept: Vec<u8> = (parts.iter())
                .filter_map(|p| p.body.strip_prefix(name))
                .flatten()
                .copied()
                .collect();
            assert_eq!(kept[..150_012], data[..150_012]);
            assert!(kept.windows(8).any(|w| w == b"\x1c\x02\x78\0\x03old"));
        }
    }
    #[test]
    fn a_mark_changes_the_stars_given_in_windows_explorer() {
        let packet = |attribute: &str, element: &str| {
            format!("<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='' xmlns:xmp='http://ns.adobe.com/xap/1.0/' xmlns:MP='http://ns.microsoft.com/photo/1.0/' xmlns:o='urn:other' o:Rating='3' MP:LastRating='3'{attribute}>{element}</rdf:Description></rdf:RDF></x:xmpmeta>")
        };
        for (attribute, element) in [
            (" xmp:Rating='3' MP:Rating='50'", ""),
            ("", "<xmp:Rating>3</xmp:Rating><MP:Rating>50</MP:Rating>"),
        ] {
            let old = packet(attribute, element);
            for (rating, percent) in [(5, "99"), (4, "75"), (0, "0")] {
                let edit = Edit {
                    tags: None,
                    rating: Some(rating),
                };
                let new =
                    String::from_utf8(merge_xmp(Some(old.as_bytes()), edit).unwrap()).unwrap();
                assert_eq!(rating_of(new.as_bytes()), Some(rating));
                let told = [
                    format!("MP:Rating=\"{percent}\""),
                    format!("MP:Rating>{percent}</MP:Rating>"),
                ];
                assert!(told.iter().any(|t| new.contains(t)), "{new}");
                assert!(!new.contains("50"), "{new}");
                assert!(
                    new.contains("o:Rating='3'") || new.contains("o:Rating=\"3\""),
                    "{new}"
                );
            }
            // Keywords alone leave them.
            let tags = BTreeSet::from(["sky".to_string()]);
            let new = merge_xmp(Some(old.as_bytes()), Edit::tags(&tags)).unwrap();
            assert!(String::from_utf8(new).unwrap().contains("50"));
        }
        // And in the EXIF of a JPEG, where nothing else changes.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        jpeg(&path);
        let main = fs::read(&path).unwrap();
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x02\0".to_vec();
        exif.extend(
            b"\x46\x47\x03\0\x01\0\0\0\x03\0\0\0\x49\x47\x03\0\x01\0\0\0\x32\0\0\0\0\0\0\0",
        );
        let mut image = main[..2].to_vec();
        jpeg_app1(&mut image, &exif).unwrap();
        image.extend_from_slice(&main[2..]);
        fs::write(&path, image).unwrap();
        for (mark, stars, percent) in [
            (Some(crate::ratings::Mark::Elite), 5, 99),
            (Some(crate::ratings::Mark::Favorite), 4, 75),
            (None, 0, 0),
        ] {
            write_mark(&path, mark).unwrap();
            let image = fs::read(&path).unwrap();
            let (parts, _) = jpeg_parts(&image).unwrap();
            let now = parts
                .iter()
                .find(|p| p.body.starts_with(crate::xpkeywords::EXIF));
            let mut expected = exif.clone();
            (expected[24], expected[36]) = (stars, percent);
            assert_eq!(now.unwrap().body, expected);
            // Another program changes them where only Explorer looks.
            assert_eq!(write_mark(&path, mark).unwrap().1, Wrote::Nothing);
            let at = (image.windows(exif.len()).position(|w| *w == expected[..])).unwrap();
            let mut other = image.clone();
            (other[at + 24], other[at + 36]) = (2, 25);
            fs::write(&path, &other).unwrap();
            let (now, wrote) = write_mark(&path, mark).unwrap();
            assert_eq!(now.rating, Some(stars as i8));
            // (Without a mark there is nothing to say.)
            assert_eq!(matches!(wrote, Wrote::Image(_)), mark.is_some());
            fs::write(&path, &image).unwrap();
        }
        // And in a PNG and a WebP, where the EXIF has no signature before it.
        for ext in ["png", "webp"] {
            let path = dir.path().join("a").with_extension(ext);
            image::RgbImage::new(3, 2).save(&path).unwrap();
            write_mark(&path, Some(crate::ratings::Mark::Favorite)).unwrap();
            let mut image = fs::read(&path).unwrap();
            if ext == "png" {
                let end = image.len() - 12;
                let mut part = vec![];
                chunk(&mut part, b"eXIf", &exif[6..]);
                image.splice(end..end, part);
            } else {
                image.extend(b"EXIF");
                image.extend((exif.len() as u32 - 6).to_le_bytes());
                image.extend(&exif[6..]);
                let size = image.len() as u32 - 8;
                image[4..8].copy_from_slice(&size.to_le_bytes());
            }
            fs::write(&path, image).unwrap();
            for (mark, stars, percent) in [(Some(crate::ratings::Mark::Elite), 5, 99), (None, 0, 0)]
            {
                write_mark(&path, mark).unwrap();
                assert_eq!(read_all(&path).unwrap().rating, Some(stars as i8));
                let image = fs::read(&path).unwrap();
                let mut expected = exif[6..].to_vec();
                (expected[18], expected[30]) = (stars, percent);
                let found = image
                    .windows(expected.len())
                    .filter(|w| **w == expected[..]);
                assert_eq!(found.count(), 1, "{ext}");
                image::open(&path).unwrap();
            }
        }
    }
    /// By hand and in the Windows build: what Windows itself shows of an image
    /// after its stars and keywords were changed here, and the other way round.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs Windows' own image libraries"]
    fn windows_shows_the_marks_and_keywords_written_here() {
        const TOOLS: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore, WindowsBase
function Make($from, $to) {
    $file = [IO.File]::OpenRead($from)
    $image = [Windows.Media.Imaging.BitmapDecoder]::Create($file, 'PreservePixelFormat', 'OnLoad')
    $file.Close()
    $data = New-Object Windows.Media.Imaging.BitmapMetadata 'jpg'
    $data.Rating = 3
    $words = [string[]]('sky', ('j' + [char]0xE4 + 'rvi'))
    $data.Keywords = [Collections.ObjectModel.ReadOnlyCollection[string]]::new($words)
    $made = New-Object Windows.Media.Imaging.JpegBitmapEncoder
    $made.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($image.Frames[0], $null, $data, $null))
    $file = [IO.File]::Create($to)
    $made.Save($file)
    $file.Close()
}
function Show($path) {
    [Console]::OutputEncoding = [Text.Encoding]::UTF8
    $item = (New-Object -ComObject Shell.Application).NameSpace((Split-Path $path)).ParseName((Split-Path $path -Leaf))
    $stars = $item.ExtendedProperty('System.SimpleRating')
    $words = $item.ExtendedProperty('System.Keywords') -join ';'
    "$stars|$words"
}
# As the Details page of Explorer changes them.
function Give($path, $percent, $words) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Store {
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    public struct Key { public Guid Set; public uint Id; }
    [StructLayout(LayoutKind.Explicit, Size = 24)]
    public struct Value { [FieldOffset(0)] public ushort Kind; [FieldOffset(8)] public uint Number; [FieldOffset(16)] public IntPtr Rest; }
    [ComImport, Guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface IStore {
        void GetCount(out uint count);
        void GetAt(uint at, out Key key);
        void GetValue(ref Key key, out Value value);
        void SetValue(ref Key key, ref Value value);
        void Commit();
    }
    [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
    static extern void SHGetPropertyStoreFromParsingName(string path, IntPtr context, int flags, ref Guid kind, out IStore store);
    [DllImport("propsys.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
    static extern void InitPropVariantFromStringVector([In, MarshalAs(UnmanagedType.LPArray, ArraySubType = UnmanagedType.LPWStr)] string[] texts, uint count, out Value value);
    public static void Give(string path, uint percent, string[] words) {
        Guid kind = typeof(IStore).GUID;
        IStore store;
        SHGetPropertyStoreFromParsingName(path, IntPtr.Zero, 2, ref kind, out store);
        Key rating = new Key { Set = new Guid("64440492-4C8B-11D1-8B70-080036B11A03"), Id = 9 };
        Value value = new Value { Kind = (ushort)(percent == 0 ? 0 : 19), Number = percent };
        store.SetValue(ref rating, ref value);
        Key keywords = new Key { Set = new Guid("F29F85E0-4FF9-1068-AB91-08002B27B3D9"), Id = 5 };
        Value texts = new Value();
        if (words.Length > 0) { InitPropVariantFromStringVector(words, (uint)words.Length, out texts); }
        store.SetValue(ref keywords, ref texts);
        store.Commit();
        Marshal.FinalReleaseComObject(store);
    }
}
'@
    [Store]::Give($path, $percent, [string[]]$words)
    'given'
}
"#;
        let dir = tempfile::tempdir().unwrap();
        let folder = crate::model::real_path(dir.path());
        let script = folder.join("ask.ps1");
        let ask = |what: &str| {
            fs::write(&script, format!("{TOOLS}\n{what}\n")).unwrap();
            let out = std::process::Command::new("powershell")
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&script)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            assert!(
                out.status.success() && !text.is_empty(),
                "{what}: {text} {}",
                String::from_utf8_lossy(&out.stderr)
            );
            text
        };
        let shown = |path: &Path| ask(&format!("Show '{}'", path.display()));
        let words = |tags: &[&str]| tags.iter().map(|t| t.to_string()).collect::<BTreeSet<_>>();
        let mut wrong = vec![];
        let mut same = |what: &str, is: String, expected: &str| {
            println!("{what}: {is:?}, expected {expected:?}");
            // (Windows gives the keywords in an order of its own.)
            let sorted = |text: &str| {
                let (stars, tags) = text.split_once('|').unwrap_or((text, ""));
                let tags = tags.split(';').map(str::to_owned).collect::<BTreeSet<_>>();
                (stars.to_owned(), tags)
            };
            if sorted(&is) != sorted(expected) {
                wrong.push(what.to_owned());
            }
        };
        let plain = folder.join("plain.jpg");
        jpeg(&plain);
        // Made by Windows, then changed here.
        let made = folder.join("made.jpg");
        let make = format!("Make '{}' '{}'; 'made'", plain.display(), made.display());
        ask(&make);
        same("made by Windows", shown(&made), "3|sky;järvi");
        let found = read_all(&made).unwrap();
        println!("read here: {found:?}");
        let (bytes, stamp) = (fs::read(&made).unwrap(), "3|järvi;sky");
        let read = |f: &Found| {
            let tags = f.tags.iter().cloned().collect::<Vec<_>>().join(";");
            format!("{}|{tags}", f.rating.unwrap_or(0))
        };
        same("Windows' image read here", read(&found), stamp);
        // Where each program's stars and keywords are.
        let places = |path: &Path| {
            let data = fs::read(path).unwrap();
            for part in jpeg_parts(&data).unwrap().0 {
                if part.body.starts_with(crate::xpkeywords::EXIF) {
                    let words = crate::xpkeywords::read(part.body);
                    println!(
                        "  EXIF: {:x?} {words:?}",
                        crate::xpkeywords::stars(part.body)
                    );
                } else if part.body.starts_with(JPEG_XMP) {
                    println!("  XMP: {}", String::from_utf8_lossy(part.body).trim());
                } else if part.body.starts_with(crate::iptc::PHOTOSHOP) {
                    println!("  IPTC: {:?}", crate::iptc::read(&[part.body]));
                }
            }
        };
        places(&made);
        for (mark, stars) in [
            (Some(crate::ratings::Mark::Elite), "5"),
            (Some(crate::ratings::Mark::Favorite), "4"),
            // (No stars is 0 for Windows too.)
            (None, "0"),
        ] {
            write_mark(&made, mark).unwrap();
            same(
                &format!("{mark:?}"),
                shown(&made),
                &format!("{stars}|sky;järvi"),
            );
        }
        fs::write(&made, &bytes).unwrap();
        write(&made, &words(&["lake", "järvi"])).unwrap();
        same("other keywords", shown(&made), "3|lake;järvi");
        write(&made, &words(&[])).unwrap();
        same("no keywords", shown(&made), "3|");
        // The XMP alone changed, as before 0.1.187.
        let mut old = vec![0xff, 0xd8];
        for part in jpeg_parts(&bytes).unwrap().0 {
            match part.body.strip_prefix(JPEG_XMP) {
                Some(xmp) => {
                    let edit = Edit {
                        tags: None,
                        rating: Some(5),
                    };
                    let xmp = merge_xmp(Some(xmp), edit).unwrap();
                    jpeg_app1(&mut old, &[JPEG_XMP, &xmp].concat()).unwrap();
                }
                None => old.extend_from_slice(part.raw),
            }
        }
        old.extend_from_slice(jpeg_parts(&bytes).unwrap().1);
        fs::write(&made, old).unwrap();
        println!("5 in the XMP, 3 as Windows wrote it: {:?}", shown(&made));
        // Stars in the EXIF only, and others there than in the XMP.
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x02\0".to_vec();
        exif.extend(b"\x46\x47\x03\0\x01\0\0\0\x03\0\0\0");
        exif.extend(b"\x49\x47\x03\0\x01\0\0\0\x32\0\0\0\0\0\0\0");
        let main = fs::read(&plain).unwrap();
        for xmp in [None, Some(5)] {
            let mut image = main[..2].to_vec();
            jpeg_app1(&mut image, &exif).unwrap();
            if let Some(rating) = xmp {
                let edit = Edit {
                    tags: None,
                    rating: Some(rating),
                };
                let xmp = merge_xmp(None, edit).unwrap();
                jpeg_app1(&mut image, &[JPEG_XMP, &xmp].concat()).unwrap();
            }
            image.extend_from_slice(&main[2..]);
            fs::write(&made, image).unwrap();
            println!("{xmp:?} in the XMP, 3 in the EXIF: {:?}", shown(&made));
        }
        // Made here alone.
        for ext in ["jpg", "png", "webp", "tif"] {
            let path = folder.join("own").with_extension(ext);
            match ext {
                "jpg" => jpeg(&path),
                _ => image::RgbImage::new(3, 2).save(&path).unwrap(),
            }
            write(&path, &words(&["sky", "järvi"])).unwrap();
            write_mark(&path, Some(crate::ratings::Mark::Favorite)).unwrap();
            match ext {
                "jpg" => same("a JPEG marked here", shown(&path), "4|sky;järvi"),
                _ => println!("a {ext} marked here: {:?}", shown(&path)),
            }
        }
        // Marked here, then changed in Explorer.
        let path = folder.join("own.jpg");
        places(&path);
        for (percent, given, expected) in [
            (50, "'lake', 'sky'", "3|lake;sky"),
            (99, "'sky'", "5|sky"),
            (0, "", "0|"),
        ] {
            ask(&format!("Give '{}' {percent} @({given})", path.display()));
            // (With the stars taken off, it writes none and shows none.)
            let shows = expected.trim_start_matches('0');
            same("Windows shows its own", shown(&path), shows);
            same(
                "Windows' changes read here",
                read(&read_all(&path).unwrap()),
                expected,
            );
            places(&path);
            // The stars are now in all the places where Explorer keeps them.
            if percent == 99 {
                write_mark(&path, Some(crate::ratings::Mark::Favorite)).unwrap();
                same("marked after Explorer", shown(&path), "4|sky");
                write_mark(&path, None).unwrap();
                same("unmarked after Explorer", shown(&path), "0|sky");
                places(&path);
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }
    #[test]
    fn a_packet_that_describes_nothing_takes_keywords_and_a_mark() {
        const RDF: &str = "xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#'";
        let tags = BTreeSet::from(["sky".to_string()]);
        for old in [
            format!("<r:RDF {RDF}/>"),
            format!("<r:RDF {RDF}></r:RDF>"),
            format!("<x:xmpmeta xmlns:x='adobe:ns:meta/'><r:RDF {RDF}> </r:RDF></x:xmpmeta>"),
        ] {
            let edit = Edit {
                tags: Some(&tags),
                rating: Some(4),
            };
            let new = merge_xmp(Some(old.as_bytes()), edit).unwrap();
            let mut found = BTreeSet::new();
            extract(&Element::parse(&new[..]).unwrap(), &mut found, false);
            assert_eq!((&found, rating_of(&new)), (&tags, Some(4)));
            // None left: no list either.
            let none = merge_xmp(Some(&new), Edit::tags(&BTreeSet::new())).unwrap();
            let text = String::from_utf8(none).unwrap();
            assert!(!text.contains("subject"), "{text}");
            assert_eq!(rating_of(text.as_bytes()), Some(4));
        }
    }
    #[test]
    fn a_broken_image_says_what_is_wrong_and_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let words = BTreeSet::from(["a".to_owned()]);
        for ext in ["png", "jpg", "jpeg", "jfif", "webp"] {
            let path = dir.path().join(format!("a.{ext}"));
            let format = image::ImageFormat::from_extension(ext);
            image::RgbImage::new(40, 40)
                .save_with_format(&path, format.unwrap_or(image::ImageFormat::Jpeg))
                .unwrap();
            let whole = fs::read(&path).unwrap();
            for end in [0, 5, 10, 14, 30, whole.len() / 2] {
                fs::write(&path, &whole[..end]).unwrap();
                let error = |result: Result<()>| format!("{:#}", result.unwrap_err());
                for text in [
                    error(read_all(&path).map(drop)),
                    error(write_mark(&path, Some(crate::ratings::Mark::Elite)).map(drop)),
                    error(write(&path, &words).map(drop)),
                ] {
                    assert!(!text.contains("buffer"), "{ext} {end}: {text}");
                    assert_eq!(text == EMPTY, end == 0, "{ext} {end}: {text}");
                }
                assert_eq!(fs::read(&path).unwrap(), whole[..end]);
                assert!(!sidecar(&path).exists());
            }
        }
    }
    #[test]
    fn keywords_with_any_characters_come_back_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let words: BTreeSet<String> = [
            "a & b",
            "<tag>",
            "</rdf:li>",
            "\"quoted\"",
            "it's",
            "]]>",
            "<!-- x -->",
            "&amp;",
            "&#x41;",
            "a,b",
            "a;b",
            "a|b/c\\d",
            "two  spaces",
            "line\nbreak",
            "tab\there",
            "car\r\nret",
            "%41%",
            "{x}",
            "$1",
            "järvi",
            "ja\u{308}rvi",
            "日本語",
            "😀👩‍👩‍👧",
            "\u{200b}zero",
            "\u{feff}bom",
            "עברית",
            "A",
            "a",
            "x".repeat(1024).as_str(),
            "0",
            "-",
            "<?xpacket end='w'?>",
            "xmp:Rating",
        ]
        .map(String::from)
        .into();
        for ext in ["png", "jpg", "webp", "bmp"] {
            let path = dir.path().join(format!("a.{ext}"));
            image::RgbImage::new(8, 8).save(&path).unwrap();
            // (Windows' own keywords in a JPEG are separated by semicolons,
            // and an IPTC one has room for 64 bytes.)
            let mut words = words.clone();
            if ext == "jpg" {
                assert!(write(&path, &words).is_err());
                words.retain(|w| !w.contains(';') && w.len() <= 64);
            }
            write(&path, &words).unwrap();
            write_mark(&path, Some(crate::ratings::Mark::Elite)).unwrap();
            let now = read_all(&path).unwrap();
            let lost: Vec<_> = words.difference(&now.tags).collect();
            let new: Vec<_> = now.tags.difference(&words).collect();
            assert!(
                lost.is_empty() && new.is_empty(),
                "{ext}: lost {lost:?} new {new:?}"
            );
            assert_eq!(now.rating, Some(5));
            for word in &words {
                let one = BTreeSet::from([word.clone()]);
                write(&path, &one).unwrap();
                assert_eq!(read_all(&path).unwrap().tags, one, "{ext}");
            }
        }
    }
    /// Both changes are in the file when two programs write it at once.
    #[test]
    fn a_change_made_by_another_program_meanwhile_is_read_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let words = BTreeSet::from(["theirs".to_owned()]);
        for name in ["a.jpg", "a.png", "a.webp", "a.bmp"] {
            let path = dir.path().join(name);
            image::RgbImage::new(8, 8).save(&path).unwrap();
            let mark = |others: &mut u32| {
                let edit = Edit {
                    tags: None,
                    rating: Some(5),
                };
                write_with_check(&path, edit, || {
                    if *others > 0 {
                        *others -= 1;
                        let words = (0..=*others).map(|n| format!("theirs {n}"));
                        write(&path, &words.collect()).unwrap();
                        if *others == 0 {
                            write(&path, &BTreeSet::from(["theirs".to_owned()])).unwrap();
                        }
                    }
                })
            };
            let error = mark(&mut 1).unwrap_err();
            assert!(error.is::<Collided>(), "{name}: {error:#}");
            assert_eq!(read_all(&path).unwrap().rating, None, "{name}");
            let mut others = 2;
            again(|| mark(&mut others)).unwrap();
            let now = read_all(&path).unwrap();
            assert_eq!((now.rating, &now.tags), (Some(5), &words), "{name}");
        }
        // Not for ever, and no other error is tried again.
        let mut tries = 0;
        let mut fail = |error: fn() -> anyhow::Error| {
            tries = 0;
            again(|| -> Result<()> {
                tries += 1;
                Err(error())
            })
            .unwrap_err();
            tries
        };
        assert_eq!(fail(|| Collided("changed").into()), 5);
        assert_eq!(fail(|| anyhow::anyhow!("no room")), 1);
    }
    #[test]
    fn a_file_deleted_right_before_it_is_replaced_does_not_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        let place = |path: &Path| {
            let temp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
            let there = || Ok(std::fs::metadata(path).map(drop)?);
            put_in_place(temp, path, there, || Ok(()))
        };
        assert!(place(&path).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        std::fs::write(&path, b"old").unwrap();
        place(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"");
    }
    #[test]
    fn concurrent_image_or_sidecar_edits_abort_before_either_publication() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        let tags = BTreeSet::from(["new".into()]);
        for change_side in [false, true] {
            jpeg(&path);
            let before = fs::read(&path).unwrap();
            let side_before = merge_xmp(None, Edit::tags(&BTreeSet::new())).unwrap();
            fs::write(sidecar(&path), &side_before).unwrap();
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            let result = write_with_check(&path, Edit::tags(&tags), || {
                if change_side {
                    fs::write(sidecar(&path), b"externally changed sidecar").unwrap();
                } else {
                    let mut changed = before.clone();
                    *changed.last_mut().unwrap() ^= 1;
                    fs::write(&path, &changed).unwrap();
                    fs::File::options()
                        .write(true)
                        .open(&path)
                        .unwrap()
                        .set_modified(modified)
                        .unwrap();
                }
            });
            assert!(result.is_err());
            if change_side {
                assert_eq!(fs::read(&path).unwrap(), before);
                assert_eq!(
                    fs::read(sidecar(&path)).unwrap(),
                    b"externally changed sidecar"
                );
            } else {
                assert_ne!(fs::read(&path).unwrap(), before);
                assert_eq!(fs::read(sidecar(&path)).unwrap(), side_before);
            }
        }
    }
    #[test]
    fn invalid_exif_or_unrepresentable_keyword_preserves_original_jpeg() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        jpeg(&path);
        let original = fs::read(&path).unwrap();
        assert!(write(&path, &BTreeSet::from(["one;two".into()])).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        insert(&path, b"Exif\0\0broken");
        let malformed = fs::read(&path).unwrap();
        assert!(write(&path, &BTreeSet::new()).is_err());
        assert_eq!(fs::read(&path).unwrap(), malformed);
    }
    #[test]
    fn keywords_roundtrip_without_changing_pixels() {
        let dir = tempfile::tempdir().unwrap();
        for ext in ["png", "jpg", "webp", "bmp", "tiff"] {
            let path = dir.path().join(format!("test.{ext}"));
            image::RgbImage::from_fn(20, 15, |x, y| {
                image::Rgb([(x * 5) as u8, (y * 8) as u8, 91])
            })
            .save(&path)
            .unwrap();
            let original = image::open(&path).unwrap().to_rgba8();
            let tags = BTreeSet::from(["night & city".into(), "日本語".into()]);
            write(&path, &tags).unwrap();
            assert_eq!(read(&path).unwrap(), tags);
            assert_eq!(image::open(&path).unwrap().to_rgba8(), original);
            write(&path, &BTreeSet::new()).unwrap();
            assert!(read(&path).unwrap().is_empty());
        }
    }
    #[test]
    fn xmp_edit_preserves_other_metadata() {
        let old=b"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='photo' xmlns:dc='http://purl.org/dc/elements/1.1/'><dc:title>Keep me</dc:title><dc:subject><rdf:Bag><rdf:li>old</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>";
        let out = merge_xmp(Some(old), Edit::tags(&BTreeSet::from(["new".into()]))).unwrap();
        assert!(String::from_utf8(out.clone()).unwrap().contains("Keep me"));
        assert!(String::from_utf8(out.clone())
            .unwrap()
            .contains("rdf:about='photo'"));
        let root = Element::parse(out.as_slice()).unwrap();
        let mut tags = BTreeSet::new();
        extract(&root, &mut tags, false);
        assert_eq!(tags, BTreeSet::from(["new".into()]));
    }
    #[test]
    fn damaged_png_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.png");
        fs::write(&path, b"not a PNG").unwrap();
        assert!(write(&path, &BTreeSet::new()).is_err());
        assert_eq!(fs::read(path).unwrap(), b"not a PNG");
    }
    /// Favorite/Elite as `xmp:Rating` in every format: the picture, the
    /// keywords and the other metadata stay, the date modified nearly.
    #[test]
    fn a_mark_is_the_images_rating_and_leaves_the_rest_as_it_is() {
        use crate::ratings::Mark;
        let dir = tempfile::tempdir().unwrap();
        let words = BTreeSet::from(["sky & sea".to_string(), "ñandú".to_string()]);
        let day = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        for ext in ["png", "jpg", "webp", "bmp", "gif", "tiff"] {
            for keywords in [false, true] {
                let path = dir.path().join(format!("{keywords}.{ext}"));
                image::RgbImage::from_fn(9, 7, |x, y| image::Rgb([x as u8 * 9, y as u8, 3]))
                    .save(&path)
                    .unwrap();
                let expected = if keywords {
                    write(&path, &words).unwrap();
                    words.clone()
                } else {
                    BTreeSet::new()
                };
                let file = fs::File::options().write(true).open(&path).unwrap();
                file.set_modified(day).unwrap();
                drop(file);
                let picture = image::open(&path).unwrap().to_rgba8();
                let bytes = fs::read(&path).unwrap();
                // Not marked: nothing to take off, nothing written.
                assert_eq!(write_mark(&path, None).unwrap().1, Wrote::Nothing);
                assert_eq!(fs::read(&path).unwrap(), bytes);
                for (mark, rating) in [
                    (Some(Mark::Favorite), 4),
                    (Some(Mark::Elite), 5),
                    (None, 0),
                    (Some(Mark::Favorite), 4),
                ] {
                    let (now, written) = write_mark(&path, mark).unwrap();
                    let beside = matches!(ext, "bmp" | "gif" | "tiff");
                    let file = crate::identity::capture(&path);
                    let whole = Wrote::Image(file.filter(|_| !beside));
                    let right = if beside { Wrote::Beside } else { whole };
                    assert_eq!(written, right, "{ext}");
                    assert_eq!(now.rating, Some(rating), "{ext}");
                    assert_eq!(read_all(&path).unwrap(), now, "{ext}");
                    assert_eq!(now.tags, expected, "{ext}");
                    assert_eq!(write_mark(&path, mark).unwrap().1, Wrote::Nothing);
                    assert_eq!(image::open(&path).unwrap().to_rgba8(), picture);
                    let modified = fs::metadata(&path).unwrap().modified().unwrap();
                    assert!(modified.duration_since(day).unwrap().as_secs() < 3);
                    assert_eq!(modified > day, !beside, "{ext}: seen as changed");
                    assert_eq!(sidecar(&path).exists(), beside);
                }
                // A keyword save keeps the rating.
                write(&path, &words).unwrap();
                let now = read_all(&path).unwrap();
                assert_eq!((now.rating, &now.tags), (Some(4), &words), "{ext}");
            }
        }
    }
    /// The content decides, as it does when the image is shown.
    #[test]
    fn an_image_named_as_another_format_keeps_its_keywords_and_mark() {
        use crate::ratings::Mark;
        use image::ImageFormat::{Bmp, Gif, Jpeg, Png, WebP};
        let dir = tempfile::tempdir().unwrap();
        let words = BTreeSet::from(["sky".to_string()]);
        for inside in [Png, Jpeg, WebP, Bmp, Gif] {
            for ext in ["png", "jpg", "jpeg", "jfif", "jpe", "webp"] {
                let path = dir.path().join(format!("{inside:?}.{ext}"));
                image::RgbImage::from_fn(9, 7, |x, y| image::Rgb([x as u8 * 9, y as u8, 3]))
                    .save_with_format(&path, inside)
                    .unwrap();
                let what = format!("{inside:?} as {ext}");
                assert_eq!(read_all(&path).unwrap(), Found::default(), "{what}");
                let picture = image::load_from_memory(&fs::read(&path).unwrap()).unwrap();
                write(&path, &words).unwrap();
                assert_ne!(
                    write_mark(&path, Some(Mark::Elite)).unwrap().1,
                    Wrote::Nothing,
                    "{what}"
                );
                let now = read_all(&path).unwrap();
                assert_eq!((now.rating, &now.tags), (Some(5), &words), "{what}");
                let bytes = fs::read(&path).unwrap();
                assert_eq!(image::guess_format(&bytes).unwrap(), inside, "{what}");
                assert_eq!(image::load_from_memory(&bytes).unwrap(), picture, "{what}");
                assert_eq!(sidecar(&path).exists(), matches!(inside, Bmp | Gif));
            }
        }
    }
    /// Windows does not replace a file another program has open: the save
    /// waits for it a while.
    #[cfg(windows)]
    #[test]
    fn a_save_waits_for_a_program_that_has_the_image_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("open.png");
        image::RgbImage::new(4, 4).save(&path).unwrap();
        let open = fs::File::open(&path).unwrap();
        let reader = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            drop(open);
        });
        let (_, wrote) = write_mark(&path, Some(crate::ratings::Mark::Elite)).unwrap();
        assert!(matches!(wrote, Wrote::Image(_)));
        assert_eq!(read_all(&path).unwrap().rating, Some(5));
        reader.join().unwrap();
    }
    #[test]
    fn a_rating_is_found_and_replaced_as_other_programs_write_it() {
        let packet = |attributes: &str, inner: &str| {
            format!(
                "<?xpacket begin='' id='W5M0MpCehiHzreSzNTczkc9d'?><x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='' xmlns:xap='http://ns.adobe.com/xap/1.0/' xmlns:MicrosoftPhoto='http://ns.microsoft.com/photo/1.0/' xmlns:dc='http://purl.org/dc/elements/1.1/' {attributes}>{inner}<dc:subject><rdf:Bag><rdf:li>sky</rdf:li></rdf:Bag></dc:subject></rdf:Description><rdf:Description rdf:about='' xmlns:q='http://ns.adobe.com/xap/1.0/' q:Label='Red'/></rdf:RDF></x:xmpmeta><?xpacket end='w'?>"
            )
        };
        for (attributes, inner, rating) in [
            ("", "", None),
            ("xap:Rating='5'", "", Some(5)),
            ("xap:Rating=' 3.0 '", "", Some(3)),
            ("", "<xap:Rating>4</xap:Rating>", Some(4)),
            ("xap:Rating='-1'", "", Some(-1)),
            ("xap:Rating='many'", "", None),
            // Microsoft's own is a percentage, and another property.
            ("MicrosoftPhoto:Rating='99'", "", None),
            ("MicrosoftPhoto:Rating='99' xap:Rating='5'", "", Some(5)),
            ("", "<xap:Rating/>", None),
        ] {
            let old = packet(attributes, inner);
            assert_eq!(rating_of(old.as_bytes()), rating, "{old}");
            let edit = Edit {
                tags: None,
                rating: Some(4),
            };
            let new = merge_xmp(Some(old.as_bytes()), edit).unwrap();
            let text = std::str::from_utf8(&new).unwrap();
            assert_eq!(rating_of(&new), Some(4), "{text}");
            assert_eq!(
                text.matches("Rating").count(),
                2 + attributes.matches("MicrosoftPhoto").count(),
                "one rating (its start and end): {text}"
            );
            assert!(text.contains("q:Label='Red'") || text.contains("q:Label=\"Red\""));
            assert!(text.contains("<rdf:li>sky</rdf:li>") && text.contains("xpacket end"));
            // The keywords change, the rating stays as it was written.
            let words = BTreeSet::from(["sea".to_string()]);
            let other = merge_xmp(Some(old.as_bytes()), Edit::tags(&words)).unwrap();
            assert_eq!(rating_of(&other), rating);
        }
    }
    /// The steps of `$NOIRVIEW_META/steps.json` ([file, "read" | "write" |
    /// "mark", argument]), for a comparison with another program: what each
    /// gave goes in `results.json`.
    #[test]
    #[ignore = "by hand: a comparison with another program"]
    fn steps_of_a_comparison() {
        let dir = PathBuf::from(std::env::var_os("NOIRVIEW_META").unwrap());
        let steps: Vec<(PathBuf, String, serde_json::Value)> =
            serde_json::from_slice(&fs::read(dir.join("steps.json")).unwrap()).unwrap();
        let said = |found: Found| serde_json::json!({"tags": found.tags, "rating": found.rating});
        let results: Vec<_> = steps
            .into_iter()
            .map(|(path, what, with)| {
                let done = match what.as_str() {
                    "write" => write(&path, &serde_json::from_value(with).unwrap()).map(drop),
                    "mark" => write_mark(
                        &path,
                        match with.as_u64() {
                            Some(5) => Some(crate::ratings::Mark::Elite),
                            Some(_) => Some(crate::ratings::Mark::Favorite),
                            None => None,
                        },
                    )
                    .map(drop),
                    _ => Ok(()),
                };
                match done.and_then(|()| read_all(&path)) {
                    Ok(found) => said(found),
                    Err(e) => serde_json::json!({ "error": format!("{e:#}") }),
                }
            })
            .collect();
        fs::write(
            dir.join("results.json"),
            serde_json::to_vec(&results).unwrap(),
        )
        .unwrap();
    }
    #[test]
    fn a_mark_leaves_the_keywords_of_a_jpegs_exif_and_iptc_alone() {
        use crate::ratings::Mark;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        jpeg(&path);
        write(&path, &BTreeSet::from(["sky".to_string()])).unwrap();
        let parts = |path: &Path| {
            let data = fs::read(path).unwrap();
            let (parts, scan) = jpeg_parts(&data).unwrap();
            let other: Vec<Vec<u8>> = parts
                .iter()
                .filter(|p| !p.body.starts_with(JPEG_XMP))
                .map(|p| p.raw.to_vec())
                .chain([scan.to_vec()])
                .collect();
            (parts.len(), other)
        };
        let before = parts(&path);
        assert!(matches!(
            write_mark(&path, Some(Mark::Elite)).unwrap().1,
            Wrote::Image(Some(_))
        ));
        assert_eq!(parts(&path), before);
        // With an `.xmp` beside it, both say so, and the `.xmp` counts.
        fs::write(
            sidecar(&path),
            merge_xmp(None, Edit::tags(&BTreeSet::from(["beside".into()]))).unwrap(),
        )
        .unwrap();
        assert_eq!(read_all(&path).unwrap().rating, None);
        write_mark(&path, Some(Mark::Favorite)).unwrap();
        let now = read_all(&path).unwrap();
        assert_eq!(now.rating, Some(4));
        assert_eq!(now.tags, BTreeSet::from(["beside".to_string()]));
        fs::remove_file(sidecar(&path)).unwrap();
        let now = read_all(&path).unwrap();
        assert_eq!(now.rating, Some(4));
        assert_eq!(now.tags, BTreeSet::from(["sky".to_string()]));
    }
}

#[cfg(test)]
mod streaming_tests {
    use super::*;
    use std::io::{Read, Seek, SeekFrom, Write};
    struct CountReads<R> {
        inner: R,
        bytes: usize,
    }
    impl<R: Read> Read for CountReads<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.bytes += n;
            Ok(n)
        }
    }
    impl<R: Seek> Seek for CountReads<R> {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }
    #[test]
    fn png_keywords_after_large_image_payload_are_read_without_scanning_pixels() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(PNG_SIG).unwrap();
        let payload = 512 * 1024 * 1024u32;
        file.write_all(&payload.to_be_bytes()).unwrap();
        file.write_all(b"IDAT").unwrap();
        file.seek(SeekFrom::Start(16 + payload as u64 + 4)).unwrap();
        let tags = BTreeSet::from(["large image".into()]);
        let xmp = merge_xmp(None, Edit::tags(&tags)).unwrap();
        let mut body = XMP_KEY.as_bytes().to_vec();
        body.extend_from_slice(&[0, 0, 0, 0, 0]);
        body.extend_from_slice(&xmp);
        let mut trailer = vec![];
        chunk(&mut trailer, b"iTXt", &body);
        chunk(&mut trailer, b"IEND", &[]);
        file.write_all(&trailer).unwrap();
        file.rewind().unwrap();
        let mut reader = CountReads {
            inner: file,
            bytes: 0,
        };
        let result = png_stream(&mut reader).unwrap().unwrap();
        let root = Element::parse(result.as_slice()).unwrap();
        let mut extracted = BTreeSet::new();
        extract(&root, &mut extracted, false);
        assert_eq!(extracted, tags);
        assert!(
            reader.bytes < 4096,
            "read {} bytes of compressed data",
            reader.bytes
        );
    }
    #[test]
    fn jpeg_indexing_stops_at_the_compressed_scan() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"\xff\xd8\xff\xda").unwrap();
        file.set_len(512 * 1024 * 1024).unwrap();
        file.rewind().unwrap();
        let mut reader = CountReads {
            inner: file,
            bytes: 0,
        };
        let (xmp, tags) = jpeg_stream(&mut reader).unwrap();
        assert!(xmp.is_none() && tags.is_empty());
        assert_eq!(reader.bytes, 4);
    }
    #[test]
    fn iptc_indexing_reads_headers_only_and_bounds_aggregate_metadata() {
        let tags = BTreeSet::from(["järvi".into()]);
        let iptc = crate::iptc::write(&[], &tags).unwrap();
        let mut headers = b"\xff\xd8".to_vec();
        jpeg_app(&mut headers, 0xed, &iptc.bodies[0]).unwrap();
        headers.extend_from_slice(b"\xff\xda");
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&headers).unwrap();
        file.set_len(512 * 1024 * 1024).unwrap();
        file.rewind().unwrap();
        let mut reader = CountReads {
            inner: file,
            bytes: 0,
        };
        assert_eq!(jpeg_stream(&mut reader).unwrap().1, tags);
        assert_eq!(reader.bytes, headers.len());
        let mut headers = b"\xff\xd8".to_vec();
        for _ in 0..65 {
            jpeg_app(&mut headers, 0xed, &[0; 65533]).unwrap();
        }
        headers.extend_from_slice(b"\xff\xda");
        let mut reader = CountReads {
            inner: std::io::Cursor::new(headers),
            bytes: 0,
        };
        assert!(jpeg_stream(&mut reader)
            .unwrap_err()
            .to_string()
            .contains("4 MiB"));
        assert!(reader.bytes <= MAX_XMP_BYTES as usize + 400);
    }
    #[test]
    fn webp_indexing_seeks_over_large_image_chunks() {
        let mut file = tempfile::tempfile().unwrap();
        let payload = 512 * 1024 * 1024u32;
        let tags = BTreeSet::from(["webp".into()]);
        let xmp = merge_xmp(None, Edit::tags(&tags)).unwrap();
        let padding = xmp.len() % 2;
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(4 + 8 + payload + 8 + xmp.len() as u32 + padding as u32).to_le_bytes())
            .unwrap();
        file.write_all(b"WEBPVP8 ").unwrap();
        file.write_all(&payload.to_le_bytes()).unwrap();
        file.seek(SeekFrom::Start(20 + payload as u64)).unwrap();
        file.write_all(b"XMP ").unwrap();
        file.write_all(&(xmp.len() as u32).to_le_bytes()).unwrap();
        file.write_all(&xmp).unwrap();
        if padding == 1 {
            file.write_all(&[0]).unwrap();
        }
        file.rewind().unwrap();
        let mut reader = CountReads {
            inner: file,
            bytes: 0,
        };
        assert_eq!(webp_stream(&mut reader).unwrap().unwrap(), xmp);
        assert!(reader.bytes < 4096);
    }
    #[test]
    fn oversized_xmp_is_rejected_without_allocating_the_payload() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(PNG_SIG).unwrap();
        let length = 16 * 1024 * 1024u32;
        file.write_all(&length.to_be_bytes()).unwrap();
        file.write_all(b"iTXtXML:com.adobe.xmp\0").unwrap();
        file.set_len(16 + length as u64 + 4).unwrap();
        file.rewind().unwrap();
        let mut reader = CountReads {
            inner: file,
            bytes: 0,
        };
        assert!(png_stream(&mut reader).is_err());
        assert!(reader.bytes < 100);
    }
}
