use super::hdoc_word_pdf::print_preview;
use handler_common::HandlerError;
use hcd_core::{Bundle, HcdError, HtmlPresentationOptions};
use std::path::Path;

pub(super) fn export(
    bundle: &Bundle,
    source: Option<&Path>,
    revision: u64,
    theme_stylesheet: Option<String>,
    browser: &Path,
    output: &Path,
) -> Result<usize, HandlerError> {
    let validation = hcd_core::validate_bundle(bundle).map_err(error)?;
    if !validation.valid {
        return Err(error("cannot export an invalid HCD bundle"));
    }
    let mut html = Vec::new();
    office_engine::render_hcd_html_with_chunks(
        bundle,
        &HtmlPresentationOptions {
            revision: Some(revision),
            max_output_bytes: 256 * 1024 * 1024,
            theme_stylesheet,
            ..Default::default()
        },
        &mut html,
        |chunk, html| {
            if chunk.region != "slide" {
                return Ok(Some(String::new()));
            }
            let decorated = if let Some(source) = source {
                let map = bundle.read_map_verified(chunk)?;
                hcd_formats::pptx_slide_preview(source, html, &map.entries)?
            } else {
                None
            };
            if chunk.continuation {
                let html = decorated.as_deref().unwrap_or(html);
                if !html.starts_with("<section ") {
                    return Err(HcdError::InvalidBundle(
                        "PPTX slide section is missing".into(),
                    ));
                }
                Ok(Some(html.replacen(
                    "<section ",
                    "<section data-hcd-print-continuation ",
                    1,
                )))
            } else {
                Ok(decorated)
            }
        },
    )
    .map_err(error)?;
    let nonce = uuid::Uuid::new_v4().simple();
    let policy = format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; font-src data:; img-src data:; base-uri 'none'; form-action 'none'\">"
    );
    let html = String::from_utf8(html)
        .map_err(error)?
        .replacen("<head>", &format!("<head>{policy}"), 1)
        .replacen(
            "</body></html>",
            &format!(
                "<script nonce=\"{nonce}\">{}</script></body></html>",
                include_str!("hdoc_pptx_print.js")
            ),
            1,
        );
    let temp = tempfile::tempdir().map_err(error)?;
    let (prepared, pdf) = print_preview(html, browser, temp.path(), "PowerPoint")?;
    let pages = regex::Regex::new(r#"<body\b[^>]*\bdata-hcd-print-page-count="(\d+)""#)
        .expect("constant page count pattern")
        .captures(&prepared)
        .and_then(|capture| capture[1].parse::<usize>().ok())
        .filter(|count| *count > 0)
        .ok_or_else(|| error("PowerPoint preview did not finish preparing slides for PDF"))?;
    if lopdf::Document::load(&pdf)
        .map_err(error)?
        .get_pages()
        .len()
        != pages
    {
        return Err(error(
            "PowerPoint PDF page count differs from the slide preview",
        ));
    }
    if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(error)?;
    }
    std::fs::copy(pdf, output).map_err(error)?;
    Ok(pages)
}

fn error(error: impl std::fmt::Display) -> HandlerError {
    HandlerError::OperationFailed(error.to_string())
}
