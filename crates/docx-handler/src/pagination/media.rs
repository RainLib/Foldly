//! Preserve the original ZIP media order used by existing mask jobs. No pixels
//! are decoded here. The caller receives the original bytes and header sizes.
use handler_common::HandlerError;
use oxml::OxmlPackage;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read, Write};
use std::path::Path;

#[derive(Default)]
pub(super) struct Catalog {
    by_part: HashMap<String, usize>,
    pub files: Vec<Value>,
}

// Prefer the current filename when it happens to look like an old alias.
// Old jobs also use "embedded_N.ext", "media_N_..." and OSS-prefixed names.
fn selected_indices(names: &[String], index: &HashMap<String, usize>) -> HashSet<usize> {
    names
        .iter()
        .filter_map(|request| {
            let name = request.rsplit(['/', '\\']).next()?.to_lowercase();
            if let Some(&id) = index.get(&name) {
                return Some(id);
            }
            if let Some(rest) = name.strip_prefix("embedded_") {
                if let Some(id) = rest.split(['.', '_']).next().and_then(|s| s.parse().ok()) {
                    return Some(id);
                }
            }
            if let Some((number, _)) = name.strip_prefix("media_").and_then(|n| n.split_once('_')) {
                if let Ok(id) = number.parse() {
                    return Some(id);
                }
            }
            name.match_indices(['-', '_'])
                .find_map(|(pos, _)| index.get(&name[pos + 1..]).copied())
        })
        .collect()
}

fn dimensions(prefix: &[u8]) -> Option<(i32, i32)> {
    if !prefix.starts_with(b"\x89PNG\r\n\x1a\n") && !prefix.starts_with(b"\xff\xd8\xff") {
        return None;
    }
    let size = imagesize::blob_size(prefix).ok()?;
    Some((size.width.try_into().ok()?, size.height.try_into().ok()?))
}

impl Catalog {
    pub fn read(
        package: &OxmlPackage,
        output: Option<&Path>,
        names: &[String],
    ) -> Result<Self, HandlerError> {
        let failed = || HandlerError::OperationFailed("Cannot export DOCX media".into());
        let mut catalog = Self::default();
        let mut used = HashMap::new();
        let mut parts = Vec::new();
        if let Some(dir) = output {
            std::fs::create_dir_all(dir).map_err(|_| failed())?;
        }
        for part in package.source_parts() {
            let lower = part.to_ascii_lowercase();
            if !lower.starts_with("word/media/")
                || !matches!(lower.rsplit('.').next(), Some("png" | "jpg" | "jpeg"))
            {
                continue;
            }
            let original = part.rsplit('/').next().ok_or_else(failed)?;
            if original.is_empty()
                || original.contains(['\\', ':', '\0'])
                || catalog.by_part.contains_key(part)
            {
                return Err(failed());
            }
            let index = parts.len() + 1;
            let mut name = original.to_owned();
            while used.contains_key(&name.to_lowercase()) {
                name = format!("embedded_{index}_{name}");
            }
            used.insert(name.to_lowercase(), index);
            catalog.by_part.insert(part.clone(), parts.len());
            parts.push((part, name, index));
        }
        let selected = selected_indices(names, &used);
        for (part, name, index) in parts {
            let output = output.filter(|_| names.is_empty() || selected.contains(&index));
            let (length, dimensions) = package
                .stream_part(part, |size, source| {
                    // A metadata request or non-selected image only needs the header.
                    // Keep the prefix for export, then copy the rest without decoding.
                    let mut prefix = Vec::new();
                    source.take(64 * 1024).read_to_end(&mut prefix)?;
                    let mut dimensions = dimensions(&prefix);
                    if let Some(dir) = output {
                        let mut file = tempfile::NamedTempFile::new_in(dir)?;
                        file.write_all(&prefix)?;
                        let written = prefix.len() as u64 + std::io::copy(source, &mut file)?;
                        if written != size {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "Invalid media length",
                            ));
                        }
                        // APP/EXIF blocks can push a JPEG's SOF marker past the prefix.
                        // Seek in the temporary file instead of buffering the entire image.
                        if dimensions.is_none()
                            && size > prefix.len() as u64
                            && prefix.starts_with(b"\xff\xd8\xff")
                        {
                            dimensions = imagesize::reader_size(BufReader::new(file.reopen()?))
                                .ok()
                                .and_then(|size| {
                                    Some((
                                        size.width.try_into().ok()?,
                                        size.height.try_into().ok()?,
                                    ))
                                });
                        }
                        file.persist(dir.join(&name))?;
                    }
                    Ok((size, dimensions))
                })
                .map_err(|_| failed())?;
            let mut entry = json!({"name":name,"image_index":index,"part":part,
                "width":dimensions.map(|d|d.0),"height":dimensions.map(|d|d.1),"size_bytes":length});
            if output.is_some() {
                entry["file_path"] = json!(name);
            }
            catalog.files.push(entry);
        }
        Ok(catalog)
    }

    pub fn get(&self, target: &str) -> Option<&Value> {
        self.by_part.get(target).map(|&idx| &self.files[idx])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_without_pixels_needs_no_raster_allocation() {
        let header=b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x5d\xc0\x00\x00\x5d\xc0\x08\x02\x00\x00\x00";
        assert_eq!(dimensions(header), Some((24000, 24000)));
        assert_eq!(dimensions(b"invalid"), None);
    }

    #[test]
    fn exact_match_precedes_suffix_and_legacy_aliases() {
        let index = HashMap::from([
            ("img.jpg".into(), 1),
            ("embedded_2_img.jpg".into(), 2),
            ("third.png".into(), 3),
        ]);
        for (name, id) in [
            ("embedded_2_img.jpg", 2),
            ("embedded_2.png", 2),
            ("media_3_prefix", 3),
            ("folder/ocr-IMG.jpg", 1),
        ] {
            assert_eq!(
                selected_indices(&[name.into()], &index),
                HashSet::from([id])
            );
        }
    }
}
