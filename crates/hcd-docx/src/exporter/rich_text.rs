//! Splits only the affected source runs, retaining their original properties,
//! paragraph XML and every non-text child exactly once and in source order.
use super::*;

pub(super) fn rewrite(
    source: &mut dyn Read,
    output: impl Write,
    updates: &BTreeMap<u64, TextUpdate>,
) -> Result<(), HcdError> {
    let mut reader = Reader::from_reader(BufReader::new(source));
    reader.config_mut().check_end_names = true;
    let mut writer = Writer::new(output);
    let mut buffer = Vec::new();
    let mut ordinal = 0u64;
    let mut seen = BTreeSet::new();
    let mut run: Vec<Event<'static>> = Vec::new();
    let mut depth = 0usize;
    let mut bytes = 0usize;
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|e| HcdError::InvalidBundle(e.to_string()))?
            .into_owned();
        if depth > 0 {
            if matches!(event, Event::Eof) {
                return Err(HcdError::InvalidBundle(
                    "source XML ends inside an unclosed run".into(),
                ));
            }
            bytes += event.as_ref().len();
            if bytes > 16 * 1024 * 1024 || run.len() >= MAX_RUN_EVENTS {
                return Err(HcdError::ResourceLimit(
                    "Word rich text source run exceeds rewrite budget".into(),
                ));
            }
            if matches!(event, Event::Start(_)) {
                depth += 1;
            }
            if matches!(event, Event::End(_)) {
                depth -= 1;
            }
            run.push(event);
            if depth == 0 {
                flush(
                    &mut writer,
                    std::mem::take(&mut run),
                    updates,
                    &mut ordinal,
                    &mut seen,
                )?;
            }
        } else {
            match &event {
                Event::Start(start) if is_word_run(start.name().as_ref()) => {
                    run.push(event);
                    depth = 1;
                    bytes = 0;
                }
                Event::Start(start) | Event::Empty(start)
                    if local_name(start.name().as_ref()) == "t" =>
                {
                    ordinal += 1;
                    if updates.contains_key(&ordinal) {
                        return Err(HcdError::Unsupported(
                            "Word inline update has no writable source run".into(),
                        ));
                    }
                    writer.write_event(event)?;
                }
                Event::Eof => break,
                _ => writer.write_event(event)?,
            }
        }
        buffer.clear();
    }
    if seen.len() != updates.len() {
        return Err(HcdError::InvalidBundle(
            "source XML is missing mapped text ordinals".into(),
        ));
    }
    Ok(())
}

fn children(events: &[Event<'static>]) -> Result<Vec<std::ops::Range<usize>>, HcdError> {
    let mut result = Vec::new();
    let mut index = 1;
    while index + 1 < events.len() {
        let start = index;
        let mut depth = usize::from(matches!(events[index], Event::Start(_)));
        index += 1;
        while depth > 0 && index < events.len() - 1 {
            if matches!(events[index], Event::Start(_)) {
                depth += 1;
            }
            if matches!(events[index], Event::End(_)) {
                depth -= 1;
            }
            index += 1;
        }
        if depth > 0 {
            return Err(HcdError::InvalidBundle("unclosed Word run child".into()));
        }
        result.push(start..index);
    }
    Ok(result)
}

fn flush<W: Write>(
    writer: &mut Writer<W>,
    events: Vec<Event<'static>>,
    updates: &BTreeMap<u64, TextUpdate>,
    ordinal: &mut u64,
    seen: &mut BTreeSet<u64>,
) -> Result<(), HcdError> {
    let ranges = children(&events)?;
    let base = *ordinal;
    let count = events.iter().filter(|event| matches!(event, Event::Start(start) | Event::Empty(start) if local_name(start.name().as_ref()) == "t")).count() as u64;
    if !(1..=count).any(|offset| updates.contains_key(&(base + offset))) {
        *ordinal += count;
        return write_events(writer, events);
    }
    let properties = ranges.iter().find(|range| matches!(&events[range.start], Event::Start(start) | Event::Empty(start) if start.name().as_ref() == b"w:rPr"));
    let original_properties = properties
        .map(|range| events[range.clone()].to_vec())
        .unwrap_or_default();
    let mut first = true;
    for range in &ranges {
        if properties == Some(range) {
            continue;
        }
        let child = &events[range.clone()];
        let text_start = match &child[0] {
            Event::Start(start) | Event::Empty(start) if start.name().as_ref() == b"w:t" => {
                Some(start)
            }
            _ => None,
        };
        if let Some(start) = text_start {
            *ordinal += 1;
            let update = updates.get(ordinal);
            if let Some(update) = update {
                seen.insert(*ordinal);
                if let Some(runs) = &update.runs {
                    for run in runs {
                        let props =
                            marked_properties(&original_properties, run, update.font.as_ref())?;
                        write_run(
                            writer,
                            &events[0],
                            props,
                            text_events(start, &run.text),
                            &mut first,
                        )?;
                    }
                } else {
                    let props = font_properties(&original_properties, update.font.as_ref())?;
                    write_run(
                        writer,
                        &events[0],
                        props,
                        text_events(start, &update.text),
                        &mut first,
                    )?;
                }
            } else {
                write_run(
                    writer,
                    &events[0],
                    original_properties.clone(),
                    child.to_vec(),
                    &mut first,
                )?;
            }
        } else {
            if child.iter().all(|event| matches!(event, Event::Text(text) if text.as_ref().iter().all(u8::is_ascii_whitespace))) {
                write_events(writer, child.to_vec())?;
                continue;
            }
            if child.iter().any(|event| matches!(event, Event::Start(start) | Event::Empty(start) if local_name(start.name().as_ref()) == "t")) {
                return Err(HcdError::Unsupported("nested source text cannot be split into Word inline runs".into()));
            }
            write_run(
                writer,
                &events[0],
                original_properties.clone(),
                child.to_vec(),
                &mut first,
            )?;
        }
    }
    Ok(())
}

fn text_events(start: &BytesStart<'_>, text: &str) -> Vec<Event<'static>> {
    vec![
        Event::Start(start_with_space_preservation(start, text)),
        Event::Text(BytesText::new(text).into_owned()),
        Event::End(BytesEnd::new("w:t")),
    ]
}

fn write_run<W: Write>(
    writer: &mut Writer<W>,
    opening: &Event<'static>,
    props: Vec<Event<'static>>,
    content: Vec<Event<'static>>,
    first: &mut bool,
) -> Result<(), HcdError> {
    let Event::Start(start) = opening else {
        return Err(HcdError::InvalidBundle("missing Word run".into()));
    };
    let mut copy = BytesStart::new("w:r");
    for attr in start.attributes() {
        let attr = attr.map_err(|e| HcdError::InvalidBundle(e.to_string()))?;
        if *first || local_name(attr.key.as_ref()) != "textId" {
            copy.push_attribute(attr);
        }
    }
    writer.write_event(Event::Start(copy))?;
    write_events(writer, props)?;
    write_events(writer, content)?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    *first = false;
    Ok(())
}

fn font_properties(
    original: &[Event<'static>],
    font: Option<&HtmlFontNode>,
) -> Result<Vec<Event<'static>>, HcdError> {
    let mut events = vec![Event::Start(BytesStart::new("w:r"))];
    events.extend_from_slice(original);
    if let Some(font) = font {
        pin_run_fonts(&mut events, "w", font)?;
    }
    events.remove(0);
    Ok(events)
}

fn marked_properties(
    original: &[Event<'static>],
    run: &hcd_core::DocxInlineRun,
    font: Option<&HtmlFontNode>,
) -> Result<Vec<Event<'static>>, HcdError> {
    let inline_face = run.format.font.as_ref().map(|name| HtmlFontNode {
        latin: Some(name.clone()),
        east_asia: Some(name.clone()),
        bidi: Some(name.clone()),
    });
    let props = font_properties(original, inline_face.as_ref().or(font))?;
    let opening = match props.first() {
        Some(Event::Start(start) | Event::Empty(start)) => start.clone(),
        _ => BytesStart::new("w:rPr"),
    };
    let mut output = vec![Event::Start(opening)];
    let mut remainder = Vec::new();
    let size = run.format.size_half_points.map(|value| value.to_string());
    let mut replacements = BTreeMap::new();
    if let Some(bold) = run.bold {
        let value = if bold { "1" } else { "0" };
        replacements.extend([("w:b", value), ("w:bCs", value)]);
    }
    if let Some(italic) = run.italic {
        let value = if italic { "1" } else { "0" };
        replacements.extend([("w:i", value), ("w:iCs", value)]);
    }
    if let Some(color) = &run.format.color {
        replacements.insert("w:color", color.as_str());
    }
    if let Some(size) = size.as_deref() {
        replacements.extend([("w:sz", size), ("w:szCs", size)]);
    }
    if run.format.underline {
        replacements.insert("w:u", "single");
    }
    let mut replaced = BTreeSet::new();
    if matches!(props.first(), Some(Event::Start(_))) {
        for range in children(&props)? {
            let child = &props[range];
            let name = match &child[0] {
                Event::Start(start) | Event::Empty(start) => start.name().into_inner(),
                _ => b"",
            };
            if matches!(name, b"w:rStyle" | b"w:rFonts") {
                output.extend_from_slice(child);
            } else if let Some((name, value)) = std::str::from_utf8(name)
                .ok()
                .and_then(|name| replacements.get_key_value(name))
            {
                if replaced.insert(*name) {
                    remainder.push(value_property(name, value));
                }
            } else {
                remainder.extend_from_slice(child);
            }
        }
    }
    for (name, value) in replacements {
        if !replaced.contains(name) {
            output.push(value_property(name, value));
        }
    }
    output.extend(remainder);
    output.push(Event::End(BytesEnd::new("w:rPr")));
    Ok(output)
}

fn value_property(name: &'static str, value: &str) -> Event<'static> {
    let mut start = BytesStart::new(name);
    start.push_attribute(("w:val", value));
    Event::Empty(start)
}

pub(super) fn block_runs(
    block: &hcd_core::EditorBlockView,
    template: &str,
    heading_size: Option<u16>,
) -> Result<String, HcdError> {
    let mut properties = Vec::new();
    let mut reader = Reader::from_str(template);
    loop {
        match reader
            .read_event()
            .map_err(|error| HcdError::InvalidBundle(error.to_string()))?
        {
            Event::Eof => break,
            event => properties.push(event.into_owned()),
        }
    }
    let font = block.content.font.as_ref().map(|font| HtmlFontNode {
        latin: font.latin.clone(),
        east_asia: font.east_asia.clone(),
        bidi: font.bidi.clone(),
    });
    let mut writer = Writer::new(Vec::new());
    let opening = Event::Start(BytesStart::new("w:r"));
    for inline in &block.content.inlines {
        let mut run = hcd_core::DocxInlineRun::from(inline);
        if let Some(size) = heading_size {
            run.bold = Some(true);
            run.format.size_half_points.get_or_insert(size);
        }
        let props = marked_properties(&properties, &run, font.as_ref())?;
        write_run(
            &mut writer,
            &opening,
            props,
            text_events(&BytesStart::new("w:t"), &run.text),
            &mut true,
        )?;
    }
    String::from_utf8(writer.into_inner())
        .map_err(|error| HcdError::InvalidBundle(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_marks_clone_source_properties_without_duplicating_drawings_breaks_or_run_ids() {
        let source = r#"<w:document xmlns:w="x" xmlns:w14="y"><w:body><w:p><w:pPr><w:jc w:val="center"/><w:spacing w:before="1200"/></w:pPr><w:r w14:textId="ABCD"><w:rPr><w:b></w:b><w:i/><w:color w:val="2463EB"/><w:sz w:val="68"/></w:rPr><w:t>标题</w:t><w:tab/><w:drawing/><w:t>尾</w:t></w:r><w:r><w:t>other</w:t></w:r></w:p></w:body></w:document>"#;
        let updates = BTreeMap::from([
            (
                1,
                TextUpdate {
                    text: "标题 普通😀".into(),
                    font: Some(HtmlFontNode {
                        latin: Some("Brand".into()),
                        ..Default::default()
                    }),
                    runs: Some(vec![
                        hcd_core::DocxInlineRun {
                            text: "标题".into(),
                            bold: Some(true),
                            italic: Some(false),
                            format: Default::default(),
                        },
                        hcd_core::DocxInlineRun {
                            text: " 普通😀".into(),
                            bold: Some(false),
                            italic: Some(false),
                            format: Default::default(),
                        },
                    ]),
                },
            ),
            (
                2,
                TextUpdate {
                    text: "尾改".into(),
                    font: None,
                    runs: None,
                },
            ),
        ]);
        let mut output = Vec::new();
        rewrite(&mut source.as_bytes(), &mut output, &updates).unwrap();
        let xml = String::from_utf8(output).unwrap();
        assert_eq!(xml.matches("w14:textId=\"ABCD\"").count(), 1, "{xml}");
        assert_eq!(xml.matches("<w:drawing/>").count(), 1, "{xml}");
        assert_eq!(xml.matches("<w:tab/>").count(), 1, "{xml}");
        assert_eq!(xml.matches("<w:sz w:val=\"68\"/>").count(), 5, "{xml}");
        assert_eq!(
            xml.matches("<w:color w:val=\"2463EB\"/>").count(),
            5,
            "{xml}"
        );
        assert!(
            xml.contains("<w:pPr><w:jc w:val=\"center\"/><w:spacing w:before=\"1200\"/></w:pPr>")
        );
        assert!(xml.contains("w:b w:val=\"0\""));
        assert!(xml.contains("xml:space=\"preserve\"> 普通😀"));
        assert!(xml.contains("w:ascii=\"Brand\""));
        assert!(xml.contains("<w:r><w:t>other</w:t></w:r>"));
        let mut reader = Reader::from_str(&xml);
        reader.config_mut().check_end_names = true;
        while !matches!(reader.read_event().unwrap(), Event::Eof) {}
    }
}
