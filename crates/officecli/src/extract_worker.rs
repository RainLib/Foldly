//! A private, sequential read-only worker. No socket or shared workspace.
//! Big-endian length-prefixed frames keep multiline JSON and filenames unambiguous.
use crate::commands::{extract_from_handler, Command};
use clap::Parser;
use handler_common::{DocumentHandler, OutputFormat};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::path::Path;

const MAX_REQUEST: usize = 1024 * 1024;
const MAX_RESPONSE: usize = 64 * 1024 * 1024;
const CACHE_DOC_BYTES: u64 = 16 * 1024 * 1024;
const CACHE_RESULT_BYTES: usize = 8 * 1024 * 1024;

struct Context {
    file: String,
    digest: [u8; 32],
    handler: Box<dyn DocumentHandler>,
    last: Option<(Vec<String>, String)>,
}

#[derive(Default)]
struct Worker {
    current: Option<Context>,
}

impl Worker {
    fn extract(&mut self, args: Vec<String>) -> anyhow::Result<String> {
        let cli = crate::Cli::try_parse_from(
            std::iter::once("officecli").chain(args.iter().map(String::as_str)),
        )?;
        let Some(Command::ExtractText(cmd)) = cli.command else {
            anyhow::bail!("expected extract-text")
        };
        let path = Path::new(&cmd.file);
        anyhow::ensure!(
            cli.json
                && cli.resident_serve.is_none()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("docx")),
            "expected DOCX JSON"
        );
        let mut file = std::fs::File::open(path)?;
        let metadata = file.metadata()?;
        anyhow::ensure!(metadata.is_file(), "not a regular file");
        if metadata.len() > CACHE_DOC_BYTES || crate::resident_available(&cmd.file) {
            self.current = None;
            let output = crate::commands::handle_extract_text(cmd, OutputFormat::Json)?;
            return Ok(crate::commands::ensure_json_success_envelope(&output));
        }
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        let digest: [u8; 32] = hash.finalize().into();
        // A path can be overwritten in place within one filesystem timestamp.
        if !self
            .current
            .as_ref()
            .is_some_and(|c| c.file == cmd.file && c.digest == digest)
        {
            self.current = None;
            self.current = Some(Context {
                handler: crate::open_handler_direct(&cmd.file, false)?,
                file: cmd.file.clone(),
                digest,
                last: None,
            });
        }
        let context = self.current.as_mut().expect("initialized context");
        // An export must recreate deleted media even when its arguments are identical.
        let cacheable = cmd.image_output_dir.is_none();
        if cacheable {
            if let Some((old, output)) = &context.last {
                if *old == args {
                    return Ok(output.clone());
                }
            }
        }
        let result = extract_from_handler(context.handler.as_ref(), cmd, OutputFormat::Json)?;
        let result = crate::commands::ensure_json_success_envelope(&result);
        if cacheable && result.len() <= CACHE_RESULT_BYTES {
            context.last = Some((args, result.clone()));
        }
        Ok(result)
    }
}

pub(crate) fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    output.write_all(b"OCX1")?;
    output.flush()?;
    let mut worker = Worker::default();
    loop {
        let mut header = [0; 4];
        if input.read(&mut header[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut header[1..])?;
        let n = u32::from_be_bytes(header) as usize;
        if n == 0 || n > MAX_REQUEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut data = vec![0; n];
        input.read_exact(&mut data)?;
        let result = serde_json::from_slice(&data)
            .map_err(anyhow::Error::from)
            .and_then(|args| worker.extract(args));
        let (status, text) = match result {
            Ok(value) if value.len() <= MAX_RESPONSE => (0u8, value),
            Ok(_) => {
                worker.current = None;
                (2, String::new())
            }
            Err(_) => {
                worker.current = None;
                (1, String::new())
            }
        };
        output.write_all(&[status])?;
        output.write_all(&(text.len() as u32).to_be_bytes())?;
        output.write_all(text.as_bytes())?;
        output.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_mutations_and_bad_frames_without_executing_arbitrary_commands() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.docx");
        let mut input = vec![];
        for payload in [
            serde_json::to_vec(&("create", path.to_str().unwrap(), "--json")).unwrap(),
            vec![b'['],
        ] {
            input.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            input.extend(payload);
        }
        let mut out = vec![];
        serve(&input[..], &mut out).unwrap();
        assert_eq!(&out, b"OCX1\x01\0\0\0\0\x01\0\0\0\0");
        assert!(!path.exists());
        assert!(serve(&u32::MAX.to_be_bytes()[..], io::sink()).is_err());
    }

    #[test]
    fn refreshes_edits_and_does_not_hold_two_documents() {
        let dir = tempfile::tempdir().unwrap();
        let mut worker = Worker::default();
        for (name, word) in [
            ("a.docx", "alpha"),
            ("a.docx", "bravo"),
            ("b.docx", "delta"),
        ] {
            let path = dir.path().join(name);
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for (part,text) in [("[Content_Types].xml","<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>".to_string()),
                ("word/document.xml",format!("<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>{word}</w:t></w:r></w:p></w:body></w:document>"))]{
                zip.start_file(part,zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            drop(zip.finish().unwrap());
            let args = vec![
                "extract-text".into(),
                path.to_string_lossy().into_owned(),
                "--with-offsets".into(),
                "--json".into(),
            ];
            let first = worker.extract(args.clone()).unwrap();
            let value: serde_json::Value = serde_json::from_str(&first).unwrap();
            assert_eq!(value["success"], true);
            assert_eq!(value["data"]["full_text"], word);
            assert_eq!(first, worker.extract(args).unwrap());
            assert_eq!(
                worker.current.as_ref().unwrap().file,
                path.to_string_lossy()
            );
        }
    }
}
