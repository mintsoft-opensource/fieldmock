# FieldMock

**Industrial device simulator for any memory map, with 31 protocols.** Every vendor and model lays out its data differently. FieldMock lets you write a map, generate variations of it, run them all as devices, and see exactly why your collector reads one of them wrong. No hardware needed.

[한국어 안내](#한국어) · Apache-2.0 · Maintained by MintSoft

> Version 0.0.3. Developed and tried on macOS. Windows and Linux are built and tested in CI only. It has not been tried with commercial SCADA software, with real serial ports, or next to the physical devices it imitates.

![Three devices compared with one map, each with the reason it is read wrong](assets/screenshot.png)

## What it does

- **Edit maps in a table.** Bool, 8 to 64-bit integers, floats, strings and bit fields. Four byte orders (ABCD, CDAB, BADC, DCBA), scale and offset, 40001 / 0-based / 1-based / hex addresses. Overlaps and range errors show up as you type.
- **Work like in a spreadsheet.** See the registers as a sheet, copy and paste points with their type and scale, and duplicate a point or a whole map from the right-click menu.
- **Create variants in bulk.** Right-click a map, choose *Duplicate with changes*, then pick address shifts, byte orders, scales, types or areas and get every combination. A variant stores only its differences, so it follows changes to the base map.
- **Run many devices at once**, of different protocols, on one port with different unit ids or on several ports. Saving a map updates running devices without a restart.
- **Find out why values are wrong** with `fieldmock verify` or an AI. Compare a device with another map and get the reason for each point: address, area, type, byte order or scale. Modbus TCP devices are really read over the network; for the other protocols the two maps are compared. Or paste what your real collector read, and FieldMock looks for a likely cause.
- **Import Excel or CSV** (xlsx, xls, ods; CSV in UTF-8 or CP949) with a preview. It finds the table below title rows, and you can choose the sheet, the header row and the columns. **Export** a map to Excel or CSV from *Map settings*; an exported Excel file imports as the same map.
- **Simulate faults.** While a server runs, make it reply late, not reply, reply with an error or drop the connection, for all requests or a share of them, and see whether your software copes. Each protocol offers only the faults it can really produce.
- **See the traffic** next to the server and in the *Clients* tab, including requests to unit ids that no device answers.
- **Simulate collectors.** Add simulators in the *Clients* tab. Each one opens its own Modbus TCP connection and keeps reading every point at the interval you choose.
- **Let an AI do it.** *Ask AI* runs the AI CLI already on your computer (Claude Code, Codex, Gemini CLI, OpenCode and others, or one you add): attach or drop a datasheet (PDF, image, Excel, Word, zip or a folder) and have it build the map, create variants and check them. Other AI apps connect over MCP.
- **Read it from your own code.** Each Modbus TCP device shows a ready client in Python, JavaScript, Java, C#, Go, Rust, C, PHP and Ruby.
- **25 languages**, including right-to-left Arabic. All except Korean and English are machine translated; corrections are welcome in `ui/lib/locales`.
- **Use it in CI** from the command line. Maps are YAML files that belong in Git.

Not in this version: recording and replay.

## Protocols

*Full* means that a client written by someone else reads and writes the simulated device in our tests. *Partial* means that functions are missing or that we found no independent client to check with. The app shows the exact limits of each protocol when you choose it.

| | Full | Partial |
|---|---|---|
| Modbus | TCP, RTU, ASCII | |
| PLC | Siemens S7, Beckhoff ADS, Mitsubishi MC (SLMP 3E), Omron FINS, EtherNet/IP (Logix tags) | Panasonic MEWTOCOL |
| Power and metering | IEC 60870-5-104, DL/T 645-2007 | DNP3, IEC 61850 MMS, DL/T 698.45, CJ/T 188, GDW 1376.1, SL 651 |
| Buildings and IT | OPC UA, BACnet/IP, MQTT, Sparkplug B, HTTP JSON, CoAP | DDS |
| Machines | | FANUC FOCAS, MTConnect, Atlas Copco Open Protocol, Toledo scales, GB/T 28181 |
| Your own | Fixed frames over TCP or UDP, checked with our own script | |

Serial protocols also run over TCP. None of the encrypted variants (TLS, OPC UA signing, DNP3 secure authentication) are supported.

Four protocols cannot be simulated by an ordinary desktop program, and the app says why: S7comm-plus, OPC DA, EtherCAT and PROFINET IO.

## Install

Download from [Releases](https://github.com/mintsoft-opensource/fieldmock/releases). The builds are not code signed, so your system will warn you:

- **macOS:** move the app to Applications and run `xattr -dr com.apple.quarantine /Applications/FieldMock.app` once.
- **macOS 13 or newer** is required.
- **Windows:** choose *More info*, then *Run anyway*. For the command line use the standalone CLI below, because the app itself prints nothing to a terminal.
- **Standalone CLI:** download `fieldmock-cli-…` for your system and unpack it. On macOS run `xattr -d com.apple.quarantine fieldmock` once.

## Try it

Open the app and choose *Start with the example*. Six devices start on port 5020: a power meter, a temperature and humidity sensor, a solar inverter, and for energy storage a PCS, a BSS (battery) and an ESS. The last four follow the public SunSpec layout from address 40000: the inverter models 1 and 103, the PCS 701, 704 and 714, the BSS 802 and 803, the ESS 701, 704, 713 and 715. The inverter runs through a day every 10 minutes; the storage examples swing between discharging (+) and charging (-). Commands you write, such as the power setpoint, are kept but do not change the measured values. In a folder you already have, choose it under *Contents* when you make a new map. Addresses differ by manufacturer, so adjust the map to the datasheet of the inverter you use. By default only programs on your own computer can connect. *Start server* on a map's *Server* tab opens a port for it. The *Clients* tab lists every program connected to that server with its requests, and *Send commands* there connects to a Modbus TCP device as a client: choose a read or write command set on that server, and the reply appears like a chat. A point the map keeps read-only can be opened for writing there, which saves the map. A Modbus map can also be shown as a sheet, laid out by address like a spreadsheet: type in a cell to change a value, or paste a block of cells. You can open a device to the network in its settings, but most of these protocols have no login, so do that only on a network you trust.

## Serial ports and Raspberry Pi

In the server's settings choose *Modbus RTU* (or another serial protocol), set *Method* to *Serial port*, and pick the port from the list. Baud rate, data bits, parity and stop bits must match the collector. On the *Clients* tab *Send commands* and the simulator also use serial ports: choose another port of the computer that is wired to the server's port. Or stop the server and choose its own port to read the real device connected there with the same map. On the command line use `fieldmock poll plant --device ID --serial /dev/ttyUSB1`. *Send commands* and the simulator speak all 31 protocols: OPC UA without encryption and anonymously, EtherNet/IP through Logix tags, and FANUC FOCAS2, DDS, GB/T 28181 and MTConnect read-only. Open Protocol shows the last tightening result, and only its parameter set can be written. Some devices dial out: DL/T 698.45, Q/GDW 1376.1, SL 651 and GB/T 28181 cameras. For those the app opens the master station's address itself, answers logins and reports, and reads over that connection.

On a Raspberry Pi the UART on pins 8 (TX) and 10 (RX) is listed as `/dev/serial0`, and USB adapters as `/dev/ttyUSB0` or `/dev/ttyACM0`. In `sudo raspi-config`, *Interface Options*, *Serial Port*, turn the login shell off and the hardware on, then reboot. If the port cannot be opened, run `sudo usermod -aG dialout $USER` and log in again. The pins are 3.3 V, so RS-232 and RS-485 need a converter, and an RS-485 one must switch direction by itself. Linux ARM64 builds need a 64-bit system. None of this has been tried on a real Raspberry Pi yet.

## Command line and CI

```bash
fieldmock init plant                               # folder with example maps
fieldmock validate plant                           # check every map
fieldmock run plant                                # start every device, Ctrl+C to stop
fieldmock verify plant --reader power-meter        # read the devices based on this map with it
fieldmock poll plant --device power-meter-1        # connect like a collector, read and write points one by one
```

To check your own collector, hold the values still while it reads:

```bash
fieldmock run plant --freeze &
your-collector > readings.csv                      # columns: device,point,value
fieldmock verify plant --readings readings.csv
```

`verify` exits with 0 when everything matches, 1 on a difference and 2 on an error. Points your collector did not report, and points that only match by chance although the settings differ, count as differences.

## AI

*Ask AI* starts the AI CLI you choose with the FieldMock tools connected for that run, without changing its settings. What you type, the files you attach and the map contents go to that AI service under your own account. Claude Code gets the FieldMock tools only, and Codex can also read other files in its read-only sandbox. Other CLIs run over the [Agent Client Protocol](https://agentclientprotocol.com) under their own settings, so they may use other tools too; when one asks for permission, you answer in the app. A CLI that is not on the list can be added with its command.

Anything that can run a command can use the same tools without MCP:

```bash
fieldmock call                                     # every tool with its arguments
fieldmock call list_maps --workspace plant
fieldmock call read_points '{"id":"power-meter-1"}'  # the folder open in the app
```

### MCP

The app shows the steps for Claude Code, Claude Desktop, Codex, Cursor, VS Code and Gemini CLI under *Connect other AI apps*, with the exact path on your computer. With the standalone CLI:

```bash
claude mcp add fieldmock -- /path/to/fieldmock mcp --workspace /path/to/plant
codex mcp add fieldmock -- /path/to/fieldmock mcp --workspace /path/to/plant
```

Without `--workspace` it controls the folder open in the app. AI clients cannot delete maps or devices.

## Map files

```yaml
schema: 1
id: acme-pm100
name: ACME power meter PM100
description: From the PM100 manual, page 42   # your notes
created: 2027-01-02T09:00:00Z                # written by FieldMock
notation: modicon      # how addresses are displayed
unmapped: error        # or zero
order: ABCD
points:
  - name: voltage
    area: holding
    address: 0         # always counted from 0, so 40001 is 0
    type: uint16
    scale: 0.1
    unit: V
    access: r
    source: { kind: sine, min: 218, max: 222, periodSec: 60 }
```

Maps for other protocols name their address system with `family` and write addresses as the protocol does:

```yaml
family: mc
points:
  - { name: speed, at: D100, type: int32 }
  - { name: running, at: M10, type: bool }
```

A variant is a second file: `base: acme-pm100` with `ops: [{ op: shift, by: 1 }]`.

## Development

Rust 1.92 or newer, Node 22, and the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/).

```bash
npm ci && npm --prefix ui ci
npm --prefix ui run build      # needed once before building the Rust app
npm run dev
cargo test --workspace && npm --prefix ui test
tests/interop/run.sh target/debug/fieldmock   # independent clients, needs uv
```

## 한국어

제조사·모델마다 다른 메모리 맵을 만들고, 주소·바이트 순서·배율을 바꾼 복제본을 한꺼번에 만들어 실제 기기처럼 띄우는 데스크톱 앱입니다. 수집 프로그램이 값을 잘못 읽으면 `fieldmock verify` 나 AI 로 항목마다 원인(주소, 영역, 타입, 순서, 배율)을 찾을 수 있습니다. Modbus, S7, MC, FINS, EtherNet/IP, OPC UA, IEC 104, BACnet, MQTT 등 31개 프로토콜로 띄울 수 있습니다(위 표 참고). 화면은 25개 언어를 지원하며, 한국어와 영어 외에는 기계 번역입니다. **AI에게 맡기기**를 누르면 이 컴퓨터에 설치된 AI CLI(Claude Code, Codex, Gemini CLI, OpenCode 등, 목록에 없으면 직접 등록)를 불러 맵과 기기를 만들게 할 수 있습니다. 규격서(PDF, 이미지, 엑셀, 워드, zip, 폴더)는 창에 끌어다 놓으면 첨부되고, zip 은 앱이 풀어서 넘깁니다.

1. [Releases](https://github.com/mintsoft-opensource/fieldmock/releases)에서 내려받습니다. 코드 서명이 없어 macOS 에서는 앱을 응용 프로그램 폴더로 옮긴 뒤 `xattr -dr com.apple.quarantine /Applications/FieldMock.app` 을 한 번 실행해야 합니다.
2. 앱에서 **예시로 시작**을 누르면 5020 포트에서 서버 여섯 대(전력량계, 온습도 센서, 태양광 인버터, PCS, BSS(배터리), ESS)가 실행됩니다. 뒤의 네 대는 공개 표준 SunSpec 배치를 따릅니다. 인버터는 10분을 하루로 보고 발전하고, 저장 장치는 10분마다 방전(+)과 충전(-)을 오갑니다. 출력 지령 같은 쓰기는 받아서 보관하지만 측정값을 바꾸지는 않습니다. 이미 쓰는 폴더에는 **새 맵**의 **내용**에서 골라 추가합니다. 주소는 제조사마다 다르므로 쓰는 인버터의 규격서에 맞춰 고치세요.
3. **복제하기**를 누르면 맵이 그대로 복제됩니다. 맵 목록에서 오른쪽 클릭해 **바꿔서 복제**를 고르면 주소나 순서를 바꾼 복제본을 한꺼번에 만듭니다. 시트에서는 칸을 복사해 붙여넣을 수 있습니다.
4. 규격서의 표가 엑셀이나 CSV 라면 맵 목록 위의 **파일에서 가져오기**로 읽습니다. 제목 줄 아래의 표를 알아서 찾고 시트·행·열은 바꿀 수 있습니다. **맵 설정**의 **내보내기**로 만든 엑셀 파일은 다시 가져오면 같은 맵이 됩니다.
5. 서버 화면의 **장애**로 늦은 응답, 응답 없음, 오류 응답, 연결 끊기를 재현해 수집 프로그램이 견디는지 봅니다. 프로토콜마다 낼 수 있는 것만 나오고, 서버를 멈추면 사라집니다.

직렬 포트로 띄우려면 서버 화면의 **설정**에서 프로토콜을 Modbus RTU 로, 방식을 직렬 포트로 바꾸고 목록에서 포트를 고릅니다. 라즈베리 파이의 GPIO 시리얼(8번 TX, 10번 RX 핀)은 `/dev/serial0` 으로 나옵니다. 먼저 `sudo raspi-config` 의 Interface Options, Serial Port 에서 로그인 셸은 끄고 하드웨어는 켠 뒤 재부팅하세요. 핀은 3.3V 라서 RS-232·RS-485 에는 변환기가 필요합니다. 클라이언트 화면의 명령 보내기와 시뮬레이터도 직렬 포트로 접속합니다. 서버의 포트와 케이블로 이어진 다른 포트를 고르거나, 서버를 정지하고 그 포트를 골라 연결된 실제 기기를 같은 맵으로 읽습니다. 명령 보내기와 시뮬레이터는 31개 프로토콜 모두에서 됩니다. OPC UA 는 암호화 없이 익명으로, EtherNet/IP 는 Logix 태그로 접속하고, FANUC FOCAS2·DDS·GB/T 28181·MTConnect 는 읽기만 됩니다. Open Protocol 은 마지막 조임 결과를 보이고 파라미터 세트만 쓸 수 있습니다. 기기가 먼저 접속하는 DL/T 698.45, Q/GDW 1376.1, SL 651, GB/T 28181 은 앱이 그 주소를 열어 로그인과 보고에 답하며 읽습니다. 실제 라즈베리 파이에서는 아직 확인하지 않았습니다.

macOS 에서 개발하고 확인했습니다. Windows 와 Linux 는 CI 에서 빌드와 테스트만 했고, 상용 SCADA 나 실제 직렬 포트로는 아직 확인하지 않았습니다.

## License

[Apache-2.0](LICENSE). Parts by others: [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), with the licence texts in [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt)
