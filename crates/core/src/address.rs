use crate::{Area, Notation};

/// 규격서의 주소 표기를 0부터 시작하는 실제 주소로 바꾼다. 40001식 표기는 영역도 함께 알려준다.
pub fn parse(text: &str, notation: Notation) -> Result<(Option<Area>, u16), String> {
    let text = text.trim();
    let first = text.split(['-', '~', '–', ' ', ',']).find(|part| !part.is_empty()).unwrap_or("");
    let fail = || format!("cannot read address \"{text}\"");
    if text.is_empty() {
        return Err("the address is empty".into());
    }
    if text.starts_with(['-', '–']) {
        return Err(fail());
    }
    let narrow = |value: u32| u16::try_from(value).map_err(|_| format!("address \"{text}\" is above 65535"));
    match notation {
        Notation::Hex => {
            let digits = first.trim_start_matches("0x").trim_start_matches("0X").trim_end_matches(['h', 'H']);
            narrow(u32::from_str_radix(digits, 16).map_err(|_| fail())?).map(|address| (None, address))
        }
        Notation::Zero => narrow(first.parse().map_err(|_| fail())?).map(|address| (None, address)),
        Notation::One => {
            let value: u32 = first.parse().map_err(|_| fail())?;
            narrow(value.checked_sub(1).ok_or("1-based addresses start at 1")?).map(|address| (None, address))
        }
        Notation::Modicon => {
            let value: u32 = first.parse().map_err(|_| fail())?;
            let base = if first.len() >= 6 { 100_000 } else { 10_000 };
            let area = match value / base {
                0 => Area::Coil,
                1 => Area::Discrete,
                3 => Area::Input,
                4 => Area::Holding,
                _ => return Err(format!("\"{text}\" is not a 0xxxx/1xxxx/3xxxx/4xxxx address")),
            };
            narrow((value % base).checked_sub(1).ok_or_else(fail)?).map(|address| (Some(area), address))
        }
    }
}

pub fn format(area: Area, address: u16, notation: Notation) -> String {
    let address = u32::from(address);
    match notation {
        Notation::Zero => address.to_string(),
        Notation::One => (address + 1).to_string(),
        Notation::Hex => format!("0x{address:04X}"),
        Notation::Modicon => {
            let digit = match area {
                Area::Coil => 0,
                Area::Discrete => 1,
                Area::Input => 3,
                Area::Holding => 4,
            };
            if address < 9999 {
                format!("{digit}{:04}", address + 1)
            } else {
                format!("{digit}{:05}", address + 1)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_notation() {
        assert_eq!(parse("0", Notation::Zero), Ok((None, 0)));
        assert_eq!(parse("1", Notation::One), Ok((None, 0)));
        assert_eq!(parse("0x001A", Notation::Hex), Ok((None, 26)));
        assert_eq!(parse("1Ah", Notation::Hex), Ok((None, 26)));
        assert_eq!(parse("40001", Notation::Modicon), Ok((Some(Area::Holding), 0)));
        assert_eq!(parse("30010-30011", Notation::Modicon), Ok((Some(Area::Input), 9)));
        assert_eq!(parse("465536", Notation::Modicon), Ok((Some(Area::Holding), 65535)));
        assert!(parse("0", Notation::One).is_err());
        assert!(parse("40000", Notation::Modicon).is_err());
        assert!(parse("-5", Notation::Zero).is_err());
        assert!(parse("20001", Notation::Modicon).is_err());
        assert!(parse("65536", Notation::Zero).is_err());
    }

    #[test]
    fn modicon_round_trips_across_the_five_digit_limit() {
        for address in [0, 9997, 9998, 9999, 65535] {
            for area in [Area::Coil, Area::Discrete, Area::Input, Area::Holding] {
                assert_eq!(
                    parse(&format(area, address, Notation::Modicon), Notation::Modicon),
                    Ok((Some(area), address))
                );
            }
        }
    }
}
