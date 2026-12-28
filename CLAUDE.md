# FieldMock

메모리 맵을 만들고 변형해 Modbus TCP 기기로 띄우는 데스크톱 앱. 사용자용 설명은 `README.md`, 설계는 `docs/superpowers/specs/`, 이 파일은 개발 규칙과 함정만 둔다.

## 구조
| 경로 | 역할 |
|---|---|
| `crates/core` | 맵 모델, 인코딩, 검사, 변형, 비교, 값 생성, CSV. 입출력 없음 |
| `crates/engine` | Modbus TCP 서버·클라이언트, 작업 폴더, 기기 실행, 프레임 로그, 세션(폴더 소유·제어 API) |
| `crates/cli` | `fieldmock` 명령과 MCP 서버(stdio) |
| `src-tauri` | Tauri 셸. 실행 파일 하나가 앱과 CLI 를 겸한다(`mcp` 등 인자로 구분) |
| `ui` | Next.js 정적 export + Tailwind v4 + shadcn/ui(base-ui 기반, `asChild` 대신 `render`) |

- 앱·CLI·MCP 는 모두 `Engine::call(method, params, origin)` 하나로 들어온다. 기능은 여기에만 더한다.
- 폴더 하나는 엔진 하나만 가진다. 이미 열린 폴더를 열면 `127.0.0.1` 제어 API 로 붙는다. 잠금과 토큰은 `~/.fieldmock` (`FIELDMOCK_HOME` 으로 바꾼다)에 있다.
- 주소는 어디서나 0부터 시작한다. 40001 같은 표기는 화면과 CSV 에서만 바꾼다.
- Rust 구조체는 camelCase 로 직렬화된다. 바꾸면 `ui/lib/types.ts` 도 바꾼다.
- 엔진 오류는 영어다. 새 오류를 더하면 `ui/lib/messages.ts` 에 한국어를 더한다.

## 명령
```bash
npm --prefix ui run build                # src-tauri 를 컴파일하기 전에 필요
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
npm --prefix ui run typecheck && npm --prefix ui test
npm run dev                              # Next dev :3459 + Tauri
```

## 규칙
- Rust 는 rustfmt(max_width 140), TS 는 2칸. 불필요한 주석은 쓰지 않는다.
- 삭제는 앱에서만 된다(`Origin::App`). MCP·CLI 에 열지 않는다.
- 기기는 기본으로 `127.0.0.1` 에만 연다.
- ProtoForge 의 코드·이름·로고를 쓰지 않는다. 코드를 옮기게 되면 `THIRD_PARTY_NOTICES` 를 만든다.
- 버전은 `Cargo.toml`, `src-tauri/tauri.conf.json`, `package.json`, `ui/package.json` 과 lockfile 을 같이 올린다.
- 공개 저장소다. 내부 주소, 토큰, 실제 현장 데이터를 커밋이나 스크린샷에 넣지 않는다.
