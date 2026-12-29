//! Make a layout-only copy in memory. DrawingML supplies the box size, wrapping,
//! crop and anchor independently of the pixels. Give each embed a tiny distinct
//! payload so identical pictures (including repeating headers) can be located
//! without decoding the source media or guessing from the painter's order.
use super::{media::Catalog, PicturePosition, DOC, R, W};
use handler_common::HandlerError;
use oxml::OxmlPackage;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Cursor, Write};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

#[derive(Default)]
pub(super) struct Pictures {
    parts: HashMap<String, Vec<u8>>,
    placements: Vec<(String, Value)>,
    occurrences: HashMap<String, usize>,
    shapes: usize,
}

// 1x1 GIF with an eight-byte comment identifying the drawing. Only this internal
// package is passed to the layout engine. The original package stays read-only.
fn marker(index: usize) -> Vec<u8> {
    let mut bytes =
        b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\x21\xfe\x08".to_vec();
    bytes.extend_from_slice(&(index as u64).to_le_bytes());
    bytes
        .extend_from_slice(b"\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b");
    bytes
}

impl Pictures {
    pub(super) fn index(
        package: &OxmlPackage,
        layout: bool,
        catalog: Option<&Catalog>,
    ) -> Result<Self, HandlerError> {
        let mut pictures = Self::default();
        pictures.story(package, DOC, layout, catalog)?;
        // Body, sorted headers, then sorted footers define the occurrence index.
        for prefix in ["word/header", "word/footer"] {
            let mut names: Vec<_> = package
                .list_parts()
                .into_iter()
                .filter(|name| name.starts_with(prefix) && name.ends_with(".xml"))
                .collect();
            names.sort_by_key(|name| name.to_ascii_lowercase());
            for part in names {
                pictures.story(package, part, layout, catalog)?;
            }
        }
        Ok(pictures)
    }

    fn story(
        &mut self,
        package: &OxmlPackage,
        part: &str,
        layout: bool,
        catalog: Option<&Catalog>,
    ) -> Result<(), HandlerError> {
        let error = || HandlerError::OperationFailed("Invalid DOCX picture relationships".into());
        let rel_path = format!("word/_rels/{}.rels", &part["word/".len()..]);
        let xml = package.read_part_xml(part).map_err(|_| error())?;
        if !xml.contains(":embed") && !xml.contains("pdf2docx:mrc-v1:") {
            return Ok(());
        }
        let rels = package.part_rels(part).map_err(|_| error())?;
        let tree = roxmltree::Document::parse(&xml).map_err(|_| error())?;
        let mut output = String::new();
        let mut extra_rels = String::new();
        let mut cursor = 0;
        let mut paragraph = 0usize;
        let mut char_offset = 0;
        let mut layers = HashMap::new();
        if catalog.is_some() && part == DOC && xml.contains("pdf2docx:mrc-v1:") {
            for prop in tree
                .descendants()
                .filter(|n| n.tag_name().name() == "docPr")
            {
                let Some(description) = prop
                    .attribute("descr")
                    .and_then(|v| v.strip_prefix("pdf2docx:mrc-v1:"))
                else {
                    continue;
                };
                let anchor = prop
                    .ancestors()
                    .find(|n| n.tag_name().name() == "anchor")
                    .ok_or_else(error)?;
                let blip = anchor
                    .descendants()
                    .find(|n| n.tag_name().name() == "blip")
                    .ok_or_else(error)?;
                let metadata: Value = serde_json::from_str(description).map_err(|_| error())?;
                if !metadata.is_object() || layers.insert(blip.range().start, metadata).is_some() {
                    return Err(error());
                }
            }
        }
        for node in tree.descendants().filter(roxmltree::Node::is_element) {
            if node.has_tag_name((W, "p")) {
                paragraph += 1;
            }
            if node.has_tag_name((W, "t")) {
                // Image sorting uses Java string lengths before the drawing.
                char_offset += node.text().unwrap_or_default().encode_utf16().count();
            }
            let Some(embed) = node.attribute_node((R, "embed")) else {
                continue;
            };
            let Some(rel) = rels
                .get(embed.value())
                .filter(|rel| rel.target_mode != "External" && rel.type_uri.ends_with("/image"))
            else {
                continue;
            };
            let target = package.resolve_rel_target(part, &rel.target);
            let media = catalog.and_then(|files| files.get(&target));
            let name = media
                .and_then(|m| m["name"].as_str())
                .unwrap_or_else(|| target.rsplit('/').next().unwrap_or_default())
                .to_owned();
            let occurrence = self.occurrences.entry(name.clone()).or_default();
            *occurrence += 1;
            let inline = part == DOC && !node.ancestors().any(|a| a.tag_name().name() == "anchor");
            let shape_index = inline.then(|| {
                self.shapes += 1;
                self.shapes
            });
            if !package.has_part(&target) {
                continue;
            }
            let mut entry = json!({"name":name,"shape_index":shape_index,
                "occurrence_index":occurrence,"part":part});
            if catalog.is_some() {
                entry["paragraph_index"] = json!(paragraph.saturating_sub(1));
                entry["char_offset"] = json!(char_offset);
                if let Some(media) = media {
                    for field in ["image_index", "width", "height", "file_path"] {
                        if let Some(value) = media.get(field) {
                            entry[field] = value.clone();
                        }
                    }
                    if let Some(layer) = layers.remove(&node.range().start) {
                        entry["mrc"] = layer;
                    }
                }
            }
            if !layout {
                self.placements.push((String::new(), entry));
                continue;
            }
            let index = self.placements.len();
            let id = format!("officecliPage{index}");
            let path = format!("word/media/{id}.gif");
            if rels.get(&id).is_some() || package.has_part(&path) {
                return Err(error());
            }
            let range = embed.value_range();
            output.push_str(&xml[cursor..range.start]);
            output.push_str(&id);
            cursor = range.end;
            extra_rels.push_str(&format!(r#"<Relationship xmlns="http://schemas.openxmlformats.org/package/2006/relationships" Id="{id}" Type="{R}/image" Target="media/{id}.gif"/>"#));
            self.parts.insert(path.clone(), marker(index));
            self.placements.push((path, entry));
        }
        if !layers.is_empty() {
            return Err(error());
        }
        if cursor != 0 {
            output.push_str(&xml[cursor..]);
            let mut relationships = package.read_part_xml(&rel_path).map_err(|_| error())?;
            let end = relationships.rfind("</").ok_or_else(error)?;
            relationships.insert_str(end, &extra_rels);
            self.parts.insert(rel_path, relationships.into_bytes());
            self.parts.insert(part.to_owned(), output.into_bytes());
        }
        Ok(())
    }

    pub(super) fn document(
        &mut self,
        package: &OxmlPackage,
    ) -> Result<rdocx::Document, HandlerError> {
        let error = || HandlerError::OperationFailed("Cannot prepare DOCX layout".into());
        let source = match self.parts.get(DOC) {
            Some(xml) => xml,
            None => package.read_part_bytes(DOC).map_err(|_| error())?,
        };
        if let Ok(xml) = std::str::from_utf8(source) {
            let styles = package
                .read_part_bytes("word/styles.xml")
                .ok()
                .and_then(|part| std::str::from_utf8(part).ok());
            if let Some(updated) = super::flow::adapt(xml, styles) {
                self.parts.insert(DOC.to_owned(), updated.into_bytes());
            }
        }
        if self.parts.is_empty() {
            return rdocx::Document::open(package.file_path()).map_err(|_| error());
        }
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for path in package.list_parts() {
            if self.parts.contains_key(path) {
                continue;
            }
            zip.start_file(path, options).map_err(|_| error())?;
            if self.placements.is_empty() || !path.starts_with("word/media/") {
                zip.write_all(package.read_part_bytes(path).map_err(|_| error())?)
                    .map_err(|_| error())?;
            }
        }
        for (path, bytes) in &self.parts {
            zip.start_file(path, options).map_err(|_| error())?;
            zip.write_all(bytes).map_err(|_| error())?;
        }
        let bytes = zip.finish().map_err(|_| error())?.into_inner();
        rdocx::Document::from_bytes(&bytes).map_err(|_| error())
    }

    pub(super) fn into_entries(
        self,
        painted: Option<&HashMap<&[u8], PicturePosition>>,
        include_unpainted: bool,
    ) -> Vec<Value> {
        self.placements
            .into_iter()
            .filter_map(|(path, mut entry)| {
                if let Some(location) =
                    painted.and_then(|map| map.get(self.parts[&path].as_slice()))
                {
                    entry["page"] = json!(location.page);
                    if include_unpainted {
                        if let Some(bounds) = location.bounds {
                            entry["bbox_pt"] = json!(bounds);
                        }
                    }
                } else if !include_unpainted {
                    return None;
                }
                Some(entry)
            })
            .collect()
    }
}
