import { type Language, lookup } from './i18n';
import type { Issue } from './types';

export const ISSUES: Record<string, string> = {
  id: 'ID 는 영문 소문자, 숫자, -, _ 로 1~64자여야 합니다',
  order: '32·64비트는 ABCD 계열, 16비트와 문자열은 AB·BA 순서만 쓸 수 있습니다',
  nameEmpty: '이름이 비어 있습니다',
  nameDuplicate: '이름이 겹칩니다',
  bitArea: '코일과 접점 입력에는 bool 만 쓸 수 있습니다',
  addressRange: '주소 65535 를 넘습니다',
  scale: '배율은 0 이 아닌 숫자여야 합니다',
  scaleType: '배율과 오프셋은 숫자 항목에만 쓸 수 있습니다',
  length: '문자열 길이는 1~250바이트여야 합니다',
  bitsType: '비트 항목은 배율이 없는 uint16 에만 쓸 수 있습니다',
  bitsRange: '비트 항목이 16비트를 넘습니다',
  bitsOverlap: '비트 항목이 겹치거나 이름이 같습니다',
  source: '값 생성 설정에서 최소는 최대 이하, 주기와 변화량은 0보다 커야 합니다',
  sourceRange: '만들 값이 이 타입의 범위를 벗어납니다',
  overlap: '주소가 겹칩니다',
  at: '주소를 읽을 수 없습니다',
  family: '이 주소 체계를 쓰는 프로토콜이 없습니다',
};

export const ERRORS: [RegExp, string][] = [
  [/^the attachments are too large$/, '첨부가 너무 큽니다. 필요한 파일만 넣으세요'],
  [/^the device did not take the value$/, '서버가 이 값을 받아들이지 않았습니다'],
  [/^the value was sent, but the device has not reported it back$/, '값을 보냈지만 기기가 바뀐 값을 아직 알려 오지 않았습니다'],
  [/^the reply is too large$/, '서버의 응답이 너무 큽니다'],
  [/^the meter counts in (.+), not (.+)$/, '계량기의 단위는 $1 인데 맵에는 $2 (으)로 적혀 있습니다'],
  [/^(.+): only ASCII letters, digits and symbols can be written$/, '$1: 영문, 숫자, 기호만 쓸 수 있습니다'],
  [/^no tightening result has arrived yet$/, '아직 조임 결과가 오지 않았습니다'],
  [/^the device accepted the query but sent no answer$/, '기기가 질의를 받았지만 답을 보내지 않았습니다'],
  [/^no alarm has arrived yet$/, '아직 경보가 오지 않았습니다'],
  [/^a parameter set is a number from 0 to 999$/, '파라미터 세트는 0부터 999까지의 숫자입니다'],
  [/^no device has connected to (.+) yet$/, '$1 에 아직 기기가 접속해 오지 않았습니다. 기기가 실행 중인지 확인하세요'],
  [/^port (\d+) is already in use by another program$/, '포트 $1 을 다른 프로그램이 쓰고 있습니다. 그 프로그램을 끄거나 다른 포트를 쓰세요'],
  [/^port (\d+) needs administrator rights.*$/, '포트 $1 은 관리자 권한이 필요합니다. 5020 처럼 1024 이상인 포트를 쓰세요'],
  [/^this computer has no address (.+)$/, '이 PC 에는 $1 주소가 없습니다'],
  [/^(.+) already uses unit (\d+) on port (\d+)$/, '$1 이(가) 포트 $3 의 유닛 $2 를 이미 쓰고 있습니다'],
  [/^(.+) uses port (\d+) with another listening address;.*$/, '$1 이(가) 포트 $2 를 다른 접속 범위로 쓰고 있습니다. 한 포트의 서버는 접속 범위가 같아야 합니다'],
  [/^device (.+) is not running$/, '$1 이(가) 실행 중이 아닙니다'],
  [/^no device is running$/, '실행 중인 서버가 없습니다'],
  [/^a map with id (.+) already exists$/, '$1 ID 를 쓰는 맵이 이미 있습니다'],
  [/^conflict: map (.+) was changed elsewhere$/, '$1 맵이 다른 곳에서 바뀌었습니다'],
  [/^no readable map with id (.+)$/, '$1 맵 파일이 없거나 읽을 수 없습니다'],
  [/^the base map (.+) is missing$/, '기준 맵 $1 이(가) 없습니다'],
  [/^(.+) is based on itself$/, '$1 이(가) 자기 자신을 기준으로 하고 있습니다'],
  [/^(.+) is used by (.+)$/, '$1 은(는) $2 에서 쓰고 있어 삭제할 수 없습니다'],
  [/^still running the previous map\. (.+)$/, '이전 맵으로 계속 실행 중입니다. $1'],
  [/^values reset because they no longer fit: (.+)$/, '새 타입에 맞지 않아 값을 초기화했습니다: $1'],
  [/^(\d+) combinations; the limit is (\d+)$/, '조합이 $1개입니다. $2개까지 만들 수 있습니다'],
  [/^there are not enough free unit ids on this port$/, '이 포트에 남은 유닛 ID 가 부족합니다'],
  [/^freeze the values of (.+) before collecting.*$/, '$1 의 값을 먼저 고정한 뒤 수집하세요. 그래야 양쪽이 같은 순간의 값을 봅니다'],
  [/^no device named (.+)$/, '$1 이라는 서버가 없습니다'],
  [/^there are no readings to compare$/, '비교할 값이 없습니다'],
  [/^the CSV needs the columns device, point and value$/, 'CSV 에 device, point, value 열이 필요합니다'],
  [/^(.+): the value is too large for (.+)$/, '$1: 값이 너무 커서 $2 에 담을 수 없습니다'],
  [/^the write password is 8 hex digits, such as (\w+)$/, '비밀번호는 $1 처럼 16진수 8자리로 적으세요'],
  [/^(.+): "(.*)" does not fit in (\w+)$/, '$1: $2 은(는) $3 범위를 벗어납니다'],
  [/^(.+): "(.*)" is not a (?:whole )?number$/, '$1: $2 은(는) 넣을 수 없는 숫자입니다'],
  [/^(.+): "(.*)" is not a true\/false value$/, '$1: true 또는 false 를 넣으세요'],
  [/^the file is larger than 5 MB$/, '파일이 5MB 보다 큽니다'],
  [/^the file is empty$/, '파일이 비어 있습니다'],
  [/^workspace\.yaml cannot be read.*?: (.+)$/, 'workspace.yaml 을 읽을 수 없어 덮어쓰지 않았습니다: $1'],
  [/^cannot read address "(.*)"$/, '주소 "$1" 을(를) 읽을 수 없습니다'],
  [/^"(.*)" is not a 0xxxx.*$/, '"$1" 은(는) 40001 형식의 주소가 아닙니다'],
  [/^1-based addresses start at 1$/, '1부터 시작하는 표기에는 주소 0 이 없습니다'],
  [/^address "(.*)" is above 65535$/, '주소 "$1" 이(가) 65535 를 넘습니다'],
  [/^unknown type "(.*)"$/, '모르는 타입 "$1"'],
  [/^unknown area "(.*)"$/, '모르는 영역 "$1"'],
  [/^cannot read scale "(.*)"$/, '배율 "$1" 을(를) 읽을 수 없습니다'],
  [/^(.*: )?the base map has no point named (.+)$/, '기준 맵에 $2 항목이 없습니다'],
  [/^(.*: )?(.+) would move to address (-?\d+)$/, '$2 의 주소가 $3 이 되어 범위를 벗어납니다'],
  [/^(.+) cannot be simulated: .*$/, '$1 은(는) 만들 수 없습니다'],
  [/^(.+) has no option named (.+)$/, '$1 에는 $2 설정이 없습니다'],
  [/^(.+) needs a value for (.+)$/, '$1 에 필요한 설정이 비어 있습니다: $2'],
  [/^(.+) needs a serial port$/, '$1: 직렬 포트를 적으세요'],
  [/^(.+) needs the address of the server to connect to$/, '$1: 접속할 서버를 적으세요'],
  [/^the AI is still working$/, 'AI 가 아직 일하고 있습니다'],
  [/^(.+) is not installed$/, '$1 명령을 찾을 수 없습니다'],
  [/^cannot start (.+?): (.+)$/, '$1 명령을 실행할 수 없습니다: $2'],
  [/^(.+?) stopped: (.*)$/, '$1 명령이 오류로 끝났습니다: $2'],
  [/^enter a name for the CLI$/, 'CLI 이름을 적으세요'],
  [/^enter the command that starts the CLI$/, 'CLI 를 실행하는 명령을 적으세요'],
  [/^a quote in the command is not closed$/, '명령의 따옴표가 닫히지 않았습니다'],
  [/^no CLI named (?:custom:)?(.+)$/, '$1 이라는 CLI 가 없습니다'],
  [/^no point named (.+)$/, '$1 항목이 없습니다'],
  [/^(.+) is read-only$/, '$1 은(는) 읽기 전용입니다'],
  [/^the client is closed$/, '접속이 닫혔습니다'],
  [/^cannot open serial port (.+?): (.+)$/, '직렬 포트 $1 을(를) 열 수 없습니다: $2'],
  [/^(.+): "(.*)" is not a number$/, '$1: $2 은(는) 숫자가 아닙니다'],
  [/^(.+): put (.+) in quotes$/, '$1: $2 을(를) 따옴표로 감싸 글자로 적으세요'],
  [/^(.+): choose one of (.+)$/, '$1: $2 중에서 고르세요'],
  [/^(.+): (.+) is outside (.+) to (.+)$/, '$1: $3~$4 사이여야 합니다 (지금 $2)'],
  [/^(.+) already uses (?:udp )?([\d.:[\]a-f]+)$/, '$1 이(가) $2 를 이미 쓰고 있습니다'],
  [/^(.+) already uses serial port (.+)$/, '$1 이(가) 직렬 포트 $2 를 이미 쓰고 있습니다'],
  [/^(.+) already uses address (.*) on (.+)$/, '$1 이(가) $3 에서 주소 $2 를 이미 쓰고 있습니다'],
  [/^(.+) would move out of range$/, '$1 의 주소가 범위를 벗어납니다'],
  [/^another FieldMock process holds this folder but does not answer$/, '다른 FieldMock 이 이 폴더를 쓰고 있지만 응답하지 않습니다'],
];

/** 엔진의 영어 오류를 화면 언어로 바꾼다. 모르는 오류는 그대로 보여준다. */
export function explain(error: unknown, language: Language): string {
  const text = error instanceof Error ? error.message : String(error);
  const hit = ERRORS.find(([pattern]) => pattern.test(text));
  const translated = hit && (language === 'ko' ? hit[1] : lookup(`error:${hit[0].source}`, language));
  return translated ? text.replace(hit[0], translated) : text;
}

export function issueText(issue: Issue, language: Language): string {
  const text = language === 'ko' ? ISSUES[issue.code] : lookup(`issue:${issue.code}`, language);
  if (!text) return issue.message;
  return issue.detail ? `${text} (${issue.detail})` : text;
}
