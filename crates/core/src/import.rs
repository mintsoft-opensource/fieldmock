use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Access, Area, ByteSlot, DataType, Notation, Order, Point, Unmapped, address, sheet};

pub const MAX_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_ROWS: usize = 200_000;
/// 열 이름이 있는 줄을 찾아보는 줄 수
const TITLES: usize = 30;

/// 표의 한 줄. 앞은 파일에서의 줄 번호(1부터)다
pub type Row = (u64, Vec<String>);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    /// 주소 표기는 추측하지 않는다. 틀리면 모든 값이 한 칸씩 밀린다.
    pub notation: Option<Notation>,
    /// 필드 이름 → 열 번호. 비우면 열 이름으로 추측한다.
    #[serde(default)]
    pub columns: Option<BTreeMap<String, usize>>,
    #[serde(default)]
    pub area: Option<Area>,
    /// Modbus 가 아닌 주소 체계로 읽는다. 주소 열을 글자 그대로 쓰고 표기와 영역은 보지 않는다.
    #[serde(default)]
    pub family: Option<String>,
    /// 엑셀의 시트. 비우면 항목이 가장 많은 시트를 고른다
    #[serde(default)]
    pub sheet: Option<String>,
    /// 열 이름이 있는 줄의 번호(1부터). 비우면 찾는다
    #[serde(default)]
    pub header: Option<u64>,
}

/// 내보낸 파일에 함께 적힌 맵의 설정
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub name: String,
    pub family: String,
    pub notation: Notation,
    pub unmapped: Unmapped,
    pub order: Order,
    pub order16: Order,
    pub description: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Skipped {
    pub line: u64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub headers: Vec<String>,
    pub sample: Vec<Vec<String>>,
    pub columns: BTreeMap<String, usize>,
    pub points: Vec<Point>,
    pub skipped: Vec<Skipped>,
    /// 열 이름이 있는 줄
    pub header: u64,
    /// 고를 수 있는 시트. CSV 면 비어 있다
    pub sheets: Vec<String>,
    pub sheet: Option<String>,
    pub settings: Option<Settings>,
}

/// FieldMock 이 내보낸 표의 열. 네 열이 모두 있을 때만 읽는다. 규격서의 같은 이름 열은 다른 뜻이다(비트 수, 값의 범위)
const OWN: [&str; 4] = ["length", "byte", "bits", "value"];

const FIELDS: [(&str, &[&str]); 14] = [
    (
        "address",
        &[
            "address",
            "addr",
            "register",
            "reg",
            "offset address",
            "modbus address",
            "주소",
            "번지",
            "어드레스",
            "레지스터",
        ],
    ),
    (
        "name",
        &[
            "name",
            "tag",
            "tag name",
            "parameter",
            "signal",
            "point",
            "이름",
            "명칭",
            "항목",
            "항목명",
            "태그",
            "태그명",
            "파라미터",
        ],
    ),
    (
        "type",
        &[
            "type",
            "data type",
            "datatype",
            "format",
            "data format",
            "타입",
            "형식",
            "자료형",
            "데이터 타입",
            "데이터타입",
            "데이터 형식",
        ],
    ),
    (
        "area",
        &[
            "area",
            "function",
            "fc",
            "function code",
            "register type",
            "영역",
            "기능코드",
            "펑션코드",
        ],
    ),
    (
        "scale",
        &["scale", "factor", "multiplier", "ratio", "scaling", "배율", "스케일", "비율"],
    ),
    ("offset", &["offset", "오프셋"]),
    ("unit", &["unit", "units", "uom", "단위"]),
    (
        "access",
        &["access", "r/w", "rw", "read/write", "attribute", "접근", "속성", "읽기/쓰기"],
    ),
    (
        "order",
        &["order", "byte order", "word order", "endian", "순서", "바이트 순서", "워드 순서"],
    ),
    (
        "description",
        &[
            "description",
            "desc",
            "comment",
            "remark",
            "remarks",
            "note",
            "설명",
            "비고",
            "내용",
        ],
    ),
    ("length", &["length (bytes)", "길이(바이트)"]),
    ("byte", &["byte position", "바이트 위치"]),
    ("bits", &["bits", "비트"]),
    ("value", &["value", "값"]),
];

pub fn decode_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => encoding_rs::EUC_KR.decode(bytes).0.into_owned(),
    }
}

/// CSV 를 읽는다. 구분 문자는 열 이름이 가장 잘 맞는 것으로 정한다
pub fn preview(bytes: &[u8], options: &Options) -> Result<Preview, String> {
    if bytes.len() > MAX_BYTES {
        return Err("the file is larger than 20 MB".into());
    }
    let text = decode_text(bytes);
    let first = text.lines().find(|line| !line.trim().is_empty()).ok_or("the file is empty")?;
    let delimiter = b",\t;"
        .iter()
        .copied()
        .max_by_key(|mark| {
            let (rows, _) = records(&text, *mark, TITLES);
            let score = best_header(&rows).map_or(0, |(_, score)| score);
            (score, first.bytes().filter(|byte| byte == mark).count(), *mark == b',')
        })
        .unwrap_or(b',');
    let (rows, broken) = records(&text, delimiter, usize::MAX);
    let mut out = read(rows, options)?;
    out.skipped.extend(broken);
    out.skipped.sort_by_key(|row| row.line);
    Ok(out)
}

fn records(text: &str, delimiter: u8, most: usize) -> (Vec<Row>, Vec<Skipped>) {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let (mut rows, mut broken) = (Vec::new(), Vec::new());
    for record in reader.records().take(most) {
        match record {
            Ok(record) => {
                // 리더가 알려 주는 자리는 앞의 빈 줄부터라 그만큼 더한다
                let line = record.position().map_or(0, |place| {
                    let rest = text.as_bytes().get(place.byte() as usize..).unwrap_or_default();
                    let blank = rest.iter().take_while(|byte| matches!(byte, b'\r' | b'\n'));
                    place.line() + blank.filter(|byte| **byte == b'\n').count() as u64
                });
                rows.push((line, record.iter().map(|text| sheet::unguard(text).to_string()).collect()));
            }
            Err(error) => broken.push(Skipped {
                line: error.position().map_or(0, csv::Position::line),
                reason: error.to_string(),
            }),
        }
    }
    (rows, broken)
}

/// 표를 읽는다. CSV 와 엑셀이 함께 쓴다
pub fn read(mut rows: Vec<Row>, options: &Options) -> Result<Preview, String> {
    rows.retain(|(_, cells)| cells.iter().any(|cell| !cell.is_empty()));
    if rows.is_empty() {
        return Err("the file is empty".into());
    }
    if rows.len() > MAX_ROWS {
        return Err("the table has more than 200000 rows".into());
    }
    let at = match options.header {
        Some(line) => rows
            .iter()
            .position(|(number, _)| *number == line)
            .ok_or_else(|| format!("row {line} is empty"))?,
        None => best_header(&rows).map_or(0, |(at, _)| at),
    };
    let (header, headers) = rows[at].clone();
    let columns = options.columns.clone().unwrap_or_else(|| guess_columns(&headers).0);
    let mut out = Preview {
        headers,
        sample: vec![],
        columns,
        points: vec![],
        skipped: vec![],
        header,
        sheets: vec![],
        sheet: None,
        settings: None,
    };
    let tagged = options.family.as_deref().is_some_and(|family| family != crate::MODBUS);
    for (line, cells) in &rows[at + 1..] {
        // 쪽마다 열 이름을 되풀이하는 표가 있다
        if *cells == out.headers {
            continue;
        }
        if out.sample.len() < 5 {
            out.sample.push(cells.clone());
        }
        if !tagged && options.notation.is_none() {
            continue;
        }
        let cell = |field: &str| {
            out.columns
                .get(field)
                .and_then(|column| cells.get(*column))
                .map_or("", String::as_str)
        };
        let has = |field: &str| out.columns.contains_key(field);
        let place = match options.notation {
            Some(notation) if !tagged => read_place(&cell, notation, options.area),
            _ => read_tag(&cell),
        };
        match place.and_then(|point| read_row(&cell, &has, point)) {
            Ok(point) => out.points.push(point),
            Err(reason) => out.skipped.push(Skipped { line: *line, reason }),
        }
    }
    Ok(out)
}

/// 주소가 적힌 줄의 수. 시트를 고르는 데 쓴다
pub fn weigh(rows: &[Row]) -> usize {
    let Some((at, _)) = best_header(rows) else { return 0 };
    let (columns, _) = guess_columns(&rows[at].1);
    let Some(address) = columns.get("address") else { return 0 };
    let filled = |cells: &[String]| {
        cells
            .get(*address)
            .is_some_and(|cell| cell.contains(|c: char| c.is_ascii_digit()) || cell.contains('.'))
    };
    rows[at + 1..].iter().filter(|(_, cells)| filled(cells)).count().max(1)
}

/// 아는 열 이름이 가장 많은 줄과 그 점수. 아무것도 맞지 않으면 없다
fn best_header(rows: &[Row]) -> Option<(usize, usize)> {
    let scores: Vec<usize> = rows.iter().take(TITLES).map(|(_, cells)| guess_columns(cells).1).collect();
    let best = *scores.iter().max().filter(|best| **best > 0)?;
    let mut at = scores.iter().position(|score| *score == best)?;
    // 두 줄로 된 열 이름이면 아랫줄이다
    while scores.get(at + 1) == Some(&best) {
        at += 1;
    }
    Some((at, best))
}

fn guess_columns(headers: &[String]) -> (BTreeMap<String, usize>, usize) {
    let plain = |text: &str| text.trim().to_lowercase().replace(['_', '-'], " ");
    let mut columns: BTreeMap<String, usize> = BTreeMap::new();
    let mut score = 0;
    let own = FIELDS
        .iter()
        .filter(|(field, _)| OWN.contains(field))
        .all(|(_, names)| headers.iter().any(|header| names.contains(&plain(header).as_str())));
    for exact in [true, false] {
        for (field, names) in FIELDS {
            if columns.contains_key(field) || OWN.contains(&field) && !(exact && own) {
                continue;
            }
            let hit = headers.iter().enumerate().find(|(index, header)| {
                let header = plain(header);
                !columns.values().any(|used| used == index)
                    && names.iter().any(|name| {
                        if exact {
                            header == *name
                        } else {
                            name.chars().count() > 2 && header.contains(name)
                        }
                    })
            });
            if let Some((index, _)) = hit {
                columns.insert(field.into(), index);
                score += if exact { 3 } else { 1 };
            }
        }
    }
    (columns, score)
}

fn read_place<'a>(cell: &impl Fn(&str) -> &'a str, notation: Notation, fallback: Option<Area>) -> Result<Point, String> {
    let (from_address, address) = address::parse(cell("address"), notation)?;
    let area = match from_address {
        Some(area) => area,
        None if cell("area").is_empty() => fallback.unwrap_or(Area::Holding),
        None => read_area(cell("area")).ok_or_else(|| format!("unknown area \"{}\"", cell("area")))?,
    };
    let data_type = if area.is_bit() { DataType::Bool } else { DataType::Uint16 };
    Ok(Point::new(&format!("p{address}"), area, address, data_type))
}

fn read_tag<'a>(cell: &impl Fn(&str) -> &'a str) -> Result<Point, String> {
    match cell("address") {
        "" => Err("the address is empty".into()),
        at => Ok(Point::tag(at, at, DataType::Uint16)),
    }
}

/// 자리가 정해진 항목에 나머지 열을 채운다.
fn read_row<'a>(cell: &impl Fn(&str) -> &'a str, has: &impl Fn(&str) -> bool, mut point: Point) -> Result<Point, String> {
    if !cell("type").is_empty() {
        let (data_type, length) = read_type(cell("type")).ok_or_else(|| format!("unknown type \"{}\"", cell("type")))?;
        if !point.at.is_empty() || !point.area.is_bit() {
            point.data_type = data_type;
        }
        point.length = length;
    }
    if has("length") {
        let length = cell("length").parse().ok();
        // 길이 열을 비운 문자열은 타입에 적힌 길이를 따른다
        if length.is_some() || !cell("type").contains(|c: char| c.is_ascii_digit()) {
            point.length = length;
        }
    }
    point.byte = match cell("byte").to_lowercase().as_str() {
        "high" => Some(ByteSlot::High),
        "low" => Some(ByteSlot::Low),
        _ => None,
    };
    if !cell("name").is_empty() {
        point.name = cell("name").to_string();
    }
    if point.data_type.is_numeric() {
        point.scale = read_scale(cell("scale")).ok_or_else(|| format!("cannot read scale \"{}\"", cell("scale")))?;
        point.offset = match cell("offset") {
            "" | "-" => 0.0,
            text => text.parse().map_err(|_| format!("cannot read offset \"{text}\""))?,
        };
    }
    point.unit = Some(cell("unit"))
        .filter(|unit| has("value") || !unit.chars().all(|c| c == '-'))
        .unwrap_or("")
        .to_string();
    point.description = cell("description").to_string();
    point.access = match cell("access").to_lowercase().replace([' ', '/'], "").as_str() {
        "r" | "ro" | "read" | "readonly" | "읽기" | "읽기전용" => Access::R,
        _ => Access::Rw,
    };
    point.order = match cell("order").to_uppercase().replace([' ', '-', '_'], "").as_str() {
        "ABCD" => Some(Order::Abcd),
        "CDAB" => Some(Order::Cdab),
        "BADC" => Some(Order::Badc),
        "DCBA" => Some(Order::Dcba),
        "AB" => Some(Order::Ab),
        "BA" => Some(Order::Ba),
        _ => None,
    }
    .filter(|order| point.data_type != DataType::Bool && order.is_multi() == point.data_type.is_multi_word());
    point.bits = sheet::read_bits(cell("bits")).unwrap_or_default();
    point.source = sheet::read_source(cell("value"), point.data_type);
    Ok(point)
}

fn read_area(text: &str) -> Option<Area> {
    let text = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if has(&["holding", "4x", "홀딩", "보유"]) {
        return Some(Area::Holding);
    }
    if has(&["discrete", "input status", "status input", "1x", "이산", "접점 입력"]) {
        return Some(Area::Discrete);
    }
    if has(&["coil", "0x01", "0x05", "코일"]) {
        return Some(Area::Coil);
    }
    if has(&["input", "3x", "입력"]) {
        return Some(Area::Input);
    }
    match text
        .trim_start_matches("fc")
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches('0')
    {
        "1" | "5" | "15" => Some(Area::Coil),
        "2" => Some(Area::Discrete),
        "3" | "6" | "16" | "3/6" | "3,6" | "3/16" => Some(Area::Holding),
        "4" => Some(Area::Input),
        _ => None,
    }
}

fn read_type(text: &str) -> Option<(DataType, Option<u16>)> {
    let text = text.to_lowercase();
    let word: String = text
        .split(['(', '['])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    if ["string", "ascii", "char", "문자열"].iter().any(|prefix| word.starts_with(prefix)) {
        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
        return Some((DataType::String, Some(digits.parse().unwrap_or(16))));
    }
    let kind = match word.as_str() {
        "bool" | "bit" | "boolean" | "binary" => DataType::Bool,
        "int8" | "s8" | "i8" | "sint" | "signedchar" => DataType::Int8,
        "uint8" | "u8" | "byte" | "usint" => DataType::Uint8,
        "int16" | "s16" | "i16" | "int" | "short" | "signed" | "signed16" | "signedint16" | "signedint" => DataType::Int16,
        "uint16" | "u16" | "uint" | "word" | "ushort" | "unsigned" | "unsigned16" | "unsignedint16" | "unsignedint" | "16bit" => {
            DataType::Uint16
        }
        "int32" | "s32" | "i32" | "dint" | "long" | "signed32" | "signedint32" | "signedlong" => DataType::Int32,
        "uint32" | "u32" | "udint" | "dword" | "ulong" | "unsigned32" | "unsignedint32" | "unsignedlong" => DataType::Uint32,
        "int64" | "s64" | "i64" | "lint" => DataType::Int64,
        "uint64" | "u64" | "ulint" | "lword" | "qword" => DataType::Uint64,
        "float32" | "float" | "f32" | "real" | "single" | "ieee754" => DataType::Float32,
        "float64" | "double" | "f64" | "lreal" => DataType::Float64,
        _ => return None,
    };
    Some((kind, None))
}

fn read_scale(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() || text == "-" {
        return Some(1.0);
    }
    let number = |text: &str| text.trim().parse::<f64>().ok().filter(|value| *value != 0.0 && value.is_finite());
    if let Some(rest) = text.strip_prefix(['/', '÷']) {
        return number(rest).map(|value| 1.0 / value);
    }
    if let Some((top, bottom)) = text.split_once('/') {
        return Some(number(top)? / number(bottom)?);
    }
    number(text.trim_start_matches(['x', 'X', '×', '*']))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(notation: Notation) -> Options {
        Options {
            notation: Some(notation),
            columns: None,
            area: None,
            family: None,
            sheet: None,
            header: None,
        }
    }

    #[test]
    fn reads_a_typical_sheet() {
        let text = "Address,Tag Name,Data Type,Scale,Unit,R/W,Description\n40001,voltage,UINT16,÷10,V,R,\"line, L1\"\n40003,current,Float,,A,R/W,\n30001,temp,INT16,1/100,℃,RO,\n40010,model,String(16),,,R,\n";
        let out = preview(text.as_bytes(), &options(Notation::Modicon)).unwrap();
        assert!(out.skipped.is_empty(), "{:?}", out.skipped);
        let seen: Vec<_> = out
            .points
            .iter()
            .map(|p| (p.name.as_str(), p.area, p.address, p.data_type, p.scale))
            .collect();
        assert_eq!(
            seen,
            [
                ("voltage", Area::Holding, 0, DataType::Uint16, 0.1),
                ("current", Area::Holding, 2, DataType::Float32, 1.0),
                ("temp", Area::Input, 0, DataType::Int16, 0.01),
                ("model", Area::Holding, 9, DataType::String, 1.0),
            ]
        );
        assert_eq!(out.points[3].length, Some(16));
        assert_eq!((out.points[0].access, out.points[1].access), (Access::R, Access::Rw));
        assert_eq!(out.points[0].description, "line, L1");
    }

    /// 규격서의 비트 수나 값의 범위를 비트 필드와 고정값으로 읽지 않는다
    #[test]
    fn a_datasheet_with_bits_and_value_columns_is_read_without_them() {
        let text = "Address,Name,Type,Bits,Value\n40001,status,UINT16,16 bits,300\n40002,mode,UINT16,8,0-5\n";
        let out = preview(text.as_bytes(), &options(Notation::Modicon)).unwrap();
        assert!(!out.columns.contains_key("bits") && !out.columns.contains_key("value"));
        assert!(
            out.points.iter().all(|point| point.bits.is_empty() && point.source.is_none()),
            "{:?}",
            out.points
        );
    }

    #[test]
    fn reads_korean_cp949_and_reports_bad_rows() {
        let text = "주소;항목명;데이터 타입;배율;단위\n0;전압;uint16;0.1;V\n1;전류;무엇;1;A\nabc;역률;int16;1;\n";
        let (bytes, _, _) = encoding_rs::EUC_KR.encode(text);
        let out = preview(&bytes, &options(Notation::Zero)).unwrap();
        assert_eq!(out.points.len(), 1);
        assert_eq!(out.points[0].name, "전압");
        assert_eq!(out.skipped.iter().map(|row| row.line).collect::<Vec<_>>(), [3, 4]);
    }

    #[test]
    fn keeps_other_addresses_as_written() {
        let text = "address,name,type,scale\nDB1.DBW0,speed,int,0.1\nDB1.DBX2.0,,bool,\n,lost,int,\n";
        let options = Options {
            notation: None,
            columns: None,
            area: None,
            family: Some("s7".into()),
            sheet: None,
            header: None,
        };
        let out = preview(text.as_bytes(), &options).unwrap();
        let seen: Vec<_> = out
            .points
            .iter()
            .map(|p| (p.name.as_str(), p.at.as_str(), p.data_type, p.scale))
            .collect();
        assert_eq!(
            seen,
            [
                ("speed", "DB1.DBW0", DataType::Int16, 0.1),
                ("DB1.DBX2.0", "DB1.DBX2.0", DataType::Bool, 1.0)
            ]
        );
        assert_eq!(out.skipped.len(), 1);
    }

    #[test]
    fn finds_the_titles_below_a_heading() {
        let text = "Modbus Register Map;;\nModel X, rev 2, 2024;;\n\nNo;Address;Tag Name;Data Type\n1;40001;a;INT16\nNo;Address;Tag Name;Data Type\n2;40002;b;INT16\n";
        let out = preview(text.as_bytes(), &options(Notation::Modicon)).unwrap();
        assert_eq!((out.header, out.points.len(), out.skipped.len()), (4, 2, 0));
        // 사용자가 고른 줄을 따른다
        let chosen = Options {
            header: Some(5),
            ..options(Notation::Modicon)
        };
        assert_eq!(preview(text.as_bytes(), &chosen).unwrap().headers[1], "40001");
        let empty = Options {
            header: Some(3),
            ..options(Notation::Modicon)
        };
        assert_eq!(preview(text.as_bytes(), &empty).unwrap_err(), "row 3 is empty");
    }

    #[test]
    fn leaves_datasheet_notes_in_bit_and_value_columns_alone() {
        let text = "Address,Name,Type,Length,Bits,Value\n40001,a,uint16,1,bit 0: run,0~100\n40002,b,string(8),4,,\n";
        let out = preview(text.as_bytes(), &options(Notation::Modicon)).unwrap();
        assert!(out.skipped.is_empty() && !out.columns.contains_key("length"), "{out:?}");
        assert!(out.points[0].bits.is_empty() && out.points[0].source.is_none());
        assert_eq!(out.points[1].length, Some(8));
    }

    #[test]
    fn waits_for_the_notation() {
        let out = preview(
            b"address\tname\n1\ta\n",
            &Options {
                notation: None,
                columns: None,
                area: None,
                family: None,
                sheet: None,
                header: None,
            },
        )
        .unwrap();
        assert!(out.points.is_empty() && out.skipped.is_empty());
        assert_eq!(out.sample, [["1", "a"]]);
        assert_eq!(out.columns["address"], 0);
    }
}
