//! MANSCDP 본문 (GB/T 28181-2016 부록 A.2)

use fieldmock_core::Value;
use quick_xml::Reader;
use quick_xml::escape::{escape, unescape};
use quick_xml::events::Event;

use crate::bank::Bank;
use crate::protocol::openprotocol::clock;
use crate::workspace::DeviceConfig;

/// 규격의 시각은 베이징 시각이다.
const BEIJING: i64 = 8 * 3600;

#[derive(Debug, PartialEq)]
pub struct Command {
    /// `Query`, `Control`, `Notify`, `Response`
    pub root: String,
    pub kind: String,
    pub sn: u32,
    pub device: String,
}

/// 받은 본문에서 명령을 읽는다. 다른 글자 집합의 본문도 이 넷은 ASCII 다.
pub fn command(body: &[u8]) -> Option<Command> {
    let text = String::from_utf8_lossy(body);
    let mut reader = Reader::from_str(&text);
    let mut path: Vec<String> = Vec::new();
    let mut root = None;
    let (mut kind, mut sn, mut device) = (None, None, None);
    loop {
        match reader.read_event().ok()? {
            Event::Start(tag) => {
                let name = tag.name().as_ref().to_string();
                root.get_or_insert_with(|| name.clone());
                path.push(name);
                if path.len() > 16 {
                    return None;
                }
            }
            Event::End(_) => {
                path.pop();
            }
            Event::Text(text) if path.len() == 2 => {
                let value = text.trim().to_string();
                match path.last().map(String::as_str) {
                    Some("CmdType") => kind = Some(value),
                    Some("SN") => sn = value.parse().ok(),
                    Some("DeviceID") => device = Some(value),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Some(Command {
        root: root?,
        kind: kind?,
        sn: sn?,
        device: device?,
    })
}

pub fn query(kind: &str, sn: u32, device: &str) -> String {
    document("Query", kind, sn, device, "")
}

/// 문서 바로 아래에 있는 값 하나. 규격의 글자 집합은 GB2312 지만 UTF-8 로 보내는 기기도 많다.
pub fn child(body: &[u8], name: &str) -> Option<String> {
    let text = match std::str::from_utf8(body) {
        Ok(text) => text.into(),
        Err(_) => encoding_rs::GBK.decode_without_bom_handling(body).0,
    };
    let mut reader = Reader::from_str(&text);
    let mut depth = 0;
    loop {
        match reader.read_event().ok()? {
            Event::Start(tag) if depth == 1 && tag.name().as_ref() == name => {
                let inner = reader.read_text(tag.name()).ok()?.into_inner();
                return Some(unescape(inner.trim()).ok()?.into_owned());
            }
            Event::Empty(tag) if depth == 1 && tag.name().as_ref() == name => return Some(String::new()),
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            Event::Eof => return None,
            _ => {}
        }
    }
}

fn read(bank: &Bank, at: &str) -> Option<Value> {
    let point = bank.map.points.iter().find(|point| point.at.trim() == at)?;
    Some(bank.value(point))
}

fn text(bank: &Bank, at: &str, default: &str) -> String {
    read(bank, at).map_or(default.into(), |value| value.to_string())
}

fn choice(bank: &Bank, at: &str, default: bool, words: [&'static str; 2]) -> &'static str {
    let on = read(bank, at).and_then(|value| value.as_bool()).unwrap_or(default);
    words[usize::from(!on)]
}

/// 경보 단계. 0 은 경보 없음이다.
pub fn priority(bank: &Bank) -> i64 {
    read(bank, "Alarm.Priority")
        .and_then(|value| value.as_f64())
        .map_or(0, |level| level.clamp(0.0, 4.0) as i64)
}

fn tag(name: &str, value: &str) -> String {
    format!("<{name}>{}</{name}>\r\n", escape(value))
}

fn document(root: &str, kind: &str, sn: u32, device: &str, rest: &str) -> String {
    let body = format!(
        "<{root}>\r\n{}{}{}{rest}</{root}>\r\n",
        tag("CmdType", kind),
        tag("SN", &sn.to_string()),
        tag("DeviceID", device)
    );
    // 규격의 글자 집합은 GB2312 다. 변환표가 없으므로 ASCII 를 벗어나면 실제로 보내는 UTF-8 이라고 적는다
    let encoding = if body.is_ascii() { "GB2312" } else { "UTF-8" };
    format!("<?xml version=\"1.0\" encoding=\"{encoding}\"?>\r\n{body}")
}

fn time(seconds: i64) -> String {
    clock::format(seconds.saturating_add(BEIJING)).replacen(':', "T", 1)
}

pub fn keepalive(bank: &Bank, id: &str, sn: u32) -> String {
    document(
        "Notify",
        "Keepalive",
        sn,
        id,
        &tag("Status", choice(bank, "Status", true, ["OK", "ERROR"])),
    )
}

pub fn alarm(bank: &Bank, id: &str, sn: u32, now: i64) -> String {
    let mut rest = [
        tag("AlarmPriority", &priority(bank).to_string()),
        tag("AlarmMethod", &text(bank, "Alarm.Method", "2")),
        tag("AlarmTime", &time(now)),
    ]
    .concat();
    for (at, name) in [
        ("Alarm.Description", "AlarmDescription"),
        ("Alarm.Longitude", "Longitude"),
        ("Alarm.Latitude", "Latitude"),
    ] {
        if let Some(value) = read(bank, at) {
            rest += &tag(name, &value.to_string());
        }
    }
    document("Notify", "Alarm", sn, id, &rest)
}

/// 질의에 대한 답. 모르는 질의면 `None`.
pub fn answer(query: &Command, device: &DeviceConfig, bank: &Bank, id: &str, now: i64) -> Option<String> {
    let name = text(bank, "DeviceName", &device.name);
    let maker = tag("Manufacturer", &text(bank, "Manufacturer", "FieldMock"));
    let model = tag("Model", &text(bank, "Model", "Simulator"));
    let rest = match query.kind.as_str() {
        "Catalog" => {
            let item = [
                tag("DeviceID", id),
                tag("Name", &name),
                maker,
                model,
                tag("Owner", "Owner"),
                tag("CivilCode", id.get(..6).unwrap_or_default()),
                tag("Address", "Address"),
                tag("Parental", "0"),
                tag("SafetyWay", "0"),
                tag("RegisterWay", "1"),
                tag("Secrecy", "0"),
                tag("Status", choice(bank, "Online", true, ["ON", "OFF"])),
            ]
            .concat();
            format!(
                "{}<DeviceList Num=\"1\">\r\n<Item>\r\n{item}</Item>\r\n</DeviceList>\r\n",
                tag("SumNum", "1")
            )
        }
        "DeviceInfo" => [
            tag("DeviceName", &name),
            tag("Result", "OK"),
            maker,
            model,
            tag("Firmware", &text(bank, "Firmware", env!("CARGO_PKG_VERSION"))),
            tag("Channel", "1"),
        ]
        .concat(),
        "DeviceStatus" => {
            let duty = if priority(bank) > 0 { "ALARM" } else { "ONDUTY" };
            [
                tag("Result", "OK"),
                tag("Online", choice(bank, "Online", true, ["ONLINE", "OFFLINE"])),
                tag("Status", choice(bank, "Status", true, ["OK", "ERROR"])),
                tag("Encode", choice(bank, "Encode", true, ["ON", "OFF"])),
                tag("Record", choice(bank, "Record", false, ["ON", "OFF"])),
                tag("DeviceTime", &time(now)),
                format!(
                    "<Alarmstatus Num=\"1\">\r\n<Item>\r\n{}{}</Item>\r\n</Alarmstatus>\r\n",
                    tag("DeviceID", id),
                    tag("DutyStatus", duty)
                ),
            ]
            .concat()
        }
        _ => return None,
    };
    Some(document("Response", &query.kind, query.sn, id, &rest))
}

#[cfg(test)]
mod tests {
    use fieldmock_core::MapDoc;
    use serde_json::{Value as Json, json};

    use super::*;

    const ID: &str = "34020000001110000001";

    fn bank(points: Json) -> Bank {
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "gb28181", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    fn compact(text: &str) -> String {
        text.replace("\r\n", "")
    }

    #[test]
    fn a_query_is_read_whatever_its_text_encoding() {
        // J.11.1
        let body = b"<?xml version=\"1.0\" encoding=\"GB2312\"?>\r\n<Query>\r\n<CmdType>DeviceStatus </CmdType>\r\n<SN>248</SN>\r\n<Name>\xc9\xe3</Name><DeviceID>34020000001110000001</DeviceID>\r\n</Query>";
        let query = command(body).unwrap();
        assert_eq!(
            (query.root.as_str(), query.kind.as_str(), query.sn, query.device.as_str()),
            ("Query", "DeviceStatus", 248, ID)
        );
        for bad in [
            "",
            "<Query>",
            "<Query><CmdType>Catalog</CmdType></Query>",
            "<a></b>",
            "<Query><SN>x</SN></Query>",
            &"<a>".repeat(5000),
        ] {
            assert_eq!(command(bad.as_bytes()), None, "{bad:.40}");
        }
        assert_eq!(command(&[0xff; 100]), None);
    }

    #[test]
    fn a_child_is_found_below_the_root_only() {
        let body = "<Response>\r\n<Item><Model>x</Model></Item><Model> a&lt;b </Model><Firmware/></Response>";
        assert_eq!(child(body.as_bytes(), "Model").as_deref(), Some("a<b"));
        assert_eq!(child(body.as_bytes(), "Firmware").as_deref(), Some(""));
        assert_eq!(child(body.as_bytes(), "Result"), None);
        // GB2312 로 적은 "摄"
        assert_eq!(child(b"<R><Name>\xc9\xe3</Name></R>", "Name").as_deref(), Some("摄"));
    }

    #[test]
    fn the_messages_have_the_elements_of_the_examples() {
        let bank = bank(json!([
            {"name": "level", "at": "Alarm.Priority", "type": "uint8", "source": {"kind": "fixed", "value": 4}},
            {"name": "note", "at": "Alarm.Description", "type": "string", "length": 20, "source": {"kind": "fixed", "value": "a<b"}}
        ]));
        // J.12.1 과 J.8.1. 2009-12-04T16:23:32 (베이징) = 1259915012
        assert_eq!(
            compact(&keepalive(&bank, "64010000001110000001", 43)),
            "<?xml version=\"1.0\" encoding=\"GB2312\"?><Notify><CmdType>Keepalive</CmdType><SN>43</SN><DeviceID>64010000001110000001</DeviceID><Status>OK</Status></Notify>"
        );
        assert_eq!(
            compact(&alarm(&bank, "64010000001340000101", 1, 1_259_915_012)),
            "<?xml version=\"1.0\" encoding=\"GB2312\"?><Notify><CmdType>Alarm</CmdType><SN>1</SN><DeviceID>64010000001340000101</DeviceID><AlarmPriority>4</AlarmPriority><AlarmMethod>2</AlarmMethod><AlarmTime>2009-12-04T16:23:32</AlarmTime><AlarmDescription>a&lt;b</AlarmDescription></Notify>"
        );
    }

    #[test]
    fn a_status_answer_follows_the_points() {
        let device: DeviceConfig = serde_json::from_value(json!({"id": "d", "name": "카메라", "map": "m"})).unwrap();
        let bank = bank(json!([
            {"name": "online", "at": "Online", "type": "bool", "source": {"kind": "fixed", "value": false}},
            {"name": "record", "at": "Record", "type": "bool", "source": {"kind": "fixed", "value": true}}
        ]));
        let query = |kind: &str| Command {
            root: "Query".into(),
            kind: kind.into(),
            sn: 248,
            device: ID.into(),
        };
        // J.11.5. 2010-11-11T19:46:17 (베이징) = 1289475977
        assert_eq!(
            compact(&answer(&query("DeviceStatus"), &device, &bank, ID, 1_289_475_977).unwrap()),
            format!(
                "<?xml version=\"1.0\" encoding=\"GB2312\"?><Response><CmdType>DeviceStatus</CmdType><SN>248</SN><DeviceID>{ID}</DeviceID><Result>OK</Result><Online>OFFLINE</Online><Status>OK</Status><Encode>ON</Encode><Record>ON</Record><DeviceTime>2010-11-11T19:46:17</DeviceTime><Alarmstatus Num=\"1\"><Item><DeviceID>{ID}</DeviceID><DutyStatus>ONDUTY</DutyStatus></Item></Alarmstatus></Response>"
            )
        );
        let catalog = answer(&query("Catalog"), &device, &bank, ID, 0).unwrap();
        assert!(catalog.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>") && catalog.contains("<Name>카메라</Name>"));
        assert_eq!(answer(&query("RecordInfo"), &device, &bank, ID, 0), None);
    }
}
