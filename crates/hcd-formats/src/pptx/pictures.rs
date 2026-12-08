use super::{css_hex_alpha, emu_to_points, html_attribute};
use base64::{engine::general_purpose::STANDARD, Engine};
use hcd_core::MAX_CHUNK_BYTES;
use oxml::namespace::{A as DML, P as PML};
use roxmltree::{Document, Node};
use std::collections::HashMap;
use std::fmt::Write;

const PICTURE: &str = "<div class=\"hcd-slide-picture\"";
const PREVIEW: &str = "data-hcd-picture-preview";

pub(super) type Styles = HashMap<u32, PictureStyle>;

pub(super) struct PictureStyle {
    image: String,
    frame_filter: String,
}

pub(super) fn needs_preview(html: &str) -> bool {
    html.contains(PICTURE) && !html.contains(PREVIEW)
}

pub(super) fn parse(document: &Document<'_>, colors: &HashMap<String, String>) -> Styles {
    document
        .descendants()
        .filter(|node| node.has_tag_name((PML, "pic")))
        .filter_map(|picture| {
            let id = child(child(picture, PML, "nvPicPr")?, PML, "cNvPr")?
                .attribute("id")?
                .parse()
                .ok()?;
            let fill = child(picture, PML, "blipFill")?;
            let mut style = String::new();
            if let Some(stretch) = child(fill, DML, "stretch") {
                let source = RelativeRect::read(child(fill, DML, "srcRect"));
                let target = RelativeRect::read(child(stretch, DML, "fillRect"));
                stretch_image(&mut style, source, target);
            }
            if let Some(blip) = child(fill, DML, "blip") {
                if let Some(luminance) = child(blip, DML, "lum") {
                    apply_luminance(&mut style, luminance);
                }
                if let Some(alpha) = child(blip, DML, "alphaModFix") {
                    let opacity = fraction(alpha, "amt").unwrap_or(1.0).clamp(0.0, 1.0);
                    let _ = write!(style, "opacity:{opacity:.5};");
                }
            }
            let frame_filter = child(picture, PML, "spPr")
                .and_then(|properties| child(properties, DML, "effectLst"))
                .map_or_else(String::new, |effects| picture_effects(effects, colors));
            (!style.is_empty() || !frame_filter.is_empty()).then_some((
                id,
                PictureStyle {
                    image: style,
                    frame_filter,
                },
            ))
        })
        .collect()
}

fn child<'a, 'i>(node: Node<'a, 'i>, namespace: &str, name: &str) -> Option<Node<'a, 'i>> {
    node.children()
        .find(|node| node.has_tag_name((namespace, name)))
}

fn fraction(node: Node<'_, '_>, name: &str) -> Option<f64> {
    let value = node.attribute(name)?;
    let (number, divisor) = value
        .strip_suffix('%')
        .map_or((value, 100_000.0), |percent| (percent, 100.0));
    let number: f64 = number.parse().ok()?;
    number.is_finite().then_some(number / divisor)
}

#[derive(Clone, Copy, Default, PartialEq)]
struct RelativeRect {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl RelativeRect {
    fn read(node: Option<Node<'_, '_>>) -> Self {
        let edge = |name| {
            node.and_then(|node| fraction(node, name))
                .unwrap_or_default()
                .clamp(-10.0, 10.0)
        };
        Self {
            left: edge("l"),
            top: edge("t"),
            right: edge("r"),
            bottom: edge("b"),
        }
    }
}

fn stretch_image(style: &mut String, source: RelativeRect, target: RelativeRect) {
    style.push_str("object-fit:fill;");
    if source == RelativeRect::default() && target == RelativeRect::default() {
        return;
    }

    let source_width = 1.0 - source.left - source.right;
    let source_height = 1.0 - source.top - source.bottom;
    let fill_width = 1.0 - target.left - target.right;
    let fill_height = 1.0 - target.top - target.bottom;
    if [source_width, source_height, fill_width, fill_height]
        .into_iter()
        .any(|extent| extent <= 0.0)
    {
        style.push_str("visibility:hidden;");
        return;
    }

    // Position the full image so its source rectangle exactly fills the
    // destination rectangle. Negative source offsets leave transparent space.
    let width = fill_width / source_width;
    let height = fill_height / source_height;
    let left = target.left - source.left * width;
    let top = target.top - source.top * height;
    let [clip_top, clip_right, clip_bottom, clip_left] =
        [source.top, source.right, source.bottom, source.left].map(|edge| edge.max(0.0) * 100.0);
    let _ = write!(
        style,
        "position:absolute;left:{:.5}%;top:{:.5}%;width:{:.5}%;height:{:.5}%;max-width:none;max-height:none;clip-path:inset({clip_top:.5}% {clip_right:.5}% {clip_bottom:.5}% {clip_left:.5}%);",
        left * 100.0,
        top * 100.0,
        width * 100.0,
        height * 100.0
    );
}

fn apply_luminance(style: &mut String, effect: Node<'_, '_>) {
    let brightness = fraction(effect, "bright")
        .unwrap_or_default()
        .clamp(-1.0, 1.0);
    let contrast = fraction(effect, "contrast")
        .unwrap_or_default()
        .clamp(-1.0, 1.0);
    if brightness == 0.0 && contrast == 0.0 {
        return;
    }
    let slope = if contrast > 0.0 {
        1.0 / (1.0 - contrast).max(0.00001)
    } else {
        1.0 + contrast
    };
    // Office applies half the brightness shift on each side of the contrast
    // adjustment around the RGB midpoint.
    let intercept = (1.0 - slope + brightness * (1.0 + slope)) / 2.0;
    let mut filter = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg"><filter id="lum" color-interpolation-filters="sRGB"><feComponentTransfer>"#,
    );
    for channel in ['R', 'G', 'B'] {
        let _ = write!(
            filter,
            r#"<feFunc{channel} type="linear" slope="{slope:.6}" intercept="{intercept:.6}"/>"#
        );
    }
    filter.push_str("</feComponentTransfer></filter></svg>");
    let _ = write!(
        style,
        "filter:url('data:image/svg+xml;base64,{}#lum');",
        STANDARD.encode(filter)
    );
}

fn picture_effects(effects: Node<'_, '_>, colors: &HashMap<String, String>) -> String {
    let mut filters = Vec::new();
    for (name, radius) in [("outerShdw", "blurRad"), ("glow", "rad")] {
        let Some(effect) = child(effects, DML, name) else {
            continue;
        };
        let Some(color) = effect_color(effect, colors) else {
            continue;
        };
        let length = |attribute| {
            emu_to_points(
                effect
                    .attribute(attribute)
                    .and_then(|n| n.parse().ok())
                    .unwrap_or_default(),
            )
            .min(1000.0)
        };
        let distance = length("dist");
        let direction = effect
            .attribute("dir")
            .and_then(|n| n.parse::<i32>().ok())
            .map_or(0.0, |angle| (f64::from(angle) / 60_000.0).to_radians());
        let (sin, cos) = direction.sin_cos();
        // CSS takes the standard deviation of the blur rather than its entire radius.
        let deviation = length(radius) / 3.0;
        filters.push(format!(
            "drop-shadow({:.4}pt {:.4}pt {deviation:.4}pt {color})",
            distance * cos,
            distance * sin
        ));
    }
    if filters.is_empty() {
        String::new()
    } else {
        format!("filter:{}", filters.join(" "))
    }
}

fn effect_color(effect: Node<'_, '_>, colors: &HashMap<String, String>) -> Option<String> {
    let element = effect.first_element_child()?;
    let rgb = match element.tag_name().name() {
        "srgbClr" => element.attribute("val")?,
        "sysClr" => element.attribute("lastClr")?,
        "schemeClr" => colors.get(element.attribute("val")?)?,
        _ => return None,
    };
    if rgb.len() != 6 || !rgb.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let alpha = child(element, DML, "alpha")
        .and_then(|node| fraction(node, "val"))
        .map(|alpha| (alpha.clamp(0.0, 1.0) * 100_000.0).round() as u32);
    Some(css_hex_alpha(rgb, alpha))
}

pub(super) fn decorate(html: &str, styles: &Styles) -> Option<String> {
    if styles.is_empty() {
        return None;
    }
    let mut result = String::new();
    let mut cursor = 0;
    for (offset, _) in html.match_indices(PICTURE) {
        let Some((tag, image)) = html[offset..].split_once('>') else {
            break;
        };
        let Some((image_tag, _)) = image
            .strip_prefix("<img ")
            .and_then(|img| img.split_once('>'))
        else {
            continue;
        };
        if image_tag.contains(PREVIEW) || html_attribute(image_tag, "style").is_some() {
            continue;
        }
        let Some(style) = html_attribute(tag, "data-hcd-picture-id")
            .and_then(|id| id.parse::<u32>().ok())
            .and_then(|id| styles.get(&id))
        else {
            continue;
        };
        if !style.frame_filter.is_empty() {
            const STYLE: &str = " style=\"";
            if let Some((before, value)) = tag.split_once(STYLE) {
                if let Some((value, _)) = value.split_once('"') {
                    let style_end = offset + before.len() + STYLE.len() + value.len();
                    result.push_str(&html[cursor..style_end]);
                    let _ = write!(result, ";{}", style.frame_filter);
                    cursor = style_end;
                }
            } else {
                let end = offset + tag.len();
                result.push_str(&html[cursor..end]);
                let _ = write!(result, " style=\"{}\"", style.frame_filter);
                cursor = end;
            }
        }
        let image_end =
            offset + tag.len() + 1 + "<img ".len() + image_tag.trim_end_matches('/').len();
        result.push_str(&html[cursor..image_end]);
        let _ = write!(result, " {PREVIEW}=\"true\"");
        if !style.image.is_empty() {
            let _ = write!(result, " style=\"{}\"", style.image);
        }
        cursor = image_end;
    }
    if cursor == 0 {
        return None;
    }
    result.push_str(&html[cursor..]);
    (result.len() <= MAX_CHUNK_BYTES).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_picture_crop_and_luminance_decorate_only_the_picture() {
        let document = Document::parse(
            r#"<p:pic xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
            <p:nvPicPr><p:cNvPr id="4"/></p:nvPicPr>
            <p:blipFill><a:blip><a:lum bright="-20000" contrast="40%"/></a:blip>
            <a:srcRect l="20%" t="-10000" r="30000" b="10000"/>
            <a:stretch><a:fillRect l="10000" r="10000"/></a:stretch></p:blipFill>
            <p:spPr><a:effectLst><a:glow rad="152400"><a:schemeClr val="accent1"><a:alpha val="75000"/></a:schemeClr></a:glow></a:effectLst></p:spPr>
            </p:pic>"#,
        )
        .unwrap();
        let styles = parse(
            &document,
            &HashMap::from([("accent1".into(), "FFD700".into())]),
        );
        let legacy = concat!(
            "<div class=\"hcd-slide-picture\" data-hcd-picture-id=\"4\" style=\"overflow:hidden\"><img src=\"asset://sha256/example\"/></div>",
            "<div class=\"hcd-slide-chart\"><img src=\"chart.png\"/></div>",
        );
        let result = decorate(legacy, &styles).unwrap();
        assert!(result.contains(
            "style=\"overflow:hidden;filter:drop-shadow(0.0000pt 0.0000pt 4.0000pt #FFD700BF)\""
        ));
        assert!(result.contains("left:-22.00000%;top:10.00000%;width:160.00000%;height:100.00000%"));
        assert!(result.contains("clip-path:inset(0.00000% 30.00000% 10.00000% 20.00000%)"));
        let (filter, _) = result
            .split_once("data:image/svg+xml;base64,")
            .unwrap()
            .1
            .split_once("#lum")
            .unwrap();
        let filter = String::from_utf8(STANDARD.decode(filter).unwrap()).unwrap();
        assert!(filter.contains("slope=\"1.666667\" intercept=\"-0.600000\""));
        assert!(result.ends_with("<div class=\"hcd-slide-chart\"><img src=\"chart.png\"/></div>"));
        assert!(decorate(&result, &styles).is_none());
    }
}
