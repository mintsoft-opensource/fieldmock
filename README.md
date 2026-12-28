# FieldMock

**Modbus TCP device simulator for any memory map.** Every vendor and model lays out its registers differently. FieldMock lets you write a map, generate variations of it, run them all as devices, and see exactly why your collector reads one of them wrong. No hardware needed.

[한국어 안내](#한국어) · Apache-2.0 · Maintained by MintSoft

> Version 0.0.1. Developed and tried on macOS. Windows and Linux are built and tested in CI only. It has not been tried against physical devices or commercial SCADA software.

![Twelve devices compared with one map, each with the reason it is read wrong](assets/screenshot.png)

## What it does

- **Edit maps in a table.** Bool, 8 to 64-bit integers, floats, strings and bit fields. Four byte orders (ABCD, CDAB, BADC, DCBA), scale and offset, 40001 / 0-based / 1-based / hex addresses. Overlaps and range errors show up as you type.
- **Create variants in bulk.** Pick address shifts, byte orders, scales, types or areas and get every combination. A variant stores only its differences, so it follows changes to the base map.
- **Run many devices at once** on one port with different unit ids, or on several ports. Saving a map updates running devices without a restart.
- **Find out why values are wrong.** Read a device with another map and get the reason for each point: address, area, type, byte order or scale. Or paste what your real collector read, and FieldMock looks for a likely cause.
- **Import CSV** (UTF-8 or CP949) with a preview.
- **See the traffic**, including requests to unit ids that no device answers.
- **Let an AI do it (MCP).** Hand a datasheet to your AI client and have it build the map, create variants and check them.
- **Use it in CI** from the command line. Maps are YAML files that belong in Git.

Not in this version: Modbus RTU, Excel files, fault injection, recording, and protocols other than Modbus TCP.

## Install

Download from [Releases](https://github.com/mintsoft-opensource/fieldmock/releases). The builds are not code signed, so your system will warn you:

- **macOS:** move the app to Applications and run `xattr -dr com.apple.quarantine /Applications/FieldMock.app` once.
- **macOS 13 or newer** is required.
- **Windows:** choose *More info*, then *Run anyway*. For the command line use the standalone CLI below, because the app itself prints nothing to a terminal.
- **Standalone CLI:** download `fieldmock-cli-…` for your system and unpack it. On macOS run `xattr -d com.apple.quarantine fieldmock` once.

## Try it

Open the app and choose *Start with the example*. Two devices start on port 5020. By default only programs on your own computer can connect. You can open a device to the network in its settings, but Modbus has no login, so do that only on a network you trust.

## Command line and CI

```bash
fieldmock init plant                               # folder with example maps
fieldmock validate plant                           # check every map
fieldmock run plant                                # start every device, Ctrl+C to stop
fieldmock verify plant --reader power-meter        # read the devices based on this map with it
```

To check your own collector, hold the values still while it reads:

```bash
fieldmock run plant --freeze &
your-collector > readings.csv                      # columns: device,point,value
fieldmock verify plant --readings readings.csv
```

`verify` exits with 0 when everything matches, 1 on a difference and 2 on an error. Points your collector did not report, and points that only match by chance although the settings differ, count as differences.

## MCP

The app shows the exact settings for your computer under *Connect AI (MCP)*. With the standalone CLI:

```bash
claude mcp add fieldmock -- /path/to/fieldmock mcp --workspace /path/to/plant
```

Without `--workspace` it controls the folder open in the app. AI clients cannot delete maps or devices.

## Map files

```yaml
schema: 1
id: acme-pm100
name: ACME power meter PM100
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

A variant is a second file: `base: acme-pm100` with `ops: [{ op: shift, by: 1 }]`.

## Development

Rust 1.92 or newer, Node 22, and the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/).

```bash
npm ci && npm --prefix ui ci
npm --prefix ui run build      # needed once before building the Rust app
npm run dev
cargo test --workspace && npm --prefix ui test
```

## 한국어

제조사·모델마다 다른 Modbus 메모리 맵을 만들고, 주소·바이트 순서·배율을 바꾼 변형을 한꺼번에 만들어 실제 기기처럼 띄우는 데스크톱 앱입니다. 수집 프로그램이 값을 잘못 읽으면 항목마다 원인(주소, 영역, 타입, 순서, 배율)을 보여줍니다. 화면은 한국어와 영어를 지원합니다.

1. [Releases](https://github.com/mintsoft-opensource/fieldmock/releases)에서 내려받습니다. 코드 서명이 없어 macOS 에서는 앱을 응용 프로그램 폴더로 옮긴 뒤 `xattr -dr com.apple.quarantine /Applications/FieldMock.app` 을 한 번 실행해야 합니다.
2. 앱에서 **예시로 시작**을 누르면 5020 포트에서 기기 두 대가 실행됩니다.
3. **변형** 탭에서 바꿀 값을 고르고 만든 뒤, **비교** 탭에서 어느 변형이 왜 다르게 읽히는지 확인합니다.

macOS 에서 개발하고 확인했습니다. Windows 와 Linux 는 CI 에서 빌드와 테스트만 했고, 실제 기기나 상용 SCADA 와는 아직 확인하지 않았습니다.

## License

[Apache-2.0](LICENSE)
