# FieldMock 1단계 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** 서로 다른 Modbus 메모리 맵을 만들고 변형해 동시에 띄우고, 읽는 쪽이 맞게 읽는지 비교하는 데스크톱 앱·CLI·MCP 서버를 만든다.

**Architecture:** 순수 로직(`core`) 위에 엔진(`engine`)을 두고, 엔진의 `call(method, params)` 하나를 앱·CLI·MCP 가 함께 쓴다. 작업 폴더 하나는 파일 잠금으로 엔진 하나만 소유하며, 나머지 프로세스는 루프백 제어 API 로 붙는다.

**Tech Stack:** Rust 2024, tokio, serde, Tauri 2, Next.js 16 정적 export, Tailwind v4, shadcn/ui, vitest.

**Spec:** `docs/superpowers/specs/2026-12-28-fieldmock-design.md`

## Global Constraints

- 파일의 주소는 항상 0부터 시작한다. 40001 은 holding 0 이다.
- 기본 주소 `127.0.0.1`, 기본 포트 5020, 리스너당 연결 256개.
- 변형 일괄 생성은 100개까지.
- 직렬화는 camelCase. 외부 리소스 없음(CSP). 새 순수 함수에는 테스트를 붙인다.
- ProtoForge 코드·이름·로고를 쓰지 않는다.

## Review Focus

1. 등록되지 않은 유닛 ID 로 접속: 응답은 없지만 로그에 이유가 남는다. (Task 2)
2. 포트가 이미 사용 중: 이유를 알리고 기기는 정지 상태로 남는다. (Task 2)
3. 맵 파일 하나가 깨짐: 나머지는 열리고 실행 중인 기기는 이전 맵으로 계속 돈다. (Task 3)
4. 기준 맵 수정: 실행 중인 변형 기기에도 반영된다. (Task 3)
5. 배율 값의 부동소수점 오차: 2201 × 0.1 은 220.1 로 보인다. (Task 1)

## Tasks

### Task 1: `crates/core`

**Files:** `model.rs`(맵·항목 타입), `codec.rs`(인코딩), `validate.rs`, `variant.rs`, `source.rs`(값 생성), `compare.rs`, `import.rs`(CSV), `address.rs`(표기 변환)

**Produces:** `Map`, `Point`, `Value`, `MapDoc::{Base, Variant}`, `encode(&Map,&Point,&Value,prev) -> Result<Vec<u16>>`, `decode(&Map,&Point,&[u16]) -> Value`, `validate(&Map) -> Vec<Issue>`, `apply(&Map,&[Op]) -> Result<Map>`, `combine(&Map,&[Vec<Op>]) -> Result<Vec<Combo>>`, `same(...)`, `differences(...)`, `guess(...)`, `import::preview(...)`

- [x] 고정 바이트: float32 12.4 = `4146 6666`. CDAB `6666 4146`, BADC `4641 6666`, DCBA `6666 4641`
- [x] 모든 타입 × 순서 왕복, 검사 규칙, 변형 조작, 조합 100개 제한, CSV 표기 4종과 CP949
- [x] `cargo test -p fieldmock-core` 통과

### Task 2: Modbus 서버·클라이언트 (`crates/engine`)

**Files:** `bank.rs`(기기의 레지스터 상태), `modbus.rs`(PDU 처리), `net.rs`(리스너), `client.rs`, `frames.rs`

**Produces:** `Bank::handle(&mut self, pdu) -> Vec<u8>`, `Client::{read, write}`, `Listener::start`

- [x] 기능 코드 01~06·15·16, 예외 01·02·03, 전부 적용 또는 전부 거부, 잘못된 프레임은 해당 연결만 종료
- [x] Review Focus 1, 2 의 테스트

### Task 3: 엔진과 세션

**Files:** `workspace.rs`(파일), `engine.rs`(상태와 `call`), `verify.rs`, `session.rs`(소유권·제어 API)

**Produces:** `Engine::call(&self, method, params, origin) -> Result<Json, String>`, `Session::open(path)`, `Session::call(...)`

- [x] 저장 시 반영, 외부 변경 감지, 저장하지 않은 편집과의 충돌, 판독 비교, 외부 결과 비교
- [x] 토큰 없는 제어 요청 거부, 같은 폴더의 두 번째 세션은 첫 번째에 붙음
- [x] Review Focus 3, 4 의 테스트

### Task 4: CLI 와 MCP (`crates/cli`)

**Files:** `lib.rs`(하위 명령), `mcp.rs`, `main.rs`

- [x] `run [--freeze]`, `validate`, `verify --reader | --readings`(불일치 시 종료 코드 1), `mcp`
- [x] pymodbus 와 공식 MCP Python 클라이언트로 외부 대조

### Task 5: 앱 (`src-tauri`, `ui`)

**Files:** Tauri 명령 `call`·`open_workspace`·`app_info`, UI 는 맵 목록과 편집·변형·실행·비교·로그 탭

- [x] 표 편집(키보드 이동, 되돌리기, 여러 행 붙여넣기), CSV 가져오기, 한국어·영어, 밝은·어두운 테마
- [x] 순수 함수 vitest, 실제 엔진에 연결한 브라우저 확인, macOS 앱 실행 확인

### Task 6: 마무리

- [x] README, CLAUDE.md, LICENSE, CI·릴리스 구성, 완료 기준(변형 8개) 확인, 독립 코드 검토
