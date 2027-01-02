//! 작은 SIP 서버가 플랫폼 노릇을 한다. 서버의 메시지는 GB/T 28181-2016 부록 J 의 모양을 따른다.

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use common::{call, running, workspace};
use fieldmock_engine::Origin;
use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::Poll;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::timeout;

const DEVICE: &str = "34020000001320000001";
const SERVER: &str = "34020000002000000001";
/// 비밀번호 12345678, 아래 nonce 로 파이썬 hashlib 이 낸 값
const DIGEST: &str = "6a2143ae65b119e276a75f0a4a8992b7";
const CHALLENGE: &str = "WWW-Authenticate: Digest realm=\"3402000000\", nonce=\"6fe9ba44a76be22a\"\r\n";

fn map() -> Json {
    json!({"id": "camera", "name": "Camera", "family": "gb28181", "points": [
        {"name": "online", "at": "Online", "type": "bool", "source": {"kind": "fixed", "value": true}},
        {"name": "level", "at": "Alarm.Priority", "type": "uint8", "source": {"kind": "fixed", "value": 0}},
        {"name": "model", "at": "Model", "type": "string", "length": 20, "source": {"kind": "fixed", "value": "TC-2808AN-HD"}}
    ]})
}

fn device(target: SocketAddr, options: Json) -> Json {
    let mut all = json!({"target": target.to_string(), "password": "12345678"});
    all.as_object_mut().unwrap().extend(options.as_object().unwrap().clone());
    json!({"protocol": "gb28181", "port": 5060, "options": all})
}

fn header<'a>(text: &'a str, name: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
        .unwrap_or_else(|| panic!("no {name} in {text}"))
}

fn answer(request: &str, status: &str, extra: &str) -> String {
    format!(
        "SIP/2.0 {status}\r\nVia: {}\r\nFrom: {}\r\nTo: {};tag=852843529\r\nCall-ID: {}\r\nCSeq: {}\r\n{extra}Content-Length: 0\r\n\r\n",
        header(request, "Via"),
        header(request, "From"),
        header(request, "To"),
        header(request, "Call-ID"),
        header(request, "CSeq")
    )
}

fn ask(method: &str, branch: &str, body: &str) -> String {
    format!(
        "{method} sip:{DEVICE}@3402000000 SIP/2.0\r\nVia: SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bK{branch}\r\nFrom: <sip:{SERVER}@3402000000>;tag=e40807c0\r\nTo: <sip:{DEVICE}@3402000000>\r\nCall-ID: {branch}@127.0.0.1\r\nCSeq: 2 {method}\r\nMax-Forwards: 70\r\nContent-Type: Application/MANSCDP+xml\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn query(kind: &str, device: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?>\r\n<Query>\r\n<CmdType>{kind}</CmdType>\r\n<SN>17430</SN>\r\n<DeviceID>{device}</DeviceID>\r\n</Query>\r\n"
    )
}

struct Platform {
    socket: UdpSocket,
}

impl Platform {
    async fn new() -> (Self, SocketAddr) {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        (Platform { socket }, address)
    }

    async fn receive(&self) -> String {
        let mut buffer = vec![0; 65536];
        let (count, peer) = timeout(Duration::from_secs(8), self.socket.recv_from(&mut buffer))
            .await
            .expect("nothing arrived")
            .unwrap();
        self.socket.connect(peer).await.unwrap();
        String::from_utf8(buffer[..count].to_vec()).unwrap()
    }

    async fn send(&self, text: &str) {
        self.socket.send(text.as_bytes()).await.unwrap();
    }

    /// 등록을 받아 주고 첫 유지 메시지까지 답한다.
    async fn accept(&self) {
        let first = self.receive().await;
        assert!(
            first.starts_with(&format!("REGISTER sip:{SERVER}@3402000000 SIP/2.0\r\n")),
            "{first}"
        );
        assert!(!first.contains("Authorization"));
        self.send(&answer(&first, "401 Unauthorized", CHALLENGE)).await;
        let second = self.receive().await;
        let credentials = header(&second, "Authorization");
        assert!(credentials.contains(&format!("response=\"{DIGEST}\"")), "{credentials}");
        assert!(credentials.contains(&format!("username=\"{DEVICE}\"")));
        assert_eq!(header(&second, "Call-ID"), header(&first, "Call-ID"));
        assert_eq!((header(&first, "CSeq"), header(&second, "CSeq")), ("1 REGISTER", "2 REGISTER"));
        self.send(&answer(&second, "200 OK", "Expires: 3600\r\n")).await;
        let alive = self.receive().await;
        assert!(
            alive.contains("<CmdType>Keepalive</CmdType>") && alive.contains("<Status>OK</Status>"),
            "{alive}"
        );
        assert_eq!(header(&alive, "Content-Type"), "Application/MANSCDP+xml");
        self.send(&answer(&alive, "200 OK", "")).await;
    }

    async fn query(&self, kind: &str, branch: &str) -> String {
        self.send(&ask("MESSAGE", branch, &query(kind, DEVICE))).await;
        let accepted = self.receive().await;
        assert!(accepted.starts_with("SIP/2.0 200 OK\r\n"), "{accepted}");
        assert_eq!(
            header(&accepted, "Via"),
            format!("SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bK{branch}")
        );
        let reply = self.receive().await;
        assert!(reply.starts_with("MESSAGE sip:"), "{reply}");
        assert!(
            reply.contains(&format!(
                "<CmdType>{kind}</CmdType>\r\n<SN>17430</SN>\r\n<DeviceID>{DEVICE}</DeviceID>"
            )),
            "{reply}"
        );
        self.send(&answer(&reply, "200 OK", "")).await;
        reply
    }
}

#[tokio::test]
async fn a_camera_registers_answers_queries_and_reports_an_alarm() {
    let (platform, address) = Platform::new().await;
    let (_dir, engine) = running(map(), device(address, json!({}))).await;
    platform.accept().await;
    assert!(platform.query("DeviceInfo", "a").await.contains("<Model>TC-2808AN-HD</Model>"));
    assert!(
        platform
            .query("Catalog", "b")
            .await
            .contains("<SumNum>1</SumNum>\r\n<DeviceList Num=\"1\">")
    );
    assert!(platform.query("DeviceStatus", "c").await.contains("<Online>ONLINE</Online>"));
    call(&engine, "write_point", json!({"device": "d1", "point": "online", "value": false})).await;
    assert!(platform.query("DeviceStatus", "d").await.contains("<Online>OFFLINE</Online>"));

    call(&engine, "write_point", json!({"device": "d1", "point": "level", "value": 2})).await;
    let alarm = platform.receive().await;
    assert!(
        alarm.contains("<Notify>\r\n<CmdType>Alarm</CmdType>") && alarm.contains("<AlarmPriority>2</AlarmPriority>"),
        "{alarm}"
    );
    platform.send(&answer(&alarm, "200 OK", "")).await;
    assert!(platform.query("DeviceStatus", "e").await.contains("<DutyStatus>ALARM</DutyStatus>"));

    let frames = call(&engine, "get_frames", json!({})).await.to_string();
    for summary in [
        "REGISTER: 401",
        "REGISTER: 200",
        "Keepalive: 200",
        "Catalog query",
        "Alarm priority 2: 200",
    ] {
        assert!(frames.contains(summary), "{summary}: {frames}");
    }
    assert!(!frames.contains("12345678\""));
}

#[tokio::test]
async fn other_requests_are_refused_and_junk_is_survived() {
    let (platform, address) = Platform::new().await;
    let (_dir, _engine) = running(map(), device(address, json!({}))).await;
    platform.accept().await;
    for (request, status) in [
        (ask("INVITE", "i", "v=0"), "488"),
        (ask("BYE", "j", ""), "481"),
        (ask("SUBSCRIBE", "k", ""), "489"),
        (ask("PUBLISH", "l", ""), "405"),
        (ask("OPTIONS", "m", ""), "200"),
        (ask("MESSAGE", "n", "<Query>"), "400"),
        (ask("MESSAGE", "o", &query("RecordInfo", DEVICE)), "400"),
        (ask("MESSAGE", "p", &query("Catalog", SERVER)), "404"),
    ] {
        platform.send(&request).await;
        let reply = platform.receive().await;
        assert!(reply.starts_with(&format!("SIP/2.0 {status} ")), "{request}\n{reply}");
    }
    let noise: Vec<u8> = (0..1000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let cut = ask("MESSAGE", "q", &query("Catalog", DEVICE));
    for junk in [
        &noise[..],
        b"",
        &cut.as_bytes()[..cut.len() - 10],
        b"SIP/2.0 200 OK\r\n\r\n",
        b"SIP/2.0 999\r\nVia: x;branch=\r\n\r\n",
    ] {
        platform.socket.send(junk).await.unwrap();
    }
    platform.query("Catalog", "r").await;
    // 다시 온 같은 질의에는 200 만 답한다
    platform.send(&ask("MESSAGE", "r", &query("Catalog", DEVICE))).await;
    assert!(platform.receive().await.starts_with("SIP/2.0 200 OK"));
    platform.send(&ask("OPTIONS", "s", "")).await;
    assert_eq!(header(&platform.receive().await, "CSeq"), "2 OPTIONS");
}

#[tokio::test]
async fn an_unanswered_register_is_sent_again_and_a_refusal_is_explained() {
    let (platform, address) = Platform::new().await;
    let (_dir, engine) = running(map(), device(address, json!({}))).await;
    let first = platform.receive().await;
    assert_eq!(platform.receive().await, first, "the same request again after 500 ms");
    platform.send(&answer(&first, "401 Unauthorized", CHALLENGE)).await;
    let mut second = platform.receive().await;
    while !second.contains("Authorization") {
        second = platform.receive().await;
    }
    platform.send(&answer(&second, "401 Unauthorized", CHALLENGE)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let frames = call(&engine, "get_frames", json!({})).await.to_string();
    assert!(
        frames.contains("the platform refused REGISTER with 401; check the device id and the password"),
        "{frames}"
    );
}

struct Stream(TcpStream, Vec<u8>);

impl Stream {
    async fn receive(&mut self) -> String {
        timeout(Duration::from_secs(8), async {
            loop {
                let text = String::from_utf8(self.1.clone()).unwrap();
                if let Some((head, _)) = text.split_once("\r\n\r\n") {
                    let whole = head.len() + 4 + header(head, "Content-Length").parse::<usize>().unwrap();
                    if text.len() >= whole {
                        self.1.drain(..whole);
                        return text[..whole].to_string();
                    }
                }
                assert_ne!(self.0.read_buf(&mut self.1).await.unwrap(), 0, "closed");
            }
        })
        .await
        .expect("nothing arrived")
    }

    async fn send(&mut self, text: &str) {
        self.0.write_all(text.as_bytes()).await.unwrap();
    }
}

#[tokio::test]
async fn over_tcp_messages_are_cut_by_length_and_a_lost_connection_is_made_again() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let options = device(listener.local_addr().unwrap(), json!({"sip": "tcp"}));
    let (_dir, _engine) = running(map(), options).await;
    for round in 0..2 {
        let (stream, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("no connection")
            .unwrap();
        let mut platform = Stream(stream, Vec::new());
        let register = platform.receive().await;
        assert!(header(&register, "Via").starts_with("SIP/2.0/TCP 127.0.0.1:"));
        platform.send(&answer(&register, "200 OK", "Expires: 3600\r\n")).await;
        let alive = platform.receive().await;
        assert!(alive.contains("Keepalive"), "{alive}");
        // 빈 줄, 응답, 질의 둘이 한꺼번에 온다
        let two = [ask("OPTIONS", "x", ""), ask("OPTIONS", "y", "")].concat();
        platform.send(&format!("\r\n\r\n{}{two}", answer(&alive, "200 OK", ""))).await;
        assert!(header(&platform.receive().await, "Call-ID").starts_with('x'));
        assert!(header(&platform.receive().await, "Call-ID").starts_with('y'));
        if round == 1 {
            platform.send("GET / HTTP/1.1\r\n\r\n").await;
            assert_eq!(
                timeout(Duration::from_secs(5), platform.0.read(&mut [0; 8]))
                    .await
                    .unwrap()
                    .unwrap_or(0),
                0
            );
        }
    }
}

#[tokio::test]
async fn a_tool_cannot_point_a_device_at_another_computer() {
    let (_dir, engine) = workspace(map()).await;
    let mut config = device("192.0.2.1:5060".parse().unwrap(), json!({}));
    for (key, value) in [("id", "d1"), ("name", "D1"), ("map", "camera")] {
        config[key] = json!(value);
    }
    let request = json!({"create": true, "device": config});
    let error = engine.call("save_device", request.clone(), Origin::Tool).await.unwrap_err();
    assert!(error.contains("another computer"), "{error}");
    let mut wrong = request;
    wrong["device"]["options"]["deviceId"] = json!("123");
    let error = engine.call("save_device", wrong, Origin::App).await.unwrap_err();
    assert!(error.contains("Device id must be 20 digits"), "{error}");
}

#[tokio::test]
async fn the_built_in_client_is_a_platform_for_several_devices() {
    let points = [
        ("Online", "bool", json!(true), "true"),
        ("Status", "bool", json!(false), "false"),
        ("Encode", "bool", json!(true), "true"),
        ("Record", "bool", json!(false), "false"),
        ("DeviceName", "string", json!("정문 <1>"), "정문 <1>"),
        ("Manufacturer", "string", json!("Tiandy"), "Tiandy"),
        ("Model", "string", json!("TC-2808AN-HD"), "TC-2808AN-HD"),
        ("Firmware", "string", json!("1.2"), "1.2"),
        ("Alarm.Priority", "uint8", json!(0), "2"),
        ("Alarm.Method", "uint8", json!(5), "5"),
        ("Alarm.Description", "string", json!("door"), "door"),
        ("Alarm.Longitude", "float64", json!(126.97), "126.97"),
    ];
    let list: Vec<Json> = points
        .iter()
        .map(|(at, kind, value, _)| {
            let mut point = json!({"name": at, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}});
            if *kind == "string" {
                point["length"] = json!(20);
            }
            point
        })
        .collect();
    let map = json!({"id": "camera", "name": "Camera", "family": "gb28181", "points": list});
    for sip in ["udp", "tcp"] {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = probe.local_addr().unwrap();
        drop(probe);
        let (dir, engine) = running(map.clone(), device(target, json!({"sip": sip}))).await;
        let mut other = map.clone();
        other["id"] = json!("other");
        other["points"][6]["source"]["value"] = json!("second");
        call(&engine, "save_map", json!({"create": true, "map": other})).await;
        let mut second = device(target, json!({"sip": sip, "deviceId": "34020000001320000002", "password": "other"}));
        second["options"]["target"] = json!(format!("localhost:{}", target.port()));
        second["id"] = json!("d2");
        second["name"] = json!("D2");
        second["map"] = json!("other");
        call(&engine, "save_device", json!({"create": true, "device": second})).await;
        call(&engine, "start_device", json!({"id": "d2"})).await;

        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        for (index, (at, .., want)) in points[..8].iter().enumerate() {
            let read = poll.read(index).await.map(|read| read.value.to_string());
            assert_eq!(read.as_deref(), Ok(*want), "{at} {sip}");
            assert!(!poll.unlockable(&poll.points()[index]));
        }
        assert_eq!(poll.read(8).await.err(), Some(Failure::Io("no alarm has arrived yet".into())));
        call(
            &engine,
            "write_point",
            json!({"device": "d1", "point": "Alarm.Priority", "value": 2}),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        for (index, (at, .., want)) in points.iter().enumerate().skip(8) {
            assert_eq!(poll.read(index).await.unwrap().value.to_string(), *want, "{at} {sip}");
        }
        let mut two = Poll::open(dir.path(), "d2", None).unwrap();
        assert_eq!(two.read(6).await.unwrap().value.to_string(), "second");
        // 클라이언트를 모두 닫았다가 다시 열어도 기기가 다시 등록할 때까지 기다리지 않는다
        drop((poll, two));
        let mut poll = Poll::open(dir.path(), "d1", None).unwrap();
        assert_eq!(poll.read(6).await.unwrap().value.to_string(), "TC-2808AN-HD");
        call(&engine, "stop_device", json!({"id": "d1"})).await;
        assert!(poll.read(6).await.is_err());
        call(&engine, "start_device", json!({"id": "d1"})).await;
        assert!(poll.read(6).await.is_ok(), "{sip}");
    }
}

/// 카메라 쪽에서 보내는 메시지
fn tell(method: &str, branch: &str, extra: &str, body: &str) -> String {
    format!(
        "{method} sip:{SERVER}@3402000000 SIP/2.0\r\nVia: SIP/2.0/UDP 127.0.0.1:5060;rport;branch=z9hG4bK{branch}\r\nFrom: <sip:{DEVICE}@3402000000>;tag=1\r\nTo: <sip:{SERVER}@3402000000>\r\nCall-ID: {branch}\r\nCSeq: 1 {method}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

async fn exchange(socket: &UdpSocket, text: &str) -> String {
    let mut buffer = vec![0; 65536];
    socket.send(text.as_bytes()).await.unwrap();
    let count = timeout(Duration::from_secs(3), socket.recv(&mut buffer)).await.unwrap().unwrap();
    String::from_utf8(buffer[..count].to_vec()).unwrap()
}

#[tokio::test]
async fn the_platform_trusts_only_the_registered_camera_and_says_when_a_query_is_ignored() {
    let probe = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = probe.local_addr().unwrap();
    drop(probe);
    let (dir, engine) = workspace(map()).await;
    let mut config = device(target, json!({}));
    for (key, value) in [("id", "d1"), ("name", "D1"), ("map", "camera")] {
        config[key] = json!(value);
    }
    call(&engine, "save_device", json!({"create": true, "device": config})).await;
    // 우리 MD5 가 아닌 것으로 답을 구한다. 윈도우에서는 파이썬이 늦게 떠서 기기를 읽기 전에 띄워 둔다
    let script = format!(
        "import hashlib,sys;h=lambda t:hashlib.md5(t.encode()).hexdigest();print('ready',flush=True);n=sys.stdin.read();print(h(h('{DEVICE}:3402000000:12345678')+':'+n+':'+h('REGISTER:sip:x')),end='')"
    );
    let mut hasher = std::process::Command::new("python3")
        .args(["-c", &script])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = [0; 5];
    std::io::Read::read_exact(hasher.stdout.as_mut().unwrap(), &mut ready).unwrap();
    let path = dir.path().to_path_buf();
    let reading = tokio::spawn(async move {
        let mut poll = Poll::open(&path, "d1", None).unwrap();
        let online = poll.read(0).await.map(|read| read.value.to_string());
        let model = poll.read(2).await.map(|read| read.value.to_string());
        let alarm = poll.read(1).await.map(|read| read.value.to_string());
        (online, model, alarm)
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let camera = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    camera.connect(target).await.unwrap();
    let stranger = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    stranger.connect(target).await.unwrap();
    let notify = |kind: &str, rest: &str| {
        format!(
            "<?xml version=\"1.0\"?>\r\n<Notify>\r\n<CmdType>{kind}</CmdType>\r\n<SN>1</SN>\r\n<DeviceID>{DEVICE}</DeviceID>\r\n{rest}</Notify>\r\n"
        )
    };
    let status = |reply: &str| reply[8..11].to_string();
    // 먼저 요청을 다시 보내도 같은 값을 받아, 먼저 받은 값으로 만든 답이 통한다
    let first = exchange(&camera, &tell("REGISTER", "r1", "", "")).await;
    let again = exchange(&camera, &tell("REGISTER", "r2", "", "")).await;
    assert_eq!(
        (status(&first), header(&first, "WWW-Authenticate")),
        ("401".into(), header(&again, "WWW-Authenticate"))
    );
    let nonce = header(&first, "WWW-Authenticate")
        .split("nonce=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    // 비밀번호가 틀리면 거절한다
    let wrong =
        format!("Authorization: Digest nonce=\"{nonce}\", username=\"{DEVICE}\", realm=\"3402000000\", uri=\"sip:x\", response=\"00\"\r\n");
    assert_eq!(status(&exchange(&camera, &tell("REGISTER", "r3", &wrong, "")).await), "403");
    for kind in ["Keepalive", "Alarm"] {
        let text = tell("MESSAGE", kind, "", &notify(kind, "<AlarmPriority>4</AlarmPriority>\r\n"));
        assert_eq!(status(&exchange(&stranger, &text).await), "403", "{kind}");
    }
    std::io::Write::write_all(&mut hasher.stdin.take().unwrap(), nonce.as_bytes()).unwrap();
    let response = String::from_utf8(hasher.wait_with_output().unwrap().stdout).unwrap();
    let response = response.trim();
    let right = format!(
        "Authorization: Digest nonce=\"{nonce}\", username=\"{DEVICE}\", realm=\"3402000000\", uri=\"sip:x\", response=\"{response}\"\r\n"
    );
    assert_eq!(status(&exchange(&camera, &tell("REGISTER", "r4", &right, "")).await), "200");

    // DeviceStatus 는 받았다고만 하고, DeviceInfo 에는 답한다
    let mut buffer = vec![0; 65536];
    loop {
        let count = timeout(Duration::from_secs(8), camera.recv(&mut buffer)).await.unwrap().unwrap();
        let text = String::from_utf8(buffer[..count].to_vec()).unwrap();
        if !text.starts_with("MESSAGE") {
            continue;
        }
        camera.send(answer(&text, "200 OK", "").as_bytes()).await.unwrap();
        if text.contains("DeviceInfo") {
            let sn = text.split("<SN>").nth(1).unwrap().split('<').next().unwrap();
            let body = format!(
                "<?xml version=\"1.0\"?>\r\n<Response>\r\n<CmdType>DeviceInfo</CmdType>\r\n<SN>{sn}</SN>\r\n<DeviceID>{DEVICE}</DeviceID>\r\n<Model>IPC-1</Model>\r\n</Response>\r\n"
            );
            camera.send(tell("MESSAGE", "info", "", &body).as_bytes()).await.unwrap();
            break;
        }
    }
    let (online, model, alarm) = reading.await.unwrap();
    assert_eq!(
        online.err(),
        Some(Failure::Io("the device accepted the query but sent no answer".into()))
    );
    assert_eq!(model.as_deref(), Ok("IPC-1"));
    assert_eq!(alarm.err(), Some(Failure::Io("no alarm has arrived yet".into())));
}
