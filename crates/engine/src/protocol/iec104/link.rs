//! APCI: 순번, k·w 창, t1·t2·t3 타이머, STARTDT·STOPDT·TESTFR. 입출력 없이 시각을 받아 움직이므로 소켓 없이 시험한다.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const START: u8 = 0x68;
/// 길이 필드의 최대값(제어 필드 4바이트 + ASDU 249바이트)
pub const MAX_LENGTH: usize = 253;
/// 순번은 15비트다.
const MODULO: u16 = 1 << 15;

pub const STARTDT_ACT: u8 = 0x07;
pub const STARTDT_CON: u8 = 0x0b;
const STOPDT_ACT: u8 = 0x13;
const STOPDT_CON: u8 = 0x23;
pub const TESTFR_ACT: u8 = 0x43;
pub const TESTFR_CON: u8 = 0x83;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub k: u16,
    pub w: u16,
    pub t1: Duration,
    pub t2: Duration,
    pub t3: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Stopped,
    Started,
    /// STOPDT 를 받았지만 보낸 I 프레임의 확인이 남았다
    Stopping,
}

/// 접속을 닫아야 하는 이유
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken(pub &'static str);

#[derive(Debug, PartialEq, Eq)]
pub enum Input<'a> {
    Started,
    Asdu(&'a [u8]),
    Control,
}

pub struct Link {
    limits: Limits,
    state: State,
    /// V(S), V(R)
    send: u16,
    receive: u16,
    /// 마지막으로 알린 V(R)
    confirmed: u16,
    /// 확인을 기다리는 I 프레임을 보낸 시각. 개수가 k 를 넘지 않는다
    unacked: VecDeque<Instant>,
    waiting: VecDeque<Vec<u8>>,
    /// 확인하지 않은 I 프레임을 처음 받은 시각
    owed: Option<Instant>,
    tested: Option<Instant>,
    heard: Instant,
    pub out: Vec<Vec<u8>>,
}

impl Link {
    pub fn new(limits: Limits, now: Instant) -> Self {
        Link {
            limits,
            state: State::Stopped,
            send: 0,
            receive: 0,
            confirmed: 0,
            unacked: VecDeque::new(),
            waiting: VecDeque::new(),
            owed: None,
            tested: None,
            heard: now,
            out: Vec::new(),
        }
    }

    pub fn is_started(&self) -> bool {
        self.state == State::Started
    }

    /// 창이 막혀 보내지 못한 ASDU 의 수
    pub fn backlog(&self) -> usize {
        self.waiting.len()
    }

    /// `body` 는 시작 바이트와 길이를 뺀 APDU 다.
    pub fn accept<'a>(&mut self, body: &'a [u8], now: Instant) -> Result<Input<'a>, Broken> {
        let Some((&[c1, c2, c3, c4], asdu)) = body.split_first_chunk::<4>() else {
            return Err(Broken("the control field is incomplete"));
        };
        self.heard = now;
        let acknowledged = u16::from_le_bytes([c3, c4]) >> 1;
        if c1 & 1 == 0 {
            if self.state != State::Started {
                return Err(Broken("an I frame arrived before STARTDT"));
            }
            if c3 & 1 != 0 || u16::from_le_bytes([c1, c2]) >> 1 != self.receive {
                return Err(Broken("N(S) is out of sequence"));
            }
            self.acknowledge(acknowledged)?;
            self.receive = (self.receive + 1) % MODULO;
            self.owed.get_or_insert(now);
            if distance(self.confirmed, self.receive) >= self.limits.w {
                self.supervise();
            }
            self.flush(now);
            return Ok(Input::Asdu(asdu));
        }
        if !asdu.is_empty() {
            return Err(Broken("an S or U frame carries data"));
        }
        if c1 & 3 == 1 {
            self.acknowledge(acknowledged)?;
            self.finish_stop();
            self.flush(now);
            return Ok(Input::Control);
        }
        match c1 {
            STARTDT_ACT => {
                self.state = State::Started;
                self.control(STARTDT_CON);
                return Ok(Input::Started);
            }
            STOPDT_ACT => {
                if self.confirmed != self.receive {
                    self.supervise();
                }
                self.waiting.clear();
                self.state = State::Stopping;
                self.finish_stop();
            }
            TESTFR_ACT => self.control(TESTFR_CON),
            TESTFR_CON => self.tested = None,
            _ => return Err(Broken("an unknown U frame")),
        }
        Ok(Input::Control)
    }

    pub fn push(&mut self, asdu: Vec<u8>, now: Instant) {
        self.waiting.push_back(asdu);
        self.flush(now);
    }

    /// 지난 타이머를 처리한다.
    pub fn expire(&mut self, now: Instant) -> Result<(), Broken> {
        let passed = |since: Option<Instant>, limit: Duration| since.is_some_and(|since| now >= since + limit);
        if passed(self.unacked.front().copied(), self.limits.t1) {
            return Err(Broken("t1: a sent I frame was not acknowledged"));
        }
        if passed(self.tested, self.limits.t1) {
            return Err(Broken("t1: TESTFR was not confirmed"));
        }
        if passed(self.owed, self.limits.t2) {
            self.supervise();
        }
        if self.tested.is_none() && now >= self.heard + self.limits.t3 {
            self.control(TESTFR_ACT);
            self.tested = Some(now);
        }
        Ok(())
    }

    /// 다음 타이머가 끝나는 시각
    pub fn deadline(&self) -> Instant {
        let idle = match self.tested {
            Some(since) => since + self.limits.t1,
            None => self.heard + self.limits.t3,
        };
        let sent = self.unacked.front().map(|since| *since + self.limits.t1);
        let owed = self.owed.map(|since| since + self.limits.t2);
        [sent, owed].into_iter().flatten().fold(idle, Instant::min)
    }

    fn acknowledge(&mut self, number: u16) -> Result<(), Broken> {
        let open = usize::from(distance(number, self.send));
        if open > self.unacked.len() {
            return Err(Broken("N(R) acknowledges a frame that was not sent"));
        }
        self.unacked.drain(..self.unacked.len() - open);
        Ok(())
    }

    fn finish_stop(&mut self) {
        if self.state == State::Stopping && self.unacked.is_empty() {
            self.state = State::Stopped;
            self.control(STOPDT_CON);
        }
    }

    fn flush(&mut self, now: Instant) {
        while self.state == State::Started && self.unacked.len() < usize::from(self.limits.k) {
            let Some(asdu) = self.waiting.pop_front() else { return };
            let [n1, n2] = (self.send << 1).to_le_bytes();
            let [r1, r2] = (self.receive << 1).to_le_bytes();
            self.out.push(frame([n1, n2, r1, r2], &asdu));
            self.send = (self.send + 1) % MODULO;
            self.unacked.push_back(now);
            self.settle();
        }
    }

    fn supervise(&mut self) {
        let [r1, r2] = (self.receive << 1).to_le_bytes();
        self.out.push(frame([1, 0, r1, r2], &[]));
        self.settle();
    }

    fn settle(&mut self) {
        self.confirmed = self.receive;
        self.owed = None;
    }

    fn control(&mut self, function: u8) {
        self.out.push(frame([function, 0, 0, 0], &[]));
    }
}

fn distance(from: u16, to: u16) -> u16 {
    (to + MODULO - from) % MODULO
}

fn frame(control: [u8; 4], asdu: &[u8]) -> Vec<u8> {
    [&[START, (4 + asdu.len()) as u8][..], &control, asdu].concat()
}

/// 받은 버퍼의 맨 앞 APDU. `Ok(None)` 은 더 받아야 한다는 뜻이고, 반환값은 시작 바이트와 길이를 포함한 크기다.
pub fn next_size(buffer: &[u8]) -> Result<Option<usize>, Broken> {
    match buffer {
        [first, ..] if *first != START => Err(Broken("the frame does not start with 0x68")),
        [_, length, ..] if !(4..=MAX_LENGTH).contains(&usize::from(*length)) => Err(Broken("the length is out of range")),
        [_, length, ..] => Ok(Some(2 + usize::from(*length)).filter(|size| buffer.len() >= *size)),
        _ => Ok(None),
    }
}

/// 로그에 남기는 한 줄
pub fn summary(frame: &[u8]) -> String {
    let Some(&[c1, c2, c3, c4]) = frame.get(2..6).and_then(|control| control.first_chunk::<4>()) else {
        return String::new();
    };
    let acknowledged = u16::from_le_bytes([c3, c4]) >> 1;
    match c1 {
        STARTDT_ACT => "STARTDT act".into(),
        STARTDT_CON => "STARTDT con".into(),
        STOPDT_ACT => "STOPDT act".into(),
        STOPDT_CON => "STOPDT con".into(),
        TESTFR_ACT => "TESTFR act".into(),
        TESTFR_CON => "TESTFR con".into(),
        _ if c1 & 1 == 0 => format!(
            "I N(S)={} N(R)={acknowledged} {}",
            u16::from_le_bytes([c1, c2]) >> 1,
            super::asdu::summary(&frame[6..])
        ),
        _ if c1 & 3 == 1 => format!("S N(R)={acknowledged}"),
        _ => "U".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        k: 3,
        w: 2,
        t1: Duration::from_secs(15),
        t2: Duration::from_secs(10),
        t3: Duration::from_secs(20),
    };

    fn started(now: Instant) -> Link {
        let mut link = Link::new(LIMITS, now);
        assert_eq!(link.accept(&[0x07, 0, 0, 0], now), Ok(Input::Started));
        assert_eq!(std::mem::take(&mut link.out), [vec![0x68, 4, 0x0b, 0, 0, 0]]);
        link
    }

    fn after(now: Instant, seconds: u64) -> Instant {
        now + Duration::from_secs(seconds)
    }

    // IEC 60870-5-104 5.3 의 U 형식 비트 배치
    #[test]
    fn u_frames_are_confirmed_byte_for_byte() {
        let now = Instant::now();
        let mut link = started(now);
        link.accept(&[0x43, 0, 0, 0], now).unwrap();
        link.accept(&[0x13, 0, 0, 0], now).unwrap();
        assert_eq!(link.out, [vec![0x68, 4, 0x83, 0, 0, 0], vec![0x68, 4, 0x23, 0, 0, 0]]);
        assert!(!link.is_started());
    }

    #[test]
    fn no_more_than_k_frames_are_sent_without_an_acknowledgement() {
        let now = Instant::now();
        let mut link = started(now);
        for byte in 0..5 {
            link.push(vec![byte], now);
        }
        assert_eq!(
            std::mem::take(&mut link.out),
            [[0x68, 5, 0, 0, 0, 0, 0], [0x68, 5, 2, 0, 0, 0, 1], [0x68, 5, 4, 0, 0, 0, 2]]
        );
        assert_eq!(link.backlog(), 2);
        link.accept(&[1, 0, 2, 0], now).unwrap();
        assert_eq!(std::mem::take(&mut link.out), [[0x68, 5, 6, 0, 0, 0, 3]]);
        link.accept(&[1, 0, 8, 0], now).unwrap();
        assert_eq!(std::mem::take(&mut link.out), [[0x68, 5, 8, 0, 0, 0, 4]]);
        assert_eq!(
            link.accept(&[1, 0, 12, 0], now),
            Err(Broken("N(R) acknowledges a frame that was not sent"))
        );
    }

    #[test]
    fn w_received_frames_are_acknowledged_at_once_and_fewer_after_t2() {
        let now = Instant::now();
        let mut link = started(now);
        assert_eq!(link.accept(&[0, 0, 0, 0, 9], now), Ok(Input::Asdu(&[9])));
        assert!(link.out.is_empty());
        link.accept(&[2, 0, 0, 0, 9], now).unwrap();
        assert_eq!(std::mem::take(&mut link.out), [[0x68, 4, 1, 0, 4, 0]]);
        link.accept(&[4, 0, 0, 0, 9], now).unwrap();
        assert_eq!(link.deadline(), after(now, 10));
        link.expire(after(now, 9)).unwrap();
        assert!(link.out.is_empty());
        link.expire(after(now, 10)).unwrap();
        assert_eq!(link.out, [[0x68, 4, 1, 0, 6, 0]]);
    }

    #[test]
    fn a_sent_i_frame_carries_the_acknowledgement() {
        let now = Instant::now();
        let mut link = started(now);
        link.accept(&[0, 0, 0, 0, 9], now).unwrap();
        link.push(vec![7], now);
        assert_eq!(std::mem::take(&mut link.out), [[0x68, 5, 0, 0, 2, 0, 7]]);
        link.expire(after(now, 14)).unwrap();
        assert!(link.out.is_empty());
        assert_eq!(link.expire(after(now, 15)), Err(Broken("t1: a sent I frame was not acknowledged")));
    }

    #[test]
    fn an_idle_link_is_tested_after_t3_and_closed_after_t1() {
        let now = Instant::now();
        let mut link = started(now);
        assert_eq!(link.deadline(), after(now, 20));
        link.expire(after(now, 20)).unwrap();
        assert_eq!(std::mem::take(&mut link.out), [[0x68, 4, 0x43, 0, 0, 0]]);
        link.accept(&[0x83, 0, 0, 0], after(now, 21)).unwrap();
        assert_eq!(link.deadline(), after(now, 41));
        link.expire(after(now, 41)).unwrap();
        assert_eq!(link.deadline(), after(now, 56));
        assert_eq!(link.expire(after(now, 56)), Err(Broken("t1: TESTFR was not confirmed")));
    }

    #[test]
    fn stopdt_waits_for_the_outstanding_acknowledgements() {
        let now = Instant::now();
        let mut link = started(now);
        link.push(vec![1], now);
        link.accept(&[0, 0, 0, 0, 9], now).unwrap();
        link.out.clear();
        link.accept(&[0x13, 0, 0, 0], now).unwrap();
        assert_eq!(std::mem::take(&mut link.out), [[0x68, 4, 1, 0, 2, 0]]);
        link.accept(&[1, 0, 2, 0], now).unwrap();
        assert_eq!(link.out, [[0x68, 4, 0x23, 0, 0, 0]]);
        assert_eq!(link.accept(&[2, 0, 2, 0, 9], now), Err(Broken("an I frame arrived before STARTDT")));
    }

    #[test]
    fn sequence_numbers_wrap_at_15_bits_and_gaps_are_refused() {
        let now = Instant::now();
        let mut link = started(now);
        (link.send, link.receive, link.confirmed) = (32767, 32767, 32767);
        link.push(vec![1], now);
        assert_eq!(std::mem::take(&mut link.out), [[0x68, 5, 0xfe, 0xff, 0xfe, 0xff, 1]]);
        link.accept(&[0xfe, 0xff, 0, 0, 9], now).unwrap();
        assert_eq!((link.send, link.receive, link.unacked.len()), (0, 0, 0));
        assert_eq!(link.accept(&[2, 0, 0, 0, 9], now), Err(Broken("N(S) is out of sequence")));
    }

    #[test]
    fn frame_sizes_are_bounded() {
        assert_eq!(next_size(&[]), Ok(None));
        assert_eq!(next_size(&[0x68]), Ok(None));
        assert_eq!(next_size(&[0x68, 4, 7, 0, 0]), Ok(None));
        assert_eq!(next_size(&[0x68, 4, 7, 0, 0, 0, 0x68]), Ok(Some(6)));
        for bad in [&[0x69][..], &[0x68, 0], &[0x68, 3], &[0x68, 254], &[0x68, 255]] {
            assert!(next_size(bad).is_err(), "{bad:?}");
        }
    }
}
