use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Access, Area, DataType, Notation, Order, Point, address};

pub const MAX_BYTES: usize = 5 * 1024 * 1024;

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
}

const FIELDS: [(&str, &[&str]); 10] = [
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
];

pub fn decode_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => encoding_rs::EUC_KR.decode(bytes).0.into_owned(),
    }
}

pub fn preview(bytes: &[u8], options: &Options) -> Result<Preview, String> {
    if bytes.len() > MAX_BYTES {
        return Err("the file is larger than 5 MB".into());
    }
    let text = decode_text(bytes);
    let first = text.lines().find(|line| !line.trim().is_empty()).ok_or("the file is empty")?;
    let delimiter = b",\t;"
        .iter()
        .copied()
        .max_by_key(|mark| (first.bytes().filter(|byte| byte == mark).count(), *mark == b','))
        .unwrap_or(b',');
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let headers: Vec<String> = reader
        .headers()
        .map_err(|error| error.to_string())?
        .iter()
        .map(String::from)
        .collect();
    let columns = options.columns.clone().unwrap_or_else(|| guess_columns(&headers));
    let mut out = Preview {
        headers,
        sample: vec![],
        columns,
        points: vec![],
        skipped: vec![],
    };
    for record in reader.records() {
        let record = match record {
            Ok(record) => record,
            Err(error) => {
                out.skipped.push(Skipped {
                    line: error.position().map_or(0, csv::Position::line),
                    reason: error.to_string(),
                });
                continue;
            }
        };
        if record.iter().all(str::is_empty) {
            continue;
        }
        if out.sample.len() < 5 {
            out.sample.push(record.iter().map(String::from).collect());
        }
        let tagged = options.family.as_deref().is_some_and(|family| family != crate::MODBUS);
        if !tagged && options.notation.is_none() {
            continue;
        }
        let cell = |field: &str| out.columns.get(field).and_then(|column| record.get(*column)).unwrap_or("");
        let row = match options.notation {
            Some(notation) if !tagged => read_place(&cell, notation, options.area),
            _ => read_tag(&cell),
        };
        match row.and_then(|point| read_row(&cell, point)) {
            Ok(point) => out.points.push(point),
            Err(reason) => out.skipped.push(Skipped {
                line: record.position().map_or(0, csv::Position::line),
                reason,
            }),
        }
    }
    Ok(out)
}

fn guess_columns(headers: &[String]) -> BTreeMap<String, usize> {
    let plain = |text: &str| text.trim().to_lowercase().replace(['_', '-'], " ");
    let mut columns: BTreeMap<String, usize> = BTreeMap::new();
    for exact in [true, false] {
        for (field, names) in FIELDS {
            if columns.contains_key(field) {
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
            }
        }
    }
    columns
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
fn read_row<'a>(cell: &impl Fn(&str) -> &'a str, mut point: Point) -> Result<Point, String> {
    if !cell("type").is_empty() {
        let (data_type, length) = read_type(cell("type")).ok_or_else(|| format!("unknown type \"{}\"", cell("type")))?;
        if !point.at.is_empty() || !point.area.is_bit() {
            point.data_type = data_type;
        }
        point.length = length;
    }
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
    point.unit = cell("unit").trim_matches('-').to_string();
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
    fn waits_for_the_notation() {
        let out = preview(
            b"address\tname\n1\ta\n",
            &Options {
                notation: None,
                columns: None,
                area: None,
                family: None,
            },
        )
        .unwrap();
        assert!(out.points.is_empty() && out.skipped.is_empty());
        assert_eq!(out.sample, [["1", "a"]]);
        assert_eq!(out.columns["address"], 0);
    }
}
