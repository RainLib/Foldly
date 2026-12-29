use clap::Args;
use handler_common::{HandlerError, OutputFormat};

/// Extract document text with offset→path mapping for AI agent positioning.
#[derive(Args)]
pub struct ExtractTextCommand {
    /// Document file path
    pub file: String,

    /// Include offset→path mapping
    #[arg(long)]
    pub with_offsets: bool,

    /// Add estimated 1-based DOCX pages, bookmark starts and image occurrences (JSON).
    #[arg(long, requires = "with_offsets")]
    pub with_pages: bool,

    /// List original PNG/JPEG media and drawing positions in DOCX (JSON).
    #[arg(long)]
    pub with_images: bool,

    /// Export each original image once, returning paths relative to this directory.
    #[arg(long, requires = "with_images")]
    pub image_output_dir: Option<std::path::PathBuf>,

    /// Export only matching media names or legacy image aliases (repeatable).
    #[arg(long, requires = "image_output_dir")]
    pub image_name: Vec<String>,
}

pub fn handle_extract_text(
    cmd: ExtractTextCommand,
    format: OutputFormat,
) -> Result<String, HandlerError> {
    let handler = crate::open_handler(&cmd.file, false)?;

    extract_from_handler(handler.as_ref(), cmd, format)
}

pub(crate) fn extract_from_handler(
    handler: &dyn handler_common::DocumentHandler,
    cmd: ExtractTextCommand,
    format: OutputFormat,
) -> Result<String, HandlerError> {
    if cmd.with_images {
        if !matches!(format, OutputFormat::Json) {
            return Err(HandlerError::InvalidArgument(
                "--with-images requires --json".into(),
            ));
        }
        return Ok(super::json_data_envelope(
            handler.extract_text_with_images(
                cmd.with_offsets,
                cmd.with_pages,
                cmd.image_output_dir.as_deref(),
                &cmd.image_name,
            )?,
            true,
        ));
    }

    if cmd.with_pages {
        if !matches!(format, OutputFormat::Json) {
            return Err(HandlerError::InvalidArgument(
                "--with-pages requires --json".into(),
            ));
        }
        return Ok(super::json_data_envelope(
            handler.extract_text_with_pages()?,
            true,
        ));
    }

    if cmd.with_offsets {
        let map = handler.extract_text_with_offsets()?;
        match format {
            OutputFormat::Text => {
                let mut result = String::new();
                result.push_str(&map.full_text);
                result.push_str("\n\n--- Offset→Path Mapping ---\n");
                for span in &map.spans {
                    result.push_str(&format!(
                        "  [{}..{}] → {} ({})\n",
                        span.start, span.end, span.path, span.element_type
                    ));
                }
                Ok(result)
            }
            OutputFormat::Json => Ok(serde_json::to_string_pretty(&map)?),
        }
    } else {
        let text = handler.view_as_text(handler_common::ViewOptions::default())?;
        match format {
            OutputFormat::Text => Ok(text),
            OutputFormat::Json => {
                Ok(serde_json::json!({"text": text, "format": handler.format_name()}).to_string())
            }
        }
    }
}
