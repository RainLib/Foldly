//! Default typography for the Word workbench.
//! Imported Word styles still own the appearance of existing paragraphs.

pub const DOCX_EDITOR_BODY_SIZE_PT: u16 = 12;
pub const DOCX_EDITOR_BODY_FONT: &str = "Times New Roman";

#[derive(Clone, Copy)]
pub struct DocxEditorHeading {
    pub size_half_points: u16,
    pub margin_twips: u16,
}

const HEADINGS: [DocxEditorHeading; 6] = [
    DocxEditorHeading {
        size_half_points: 48,
        margin_twips: 320,
    },
    DocxEditorHeading {
        size_half_points: 36,
        margin_twips: 300,
    },
    DocxEditorHeading {
        size_half_points: 28,
        margin_twips: 280,
    },
    DocxEditorHeading {
        size_half_points: 24,
        margin_twips: 320,
    },
    DocxEditorHeading {
        size_half_points: 20,
        margin_twips: 334,
    },
    DocxEditorHeading {
        size_half_points: 16,
        margin_twips: 374,
    },
];

pub fn docx_editor_heading(level: u8) -> Option<DocxEditorHeading> {
    HEADINGS.get(usize::from(level.checked_sub(1)?)).copied()
}

pub fn docx_editor_heading_css() -> String {
    HEADINGS.iter().enumerate().map(|(index, heading)| {
        let level = index + 1;
        let size = f64::from(heading.size_half_points) / 2.0;
        let margin = f64::from(heading.margin_twips) / 20.0;
        format!(
            "h{level}.hcd-editor-block{{font-size:{size}pt;font-weight:bold;line-height:normal;margin-block:{margin}pt;white-space:pre-wrap}}"
        )
    }).collect()
}
