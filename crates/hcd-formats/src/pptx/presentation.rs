use super::{design, lists, pictures, presentation_theme_colors};
use crate::common::package_error;
use hcd_core::{HcdError, NodeMapEntry};
use oxml::StreamingOxmlArchive;
use roxmltree::Document;
use std::{collections::HashMap, path::Path};

/// Render DrawingML details in a verified chunk without adding browser filter
/// markup to the canonical bundle or modifying its source map.
pub(crate) fn preview(
    source: &Path,
    html: &str,
    entries: &[NodeMapEntry],
) -> Result<Option<String>, HcdError> {
    let needs_lists = lists::needs_preview(html);
    let needs_pictures = pictures::needs_preview(html);
    if !needs_lists && !needs_pictures {
        return Ok(None);
    }
    let Some(anchor) = entries.iter().find(|entry| !entry.source.created_in_hcd) else {
        return Ok(None);
    };
    let part = &anchor.source.part;
    let mut archive = StreamingOxmlArchive::open(source).map_err(package_error)?;
    let Some(xml) = design::xml_part(&mut archive, part)? else {
        return Ok(None);
    };
    let has_picture_data = needs_pictures && xml.contains("blipFill");
    let has_list_data = needs_lists && (xml.contains("buAutoNum") || xml.contains("buChar"));
    if !has_picture_data && !has_list_data {
        return Ok(None);
    }
    let Ok(document) = Document::parse(&xml) else {
        return Ok(None);
    };
    let numbered = has_list_data
        .then(|| lists::decorate(html, entries, &lists::parse(&document)))
        .flatten();
    if !has_picture_data {
        return Ok(numbered);
    }
    let colors = if xml.contains("schemeClr") && (xml.contains("outerShdw") || xml.contains("glow"))
    {
        effect_colors(&mut archive, part)
    } else {
        HashMap::new()
    };
    let styles = pictures::parse(&document, &colors);
    Ok(pictures::decorate(numbered.as_deref().unwrap_or(html), &styles).or(numbered))
}

fn effect_colors(archive: &mut StreamingOxmlArchive, part: &str) -> HashMap<String, String> {
    let mut colors = presentation_theme_colors(archive).unwrap_or_default();
    let mut cache = design::DesignCache::default();
    if let Ok(Some(slide)) = cache.slide(archive, part) {
        if let Ok(inheritance) = cache.inheritance(archive, &slide, part) {
            colors.extend(inheritance.colors().clone());
        }
    }
    colors
}
