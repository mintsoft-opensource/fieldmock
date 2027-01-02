'use client';

import { useState } from 'react';
import { FormDialog, Pages } from '@/components/common';
import { Button } from '@/components/ui/button';
import { shortcut } from '@/lib/clip';
import sizes from '@/lib/help.json';
import { usePreferences } from '@/lib/preferences';

interface Topic {
  id: string;
  name: string;
  /** 이름, 설명, 그림. 그림은 scripts/help.py 가 찍은 화면이거나 DRAWN 이다 */
  items?: [string, string, ...string[]][];
  keys?: { where: string; rows: [string[], string][] }[];
}

/** 글자가 없는 그림이라 언어마다 나누지 않는다 */
const DRAWN = ['flow', 'network', 'ai'];

/** 화면마다 무엇을 할 수 있는지와 단축키. 이름은 화면의 단추와 같은 말을 쓴다 */
export function HelpDialog({ onClose }: { onClose: () => void }) {
  const { t } = usePreferences();
  const [chosen, setChosen] = useState('start');
  const redo = navigator.userAgent.includes('Mac') ? '⇧⌘Z' : 'Ctrl+Shift+Z';

  const topics: Topic[] = [
    {
      id: 'start',
      name: t('시작하기', 'Getting started'),
      items: [
        [t('맵에서 수집까지', 'From map to data'), t('맵을 만들고 서버로 띄우면, 수집 프로그램이 실제 기기에서 읽듯 값을 가져갑니다.', 'Make a map and start it as a server. Your software then reads it as it would a real device.'), 'flow'],
        [t('새 맵', 'New map'), t('맵은 기기의 주소와 값을 적은 표입니다. 직접 만들거나 규격서의 표를 엑셀이나 CSV 로 가져올 수 있습니다.', 'A map lists the addresses and values of a device. Write one yourself or import the table of a datasheet from Excel or CSV.'), 'new'],
        [t('서버 실행', 'Start server'), t('맵이 포트를 열고 실제 기기처럼 답합니다.', 'The map opens a port and answers like the real device.'), 'start'],
        [t('클라이언트', 'Clients'), t('수집 프로그램을 서버 화면에 나온 주소로 접속시킵니다. 프로그램이 없으면 클라이언트 탭에서 명령을 보내 봅니다.', 'Connect your software to the address shown on the server screen. Without one, send commands from the Clients tab.')],
        [t('접속 방법', 'How to connect'), t('서버 화면의 접속 방법을 누르면 접속할 주소와 읽을 주소, 예제 코드가 나옵니다.', 'How to connect on the server screen shows where to connect, which addresses to read and example code.'), 'connect'],
        [t('설정', 'Settings'), t('언어, 테마, 화면 크기와 새 맵의 기본값을 정합니다. 앱을 켤 때 지난번에 켜 둔 서버를 함께 실행하게 할 수도 있습니다.', 'Choose the language, theme, screen size and defaults for new maps. The servers that ran last time can also start with the app.'), 'preferences'],
      ],
    },
    {
      id: 'map',
      name: t('맵', 'Map'),
      items: [
        [`${t('목록', 'List')} · ${t('시트', 'Sheet')}`, t('목록은 항목을 한 줄씩 보입니다. 시트는 레지스터를 칸으로 보이며 Modbus 맵에만 있습니다.', 'The list shows one point per row. The sheet shows registers as cells and is only for Modbus maps.'), 'list', 'sheet'],
        [t('항목 수정', 'Edit point'), t('항목을 오른쪽 클릭하면 수정, 복사, 복제, 삭제할 수 있습니다. 스프레드시트에서 복사한 줄도 붙여넣을 수 있습니다.', 'Right-click a point to edit, copy, duplicate or delete it. Rows copied from a spreadsheet can be pasted too.'), 'menu', 'drawer'],
        [t('값 수정', 'Edit value'), t('시트에서 한 줄의 여러 칸을 끌어 고르고 값을 적으면 그 크기의 항목이 됩니다.', 'Drag over several cells of one row in the sheet and type a value to make a point of that size.')],
        [t('바꿔서 복제', 'Duplicate with changes'), t('맵 목록에서 맵을 오른쪽 클릭합니다. 주소나 바이트 순서를 바꾼 복제본을 한꺼번에 만듭니다.', 'Right-click a map in the list of maps. It makes many copies with shifted addresses or other byte orders at once.'), 'variants'],
      ],
    },
    {
      id: 'files',
      name: t('가져오기와 내보내기', 'Import and export'),
      items: [
        [t('파일에서 가져오기', 'Import from a file'), t('엑셀이나 CSV 표를 읽습니다. 시트, 열 이름이 있는 행, 주소 표기가 맞는지 확인하세요.', 'Reads a table from Excel or CSV. Check the sheet, the row with the column names and the address style.'), 'import'],
        [t('내보내기', 'Export'), t('맵 설정에 있습니다. 내보낸 엑셀 파일은 다시 가져오면 같은 맵이 됩니다.', 'It is in the map settings. Importing the exported Excel file again gives the same map.'), 'export'],
      ],
    },
    {
      id: 'server',
      name: t('서버', 'Server'),
      items: [
        [t('설정', 'Settings'), t('처음에는 이 컴퓨터에서만 접속할 수 있습니다. 다른 컴퓨터도 접속하게 하려면 서버 설정에서 바꿉니다.', 'At first only this computer can connect. Change the server settings to let other computers in.'), 'network', 'settings'],
        [t('값 수정', 'Edit value'), t('서버가 켜져 있으면 시트에서 적은 값이 서버에 고정되고, 꺼져 있으면 맵의 고정값이 됩니다.', 'While the server runs, a value typed in the sheet is held on the server. While it is stopped, it becomes the fixed value of the map.')],
        [t('값 멈추기', 'Freeze values'), t('변하는 값을 멈춰 수집한 값과 비교하기 쉽게 합니다.', 'Stops the changing values so that they are easy to compare with what was collected.')],
        [t('장애', 'Faults'), t('늦게 답하거나, 답하지 않거나, 오류로 답해 수집 프로그램이 견디는지 봅니다.', 'Replies late, with an error or not at all, to see whether your software copes.'), 'faults'],
        [t('요청 로그', 'Request log'), t('받은 요청과 보낸 답을 차례로 보입니다.', 'Shows each request and its reply in order.'), 'log'],
      ],
    },
    {
      id: 'clients',
      name: t('클라이언트', 'Clients'),
      items: [
        [t('명령 보내기', 'Send commands'), t('서버에 실제로 접속해 항목을 하나씩 읽고 씁니다. 읽기 전용 항목은 그 자리에서 쓰기를 허용할 수 있습니다.', 'Really connects to the server and reads or writes one point at a time. Writes to read-only points can be allowed on the spot.'), 'send'],
        [t('시뮬레이터 추가', 'Add simulator'), t('정한 간격마다 모든 항목을 읽는 클라이언트입니다. 앱을 끄면 사라집니다.', 'A client that reads every point at the interval you choose. It is gone when the app closes.'), 'simulator'],
      ],
    },
    {
      id: 'ai',
      name: 'AI',
      items: [
        [t('AI에게 맡기기', 'Ask AI'), t('이 컴퓨터에 설치된 AI CLI 로 맵과 서버를 만듭니다. 규격서를 창에 끌어다 놓으면 첨부됩니다.', 'Uses the AI CLI on this computer to make maps and servers. Drop a datasheet on the window to attach it.'), 'ai', 'assistant'],
        [t('다른 AI 앱 연결', 'Connect other AI apps'), t('Claude Code, Codex 같은 앱이 MCP 로 FieldMock 을 쓰게 합니다.', 'Lets apps such as Claude Code and Codex use FieldMock over MCP.'), 'mcp'],
      ],
    },
    {
      id: 'keys',
      name: t('단축키', 'Keyboard shortcuts'),
      keys: [
        {
          where: t('맵', 'Map'),
          rows: [
            [[shortcut('S')], t('저장', 'Save')],
            [[shortcut('Z')], t('되돌리기', 'Undo')],
            [[redo], t('다시 실행', 'Redo')],
            [[shortcut('F')], t('항목이나 주소 찾기', 'Find a point or address')],
            [[shortcut('C')], t('복사', 'Copy')],
            [[shortcut('V')], t('붙여넣기', 'Paste')],
          ],
        },
        {
          where: t('목록', 'List'),
          rows: [[['↑', '↓', 'Enter'], t('같은 열의 위아래 줄로 이동', 'Move to the same column of another row')]],
        },
        {
          where: t('시트', 'Sheet'),
          rows: [
            [['Enter', 'F2'], t('값 수정', 'Edit value')],
            [['Delete'], t('고른 칸 비우기', 'Clear the selected cells')],
            [['Shift + ←↑↓→'], t('고른 범위 늘리기', 'Extend the selection')],
            [[shortcut('←↑↓→')], t('다음 항목으로 건너뛰기', 'Jump to the next point')],
          ],
        },
      ],
    },
  ];
  const topic = topics.find(({ id }) => id === chosen)!;

  return (
    <FormDialog title={t('도움말', 'Help')} className="h-[760px] sm:max-w-5xl" onClose={onClose} footer={<Button onClick={onClose}>{t('닫기', 'Close')}</Button>}>
      <Pages label={t('도움말', 'Help')} pages={topics} chosen={chosen} onChoose={setChosen}>
        {topic.items && (
          <dl className="flex flex-col gap-6 select-text">
            {topic.items.map(([name, text, ...pictures]) => (
              <div key={name}>
                <dt className="font-semibold">{name}</dt>
                <dd className="mt-1 leading-[1.6] text-muted-foreground">{text}</dd>
                {pictures.map((picture) => (
                  <dd key={picture} className="mt-3">
                    <Picture name={picture} alt={name} />
                  </dd>
                ))}
              </div>
            ))}
          </dl>
        )}
        {topic.keys?.map(({ where, rows }) => (
          <section key={where}>
            <h3 className="mb-1 font-semibold">{where}</h3>
            <dl>
              {rows.map(([keys, text]) => (
                <div key={text} className="flex min-h-9 items-center justify-between gap-4 border-b border-border/70 last:border-b-0">
                  <dt className="text-muted-foreground">{text}</dt>
                  <dd className="flex shrink-0 gap-1">
                    {keys.map((key) => (
                      <kbd key={key} className="rounded-md border bg-card px-1.5 py-0.5 font-sans text-xs">
                        {key}
                      </kbd>
                    ))}
                  </dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </Pages>
    </FormDialog>
  );
}

/** 화면은 한국어와 영어로만 찍어 두었다. 다른 언어에서는 영어 화면이 나온다 */
function Picture({ name, alt }: { name: string; alt: string }) {
  const { language } = usePreferences();
  const drawn = DRAWN.includes(name);
  const shown = language === 'ko' ? 'ko' : 'en';
  const [width, height] = drawn ? [780, 260] : (sizes as unknown as Record<string, [number, number]>)[`${shown}/${name}`]!;
  // 숨긴 쪽은 loading="lazy" 라서 읽지 않는다
  return (['light', 'dark'] as const).map((theme) => (
    <img key={theme} src={drawn ? `/help/${name}-${theme}.webp` : `/help/${shown}-${theme}/${name}.webp`} alt={alt} width={width} height={height} loading="lazy" className={theme === 'dark' ? 'hidden h-auto max-w-full rounded-xl border dark:block' : 'h-auto max-w-full rounded-xl border dark:hidden'} />
  ));
}
