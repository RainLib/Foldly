//! Compatibility adjustments for the transient DOCX given to the paginator.
//! Never change the package, the source paragraphs or the offsets used by edits.
use super::W;
use roxmltree::{Document, Node};
use std::{collections::HashMap, ops::Range};

const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|x| x.has_tag_name((W, name)))
}

fn val<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    child(n, name)?.attribute((W, "val"))
}

fn on(n: Node, name: &str) -> Option<bool> {
    let value = child(n, name)?.attribute((W, "val"));
    Some(!matches!(value, Some("0" | "false" | "off")))
}

fn number(n: Node, name: &str) -> Option<u32> {
    n.attribute((W, name))?.parse().ok()
}

#[derive(Clone, Copy, Default)]
struct Format {
    size: Option<u32>, // half points
    line: Option<u32>, // 240ths of one line
    auto: Option<bool>,
    before: u32,
    snap: Option<bool>,
    heading: bool,
    break_before: bool,
}

impl Format {
    fn paragraph(&mut self, pp: Node) {
        if let Some(sp) = child(pp, "spacing") {
            self.line = number(sp, "line").or(self.line);
            self.before = number(sp, "before").unwrap_or(self.before);
            if let Some(rule) = sp.attribute((W, "lineRule")) {
                self.auto = Some(rule == "auto");
            }
        }
        self.snap = on(pp, "snapToGrid").or(self.snap);
        if let Some(level) = val(pp, "outlineLvl") {
            self.heading = level.parse::<u8>().is_ok_and(|v| v < 9);
        }
        self.break_before = on(pp, "pageBreakBefore").unwrap_or(self.break_before);
    }

    fn apply(&mut self, style: Node) {
        if let Some(pp) = child(style, "pPr") {
            self.paragraph(pp);
        }
        if let Some(rp) = child(style, "rPr") {
            self.size = val(rp, "sz").and_then(|v| v.parse().ok()).or(self.size);
        }
    }

    fn grid_spacing(self, size: u32, pitch: u32, after_body: bool) -> Option<(u32, Option<u32>)> {
        let multiple = self.line?;
        let em = size.checked_mul(10)?;
        // Limit this estimate to ordinary text on a line grid. Keep the engine's
        // glyph metrics for display sizes, exact/minimum spacing and opt-outs.
        if self.snap == Some(false)
            || self.auto == Some(false)
            || multiple < 240
            || em == 0
            || em > pitch
            || pitch > 31680
        {
            return None;
        }
        // Estimate a CJK text line including 15% leading. Snap the base line
        // BEFORE applying proportional spacing, not the final line height.
        // A heading's first line takes its extra leading from the font itself.
        let natural = (em * 115 + 50) / 100;
        let base = natural.div_ceil(pitch) * pitch;
        let leading = if self.heading { natural } else { base };
        let height = base - leading + leading.checked_mul(multiple)?.checked_add(120)? / 240;
        // The extra leading on the first line of a heading overlaps the
        // preceding paragraph's grid leading. Never change a direct margin.
        let before = if self.heading && after_body && self.before > 0 {
            let overlap = (base - natural)
                .checked_mul(multiple - 240)?
                .checked_add(120)?
                / 240;
            Some(self.before.saturating_sub(overlap))
        } else {
            None
        };
        (height > 0 && height <= 31680).then_some((height, before))
    }
}

#[derive(Default)]
struct Styles<'a> {
    paragraph: Format,
    named: HashMap<&'a str, Format>,
}

impl<'a> Styles<'a> {
    fn read(xml: &'a Document) -> Self {
        let root = xml.root_element();
        let mut styles = Styles::default();
        if let Some(defaults) = child(root, "docDefaults") {
            for n in defaults.children().filter(Node::is_element) {
                styles.paragraph.apply(n);
            }
        }
        let definitions = root
            .children()
            .filter(|n| n.has_tag_name((W, "style")))
            .filter(|n| matches!(n.attribute((W, "type")), Some("paragraph" | "character")))
            .filter_map(|n| Some((n.attribute((W, "styleId"))?, n)))
            .collect::<Vec<_>>();
        let nodes: HashMap<_, _> = definitions.iter().copied().collect();
        let defaults = styles.paragraph;
        for (id, style) in definitions {
            let paragraph = style.attribute((W, "type")) == Some("paragraph");
            let mut format = if paragraph {
                defaults
            } else {
                Format::default()
            };
            let mut path = vec![style];
            // Bound the work even for cyclic and malformed style graphs.
            while let Some(base) = path
                .last()
                .and_then(|n| val(*n, "basedOn"))
                .and_then(|k| nodes.get(k))
            {
                if path.len() >= 32 || path.contains(base) {
                    break;
                }
                path.push(*base);
            }
            for node in path.into_iter().rev() {
                format.apply(node);
            }
            if paragraph && matches!(style.attribute((W, "default")), Some("1" | "true" | "on")) {
                styles.paragraph = format;
            }
            styles.named.insert(id, format);
        }
        styles
    }

    fn run_size(&self, run: Node, fallback: Option<u32>) -> Option<u32> {
        let Some(rp) = child(run, "rPr") else {
            return fallback;
        };
        val(rp, "sz")
            .and_then(|v| v.parse().ok())
            .or_else(|| self.named.get(val(rp, "rStyle")?)?.size)
            .or(fallback)
    }
}

// Changes are byte ranges in the same, unmodified XML. Assemble once so long
// documents never incur a full string copy per paragraph.
type Edits = Vec<(Range<usize>, String)>;

fn spacing(
    edits: &mut Edits,
    xml: &str,
    p: Node,
    pp: Option<Node>,
    prefix: &str,
    (line, before): (u32, Option<u32>),
) {
    if let Some(sp) = pp.and_then(|pr| child(pr, "spacing")) {
        let mut add = String::new();
        for (name, value) in [
            ("line", Some(line.to_string())),
            ("lineRule", Some("exact".to_string())),
            ("before", before.map(|n| n.to_string())),
        ] {
            let Some(value) = value else { continue };
            if let Some(a) = sp.attribute_node((W, name)) {
                edits.push((a.value_range(), value));
            } else {
                add.push_str(&format!(r#" {prefix}:{name}="{value}""#));
            }
        }
        if !add.is_empty() {
            let start = sp.range().start;
            if let Some(i) = xml[start..].find([' ', '\n', '\r', '\t', '/', '>']) {
                edits.push((start + i..start + i, add));
            }
        }
        return;
    }
    let extra = before
        .map(|n| format!(r#" {prefix}:before="{n}""#))
        .unwrap_or_default();
    let tag =
        format!(r#"<{prefix}:spacing {prefix}:line="{line}" {prefix}:lineRule="exact"{extra}/>"#);
    if let Some(pr) = pp {
        let range = pr.range();
        if xml[range.clone()].ends_with("/>") {
            let name = xml[range.start + 1..range.end - 2]
                .split_whitespace()
                .next()
                .unwrap_or_default();
            edits.push((range.end - 2..range.end, format!(">{tag}</{name}>")));
        } else if let Some(i) = xml[range.clone()].rfind("</") {
            edits.push((range.start + i..range.start + i, tag));
        }
    } else if let Some(first) = p.first_element_child() {
        let at = first.range().start;
        edits.push((at..at, format!("<{prefix}:pPr>{tag}</{prefix}:pPr>")));
    }
}

fn paragraph(edits: &mut Edits, xml: &str, styles: &Styles, p: Node, pitch: u32, toc_entry: bool) {
    let Some(prefix) = p.lookup_prefix(W) else {
        return;
    };
    let pp = child(p, "pPr");
    let mut format = pp
        .and_then(|pr| val(pr, "pStyle"))
        .and_then(|id| styles.named.get(id))
        .copied()
        .unwrap_or(styles.paragraph);
    if let Some(pr) = pp {
        if let Some(section) = child(pr, "sectPr") {
            // An empty section terminator can inherit the next heading's
            // pageBreakBefore. Do not give it an extra page of its own.
            if format.break_before
                && child(pr, "pageBreakBefore").is_none()
                && !p
                    .children()
                    .any(|n| n.has_tag_name((W, "r")) || n.has_tag_name((W, "hyperlink")))
                && matches!(val(section, "type"), None | Some("nextPage"))
            {
                let at = section.range().start;
                edits.push((
                    at..at,
                    format!(r#"<{prefix}:pageBreakBefore {prefix}:val="0"/>"#),
                ));
            }
            return;
        }
        format.paragraph(pr);
    }
    let mut size = None;
    for n in p.descendants().filter(Node::is_element) {
        if n.has_tag_name((W, "drawing"))
            || n.has_tag_name((W, "object"))
            || n.has_tag_name((W, "pict"))
        {
            return;
        }
        if n.has_tag_name((W, "r")) && child(n, "t").is_some() {
            size = size.max(styles.run_size(n, format.size));
        }
    }
    let font = size
        .or_else(|| pp.and_then(|pr| styles.run_size(pr, format.size)))
        .or(format.size);
    // A saved TOC entry, like a heading, starts a new title line.
    format.heading |= toc_entry;
    let after_body = !toc_entry
        && format.heading
        && pp.and_then(|pr| child(pr, "spacing")).is_none()
        && p.prev_sibling_element().is_some_and(|prev| {
            prev.has_tag_name((W, "p"))
                && child(prev, "pPr")
                    .and_then(|pr| val(pr, "pStyle"))
                    .is_none()
                && prev.descendants().any(|n| n.has_tag_name((W, "t")))
        });
    if let Some(line) = font.and_then(|sz| format.grid_spacing(sz, pitch, after_body)) {
        spacing(edits, xml, p, pp, prefix, line);
    }
}

// Nested hyperlink fields in a Word TOC can be laid out without source
// positions. Keep their cached, visible runs (including the printed page
// numbers) and skip just the field controls in the layout copy. Decline
// malformed fields and any other instructions, including within a TOC.
fn cached_toc<'a, 'i>(control: Node<'a, 'i>, edits: &mut Edits) -> Option<Node<'a, 'i>> {
    let kind = child(child(control, "sdtPr")?, "docPartObj")?;
    if val(kind, "docPartGallery")? != "Table of Contents" {
        return None;
    }
    let content = child(control, "sdtContent")?;
    // Require one instruction and a saved result for each nested field.
    #[derive(PartialEq)]
    enum Phase {
        Begin,
        Instruction,
        Result,
    }
    let mut fields = Vec::new();
    let mut ranges = Vec::new();
    let mut has_toc = false;
    let mut has_entry = false;
    for n in content.descendants().filter(Node::is_element) {
        if n.has_tag_name((W, "fldChar")) {
            match n.attribute((W, "fldCharType"))? {
                "begin" if fields.is_empty() || fields.last() == Some(&Phase::Result) => {
                    fields.push(Phase::Begin)
                }
                "separate" if fields.last() == Some(&Phase::Instruction) => {
                    *fields.last_mut()? = Phase::Result
                }
                "end" if fields.last() == Some(&Phase::Result) => {
                    fields.pop();
                }
                _ => return None,
            }
        } else if n.has_tag_name((W, "instrText")) {
            if fields.last() != Some(&Phase::Begin) {
                return None;
            }
            *fields.last_mut()? = Phase::Instruction;
            let instruction = n.text()?.split_whitespace().next()?;
            match instruction {
                "TOC" if fields.len() == 1 && !has_toc => has_toc = true,
                "HYPERLINK" | "PAGEREF" if fields.len() > 1 && has_toc => has_entry = true,
                _ => return None,
            }
        } else {
            if n.has_tag_name((W, "fldSimple"))
                || (n.has_tag_name((W, "t"))
                    && !fields.is_empty()
                    && fields.last() != Some(&Phase::Result))
            {
                return None;
            }
            continue;
        }
        ranges.push(n.range());
    }
    if !has_toc || !has_entry || !fields.is_empty() {
        return None;
    }
    edits.extend(ranges.into_iter().map(|range| (range, String::new())));
    Some(content)
}

fn body_area(section: Node) -> Option<(u32, u32)> {
    if child(section, "cols")
        .and_then(|c| number(c, "num"))
        .unwrap_or(1)
        != 1
    {
        return None;
    }
    let width = number(child(section, "pgSz")?, "w")?;
    let margins = child(section, "pgMar")?;
    let body = width
        .checked_sub(number(margins, "left")?)?
        .checked_sub(number(margins, "right")?)?
        .checked_sub(number(margins, "gutter").unwrap_or(0))?;
    (body > 0).then_some((number(margins, "left")?, body))
}

// A fixed table anchored to the text can leave less than one character
// at either margin. In that case square wrapping leaves no usable column.
// Reserve the table's actual height in the flow instead of allowing the
// following drawings to be pushed outside the paper.
fn full_width_float(table: Node, (left, width): (u32, u32), em: u32) -> Option<Range<usize>> {
    let pr = child(table, "tblPr")?;
    let anchor = child(pr, "tblpPr")?;
    if anchor.attribute((W, "vertAnchor")) != Some("text")
        || anchor.attribute((W, "horzAnchor")) != Some("page")
        || anchor.has_attribute((W, "tblpXSpec"))
        || anchor.has_attribute((W, "tblpYSpec"))
        || child(pr, "tblLayout")?.attribute((W, "type")) != Some("fixed")
    {
        return None;
    }
    let x = number(anchor, "tblpX")?;
    let mut cols = child(table, "tblGrid")?
        .children()
        .filter(|c| c.has_tag_name((W, "gridCol")));
    let span = cols.try_fold(0u32, |sum, c| sum.checked_add(number(c, "w")?))?;
    let start = x.saturating_sub(number(anchor, "leftFromText").unwrap_or_default());
    let end = x
        .checked_add(span)?
        .checked_add(number(anchor, "rightFromText").unwrap_or_default())?;
    let right = left.checked_add(width)?;
    (span > 0
        && x < right
        && x.checked_add(span)? > left
        && start.saturating_sub(left) < em
        && right.saturating_sub(end) < em)
        .then(|| anchor.range())
}

fn inline_width(run: Node) -> Option<u64> {
    if !run.has_tag_name((W, "r")) {
        return None;
    }
    let mut content = run
        .children()
        .filter(|n| n.is_element() && !n.has_tag_name((W, "rPr")));
    let drawing = content.next()?;
    if !drawing.has_tag_name((W, "drawing")) || content.next().is_some() {
        return None;
    }
    let inline = drawing
        .children()
        .find(|n| n.has_tag_name((WP, "inline")))?;
    let extent = inline.children().find(|n| n.has_tag_name((WP, "extent")))?;
    extent.attribute("cx")?.parse().ok().filter(|&w| w > 0)
}

fn wrap_pictures(edits: &mut Edits, p: Node, width: u64) {
    // Only a suffix of consecutive image-only runs can gain virtual breaks:
    // no later source text may be shifted by a layout-only character.
    let Some(prefix) = p.lookup_prefix(W) else {
        return;
    };
    let mut pics = Vec::new();
    for n in p.children().rev().filter(Node::is_element) {
        if n.has_tag_name((W, "bookmarkEnd")) {
            continue;
        }
        let Some(w) = inline_width(n) else { break };
        pics.push((n.range().start, w));
    }
    let mut used = 0u64;
    for (start, w) in pics.into_iter().rev() {
        if used > 0 && used.saturating_add(w) > width {
            edits.push((
                start..start,
                format!("<{prefix}:r><{prefix}:br/></{prefix}:r>"),
            ));
            used = 0;
        }
        used = used.saturating_add(w);
    }
}

fn section_of<'a, 'i>(block: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    if block.has_tag_name((W, "sectPr")) {
        Some(block)
    } else {
        child(child(block, "pPr")?, "sectPr")
    }
}

fn has_cjk(block: &Node) -> bool {
    block
        .descendants()
        .filter(|n| n.has_tag_name((W, "t")))
        .filter_map(|n| n.text())
        .any(|text| {
            text.chars()
                .any(|c| matches!(c, '㐀'..='䶿' | '一'..='鿿' | 'ぁ'..='ヿ' | '가'..='힣'))
        })
}

pub(super) fn adapt(xml: &str, style_xml: Option<&str>) -> Option<String> {
    if !xml.contains("docGrid") && !xml.contains(":inline") {
        return None;
    }
    let tree = Document::parse(xml).ok()?;
    let body = child(tree.root_element(), "body")?;
    let style_doc = style_xml.and_then(|s| Document::parse(s).ok());
    let styles = style_doc.as_ref().map(Styles::read).unwrap_or_default();
    let blocks: Vec<_> = body.children().filter(Node::is_element).collect();
    let mut edits = Vec::new();
    for section in blocks.split_inclusive(|n| section_of(*n).is_some()) {
        let Some(props) = section.last().and_then(|b| section_of(*b)) else {
            continue;
        };
        let pitch = child(props, "docGrid")
            .filter(|g| g.attribute((W, "type")) == Some("lines"))
            .and_then(|g| number(g, "linePitch"))
            .filter(|&p| p > 0);
        let area = body_area(props);
        // An explicit line grid is also found in some Latin-only templates.
        // Apply the CJK line estimate only to sections containing CJK text.
        let pitch = pitch.filter(|_| section.iter().any(has_cjk));
        for &block in section {
            if block.has_tag_name((W, "p")) {
                if let Some((_, width)) = area {
                    wrap_pictures(&mut edits, block, u64::from(width) * 635); // twips to EMU
                }
                if let Some(pitch) = pitch {
                    paragraph(&mut edits, xml, &styles, block, pitch, false);
                }
                continue;
            }
            let Some(pitch) = pitch else { continue };
            if block.has_tag_name((W, "tbl")) {
                if let Some(area) = area {
                    let em = styles
                        .paragraph
                        .size
                        .and_then(|n| n.checked_mul(10))
                        .unwrap_or(pitch)
                        .min(pitch);
                    if let Some(range) = full_width_float(block, area, em) {
                        edits.push((range, String::new()));
                    }
                }
                for p in block.descendants().filter(|n| {
                    n.has_tag_name((W, "p"))
                        && n.parent()
                            .is_some_and(|parent| parent.has_tag_name((W, "tc")))
                }) {
                    paragraph(&mut edits, xml, &styles, p, pitch, false);
                }
            } else if block.has_tag_name((W, "sdt")) {
                let Some(content) = cached_toc(block, &mut edits) else {
                    continue;
                };
                for p in content.children().filter(|n| n.has_tag_name((W, "p"))) {
                    if child(p, "pPr").and_then(|pr| val(pr, "pStyle")).is_some() {
                        paragraph(&mut edits, xml, &styles, p, pitch, true);
                    }
                }
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(xml.len());
    let mut cursor = 0;
    for (range, replacement) in edits {
        out.push_str(xml.get(cursor..range.start)?);
        out.push_str(&replacement);
        cursor = range.end;
    }
    out.push_str(&xml[cursor..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: &str = r#"<w:sectPr><w:pgSz w:w="10000" w:h="15000"/>
        <w:pgMar w:left="1000" w:right="1000"/><w:docGrid w:type="lines" w:linePitch="312"/></w:sectPr>"#;

    fn doc(content: &str) -> String {
        format!(
            r#"<w:document xmlns:w="{W}" xmlns:wp="{WP}"><w:body>{content}{GRID}</w:body></w:document>"#
        )
    }

    fn styles() -> String {
        format!(
            r#"<w:styles xmlns:w="{W}">
            <w:style w:type="paragraph" w:default="1" w:styleId="body">
              <w:pPr><w:spacing w:line="360" w:lineRule="auto"/></w:pPr>
              <w:rPr><w:sz w:val="28"/></w:rPr>
            </w:style>
            <w:style w:type="paragraph" w:styleId="small">
              <w:basedOn w:val="body"/><w:rPr><w:sz w:val="24"/></w:rPr>
            </w:style>
            <w:style w:type="paragraph" w:styleId="head">
              <w:basedOn w:val="body"/><w:pPr><w:pageBreakBefore/><w:outlineLvl w:val="2"/></w:pPr>
            </w:style>
            <w:style w:type="character" w:styleId="cell"><w:rPr><w:sz w:val="20"/></w:rPr></w:style>
            </w:styles>"#
        )
    }

    #[test]
    fn grid_precedes_multiple_spacing_and_resolves_table_run_styles() {
        let xml = doc(r#"<w:p><w:r><w:t>正文</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="small"/><w:spacing w:after="120"/></w:pPr><w:r><w:t>说明</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:pPr/><w:r><w:rPr><w:rStyle w:val="cell"/></w:rPr><w:t>表格</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#);
        let updated = adapt(&xml, Some(&styles())).unwrap();
        let tree = Document::parse(&updated).unwrap();
        let spacing = tree
            .descendants()
            .filter(|n| n.has_tag_name((W, "spacing")))
            .collect::<Vec<_>>();
        assert_eq!(
            spacing
                .iter()
                .map(|&s| number(s, "line"))
                .collect::<Vec<_>>(),
            [Some(936), Some(468), Some(468)]
        );
        assert_eq!(number(spacing[1], "after"), Some(120));
        assert!(spacing
            .iter()
            .all(|s| s.attribute((W, "lineRule")) == Some("exact")));
    }

    #[test]
    fn respects_authored_spacing_opt_out_and_section_scope() {
        for props in [
            r#"<w:spacing w:line="360" w:lineRule="exact"/>"#,
            r#"<w:spacing w:line="240" w:lineRule="atLeast"/>"#,
            r#"<w:spacing w:line="200" w:lineRule="auto"/>"#,
            r#"<w:snapToGrid w:val="off"/>"#,
        ] {
            let xml = doc(&format!(
                r#"<w:p><w:pPr>{props}</w:pPr><w:r><w:t>保留</w:t></w:r></w:p>"#
            ));
            assert!(adapt(&xml, Some(&styles())).is_none());
        }
        let xml = doc(r#"<w:p><w:r><w:t>无网格</w:t></w:r></w:p>
            <w:p><w:pPr><w:sectPr/></w:pPr></w:p><w:p><w:r><w:t>English</w:t></w:r></w:p>"#);
        assert!(adapt(&xml, Some(&styles())).is_none());
    }

    #[test]
    fn only_suppresses_an_inherited_break_on_an_empty_section_terminator() {
        let xml = doc(&format!(
            r#"<w:p><w:r><w:t>封面</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="head"/>{GRID}</w:pPr></w:p>
            <w:p><w:r><w:t>新章</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="head"/><w:pageBreakBefore/>{GRID}</w:pPr></w:p>"#
        ));
        let updated = adapt(&xml, Some(&styles())).unwrap();
        let tree = Document::parse(&updated).unwrap();
        assert_eq!(
            tree.descendants()
                .filter(|n| n.has_tag_name((W, "pageBreakBefore")))
                .map(|n| n.attribute((W, "val")))
                .collect::<Vec<_>>(),
            [Some("0"), None]
        );
    }

    #[test]
    fn cached_toc_retains_visible_text_and_rejects_unknown_or_incomplete_fields() {
        let xml = doc(r#"<w:sdt><w:sdtPr><w:docPartObj>
            <w:docPartGallery w:val="Table of Contents"/></w:docPartObj></w:sdtPr>
            <w:sdtContent><w:p><w:pPr><w:pStyle w:val="body"/></w:pPr>
            <w:r><w:fldChar w:fldCharType="begin"/><w:instrText> TOC </w:instrText>
            <w:fldChar w:fldCharType="separate"/></w:r>
            <w:r><w:fldChar w:fldCharType="begin"/><w:instrText> HYPERLINK </w:instrText>
            <w:fldChar w:fldCharType="separate"/><w:t>章节</w:t><w:tab/>
            <w:fldChar w:fldCharType="begin"/><w:instrText> PAGEREF </w:instrText>
            <w:fldChar w:fldCharType="separate"/><w:t>12</w:t>
            <w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="end"/>
            <w:fldChar w:fldCharType="end"/></w:r></w:p></w:sdtContent></w:sdt>"#);
        let changed = adapt(&xml, Some(&styles())).unwrap();
        let tree = Document::parse(&changed).unwrap();
        assert!(changed.contains("<w:t>章节</w:t><w:tab/>"));
        assert!(changed.contains("<w:t>12</w:t>"));
        assert!(!changed.contains("fldChar") && !changed.contains("instrText"));
        let spacing = tree
            .descendants()
            .find(|n| n.has_tag_name((W, "spacing")))
            .unwrap();
        assert_eq!(number(spacing, "line"), Some(785));
        for other in [
            xml.replace("PAGEREF", "DATE"),
            xml.replace("Table of Contents", "Other"),
            xml.replacen(r#"<w:fldChar w:fldCharType="end"/>"#, "", 1),
            xml.replacen(r#"<w:fldChar w:fldCharType="separate"/>"#, "", 1),
        ] {
            assert!(adapt(&other, Some(&styles())).is_none());
        }
    }

    #[test]
    fn only_wraps_overflowing_trailing_inline_pictures() {
        let image = |cx| {
            format!(
                r#"<w:r><w:drawing><wp:inline><wp:extent cx="{cx}" cy="1000000"/></wp:inline></w:drawing></w:r>"#
            )
        };
        let large = image(3_000_000);
        let small = image(1_000_000);
        let xml = doc(&format!("<w:p>{large}{small}{large}</w:p>"));
        let wrapped = adapt(&xml, None).unwrap();
        assert_eq!(wrapped.matches("<w:br/>").count(), 1);
        Document::parse(&wrapped).unwrap();
        assert!(adapt(&doc(&format!("<w:p>{large}{small}</w:p>")), None).is_none());
        assert!(adapt(
            &doc(&format!(
                "<w:p>{large}{large}<w:r><w:t>tail</w:t></w:r></w:p>"
            )),
            None
        )
        .is_none());
        assert!(adapt(&xml.replace("wp:inline", "wp:anchor"), None).is_none());
        assert!(adapt(
            &xml.replace("<w:pgSz", r#"<w:cols w:num="2"/><w:pgSz"#),
            None
        )
        .is_none());
    }

    #[test]
    fn full_width_text_relative_table_reserves_space_but_narrow_tables_can_float() {
        let xml = doc(r#"<w:tbl><w:tblPr><w:tblLayout w:type="fixed"/>
            <w:tblpPr w:horzAnchor="page" w:vertAnchor="text" w:tblpX="1000"/></w:tblPr>
            <w:tblGrid><w:gridCol w:w="7900"/></w:tblGrid>
            <w:tr><w:tc><w:p><w:r><w:t>宽表</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#);
        let changed = adapt(&xml, None).unwrap();
        assert!(!changed.contains("tblpPr"));
        assert!(adapt(&xml.replace("7900", "4000"), None).is_none());
        assert!(adapt(&xml.replace("fixed", "autofit"), None).is_none());
        assert!(adapt(&xml.replace("text", "page"), None).is_none());
    }
}
