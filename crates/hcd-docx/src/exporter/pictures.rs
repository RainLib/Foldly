//! Source-backed placement of mapped DrawingML picture objects.
use super::*;
use hcd_core::{
    DocxPictureAnchorEdge, DocxPictureLayout, DocxPictureWrap, DocxPictureWrapSide,
    EditorProjection,
};
use roxmltree::{Document, Node};
use std::ops::Range;

const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
pub(super) const BODY_PART: &str = "word/document.xml";
const DISTANCES: [&str; 4] = ["distT", "distR", "distB", "distL"];
pub(super) type PictureLayouts = Vec<(u32, DocxPictureLayout)>;

pub(super) fn layouts(bundle: &Bundle, manifest: &HcdManifest) -> Result<PictureLayouts, HcdError> {
    let mut layouts = Vec::new();
    let mut seen = HashSet::new();
    if manifest.revision == 0 {
        return Ok(layouts);
    }
    for page in 0..manifest.index_page_count {
        for chunk in bundle.read_index_page(manifest, page)?.chunks {
            let map = bundle.read_map(&chunk)?;
            if !map
                .entries
                .iter()
                .any(|entry| entry.source.part == BODY_PART && entry.source.node_kind == "image")
            {
                continue;
            }
            let html = bundle.read_chunk(&chunk)?;
            if !html.contains("data-hcd-docx-picture-layout=") {
                continue;
            }
            let images = hcd_core::extract_html_image_nodes(&html)?;
            for entry in &map.entries {
                let Some(image) = images.get(&entry.node_id) else {
                    continue;
                };
                let Some(layout) = image.docx_picture_layout.clone() else {
                    continue;
                };
                let id = image.docx_drawing_id.ok_or_else(|| {
                    HcdError::InvalidBundle("Word picture layout is missing its drawing ID".into())
                })?;
                if entry.source.part != BODY_PART
                    || entry.source.node_kind != "image"
                    || entry.source.created_in_hcd
                    || !seen.insert(id)
                {
                    return Err(HcdError::InvalidBundle(
                        "Word picture layout has an ambiguous source".into(),
                    ));
                }
                layouts.push((id, layout));
            }
        }
    }
    Ok(layouts)
}

pub(super) fn read_body(source: &Path) -> Result<String, HcdError> {
    let mut archive = StreamingOxmlArchive::open(source).map_err(package_error)?;
    let bytes = archive
        .read_control_part(BODY_PART, 64 * 1024 * 1024)
        .map_err(package_error)?;
    String::from_utf8(bytes).map_err(|error| HcdError::InvalidBundle(error.to_string()))
}

fn parse(xml: &str) -> Result<Document<'_>, HcdError> {
    Document::parse(xml)
        .map_err(|error| HcdError::InvalidBundle(format!("Word drawing XML: {error}")))
}

fn drawing_ids<'a, 'i>(doc: &'a Document<'i>) -> impl Iterator<Item = (u32, Node<'a, 'i>)> {
    doc.root().descendants().filter_map(|node| {
        if !node.has_tag_name((WP, "docPr")) {
            return None;
        }
        Some((node.attribute("id")?.parse().ok()?, node))
    })
}

fn picture<'a, 'input>(doc: &'a Document<'input>, id: u32) -> Result<Node<'a, 'input>, HcdError> {
    let mut matches = drawing_ids(doc).filter_map(|(value, node)| (value == id).then_some(node));
    let result = matches
        .next()
        .and_then(|node| node.parent())
        .filter(|parent| {
            (parent.has_tag_name((WP, "inline")) || parent.has_tag_name((WP, "anchor")))
                && parent
                    .parent()
                    .is_some_and(|drawing| drawing.has_tag_name((W, "drawing")))
                && parent
                    .ancestors()
                    .any(|ancestor| ancestor.has_tag_name((W, "body")))
        })
        .filter(|parent| {
            let raster = parent
                .children()
                .find(|child| child.has_tag_name((A, "graphic")))
                .and_then(|graphic| {
                    graphic
                        .children()
                        .find(|child| child.has_tag_name((A, "graphicData")))
                })
                .filter(|data| data.attribute("uri") == Some(PIC))
                .and_then(|data| {
                    data.children()
                        .find(|child| child.has_tag_name((PIC, "pic")))
                });
            raster.is_some_and(|image| {
                let blips: Vec<_> = image
                    .descendants()
                    .filter(|child| child.has_tag_name((A, "blip")))
                    .collect();
                matches!(blips.as_slice(), [blip] if blip.attribute((REL, "embed")).is_some())
            }) && wp_child(*parent, "extent").is_some()
        });
    if result.is_none() || matches.next().is_some() {
        return Err(HcdError::Unsupported(format!(
            "Word drawing {id} is not a uniquely mapped embedded body picture"
        )));
    }
    Ok(result.expect("picture has been checked"))
}

pub fn validate_picture_target(
    bundle: &Bundle,
    source: &Path,
    node_id: &str,
    layout: Option<&DocxPictureLayout>,
) -> Result<(), HcdError> {
    let manifest = bundle.manifest()?;
    if manifest.source.format != "docx" || hash_file(source)? != manifest.source.sha256 {
        return Err(HcdError::SourceMismatch(
            "Word picture needs its original DOCX".into(),
        ));
    }
    let image = hcd_core::get_image_node(bundle, node_id)?;
    let id = image
        .node
        .docx_drawing_id
        .filter(|_| image.node.source.part == BODY_PART && !image.node.source.created_in_hcd)
        .ok_or_else(|| HcdError::Unsupported("Word picture needs an original drawing ID".into()))?;
    let xml = read_body(source)?;
    let doc = parse(&xml)?;
    let node = picture(&doc, id)?;
    if let Some(layout) = layout {
        hcd_core::validate_docx_picture_layout(layout)?;
        let placement = placement_xml(&xml, node, layout)?;
        if let Some(anchor) = &layout.anchor {
            let mapped = if dirty_state_through(bundle, manifest.revision)?.2 {
                let mut archive = StreamingOxmlArchive::open(source).map_err(package_error)?;
                let reconciled =
                    structure::document(bundle, manifest.revision, &mut archive, &BTreeMap::new())?;
                let reference = parse(&reconciled)?;
                let projection = hcd_core::editor_projection(bundle, Some(manifest.revision))?;
                native_paragraphs(&reference, &projection)?.contains_key(&anchor.paragraph_id)
            } else {
                imported_paragraphs(&doc, &manifest.document_id).contains_key(&anchor.paragraph_id)
            };
            if !mapped {
                return Err(HcdError::Unsupported(
                    "Word picture destination needs a native body paragraph".into(),
                ));
            }
            drawing_run(&xml, node, &placement)?;
        }
    }
    Ok(())
}

fn wp_child<'a, 'input>(node: Node<'a, 'input>, local: &str) -> Option<Node<'a, 'input>> {
    node.children()
        .find(|child| child.has_tag_name((WP, local)))
}

fn wrap_child<'a, 'input>(node: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
    node.children().find(|child| {
        child.is_element()
            && child.tag_name().namespace() == Some(WP)
            && matches!(
                child.tag_name().name(),
                "wrapNone" | "wrapSquare" | "wrapTopAndBottom" | "wrapTight" | "wrapThrough"
            )
    })
}

fn opening(raw: &str) -> Result<BytesStart<'_>, HcdError> {
    let mut reader = Reader::from_str(raw);
    match reader
        .read_event()
        .map_err(|error| HcdError::InvalidBundle(error.to_string()))?
    {
        Event::Start(start) | Event::Empty(start) => Ok(start),
        _ => Err(HcdError::InvalidBundle(
            "Word drawing has no start tag".into(),
        )),
    }
}

fn replace_start(
    start: &BytesStart<'_>,
    name: &str,
    omit: impl Fn(&[u8]) -> bool,
    attributes: &[(String, String)],
) -> Result<String, HcdError> {
    let mut result = BytesStart::new(name);
    for attr in start.attributes() {
        let attr = attr.map_err(|error| HcdError::InvalidBundle(error.to_string()))?;
        if !omit(attr.key.as_ref()) {
            result.push_attribute(attr);
        }
    }
    for (key, value) in attributes {
        result.push_attribute((key.as_str(), value.as_str()));
    }
    let text = std::str::from_utf8(result.as_ref())
        .map_err(|error| HcdError::InvalidBundle(error.to_string()))?;
    Ok(format!("<{text}>"))
}

fn placement_xml(
    xml: &str,
    node: Node<'_, '_>,
    layout: &DocxPictureLayout,
) -> Result<String, HcdError> {
    use DocxPictureWrap::*;
    let anchored = node.has_tag_name((WP, "anchor"));
    if !anchored && layout.wrap == Inline {
        return Ok(xml[node.range()].to_owned());
    }
    let raw = opening(&xml[node.range()])?;
    let name = raw.name();
    let prefix = std::str::from_utf8(name.as_ref())
        .map_err(|error| HcdError::InvalidBundle(error.to_string()))?
        .split_once(':')
        .map(|(prefix, _)| format!("{prefix}:"))
        .unwrap_or_default();
    let inline = layout.wrap == Inline;
    let name = format!("{prefix}{}", if inline { "inline" } else { "anchor" });
    let wrap = wrap_child(node);
    let mut attributes = Vec::<(String, String)>::new();
    if !inline {
        let changed_position = layout.horizontal_alignment.is_some()
            || layout.horizontal_offset_emu.is_some()
            || layout.vertical_offset_emu.is_some();
        for (key, fallback) in [
            ("simplePos", "0"),
            ("relativeHeight", "0"),
            ("locked", "0"),
            ("layoutInCell", "1"),
            ("allowOverlap", "1"),
        ] {
            let keep = key != "simplePos" || !changed_position;
            attributes.push((
                key.into(),
                node.attribute(key)
                    .filter(|_| keep)
                    .unwrap_or(fallback)
                    .into(),
            ));
        }
        attributes.push((
            "behindDoc".into(),
            if layout.wrap == Behind { "1" } else { "0" }.into(),
        ));
        for name in DISTANCES {
            if let Some(value) = layout.text_distance_emu.map(|n| n.to_string()).or_else(|| {
                wrap.and_then(|wrap| wrap.attribute(name))
                    .or(node.attribute(name))
                    .map(str::to_owned)
            }) {
                attributes.push((name.into(), value));
            }
        }
    }
    let mut output = replace_start(
        &raw,
        &name,
        |key| {
            matches!(
                key,
                b"simplePos"
                    | b"relativeHeight"
                    | b"locked"
                    | b"layoutInCell"
                    | b"allowOverlap"
                    | b"behindDoc"
            ) || (inline && key == b"hidden")
                || (!inline && DISTANCES.iter().any(|name| key == name.as_bytes()))
        },
        &attributes,
    )?;
    if !inline {
        if let Some(simple) = wp_child(node, "simplePos") {
            output.push_str(&xml[simple.range()]);
        } else {
            output.push_str(&format!("<{prefix}simplePos x=\"0\" y=\"0\"/>"));
        }
        if let Some(align) = layout.horizontal_alignment {
            output.push_str(&format!("<{prefix}positionH relativeFrom=\"column\"><{prefix}align>{}</{prefix}align></{prefix}positionH>", align.as_str()));
        } else if let Some(x) = layout.horizontal_offset_emu {
            output.push_str(&offset_xml(&prefix, "H", "column", x));
        } else if let Some(position) = wp_child(node, "positionH") {
            output.push_str(&xml[position.range()]);
        } else {
            output.push_str(&offset_xml(&prefix, "H", "column", 0));
        }
        if let Some(y) = layout.vertical_offset_emu {
            output.push_str(&offset_xml(&prefix, "V", "paragraph", y));
        } else if let Some(position) = wp_child(node, "positionV") {
            output.push_str(&xml[position.range()]);
        } else {
            output.push_str(&offset_xml(&prefix, "V", "paragraph", 0));
        }
    }
    for label in ["extent", "effectExtent"] {
        if let Some(child) = wp_child(node, label) {
            output.push_str(&xml[child.range()]);
        }
    }
    if !inline {
        let name = match layout.wrap {
            Square => "wrapSquare",
            Tight => "wrapTight",
            Through => "wrapThrough",
            TopAndBottom => "wrapTopAndBottom",
            _ => "wrapNone",
        };
        let same_wrap = wrap.filter(|node| node.has_tag_name((WP, name)));
        if let Some(existing) =
            same_wrap.filter(|_| layout.wrap_side.is_none() && layout.text_distance_emu.is_none())
        {
            output.push_str(&xml[existing.range()]);
        } else {
            let side = layout
                .wrap_side
                .map(DocxPictureWrapSide::as_str)
                .or_else(|| wrap.and_then(|node| node.attribute("wrapText")))
                .filter(|side| matches!(*side, "left" | "right" | "bothSides" | "largest"))
                .unwrap_or("bothSides");
            output.push_str(&format!("<{prefix}{name}"));
            if matches!(layout.wrap, Square | Tight | Through) {
                output.push_str(&format!(" wrapText=\"{side}\""));
            }
            let effect = wrap.and_then(|node| wp_child(node, "effectExtent"));
            if matches!(layout.wrap, Tight | Through) {
                output.push('>');
                if let Some(polygon) = wrap.and_then(|node| wp_child(node, "wrapPolygon")) {
                    output.push_str(&xml[polygon.range()]);
                } else {
                    output.push_str(&format!(
                        "<{prefix}wrapPolygon edited=\"0\"><{prefix}start x=\"0\" y=\"0\"/>"
                    ));
                    for (x, y) in [(21600, 0), (21600, 21600), (0, 21600), (0, 0)] {
                        output.push_str(&format!("<{prefix}lineTo x=\"{x}\" y=\"{y}\"/>"));
                    }
                    output.push_str(&format!("</{prefix}wrapPolygon>"));
                }
                output.push_str(&format!("</{prefix}{name}>"));
            } else if let Some(effect) =
                effect.filter(|_| matches!(layout.wrap, Square | TopAndBottom))
            {
                output.push('>');
                output.push_str(&xml[effect.range()]);
                output.push_str(&format!("</{prefix}{name}>"));
            } else {
                output.push_str("/>");
            }
        }
    }
    for child in node.children().filter(|child| child.is_element()) {
        let tag = child.tag_name();
        if tag.namespace() == Some(WP)
            && matches!(
                tag.name(),
                "simplePos"
                    | "positionH"
                    | "positionV"
                    | "extent"
                    | "effectExtent"
                    | "wrapNone"
                    | "wrapSquare"
                    | "wrapTopAndBottom"
                    | "wrapTight"
                    | "wrapThrough"
            )
            || inline && matches!(tag.name(), "sizeRelH" | "sizeRelV")
        {
            continue;
        }
        output.push_str(&xml[child.range()]);
    }
    output.push_str(&format!("</{name}>"));
    Ok(output)
}

fn offset_xml(prefix: &str, axis: &str, relative: &str, value: i32) -> String {
    format!("<{prefix}position{axis} relativeFrom=\"{relative}\"><{prefix}posOffset>{value}</{prefix}posOffset></{prefix}position{axis}>")
}

pub(super) fn rewrite(
    xml: &str,
    layouts: &PictureLayouts,
    projection: Option<&EditorProjection>,
    source: &Path,
    document_id: &str,
) -> Result<String, HcdError> {
    let doc = parse(xml)?;
    let paragraphs = if let Some(view) = projection {
        native_paragraphs(&doc, view)?
    } else if layouts.iter().any(|(_, layout)| layout.anchor.is_some()) {
        imported_paragraphs(&doc, document_id)
    } else {
        HashMap::new()
    };
    let present: HashSet<_> = drawing_ids(&doc).map(|(id, _)| id).collect();
    // Native structural reconciliation may remove the paragraph a picture
    // originally belonged to. Its drawing can still be placed at its live anchor.
    let original = layouts
        .iter()
        .any(|(id, layout)| layout.anchor.is_some() && !present.contains(id))
        .then(|| read_body(source))
        .transpose()?;
    let original_doc = original.as_deref().map(parse).transpose()?;
    let mut updates = Vec::with_capacity(layouts.len());
    let mut insertions: BTreeMap<usize, (Range<usize>, String, String)> = BTreeMap::new();
    for (id, layout) in layouts {
        let use_original = layout.anchor.is_some() && !present.contains(id);
        let (drawing_xml, drawing_doc) = if use_original {
            (
                original.as_deref().expect("missing source drawing"),
                original_doc.as_ref().expect("missing source XML"),
            )
        } else {
            (xml, &doc)
        };
        let node = picture(drawing_doc, *id)?;
        let placement = placement_xml(drawing_xml, node, layout)?;
        if let Some(anchor) = &layout.anchor {
            let paragraph = paragraphs.get(&anchor.paragraph_id).ok_or_else(|| {
                HcdError::Unsupported(
                    "Word picture destination needs a native body paragraph".into(),
                )
            })?;
            let (cut, drawing) = drawing_run(drawing_xml, node, &placement)?;
            let (range, before, after) = paragraph_insertion(xml, *paragraph, anchor.edge)?;
            let inserted = insertions
                .entry(range.start)
                .or_insert((range, before, after));
            inserted.1.push_str(&drawing);
            if !use_original {
                updates.push((cut, String::new()));
            }
        } else {
            updates.push((node.range(), placement));
        }
    }
    updates.extend(insertions.into_values().map(|(range, mut content, close)| {
        content.push_str(&close);
        (range, content)
    }));
    updates.sort_unstable_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    let mut output = xml.to_owned();
    for (range, replacement) in updates {
        output.replace_range(range, &replacement);
    }
    Ok(output)
}

// Match the importer's paragraph identity before any structural edit.
// AlternateContent can contain both editable text boxes and hidden VML
// copies, so counting rendered paragraphs would shift the subsequent anchors.
fn imported_paragraphs<'a, 'i>(
    doc: &'a Document<'i>,
    document_id: &str,
) -> HashMap<String, Node<'a, 'i>> {
    let mut paragraphs = HashMap::new();
    let mut ambiguous = HashSet::new();
    let mut skipped_end = 0;
    let mut ordinal = 0;
    for node in doc.root().descendants().filter(Node::is_element) {
        if node.range().start < skipped_end {
            continue;
        }
        let name = node.tag_name().name();
        let fallback = node.has_tag_name((MC, "Fallback"))
            && node.prev_siblings().any(|choice| {
                choice.has_tag_name((MC, "Choice"))
                    && choice.attribute("Requires").is_some_and(|requires| {
                        requires.split_ascii_whitespace().any(|item| item == "wps")
                    })
            });
        if fallback
            || matches!(
                name,
                "pPrChange"
                    | "rPrChange"
                    | "tblPrChange"
                    | "tblPrExChange"
                    | "trPrChange"
                    | "tcPrChange"
            )
        {
            skipped_end = node.range().end;
            continue;
        }
        if name != "p" {
            continue;
        }
        ordinal += 1;
        if !node.has_tag_name((W, "p"))
            || !node
                .ancestors()
                .any(|parent| parent.has_tag_name((W, "body")))
        {
            continue;
        }
        let para_id = node
            .attributes()
            .iter()
            .find(|attr| attr.name() == "paraId")
            .map(|attr| attr.value());
        let id = crate::importer::paragraph_block_id(document_id, BODY_PART, para_id, ordinal);
        if paragraphs.insert(id.clone(), node).is_some() {
            ambiguous.insert(id);
        }
    }
    paragraphs.retain(|id, _| !ambiguous.contains(id));
    paragraphs
}

fn native_paragraphs<'a, 'i>(
    doc: &'a Document<'i>,
    view: &EditorProjection,
) -> Result<HashMap<String, Node<'a, 'i>>, HcdError> {
    let body = doc
        .root_element()
        .children()
        .find(|node| node.has_tag_name((W, "body")))
        .ok_or_else(|| HcdError::InvalidBundle("Word document has no body".into()))?;
    let mut ids = Vec::new();
    for block in view.blocks.iter().filter(|block| block.region == "body") {
        let Some(html) = block
            .read_only_html
            .as_deref()
            .or(block.presentation_html.as_deref())
        else {
            continue;
        };
        let parsed =
            Document::parse(html).map_err(|err| HcdError::InvalidBundle(err.to_string()))?;
        for paragraph in parsed.descendants().filter(|p| {
            matches!(
                p.tag_name().name(),
                "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            ) && p.is_element()
        }) {
            let id = paragraph.attribute("data-hcd-id").or_else(|| {
                paragraph
                    .parent()
                    .filter(|group| group.attribute("class") == Some("hcd-paragraph-group"))
                    .and_then(|group| group.attribute("data-hcd-id"))
            });
            ids.push(id.map(str::to_owned));
        }
    }
    let native: Vec<_> = body
        .descendants()
        .filter(|node| node.has_tag_name((W, "p")))
        .collect();
    if native.len() != ids.len() {
        return Err(HcdError::Unsupported(
            "Word picture paragraph mapping is ambiguous".into(),
        ));
    }
    let mut paragraphs = HashMap::new();
    for (id, paragraph) in ids.into_iter().zip(native) {
        if let Some(id) = id {
            if paragraphs.insert(id, paragraph).is_some() {
                return Err(HcdError::Unsupported(
                    "Word picture paragraph ID is ambiguous".into(),
                ));
            }
        }
    }
    Ok(paragraphs)
}

fn drawing_run(
    xml: &str,
    placement: Node<'_, '_>,
    new_placement: &str,
) -> Result<(Range<usize>, String), HcdError> {
    let drawing = placement.parent().expect("validated Word drawing");
    let payload = drawing
        .parent()
        .filter(|choice| {
            choice.has_tag_name((MC, "Choice"))
                && choice.children().filter(Node::is_element).count() == 1
        })
        .and_then(|choice| choice.parent())
        .filter(|alternate| {
            alternate.has_tag_name((MC, "AlternateContent"))
                && alternate
                    .children()
                    .filter(|node| node.has_tag_name((MC, "Choice")))
                    .count()
                    == 1
                && alternate
                    .descendants()
                    .filter(|node| node.has_tag_name((WP, "docPr")))
                    .count()
                    == 1
        })
        .unwrap_or(drawing);
    let run = payload
        .parent()
        .filter(|node| node.has_tag_name((W, "r")))
        .ok_or_else(|| HcdError::Unsupported("Word picture has no movable drawing run".into()))?;
    let parent = run
        .parent()
        .ok_or_else(|| HcdError::InvalidBundle("Word drawing run has no parent".into()))?;
    let link = parent.has_tag_name((W, "hyperlink"));
    if !parent.has_tag_name((W, "p")) && !link {
        return Err(HcdError::Unsupported(
            "Word picture belongs to a protected or nested drawing run".into(),
        ));
    }
    let mut attributes = Vec::new();
    for namespace in drawing
        .namespaces()
        .iter()
        .filter(|namespace| namespace.name() != Some("xml"))
    {
        let name = namespace
            .name()
            .map_or_else(|| "xmlns".into(), |prefix| format!("xmlns:{prefix}"));
        attributes.push((
            name,
            quick_xml::escape::escape(namespace.uri()).into_owned(),
        ));
    }
    let run_open = opening(&xml[run.range()])?;
    let run_name = run_open.name();
    let run_name = std::str::from_utf8(run_name.as_ref())
        .map_err(|err| HcdError::InvalidBundle(err.to_string()))?;
    let mut content = replace_start(
        &run_open,
        run_name,
        |key| key == b"xmlns" || key.starts_with(b"xmlns:"),
        &attributes,
    )?;
    if let Some(properties) = run.children().find(|child| child.has_tag_name((W, "rPr"))) {
        content.push_str(&xml[properties.range()]);
    }
    content.push_str(&xml[payload.range().start..placement.range().start]);
    content.push_str(new_placement);
    content.push_str(&xml[placement.range().end..payload.range().end]);
    content.push_str(&format!("</{run_name}>"));
    let only_drawing = run
        .children()
        .filter(|child| child.is_element() && !child.has_tag_name((W, "rPr")))
        .count()
        == 1;
    if link {
        let link_raw = &xml[parent.range()];
        let link_open = opening(link_raw)?;
        let name = link_open.name();
        let name = std::str::from_utf8(name.as_ref())
            .map_err(|err| HcdError::InvalidBundle(err.to_string()))?;
        let head = replace_start(
            &link_open,
            name,
            |key| key == b"xmlns" || key.starts_with(b"xmlns:"),
            &attributes,
        )?;
        content = format!("{head}{content}</{name}>");
        if only_drawing && parent.children().filter(Node::is_element).count() == 1 {
            return Ok((parent.range(), content));
        }
    }
    Ok((
        if only_drawing {
            run.range()
        } else {
            payload.range()
        },
        content,
    ))
}

fn paragraph_insertion(
    xml: &str,
    paragraph: Node<'_, '_>,
    edge: DocxPictureAnchorEdge,
) -> Result<(Range<usize>, String, String), HcdError> {
    let range = paragraph.range();
    let raw = &xml[range.clone()];
    if raw.ends_with("/>") {
        let start = opening(raw)?;
        let name = start.name();
        let name = std::str::from_utf8(name.as_ref())
            .map_err(|err| HcdError::InvalidBundle(err.to_string()))?;
        return Ok((range.end - 2..range.end, ">".into(), format!("</{name}>")));
    }
    let offset = if edge == DocxPictureAnchorEdge::Start {
        paragraph
            .children()
            .find(|node| node.has_tag_name((W, "pPr")))
            .map(|node| node.range().end)
            .or_else(|| raw.find('>').map(|offset| range.start + offset + 1))
    } else {
        raw.rfind("</").map(|offset| range.start + offset)
    }
    .ok_or_else(|| HcdError::InvalidBundle("Word paragraph has no insertion point".into()))?;
    Ok((offset..offset, String::new(), String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn moves_picture_to_a_native_paragraph_after_textbox_fallbacks() {
        let temp = tempfile::tempdir().unwrap();
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/word/pdfToWord.docx");
        let canonical = temp.path().join("source.hcd");
        let mut options = crate::ImportOptions::new("move-picture");
        options.chunk_blocks = 1;
        crate::import_docx(&source, &canonical, &options, |_| Ok(())).unwrap();
        let bundle = Bundle::open(&canonical).unwrap();
        let view = hcd_core::editor_projection(&bundle, Some(0)).unwrap();
        let destination = view
            .blocks
            .iter()
            .find(|block| block.region == "body" && !block.read_only)
            .unwrap();
        let image = hcd_core::extract_image_page(&bundle, None, 100)
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.node.docx_drawing_id == Some(29))
            .unwrap()
            .node;
        let layout =
            json!({"wrap":"inline", "anchor":{"paragraphId":destination.block_id, "edge":"start"}});
        let request: DocxPictureLayout = serde_json::from_value(layout.clone()).unwrap();
        validate_picture_target(&bundle, &source, &image.node_id, Some(&request)).unwrap();
        let patch = serde_json::from_value(json!({
            "schemaVersion": "hcd-patch/57",
            "documentId": view.document_id,
            "patchId": "move-between-chunks",
            "baseRevision": 0,
            "operations": [{"op":"docx.picture.layout", "nodeId":image.node_id, "layout":layout,
                "precondition":{"visualHash":image.visual_hash}}],
        }))
        .unwrap();
        let result = hcd_core::apply_patch(&bundle, &patch, 0).unwrap();
        assert_eq!(result.dirty_chunk_ids.len(), 2);

        let output = temp.path().join("moved.docx");
        crate::export_docx(
            &canonical,
            &source,
            &output,
            &crate::ExportOptions::default(),
        )
        .unwrap();
        let exported = read_body(&output).unwrap();
        let tree = parse(&exported).unwrap();
        let moved = picture(&tree, 29).unwrap();
        assert!(moved.has_tag_name((WP, "inline")));
        let paragraph = moved
            .ancestors()
            .find(|node| node.has_tag_name((W, "p")))
            .unwrap();
        assert_eq!(
            paragraph,
            imported_paragraphs(&tree, &view.document_id)[&destination.block_id]
        );
    }

    #[test]
    fn native_picture_layout_and_selective_restore_preserve_the_other_drawing() {
        let temp = tempfile::tempdir().unwrap();
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/word/pdfToWord.docx");
        let canonical = temp.path().join("source.hcd");
        crate::import_docx(
            &source,
            &canonical,
            &crate::ImportOptions::new("picture-test"),
            |_| Ok(()),
        )
        .unwrap();
        let bundle = Bundle::open(&canonical).unwrap();
        let original = read_body(&source).unwrap();
        let tree = parse(&original).unwrap();
        let initial = picture(&tree, 29).unwrap();
        let other = &original[picture(&tree, 1684).unwrap().range()];
        let original_graphic = initial
            .children()
            .find(|child| child.has_tag_name((A, "graphic")))
            .unwrap();
        let image = hcd_core::extract_image_page(&bundle, None, 100)
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.node.docx_drawing_id == Some(29))
            .unwrap()
            .node;
        let apply = |revision, hash: &str, layout| {
            let patch = serde_json::from_value(json!({
                "schemaVersion": "hcd-patch/57",
                "documentId": bundle.manifest().unwrap().document_id,
                "patchId": format!("picture-{revision}"),
                "baseRevision": revision,
                "operations": [{"op":"docx.picture.layout", "nodeId":image.node_id, "layout":layout,
                    "precondition":{"visualHash":hash}}],
            }))
            .unwrap();
            hcd_core::apply_patch(&bundle, &patch, revision)
        };
        apply(
            0,
            &image.visual_hash,
            json!({"wrap":"topAndBottom","horizontalAlignment":"center","textDistanceEmu":101600}),
        )
        .unwrap();
        let changed = hcd_core::get_image_node(&bundle, &image.node_id)
            .unwrap()
            .node;
        assert_ne!(changed.visual_hash, image.visual_hash);
        assert!(apply(1, &image.visual_hash, json!({"wrap":"inline"})).is_err());

        let output = temp.path().join("wrapped.docx");
        crate::export_docx(
            &canonical,
            &source,
            &output,
            &crate::ExportOptions::default(),
        )
        .unwrap();
        let exported = read_body(&output).unwrap();
        let tree = parse(&exported).unwrap();
        let placement = picture(&tree, 29).unwrap();
        let graphic = placement
            .children()
            .find(|child| child.has_tag_name((A, "graphic")))
            .unwrap();
        assert_eq!(
            &exported[graphic.range()],
            &original[original_graphic.range()]
        );
        assert_eq!(&exported[picture(&tree, 1684).unwrap().range()], other);
        assert_eq!(placement.attribute("distL"), Some("101600"));
        assert_eq!(
            wp_child(wp_child(placement, "positionH").unwrap(), "align")
                .unwrap()
                .text(),
            Some("center")
        );
        assert!(wp_child(placement, "wrapTopAndBottom").is_some());
        let range = placement.range();
        let mut restored_bytes = exported;
        restored_bytes.replace_range(range, &original[initial.range()]);
        assert_eq!(restored_bytes, original);

        apply(1, &changed.visual_hash, json!(null)).unwrap();
        let restored = temp.path().join("restored.docx");
        crate::export_docx(
            &canonical,
            &source,
            &restored,
            &crate::ExportOptions::default(),
        )
        .unwrap();
        assert_eq!(read_body(&restored).unwrap(), original);
    }
}
