# DOCX page estimates

```sh
officecli extract-text source.docx --with-offsets --with-pages --json
```

This opt-in mode lays out the current DOCX with rdocx and bundled fonts in Rust. It does not run LibreOffice or create a PDF. Use the estimates for display only. Viewer fonts, line wrapping, tables and unsupported drawing features can produce substantial differences from Word or WPS. Run the command again after edits.

The response uses the JSON success envelope. Within `data`, `full_text` and the existing span fields match ordinary extraction. All physical pages are one-based. All text offsets count Unicode scalars from zero. Range ends are exclusive.

| Field | Meaning |
| --- | --- |
| `meta.page_engine`, `meta.page_estimated`, `meta.total_pages` | `rdocx`, `true`, and the physical page count |
| `spans[].page` | Page of the first character, when known |
| `page_ranges[]` | Sorted `{start,end,page}` intervals. Use the interval containing the hit start for runs or table cells spanning pages. Gaps have no known page. |
| `bookmarks` | Bookmark name to first marked character's page, matched by source paragraph and character position |
| `images[]` | `name`, `part`, `occurrence_index`, nullable `shape_index`, and first painted `page` of each located drawing |

Media occurrences count from one per file name, in body order followed by sorted header and footer parts. Only inline body pictures use the one-based shape index. In-memory layout markers distinguish repeated embeds while preserving their DrawingML extents. Missing or unverified positions are omitted. A truncated layout fails the paged command. Ordinary extraction without the flag is unchanged.

## Pagination of CJK documents

The layout pass uses an in-memory copy. It resolves the paragraph and character styles used for spacing in CJK sections with a line grid (`w:docGrid w:type="lines"`). For normal-sized text, it rounds the estimated line box up to the section pitch before applying proportional spacing. Heading spacing accounts for leading on the first line. Exact spacing, minimum spacing, compressed lines and paragraphs that opt out of the grid retain their original settings. The font estimate can differ from an installed font.

A section break in an otherwise empty heading can inherit a page break. The copy suppresses that inherited break for a next-page section while preserving explicit breaks. Single-column layouts can also move the following pictures onto a new line when consecutive trailing inline images exceed the available width. A fixed floating table anchored to text that leaves less than a character at both margins occupies space in the CJK text flow. Other floating tables keep their wrapping settings.

A cached Word table of contents can contain nested hyperlink and page-reference fields. For supported fields in a CJK line-grid section, the layout copy uses the saved entries so the engine can trace visible labels back to their source runs. The printed numbers in the table of contents are preserved as text. Estimated physical pages still come from layout. Unsupported fields and incomplete controls are left intact.

These changes affect the estimated page metadata and drawing bounds. Text extraction, image export, bookmark offsets and editing continue to use the source package. Compare the same file version against a consistent viewer and font set when evaluating accuracy. Total page count alone does not measure placement accuracy.

## Original images and drawing anchors

```sh
officecli extract-text source.docx --with-offsets --with-images --image-output-dir ./images --json
officecli extract-text source.docx --with-images --json
officecli extract-text source.docx --with-images --image-output-dir ./mask --image-name image2.png --json
```

Use `--with-offsets` for text and spans. Add `--with-pages` to that command when estimated physical pages are needed. Image-only mode skips text extraction and layout. With no output directory the command returns metadata only.

* `data.media[]` lists PNG and JPEG files in original ZIP order, including unreferenced media. Each entry includes a one-based `image_index`, package `part`, unique `name`, `size_bytes`, and pixel `width` and `height` when known. Each exported file has a `file_path` relative to the output directory. Shared references use one original file. An existing file at that path is replaced atomically. Use a dedicated directory for each job.
* `data.images[]` lists drawing occurrences with their owning XML `part`, `name`, `occurrence_index` and `shape_index`. Supported media link to `media[]` by `image_index`. Each story has its own zero-based `paragraph_index` and `char_offset`. The latter counts UTF-16 units of preceding `w:t` text for Java ordering. Use span offsets for text edits.
* Paged results can include the first painted `page` and a page-local `bbox_pt` in points, ordered left, top, right, bottom. Nested groups can omit bounds. Unpainted drawings retain their anchors. OCR and masking use original pixel coordinates.
* `images[].mrc` contains the decoded pdf2docx layer metadata from the anchor. Preserve all native layers when composing the recognition image. Map each hit back to intersecting layers before masking.
* Repeat `--image-name` to export a subset. The catalog stays complete and only exported entries get a path. Selection accepts existing media names, prefixed names and legacy `embedded_N` or `media_N_...` aliases. An unknown size must never be used to infer that the image is tiny.
