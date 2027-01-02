# FieldMock

메모리 맵을 만들고 변형해 산업용 프로토콜 31종의 기기로 띄우는 데스크톱 앱. 사용자용 설명은 `README.md`, 설계는 `docs/superpowers/specs/`, 이 파일은 개발 규칙과 함정만 둔다.

## 구조
| 경로 | 역할 |
|---|---|
| `crates/core` | 맵 모델, 인코딩, 검사, 변형, 비교, 값 생성, CSV. 입출력 없음 |
| `crates/engine` | 프로토콜(`src/protocol/<id>`), 비교용 Modbus 클라이언트, 작업 폴더, 기기 실행, 프레임 로그, 세션(폴더 소유·제어 API) |
| `crates/cli` | `fieldmock` 명령과 MCP 서버(stdio) |
| `src-tauri` | Tauri 셸. 실행 파일 하나가 앱과 CLI 를 겸한다(`mcp` 등 인자로 구분) |
| `ui` | Next.js 정적 export + Tailwind v4 + shadcn/ui(base-ui 기반, `asChild` 대신 `render`) |

- 앱·CLI·MCP 는 모두 `Engine::call(method, params, origin)` 하나로 들어온다. 기능은 여기에만 더한다.
- 폴더 하나는 엔진 하나만 가진다. 이미 열린 폴더를 열면 `127.0.0.1` 제어 API 로 붙는다. 잠금과 토큰은 `~/.fieldmock` (`FIELDMOCK_HOME` 으로 바꾼다)에 있다.
- 주소는 어디서나 0부터 시작한다. 40001 같은 표기는 화면과 CSV 에서만 바꾼다.
- Rust 구조체는 camelCase 로 직렬화된다. 바꾸면 `ui/lib/types.ts` 도 바꾼다.
- 프로토콜은 `Protocol` trait 하나를 구현하고 `registry.rs` 에 등록한다. 설정 칸은 `Meta` 의 `fields` 로만 정하고 화면을 따로 만들지 않는다. 한국어 이름과 설명, 분류, 찾기용 다른 이름은 `ui/lib/protocol-text.ts` 에 더한다.
- `support` 는 다른 사람이 만든 클라이언트로 읽기와 쓰기를 확인했을 때만 `Full` 이다. 확인 스크립트는 `tests/interop/` 에 두고 `run.sh` 에 더한다. 만들 수 없는 프로토콜은 `NotFeasible` 과 이유를 남긴다.
- 맵의 `family` 는 주소 체계다. Modbus 만 `area`·`address` 를 쓰고 나머지는 글자 주소 `at` 을 쓴다.
- 비교(`verify`)는 앱 화면에는 없고 CLI 와 MCP 에만 있다. `modbus-tcp` 만 실제로 통신한다. 나머지는 두 맵을 비교한 것이므로 통신한 것처럼 말하지 않는다.
- 클라이언트 화면의 “명령 보내기”는 `ui/components/Chat.tsx` 와 `src-tauri/src/chat.rs` 다. `crates/engine/src/poll.rs` 의 클라이언트가 기기의 포트로 실제 접속해, 서버의 맵에 있는 항목만 하나씩 읽고 쓰며(쓰기는 `access` 가 `rw` 인 항목만, Modbus 는 코일·홀딩 레지스터만) 접속 주소와 오간 바이트를 보인다. 읽기 전용 항목은 그 자리에서 허용할 수 있고, 허용하면 맵 파일의 `access` 만 바꿔 저장한다. 되는 프로토콜은 `poll::TALKS` 의 `modbus-tcp`, `modbus-rtu`·`modbus-ascii`(직렬 포트, TCP), `s7`, `mc`(TCP·UDP, 바이너리·ASCII), `fins`(TCP·UDP), `mewtocol`(직렬 포트, TCP), `ads`, `enip`, `opcua`, `bacnet`, `iec104`, `mqtt`, `http`, `coap`, `dnp3`(TCP, 직렬 포트), `dlt645`·`cjt188`(직렬 포트, TCP), `iec61850`, `mtconnect`, `custom-tcp`, `custom-udp`, `toledo`(직렬 포트, TCP), `dlt698`(직렬 포트, TCP, 기기가 접속), `gdw1376`(TCP, 기기가 접속), `sl651`(기기가 접속), `sparkplug`, `focas`, `open-protocol`, `dds`, `gb28181`(기기가 접속, SIP UDP·TCP)로, 서버로 띄울 수 있는 31종 전부다. 새 프로토콜을 더하면 여기에도 더한다. MC 는 `protocol/mc/client.rs`, FINS·MEWTOCOL·ADS·EtherNet/IP 는 각 폴더의 `client.rs`, S7 의 요청과 응답은 `protocol/s7/client.rs` 이고 `tests/interop/s7_client.py` 가 Snap7 서버로, Modbus ASCII 는 `modbus_ascii_client.py` 가 pymodbus 서버로, ADS 와 EtherNet/IP 는 `ads_client.py`(pyads)·`enip_client.py`(cpppo), `opcua_client.py`(asyncua), `bacnet_client.py`(bacpypes3), `iec104_client.py`(c104), `mqtt_client.py`(amqtt), `http_client.py`(파이썬 표준 서버), `coap_client.py`(aiocoap), `dnp3_client.py`(dnp3py), `dlt645_client.py`(dlt645)가 확인한다. `iec61850_client.py` 는 libiec61850 의 예제 서버로 확인하는데, 맥용 패키지가 없어 `LIBIEC61850_SERVERS` 로 빌드한 폴더를 알려 줄 때만 돈다. 요청 없이 프레임이 오는 것(`toledo`, 사용자 정의 프레임의 push)은 `crates/engine/src/feed.rs` 가 가장 새 프레임을 고르고, 사용자 정의 프레임은 한 항목을 쓸 때도 프레임을 통째로 보내고, 기기가 돌려준 값이 같아야 성공이다(`custom_client.py` 가 소켓 서버로 확인). 기기가 주국으로 먼저 접속하는 프로토콜(`dlt698`·`gdw1376`·`sl651`)은 `crates/engine/src/master.rs` 가 그 주소를 열어 기다리고, 로그인·심박·보고에 뒤에서 답하며 접속을 지킨다. 같은 주소로 온 다른 기기의 접속은 버리지 않고 두었다가 그 기기를 읽을 때 쓴다. 요청과 응답은 각 폴더의 `client.rs` 이고, DL/T 698 은 계량기가 거절하면 CONNECT 를 맺고 다시 묻는다(`dlt698_client.py`). GDW 1376.1 과 SL 651 은 확인할 외부 서버가 없어 공개된 예제 프레임과 우리 서버로만 확인했다. CJ/T 188 은 확인할 외부 서버가 없어 우리 서버와 공개된 예제 프레임으로만 확인했다. IEC 104 는 접속을 지키는 태스크(`iec104/client.rs` 의 `keep`)가 따로 돌고, 명령 항목(`C_…`)은 쓰기만 된다(`Poll::readable`). MQTT(`mqtt/reader.rs`)는 토픽을 잠깐 구독해 읽고 `<토픽>/set` 으로 쓰며, 기기가 같은 값을 그 토픽으로 알려 와야 성공이다. OPC UA 는 보안 정책 None 과 익명으로만 접속하고, 세션을 남기지 않게 닫는다(`Client::close`, 버릴 때도 닫는다). ADS, EtherNet/IP, OPC UA, BACnet, IEC 104, MQTT, HTTP, CoAP, DNP3, DL/T 645, CJ/T 188, IEC 61850 은 주소가 아니라 이름으로 읽고 쓴다(`Client::read_tag`). 직렬 포트는 한 번만 열 수 있어 클라이언트들이 `client.rs` 의 `PORTS` 로 연결을 나눠 쓴다. 터미널에서는 `fieldmock poll` 이 같은 클라이언트를 `read 이름`·`write 이름 값` 으로 쓴다.
- Sparkplug 클라이언트는 BIRTH·DATA 를 구독하고 값이 없으면 Rebirth 를 시키며, 쓰기는 노드가 그 값을 알려 와야 성공이다(`sparkplug_client.py`, pysparkplug). DDS 는 `rustdds` 참가자를 전용 스레드가 가지고 마지막 값을 읽기만 한다(`dds_client.py`, Cyclone DDS). FOCAS 도 읽기만 된다. Open Protocol 은 마지막 조임 결과(MID 0061)를 보이고 파라미터 세트(`0061.06`)만 쓴다. GB/T 28181 클라이언트는 플랫폼이 되어 등록(다이제스트 인증)을 받고 묻는다. 소켓은 주소마다 하나를 나눠 쓰고, 경보는 기기가 알려 와야 값이 있다. 이 셋은 확인할 외부 서버가 없어 우리 서버로만 확인했다. 소켓을 태스크가 가지는 클라이언트는 `chunks.rs` 로 묶음을 주고받는다.
- Modbus 맵은 목록과 시트(`ui/components/Sheet.tsx`, 계산은 `ui/lib/sheet.ts`) 두 가지로 본다. 두 보기 모두 항목을 복사·붙여넣기·복제하며(⌘C·⌘V 나 오른쪽 클릭 메뉴), 앱 안에서 복사한 것은 타입과 배율까지 붙는다(`ui/lib/clip.ts`). 항목 수정은 창이 아니라 두 보기의 오른쪽에 나란히 놓이는 상세 칸(`Inspector.tsx`) 하나에서만 한다. 표를 덮지 않게 그리드로 나누고(목록이 좁으면 상세에 있는 열을 숨긴다), 상세 칸에는 항목의 모든 설정이 있고 고치면 바로 맵에 반영되며, 연 상태를 기억한다. 시트의 오른쪽 클릭 메뉴에는 값 수정·항목 수정(빈 칸은 값 입력·항목 추가)도 있고, 항목 수정과 추가는 상세 칸을 열어 이름 칸에 초점을 둔다. 검색 칸 하나를 두 보기가 함께 쓰며(⌘F, 찾기는 `ui/lib/find.ts`) 목록은 맞는 행만 남기고 시트는 나머지를 흐리게 한다. 시트에서 고친 값은 서버가 켜져 있으면 기기에 고정하고, 꺼져 있으면 맵의 고정값이 된다.
- 화면은 고른 맵을 중심으로 맵·서버(`Devices.tsx`, 코드에서는 device)·클라이언트(`Clients.tsx`) 세 가지이고, 서버 화면은 왼쪽이 상태와 현재값, 오른쪽이 요청 로그(`Log.tsx`)이고 너비는 2:3 이다. 맵·서버·클라이언트 탭은 맵 이름 줄 오른쪽, “맵 설정” 옆에 있고, 서버 이름·주소·유닛 ID 는 그 왼쪽에만 보인다(좁으면 아랫줄). 전체 통신은 서버 화면의 요청 로그에만 있고, 클라이언트 화면은 고른 클라이언트의 것만 같은 기록에서 보인다. 시뮬레이터(`Simulator.tsx`)는 `chat_open`·`chat_send` 로 실제 접속해 모든 항목을 간격마다 읽는 클라이언트이고(되는 프로토콜은 명령 보내기와 같다), 앱을 끄면 사라진다. 서버를 켜고 끄는 버튼은 서버 화면에만 있고 맵 이름 줄에는 두지 않는다(서버가 없는 맵은 서버·클라이언트 화면에 `StartServer.tsx` 가 나온다). 화면에서는 맵 하나에 서버 하나를 쓰고, 파일에 여러 대가 적혀 있을 때만 고르는 칸이 나온다. 클라이언트 목록은 엔진의 `get_clients` 가 열린 접속(`transport.rs`)과 받은 요청(`frames.rs`)으로 만든다. “복제하기”는 누르면 바로 따로 고치는 새 맵을 만든다. 맵 목록의 오른쪽 클릭 메뉴에 있는 “바꿔서 복제”(`Variants.tsx`)는 기준 맵을 따라가는 변형(`Variant`)을 만든다.
- AI CLI 는 정해 둔 것만 쓰지 않는다. 아는 CLI 는 `src-tauri/src/clis.rs` 의 `KNOWN` 에서 찾고, 목록에 없는 것은 사용자가 이름과 ACP 명령으로 등록한다(`~/.fieldmock/clis.json`). “AI에게 맡기기”는 `claude`·`codex` 를 바로 부르고(`ai.rs`), 나머지는 Agent Client Protocol 로 대화한다(`acp.rs`). CLI 는 `family.rs` 로 띄워 멈추거나 앱을 끌 때 자손까지 함께 끝낸다. 첨부는 `attach.rs` 가 `~/.fieldmock/ai` 에 풀어 둔다. AI 의 읽기 도구는 글·그림·PDF 만 열어서 zip 은 풀고 엑셀은 CSV, 워드와 hwpx 는 글로 바꾼다(한도 2000개, 300MB). 창 어디에나 파일을 끌어다 놓으면 첨부된다(`watchDrops`). CLI 가 묻는 허락과 로그인은 화면에서 사용자가 정한다. CLI 의 설정 파일은 고치지 않고 실행할 때만 MCP 설정을 넘긴다. `fieldmock call` 은 같은 도구를 MCP 없이 부르는 명령이다.
- 요청 로그는 새 요청이 아래에 붙고 맨 아래를 보고 있으면 따라 내려간다. 왼쪽 맵 목록은 맨 아래 버튼으로 접고 펴며 접은 상태를 기억한다. 접으면 폴더·가져오기·새 맵과 맵(이름 앞 두 글자)이 아이콘으로 남는다.
- 예시 맵은 `crates/engine/sample/` 에 있고 “예시로 시작”, `fieldmock init`, “새 맵”의 내용(`sample_maps`)이 함께 쓴다. 태양광 인버터는 SunSpec 모델 1·103 배치이며 `tests/interop/sunspec.py` 가, PCS(701·704·714)·BSS(802·803)·ESS(701·704·713·715)는 `sunspec_storage.py` 가 pysunspec2 로 확인한다. 부호는 방전이 +, 충전이 - 이고, 쓴 지령이 측정값을 바꾸지는 않는다.
- 장애 재현은 `crates/engine/src/fault.rs` 다. `set_fault` 로 켜고 메모리에만 있으며 기기를 멈추면 사라진다. 프로토콜마다 되는 종류는 `Meta::faults` 에 적고, 핸들러가 `Record.act` 대로 늦추거나 버리거나 끊는다. 쓰기를 거절하거나 끊으면 값이 바뀌지 않고, 응답 없음이면 값은 바뀌고 답만 사라진다. 한 선을 여러 기기가 나눠 쓰는 프로토콜은 늦은 답을 `Later` 에 두어 다른 기기를 막지 않는다. 새 프로토콜을 더하면 `tests/faults.rs` 와 여기에 더한다. 화면은 서버 화면의 “장애” 단추(`FaultButton.tsx`) 하나다.
- 가져오기와 내보내기는 엔진의 `import_file`·`export_map`(파일 내용은 Base64)이다. 엑셀 읽기와 쓰기는 `crates/engine/src/book.rs`, 표와 맵 사이는 `crates/core/src/import.rs`(읽기)·`sheet.rs`(내보낼 표, 둘이 서로 되돌아와야 한다)다. 맵에 칸을 더하면 `sheet.rs` 에도 더한다. 가져오기 창이 열려 있을 때 끌어다 놓은 파일은 그 창이 받고, 아니면 AI 첨부가 된다.
- 직렬 포트 목록은 `list_serial_ports`(`crates/engine/src/serial.rs`)가 준다. 리눅스는 libudev 없이 sysfs 로 찾고, 라즈베리 파이의 GPIO 포트는 `/dev/serial0` 으로 보인다. ARM64 리눅스 빌드는 `release.yml` 에서만 만든다.
- PR 마다 `package.yml` 이 배포용 설치 파일을 만들어 설치하고 `tests/installed.py` 로 앱을 써 본다(리눅스는 WebDriver, 윈도우는 실제 마우스와 키보드, 맥은 열어서 값을 읽기만). 홈 폴더에 쓰므로 `~/.fieldmock` 이 있는 컴퓨터에서는 돌지 않는다. 화면은 실행 결과의 `screens-*` 에 남는다.
- 도움말은 사이드 메뉴의 “도움말”(`HelpDialog.tsx`) 하나에 모은다. 화면 맨 아래에 늘 보이는 안내는 두지 않고, 저장이나 오류 같은 알림은 필요할 때만 떠오른다. 기능이나 단축키를 바꾸면 도움말도 고친다. 그림은 `ui/public/help/` 에 있다. 화면은 `scripts/help.py` 가 실제 엔진과 예시 맵으로 한국어·영어, 밝은·어두운 테마를 모두 다시 찍고(화면을 바꾸면 돌린다. 다른 언어에서는 영어 화면이 나온다), 글자 없는 그림 `flow`·`network`·`ai` 는 Codex 로 만들었다.
- 설정은 `SettingsDialog.tsx` 하나이고 이 컴퓨터의 `localStorage` 에만 남는다(`ui/lib/settings.ts`, 언어·테마·화면 크기는 `preferences.tsx`). 서버 자동 실행은 켜 둔 서버를 폴더별로 기억했다가 폴더를 열 때 실행하며 기본은 꺼짐이다. 왼쪽 목록이 있는 창은 `common.tsx` 의 `Pages` 를 쓴다. 맵의 문제는 누르면 상세 칸이 열리고 고칠 칸(`data-fix`, 문제별 칸은 `messages.ts` 의 `FIXES`)에 초점이 간다. 음수 여백으로 스크롤 영역을 넓히면 맥의 WebKit 에서만 가로 스크롤이 생기므로 쓰지 않는다. 폴더와 링크는 `show` 명령이 정해 둔 것만 연다.
- 앱 안에 터미널은 없다. CLI 로그인은 사용자가 자기 터미널에서 한다.
- 기본 테마는 어두운 화면이다. 바탕(`chrome`) 위에 패널(`panel`)을 `gap-3` 으로 띄우고, 패널 안의 묶음은 `inset-box` 로 나눈다. 메뉴·탭·세그먼트에서 고른 것은 `chosen`, 표에서 고른 행은 `picked` 다. 파랑(`primary`)은 고른 것·주 동작·초점·추이선에만, 초록·노랑·빨강은 실행 중·주의·오류에만 쓰고(서버가 정지된 것도 빨간 원 `StateDot`) 아이콘이나 문구를 함께 둔다.
- 글꼴은 Pretendard 하나이고 숫자는 `digits`(고정폭 숫자)로 맞춘다. 코드와 원시 바이트만 `font-mono` 다. 본문 13px, 열 이름은 `caption`, 버튼과 입력은 36px, 도구는 32px, 표 행 높이는 `Editor.tsx` 의 `ROW`(36)다. 정렬 기준은 하나다: 제목·도구 줄·패널은 본문 왼쪽 끝(`px-4`)에서, 패널 안의 글자는 패널에서 16px 안쪽에서 시작하고, 패널 머리는 48px(표 옆은 표 머리와 같은 높이)로 옆 패널과 맞춘다. 맵 화면의 목록·시트 전환과 편집 도구는 맵 이름 줄 아래 한 줄에 둔다. 왼쪽은 보기 전환과 검색, 오른쪽은 추가·삭제·정렬(아이콘), 되돌리기·다시 실행, 저장, 상세 순서다. 맵 이름·설명 메모·만든 때와 고친 때·표기·순서와 복제·삭제는 “맵 설정” 창(`MapSettings.tsx`)에 모은다. 메모(`description`)와 만든 때(`created`)는 맵 파일에 있고, 만든 때는 엔진의 `save_map` 만 적는다. 고친 때는 파일의 수정 시각이다. 다른 맵을 고르면 다 읽은 뒤에 화면을 한 번에 바꾼다(`App.tsx` 의 `picked`). macOS 는 제목 표시줄이 없어 `mac:` 으로 창 버튼 자리를 비운다.
- 화면 언어는 25개다. 문구는 `t('한국어', 'English', [값])` 으로 쓰고 값은 `{0}` 으로 넣는다. 영어 문구가 번역 열쇠라서, 문구를 더하거나 고치면 `ui/lib/locales/*.json` 23개를 모두 고친다. `ui/lib/i18n.test.ts` 가 빠진 번역을 찾는다. 터미널 문구는 `crates/cli/src/poll.json` 에 있다.
- `ui/lib/examples.ts` 의 코드 예제는 실제로 실행해 본 것만 둔다.
- 엔진 오류는 영어다. 새 오류를 더하면 `ui/lib/messages.ts` 에 한국어를 더한다.

## 명령
```bash
npm --prefix ui run build                # src-tauri 를 컴파일하기 전에 필요
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
tests/interop/run.sh target/debug/fieldmock   # 외부 클라이언트로 확인. uv 필요
npm --prefix ui run typecheck && npm --prefix ui test
npm run dev                              # Next dev :3459 + Tauri
```

## 규칙
- Rust 는 rustfmt(max_width 140), TS 는 2칸. 불필요한 주석은 쓰지 않는다.
- 삭제는 앱에서만 된다(`Origin::App`). MCP·CLI 에 열지 않는다.
- 기기는 기본으로 `127.0.0.1` 에만 연다. 네트워크, 직렬 포트, 다른 컴퓨터에 붙는 기기는 앱에서만 저장할 수 있다.
- ProtoForge 의 코드·이름·로고를 쓰지 않는다. 코드를 옮기거나 MPL 의존성을 더하면 `THIRD_PARTY_NOTICES.md` 에 적는다. 의존성이 바뀌면 `python3 scripts/licenses.py` 로 `THIRD_PARTY_LICENSES.txt`(앱과 CLI 묶음에 함께 들어가는 라이선스 전문)를 다시 만든다.
- 버전은 `Cargo.toml`, `src-tauri/tauri.conf.json`, `package.json`, `ui/package.json` 과 lockfile 을 같이 올린다.
- 공개 저장소다. 내부 주소, 토큰, 실제 현장 데이터를 커밋이나 스크린샷에 넣지 않는다.
