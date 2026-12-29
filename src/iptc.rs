//! JPEG Photoshop image resources and IPTC-IIM keywords. Unrelated data stays opaque.
use anyhow::{ensure, Context, Result};
use std::collections::BTreeSet;

pub const PHOTOSHOP: &[u8] = b"Photoshop 3.0\0";
const IPTC: u16 = 0x0404;
const DIGEST: u16 = 0x0425;
const UTF8: &[u8] = b"\x1b%G";

struct Resource<'a> {
    id: u16,
    prefix: &'a [u8],
    data: &'a [u8],
    raw: &'a [u8],
}

fn resources(body: &[u8]) -> Result<Vec<Resource<'_>>> {
    ensure!(body.starts_with(PHOTOSHOP), "Unsupported Photoshop header");
    let mut pos = PHOTOSHOP.len();
    let mut result = Vec::new();
    while pos < body.len() {
        let start = pos;
        ensure!(
            body.get(pos..pos + 4) == Some(b"8BIM"),
            "Invalid Photoshop resource signature; original preserved"
        );
        let id = u16::from_be_bytes(
            body.get(pos + 4..pos + 6)
                .context("Truncated Photoshop resource ID")?
                .try_into()?,
        );
        pos += 6;
        let name_len = 1 + *body.get(pos).context("Truncated Photoshop resource name")? as usize;
        pos += name_len + name_len % 2;
        let prefix = body
            .get(start..pos)
            .context("Truncated Photoshop resource name")?;
        let length = u32::from_be_bytes(
            body.get(pos..pos + 4)
                .context("Truncated Photoshop resource length")?
                .try_into()?,
        ) as usize;
        pos += 4;
        let end = pos
            .checked_add(length)
            .context("Photoshop resource overflow")?;
        let data = body
            .get(pos..end)
            .context("Truncated Photoshop resource data")?;
        pos = end
            .checked_add(length % 2)
            .context("Photoshop padding overflow")?;
        let raw = body
            .get(start..pos)
            .context("Truncated Photoshop resource padding")?;
        result.push(Resource {
            id,
            prefix,
            data,
            raw,
        });
    }
    Ok(result)
}

struct Dataset<'a> {
    record: u8,
    number: u8,
    data: &'a [u8],
    raw: &'a [u8],
}

fn datasets(bytes: &[u8]) -> Result<Vec<Dataset<'_>>> {
    datasets_with(bytes, false)
}
/// `lenient` (reading only): a broken dataset at the end is left out and the
/// ones before it are read; writing keeps refusing such a block.
fn datasets_with(bytes: &[u8], lenient: bool) -> Result<Vec<Dataset<'_>>> {
    let mut pos = 0;
    let mut result = Vec::new();
    while pos < bytes.len() {
        // Zero bytes after the last dataset pad the block (many writers).
        if bytes[pos..].iter().all(|b| *b == 0) {
            break;
        }
        match dataset_at(bytes, pos) {
            Ok((dataset, end)) => {
                result.push(dataset);
                pos = end;
            }
            Err(e) if lenient && !result.is_empty() && is_truncation(&e) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(result)
}
fn is_truncation(e: &anyhow::Error) -> bool {
    e.to_string().starts_with("Truncated IPTC")
}
fn dataset_at(bytes: &[u8], mut pos: usize) -> Result<(Dataset<'_>, usize)> {
    {
        let start = pos;
        let header = bytes.get(pos..pos + 5).context("Truncated IPTC dataset")?;
        ensure!(
            header[0] == 0x1c,
            "Invalid IPTC dataset marker; original preserved"
        );
        let record = header[1];
        let number = header[2];
        let encoded = u16::from_be_bytes([header[3], header[4]]);
        pos += 5;
        let length = if encoded & 0x8000 == 0 {
            encoded as usize
        } else {
            let count = (encoded & 0x7fff) as usize;
            ensure!((1..=4).contains(&count), "Unsupported IPTC extended length");
            let value = bytes
                .get(pos..pos + count)
                .context("Truncated IPTC extended length")?;
            pos += count;
            value
                .iter()
                .fold(0usize, |length, byte| (length << 8) | *byte as usize)
        };
        let end = pos.checked_add(length).context("IPTC dataset overflow")?;
        let data = bytes
            .get(pos..end)
            .context("Truncated IPTC dataset value")?;
        Ok((
            Dataset {
                record,
                number,
                data,
                raw: &bytes[start..end],
            },
            end,
        ))
    }
}

fn utf8_declared(items: &[Dataset<'_>]) -> Result<bool> {
    let mut charset = None;
    for item in items.iter().filter(|d| (d.record, d.number) == (1, 90)) {
        ensure!(
            charset.is_none(),
            "Duplicate IPTC character-set declarations; original preserved"
        );
        ensure!(
            item.data == UTF8,
            "Unsupported IPTC character encoding; original preserved"
        );
        charset = Some(true);
    }
    Ok(charset.unwrap_or(false))
}

/// The letters of Windows-1252 at 0x80..0xa0; the rest are as in Unicode.
const WESTERN: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];
/// Text of no declared character set: UTF-8 if it is that (other text hardly
/// ever is by chance), else the Windows-1252 of older programs.
fn undeclared(data: &[u8]) -> String {
    match std::str::from_utf8(data) {
        Ok(text) => text.into(),
        Err(_) => (data.iter())
            .map(|b| match b {
                0x80..0xa0 => WESTERN[usize::from(b - 0x80)],
                b => char::from(*b),
            })
            .collect(),
    }
}
/// `text` as `undeclared` reads it from Windows-1252, if it can be that.
fn western(text: &str) -> Option<Vec<u8>> {
    let bytes = (text.chars())
        .map(|c| match u8::try_from(c) {
            Ok(b) if !(0x80..0xa0).contains(&b) => Some(b),
            _ => (WESTERN.iter().position(|w| *w == c)).map(|n| 0x80 + n as u8),
        })
        .collect::<Option<Vec<u8>>>()?;
    (undeclared(&bytes) == text).then_some(bytes)
}

fn keywords(items: &[Dataset<'_>]) -> Result<BTreeSet<String>> {
    let utf8 = utf8_declared(items)?;
    let mut tags = BTreeSet::new();
    for item in items.iter().filter(|d| (d.record, d.number) == (2, 25)) {
        let word = if utf8 {
            std::str::from_utf8(item.data)
                .context("Invalid UTF-8 IPTC keyword; original preserved")?
                .to_owned()
        } else {
            undeclared(item.data)
        };
        ensure!(
            !word.contains('\0'),
            "NUL in IPTC keyword; original preserved"
        );
        ensure!(
            word.chars()
                .all(|c| c >= ' ' || matches!(c, '\t' | '\n' | '\r')),
            "Control or legacy escape sequence in IPTC keyword; original preserved"
        );
        if !word.trim().is_empty() {
            tags.insert(word.trim().into());
        }
    }
    Ok(tags)
}

/// Resources over 64 KiB go on in the next segment (as Photoshop writes them):
/// `None` when each of the segments is whole by itself.
fn joined(bodies: &[&[u8]]) -> Option<Vec<u8>> {
    if bodies.len() < 2 || bodies.iter().all(|body| resources(body).is_ok()) {
        return None;
    }
    let mut whole = PHOTOSHOP.to_vec();
    for body in bodies {
        whole.extend_from_slice(body.strip_prefix(PHOTOSHOP)?);
    }
    resources(&whole).is_ok().then_some(whole)
}
/// The keywords in an image's Photoshop segments.
pub fn read(bodies: &[&[u8]]) -> Result<Option<BTreeSet<String>>> {
    if let Some(whole) = joined(bodies) {
        return read(&[&whole]);
    }
    let mut parsed = vec![];
    for body in bodies {
        parsed.extend(resources(body)?);
    }
    let mut tags = None;
    for resource in parsed.iter().filter(|r| r.id == IPTC) {
        ensure!(tags.is_none(), "{}", crate::metadata::twice("IPTC"));
        tags = Some(keywords(&datasets_with(resource.data, true)?)?);
    }
    Ok(tags)
}

fn dataset(out: &mut Vec<u8>, record: u8, number: u8, data: &[u8]) -> Result<()> {
    ensure!(data.len() <= 0x7fff, "IPTC dataset exceeds capacity");
    out.extend_from_slice(&[0x1c, record, number]);
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(data);
    Ok(())
}

fn edit_iim(old: &[u8], tags: &BTreeSet<String>) -> Result<Vec<u8>> {
    let items = datasets(old)?;
    // Even replacement must not silently discard words that cannot be read.
    keywords(&items)?;
    let utf8 = utf8_declared(&items)?;
    ensure!(
        tags.iter()
            .all(|s| s.len() <= crate::metadata::JPEG_TAG_BYTES),
        "IPTC keywords must fit 64 UTF-8 bytes each; original preserved"
    );
    // A declaration applies to every text of the block: those that stay (a
    // caption, a name) must not become something else by it.
    let mut declare = !utf8 && tags.iter().any(|s| !s.is_ascii());
    let mut words: Vec<Vec<u8>> = tags.iter().map(|t| t.as_bytes().to_vec()).collect();
    if declare {
        let mut others = items.iter().filter(|d| (d.record, d.number) != (2, 25));
        ensure!(
            others
                .clone()
                .all(|d| !d.data.iter().any(|b| matches!(b, 0x1b | 0x0e | 0x0f))),
            "Cannot add UTF-8 IPTC keywords beside escaped metadata; original preserved"
        );
        if others.any(|d| std::str::from_utf8(d.data).is_err()) {
            // The new words are written as the old texts are.
            words = (tags.iter().map(|t| western(t)).collect::<Option<_>>()).context(
                "This image has old IPTC texts (such as a caption) of which it does not say the character set, and these keywords cannot be written beside them; original preserved",
            )?;
            declare = false;
        }
    }
    let mut out = Vec::new();
    if declare {
        dataset(&mut out, 1, 90, UTF8)?;
    }
    if old.is_empty() {
        dataset(&mut out, 2, 0, &[0, 4])?;
    }
    // Retain every other dataset byte-for-byte, including extended lengths.
    let mut inserted = false;
    for item in &items {
        if !inserted && item.record >= 2 && (item.record > 2 || item.number >= 25) {
            for word in &words {
                dataset(&mut out, 2, 25, word)?;
            }
            inserted = true;
        }
        if (item.record, item.number) != (2, 25) {
            out.extend_from_slice(item.raw);
        }
    }
    if !inserted {
        for word in &words {
            dataset(&mut out, 2, 25, word)?;
        }
    }
    Ok(out)
}

fn resource(out: &mut Vec<u8>, prefix: &[u8], data: &[u8]) {
    out.extend_from_slice(prefix);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
}

#[derive(Debug)]
pub struct Edited {
    /// One entry for each original Photoshop APP13, and optionally a new last one.
    pub bodies: Vec<Vec<u8>>,
    pub digest: Option<String>,
}

pub fn write(bodies: &[&[u8]], tags: &BTreeSet<String>) -> Result<Edited> {
    let Some(whole) = joined(bodies) else {
        let edited = edit(bodies, tags)?;
        ensure!(
            edited.bodies.iter().all(|body| body.len() <= SEGMENT),
            "IPTC exceeds JPEG APP13 capacity; original preserved"
        );
        return Ok(edited);
    };
    let edited = edit(&[&whole], tags)?;
    let bodies = edited.bodies[0][PHOTOSHOP.len()..]
        .chunks(SEGMENT - PHOTOSHOP.len())
        .map(|part| [PHOTOSHOP, part].concat())
        .collect();
    Ok(Edited { bodies, ..edited })
}
/// The most a JPEG segment takes.
const SEGMENT: usize = 65533;
fn edit(bodies: &[&[u8]], tags: &BTreeSet<String>) -> Result<Edited> {
    let parsed = bodies
        .iter()
        .map(|body| resources(body))
        .collect::<Result<Vec<_>>>()?;
    let mut old = None;
    let mut digest_seen = false;
    for r in parsed.iter().flatten() {
        if r.id == IPTC {
            ensure!(
                old.is_none(),
                "Duplicate Photoshop IPTC resources; original preserved"
            );
            old = Some(r.data);
        } else if r.id == DIGEST {
            ensure!(
                !digest_seen && r.data.len() == 16,
                "Invalid or duplicate Photoshop IPTC digest; original preserved"
            );
            digest_seen = true;
        }
    }
    ensure!(
        !digest_seen || old.is_some(),
        "Photoshop IPTC digest has no IPTC resource; original preserved"
    );
    if old.is_none() && tags.is_empty() {
        return Ok(Edited {
            bodies: bodies.iter().map(|b| b.to_vec()).collect(),
            digest: None,
        });
    }
    let iim = edit_iim(old.unwrap_or_default(), tags)?;
    let digest = md5::compute(&iim);
    let mut rewritten = Vec::new();
    for group in &parsed {
        let mut out = PHOTOSHOP.to_vec();
        for r in group {
            let new_data = match r.id {
                IPTC => iim.as_slice(),
                DIGEST => digest.0.as_slice(),
                _ => r.data,
            };
            if new_data == r.data {
                out.extend_from_slice(r.raw);
            } else {
                resource(&mut out, r.prefix, new_data);
            }
        }
        rewritten.push(out);
    }
    if old.is_none() {
        let mut out = PHOTOSHOP.to_vec();
        resource(&mut out, b"8BIM\x04\x04\0\0", &iim);
        rewritten.push(out);
    }
    Ok(Edited {
        bodies: rewritten,
        digest: Some(format!("{digest:x}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn read(body: &[u8]) -> Result<Option<BTreeSet<String>>> {
        super::read(&[body])
    }
    fn words(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|s| s.to_string()).collect()
    }
    fn body(iim: &[u8]) -> Vec<u8> {
        let mut out = PHOTOSHOP.to_vec();
        resource(&mut out, b"8BIM\x04\x04\0\0", iim);
        out
    }
    #[test]
    fn unicode_create_replace_remove_and_idempotent_save() {
        let tags = words(&["järvi", "日本語", "😀", "two words"]);
        let first = write(&[], &tags).unwrap();
        assert_eq!(read(&first.bodies[0]).unwrap(), Some(tags.clone()));
        let same = write(&[&first.bodies[0]], &tags).unwrap();
        assert_eq!(same.bodies, first.bodies);
        let second = write(&[&first.bodies[0]], &words(&["korvattu"])).unwrap();
        assert_eq!(read(&second.bodies[0]).unwrap(), Some(words(&["korvattu"])));
        let cleared = write(&[&second.bodies[0]], &BTreeSet::new()).unwrap();
        assert_eq!(read(&cleared.bodies[0]).unwrap(), Some(BTreeSet::new()));
        assert!(write(&[], &BTreeSet::new()).unwrap().bodies.is_empty());
    }
    #[test]
    fn resources_that_go_on_in_the_next_segment_are_read_and_written() {
        let mut whole = PHOTOSHOP.to_vec();
        let picture: Vec<u8> = (0..150_000u32).map(|n| (n % 251) as u8).collect();
        resource(&mut whole, b"8BIM\x04\x0c\0\0", &picture);
        let mut iim = Vec::new();
        dataset(&mut iim, 2, 25, b"sky").unwrap();
        resource(&mut whole, b"8BIM\x04\x04\0\0", &iim);
        let split = |whole: &[u8]| -> Vec<Vec<u8>> {
            let parts = whole[PHOTOSHOP.len()..].chunks(65_000);
            parts.map(|part| [PHOTOSHOP, part].concat()).collect()
        };
        let parts = split(&whole);
        let mut bodies: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        assert_eq!(bodies.len(), 3);
        assert_eq!(super::read(&bodies).unwrap(), Some(words(&["sky"])));
        for tags in [words(&["järvi", "sky"]), words(&[])] {
            let edit = write(&bodies, &tags).unwrap();
            assert!(edit.bodies.iter().all(|b| b.len() <= SEGMENT));
            let new: Vec<&[u8]> = edit.bodies.iter().map(Vec::as_slice).collect();
            assert_eq!(super::read(&new).unwrap(), Some(tags));
            let whole = joined(&new).unwrap();
            assert_eq!(resources(&whole).unwrap()[0].data, picture);
        }
        // One is missing: nothing is guessed.
        bodies.remove(1);
        assert!(super::read(&bodies).is_err());
        assert!(write(&bodies, &words(&["a"])).is_err());
    }
    #[test]
    fn preserve_named_odd_resources_extended_datasets_and_update_existing_digest() {
        let mut iim = Vec::new();
        dataset(&mut iim, 1, 90, UTF8).unwrap();
        dataset(&mut iim, 2, 25, b"old").unwrap();
        // An unrelated caption with an extended length is kept verbatim.
        let caption = [
            b"\x1c\x02\x78\x80\x04\0\0\0\x05".as_slice(),
            "ää!".as_bytes(),
        ]
        .concat();
        iim.extend_from_slice(&caption);
        let mut original = body(&iim);
        let keep_start = original.len();
        resource(&mut original, b"8BIM\x04\x0f\x03ICC", b"odd");
        let keep = original[keep_start..].to_vec();
        resource(&mut original, b"8BIM\x04\x25\0\0", &[0; 16]);
        let edit = write(&[&original], &words(&["uusi"])).unwrap();
        let parsed = resources(&edit.bodies[0]).unwrap();
        assert_eq!(parsed[1].raw, keep);
        let fields = datasets(parsed[0].data).unwrap();
        assert_eq!(
            fields.iter().find(|d| d.number == 120).unwrap().raw,
            caption
        );
        assert_eq!(parsed[2].data, md5::compute(parsed[0].data).0);
        assert_eq!(
            edit.digest.unwrap(),
            format!("{:x}", md5::compute(parsed[0].data))
        );
    }
    #[test]
    fn words_of_no_declared_character_set_are_read_and_replaced() {
        let mut iim = Vec::new();
        dataset(&mut iim, 2, 25, b"ASCII").unwrap();
        let ascii = body(&iim);
        assert_eq!(read(&ascii).unwrap(), Some(words(&["ASCII"])));
        let edit = write(&[&ascii], &words(&["järvi"])).unwrap();
        assert_eq!(read(&edit.bodies[0]).unwrap(), Some(words(&["järvi"])));
        for raw in [b"j\xe4rvi \x96 5 \x80".as_slice(), "järvi – 5 €".as_bytes()] {
            let mut iim = Vec::new();
            dataset(&mut iim, 2, 25, raw).unwrap();
            let old = body(&iim);
            assert_eq!(read(&old).unwrap(), Some(words(&["järvi – 5 €"])));
            for tags in [words(&[]), words(&["järvi – 5 €", "日本"]), words(&["a"])] {
                let edit = write(&[&old], &tags).unwrap();
                assert_eq!(read(&edit.bodies[0]).unwrap(), Some(tags));
            }
        }
        for text in ["järvi", "Šakki „1“ – 5 €", "a", "ÿ\u{a0}"] {
            assert_eq!(undeclared(&western(text).unwrap()), text);
        }
        // Not of that set, and what would be read as something else.
        assert_eq!(western("日本"), None);
        assert_eq!(western("Ã¤"), None);
    }
    #[test]
    fn legacy_caption_is_not_reinterpreted_by_a_new_charset() {
        // ISO-2022 escape/shift sequences can be entirely 7-bit: ASCII byte
        // admission alone must not reinterpret them as ordinary UTF-8 text.
        let captions = [
            b"ol\xe9".as_slice(),
            "olé".as_bytes(),
            b"\x1b$B;3\x1b(B",
            b"\x0eAB\x0f",
        ];
        for (n, caption) in captions.into_iter().enumerate() {
            let mut iim = Vec::new();
            dataset(&mut iim, 2, 25, b"old").unwrap();
            dataset(&mut iim, 2, 120, caption).unwrap();
            let original = body(&iim);
            // As the caption is; or said to be UTF-8, if the caption is.
            let more = write(&[&original], &words(&["ää"]));
            assert_eq!(more.is_ok(), n < 2);
            if let Ok(more) = more {
                assert_eq!(read(&more.bodies[0]).unwrap(), Some(words(&["ää"])));
                let parsed = resources(&more.bodies[0]).unwrap();
                let fields = datasets(parsed[0].data).unwrap();
                assert_eq!(utf8_declared(&fields).unwrap(), n == 1);
                let kept = fields.iter().find(|d| d.number == 120).unwrap();
                assert_eq!(kept.data, caption);
            }
            let japanese = write(&[&original], &words(&["日本"]));
            assert_eq!(japanese.is_ok(), n == 1);
            let ascii = write(&[&original], &words(&["new"])).unwrap();
            let parsed = resources(&ascii.bodies[0]).unwrap();
            let fields = datasets(parsed[0].data).unwrap();
            assert!(!utf8_declared(&fields).unwrap());
            assert_eq!(
                fields.iter().find(|d| d.number == 120).unwrap().data,
                caption
            );
        }
    }
    #[test]
    fn malformed_lengths_encodings_duplicate_fields_and_resources_fail() {
        let mut valid = Vec::new();
        dataset(&mut valid, 1, 90, UTF8).unwrap();
        dataset(&mut valid, 2, 25, b"hello").unwrap();
        let original = body(&valid);
        for length in 1..original.len() {
            if length == PHOTOSHOP.len() {
                continue;
            }
            assert!(
                read(&original[..length]).is_err(),
                "accepted truncation {length}"
            );
        }
        for bad in [
            b"\x1c\x02\x19\x80\x00".as_slice(),
            b"\x1c\x02\x19\x80\x05\0\0\0\0\0",
            b"\x1c\x02\x19\x80\x04\xff\xff\xff\xff",
            b"\x1c\x01\x5a\0\x03\x1b-A",
            b"\x1c\x01\x5a\0\x03\x1b%G\x1c\x02\x19\0\x01\xff",
            b"\x1c\x02\x19\0\x01\0",
            b"\x1c\x02\x19\0\x03\x1b$B",
            b"\x1c\x02\x19\0\x03\x0eA\x0f",
        ] {
            assert!(read(&body(bad)).is_err());
        }
        let mut duplicate = valid.clone();
        dataset(&mut duplicate, 1, 90, UTF8).unwrap();
        assert!(read(&body(&duplicate)).is_err());
        let mut duplicate = original.clone();
        duplicate.extend_from_slice(&original[PHOTOSHOP.len()..]);
        assert!(read(&duplicate).is_err());
        assert!(write(&[&original, &original], &words(&["new"])).is_err());
    }
    #[test]
    fn zero_padding_and_a_broken_last_dataset_still_read_the_keywords() {
        let mut valid = Vec::new();
        dataset(&mut valid, 1, 90, UTF8).unwrap();
        dataset(&mut valid, 2, 25, b"hello").unwrap();
        let mut padded = valid.clone();
        padded.extend_from_slice(&[0, 0, 0]);
        assert_eq!(read(&body(&padded)).unwrap(), Some(words(&["hello"])));
        // A cut-off dataset at the end: the keywords before it are read, but
        // a save refuses to rewrite the block.
        let mut cut = valid.clone();
        cut.extend_from_slice(b"\x1c\x02\x19\0\x09half");
        assert_eq!(read(&body(&cut)).unwrap(), Some(words(&["hello"])));
        assert!(write(&[&body(&cut)], &words(&["new"])).is_err());
    }
    #[test]
    fn byte_capacity_and_multiple_photoshop_segments_are_bounded() {
        assert!(write(&[], &words(&[&"ä".repeat(32)])).is_ok());
        assert!(write(&[], &words(&[&"ä".repeat(33)])).is_err());
        let tags = (0..1100)
            .map(|i| format!("{i:04}{}", "x".repeat(60)))
            .collect();
        assert!(write(&[], &tags).unwrap_err().to_string().contains("APP13"));
        let mut unrelated = PHOTOSHOP.to_vec();
        resource(&mut unrelated, b"8BIM\x04\x0f\0\0", b"ICC");
        let first = write(&[], &words(&["old"])).unwrap();
        let edit = write(&[&unrelated, &first.bodies[0]], &words(&["new"])).unwrap();
        assert_eq!(edit.bodies[0], unrelated);
        assert_eq!(read(&edit.bodies[1]).unwrap(), Some(words(&["new"])));
    }
}
