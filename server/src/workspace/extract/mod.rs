mod office;
mod outline;
mod xml;

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::Path;

use zip::ZipArchive;

use crate::workspace::files::{decode_text, format_size, language_for, looks_binary};
use outline::{Budget, Entry, Outcome, SkippedFolder};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub upload_bytes: u64,
    pub archive_files: usize,
    pub unpacked_bytes: u64,
    pub entry_bytes: u64,
    pub text_chars: usize,
    pub file_chars: usize,
}

impl Limits {
    pub fn new(upload_bytes: u64, archive_files: usize, unpacked_bytes: u64) -> Self {
        Self {
            upload_bytes,
            archive_files,
            unpacked_bytes,
            entry_bytes: 20 * 1024 * 1024,
            text_chars: 4_000_000,
            file_chars: 250_000,
        }
    }
}

pub struct Extracted {
    pub language: &'static str,
    pub content: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Archive,
    Word,
    Slides,
    Sheets,
    Pdf,
    Text,
}

const ZIP_MAGIC: [&[u8]; 3] = [b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"];
const OLE_MAGIC: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const MEDIA_MAGIC: [&[u8]; 10] = [
    b"\x89PNG",
    b"\xFF\xD8\xFF",
    b"GIF8",
    b"RIFF",
    b"MZ",
    b"\x7FELF",
    b"ID3",
    b"OggS",
    b"fLaC",
    b"\x1A\x45\xDF\xA3",
];
const NESTED_ARCHIVES: &[&str] = &[
    "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "jar", "war", "apk",
];
const SKIPPED_FOLDERS: &[(&str, &str)] = &[
    ("node_modules", "installed dependencies"),
    (".git", "version control data"),
    (".svn", "version control data"),
    (".hg", "version control data"),
    ("target", "build output"),
    ("dist", "build output"),
    ("build", "build output"),
    ("out", "build output"),
    (".next", "build output"),
    (".nuxt", "build output"),
    (".turbo", "build cache"),
    (".cache", "cache"),
    ("__pycache__", "cache"),
    (".pytest_cache", "cache"),
    (".venv", "virtual environment"),
    ("venv", "virtual environment"),
    (".idea", "editor settings"),
    (".gradle", "build cache"),
    ("Pods", "installed dependencies"),
];
const IGNORED: &[&str] = &["__MACOSX", ".DS_Store", "Thumbs.db", "desktop.ini"];

const UNSUPPORTED_MEDIA: &str =
    "Solis reads documents, code, data files and ZIP archives. It can't read images, audio, video or programs.";
const LEGACY_OFFICE: &str =
    "This is an older Microsoft Office format that Solis can't read. Save it as .docx, .xlsx, .pptx or PDF and attach it again.";

fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn starts_with_any(bytes: &[u8], signatures: &[&[u8]]) -> bool {
    signatures
        .iter()
        .any(|signature| bytes.starts_with(signature))
}

fn is_pdf(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(1024)]
        .windows(5)
        .any(|window| window == b"%PDF-")
}

fn kind(name: &str, bytes: &[u8]) -> Result<Kind, String> {
    let zip = starts_with_any(bytes, &ZIP_MAGIC);
    let invalid =
        |what: &str| format!("This file isn't a valid {what}. It may be damaged or renamed.");
    match extension(name).as_str() {
        "zip" => zip.then_some(Kind::Archive).ok_or_else(|| invalid("ZIP archive")),
        "docx" | "docm" | "dotx" => zip.then_some(Kind::Word).ok_or_else(|| invalid("Word document")),
        "pptx" | "pptm" => zip.then_some(Kind::Slides).ok_or_else(|| invalid("PowerPoint file")),
        "xlsx" | "xlsm" => zip.then_some(Kind::Sheets).ok_or_else(|| invalid("Excel workbook")),
        "pdf" => is_pdf(bytes).then_some(Kind::Pdf).ok_or_else(|| invalid("PDF")),
        "doc" | "xls" | "ppt" if bytes.starts_with(OLE_MAGIC) || looks_binary(bytes) => Err(LEGACY_OFFICE.into()),
        _ if bytes.starts_with(OLE_MAGIC) => Err(LEGACY_OFFICE.into()),
        _ if is_pdf(bytes) => Ok(Kind::Pdf),
        _ if zip => Ok(Kind::Archive),
        _ if starts_with_any(bytes, &MEDIA_MAGIC) && looks_binary(bytes) => Err(UNSUPPORTED_MEDIA.into()),
        _ if looks_binary(bytes) => Err(
            "Solis can read text, code, data files, PDFs, Office documents and ZIP archives. This file looks like another kind of binary file."
                .into(),
        ),
        _ => Ok(Kind::Text),
    }
}

pub fn extract(name: &str, bytes: Vec<u8>, limits: &Limits) -> Result<Extracted, String> {
    if bytes.is_empty() {
        return Err("This file is empty.".into());
    }
    let kind = kind(name, &bytes)?;
    if kind == Kind::Archive {
        return Ok(Extracted {
            language: "archive",
            content: archive_text(name, &bytes, limits)?,
        });
    }
    let language = match kind {
        Kind::Word => "docx",
        Kind::Slides => "pptx",
        Kind::Sheets => "xlsx",
        Kind::Pdf => "pdf",
        _ => language_for(Path::new(name)),
    };
    Ok(Extracted {
        language,
        content: document_text(kind, bytes, limits)?,
    })
}

fn document_text(kind: Kind, bytes: Vec<u8>, limits: &Limits) -> Result<String, String> {
    let text = match kind {
        Kind::Text => return Ok(decode_text(bytes)),
        Kind::Pdf => pdf_text(&bytes)?,
        Kind::Word => {
            let mut archive = open_zip(&bytes)?;
            let mut budget = limits.unpacked_bytes;
            let xml = read_named(
                &mut archive,
                "word/document.xml",
                limits.entry_bytes,
                &mut budget,
            )
            .ok_or_else(|| "This Word document couldn't be read. It may be damaged.".to_string())?;
            office::document_text(&xml)
        }
        Kind::Slides => slides_text(&bytes, limits)?,
        Kind::Sheets => sheets_text(&bytes, limits)?,
        Kind::Archive => return Err("Archives inside archives aren't opened.".into()),
    };
    if text.trim().is_empty() {
        return Err(match kind {
            Kind::Pdf => {
                "This PDF has no selectable text. It may be a scan or contain only images.".into()
            }
            _ => "This document doesn't contain any text.".into(),
        });
    }
    Ok(text)
}

fn open_zip(bytes: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>, String> {
    ZipArchive::new(Cursor::new(bytes)).map_err(|_| {
        "This archive couldn't be opened. It may be damaged or use an unsupported format."
            .to_string()
    })
}

enum ReadError {
    Unreadable,
    TooLarge,
    OverBudget,
}

fn read_limited(reader: impl Read, cap: u64, budget: &mut u64) -> Result<Vec<u8>, ReadError> {
    let allowed = cap.min(*budget);
    let mut bytes = Vec::new();
    reader
        .take(allowed + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Unreadable)?;
    if bytes.len() as u64 > allowed {
        return Err(if allowed < cap {
            ReadError::OverBudget
        } else {
            ReadError::TooLarge
        });
    }
    *budget -= bytes.len() as u64;
    Ok(bytes)
}

fn read_named(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    cap: u64,
    budget: &mut u64,
) -> Option<String> {
    let file = archive.by_name(name).ok()?;
    read_limited(file, cap, budget).ok().map(decode_text)
}

fn numbered_parts(archive: &ZipArchive<Cursor<&[u8]>>, prefix: &str) -> Vec<(u32, String)> {
    let mut parts: Vec<(u32, String)> = archive
        .file_names()
        .filter_map(|name| {
            office::part_number(name, prefix).map(|number| (number, name.to_string()))
        })
        .collect();
    parts.sort();
    parts
}

fn slides_text(bytes: &[u8], limits: &Limits) -> Result<String, String> {
    let mut archive = open_zip(bytes)?;
    let mut budget = limits.unpacked_bytes;
    let mut out = String::new();
    for (number, part) in numbered_parts(&archive, "ppt/slides/slide") {
        let Some(xml) = read_named(&mut archive, &part, limits.entry_bytes, &mut budget) else {
            continue;
        };
        let text = office::slide_text(&xml);
        if !text.is_empty() {
            out.push_str(&format!("Slide {number}:\n{text}\n\n"));
        }
    }
    Ok(out.trim_end().to_string())
}

fn sheets_text(bytes: &[u8], limits: &Limits) -> Result<String, String> {
    let mut archive = open_zip(bytes)?;
    let mut budget = limits.unpacked_bytes;
    let shared = read_named(
        &mut archive,
        "xl/sharedStrings.xml",
        limits.entry_bytes,
        &mut budget,
    )
    .map(|xml| office::shared_strings(&xml))
    .unwrap_or_default();
    let names = read_named(
        &mut archive,
        "xl/workbook.xml",
        limits.entry_bytes,
        &mut budget,
    )
    .map(|xml| office::sheet_names(&xml))
    .unwrap_or_default();
    let mut out = String::new();
    for (position, (number, part)) in numbered_parts(&archive, "xl/worksheets/sheet")
        .into_iter()
        .enumerate()
    {
        let Some(xml) = read_named(&mut archive, &part, limits.entry_bytes, &mut budget) else {
            continue;
        };
        let title = names
            .get(position)
            .cloned()
            .unwrap_or_else(|| format!("Sheet {number}"));
        out.push_str(&format!(
            "Sheet: {title}\n{}\n\n",
            office::sheet_text(&xml, &shared)
        ));
    }
    Ok(out.trim_end().to_string())
}

fn pdf_text(bytes: &[u8]) -> Result<String, String> {
    match std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(bytes)) {
        Ok(Ok(text)) => Ok(collapse_blank_lines(&text)),
        Ok(Err(_)) => Err(
            "This PDF couldn't be read. It may be password-protected, damaged or use an unsupported format.".into(),
        ),
        Err(_) => Err("This PDF couldn't be read. It may be damaged or use an unsupported format.".into()),
    }
}

fn collapse_blank_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim_end();
        blank = if line.is_empty() { blank + 1 } else { 0 };
        if blank <= 1 {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim().to_string()
}

fn display_path(raw: &str) -> String {
    raw.replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .collect::<Vec<_>>()
        .join("/")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

fn skipped_folder(path: &str) -> Option<(String, &'static str)> {
    let parts: Vec<&str> = path.split('/').collect();
    parts[..parts.len().saturating_sub(1)]
        .iter()
        .enumerate()
        .find_map(|(index, part)| {
            SKIPPED_FOLDERS
                .iter()
                .find(|(name, _)| name == part)
                .map(|(_, reason)| (parts[..=index].join("/"), *reason))
        })
}

fn archive_text(name: &str, bytes: &[u8], limits: &Limits) -> Result<String, String> {
    let mut archive = open_zip(bytes)?;
    if archive.len() > limits.archive_files {
        return Err(format!(
            "This archive contains {} entries. Archives can contain up to {} files.",
            archive.len(),
            limits.archive_files
        ));
    }
    let mut entries: Vec<Entry> = Vec::new();
    let mut folders: BTreeMap<String, (&'static str, usize)> = BTreeMap::new();
    let mut budget = limits.unpacked_bytes;
    let mut unreadable = 0usize;
    for index in 0..archive.len() {
        let file = match archive.by_index(index) {
            Ok(file) => file,
            Err(_) => {
                unreadable += 1;
                entries.push(Entry {
                    path: format!("(unreadable entry {unreadable})"),
                    outcome: Outcome::Skipped("encrypted or uses unsupported compression".into()),
                });
                continue;
            }
        };
        if file.is_dir() {
            continue;
        }
        let shown = display_path(file.name());
        if shown.split('/').any(|part| IGNORED.contains(&part)) {
            continue;
        }
        let Some(safe) = file.enclosed_name() else {
            entries.push(Entry {
                path: if shown.is_empty() {
                    "(unnamed entry)".into()
                } else {
                    shown
                },
                outcome: Outcome::Skipped("unsafe path, not read".into()),
            });
            continue;
        };
        let path = display_path(&safe.to_string_lossy());
        if let Some((folder, reason)) = skipped_folder(&path) {
            folders.entry(folder).or_insert((reason, 0)).1 += 1;
            continue;
        }
        let skip = |reason: String| Entry {
            path: path.clone(),
            outcome: Outcome::Skipped(reason),
        };
        if NESTED_ARCHIVES.contains(&extension(&path).as_str()) {
            entries.push(skip("archive inside the archive, not opened".into()));
            continue;
        }
        if file.size() > limits.entry_bytes {
            entries.push(skip(format!(
                "{}, too large to read",
                format_size(file.size() as i64)
            )));
            continue;
        }
        if budget == 0 {
            entries.push(skip("not read: archive size limit reached".into()));
            continue;
        }
        let content = match read_limited(file, limits.entry_bytes, &mut budget) {
            Ok(content) => content,
            Err(ReadError::TooLarge) => {
                entries.push(skip("too large to read".into()));
                continue;
            }
            Err(ReadError::OverBudget) => {
                budget = 0;
                entries.push(skip("not read: archive size limit reached".into()));
                continue;
            }
            Err(ReadError::Unreadable) => {
                entries.push(skip("couldn't be read".into()));
                continue;
            }
        };
        let outcome = match kind(&path, &content) {
            Ok(Kind::Archive) => Outcome::Skipped("archive inside the archive, not opened".into()),
            Ok(_) if content.is_empty() => Outcome::Skipped("empty file".into()),
            Ok(kind) => match document_text(kind, content, limits) {
                Ok(text) => Outcome::Read(text),
                Err(reason) => Outcome::Skipped(reason),
            },
            Err(_) => Outcome::Skipped("binary file, not read".into()),
        };
        entries.push(Entry { path, outcome });
    }
    if entries.is_empty() && folders.is_empty() {
        return Err("This archive is empty.".into());
    }
    let skipped: Vec<SkippedFolder> = folders
        .into_iter()
        .map(|(path, (reason, files))| SkippedFolder {
            path,
            reason,
            files,
        })
        .collect();
    Ok(outline::render(
        name,
        entries,
        &skipped,
        &Budget {
            total_chars: limits.text_chars,
            file_chars: limits.file_chars,
            tree_lines: 3000,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_kinds_from_names_and_contents() {
        assert_eq!(kind("a.zip", b"PK\x03\x04rest"), Ok(Kind::Archive));
        assert!(kind("a.zip", b"hello").is_err());
        assert_eq!(kind("a.docx", b"PK\x03\x04"), Ok(Kind::Word));
        assert_eq!(kind("a.pdf", b"%PDF-1.7\n"), Ok(Kind::Pdf));
        assert!(kind("a.pdf", b"not a pdf").is_err());
        assert_eq!(kind("a.doc", OLE_MAGIC), Err(LEGACY_OFFICE.to_string()));
        assert_eq!(kind("a.txt", b"plain"), Ok(Kind::Text));
        assert_eq!(
            kind("a.png", b"\x89PNG\r\n\x1a\n\x00\x00"),
            Err(UNSUPPORTED_MEDIA.to_string())
        );
        assert_eq!(kind("notes", b"%PDF-1.4"), Ok(Kind::Pdf));
    }

    #[test]
    fn cleans_paths_and_finds_skipped_folders() {
        assert_eq!(display_path("../../etc/passwd"), "etc/passwd");
        assert_eq!(display_path("C:\\proj\\src\\a.rs"), "C:/proj/src/a.rs");
        assert_eq!(
            skipped_folder("app/node_modules/react/index.js"),
            Some(("app/node_modules".to_string(), "installed dependencies"))
        );
        assert_eq!(skipped_folder("app/src/build.rs"), None);
        assert_eq!(skipped_folder("target"), None);
    }

    #[test]
    fn limits_reads() {
        let mut budget = 100;
        assert_eq!(
            read_limited(&b"hello"[..], 10, &mut budget).ok(),
            Some(b"hello".to_vec())
        );
        assert_eq!(budget, 95);
        assert!(matches!(
            read_limited(&[0u8; 20][..], 10, &mut budget),
            Err(ReadError::TooLarge)
        ));
        let mut small = 4;
        assert!(matches!(
            read_limited(&[0u8; 8][..], 10, &mut small),
            Err(ReadError::OverBudget)
        ));
        assert_eq!(small, 4);
    }
}
