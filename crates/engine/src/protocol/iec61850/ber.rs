//! ASN.1 BER 의 읽기와 쓰기. MMS 와 그 아래 계층이 쓰는 만큼만 있다.

/// 앞에서 항목 하나를 떼어 (태그, 내용) 으로 돌려준다. 태그가 두 바이트 이상이면 첫 바이트가 위로 간다(`BF 48` → `0xBF48`).
/// 길이를 정하지 않는 꼴과 잘린 항목은 `None` 이다.
pub fn take<'a>(input: &mut &'a [u8]) -> Option<(u32, &'a [u8])> {
    let (first, mut rest) = input.split_first()?;
    let mut tag = u32::from(*first);
    if first & 0x1f == 0x1f {
        loop {
            let (next, after) = rest.split_first()?;
            rest = after;
            tag = tag.checked_mul(256)? | u32::from(*next);
            if next & 0x80 == 0 {
                break;
            }
        }
    }
    let (first, mut rest) = rest.split_first()?;
    let mut size = usize::from(*first);
    if size >= 0x80 {
        let count = size & 0x7f;
        if !(1..=4).contains(&count) {
            return None;
        }
        let (digits, after) = rest.split_at_checked(count)?;
        size = digits.iter().fold(0, |size, digit| size << 8 | usize::from(*digit));
        rest = after;
    }
    let (content, rest) = rest.split_at_checked(size)?;
    *input = rest;
    Some((tag, content))
}

/// 나란히 놓인 항목 전부. 하나라도 깨졌으면 `None`.
pub fn items(mut input: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    let mut found = Vec::new();
    while !input.is_empty() {
        found.push(take(&mut input)?);
    }
    Some(found)
}

pub fn find<'a>(items: &[(u32, &'a [u8])], tag: u32) -> Option<&'a [u8]> {
    items.iter().find(|(found, _)| *found == tag).map(|(_, content)| *content)
}

/// 태그가 `tag` 인 항목 하나만 들어 있을 때 그 내용
pub fn only(mut input: &[u8], tag: u32) -> Option<&[u8]> {
    let (found, content) = take(&mut input)?;
    (found == tag && input.is_empty()).then_some(content)
}

pub fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let size = content.len();
    let mut out = vec![tag];
    match size {
        0..=0x7f => out.push(size as u8),
        0x80..=0xff => out.extend([0x81, size as u8]),
        0x100..=0xffff => out.extend([0x82, (size >> 8) as u8, size as u8]),
        _ => out.extend([0x83, (size >> 16) as u8, (size >> 8) as u8, size as u8]),
    }
    out.extend_from_slice(content);
    out
}

/// 여러 조각을 이어 한 항목으로
pub fn group<T: AsRef<[u8]>>(tag: u8, parts: &[T]) -> Vec<u8> {
    let content: Vec<u8> = parts.iter().flat_map(|part| part.as_ref()).copied().collect();
    tlv(tag, &content)
}

/// 가장 짧은 2의 보수
pub fn int(tag: u8, value: i128) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let spare = |pair: &[u8]| matches!(pair, [0, next] if next & 0x80 == 0) || matches!(pair, [0xff, next] if next & 0x80 != 0);
    let skip = bytes.windows(2).take_while(|pair| spare(pair)).count();
    tlv(tag, bytes.get(skip..).unwrap_or_default())
}

pub fn read_int(content: &[u8]) -> Option<i128> {
    let first = *content.first().filter(|_| content.len() <= 9)?;
    let start = if first & 0x80 == 0 { 0 } else { -1 };
    Some(content.iter().fold(start, |value, byte| value << 8 | i128::from(*byte)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_take_the_fewest_bytes() {
        // X.690 8.3
        for (value, bytes) in [
            (0, vec![2, 1, 0]),
            (127, vec![2, 1, 0x7f]),
            (128, vec![2, 2, 0, 0x80]),
            (-128, vec![2, 1, 0x80]),
            (-129, vec![2, 2, 0xff, 0x7f]),
            (u64::MAX.into(), vec![2, 9, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
        ] {
            assert_eq!(int(2, value), bytes);
            assert_eq!(read_int(&bytes[2..]), Some(value));
        }
        assert_eq!(read_int(&[]), None);
        assert_eq!(read_int(&[0; 10]), None);
    }

    #[test]
    fn lengths_and_tags_are_read_with_care() {
        let mut long = vec![0x30, 0x82, 0x01, 0x00];
        long.resize(260, 7);
        assert_eq!(take(&mut long.as_slice()), Some((0x30, &long[4..])));
        assert_eq!(tlv(0x30, &long[4..]), long);
        assert_eq!(take(&mut [0xbf, 0x48, 0x01, 9].as_slice()), Some((0xbf48, [9].as_slice())));
        for broken in [
            &[][..],
            &[0x30],
            &[0x30, 0x05, 1],
            &[0x30, 0x80, 0, 0],
            &[0x30, 0x84, 0xff, 0xff, 0xff, 0xff],
            &[0x30, 0x85, 0, 0, 0, 0, 1, 1],
            &[0xbf, 0xff, 0xff, 0xff, 0xff, 0xff],
        ] {
            assert_eq!(take(&mut &*broken), None, "{broken:02x?}");
        }
    }
}
