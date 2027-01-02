//! 첨부를 AI 가 읽을 수 있는 모양으로 작업 폴더에 둔다. AI 의 읽기 도구는 글, 그림, PDF 만 열 수 있어서
//! 압축은 풀고 엑셀은 CSV 로, 워드와 한글(hwpx)은 글로 바꾼다.

use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use calamine::{Data, Reader as _, Sheets, open_workbook_auto};
use encoding_rs::EUC_KR;
use quick_xml::events::Event;
use zip::ZipArchive;

const MOST_FILES: usize = 2000;
const MOST_BYTES: u64 = 300 << 20;
const TOO_LARGE: &str = "the attachments are too large";
const STOPPED: &str = "stopped";
/// 압축 안의 압축과 폴더를 따라 들어가는 깊이
const DEPTH: usize = 6;
/// AI 에게 이름을 적어 주는 파일 수
const LISTED: usize = 300;

pub struct Desk<'a> {
    root: &'a Path,
    files: Vec<PathBuf>,
    notes: Vec<String>,
    count: usize,
    bytes: u64,
    stopped: &'a dyn Fn() -> bool,
}

/// 첨부를 `root` 에 두고, AI 에게 알려 줄 말을 돌려준다. `stopped` 가 참이 되면 그만둔다
pub fn place(root: &Path, attached: &[PathBuf], stopped: &dyn Fn() -> bool) -> Result<String, String> {
    if attached.is_empty() {
        return Ok(String::new());
    }
    let mut desk = Desk {
        root,
        files: Vec::new(),
        notes: Vec::new(),
        count: 0,
        bytes: 0,
        stopped,
    };
    for path in attached {
        let name = path.file_name().ok_or_else(|| format!("cannot read {}", path.display()))?;
        desk.take(path, root, &clean(&name.to_string_lossy()), 0)?;
    }
    Ok(desk.told())
}

impl Desk<'_> {
    fn told(&self) -> String {
        let show = |path: &Path| {
            let path = path.strip_prefix(self.root).unwrap_or(path);
            format!("./{}", path.to_string_lossy().replace('\\', "/"))
        };
        let mut out = String::from("\n\nAttached files in the working folder:");
        for file in self.files.iter().take(LISTED) {
            out.push_str(&format!("\n{}", show(file)));
        }
        if let Some(more @ 1..) = self.files.len().checked_sub(LISTED) {
            out.push_str(&format!("\nand {more} more files that are not listed. Tell the user so."));
        }
        for note in &self.notes {
            out.push_str(&format!("\nNote: {note}"));
        }
        out
    }

    fn take(&mut self, from: &Path, folder: &Path, name: &str, depth: usize) -> Result<(), String> {
        match self.copy(from, folder, name, depth)? {
            Ok(()) => Ok(()),
            Err(error) if depth == 0 => Err(format!("cannot read {}: {error}", from.display())),
            // 폴더 안의 파일 하나 때문에 나머지를 버리지 않는다
            Err(error) => {
                self.notes
                    .push(format!("{} was left out: {error}. Tell the user so", from.display()));
                Ok(())
            }
        }
    }

    /// `save` 처럼 안쪽 오류는 읽지 못한 것이다
    fn copy(&mut self, from: &Path, folder: &Path, name: &str, depth: usize) -> Result<std::io::Result<()>, String> {
        let about = match fs::metadata(from) {
            Ok(about) => about,
            Err(error) => return Ok(Err(error)),
        };
        if !about.is_dir() {
            // 이름 있는 파이프는 쓰는 쪽이 없으면 여는 데서 멈춘다
            if !about.is_file() {
                self.notes.push(format!("{} was left out because it is not a file", from.display()));
                return Ok(Ok(()));
            }
            let mut file = match File::open(from) {
                Ok(file) => file,
                Err(error) => return Ok(Err(error)),
            };
            return Ok(match self.save(&mut file, folder, name)? {
                Ok(path) => {
                    self.open(path, depth)?;
                    Ok(())
                }
                Err(error) => Err(error),
            });
        }
        let mut inside: Vec<_> = match fs::read_dir(from) {
            Ok(inside) => inside.flatten().collect(),
            Err(error) => return Ok(Err(error)),
        };
        let into = free(folder, name);
        fs::create_dir_all(&into).map_err(|error| error.to_string())?;
        inside.sort_by_key(|entry| entry.file_name());
        for entry in inside {
            let name = entry.file_name().to_string_lossy().into_owned();
            // 바로가기를 따라가면 끌어다 놓지 않은 파일까지 AI 에게 넘어간다
            if name.starts_with('.') || entry.file_type().map_or(true, |kind| kind.is_symlink()) {
                continue;
            }
            if depth >= DEPTH {
                self.notes.push(format!("folders below {} were left out", into.display()));
                break;
            }
            self.take(&entry.path(), &into, &clean(&name), depth + 1)?;
        }
        Ok(Ok(()))
    }

    /// 한도를 세면서 적는다. 바깥쪽 오류는 한도를 넘거나 쓰지 못한 것, 안쪽은 읽지 못한 것이다
    fn save(&mut self, from: &mut impl Read, folder: &Path, name: &str) -> Result<std::io::Result<PathBuf>, String> {
        self.count += 1;
        if self.count > MOST_FILES {
            return Err(TOO_LARGE.into());
        }
        let path = free(folder, name);
        let mut to = File::create(&path).map_err(|error| error.to_string())?;
        let mut buffer = vec![0; 1 << 16];
        loop {
            if (self.stopped)() {
                return Err(STOPPED.into());
            }
            let size = match from.read(&mut buffer) {
                Ok(0) => return Ok(Ok(path)),
                Ok(size) => size,
                Err(error) => {
                    drop(to);
                    let _ = fs::remove_file(&path);
                    return Ok(Err(error));
                }
            };
            self.bytes += size as u64;
            if self.bytes > MOST_BYTES {
                return Err(TOO_LARGE.into());
            }
            to.write_all(&buffer[..size]).map_err(|error| error.to_string())?;
        }
    }

    /// 그대로는 읽지 못하는 파일을 바꾼다
    fn open(&mut self, path: PathBuf, depth: usize) -> Result<(), String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        match kind.as_str() {
            "zip" if depth < DEPTH => self.unpack(&path, depth),
            "xls" => self.sheets(&path),
            "xlsx" | "xlsm" | "xlsb" | "ods" | "docx" | "hwpx" => {
                self.weigh(&path)?;
                if matches!(kind.as_str(), "docx" | "hwpx") {
                    self.document(&path, &kind)
                } else {
                    self.sheets(&path)
                }
            }
            "zip" | "7z" | "rar" | "gz" | "tar" | "tgz" | "alz" | "egg" => {
                self.notes.push(format!(
                    "{name} is an archive that FieldMock cannot unpack. Ask the user to unpack it and attach the files"
                ));
                Ok(())
            }
            "doc" | "hwp" | "ppt" | "pptx" => {
                self.notes
                    .push(format!("{name} cannot be read. Ask the user to save it as PDF and attach that"));
                Ok(())
            }
            _ => {
                self.files.push(path);
                Ok(())
            }
        }
    }

    fn unpack(&mut self, path: &Path, depth: usize) -> Result<(), String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let broken = |error: &dyn std::fmt::Display| format!("{name} could not be unpacked: {error}");
        let archive = File::open(path).map_err(|error| error.to_string()).map(ZipArchive::new);
        let mut archive = match archive? {
            Ok(archive) => archive,
            Err(error) => {
                self.notes.push(broken(&error));
                return Ok(());
            }
        };
        let into = free(
            path.parent().unwrap_or(self.root),
            &path.file_stem().unwrap_or_default().to_string_lossy(),
        );
        fs::create_dir_all(&into).map_err(|error| error.to_string())?;
        // 풀고 나면 사본은 지우므로 크기를 두 번 세지 않는다
        self.bytes = self.bytes.saturating_sub(fs::metadata(path).map_or(0, |about| about.len()));
        for index in 0..archive.len() {
            let mut entry = match archive.by_index(index) {
                Ok(entry) => entry,
                Err(zip::result::ZipError::UnsupportedArchive(zip::result::ZipError::PASSWORD_REQUIRED)) => {
                    self.notes.push(format!(
                        "{name} is protected by a password. Ask the user to unpack it and attach the files"
                    ));
                    break;
                }
                Err(error) => {
                    self.notes.push(broken(&error));
                    continue;
                }
            };
            let Some(parts) = inside(&written(entry.name_raw(), &entry.name().unwrap_or_default())) else {
                continue;
            };
            if entry.is_dir() || entry.is_symlink() {
                continue;
            }
            let Some((file, folders)) = parts.split_last() else { continue };
            let folder = folders.iter().fold(into.clone(), |folder, part| folder.join(part));
            if let Err(error) = fs::create_dir_all(&folder) {
                self.notes.push(broken(&error));
                continue;
            }
            match self.save(&mut entry, &folder, file)? {
                Ok(saved) => self.open(saved, depth + 1)?,
                Err(error) => self.notes.push(broken(&error)),
            }
        }
        drop(archive);
        let _ = fs::remove_file(path);
        Ok(())
    }

    /// 문서도 압축이다. 메모리에 올리기 전에 풀린 크기를 재어 본다
    fn weigh(&self, path: &Path) -> Result<(), String> {
        let Ok(mut archive) = ZipArchive::new(File::open(path).map_err(|error| error.to_string())?) else {
            return Ok(());
        };
        let mut left = MOST_BYTES;
        for index in 0..archive.len() {
            if (self.stopped)() {
                return Err(STOPPED.into());
            }
            // 읽지 못하는 문서는 여는 쪽이 이유를 알린다
            let Ok(entry) = archive.by_index(index) else { return Ok(()) };
            let size = std::io::copy(&mut entry.take(left + 1), &mut std::io::sink()).unwrap_or(0);
            left = left.checked_sub(size).ok_or(TOO_LARGE)?;
        }
        Ok(())
    }

    fn sheets(&mut self, path: &Path) -> Result<(), String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut book = match open_workbook_auto(path) {
            Ok(book) => book,
            Err(error) => {
                self.notes.push(format!("{name} could not be read: {error}"));
                return Ok(());
            }
        };
        for sheet in book.sheet_names() {
            let mut table = Table {
                most: MOST_BYTES.saturating_sub(self.bytes) as usize,
                ..Table::default()
            };
            match table.fill(&mut book, &sheet, self.stopped) {
                Ok(()) => {}
                Err(error) if error == TOO_LARGE || error == STOPPED => return Err(error),
                Err(error) => {
                    self.notes
                        .push(format!("the sheet {sheet} of {name} could not be read: {error}. Tell the user so"));
                    continue;
                }
            }
            if !table.text.is_empty() {
                self.convert(path, &format!("{name}.{}.csv", clean(&sheet)), &table.text)?;
            }
        }
        Ok(())
    }

    fn document(&mut self, path: &Path, kind: &str) -> Result<(), String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let file = File::open(path).map_err(|error| error.to_string())?;
        match words(file, kind) {
            Ok(text) => {
                self.notes
                    .push(format!("{name}.txt has only the text of {name}, without its pictures"));
                self.convert(path, &format!("{name}.txt"), &text)
            }
            Err(error) => {
                self.notes.push(format!("{name} could not be read: {error}"));
                Ok(())
            }
        }
    }

    fn convert(&mut self, path: &Path, name: &str, text: &str) -> Result<(), String> {
        let folder = path.parent().unwrap_or(self.root).to_path_buf();
        let saved = self.save(&mut text.as_bytes(), &folder, name)?;
        self.files.push(saved.map_err(|error| error.to_string())?);
        Ok(())
    }
}

/// 이미 있는 이름이면 뒤에 번호를 붙인다
fn free(folder: &Path, name: &str) -> PathBuf {
    let path = folder.join(name);
    if !path.exists() {
        return path;
    }
    let (stem, kind) = match name.rsplit_once('.') {
        Some((stem, kind)) if !stem.is_empty() => (stem, format!(".{kind}")),
        _ => (name, String::new()),
    };
    let mut numbered = (2..).map(|number| folder.join(format!("{stem}-{number}{kind}")));
    numbered.find(|path| !path.exists()).unwrap_or(path)
}

/// 어느 운영체제에서나 파일 이름이 되게 한다
fn clean(name: &str) -> String {
    let safe = |c: char| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c };
    let name: String = name.chars().map(safe).collect();
    let name = shorten(name.trim().trim_end_matches('.'));
    if name.is_empty() { "_".into() } else { name }
}

/// 이름은 255바이트까지인 곳이 많고 뒤에 번호나 `.csv` 가 더 붙는다. 종류를 알아보게 확장자는 남긴다
fn shorten(name: &str) -> String {
    const MOST: usize = 120;
    if name.len() <= MOST {
        return name.into();
    }
    let kind = name
        .rfind('.')
        .filter(|at| *at > 0 && name.len() - at <= 12)
        .map_or("", |at| &name[at..]);
    let stem = &name[..name.len() - kind.len()];
    let end = stem.floor_char_boundary(MOST - kind.len());
    format!("{}{kind}", stem[..end].trim_end())
}

/// 압축 안의 경로를 이름들로 나눈다. 밖으로 나가는 경로와 쓸모없는 파일이면 `None`
fn inside(path: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|part| !matches!(*part, "" | ".")).collect();
    let unwanted = |part: &&str| matches!(*part, ".." | "__MACOSX") || part.starts_with('.');
    (!parts.is_empty() && !parts.iter().any(unwanted)).then(|| parts.into_iter().map(clean).collect())
}

/// 한글 윈도우에서 만든 압축은 이름의 인코딩을 적지 않는다
fn written(raw: &[u8], name: &str) -> String {
    if let Ok(text) = std::str::from_utf8(raw) {
        return text.into();
    }
    match EUC_KR.decode_without_bom_handling_and_without_replacement(raw) {
        Some(text) => text.into_owned(),
        None => name.into(),
    }
}

/// 시트 하나의 CSV. 멀리 떨어진 칸 하나 때문에 빈칸 수억 개를 만들지 않게 있는 칸만 읽고, 빈 줄은 뺀다
#[derive(Default)]
struct Table {
    text: String,
    most: usize,
    row: u32,
    cells: Vec<(u32, String)>,
}

impl Table {
    fn fill<R: Read + Seek>(&mut self, book: &mut Sheets<R>, sheet: &str, stopped: &dyn Fn() -> bool) -> Result<(), String> {
        macro_rules! stream {
            ($book:expr) => {{
                let mut reader = $book.worksheet_cells_reader(sheet).map_err(|error| error.to_string())?;
                while let Some(cell) = reader.next_cell().map_err(|error| error.to_string())? {
                    self.add(cell.get_position(), &cell.get_value().clone().into(), stopped)?;
                }
            }};
        }
        match book {
            Sheets::Xlsx(book) => stream!(book),
            Sheets::Xlsb(book) => stream!(book),
            _ => {
                let range = book.worksheet_range(sheet).map_err(|error| error.to_string())?;
                let (top, left) = range.start().unwrap_or_default();
                for (row, column, data) in range.used_cells() {
                    self.add((top + row as u32, left + column as u32), data, stopped)?;
                }
            }
        }
        self.end()
    }

    fn add(&mut self, (row, column): (u32, u32), data: &Data, stopped: &dyn Fn() -> bool) -> Result<(), String> {
        if row != self.row {
            self.end()?;
            self.row = row;
            if stopped() {
                return Err(STOPPED.into());
            }
        }
        if *data != Data::Empty {
            self.cells.push((column, cell(data)));
        }
        Ok(())
    }

    fn end(&mut self) -> Result<(), String> {
        if self.cells.is_empty() {
            return Ok(());
        }
        self.cells.sort_by_key(|(column, _)| *column);
        let mut at = 0;
        for (column, text) in self.cells.drain(..) {
            self.text.extend(std::iter::repeat_n(',', (column - at) as usize));
            self.text.push_str(&text);
            at = column;
        }
        self.text.push('\n');
        if self.text.len() > self.most {
            Err(TOO_LARGE.into())
        } else {
            Ok(())
        }
    }
}

fn cell(data: &Data) -> String {
    let text = data.to_string();
    if text.contains(['"', ',', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// 워드와 hwpx 의 본문. 둘 다 글은 `t`, 문단은 `p`, 표의 칸과 줄은 `tc` 와 `tr` 이다
fn words(file: impl Read + Seek, kind: &str) -> Result<String, String> {
    let mut archive = ZipArchive::new(file).map_err(|error| error.to_string())?;
    let mut parts: Vec<String> = archive
        .file_names()
        .flatten()
        .filter(|name| match kind {
            "docx" => name == "word/document.xml",
            _ => name.starts_with("Contents/section") && name.ends_with(".xml"),
        })
        .map(|name| name.into_owned())
        .collect();
    parts.sort_by_key(|name| (name.len(), name.clone()));
    if parts.is_empty() {
        return Err("it has no text".into());
    }
    let mut out = String::new();
    for part in parts {
        let entry = archive.by_name(&part).map_err(|error| error.to_string())?;
        let mut xml = String::new();
        entry.take(MOST_BYTES).read_to_string(&mut xml).map_err(|error| error.to_string())?;
        read(&xml, &mut out)?;
    }
    Ok(out)
}

fn read(xml: &str, out: &mut String) -> Result<(), String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let (mut speaking, mut cells) = (false, 0usize);
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(tag) => match tag.local_name().as_ref() {
                "t" => speaking = true,
                "tc" => cells += 1,
                _ => {}
            },
            Event::Empty(tag) => match tag.local_name().as_ref() {
                "tab" => out.push('\t'),
                "br" | "lineBreak" => out.push(if cells > 0 { ' ' } else { '\n' }),
                _ => {}
            },
            Event::End(tag) => match tag.local_name().as_ref() {
                "t" => speaking = false,
                "p" => out.push(if cells > 0 { ' ' } else { '\n' }),
                "tc" => {
                    cells = cells.saturating_sub(1);
                    out.truncate(out.trim_end_matches(' ').len());
                    out.push('\t');
                }
                "tr" => out.push('\n'),
                _ => {}
            },
            Event::Text(text) if speaking => out.push_str(&text),
            Event::GeneralRef(name) if speaking => match name.resolve_char_ref() {
                Ok(Some(c)) => out.push(c),
                _ => out.push(match &*name {
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    _ => '&',
                }),
            },
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use zip::write::{SimpleFileOptions, ZipWriter};

    use super::*;

    fn packed(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn placed(name: &str, bytes: &[u8]) -> (tempfile::TempDir, Result<String, String>) {
        let folder = tempfile::tempdir().unwrap();
        let desk = folder.path().join("desk");
        fs::create_dir_all(&desk).unwrap();
        let file = folder.path().join(name);
        fs::write(&file, bytes).unwrap();
        let told = place(&desk, &[file.clone(), file], &|| false);
        (folder, told)
    }

    #[test]
    fn an_archive_is_unpacked_inside_the_folder() {
        let inner = packed(&[("표.csv", b"40001")]);
        let bytes = packed(&[
            ("매뉴얼/a.pdf", b"%PDF"),
            ("매뉴얼/inner.zip", &inner),
            ("../out.txt", b"x"),
            ("/etc/abs.txt", b"x"),
            ("__MACOSX/a", b"x"),
            ("old.hwp", b"x"),
        ]);
        let (folder, told) = placed("m.zip", &bytes);
        let told = told.unwrap();
        for name in [
            "./m/매뉴얼/a.pdf",
            "./m/매뉴얼/inner/표.csv",
            "./m/etc/abs.txt",
            "./m-2/매뉴얼/a.pdf",
        ] {
            assert!(told.contains(&format!("\n{name}")), "{name}: {told}");
        }
        assert!(
            told.contains("old.hwp cannot be read") && !told.contains("out.txt") && !told.contains("MACOSX"),
            "{told}"
        );
        assert_eq!(fs::read(folder.path().join("desk/m/매뉴얼/inner/표.csv")).unwrap(), b"40001");
        assert!(!folder.path().join("desk/out.txt").exists() && !folder.path().join("out.txt").exists());
    }

    #[test]
    fn broken_and_huge_archives_are_told() {
        let (_folder, told) = placed("m.zip", b"PK not a zip");
        assert!(told.unwrap().contains("m.zip could not be unpacked"));
        // 풀면 한도를 넘는 압축
        let bytes = packed(&[("big.bin", &vec![0; (MOST_BYTES / 2 + 1) as usize])]);
        assert!(bytes.len() < 1 << 20);
        let (_folder, told) = placed("m.zip", &bytes);
        assert_eq!(told.unwrap_err(), TOO_LARGE);
    }

    #[test]
    fn a_long_name_keeps_its_kind() {
        let long = clean(&format!("{}.xlsx", "가".repeat(200)));
        assert!(long.len() <= 120 && long.ends_with("가.xlsx"), "{long}");
        assert!(clean(&"가".repeat(200)).len() <= 120);
        assert_eq!(clean("short.zip"), "short.zip");
    }

    #[test]
    fn korean_names_without_a_flag_are_read() {
        let (raw, _, _) = EUC_KR.encode("주소표.csv");
        assert_eq!(written(&raw, "?"), "주소표.csv");
        assert_eq!(written("주소표.csv".as_bytes(), "?"), "주소표.csv");
        assert_eq!(written(&[0xff, 0x80], "cp437"), "cp437");
    }

    #[test]
    fn a_document_becomes_text() {
        let xml = "<w:document><w:p><w:r><w:t>A &lt; B &#44032;</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>40001</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>V</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:document>";
        let (folder, told) = placed("m.docx", &packed(&[("word/document.xml", xml.as_bytes())]));
        assert!(told.unwrap().contains("\n./m.docx.txt"));
        assert_eq!(
            fs::read_to_string(folder.path().join("desk/m.docx.txt")).unwrap(),
            "A < B 가\n40001\tV\t\n"
        );
    }

    #[test]
    fn a_folder_is_copied_without_links() {
        let folder = tempfile::tempdir().unwrap();
        let (desk, from) = (folder.path().join("desk"), folder.path().join("manual"));
        fs::create_dir_all(&desk).unwrap();
        fs::create_dir_all(from.join("sub")).unwrap();
        fs::write(from.join("sub/a.txt"), "a").unwrap();
        fs::write(folder.path().join("secret"), "s").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder.path().join("secret"), from.join("link.txt")).unwrap();
        let told = place(&desk, &[from], &|| false).unwrap();
        assert!(told.contains("./manual/sub/a.txt") && !told.contains("link"), "{told}");
    }

    fn workbook(cells: &str, sheets: &[&str]) -> Vec<u8> {
        let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let office = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let package = "http://schemas.openxmlformats.org/package/2006";
        let mut names = String::new();
        let mut links = String::new();
        for (index, name) in sheets.iter().enumerate() {
            let id = index + 1;
            names += &format!(r#"<sheet name="{name}" sheetId="{id}" r:id="r{id}"/>"#);
            links += &format!(r#"<Relationship Id="r{id}" Type="{office}/worksheet" Target="worksheets/sheet{id}.xml"/>"#);
        }
        let book = format!(r#"<workbook xmlns="{main}" xmlns:r="{office}"><sheets>{names}</sheets></workbook>"#);
        let links = format!(r#"<Relationships xmlns="{package}/relationships">{links}</Relationships>"#);
        let root = format!(
            r#"<Relationships xmlns="{package}/relationships"><Relationship Id="r1" Type="{office}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
        );
        let sheet = format!(r#"<worksheet xmlns="{main}"><sheetData>{cells}</sheetData></worksheet>"#);
        packed(&[
            (
                "[Content_Types].xml",
                format!(r#"<Types xmlns="{package}/content-types"/>"#).as_bytes(),
            ),
            ("_rels/.rels", root.as_bytes()),
            ("xl/workbook.xml", book.as_bytes()),
            ("xl/_rels/workbook.xml.rels", links.as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
            ("xl/worksheets/sheet2.xml", b"<worksheet><sheetData><row r='1'><c r='A1'><v>1"),
        ])
    }

    #[test]
    fn a_far_cell_costs_nothing_and_a_broken_sheet_is_told() {
        let cells =
            r#"<row r="1"><c r="A1"><v>40001</v></c><c r="C1"><v>2.5</v></c></row><row r="1048576"><c r="CQ1048576"><v>7</v></c></row>"#;
        let (folder, told) = placed("m.xlsx", &workbook(cells, &["Map", "Broken"]));
        let told = told.unwrap();
        assert!(told.contains("the sheet Broken of m.xlsx could not be read"), "{told}");
        let text = fs::read_to_string(folder.path().join("desk/m.xlsx.Map.csv")).unwrap();
        assert_eq!(text, format!("40001,,2.5\n{}7\n", ",".repeat(94)));
    }

    #[test]
    fn a_document_that_unpacks_too_large_is_refused() {
        let half = vec![b' '; (MOST_BYTES / 2 + 1) as usize];
        let (_folder, told) = placed(
            "m.hwpx",
            &packed(&[("Contents/section0.xml", &half), ("Contents/section1.xml", &half)]),
        );
        assert_eq!(told.unwrap_err(), TOO_LARGE);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_is_left_out_and_a_stop_is_heard() {
        let folder = tempfile::tempdir().unwrap();
        let (desk, from) = (folder.path().join("desk"), folder.path().join("manual"));
        fs::create_dir_all(&desk).unwrap();
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("a.txt"), "a").unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(from.join("pipe"))
                .status()
                .unwrap()
                .success()
        );
        let told = place(&desk, std::slice::from_ref(&from), &|| false).unwrap();
        assert!(told.contains("a.txt") && told.contains("not a file"), "{told}");
        assert_eq!(place(&desk, &[from], &|| true).unwrap_err(), STOPPED);
    }

    #[test]
    fn an_archive_is_counted_once() {
        // 압축하지 않은 zip 은 사본과 푼 것의 크기가 같다
        let big = vec![7; (MOST_BYTES / 3) as usize];
        let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("a.pdf", stored).unwrap();
        zip.write_all(&big).unwrap();
        let inner = zip.finish().unwrap().into_inner();
        let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("inner.zip", stored).unwrap();
        zip.write_all(&inner).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let (desk, file) = (folder.path().join("desk"), folder.path().join("m.zip"));
        fs::create_dir_all(&desk).unwrap();
        fs::write(&file, zip.finish().unwrap().into_inner()).unwrap();
        let told = place(&desk, &[file.clone(), file], &|| false).unwrap();
        assert!(told.contains("./m/inner/a.pdf") && told.contains("./m-2/inner/a.pdf"), "{told}");
        assert!(!desk.join("m.zip").exists());
    }

    #[cfg(unix)]
    #[test]
    fn one_locked_file_does_not_stop_a_folder() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let (desk, from) = (folder.path().join("desk"), folder.path().join("manual"));
        fs::create_dir_all(&desk).unwrap();
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("a.txt"), "a").unwrap();
        fs::write(from.join("locked.txt"), "b").unwrap();
        fs::set_permissions(from.join("locked.txt"), fs::Permissions::from_mode(0o0)).unwrap();
        let told = place(&desk, &[from], &|| false).unwrap();
        assert!(
            told.contains("./manual/a.txt") && told.contains("locked.txt was left out"),
            "{told}"
        );
    }
}
