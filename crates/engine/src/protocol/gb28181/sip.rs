//! SIP(RFC 3261) 메시지를 읽고 쓰는 최소한. 머리는 바이트 하나를 글자 하나로 읽어 되돌려 보낼 때 그대로 나가게 한다.

use super::md5;

const MAX_HEAD: usize = 8192;
const MAX_BODY: usize = 65536;
/// 받는 버퍼의 한계
pub const MAX_MESSAGE: usize = MAX_HEAD + MAX_BODY;

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub start: String,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum Parsed {
    /// 스트림에 아직 덜 왔다
    Partial,
    Bad,
    /// 메시지와 그것이 차지한 바이트 수
    Whole(Message, usize),
}

fn chars(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

fn full_name(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "v" => "via".into(),
        "f" => "from".into(),
        "t" => "to".into(),
        "i" => "call-id".into(),
        "l" => "content-length".into(),
        "c" => "content-type".into(),
        "m" => "contact".into(),
        name => name.into(),
    }
}

impl Message {
    pub fn parse(bytes: &[u8]) -> Parsed {
        let Some(end) = bytes.windows(4).take(MAX_HEAD).position(|four| four == b"\r\n\r\n") else {
            return if bytes.len() >= MAX_HEAD { Parsed::Bad } else { Parsed::Partial };
        };
        let head = chars(bytes.get(..end).unwrap_or_default());
        let mut lines = head.split("\r\n");
        let start = lines.next().unwrap_or_default().to_string();
        if !start.starts_with("SIP/2.0 ") && !start.ends_with(" SIP/2.0") {
            return Parsed::Bad;
        }
        let mut headers: Vec<(String, String)> = Vec::new();
        for line in lines {
            if line.starts_with([' ', '\t']) {
                let Some((_, value)) = headers.last_mut() else { return Parsed::Bad };
                *value += " ";
                *value += line.trim();
            } else if let Some((name, value)) = line.split_once(':') {
                headers.push((full_name(name.trim()), value.trim().to_string()));
            } else {
                return Parsed::Bad;
            }
        }
        let mut message = Message {
            start,
            headers,
            body: Vec::new(),
        };
        let length = match message.header("content-length") {
            None => 0,
            Some(text) => match text.parse::<usize>() {
                Ok(length) if length <= MAX_BODY => length,
                _ => return Parsed::Bad,
            },
        };
        match bytes.get(end + 4..end + 4 + length) {
            Some(body) => message.body = body.to_vec(),
            None => return Parsed::Partial,
        }
        Parsed::Whole(message, end + 4 + length)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value.as_str())
    }

    /// 응답의 상태 번호
    pub fn status(&self) -> Option<u16> {
        self.start.strip_prefix("SIP/2.0 ")?.get(..3)?.parse().ok()
    }

    pub fn method(&self) -> &str {
        self.start.split(' ').next().unwrap_or_default()
    }

    /// 맨 위 Via 의 branch. 요청과 응답의 짝을 맞춘다.
    pub fn branch(&self) -> Option<&str> {
        let via = self.header("via")?.split(',').next()?;
        via.split(';').find_map(|part| part.trim().strip_prefix("branch="))
    }

    pub fn reply(&self, status: &str, tag: &str) -> Vec<u8> {
        let mut text = format!("SIP/2.0 {status}\r\n");
        for (name, value) in &self.headers {
            match name.as_str() {
                "via" => text += &format!("Via: {value}\r\n"),
                "from" => text += &format!("From: {value}\r\n"),
                "to" if value.contains(";tag=") => text += &format!("To: {value}\r\n"),
                "to" => text += &format!("To: {value};tag={tag}\r\n"),
                "call-id" => text += &format!("Call-ID: {value}\r\n"),
                "cseq" => text += &format!("CSeq: {value}\r\n"),
                _ => {}
            }
        }
        if status.starts_with("405") {
            text += "Allow: MESSAGE, OPTIONS\r\n";
        }
        text += "Content-Length: 0\r\n\r\n";
        text.chars().map(|c| c as u8).collect()
    }
}

/// `WWW-Authenticate` 의 값 하나. 큰따옴표 안의 쉼표는 나누지 않는다.
pub fn parameter(header: &str, name: &str) -> Option<String> {
    let mut quoted = false;
    header
        .split(|c| {
            quoted ^= c == '"';
            c == ',' && !quoted
        })
        .find_map(|part| {
            let (key, value) = part.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().trim_matches('"').to_string())
        })
}

/// 다이제스트 인증의 `Authorization` 값 (RFC 2617). 할 수 없는 방식이면 이유를 돌려준다.
pub fn authorize(challenge: &str, user: &str, password: &str, method: &str, uri: &str, cnonce: &str) -> Result<String, String> {
    let rest = challenge
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("Digest "))
        .and_then(|_| challenge.get(7..))
        .ok_or("the platform asks for an authentication other than Digest")?;
    if let Some(algorithm) = parameter(rest, "algorithm").filter(|algorithm| !algorithm.eq_ignore_ascii_case("MD5")) {
        return Err(format!("the platform asks for the {algorithm} digest; only MD5 is supported"));
    }
    let realm = parameter(rest, "realm").ok_or("the platform sent no realm")?;
    let nonce = parameter(rest, "nonce").ok_or("the platform sent no nonce")?;
    let secret = md5::hex(&format!("{user}:{realm}:{password}"));
    let request = md5::hex(&format!("{method}:{uri}"));
    let qop = match parameter(rest, "qop") {
        None => None,
        Some(offered) if offered.split(',').any(|one| one.trim() == "auth") => Some("auth"),
        Some(offered) => return Err(format!("the platform asks for the protection {offered}; only auth is supported")),
    };
    let response = match qop {
        Some(qop) => md5::hex(&format!("{secret}:{nonce}:00000001:{cnonce}:{qop}:{request}")),
        None => md5::hex(&format!("{secret}:{nonce}:{request}")),
    };
    let mut value =
        format!("Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", response=\"{response}\", algorithm=MD5");
    if let Some(qop) = qop {
        value += &format!(", qop={qop}, nc=00000001, cnonce=\"{cnonce}\"");
    }
    if let Some(opaque) = parameter(rest, "opaque") {
        value += &format!(", opaque=\"{opaque}\"");
    }
    Ok(value)
}

/// 받은 `Authorization` 이 이 비밀번호로 만든 것인가
pub fn verify(given: &str, user: &str, password: &str, method: &str) -> bool {
    let Some(rest) = given
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("Digest "))
        .and(given.get(7..))
    else {
        return false;
    };
    let get = |name: &str| parameter(rest, name).unwrap_or_default();
    let secret = md5::hex(&format!("{user}:{}:{password}", get("realm")));
    let request = md5::hex(&format!("{method}:{}", get("uri")));
    let middle = match get("qop") {
        qop if qop.is_empty() => get("nonce"),
        qop => format!("{}:{}:{}:{qop}", get("nonce"), get("nc"), get("cnonce")),
    };
    get("username") == user && get("response").eq_ignore_ascii_case(&md5::hex(&format!("{secret}:{middle}:{request}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_digest_example_of_rfc_2617() {
        // 3.5 절
        let challenge = r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#;
        let value = authorize(challenge, "Mufasa", "Circle Of Life", "GET", "/dir/index.html", "0a4f113b").unwrap();
        assert!(value.contains("response=\"6629fae49393a05397450978507c4ef1\""), "{value}");
        assert!(value.contains("opaque=\"5ccc069c403ebaf9f0171e9517f40e41\""));
        assert!(verify(&value, "Mufasa", "Circle Of Life", "GET"));
        assert!(!verify(&value, "Mufasa", "circle of life", "GET"));
        let plain = authorize("Digest realm=\"r\", nonce=\"n\"", "u", "p", "REGISTER", "sip:x", "c").unwrap();
        assert!(verify(&plain, "u", "p", "REGISTER") && !verify(&plain, "v", "p", "REGISTER"));
    }

    #[test]
    fn an_authentication_we_cannot_do_is_named() {
        let ask = |challenge| authorize(challenge, "u", "p", "REGISTER", "sip:x", "c").unwrap_err();
        assert!(ask("Asymmetric nonce=\"x\"").contains("other than Digest"));
        assert!(ask("Digest realm=\"r\", nonce=\"n\", algorithm=SM3").contains("SM3"));
        assert!(ask("Digest realm=\"r\"").contains("no nonce"));
        assert!(ask("가").contains("other than Digest"));
    }

    #[test]
    fn a_reply_copies_the_dialog_headers_and_adds_a_tag() {
        // GB/T 28181-2016 J.10.3 의 질의와 J.10.4 의 응답 모양
        let query = b"MESSAGE sip:1@d SIP/2.0\r\nv: SIP/2.0/UDP 127.0.0.1:5060;rport;branch=z9hG4bK1\r\nFrom: \"\xc9\xcf\" <sip:s@d>;tag=e4\r\nTo: <sip:1@d>\r\nCall-ID: a\r\n b\r\nCSeq: 2 MESSAGE\r\nMax-Forwards: 70\r\nContent-Length: 3\r\n\r\nabcREST";
        let Parsed::Whole(message, used) = Message::parse(query) else {
            panic!()
        };
        assert_eq!(
            (message.method(), message.branch(), &message.body[..]),
            ("MESSAGE", Some("z9hG4bK1"), &b"abc"[..])
        );
        assert_eq!(&query[used..], b"REST");
        assert_eq!(
            message.reply("200 OK", "99"),
            b"SIP/2.0 200 OK\r\nVia: SIP/2.0/UDP 127.0.0.1:5060;rport;branch=z9hG4bK1\r\nFrom: \"\xc9\xcf\" <sip:s@d>;tag=e4\r\nTo: <sip:1@d>;tag=99\r\nCall-ID: a b\r\nCSeq: 2 MESSAGE\r\nContent-Length: 0\r\n\r\n"
        );
    }

    #[test]
    fn broken_messages_are_told_from_unfinished_ones() {
        let parse = |text: &str| Message::parse(text.as_bytes());
        assert_eq!(parse("MESSAGE sip:1@d SIP/2.0\r\nVia: x"), Parsed::Partial);
        assert_eq!(parse("OPTIONS sip:1 SIP/2.0\r\nContent-Length: 4\r\n\r\nabc"), Parsed::Partial);
        for bad in [
            "GET / HTTP/1.1\r\n\r\n",
            "\r\n\r\n",
            "OPTIONS sip:1 SIP/2.0\r\nno colon\r\n\r\n",
            "OPTIONS sip:1 SIP/2.0\r\n folded first\r\n\r\n",
            "OPTIONS sip:1 SIP/2.0\r\nContent-Length: -1\r\n\r\n",
            "OPTIONS sip:1 SIP/2.0\r\nContent-Length: 99999999\r\n\r\n",
        ] {
            assert_eq!(parse(bad), Parsed::Bad, "{bad:?}");
        }
        assert_eq!(Message::parse(&[b'x'; MAX_HEAD]), Parsed::Bad);
    }
}
