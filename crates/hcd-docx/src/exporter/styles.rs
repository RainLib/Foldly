use super::package_error;
use crate::importer::resolve_relationship_target;
use hcd_core::{HcdError, DOCX_EDITOR_BODY_FONT, DOCX_EDITOR_BODY_SIZE_PT, MAX_CONTROL_PART_BYTES};
use oxml::namespace::{CT, R, RELS, W};
use oxml::rels::Relationships;
use oxml::xml_util::apply_xpath_action;
use oxml::StreamingOxmlArchive;
use quick_xml::escape::escape;
use roxmltree::{Document, Node};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const STYLES: &str = "word/styles.xml";
const DOCUMENT_RELS: &str = "word/_rels/document.xml.rels";
const CONTENT_TYPES: &str = "[Content_Types].xml";
const STYLES_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";

/// Persist the workbench fallback at the bottom of Word's style cascade.
pub(super) fn stage_body_defaults(
    source: &Path,
    scratch: &Path,
    replacements: &mut HashMap<String, PathBuf>,
    additions: &mut HashMap<String, PathBuf>,
) -> Result<bool, HcdError> {
    let mut archive = StreamingOxmlArchive::open(source).map_err(package_error)?;
    let read = |archive: &mut StreamingOxmlArchive, name: &str| {
        archive
            .read_control_part(name, MAX_CONTROL_PART_BYTES)
            .map_err(package_error)
            .and_then(|bytes| String::from_utf8(bytes).map_err(invalid_styles))
    };
    let rels = if let Some(path) = replacements
        .get(DOCUMENT_RELS)
        .or_else(|| additions.get(DOCUMENT_RELS))
    {
        std::fs::read_to_string(path)?
    } else if archive.contains(DOCUMENT_RELS) {
        read(&mut archive, DOCUMENT_RELS)?
    } else {
        format!(r#"<Relationships xmlns="{RELS}"/>"#)
    };
    let relationships = Relationships::parse(rels.as_bytes()).map_err(invalid_styles)?;
    let linked_styles = relationships
        .all()
        .values()
        .find(|rel| rel.type_uri.ends_with("/styles") && rel.target_mode == "Internal");
    let styles_path = linked_styles
        .map(|rel| resolve_relationship_target("word/document.xml", &rel.target))
        .transpose()?
        .unwrap_or_else(|| STYLES.to_string());

    let has_styles = archive.contains(&styles_path);
    let existing = if has_styles {
        read(&mut archive, &styles_path)?
    } else {
        format!(r#"<w:styles xmlns:w="{W}"/>"#)
    };
    // A source theme already defines the application's fallback font scheme.
    let has_theme = relationships
        .all()
        .values()
        .any(|rel| rel.type_uri.ends_with("/theme") && rel.target_mode == "Internal");
    let uniform_leading = !has_theme && single_line_body_defaults(&existing)?;
    let Some(styles) = with_body_defaults(&existing, has_theme)? else {
        return Ok(uniform_leading);
    };
    let local_styles = scratch.join("body-size-styles.xml");
    std::fs::write(&local_styles, styles)?;
    if has_styles {
        replacements.insert(styles_path, local_styles);
        return Ok(uniform_leading);
    }

    // Minimal DOCX packages may omit styles. Register the new part alongside
    // any relationships or types already staged by Word review.
    additions.insert(styles_path.clone(), local_styles);
    let content = match replacements.get(CONTENT_TYPES) {
        Some(path) => std::fs::read_to_string(path)?,
        None => read(&mut archive, CONTENT_TYPES)?,
    };
    let types =
        oxml::content_types::ContentTypes::parse(content.as_bytes()).map_err(invalid_styles)?;
    if types.content_type_for(&styles_path).map(String::as_str) != Some(STYLES_CONTENT_TYPE) {
        let part = escape(styles_path);
        let xml = format!(
            r#"<Override xmlns="{CT}" PartName="/{part}" ContentType="{STYLES_CONTENT_TYPE}"/>"#
        );
        let content =
            apply_xpath_action(&content, "/Types", "append", Some(&xml)).map_err(invalid_styles)?;
        let path = scratch.join("body-size-content-types.xml");
        std::fs::write(&path, content)?;
        replacements.insert(CONTENT_TYPES.into(), path);
    }

    if linked_styles.is_none() {
        let id = (1..=relationships.all().len() + 1)
            .map(|index| format!("rIdStyles{index}"))
            .find(|id| relationships.get(id).is_none())
            .expect("one more ID than existing relationships");
        let xml = format!(
            r#"<Relationship xmlns="{RELS}" Id="{id}" Type="{R}/styles" Target="styles.xml"/>"#
        );
        let rels = apply_xpath_action(&rels, "/Relationships", "append", Some(&xml))
            .map_err(invalid_styles)?;
        let path = scratch.join("body-size-document.xml.rels");
        std::fs::write(&path, rels)?;
        if archive.contains(DOCUMENT_RELS) {
            replacements.insert(DOCUMENT_RELS.into(), path);
        } else {
            additions.insert(DOCUMENT_RELS.into(), path);
        }
    }
    Ok(uniform_leading)
}

fn single_line_body_defaults(xml: &str) -> Result<bool, HcdError> {
    let document = Document::parse(xml).map_err(invalid_styles)?;
    let root = document.root_element();
    let namespace = root.tag_name().namespace().unwrap_or(W);
    let defaults = child(root, "docDefaults");
    let styles = default_paragraph_styles(root);
    let runs: Vec<_> = styles
        .iter()
        .filter_map(|node| child(*node, "rPr"))
        .chain(
            defaults
                .and_then(|node| child(node, "rPrDefault"))
                .and_then(|node| child(node, "rPr")),
        )
        .collect();
    let face = runs
        .iter()
        .filter_map(|node| child(*node, "rFonts"))
        .find_map(|font| {
            font.attribute((namespace, "ascii"))
                .or_else(|| font.attribute((namespace, "hAnsi")))
        });
    let size = runs
        .iter()
        .filter_map(|node| child(*node, "sz"))
        .find_map(|node| node.attribute((namespace, "val")));
    let single = styles
        .iter()
        .filter_map(|node| child(*node, "pPr"))
        .chain(
            defaults
                .and_then(|node| child(node, "pPrDefault"))
                .and_then(|node| child(node, "pPr")),
        )
        .filter_map(|node| child(node, "spacing"))
        .all(|node| {
            matches!(node.attribute((namespace, "line")), None | Some("240"))
                && matches!(node.attribute((namespace, "lineRule")), None | Some("auto"))
        });
    Ok(
        face.is_none_or(|face| face.eq_ignore_ascii_case(DOCX_EDITOR_BODY_FONT))
            && size
                .is_none_or(|size| size.parse::<u16>().ok() == Some(DOCX_EDITOR_BODY_SIZE_PT * 2))
            && single,
    )
}

fn with_body_defaults(xml: &str, has_theme: bool) -> Result<Option<String>, HcdError> {
    let document = Document::parse(xml).map_err(invalid_styles)?;
    let root = document.root_element();
    let defaults = child(root, "docDefaults");
    let run_defaults = defaults.and_then(|node| child(node, "rPrDefault"));
    let properties = run_defaults.and_then(|node| child(node, "rPr"));
    let paragraph_defaults = defaults.and_then(|node| child(node, "pPrDefault"));
    let default_paragraph = paragraph_defaults.and_then(|node| child(node, "pPr"));
    let styles = default_paragraph_styles(root);
    let mut run_properties: Vec<_> = styles
        .iter()
        .filter_map(|node| child(*node, "rPr"))
        .collect();
    run_properties.extend(properties);
    let has_size = run_properties.iter().any(|run| child(*run, "sz").is_some());
    let has_font = has_theme
        || run_properties
            .iter()
            .any(|run| child(*run, "rFonts").is_some());
    let word_namespace = root.tag_name().namespace().unwrap_or(W);
    let has_after = styles
        .iter()
        .filter_map(|node| child(*node, "pPr").and_then(|para| child(para, "spacing")))
        .any(|spacing| {
            ["after", "afterLines", "afterAutospacing"]
                .iter()
                .any(|name| spacing.attribute((word_namespace, *name)).is_some())
        });
    // A bare document otherwise inherits application-specific paragraph
    // spacing. The workbench's fallback has no space after a paragraph.
    let add_paragraph_spacing = !has_theme
        && !has_after
        && default_paragraph.is_none_or(|node| !node.children().any(|child| child.is_element()));
    if has_font && has_size && !add_paragraph_spacing {
        return Ok(None);
    }

    let namespace = escape(word_namespace);
    let mut fragment = String::new();
    if !has_font {
        let font = DOCX_EDITOR_BODY_FONT;
        fragment.push_str(&format!(
            r#"<w:rFonts xmlns:w="{namespace}" w:ascii="{font}" w:hAnsi="{font}"/>"#
        ));
    }
    if !has_size {
        let size = DOCX_EDITOR_BODY_SIZE_PT * 2;
        fragment.push_str(&format!(r#"<w:sz xmlns:w="{namespace}" w:val="{size}"/>"#));
        if run_properties
            .iter()
            .all(|run| child(*run, "szCs").is_none())
        {
            fragment.push_str(&format!(
                r#"<w:szCs xmlns:w="{namespace}" w:val="{size}"/>"#
            ));
        }
    }
    let add_run_defaults = !fragment.is_empty();
    let mut updated = xml.to_owned();
    if add_run_defaults {
        let parent_path = if properties.is_some() {
            "/styles/docDefaults/rPrDefault/rPr"
        } else {
            fragment = format!(r#"<w:rPr xmlns:w="{namespace}">{fragment}</w:rPr>"#);
            if run_defaults.is_some() {
                "/styles/docDefaults/rPrDefault"
            } else {
                fragment =
                    format!(r#"<w:rPrDefault xmlns:w="{namespace}">{fragment}</w:rPrDefault>"#);
                if defaults.is_some() {
                    "/styles/docDefaults"
                } else {
                    fragment = format!(
                        r#"<w:docDefaults xmlns:w="{namespace}">{fragment}</w:docDefaults>"#
                    );
                    "/styles"
                }
            }
        };
        updated = apply_xpath_action(&updated, parent_path, "prepend", Some(&fragment))
            .map_err(invalid_styles)?;
    }
    if add_paragraph_spacing {
        let spacing = format!(r#"<w:spacing xmlns:w="{namespace}" w:after="0"/>"#);
        let (parent_path, action, fragment) = if default_paragraph.is_some() {
            ("/styles/docDefaults/pPrDefault/pPr", "append", spacing)
        } else if paragraph_defaults.is_some() {
            (
                "/styles/docDefaults/pPrDefault",
                "append",
                format!(r#"<w:pPr xmlns:w="{namespace}">{spacing}</w:pPr>"#),
            )
        } else {
            let paragraph = format!(
                r#"<w:pPrDefault xmlns:w="{namespace}"><w:pPr>{spacing}</w:pPr></w:pPrDefault>"#
            );
            if defaults.is_some() || add_run_defaults {
                ("/styles/docDefaults", "append", paragraph)
            } else {
                (
                    "/styles",
                    "prepend",
                    format!(r#"<w:docDefaults xmlns:w="{namespace}">{paragraph}</w:docDefaults>"#),
                )
            }
        };
        updated = apply_xpath_action(&updated, parent_path, action, Some(&fragment))
            .map_err(invalid_styles)?;
    }
    Ok(Some(updated))
}

fn default_paragraph_styles<'a, 'input>(styles: Node<'a, 'input>) -> Vec<Node<'a, 'input>> {
    let namespace = styles.tag_name().namespace().unwrap_or(W);
    let paragraphs: Vec<_> = styles
        .children()
        .filter(|node| node.has_tag_name((namespace, "style")))
        .filter(|node| node.attribute((namespace, "type")) == Some("paragraph"))
        .collect();
    let by_id: HashMap<_, _> = paragraphs
        .iter()
        .filter_map(|node| Some((node.attribute((namespace, "styleId"))?, *node)))
        .collect();
    let mut current = paragraphs.iter().copied().find(|node| {
        matches!(
            node.attribute((namespace, "default")),
            Some("1" | "true" | "on")
        )
    });
    let mut visited = HashSet::new();
    let mut chain = Vec::new();
    while let Some(style) = current {
        if !visited.insert(style.range().start) {
            break;
        }
        chain.push(style);
        current = child(style, "basedOn")
            .and_then(|base| base.attribute((namespace, "val")))
            .and_then(|id| by_id.get(id).copied());
    }
    chain
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|child| {
        child.is_element()
            && child.tag_name().name() == name
            && child.tag_name().namespace() == node.tag_name().namespace()
    })
}

fn invalid_styles(error: impl std::fmt::Display) -> HcdError {
    HcdError::InvalidBundle(format!("Word document defaults: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_missing_size_in_styles_without_overriding_other_properties() {
        let xml = format!(
            r#"<s:styles xmlns:s="{W}"><s:docDefaults><s:rPrDefault><s:rPr><s:rFonts s:ascii="Arial"/><s:szCs s:val="26"/></s:rPr></s:rPrDefault><s:pPrDefault/></s:docDefaults></s:styles>"#
        );
        let updated = with_body_defaults(&xml, false).unwrap().unwrap();
        let document = Document::parse(&updated).unwrap();
        let properties = document
            .descendants()
            .find(|node| node.has_tag_name((W, "rPr")))
            .unwrap();
        assert_eq!(
            child(properties, "sz").unwrap().attribute((W, "val")),
            Some("24")
        );
        assert_eq!(
            child(properties, "szCs").unwrap().attribute((W, "val")),
            Some("26")
        );
        assert_eq!(
            child(properties, "rFonts").unwrap().attribute((W, "ascii")),
            Some("Arial")
        );
        let spacing = document
            .descendants()
            .find(|node| node.has_tag_name((W, "spacing")))
            .unwrap();
        assert_eq!(spacing.attribute((W, "after")), Some("0"));
        assert!(with_body_defaults(&updated, false).unwrap().is_none());
    }

    #[test]
    fn supplies_the_workbench_face_without_resetting_inherited_size() {
        let xml = format!(
            r#"<w:styles xmlns:w="{W}">
                 <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
                   <w:basedOn w:val="Base"/>
                 </w:style>
                 <w:style w:type="paragraph" w:styleId="Base">
                   <w:pPr><w:spacing w:after="120"/></w:pPr>
                   <w:rPr><w:sz w:val="22"/></w:rPr>
                 </w:style>
               </w:styles>"#
        );
        assert!(with_body_defaults(&xml, true).unwrap().is_none());
        let updated = with_body_defaults(&xml, false).unwrap().unwrap();
        let document = Document::parse(&updated).unwrap();
        let run = document
            .descendants()
            .find(|node| node.has_tag_name((W, "rPrDefault")))
            .unwrap();
        let properties = child(run, "rPr").unwrap();
        assert_eq!(
            child(properties, "rFonts").unwrap().attribute((W, "ascii")),
            Some(DOCX_EDITOR_BODY_FONT)
        );
        assert!(child(properties, "sz").is_none());
        assert_eq!(
            document
                .descendants()
                .filter(|node| node.has_tag_name((W, "spacing")))
                .count(),
            1
        );
        assert!(with_body_defaults(&updated, false).unwrap().is_none());
    }
}
