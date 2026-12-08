use super::*;
use crate::{
    ChunkSourceMap, DocxPictureAnchor, DocxPictureAnchorEdge, DocxPictureLayout, DocxPictureWrap,
    HcdManifest,
};
use roxmltree::{Document, Node};

pub fn validate_docx_picture_layout(layout: &DocxPictureLayout) -> Result<(), HcdError> {
    let has_position = layout.horizontal_alignment.is_some()
        || layout.horizontal_offset_emu.is_some()
        || layout.vertical_offset_emu.is_some();
    if layout.horizontal_alignment.is_some() && layout.horizontal_offset_emu.is_some()
        || [layout.horizontal_offset_emu, layout.vertical_offset_emu]
            .into_iter()
            .flatten()
            .any(|offset| !(-25_400_000..=25_400_000).contains(&offset))
        || layout
            .text_distance_emu
            .is_some_and(|distance| distance > 5_080_000)
        || layout.wrap_side.is_some()
            && !matches!(
                layout.wrap,
                DocxPictureWrap::Square | DocxPictureWrap::Tight | DocxPictureWrap::Through
            )
        || layout.wrap == DocxPictureWrap::Inline
            && (has_position || layout.text_distance_emu.is_some())
    {
        return Err(HcdError::InvalidPatch(
            "invalid Word picture positioning or wrap".into(),
        ));
    }
    if let Some(anchor) = &layout.anchor {
        validate_node_id(&anchor.paragraph_id)?;
    }
    Ok(())
}

pub(super) type ChangedChunks = HashMap<String, (String, ChunkSourceMap)>;
type ChunkToEdit = (String, ChunkSourceMap);

/// Plan both sides of the move against a single locked revision. The ordinary
/// patch writer publishes the resulting chunks and their maps together.
pub(super) fn relocate(
    bundle: &Bundle,
    manifest: &HcdManifest,
    id: &str,
    layout: Option<&DocxPictureLayout>,
    visual_hash: &str,
) -> Result<ChangedChunks, HcdError> {
    let (anchor, restore_neighbor) = if let Some(layout) = layout {
        let Some(anchor) = &layout.anchor else {
            return Ok(HashMap::new());
        };
        let current = get_image_node(bundle, id)?;
        if current
            .node
            .docx_picture_layout
            .as_ref()
            .and_then(|layout| layout.anchor.as_ref())
            == Some(anchor)
        {
            return Ok(HashMap::new());
        }
        (anchor.clone(), None)
    } else {
        let state = get_image_node(bundle, id)?;
        if state
            .node
            .docx_picture_layout
            .as_ref()
            .and_then(|layout| layout.anchor.as_ref())
            .is_none()
        {
            return Ok(HashMap::new());
        }
        original_anchor(bundle, manifest, id)?
    };
    let ((mut html, mut map), destination) =
        find_chunks(bundle, manifest, id, &anchor.paragraph_id)?;
    let entry_index = map
        .entries
        .iter()
        .position(|entry| entry.node_id == id)
        .ok_or_else(|| HcdError::NodeNotFound(id.to_owned()))?;
    let image = extract_html_image_nodes(&html)?
        .remove(id)
        .ok_or_else(|| HcdError::InvalidBundle("Word picture has no visual state".into()))?;
    apply(
        &mut html,
        &map.entries[entry_index],
        &image,
        layout,
        visual_hash,
    )?;
    let range = picture_tag(&parse(&html)?, id)?.range();
    let markup = html[range.clone()].to_owned();
    html.replace_range(range, "");
    let entry = map.entries.remove(entry_index);

    let mut changes = HashMap::new();
    if let Some((dest_html, dest_map)) = destination {
        changes.insert(map.chunk_id.clone(), (html, map));
        (html, map) = (dest_html, dest_map);
    }
    let offset = insertion_offset(&html, &anchor, restore_neighbor.as_deref())?;
    html.insert_str(offset, &markup);
    map.entries.push(entry);
    let positions: HashMap<_, _> = html
        .match_indices(" data-hcd-id=\"")
        .filter_map(|(at, marker)| {
            html[at + marker.len()..]
                .split_once('"')
                .map(|(id, _)| (id, at))
        })
        .collect();
    map.entries.sort_by_key(|entry| {
        positions
            .get(entry.node_id.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });
    if html.len() > crate::MAX_CHUNK_BYTES {
        return Err(HcdError::ResourceLimit(
            "Word picture would make its destination chunk too large".into(),
        ));
    }
    changes.insert(map.chunk_id.clone(), (html, map));
    Ok(changes)
}

fn parse(html: &str) -> Result<Document<'_>, HcdError> {
    Document::parse(html)
        .map_err(|error| HcdError::InvalidBundle(format!("Word picture HTML: {error}")))
}

fn picture_tag<'a, 'i>(doc: &'a Document<'i>, id: &str) -> Result<Node<'a, 'i>, HcdError> {
    doc.root()
        .descendants()
        .find(|node| node.has_tag_name("img") && node.attribute("data-hcd-id") == Some(id))
        .ok_or_else(|| HcdError::NodeNotFound(id.into()))
}

fn paragraph<'a, 'i>(doc: &'a Document<'i>, id: &str) -> Option<Node<'a, 'i>> {
    let element = doc
        .root()
        .descendants()
        .find(|node| node.attribute("data-hcd-id") == Some(id))?;
    if element.has_tag_name("p")
        || matches!(
            element.tag_name().name(),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        )
    {
        return Some(element);
    }
    element.attribute("class").filter(|classes| {
        classes
            .split_ascii_whitespace()
            .any(|class| class == "hcd-paragraph-group")
    })?;
    element.children().find(|child| child.has_tag_name("p"))
}

fn find_chunks(
    bundle: &Bundle,
    manifest: &HcdManifest,
    id: &str,
    paragraph_id: &str,
) -> Result<(ChunkToEdit, Option<ChunkToEdit>), HcdError> {
    let source = get_image_node(bundle, id)?.chunk_id;
    let needle = format!(" data-hcd-id=\"{paragraph_id}\"");
    let mut source_chunk = None;
    let mut destination_chunk = None;
    let mut has_destination = false;
    for page in 0..manifest.index_page_count {
        for descriptor in bundle.read_index_page(manifest, page)?.chunks {
            if descriptor.region != "body" {
                continue;
            }
            let html = bundle.read_chunk_verified(&descriptor)?;
            let has_paragraph =
                html.contains(&needle) && paragraph(&parse(&html)?, paragraph_id).is_some();
            if has_paragraph && std::mem::replace(&mut has_destination, true) {
                return Err(HcdError::InvalidBundle(
                    "Word picture destination is ambiguous".into(),
                ));
            }
            if descriptor.chunk_id == source {
                source_chunk = Some((html, bundle.read_map_verified(&descriptor)?));
            } else if has_paragraph {
                destination_chunk = Some((html, bundle.read_map_verified(&descriptor)?));
            }
        }
    }
    let source_chunk = source_chunk.filter(|_| has_destination).ok_or_else(|| {
        HcdError::Unsupported("Word picture needs a mapped body paragraph".into())
    })?;
    Ok((source_chunk, destination_chunk))
}

fn original_anchor(
    bundle: &Bundle,
    manifest: &HcdManifest,
    id: &str,
) -> Result<(DocxPictureAnchor, Option<String>), HcdError> {
    let (original, _) = crate::manifest_at_revision(bundle, manifest, Some(0))?;
    for page in 0..original.index_page_count {
        for descriptor in bundle.read_index_page(&original, page)?.chunks {
            if descriptor.region != "body" || !node_bloom_might_contain(&descriptor.node_bloom, id)
            {
                continue;
            }
            let html = bundle.read_chunk_verified(&descriptor)?;
            let doc = parse(&html)?;
            let Ok(image) = picture_tag(&doc, id) else {
                continue;
            };
            let owner = image
                .ancestors()
                .find(|node| node.has_tag_name("p"))
                .ok_or_else(|| {
                    HcdError::Unsupported("original Word picture is outside a paragraph".into())
                })?;
            let paragraph_id = owner
                .attribute("data-hcd-id")
                .or_else(|| {
                    owner
                        .parent()
                        .and_then(|parent| parent.attribute("data-hcd-id"))
                })
                .ok_or_else(|| {
                    HcdError::InvalidBundle("original Word paragraph has no ID".into())
                })?;
            let neighbor = owner
                .descendants()
                .find(|node| {
                    node.range().start >= image.range().end
                        && node.attribute("data-hcd-id").is_some()
                })
                .and_then(|node| node.attribute("data-hcd-id"))
                .map(str::to_owned);
            return Ok((
                DocxPictureAnchor {
                    paragraph_id: paragraph_id.into(),
                    edge: DocxPictureAnchorEdge::End,
                },
                neighbor,
            ));
        }
    }
    Err(HcdError::NodeNotFound(id.into()))
}

fn insertion_offset(
    html: &str,
    anchor: &DocxPictureAnchor,
    neighbor: Option<&str>,
) -> Result<usize, HcdError> {
    let doc = parse(html)?;
    let paragraph = paragraph(&doc, &anchor.paragraph_id).ok_or_else(|| {
        HcdError::Unsupported("Word picture destination paragraph no longer exists".into())
    })?;
    if let Some(neighbor) = neighbor.and_then(|id| {
        paragraph
            .descendants()
            .find(|node| node.attribute("data-hcd-id") == Some(id))
    }) {
        return Ok(neighbor.range().start);
    }
    let range = paragraph.range();
    let raw = &html[range.clone()];
    if anchor.edge == DocxPictureAnchorEdge::Start {
        if let Some(marker) = paragraph
            .children()
            .find(|node| node.attribute("class") == Some("hcd-list-marker"))
        {
            return Ok(marker.range().end);
        }
        raw.find('>').map(|offset| range.start + offset + 1)
    } else {
        raw.rfind("</").map(|offset| range.start + offset)
    }
    .ok_or_else(|| {
        HcdError::InvalidBundle("Word picture destination has no paragraph boundary".into())
    })
}

pub(super) fn apply(
    html: &mut String,
    entry: &NodeMapEntry,
    current: &crate::HtmlImageNode,
    layout: Option<&DocxPictureLayout>,
    expected_visual_hash: &str,
) -> Result<(), HcdError> {
    if entry.source.node_kind != "image"
        || !entry.source.editable
        || entry.source.created_in_hcd
        || entry.source.part != "word/document.xml"
        || current.docx_drawing_id.is_none()
    {
        return Err(HcdError::Unsupported(
            "Word picture layout requires an original, mapped body picture with a drawing ID"
                .into(),
        ));
    }
    if current.visual_hash != expected_visual_hash {
        return Err(HcdError::PreconditionFailed(
            "Word picture layout has changed".into(),
        ));
    }

    if let Some(layout) = layout {
        let config = serde_json::to_string(layout)?;
        set_element_attribute(
            html,
            &entry.node_id,
            "data-hcd-docx-picture-layout",
            &config,
        )?;
    } else {
        let (start, end) = element_start_tag_range(html, &entry.node_id)?;
        let mut tag = html[start..=end].to_owned();
        remove_attribute(&mut tag, "data-hcd-docx-picture-layout");
        html.replace_range(start..=end, &tag);
    }
    let hash = crate::html::image_visual_hash_with_layout(
        current.asset_hash.as_deref(),
        current.geometry.as_ref(),
        layout,
    );
    set_element_attribute(html, &entry.node_id, "data-hcd-visual-hash", &hash)?;
    Ok(())
}
