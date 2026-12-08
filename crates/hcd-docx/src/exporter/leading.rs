use super::package_error;
use hcd_core::{HcdError, MAX_CONTROL_PART_BYTES};
use oxml::{namespace::W, StreamingOxmlArchive};
use roxmltree::{Document, Node};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
};

const BODY: &str = "word/document.xml";
// A 12-point Times New Roman line with fallback emoji fits in a 15-point
// line box. Pin that leading when the paragraph has no authored sizing.
const FALLBACK_LINE_TWIPS: u32 = 300;

pub(super) fn stage(
    source: &Path,
    scratch: &Path,
    replacements: &mut HashMap<String, PathBuf>,
) -> Result<(), HcdError> {
    let input = if let Some(path) = replacements.get(BODY) {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_CONTROL_PART_BYTES + 1)
            .read_to_end(&mut bytes)?;
        bytes
    } else {
        StreamingOxmlArchive::open(source)
            .map_err(package_error)?
            .with_part(BODY, |reader| {
                let mut bytes = Vec::new();
                reader
                    .take(MAX_CONTROL_PART_BYTES + 1)
                    .read_to_end(&mut bytes)?;
                Ok(bytes)
            })
            .map_err(package_error)?
    };
    if input.len() as u64 > MAX_CONTROL_PART_BYTES {
        return Ok(());
    }
    let Some(document) = std::str::from_utf8(&input)
        .ok()
        .and_then(uniform_fallback_leading)
    else {
        return Ok(());
    };
    let path = scratch.join("fallback-leading-document.xml");
    std::fs::write(&path, document)?;
    replacements.insert(BODY.to_owned(), path);
    Ok(())
}

fn uniform_fallback_leading(xml: &str) -> Option<String> {
    if !xml.chars().any(is_emoji) {
        return None;
    }
    let document = Document::parse(xml).ok()?;
    let body = document
        .root_element()
        .children()
        .find(|node| node.has_tag_name((W, "body")))?;
    if body.descendants().any(|node| {
        node.has_tag_name((W, "docGrid"))
            && node.attribute((W, "linePitch")).is_some()
            && node.attribute((W, "type")) != Some("default")
    }) {
        return None;
    }

    let spacing = format!(
        r#"<w:pPr xmlns:w="{W}"><w:spacing w:line="{FALLBACK_LINE_TWIPS}" w:lineRule="exact"/></w:pPr>"#
    );
    let mut result = xml.to_owned();
    let mut changed = false;
    for paragraph in body
        .children()
        .rev()
        .filter(|node| node.has_tag_name((W, "p")))
    {
        if !is_unstyled_emoji_paragraph(paragraph) {
            continue;
        }
        let properties = paragraph
            .children()
            .find(|node| node.has_tag_name((W, "pPr")));
        let insertion = if let Some(properties) = properties {
            properties.range()
        } else {
            let start = paragraph.range().start;
            let end = start + xml[start..].find('>')? + 1;
            end..end
        };
        result.replace_range(insertion, &spacing);
        changed = true;
    }
    changed.then_some(result)
}

fn is_unstyled_emoji_paragraph(paragraph: Node<'_, '_>) -> bool {
    let mut emoji = false;
    for child in paragraph.children().filter(Node::is_element) {
        if child.has_tag_name((W, "pPr")) && !child.children().any(|node| node.is_element()) {
            continue;
        }
        if !child.has_tag_name((W, "r")) {
            return false;
        }
        for run_child in child.children().filter(Node::is_element) {
            if run_child.has_tag_name((W, "t")) {
                emoji |= run_child.text().unwrap_or_default().chars().any(is_emoji);
            } else if !run_child.has_tag_name((W, "rPr"))
                || run_child.children().any(|node| node.is_element())
            {
                return false;
            }
        }
    }
    emoji
}

fn is_emoji(value: char) -> bool {
    matches!(value, '\u{1f300}'..='\u{1faff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_only_unstyled_body_emoji_paragraphs() {
        let xml = format!(
            r#"<w:document xmlns:w="{W}"><w:body>
            <w:p><w:pPr/><w:r><w:t>Body 🙂</w:t></w:r></w:p>
            <w:p><w:r><w:t>Another 🙂</w:t></w:r></w:p>
            <w:p><w:pPr><w:spacing w:line="276"/></w:pPr><w:r><w:t>Explicit 🙂</w:t></w:r></w:p>
            <w:p><w:r><w:rPr><w:sz w:val="40"/></w:rPr><w:t>Large 🙂</w:t></w:r></w:p>
            <w:p><w:r><w:t>Ordinary text</w:t></w:r></w:p>
            <w:tbl><w:p><w:r><w:t>Cell 🙂</w:t></w:r></w:p></w:tbl>
            </w:body></w:document>"#
        );
        let normalized = uniform_fallback_leading(&xml).unwrap();
        assert_eq!(normalized.matches("w:lineRule=\"exact\"").count(), 2);
        assert!(normalized.contains("w:line=\"276\""));
        assert!(uniform_fallback_leading(&normalized).is_none());
    }
}
