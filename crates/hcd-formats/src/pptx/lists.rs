use crate::common::{escape_text, package_error, MAX_CONTROL_BYTES};
use handler_common::numbering::drawingml_number;
use hcd_core::{HcdError, NodeMapEntry, MAX_CHUNK_BYTES};
use oxml::{namespace::A as DML, StreamingOxmlArchive};
use roxmltree::{Document, Node};
use std::{collections::HashMap, io::Read, path::Path};

const MARKER: &str = "hcd-slide-list-marker";

pub(super) type Markers = HashMap<u64, String>;

pub(super) fn read(archive: &mut StreamingOxmlArchive, part: &str) -> Result<Markers, HcdError> {
    if !archive.contains(part) {
        return Ok(Markers::new());
    }
    let data = archive
        .with_part(part, |source| {
            let mut data = Vec::new();
            source.take(MAX_CONTROL_BYTES + 1).read_to_end(&mut data)?;
            Ok(data)
        })
        .map_err(package_error)?;
    if data.len() as u64 > MAX_CONTROL_BYTES {
        return Ok(Markers::new());
    }
    Ok(std::str::from_utf8(&data).map_or_else(|_| Markers::new(), parse))
}

fn parse(source: &str) -> Markers {
    if !source.contains("buAutoNum") && !source.contains("buChar") {
        return Markers::new();
    }
    let Ok(document) = Document::parse(source) else {
        return Markers::new();
    };
    // Match the streaming importer's local-name ordinals, including empty text
    // elements and text outside the paragraph's editable runs.
    let ordinals: HashMap<_, _> = document
        .descendants()
        .filter(|element| element.has_tag_name("t"))
        .enumerate()
        .map(|(index, element)| (element.range().start, index as u64 + 1))
        .collect();
    let mut markers = Markers::new();
    for body in document
        .descendants()
        .filter(|node| node.has_tag_name("txBody"))
    {
        let styles = drawing_child(body, "lstStyle");
        let mut numbers = [None; 9];
        for paragraph in body.children().filter(|node| node.has_tag_name((DML, "p"))) {
            let properties = drawing_child(paragraph, "pPr");
            let level = properties
                .and_then(|node| node.attribute("lvl"))
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0)
                .min(numbers.len() - 1);
            numbers[level + 1..].fill(None);
            let level_style = format!("lvl{}pPr", level + 1);
            let bullet = properties
                .and_then(bullet_element)
                .or_else(|| {
                    styles
                        .and_then(|node| drawing_child(node, &level_style))
                        .and_then(bullet_element)
                })
                .or_else(|| {
                    styles
                        .and_then(|node| drawing_child(node, "defPPr"))
                        .and_then(bullet_element)
                });
            let label = match bullet {
                Some(element) if element.has_tag_name((DML, "buAutoNum")) => {
                    let scheme = element.attribute("type").unwrap_or("arabicPeriod");
                    let start = element
                        .attribute("startAt")
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|n| (1..=32767).contains(n));
                    let (number, series_start) = match numbers[level] {
                        Some((previous_scheme, previous_start, index))
                            if previous_scheme == scheme
                                && (start.is_none() || start == previous_start) =>
                        {
                            (index + 1, previous_start)
                        }
                        _ => (start.unwrap_or(1), start),
                    };
                    numbers[level] = Some((scheme, series_start, number));
                    drawingml_number(scheme, number)
                }
                other => {
                    numbers[level] = None;
                    let Some(glyph) = other
                        .filter(|node| node.has_tag_name((DML, "buChar")))
                        .and_then(|node| node.attribute("char"))
                        .filter(|glyph| !glyph.is_empty() && glyph.len() <= 32)
                    else {
                        continue;
                    };
                    glyph.to_owned()
                }
            };
            // Associate all surviving runs in this paragraph with the same
            // bullet so edits can remove its first run without losing the label.
            for ordinal in paragraph
                .descendants()
                .filter(|node| node.has_tag_name("t"))
                .filter_map(|node| ordinals.get(&node.range().start))
            {
                markers.insert(*ordinal, label.clone());
            }
        }
    }
    markers
}

fn drawing_child<'a, 'i>(parent: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    parent
        .children()
        .find(|node| node.has_tag_name((DML, name)))
}

fn bullet_element<'a, 'i>(parent: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    parent.children().find(|node| {
        node.tag_name().namespace() == Some(DML)
            && matches!(
                node.tag_name().name(),
                "buAutoNum" | "buChar" | "buNone" | "buBlip"
            )
    })
}

pub(super) fn decorate(html: &str, entries: &[NodeMapEntry], markers: &Markers) -> Option<String> {
    let labels: HashMap<_, _> = entries
        .iter()
        .filter(|entry| !entry.source.created_in_hcd)
        .filter_map(|entry| {
            markers
                .get(&entry.source.text_ordinal)
                .map(|label| (entry.node_id.as_str(), label))
        })
        .collect();
    if labels.is_empty() {
        return None;
    }
    let mut output = String::new();
    let mut cursor = 0;
    for (index, _) in html.match_indices("<p class=\"hcd-slide-text\"") {
        let Some((whole, _)) = html[index..].split_once("</p>") else {
            break;
        };
        let Some((opening, paragraph)) = whole.split_once('>') else {
            continue;
        };
        if paragraph.contains(MARKER) {
            continue;
        }
        let label = paragraph
            .match_indices("data-hcd-id=\"")
            .find_map(|(offset, prefix)| {
                let (node_id, _) = paragraph[offset + prefix.len()..].split_once('"')?;
                labels.get(node_id)
            });
        let Some(label) = label else { continue };
        let content_start = index + opening.len() + 1;
        output.push_str(&html[cursor..content_start]);
        output.push_str("<span class=\"hcd-slide-list-marker\" aria-hidden=\"true\" style=\"margin-inline-end:.35em\">");
        output.push_str(&escape_text(label));
        output.push_str("</span>");
        cursor = content_start;
    }
    if cursor == 0 {
        return None;
    }
    output.push_str(&html[cursor..]);
    (output.len() <= MAX_CHUNK_BYTES).then_some(output)
}

/// Restore presentation-only numbering for bundles imported before the list
/// renderer. Neither revision content hashes nor native source nodes change.
pub(crate) fn preview(
    source: &Path,
    html: &str,
    entries: &[NodeMapEntry],
) -> Result<Option<String>, HcdError> {
    if !html.contains("<p class=\"hcd-slide-text\"") || html.contains(MARKER) {
        return Ok(None);
    }
    let Some(anchor) = entries.iter().find(|entry| !entry.source.created_in_hcd) else {
        return Ok(None);
    };
    let part = &anchor.source.part;
    let mut archive = StreamingOxmlArchive::open(source).map_err(package_error)?;
    Ok(decorate(html, entries, &read(&mut archive, part)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_drawingml_paragraphs_per_text_body_and_level() {
        let xml = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
          <p:txBody><a:lstStyle><a:lvl1pPr><a:buAutoNum type="arabicPeriod" startAt="3"/></a:lvl1pPr></a:lstStyle>
          <a:p><a:r><a:t>first</a:t></a:r><a:r><a:t>continued</a:t></a:r></a:p>
          <a:p><a:pPr lvl="1"><a:buAutoNum type="alphaLcParenR"/></a:pPr><a:r><a:t>child</a:t></a:r></a:p>
          <a:p><a:r><a:t>second</a:t></a:r></a:p>
          <a:p><a:pPr><a:buNone/></a:pPr><a:r><a:t>plain</a:t></a:r></a:p>
          <a:p><a:r><a:t>restart</a:t></a:r></a:p>
          </p:txBody><p:txBody><a:p><a:pPr><a:buChar char="•"/></a:pPr><a:r><a:t>different shape</a:t></a:r></a:p></p:txBody>
          </p:sld>"#;
        assert_eq!(
            parse(xml),
            HashMap::from([
                (1, "3.".into()),
                (2, "3.".into()),
                (3, "a)".into()),
                (4, "4.".into()),
                (6, "3.".into()),
                (7, "•".into())
            ]),
        );
    }
}
