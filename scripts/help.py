"""Take the screenshots of the help window again.

    npm --prefix ui run build && npm run tauri -- build --debug --no-bundle
    cargo build -p fieldmock-app --example help_bridge
    uv run --with playwright python scripts/help.py [name ...]

Needs Chrome and cwebp. Opens the built screens over a real engine with the
example maps, and writes ui/public/help/<language>-<theme>/<name>.webp and
their sizes to ui/lib/help.json.
"""

import contextlib
import functools
import http.server
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "ui/public/help"
SIZES = ROOT / "ui/lib/help.json"
ONLY = set(sys.argv[1:])
HEIGHT = 560

ENGLISH = {
    "전력량계 예시": "Power meter example", "온습도 센서 예시": "Temperature sensor example", "태양광 인버터 예시 (SunSpec)": "Solar inverter example (SunSpec)",
    "전력량계 1": "Power meter 1", "온습도 센서 1": "Temperature sensor 1", "태양광 인버터 1": "Solar inverter 1",
    "전압": "Voltage", "전류": "Current", "유효전력": "Active power", "누적 전력량": "Total energy", "상태": "State",
    "차단 릴레이": "Breaker relay", "정지": "stop", "자동": "auto", "수동": "manual", "온도": "Temperature", "습도": "Humidity", "이슬점": "Dew point", "고온 경보": "High temperature alarm",
}

SHIM = """
window.__TAURI_INTERNALS__ = {
  metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main', windowLabel: 'main' } },
  transformCallback: () => Math.floor(Math.random() * 1e9),
  unregisterCallback() {},
  invoke: async (command, args) => {
    const result = await window.__invoke(command, JSON.parse(JSON.stringify(args ?? {}, (key, value) => (key === 'events' ? undefined : value))));
    if ('err' in result) throw result.err;
    return result.ok;
  },
};
"""


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


class Demo:
    """An engine with the example maps, and the calls the app would make to it."""

    def __init__(self, folder, language):
        binary = str(ROOT / "target/debug/fieldmock")
        self.home, self.folder = folder / "home", folder / "factory"
        env = {**os.environ, "FIELDMOCK_HOME": str(self.home)}
        subprocess.run([binary, "init", str(self.folder)], env=env, check=True, capture_output=True)
        for name in ("pcs", "bss", "ess"):
            (self.folder / f"maps/{name}.yaml").unlink()
        workspace = self.folder / "workspace.yaml"
        workspace.write_text("".join(line for line in workspace.read_text().splitlines(True) if not any(f"map: {name}," in line for name in ("pcs", "bss", "ess"))))
        if language == "en":
            for file in (workspace, *self.folder.glob("maps/*.yaml")):
                text = file.read_text()
                for korean in sorted(ENGLISH, key=len, reverse=True):
                    text = text.replace(korean, ENGLISH[korean])
                file.write_text(text)
        self.engine = subprocess.Popen([binary, "run", str(self.folder)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        for _ in range(50):
            if found := list(self.home.glob("engines/*.json")):
                break
            time.sleep(0.1)
        self.end = json.loads(found[0].read_text())
        self.bridge = subprocess.Popen([ROOT / "target/debug/examples/help_bridge", self.folder], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def call(self, method, params=None):
        with socket.create_connection(("127.0.0.1", self.end["port"])) as link:
            link.sendall((json.dumps({"token": self.end["token"], "method": method, "params": params or {}, "app": True}) + "\n").encode())
            reply = json.loads(link.makefile().readline())
        return {"err": reply["error"]} if reply.get("error") else {"ok": reply["result"]}

    def invoke(self, command, args):
        if command == "call":
            return self.call(args["method"], args["params"])
        if command.startswith("chat_"):
            self.bridge.stdin.write(json.dumps({"command": command, "args": args}) + "\n")
            self.bridge.stdin.flush()
            return json.loads(self.bridge.stdout.readline())
        if command == "app_info":
            return {"ok": {"workspace": str(self.folder), "executable": "/Applications/FieldMock.app/Contents/MacOS/fieldmock", "version": "0.0.3"}}
        if command == "ai_clis":
            return {"ok": [{"id": "claude", "name": "Claude Code", "installed": True}, {"id": "codex", "name": "Codex", "installed": True}]}
        return {"ok": None}

    def close(self):
        self.bridge.kill()
        self.engine.terminate()
        self.engine.wait()


def shoot(browser, url, demo, language, theme, sizes):
    context = browser.new_context(viewport={"width": 1060, "height": HEIGHT}, device_scale_factor=2, locale=language, color_scheme=theme)
    page = context.new_page()
    page.set_default_timeout(8000)
    page.expose_function("__invoke", demo.invoke)
    page.add_init_script(SHIM + f"localStorage.setItem('appearance', '{theme}')")
    page.goto(url)
    korean = language == "ko"
    folder = OUT / f"{language}-{theme}"
    folder.mkdir(parents=True, exist_ok=True)

    def t(ko, en):
        return ko if korean else en

    def rest(ms=500):
        page.wait_for_timeout(ms)

    def button(ko, en, within=page, exact=True):
        return within.get_by_role("button", name=t(ko, en), exact=exact).locator("visible=true")

    def tab(index):
        page.locator("main nav button").nth(index).click()
        rest(700)

    def escape():
        page.keyboard.press("Escape")
        rest(300)

    def shot(name, target="main", height=None):
        if ONLY and name not in ONLY:
            return
        page.mouse.move(1, 1)
        if target == "[role=dialog]":
            # the dimmed screen behind would show through the round corners
            page.locator(target).last.evaluate("(dialog) => [dialog, ...dialog.children].forEach((part) => (part.style.borderRadius = 0))")
        rest(250)
        box = page.locator(target).last.bounding_box()
        # 너비를 짝수로 맞춰 1:1 로 보일 때 흐려지지 않게 한다
        clip = {"x": round(box["x"]), "y": round(box["y"]), "width": round(box["width"]), "height": round(min(box["height"], height or 9999))}
        png = folder / f"{name}.png"
        page.screenshot(path=png, clip=clip)
        subprocess.run(["cwebp", "-quiet", "-q", "82", "-m", "6", png, "-o", png.with_suffix(".webp")], check=True)
        png.unlink()
        sizes[f"{language}/{name}"] = [clip["width"], clip["height"]]

    meter = page.locator("aside li button", has_text=t("전력량계", "Power meter"))
    meter.click()
    rest(900)
    shot("list")
    page.locator("[data-row]").nth(1).click(button="right")
    rest()
    shot("menu")
    escape()
    page.locator("[data-row]").nth(1).click()
    button("상세 보기", "Details").click()
    rest()
    shot("drawer")
    button("상세 보기", "Details").first.click()
    rest()

    button("시트", "Sheet").click()
    rest()
    cells = page.locator("[role=gridcell]")
    first, second = cells.nth(11).bounding_box(), cells.nth(12).bounding_box()
    page.mouse.move(first["x"] + 20, first["y"] + 20)
    page.mouse.down()
    page.mouse.move(second["x"] + 30, second["y"] + 20, steps=6)
    page.mouse.up()
    rest()
    shot("sheet")
    button("목록", "List").click()

    page.locator("main > header button").last.click()
    rest()
    page.get_by_role("button", name="CSV").scroll_into_view_if_needed()
    shot("export", "[role=dialog]")
    escape()

    meter.click(button="right")
    rest()
    page.get_by_role("menuitem", name=t("바꿔서 복제", "Duplicate with changes"), exact=False).click()
    rest()
    shot("variants")
    tab(0)

    side = page.locator("aside").first
    side.locator("button:has(svg.lucide-plus)").first.click()
    rest()
    shot("new", "[role=dialog]")
    escape()

    table = demo.home / t("인버터 규격서.csv", "Inverter datasheet.csv")
    rows = ["Address,Name,Type,Scale,Unit,Access"] + ["40001,dcVoltage,uint16,0.1,V,R", "40002,dcCurrent,uint16,0.01,A,R", "40003,acPower,int32,1,W,R", "40005,totalEnergy,uint32,0.1,kWh,R", "40007,powerLimit,uint16,0.1,%,RW"]
    table.write_text("\n".join(rows) + "\n")
    side.locator("button:has(svg.lucide-file-up)").first.click()
    rest()
    page.locator("input[type=file]").first.set_input_files(table)
    rest(1200)
    page.set_viewport_size({"width": 1060, "height": 900})
    page.locator("[role=dialog] select").first.select_option("modicon")
    rest(1000)
    shot("import", "[role=dialog]")
    escape()
    page.set_viewport_size({"width": 1060, "height": HEIGHT})

    tab(2)
    page.locator("[role=option]:visible", has_text="voltage").first.click()
    rest(900)
    page.locator("[role=option]:visible", has_text="power").first.click()
    rest(900)
    shot("send")
    button("시뮬레이터 추가", "Add simulator", exact=False).first.click()
    rest(3500)
    shot("simulator")

    tab(1)
    rest(1500)
    shot("log")
    button("장애", "Faults").first.click()
    rest()
    page.get_by_role("radio", name=t("늦은 응답", "Late reply")).click()
    rest(700)
    shot("faults")
    page.get_by_role("radio", name=t("장애 없음", "No fault")).click()
    escape()
    button("접속 방법", "How to connect").first.click()
    rest()
    shot("connect", "[role=dialog]")
    escape()
    button("설정", "Settings", page.locator("main")).first.click()
    rest()
    shot("settings", "[role=dialog]")
    escape()

    demo.call("stop_device", {"id": "power-meter-1"})
    rest(1200)
    shot("start", height=300)
    demo.call("start_device", {"id": "power-meter-1"})
    tab(0)
    button("AI에게 맡기기", "Ask AI", side).click()
    rest(900)
    shot("assistant", "body")
    button("AI에게 맡기기", "Ask AI", side).click()
    button("설정", "Settings", side).click()
    rest()
    shot("preferences", "[role=dialog]")
    escape()
    button("다른 AI 앱 연결", "Connect other AI apps", side).click()
    rest()
    shot("mcp", "[role=dialog]")
    context.close()


def main():
    sizes = json.loads(SIZES.read_text()) if SIZES.exists() else {}
    handler = functools.partial(Quiet, directory=str(ROOT / "ui/out"))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with sync_playwright() as play:
        browser = play.chromium.launch(channel="chrome")
        for language in ("ko", "en"):
            for theme in ("dark", "light"):
                with tempfile.TemporaryDirectory() as folder, contextlib.closing(Demo(Path(folder), language)) as demo:
                    shoot(browser, f"http://127.0.0.1:{server.server_port}/", demo, language, theme, sizes)
                print(language, theme)
        browser.close()
    SIZES.write_text(json.dumps(dict(sorted(sizes.items())), indent=1) + "\n")


main()
