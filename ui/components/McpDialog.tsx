'use client';

import { cn } from 'cn';
import { useState } from 'react';
import { FormDialog, Snippet } from '@/components/common';
import { withKeys } from '@/lib/clip';
import { Button } from '@/components/ui/button';
import type { Info } from '@/lib/api';
import { mcpCommand } from '@/lib/connect';
import { usePreferences } from '@/lib/preferences';

interface Step {
  text: string;
  code?: string;
}

export function McpDialog({ onClose, info }: { onClose: () => void; info: Info }) {
  const { t } = usePreferences();
  const [chosen, setChosen] = useState('claude-code');
  const path = info.executable;
  const merge = t('이미 다른 서버가 적혀 있으면 mcpServers 안에 fieldmock 부분만 더하세요.', 'If the file already lists other servers, add only the fieldmock part inside mcpServers.');

  const clients: { id: string; name: string; steps: Step[] }[] = [
    {
      id: 'claude-code',
      name: 'Claude Code',
      steps: [
        { text: t('터미널에서 실행합니다. 모든 프로젝트에서 쓸 수 있게 등록됩니다.', 'Run this in a terminal. It registers the server for all your projects.'), code: mcpCommand.claude(path) },
        { text: t('Claude Code 를 새로 열고 /mcp 를 입력해 fieldmock 이 연결됐는지 봅니다.', 'Start Claude Code again and type /mcp to see that fieldmock is connected.') },
      ],
    },
    {
      id: 'claude-desktop',
      name: t('Claude 데스크톱', 'Claude Desktop'),
      steps: [
        { text: t('설정 파일을 엽니다. 없으면 새로 만듭니다. 위가 macOS, 아래가 Windows 입니다.', 'Open the settings file, or create it. The first path is for macOS, the second for Windows.'), code: '~/Library/Application Support/Claude/claude_desktop_config.json\n%APPDATA%\\Claude\\claude_desktop_config.json' },
        { text: `${t('아래 내용을 넣고 저장합니다.', 'Add this and save.')} ${merge}`, code: mcpCommand.json(path) },
        { text: t('Claude 를 완전히 종료했다가 다시 엽니다. 입력창의 + 버튼을 누르고 커넥터에서 fieldmock 을 확인합니다.', 'Quit Claude completely and open it again. Press + in the message box and look for fieldmock under Connectors.') },
      ],
    },
    {
      id: 'codex',
      name: 'Codex',
      steps: [
        { text: t('터미널에서 실행합니다.', 'Run this in a terminal.'), code: mcpCommand.codex(path) },
        { text: t('명령을 쓸 수 없으면 ~/.codex/config.toml 에 직접 적습니다. CLI, 앱, IDE 확장이 이 파일을 함께 씁니다.', 'Without the command, add this to ~/.codex/config.toml. The CLI, the app and the IDE extension share this file.'), code: mcpCommand.toml(path) },
        { text: t('Codex 를 다시 열고 /mcp 를 입력해 fieldmock 이 있는지 봅니다.', 'Open Codex again and type /mcp to see fieldmock.') },
      ],
    },
    {
      id: 'cursor',
      name: 'Cursor',
      steps: [
        { text: `${t('~/.cursor/mcp.json 파일에 아래 내용을 넣고 저장합니다.', 'Add this to ~/.cursor/mcp.json and save.')} ${merge}`, code: mcpCommand.json(path) },
        { text: t('Cursor 를 다시 열고 설정의 MCP 항목에서 fieldmock 을 확인합니다.', 'Open Cursor again and look for fieldmock under MCP in its settings.') },
      ],
    },
    {
      id: 'vscode',
      name: 'VS Code',
      steps: [
        { text: withKeys(t('명령 팔레트(Ctrl/⌘+Shift+P)에서 MCP: Add Server 를 고르고, 명령을 실행하는 stdio 방식을 고릅니다.', 'In the command palette (Ctrl/⌘+Shift+P) choose MCP: Add Server, then the stdio option that runs a command.')) },
        { text: t('명령에는 아래 줄을, 이름에는 fieldmock 을 넣습니다.', 'Enter this line as the command and fieldmock as the name.'), code: mcpCommand.plain(path) },
        { text: t('명령 팔레트의 MCP: List Servers 에서 fieldmock 을 확인합니다.', 'Check for fieldmock with MCP: List Servers in the command palette.') },
      ],
    },
    {
      id: 'gemini',
      name: 'Gemini CLI',
      steps: [
        { text: t('터미널에서 실행합니다.', 'Run this in a terminal.'), code: mcpCommand.gemini(path) },
        { text: t('Gemini CLI 를 다시 열고 /mcp 를 입력해 fieldmock 을 확인합니다.', 'Start Gemini CLI again and type /mcp to see fieldmock.') },
      ],
    },
    {
      id: 'command',
      name: t('MCP 없이 명령으로', 'Commands, no MCP'),
      steps: [
        { text: t('터미널 명령을 쓸 수 있는 AI 나 스크립트는 MCP 없이 같은 도구를 부를 수 있습니다. 쓸 수 있는 도구와 인자를 봅니다.', 'An AI or a script that can run terminal commands can use the same tools without MCP. List the tools and their arguments.'), code: `"${path}" call` },
        { text: t('도구 이름과 JSON 인자를 넣어 부릅니다. 결과도 JSON 입니다.', 'Call a tool with its name and JSON arguments. The result is JSON too.'), code: `"${path}" call list_devices\n"${path}" call read_points '{"id":"power-meter-1"}'` },
        { text: t('AI 에게는 이렇게 알려 줍니다.', 'Tell the AI this.'), code: t('FieldMock 을 쓸 때는 터미널에서 {0} 을 실행해 도구를 확인하고 필요한 도구를 불러 줘.', 'To use FieldMock, run {0} in the terminal to see the tools, then call the ones you need.', [`"${path}" call`]) },
      ],
    },
    {
      id: 'other',
      name: t('다른 앱', 'Other apps'),
      steps: [
        { text: t('stdio 방식의 MCP 서버를 지원하는 앱이면 연결할 수 있습니다. 명령을 묻는 앱에는 아래 줄을 넣습니다.', 'Any app that supports stdio MCP servers can connect. If it asks for a command, enter this line.'), code: mcpCommand.plain(path) },
        { text: t('설정 파일을 쓰는 앱에는 보통 아래 형식으로 적습니다.', 'Apps with a settings file usually take this form.'), code: mcpCommand.json(path) },
      ],
    },
  ];
  const client = clients.find(({ id }) => id === chosen)!;
  const prompts = [
    t('첨부한 규격서를 읽고 FieldMock 에 맵을 만든 다음 서버로 띄워 줘.', 'Read the attached datasheet, create a map in FieldMock and start a device from it.'),
    t('전력량계 맵에서 주소가 1 밀린 복제본과 워드 순서가 CDAB 인 복제본을 만들어 줘.', 'From the power meter map, create a variant shifted by one address and one with CDAB word order.'),
    t('실행 중인 서버를 기준 맵으로 읽어 보고 값이 틀린 이유를 설명해 줘.', 'Read the running devices with the base map and explain why values are wrong.'),
  ];

  return (
    <FormDialog
      title={t('다른 AI 앱 연결', 'Connect other AI apps')}
      description={t('AI 가 규격서로 맵을 만들고 서버를 띄우고 값을 비교하게 합니다. 이 앱을 열어 둔 동안 지금 폴더에서 일하며, 맵과 서버 삭제는 앱에서만 됩니다.', 'Let an AI build maps from datasheets, start devices and compare values. It works on the current folder while this app is open. Maps and devices can only be deleted in the app.')}
      className="h-[640px] sm:max-w-3xl"
      onClose={onClose}
      footer={<Button onClick={onClose}>{t('닫기', 'Close')}</Button>}
    >
      <div className="-mx-5 -my-4 grid min-h-0 flex-1 grid-cols-[176px_minmax(0,1fr)] grid-rows-[minmax(0,1fr)]">
        <div className="flex flex-col gap-px overflow-y-auto border-e bg-card px-2 py-3" role="group" aria-label={t('쓰는 앱', 'Your app')}>
          {clients.map(({ id, name }) => (
            <button key={id} aria-pressed={id === chosen} className={cn('min-h-7 rounded-md px-2.5 py-1 text-start text-[13px] outline-none focus-visible:ring-2 focus-visible:ring-ring', id === chosen ? 'bg-selection font-semibold text-primary' : 'font-medium hover:bg-foreground/6')} onClick={() => setChosen(id)}>
              {name}
            </button>
          ))}
        </div>
        <div key={chosen} className="flex min-w-0 flex-col gap-5 overflow-y-auto px-5 py-4">
          <ol className="flex flex-col gap-4">
            {client.steps.map(({ text, code }, index) => (
              <li key={`${chosen}${index}`} className="flex gap-3 text-[13px] leading-5">
                <span className="digits flex size-5 shrink-0 items-center justify-center rounded-full bg-secondary text-[11px] font-semibold">{index + 1}</span>
                <div className="flex min-w-0 flex-1 flex-col gap-2">
                  <p>{text}</p>
                  {code && <Snippet text={code} />}
                </div>
              </li>
            ))}
          </ol>
          <section className="flex flex-col gap-1.5 border-t pt-4 text-[13px]">
            <h3 className="font-semibold">{t('연결한 다음 이렇게 말해 보세요', 'Then try asking')}</h3>
            <ul className="flex flex-col gap-1 text-muted-foreground select-text">
              {prompts.map((prompt) => (
                <li key={prompt}>“{prompt}”</li>
              ))}
            </ul>
          </section>
        </div>
      </div>
    </FormDialog>
  );
}
