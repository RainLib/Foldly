//! Estimate physical DOCX pages without changing the extraction used for edits.
//! rdocx positions use paragraph-local Unicode scalars. OfficeCLI exposes global
//! scalars, with a single span for a whole table cell. Join by source, never by
//! a document-wide search for text (masked values can be identical).
mod flow;
mod media;
mod pictures;

use handler_common::{HandlerError, TextOffsetMap};
use oxml::OxmlPackage;
use rdocx_layout::{PositionedElement as Element, WordLayoutResult, WordStory};
use roxmltree::Node;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

const DOC: &str = "word/document.xml";
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

struct Run<'a> {
    page: usize,
    start: usize,
    end: usize,
    text: &'a str,
}

struct PicturePosition {
    page: usize,
    bounds: Option<[f64; 4]>,
}

#[derive(Default)]
struct Layout<'a> {
    runs: HashMap<&'a [usize], Vec<Run<'a>>>,
    pictures: HashMap<&'a [u8], PicturePosition>,
}

impl<'a> Layout<'a> {
    fn collect(
        &mut self,
        layout: &'a WordLayoutResult,
        page: usize,
        elements: &'a [Element],
        in_group: bool,
    ) {
        for element in elements {
            let (text, source) = match element {
                Element::Text(run) => (run.text.as_str(), run.source),
                Element::MultilingualText(run) => (run.logical_text.as_str(), run.source),
                Element::Image { data, rect, .. } => {
                    self.pictures.entry(data).or_insert(PicturePosition {
                        page,
                        // Nested groups use local transforms, not page coordinates.
                        bounds: (!in_group).then_some([
                            rect.x,
                            rect.y,
                            rect.x + rect.width,
                            rect.y + rect.height,
                        ]),
                    });
                    continue;
                }
                Element::Group(group) => {
                    self.collect(layout, page, &group.children, true);
                    continue;
                }
                Element::MarkedContent { children, .. } => {
                    self.collect(layout, page, children, in_group);
                    continue;
                }
                _ => continue,
            };
            let Some(src) = source else { continue };
            let Some(node) = layout.source_node(src.node) else {
                continue;
            };
            if node.story == WordStory::Document {
                self.runs.entry(&node.children).or_default().push(Run {
                    page,
                    start: src.char_start as usize,
                    end: src.char_end as usize,
                    text,
                });
            }
        }
    }
}

struct Projection<'a> {
    flat: Vec<char>,
    // First and exclusive last offsets of each paragraph, cell or content control.
    bounds: HashMap<&'a str, (usize, usize)>,
    pages: Vec<usize>,
    bookmarks: BTreeMap<String, usize>,
}

impl<'a> Projection<'a> {
    fn new(map: &'a TextOffsetMap) -> Self {
        let mut bounds = HashMap::new();
        for span in &map.spans {
            let key = match span.element_type.as_str() {
                "cell" => span.path.as_str(),
                "run" => {
                    let Some((prefix, _)) = span.path.split_once("]/") else {
                        continue;
                    };
                    &span.path[..prefix.len() + 1]
                }
                _ => continue,
            };
            let entry = bounds.entry(key).or_insert((span.start, span.end));
            entry.1 = span.end;
        }
        Self {
            flat: map.full_text.chars().collect(),
            bounds,
            pages: vec![0; map.meta.total_chars],
            bookmarks: BTreeMap::new(),
        }
    }

    fn paragraph(&mut self, p: Node, runs: Option<&Vec<Run>>, key: &str, shift: usize) -> usize {
        let mut text = Vec::new();
        let mut markers = Vec::new();
        for node in p.descendants().filter(Node::is_element) {
            if node.has_tag_name((W, "t")) {
                text.extend(node.text().unwrap_or_default().chars());
            } else if node.has_tag_name((W, "tab"))
                && node.parent().is_some_and(|run| run.has_tag_name((W, "r")))
            {
                // w:pPr/w:tabs/w:tab defines a tab stop, not a text character.
                text.push('\t');
            } else if node.has_tag_name((W, "br")) {
                text.push('\n');
            } else if node.has_tag_name((W, "bookmarkStart")) {
                if let Some(name) = node.attribute((W, "name")) {
                    markers.push((name, text.len()));
                }
            }
        }
        let Some(runs) = runs else { return text.len() };
        let mut local = vec![0; text.len()];
        for run in runs {
            let Some(chars) = text.get(run.start..run.end) else {
                continue;
            };
            if chars.iter().copied().eq(run.text.chars()) {
                // Repeated heading rows use their first physical occurrence.
                for page in &mut local[run.start..run.end] {
                    if *page == 0 {
                        *page = run.page;
                    }
                }
            }
        }
        for (name, offset) in markers {
            if let Some(&page) = local.get(offset).filter(|&&n| n > 0) {
                self.bookmarks.entry(name.to_owned()).or_insert(page);
            }
        }
        if let Some(&(base, end)) = self.bounds.get(key) {
            let start = base + shift;
            let last = start + text.len();
            if last <= end && self.flat.get(start..last) == Some(text.as_slice()) {
                self.pages[start..last].copy_from_slice(&local);
            }
        }
        text.len()
    }

    fn body(&mut self, body: Node, layout: &Layout) {
        let (mut paragraphs, mut tables, mut controls) = (0, 0, 0);
        let blocks = body.children().filter(|n| {
            n.has_tag_name((W, "p")) || n.has_tag_name((W, "tbl")) || n.has_tag_name((W, "sdt"))
        });
        for (i, block) in blocks.enumerate() {
            if block.has_tag_name((W, "p")) {
                paragraphs += 1;
                self.paragraph(
                    block,
                    layout.runs.get(&[i][..]),
                    &format!("/body/p[{paragraphs}]"),
                    0,
                );
            } else if block.has_tag_name((W, "tbl")) {
                tables += 1;
                for (r, row) in block
                    .children()
                    .filter(|n| n.has_tag_name((W, "tr")))
                    .enumerate()
                {
                    for (c, cell) in row
                        .children()
                        .filter(|n| n.has_tag_name((W, "tc")))
                        .enumerate()
                    {
                        let key = format!("/body/tbl[{tables}]/tr[{}]/tc[{}]", r + 1, c + 1);
                        let mut shift = 0;
                        for (k, p) in cell
                            .children()
                            .filter(|n| n.has_tag_name((W, "p")))
                            .enumerate()
                        {
                            let runs = layout.runs.get(&[i, r, c, k][..]);
                            shift += self.paragraph(p, runs, &key, shift) + 1;
                        }
                    }
                }
            } else {
                controls += 1;
                let key = format!("/body/sdt[{controls}]");
                let mut shift = 0;
                for (k, p) in block
                    .children()
                    .filter(|n| n.has_tag_name((W, "sdtContent")))
                    .flat_map(|n| n.children())
                    .filter(|n| n.has_tag_name((W, "p")))
                    .enumerate()
                {
                    shift += self.paragraph(p, layout.runs.get(&[i, k][..]), &key, shift);
                }
            }
        }
    }
}

fn page_ranges(pages: &[usize]) -> Vec<Value> {
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < pages.len() {
        let page = pages[start];
        let mut end = start + 1;
        while end < pages.len() && pages[end] == page {
            end += 1;
        }
        if page != 0 {
            ranges.push(json!({"start":start,"end":end,"page":page}));
        }
        start = end;
    }
    ranges
}

/// The immutable package determines fonts, text metrics and marker indexes.
/// Media output paths, selection and file writes are always per request.
pub(crate) type LayoutCache = std::cell::OnceCell<std::sync::Arc<WordLayoutResult>>;

pub(crate) fn paginate(
    package: &OxmlPackage,
    map: TextOffsetMap,
    cache: Option<&LayoutCache>,
) -> Result<Value, HandlerError> {
    let pictures = pictures::Pictures::index(package, true, None)?;
    layout_document(package, map, pictures, false, cache)
}

pub(crate) fn extract_images(
    package: &OxmlPackage,
    map: Option<TextOffsetMap>,
    pages: bool,
    output: Option<&std::path::Path>,
    names: &[String],
    cache: Option<&LayoutCache>,
) -> Result<Value, HandlerError> {
    let catalog = media::Catalog::read(package, output, names)?;
    let pictures = pictures::Pictures::index(package, pages, Some(&catalog))?;
    let mut data = if pages {
        let map =
            map.ok_or_else(|| HandlerError::InvalidArgument("Missing text offsets".into()))?;
        layout_document(package, map, pictures, true, cache)?
    } else {
        let mut data = match map {
            Some(map) => serde_json::to_value(map)?,
            None => json!({"meta":{"format":"docx"}}),
        };
        data["images"] = Value::Array(pictures.into_entries(None, true));
        data
    };
    data["media"] = Value::Array(catalog.files);
    Ok(data)
}

fn layout_document(
    package: &OxmlPackage,
    map: TextOffsetMap,
    mut pictures: pictures::Pictures,
    include_images: bool,
    cache: Option<&LayoutCache>,
) -> Result<Value, HandlerError> {
    let failed = || HandlerError::OperationFailed("DOCX page layout unavailable".to_string());
    let result = if let Some(layout) = cache.and_then(LayoutCache::get) {
        layout.clone()
    } else {
        let doc = pictures.document(package)?;
        let result = doc.layout_deterministic().map_err(|_| failed())?;
        if result.is_truncated() || result.layout.pages.is_empty() {
            return Err(failed());
        }
        if let Some(cell) = cache.filter(|_| result.layout.pages.len() <= 512) {
            let _ = cell.set(result.clone());
        }
        result
    };

    let mut layout = Layout::default();
    for (index, page) in result.layout.pages.iter().enumerate() {
        layout.collect(&result, index + 1, &page.elements, false);
    }
    let xml = package.read_part_xml(DOC).map_err(|_| failed())?;
    let tree = roxmltree::Document::parse(&xml).map_err(|_| failed())?;
    let body = tree
        .descendants()
        .find(|n| n.has_tag_name((W, "body")))
        .ok_or_else(failed)?;
    let mut projection = Projection::new(&map);
    projection.body(body, &layout);
    let mut data = serde_json::to_value(&map)?;
    data["meta"]["page_engine"] = json!("rdocx");
    data["meta"]["page_estimated"] = json!(true);
    data["meta"]["total_pages"] = json!(result.layout.pages.len());
    data["bookmarks"] = json!(projection.bookmarks);
    data["page_ranges"] = json!(page_ranges(&projection.pages));
    data["images"] = Value::Array(pictures.into_entries(Some(&layout.pictures), include_images));
    if let Some(spans) = data["spans"].as_array_mut() {
        for (span, output) in map.spans.iter().zip(spans) {
            if let Some(&page) = projection
                .pages
                .get(span.start)
                .filter(|&&n| n > 0 && span.start < span.end)
            {
                output["page"] = json!(page);
            }
        }
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WordHandler;
    use handler_common::DocumentHandler;

    fn extract(body: &str, picture: bool) -> Value {
        extract_with_section(body, picture, "")
    }

    fn extract_with_section(body: &str, picture: bool, extra: &str) -> Value {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.docx");
        let path = path.to_str().unwrap();
        let mut doc = rdocx::Document::new();
        doc.add_paragraph("placeholder");
        doc.save(path).unwrap();
        let mut package = OxmlPackage::open(path, true).unwrap();
        let xml = format!(
            r#"<w:document xmlns:w="{W}" xmlns:r="{R}"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
            <w:body>{body}<w:sectPr><w:pgSz w:w="12240" w:h="15840"/>{extra}</w:sectPr></w:body></w:document>"#
        );
        package.write_part_xml(DOC, &xml).unwrap();
        if picture {
            package.write_part_xml("word/_rels/document.xml.rels",&format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
                <Relationship Id="rIdImage" Type="{R}/image" Target="media/shared.png"/></Relationships>"#
            )).unwrap();
            // Pagination needs the extents only, even when pixel data is unreadable.
            package.add_part("word/media/shared.png", b"invalid pixels");
        }
        package.save().unwrap();
        let bytes = std::fs::read(path).unwrap();
        let handler = WordHandler::open(path, false).unwrap();
        let original = handler.extract_text_with_offsets().unwrap();
        let paged = handler.extract_text_with_pages().unwrap();
        if picture {
            let exported = dir.path().join("images");
            let combined = handler
                .extract_text_with_images(true, true, Some(&exported), &[])
                .unwrap();
            assert_eq!(combined["full_text"], paged["full_text"]);
            assert_eq!(combined["spans"], paged["spans"]);
            assert_eq!(combined["media"].as_array().unwrap().len(), 1);
            assert_eq!(combined["media"][0]["file_path"], "shared.png");
            assert!(combined["media"][0]["width"].is_null());
            assert_eq!(
                std::fs::read(exported.join("shared.png")).unwrap(),
                b"invalid pixels"
            );
            assert_eq!(combined["images"][0]["image_index"], 1);
            assert_eq!(combined["images"][1]["image_index"], 1);
            assert_eq!(combined["images"][1]["page"], 2);
            assert_eq!(
                combined["images"][1]["bbox_pt"].as_array().unwrap().len(),
                4
            );
        }
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(paged["full_text"], original.full_text);
        let mut spans = paged["spans"].clone();
        for span in spans.as_array_mut().unwrap() {
            span.as_object_mut().unwrap().remove("page");
        }
        assert_eq!(spans, json!(original.spans));
        assert_eq!(paged["meta"]["page_estimated"], true);
        paged
    }

    const BREAK: &str = r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#;

    #[test]
    fn bookmarks_use_position_not_mask_text_and_preserve_cell_offsets() {
        let data = extract(
            &format!(
                r#"
            <w:p><w:r><w:t>😀</w:t></w:r><w:bookmarkStart w:id="1" w:name="first"/>
            <w:r><w:t>***</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>{BREAK}
            <w:tbl><w:tblGrid><w:gridCol w:w="6000"/></w:tblGrid><w:tr><w:tc>
            <w:p><w:r><w:t>甲</w:t></w:r></w:p>
            <w:p><w:bookmarkStart w:id="2" w:name="second"/><w:r><w:t>***</w:t></w:r>
            <w:bookmarkEnd w:id="2"/></w:p></w:tc></w:tr></w:tbl>"#
            ),
            false,
        );
        assert_eq!(data["meta"]["total_pages"], 2);
        assert_eq!(data["bookmarks"], json!({"first":1,"second":2}));
        assert_eq!(data["spans"].as_array().unwrap().last().unwrap()["page"], 2);
        assert_eq!(
            data["page_ranges"].as_array().unwrap().last().unwrap(),
            &json!({"start":9,"end":12,"page":2})
        );
    }

    #[test]
    fn paragraph_tab_stops_do_not_shift_bookmarks_across_an_inline_page_break() {
        let data = extract(
            r#"<w:p>
            <w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>
            <w:bookmarkStart w:id="1" w:name="before"/><w:r><w:t>第一行</w:t></w:r>
            <w:bookmarkEnd w:id="1"/><w:r><w:br w:type="page"/></w:r>
            <w:bookmarkStart w:id="2" w:name="after"/><w:r><w:t>第二行</w:t></w:r>
            <w:bookmarkEnd w:id="2"/></w:p>"#,
            false,
        );
        assert_eq!(data["bookmarks"], json!({"before":1,"after":2}));
        assert_eq!(
            data["page_ranges"],
            json!([
                {"start":0,"end":3,"page":1},{"start":4,"end":7,"page":2}
            ])
        );
    }

    #[test]
    fn a_single_run_can_span_multiple_pages() {
        let body = format!("<w:p><w:r><w:t>{}</w:t></w:r></w:p>", "文字".repeat(2000));
        let data = extract(&body, false);
        let ranges = data["page_ranges"].as_array().unwrap();
        assert_eq!(data["spans"].as_array().unwrap().len(), 1);
        assert_eq!(data["spans"][0]["page"], 1);
        assert!(ranges.len() > 1);
        assert_eq!(ranges.last().unwrap()["page"], data["meta"]["total_pages"]);
        assert_eq!(ranges.last().unwrap()["end"], 4000);
    }

    #[test]
    fn same_relationship_on_different_pages_has_distinct_placements() {
        let drawing = r#"<w:p><w:r><w:drawing><wp:inline>
            <wp:extent cx="900000" cy="900000"/><wp:docPr id="1" name="picture"/>
            <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
            <pic:pic><pic:blipFill><a:blip r:embed="rIdImage"/></pic:blipFill></pic:pic>
            </a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
        let data = extract(&format!("{drawing}{BREAK}{drawing}"), true);
        assert_eq!(
            data["images"],
            json!([
                {"name":"shared.png","part":DOC,"occurrence_index":1,"shape_index":1,"page":1},
                {"name":"shared.png","part":DOC,"occurrence_index":2,"shape_index":2,"page":2}
            ])
        );
    }

    #[test]
    fn two_wide_inline_pictures_wrap_without_changing_source_text_or_indices() {
        let drawing = r#"<w:r><w:drawing><wp:inline>
            <wp:extent cx="5700000" cy="4900000"/><wp:docPr id="1" name="picture"/>
            <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
            <pic:pic><pic:blipFill><a:blip r:embed="rIdImage"/></pic:blipFill></pic:pic>
            </a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#;
        let data = extract_with_section(
            &format!("<w:p><w:pPr><w:widowControl w:val=\"0\"/></w:pPr>{drawing}{drawing}</w:p><w:p><w:r><w:t>末尾</w:t></w:r></w:p>"),
            true,
            r#"<w:pgMar w:top="1440" w:left="1440" w:right="1440" w:bottom="1440"/>"#,
        );
        assert_eq!(data["images"][0]["page"], 1);
        assert_eq!(data["images"][1]["page"], 2);
        assert_eq!(data["images"][1]["shape_index"], 2);
        assert_eq!(data["full_text"], "\n末尾");
        assert_eq!(data["spans"].as_array().unwrap().last().unwrap()["page"], 2);
    }

    #[test]
    fn grid_layout_also_applies_to_a_docx_without_pictures() {
        let line = r#"<w:p><w:pPr><w:spacing w:line="360" w:lineRule="auto"/></w:pPr>
            <w:r><w:rPr><w:sz w:val="28"/></w:rPr><w:t>示例</w:t></w:r></w:p>"#;
        let data = extract_with_section(
            &line.repeat(15),
            false,
            r#"<w:pgMar w:top="1440" w:left="1440" w:right="1440" w:bottom="1440"/>
           <w:docGrid w:type="lines" w:linePitch="312"/>"#,
        );
        assert_eq!(data["meta"]["total_pages"], 2);
        assert_eq!(data["full_text"], ["示例"; 15].join("\n"));
        assert_eq!(data["spans"].as_array().unwrap().last().unwrap()["page"], 2);
    }

    #[test]
    fn images_only_use_zip_order_and_story_local_utf16_offsets() {
        use std::io::Write;
        use zip::{write::SimpleFileOptions, ZipWriter};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("media.docx");
        let mut zip = ZipWriter::new(std::fs::File::create(&path).unwrap());
        let mut write = |name: &str, bytes: &[u8]| {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        };
        let rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rIdA" Type="{R}/image" Target="media/b.PNG"/>
        <Relationship Id="rIdB" Type="{R}/image" Target="media/a.JPG"/></Relationships>"#
        );
        let xml = format!(
            r#"<w:document xmlns:w="{W}" xmlns:r="{R}" xmlns:a="urn:test" xmlns:wp="urn:wp">
        <w:body><w:p><w:r><w:t>中&amp;🌙</w:t></w:r></w:p><w:p><w:r><wp:inline><a:blip r:embed="rIdB"/></wp:inline>
        <wp:anchor><wp:docPr descr="pdf2docx:mrc-v1:{{&quot;group&quot;:7}}"/><a:blip r:embed="rIdA"/></wp:anchor></w:r></w:p>
        </w:body></w:document>"#
        );
        let header = format!(
            r#"<w:hdr xmlns:w="{W}" xmlns:r="{R}" xmlns:a="urn:test"><w:p><a:blip r:embed="rIdB"/></w:p></w:hdr>"#
        );
        write(DOC, xml.as_bytes());
        write("word/_rels/document.xml.rels", rels.as_bytes());
        write("word/header1.xml", header.as_bytes());
        write("word/_rels/header1.xml.rels", rels.as_bytes());
        for (name, format) in [
            ("b.PNG", image::ImageFormat::Png),
            ("a.JPG", image::ImageFormat::Jpeg),
        ] {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::RgbImage::new(37, 19)
                .write_to(&mut bytes, format)
                .unwrap();
            write(&format!("word/media/{name}"), bytes.get_ref());
        }
        write("word/media/notes.txt", b"skip");
        zip.finish().unwrap();
        let package = OxmlPackage::open(path.to_str().unwrap(), false).unwrap();
        let data = extract_images(&package, None, false, None, &[], None).unwrap();
        assert!(data.get("full_text").is_none());
        assert_eq!(data["media"].as_array().unwrap().len(), 2);
        for file in data["media"].as_array().unwrap() {
            assert_eq!(file["width"], 37);
            assert_eq!(file["height"], 19);
            assert!(file.get("file_path").is_none());
        }
        let images = &data["images"];
        assert_eq!(images[0]["name"], "a.JPG");
        assert_eq!(images[0]["image_index"], 2);
        assert_eq!(images[0]["paragraph_index"], 1);
        assert_eq!(images[0]["char_offset"], 4);
        assert_eq!(images[0]["shape_index"], 1);
        assert!(images[1]["shape_index"].is_null());
        assert_eq!(images[1]["mrc"]["group"], 7);
        assert_eq!(images[2]["occurrence_index"], 2);
        assert_eq!(images[2]["part"], "word/header1.xml");
        assert_eq!(images[2]["char_offset"], 0);
        assert!(images[2]["shape_index"].is_null());
        let output = dir.path().join("export");
        std::fs::create_dir(&output).unwrap();
        std::fs::write(output.join("a.JPG"), b"stale").unwrap();
        let selected = extract_images(
            &package,
            None,
            false,
            Some(&output),
            &["embedded_2.png".into()],
            None,
        )
        .unwrap();
        assert!(!output.join("b.PNG").exists());
        assert_eq!(selected["media"][1]["file_path"], "a.JPG");
        assert_eq!(
            std::fs::read(output.join("a.JPG")).unwrap(),
            package
                .read_part_bytes("word/media/a.JPG")
                .unwrap()
                .as_slice()
        );
    }

    #[test]
    fn sparse_ranges_skip_unknown_characters() {
        assert_eq!(
            page_ranges(&[0, 1, 1, 0, 2, 0]),
            vec![
                json!({"start":1,"end":3,"page":1}),
                json!({"start":4,"end":5,"page":2})
            ]
        );
    }
}
