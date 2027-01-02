//! 엑셀 파일을 표로 읽고, 맵을 엑셀 파일로 쓴다. 표와 맵 사이는 `fieldmock_core` 의 `import` 와 `sheet` 가 맡는다.

use std::io::{Cursor, Read, Seek};

use calamine::{Data, Dimensions, Reader, SheetType, SheetVisible, Sheets, open_workbook_auto_from_rs};
use fieldmock_core::import::{self, MAX_BYTES, MAX_ROWS, Options, Preview, Row, Settings};
use fieldmock_core::sheet::{self, Cell};
use fieldmock_core::{MODBUS, Map};
use rust_xlsxwriter::{Color, Format, FormatAlign, Workbook, XlsxError};

/// 읽는 칸의 수. 작은 파일이 풀리면서 아주 커지는 것을 막는다
const MAX_CELLS: usize = 5_000_000;
const MAX_TEXT: usize = 200 * 1024 * 1024;
/// 이보다 오른쪽의 칸은 보지 않는다
const MAX_COLUMNS: u32 = 256;

/// CSV 나 엑셀을 읽는다
pub fn preview(bytes: &[u8], options: &Options) -> Result<Preview, String> {
    if bytes.len() > MAX_BYTES {
        return Err("the file is larger than 20 MB".into());
    }
    // 엑셀 파일은 zip 이거나(xlsx, xlsm, xlsb, ods) OLE 묶음(xls)이다
    if !bytes.starts_with(b"PK\x03\x04") && !bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]) {
        return import::preview(bytes, options);
    }
    let mut book = open_workbook_auto_from_rs(Cursor::new(bytes))
        .map_err(|_| "the Excel file cannot be read. It may be damaged or protected with a password")?;
    let all: Vec<_> = book
        .sheets_metadata()
        .iter()
        .filter(|sheet| sheet.typ == SheetType::WorkSheet)
        .cloned()
        .collect();
    let shown = all.iter().filter(|sheet| sheet.visible == SheetVisible::Visible);
    let mut names: Vec<String> = shown.map(|sheet| sheet.name.clone()).collect();
    if names.is_empty() {
        names = all.iter().map(|sheet| sheet.name.clone()).collect();
    }
    let mut left = (MAX_CELLS, MAX_TEXT);
    let mut settings = None;
    let mut best: Option<(usize, String, Vec<Row>)> = None;
    let mut trouble = None;
    // 설정 시트는 늘 뒤에 있어 고른 시트만 읽을 때도 함께 본다
    for name in names.clone() {
        let wanted = options.sheet.as_ref().is_none_or(|sheet| *sheet == name);
        let last = names.last() == Some(&name);
        if !wanted && !last {
            continue;
        }
        let rows = match rows(&mut book, &name, &mut left) {
            Ok(rows) => rows,
            Err(error) => {
                trouble = Some(error);
                continue;
            }
        };
        if let Some(found) = sheet::read_settings(&rows) {
            settings = Some(found);
            names.retain(|other| *other != name);
        } else if wanted {
            let weight = import::weigh(&rows);
            if best.as_ref().is_none_or(|(most, ..)| weight > *most) {
                best = Some((weight, name, rows));
            }
        }
    }
    let (_, name, rows) = best.ok_or_else(|| trouble.unwrap_or_else(|| "the file is empty".into()))?;
    let mut options = options.clone();
    follow(&mut options, settings.as_ref());
    let mut out = import::read(rows, &options)?;
    out.sheets = names;
    out.sheet = Some(name);
    out.settings = settings;
    Ok(out)
}

/// 파일에 적힌 설정이 있고 사용자가 따로 정하지 않았으면 그대로 따른다
fn follow(options: &mut Options, settings: Option<&Settings>) {
    let Some(settings) = settings else { return };
    let family = options.family.get_or_insert_with(|| settings.family.clone());
    if *family == settings.family && settings.family == MODBUS {
        options.notation.get_or_insert(settings.notation);
    }
}

fn rows<R: Read + Seek>(book: &mut Sheets<R>, name: &str, left: &mut (usize, usize)) -> Result<Vec<Row>, String> {
    let mut rows: Vec<Row> = Vec::new();
    let mut add = |(row, column): (u32, u32), data: &Data| -> Result<(), String> {
        if *data == Data::Empty || column >= MAX_COLUMNS {
            return Ok(());
        }
        let text = data.to_string().trim().to_string();
        left.0 = left.0.checked_sub(1).ok_or("the file has too many cells")?;
        left.1 = left.1.checked_sub(text.len()).ok_or("the file has too many cells")?;
        let line = u64::from(row) + 1;
        if rows.last().is_none_or(|(last, _)| *last != line) {
            if rows.len() >= MAX_ROWS {
                return Err("the table has more than 200000 rows".into());
            }
            rows.push((line, Vec::new()));
        }
        if let Some((_, cells)) = rows.last_mut() {
            let at = column as usize;
            if cells.len() <= at {
                cells.resize(at + 1, String::new());
            }
            cells[at] = text;
        }
        Ok(())
    };
    // 멀리 떨어진 칸 하나 때문에 빈칸 수억 개를 만들지 않게 있는 칸만 읽는다
    macro_rules! stream {
        ($book:expr) => {{
            let mut reader = $book.worksheet_cells_reader(name).map_err(|error| error.to_string())?;
            while let Some(cell) = reader.next_cell().map_err(|error| error.to_string())? {
                add(cell.get_position(), &cell.get_value().clone().into())?;
            }
        }};
    }
    match book {
        Sheets::Xlsx(book) => stream!(book),
        Sheets::Xlsb(book) => stream!(book),
        _ => {
            let range = book.worksheet_range(name).map_err(|error| error.to_string())?;
            let (top, first) = range.start().unwrap_or_default();
            for (row, column, data) in range.used_cells() {
                add((top + row as u32, first + column as u32), data)?;
            }
        }
    }
    let merged = match book {
        Sheets::Xlsx(book) => book.merge_cells_by_sheet_name(name).unwrap_or_default(),
        Sheets::Xlsb(book) => book.merge_cells_by_sheet_name(name).unwrap_or_default(),
        Sheets::Xls(book) => book.merge_cells_by_sheet_name(name).unwrap_or_default(),
        Sheets::Ods(_) => Vec::new(),
    };
    fill(&mut rows, &merged);
    Ok(rows)
}

/// 세로로 합친 칸의 값을 아래 줄에도 넣는다. 다른 칸이 모두 빈 줄은 한 항목이 두 줄을 차지한 것이라 그대로 둔다
fn fill(rows: &mut [Row], merged: &[Dimensions]) {
    let mut copies = Vec::new();
    for area in merged.iter().filter(|area| area.end.0 > area.start.0) {
        let column = area.start.1 as usize;
        let at = rows.partition_point(|(line, _)| *line < u64::from(area.start.0) + 1);
        let Some((line, cells)) = rows.get(at) else { continue };
        let Some(text) = cells
            .get(column)
            .filter(|text| *line == u64::from(area.start.0) + 1 && !text.is_empty())
        else {
            continue;
        };
        let text = text.clone();
        for (below, (line, _)) in rows.iter().enumerate().skip(at + 1) {
            if *line > u64::from(area.end.0) + 1 || copies.len() >= MAX_CELLS {
                break;
            }
            copies.push((below, column, text.clone()));
        }
    }
    for (row, column, text) in copies {
        let cells = &mut rows[row].1;
        if cells.len() <= column {
            cells.resize(column + 1, String::new());
        }
        cells[column] = text;
    }
}

const WIDTHS: [f64; 14] = [12.0, 26.0, 10.0, 10.0, 12.0, 12.0, 8.0, 9.0, 9.0, 9.0, 11.0, 40.0, 30.0, 22.0];

/// 맵을 엑셀 파일로 만든다
pub fn xlsx(map: &Map, korean: bool) -> Result<Vec<u8>, String> {
    write(map, korean).map_err(|error| format!("cannot write the Excel file: {error}"))
}

fn write(map: &Map, korean: bool) -> Result<Vec<u8>, XlsxError> {
    let mut book = Workbook::new();
    let title = Format::new()
        .set_bold()
        .set_background_color(Color::RGB(0x00e8_edf5))
        .set_align(FormatAlign::VerticalCenter);
    let plain = Format::new().set_align(FormatAlign::Top);
    let long = plain.clone().set_text_wrap();

    let table = book.add_worksheet().set_name(if korean { "항목" } else { "Points" })?;
    for (column, (name, width)) in sheet::headers(korean).iter().zip(WIDTHS).enumerate() {
        table.write_string_with_format(0, column as u16, *name, &title)?;
        table.set_column_width(column as u16, width)?;
    }
    let rows = sheet::rows(map);
    for (row, cells) in rows.iter().enumerate() {
        for (column, cell) in cells.iter().enumerate() {
            let (row, column) = (row as u32 + 1, column as u16);
            let format = if column >= 11 { &long } else { &plain };
            match cell {
                Cell::Empty => {}
                Cell::Number(number) => {
                    table.write_number_with_format(row, column, *number, format)?;
                }
                Cell::Text(text) => {
                    table.write_string_with_format(row, column, text, format)?;
                }
            }
        }
    }
    table.set_freeze_panes(1, 2)?;
    table.autofilter(0, 0, rows.len() as u32, WIDTHS.len() as u16 - 1)?;

    let about = book.add_worksheet().set_name(if korean { "맵 설정" } else { "Map settings" })?;
    for (row, line) in sheet::settings(map, korean).iter().enumerate() {
        for (column, text) in line.iter().enumerate() {
            about.write_string(row as u32, column as u16, text)?;
        }
    }
    about.set_column_width(0, 26)?;
    about.set_column_width(1, 30)?;
    book.save_to_buffer()
}
