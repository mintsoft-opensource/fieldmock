"""Uses the installed app through its own webview, as a person would: starts the example, edits, adds a simulator.

python3 tests/installed.py <installed app> <folder for screenshots>

Linux needs `tauri-driver` and WebKitWebDriver, Windows needs pywinauto and Pillow. macOS has no driver, so
there the app is only opened on the example folder, read over Modbus and photographed.
"""

import base64
import json
import socket
import struct
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

APP, SHOTS = str(Path(sys.argv[1]).resolve()), Path(sys.argv[2])
DRIVER = "http://127.0.0.1:4444"
ELEMENT = "element-6066-11e4-a52e-4f735466cecf"


def request(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    call = urllib.request.Request(DRIVER + path, data, {"Content-Type": "application/json"}, method=method)
    try:
        with urllib.request.urlopen(call, timeout=90) as reply:
            return json.load(reply)["value"]
    except urllib.error.HTTPError as error:
        raise RuntimeError(f"{method} {path}: {error.read().decode(errors='replace')[:600]}") from None


def until(check, what, seconds=30):
    end = time.monotonic() + seconds
    while True:
        try:
            value = check()
            problem = None
        except (OSError, RuntimeError, AssertionError) as error:
            value, problem = None, error
        if value:
            return value
        if time.monotonic() > end:
            raise AssertionError(f"{what}: {problem or 'not within the time'}")
        time.sleep(0.3)


def humidity():
    """Input register 1 of unit 2, the humidity sensor of the example (30 to 70 %, scale 0.1)."""
    with socket.create_connection(("127.0.0.1", 5020), 3) as line:
        line.settimeout(3)
        line.sendall(struct.pack(">HHHBBHH", 7, 0, 6, 2, 4, 1, 1))
        reply = b""
        while len(reply) < 11:
            part = line.recv(64)
            assert part, "the server closed the connection"
            reply += part
    value = struct.unpack(">H", reply[9:11])[0]
    assert reply[7] == 4 and 300 <= value <= 700, reply
    return value


ZOOM = """
const select = [...document.querySelectorAll('[role=dialog] select')].find(one => [...one.options].some(option => option.value === '125'));
Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(select, arguments[0]);
select.dispatchEvent(new Event('change', { bubbles: true }));
"""


class Page:
    def __init__(self):
        wanted = {"browserName": "wry", "tauri:options": {"application": APP}}
        self.session = "/session/" + request("POST", "/session", {"capabilities": {"alwaysMatch": wanted}})["sessionId"]

    def run(self, script, *args):
        return request("POST", self.session + "/execute/sync", {"script": script, "args": list(args)})

    def find(self, xpath):
        found = request("POST", self.session + "/elements", {"using": "xpath", "value": xpath})
        shown = [one for one in found if request("GET", f"{self.session}/element/{one[ELEMENT]}/displayed")]
        return shown[0][ELEMENT] if shown else None

    def click(self, xpath):
        def attempt():
            element = self.find(xpath)
            if element:
                request("POST", f"{self.session}/element/{element}/click", {})
            return element

        until(attempt, f"click {xpath}")

    def type(self, xpath, text):
        element = until(lambda: self.find(xpath), xpath)
        request("POST", f"{self.session}/element/{element}/clear", {})
        request("POST", f"{self.session}/element/{element}/value", {"text": text})

    def text(self):
        return self.run("return document.body.innerText")

    def shot(self, name):
        time.sleep(0.7)
        (SHOTS / f"{name}.png").write_bytes(base64.b64decode(request("GET", self.session + "/screenshot")))
        print("ok ", name, flush=True)


def drive():
    driver = subprocess.Popen(["tauri-driver"])
    page = None
    try:
        until(lambda: request("GET", "/status") is not None, "the driver")
        page = Page()
        page.run("window.failures=[];addEventListener('error',e=>failures.push(String(e.message)));addEventListener('unhandledrejection',e=>failures.push(String(e.reason)))")
        until(lambda: "Start with the example" in page.text() or "예시로 시작" in page.text(), "the first screen")
        page.shot("1-welcome")
        page.click("//button[normalize-space(.)='Start with the example' or normalize-space(.)='예시로 시작']")
        until(humidity, "the server answers")
        page.click("//aside//li//button[contains(., '온습도')]")
        page.click("//*[@data-row='1']")
        if not page.find("//input[@data-field='name']"):
            page.click("//button[@aria-label='Details' or @aria-label='상세 보기']")
        page.type("//input[@data-field='name']", "습도 값\ue007")
        page.shot("2-map")
        page.click("//button[@id='save-map']")
        until(saved, "the map is saved")
        page.click("//nav//button[starts-with(normalize-space(.), 'Server') or starts-with(normalize-space(.), '서버')]")
        page.shot("3-server")
        page.click("//nav//button[starts-with(normalize-space(.), 'Clients') or starts-with(normalize-space(.), '클라이언트')]")
        page.click("//button[contains(., 'Add simulator') or contains(., '시뮬레이터 추가')]")
        page.shot("4-clients")
        page.click("//aside//button[normalize-space(.)='Settings' or normalize-space(.)='설정']")
        width = page.run("return innerWidth")
        until(lambda: page.find("//*[@role='dialog']//select"), "the settings")
        page.run(ZOOM, "125")
        until(lambda: page.run("return innerWidth") < width * 0.9, "the screen is larger")
        page.shot("5-settings")
        page.run(ZOOM, "100")
        until(lambda: page.run("return innerWidth") == width, "the screen is back")
        page.click("//*[@role='dialog']//button[normalize-space(.)='Close' or normalize-space(.)='닫기']")
        page.click("//aside//button[normalize-space(.)='Help' or normalize-space(.)='도움말']")
        until(lambda: page.run("return [...document.querySelectorAll('[role=dialog] img')].some(e=>e.offsetParent&&e.naturalWidth)"), "the pictures of the help")
        page.shot("6-help")
        assert page.run("return window.failures") == [], page.run("return window.failures")
        fonts = page.run("return [...document.fonts].filter(f=>f.status==='loaded').map(f=>f.family)")
        assert fonts, "the font was not loaded"
    except BaseException:
        if page:
            page.shot("failed")
            print(page.text()[:3000], flush=True)
        raise
    finally:
        if page:
            request("DELETE", page.session)
        driver.terminate()


def saved():
    return "습도 값" in (Path.home() / "Documents" / "FieldMock" / "maps" / "temp-sensor.yaml").read_text("utf-8")


def hands():
    """The same steps with the real mouse and keyboard. WebView2 refused the WebDriver on the build machines."""
    from pywinauto import Desktop, keyboard
    from PIL import ImageGrab

    app = subprocess.Popen([APP])
    window = Desktop(backend="uia").window(title="FieldMock", control_type="Window")

    def click(**what):
        found = window.child_window(**what, found_index=0)
        found.wait("visible enabled", 30)
        found.click_input()
        time.sleep(0.7)

    def shot(name):
        ImageGrab.grab().save(SHOTS / f"{name}.png")
        print("ok ", name, flush=True)

    try:
        window.wait("visible", 60)
        window.maximize()
        shot("1-welcome")
        click(title="Start with the example", control_type="Button")
        until(humidity, "the server answers")
        click(title_re=".*온습도.*", control_type="Button")
        click(title="humidity")
        drawer = window.child_window(title="Edit point", control_type="Group")
        if not drawer.exists(3):
            click(title="Details", control_type="Button")
        # 입력 칸은 적힌 값으로 찾는다
        name = drawer.child_window(title="humidity", control_type="Edit")
        name.click_input()
        keyboard.send_keys("^a습도{SPACE}값{ENTER}")
        shot("2-map")
        click(auto_id="save-map")
        until(saved, "the map is saved")
        click(title_re="Server .*", control_type="Button")
        shot("3-server")
        click(title_re="Clients .*", control_type="Button")
        click(title="Add simulator", control_type="Button")
        time.sleep(2)
        shot("4-clients")
        window.child_window(title_re="Simulator 1.*", found_index=0).wait("visible", 10)
        window.close()
        app.wait(20)
    except BaseException:
        shot("failed")
        window.print_control_identifiers(depth=14)
        raise
    finally:
        app.kill()


def look():
    home = Path.home()
    folder = home / "Documents" / "FieldMock"
    subprocess.run([APP, "init", str(folder)], check=True, timeout=60)
    (home / ".fieldmock").mkdir(exist_ok=True)
    (home / ".fieldmock" / "app.json").write_text(json.dumps({"workspace": str(folder)}))
    app = subprocess.Popen([APP])
    try:
        time.sleep(15)
        assert app.poll() is None, "the app ended"
        subprocess.run([APP, "call", "start_device", '{"id": "temp-sensor-1"}', "--workspace", str(folder)], check=True, timeout=60)
        subprocess.run(["screencapture", "-x", str(SHOTS / "app.png")], check=True)
        until(humidity, "the server answers")
    finally:
        app.terminate()


if (Path.home() / ".fieldmock").exists():
    sys.exit("~/.fieldmock exists: this writes to the home folder, so run it only on a fresh machine")
SHOTS.mkdir(parents=True, exist_ok=True)
{"darwin": look, "win32": hands}.get(sys.platform, drive)()
print("the installed app works")
