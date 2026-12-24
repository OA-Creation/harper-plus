#!/bin/bash
# Run through mac-ci-turn --vm. See README.md for setup and the visual checks.
set -eu
name=${1:?expected harper-test-YYYYMMDD}
case "$(ps -p "$PPID" -o command=)" in
    *mac-ci-turn*"--vm --vm-name $name "*) ;;
    *) echo "Use mac-ci-turn --vm --vm-name $name $0 $*" >&2; exit 64 ;;
esac
# Keep stdin available for the operator. The VNC URL must stay in memory.
exec "${VM_PYTHON:-python3}" -u /dev/fd/3 "$@" 3<<'PY'
import argparse
import json
import os
import pty
import re
import shlex
import signal
import subprocess as sp
import sys
import tempfile
import threading
import time
from pathlib import Path
from urllib.parse import urlsplit

from vncdotool import api

parser = argparse.ArgumentParser()
parser.add_argument("name")
parser.add_argument("app", type=Path)
parser.add_argument("--full", action="store_true")
args = parser.parse_args()
name = args.name
app = args.app.resolve()
if not re.fullmatch(r"harper-test-[0-9]{8}(-[0-9]{6})?", name):
    parser.error("expected harper-test-YYYYMMDD[-HHMMSS]")
if app.parent == Path("/Applications"):
    parser.error("use a workspace build")
if not re.fullmatch(r"Harper Plus for Mac( 测试版 .+)?\.app", app.name) or not (app / "Contents/MacOS/harper-desktop").is_file():
    parser.error("pass the built Harper Plus for Mac.app")
key = Path(os.environ.get("HARPER_VM_SSH_KEY", "")).expanduser()
if not key.is_file():
    parser.error("set HARPER_VM_SSH_KEY to the golden image's SSH private key file")
image = os.environ.get("HARPER_VM_IMAGE")
if not image:
    parser.error("set HARPER_VM_IMAGE to the golden image's Tart name")
out = Path(tempfile.mkdtemp(prefix=name + "-"))
print("Evidence:", out)
ssh = ["ssh", "-i", str(key), "-oBatchMode=yes", "-oIdentitiesOnly=yes",
       "-oConnectTimeout=3", "-oStrictHostKeyChecking=accept-new",
       "-oUserKnownHostsFile=" + str(out / "hosts"), "-oLogLevel=ERROR"]
config = '"$HOME/Library/Application Support/harper-desktop"'
local = "I has a apple and i recieve it yesterday."
original = "Yesterday we go to the office and meet the team."
corrected_one = original.replace(" go ", " went ")
corrected = corrected_one.replace(" meet ", " met ")
ids = ["com.apple.TextEdit", "com.google.Chrome", "com.anthropic.claudefordesktop",
       "com.microsoft.VSCode", "com.hnc.Discord"] + [f"test.harper.app{i}" for i in range(28)]
legacy = dict(dialect="American", debounce_ms=300, ignored_lints={"context_hashes": []},
              lint_config={}, auto_update=False, onboarding_state="ready",
              integrations=[dict(bundle_id=b, enabled=i < 4 or i % 2 == 0)
                            for i, b in enumerate(ids)])


def capacity():
    runs = sp.run(["pgrep", "-f", "tart run"], capture_output=True, text=True)
    if runs.returncode not in (0, 1):
        raise RuntimeError("cannot count VMs")
    vms = len(runs.stdout.splitlines())
    devices = sp.check_output(["xcrun", "simctl", "list", "devices", "booted", "-j"])
    sims = sum(len(group) for group in json.loads(devices)["devices"].values())
    print(f"Running VMs {vms}, booted simulators {sims}")
    if vms >= 2 or vms + sims / 4 + 1 > 3:
        sys.exit("Capacity exceeded, requeue later")


def guest(cmd, data=None, timeout=30):
    return sp.check_output(ssh + [target, cmd], input=data or b"", timeout=timeout)


def read_console(fd, state):
    # Drain Tart's terminal continuously, retaining only connection details and error class.
    try:
        with os.fdopen(fd, "rb") as console:
            for line in console:
                match = re.search(rb"vnc://[^\s]+", line)
                if match:
                    state["url"] = urlsplit(match[0].decode())
                if b"VZErrorDomain" in line or b"Internal Virtualization error" in line:
                    state["vz"] = True
    except OSError:
        pass


def boot():
    global target, process
    for attempt in range(2):
        capacity()
        state = {}
        master, slave = pty.openpty()
        process = sp.Popen(["tart", "run", name, "--no-graphics", "--no-clipboard",
                            "--vnc-experimental"], stdin=sp.DEVNULL, stdout=slave, stderr=slave)
        os.close(slave)
        reader = threading.Thread(target=read_console, args=(master, state), daemon=True)
        reader.start()
        deadline = time.monotonic() + 180
        while process.poll() is None:
            if deadline - time.monotonic() < 8:
                sys.exit("SSH timeout")
            try:
                ip = sp.check_output(["tart", "ip", name], stderr=sp.DEVNULL,
                                     text=True, timeout=2).strip()
                target = "admin@" + ip
                guest("true", timeout=4)
                if "url" in state:
                    ssh[ssh.index("-oConnectTimeout=3")] = "-oConnectTimeout=20"
                    return state["url"]
            except (sp.CalledProcessError, sp.TimeoutExpired):
                pass
            time.sleep(1)
        reader.join(2)
        if attempt or not state.get("vz"):
            sys.exit("VM exited during boot" + (" (VZ)" if state.get("vz") else ""))
        print("Virtualization failed, retrying in 60 seconds")
        time.sleep(60)


def install():
    guest(f'mkdir -p {config} && cd {config} && touch dictionary.txt && cat > config.json',
          json.dumps(legacy).encode())
    # VNC screenshots time out on a black or still screen. These run only in the guest.
    guest("defaults write com.apple.menuextra.clock ShowSeconds -bool true && "
          "defaults -currentHost write com.apple.screensaver idleTime 0 && "
          "{ killall ControlCenter SystemUIServer || true; "
          "nohup caffeinate -dimsu </dev/null >/dev/null 2>&1 & }")
    with sp.Popen(["tar", "-C", str(app.parent), "-cf", "-", app.name],
                  stdout=sp.PIPE) as archive:
        sp.run(ssh + [target, "mkdir -p ~/Applications && tar -xf - -C ~/Applications"],
               stdin=archive.stdout, check=True, timeout=120)
        if archive.wait():
            sys.exit("App transfer failed")
    guest(f"open ~/Applications/{shlex.quote(app.name)} && sleep 5 && pgrep -x harper-desktop")
    print("Installed and running in guest")


def shot(label):
    time.sleep(1.5)
    path = out / (label + ".png")
    screen.captureScreen(str(path))
    print(path)


def migration():
    saved = json.loads(guest(f"cat {config}/config.json"))
    return (saved.get("dialect") == "American" and saved.get("debounce_ms") == 300
            and saved.get("input_source_ids") == ["com.apple.keylayout.ABC"]
            and [(i["bundle_id"], i["enabled"]) for i in saved["integrations"]]
            == [(i["bundle_id"], i["enabled"]) for i in legacy["integrations"]])


# Run only in the guest. Never store headers or prompt text in the report.
mock = r"""
import json
from http.server import BaseHTTPRequestHandler, HTTPServer

go = 'Use the simple past (一般过去时) after "Yesterday".'
meet = 'The past form (过去式) of "meet" is "met".'
fix = dict(id=1, text="Yesterday we went to the office and met the team.", kind="grammar",
           why="Both verbs need the past tense (过去时).",
           changes=[dict(old="go", new="went", kind="grammar", why=go),
                    dict(old="meet", new="met", kind="grammar", why=meet)])

class Messages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path != "/field":
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(b'''<form><input autofocus size="80" spellcheck="false"></form>
<script>
const field = document.querySelector("input");
function record(event) { navigator.sendBeacon("/event/" + event); }
document.querySelector("form").onsubmit = e => { e.preventDefault(); record("submit"); };
field.onkeydown = e => { if (e.key === "Enter") record("enter"); };
field.oninput = () => {
  if (field.value === "I has a apple and i recieve it yesterday.") record("original");
  if (field.value === "I has a apple and i receive it yesterday.") record("edited");
};
</script>''')

    def do_POST(self):
        if self.path in ("/event/original", "/event/edited", "/event/submit", "/event/enter"):
            print(self.path, flush=True)
            self.send_response(204)
            self.end_headers()
            return
        try:
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            message, = body["messages"]
            valid = (self.path == "/v1/messages"
                     and self.headers.get_content_type() == "application/json"
                     and self.headers.get("anthropic-version") == "2023-06-01"
                     and self.headers.get("x-api-key") == "fixture"
                     and body["model"] == "claude-haiku-5-5" and body["max_tokens"] > 0
                     and body["system"][0]["text"] and message["role"] == "user")
            target = "Yesterday we go to the office and meet the team." in message["content"]
        except (ValueError, KeyError, TypeError, IndexError):
            valid = target = False
        if not valid:
            print("INVALID", flush=True)
            self.send_error(400)
            return
        if target:
            print("MATCH", flush=True)
        text = json.dumps(dict(fixes=[fix] if target else []))
        reply = dict(id="msg_mock", type="message", role="assistant", model=body["model"],
                     content=[dict(type="text", text=text)], stop_reason="end_turn",
                     usage=dict(input_tokens=16, output_tokens=24))
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(reply).encode())

HTTPServer(("127.0.0.1", 18761), Messages).serve_forever()
"""


def control(line):
    op, *params = line.split()
    if op in ("click", "move"):
        x, y = map(int, params)
        screen.mouseMove(x, y)
        if op == "click":
            screen.mousePress(1)
    elif op == "key":
        for key in params:
            screen.keyPress(key)
    elif op == "paste":
        guest("pbcopy", line[6:].encode())
        screen.keyPress("alt-v")  # alt is Command in Tart's VNC
    elif op in ("local", "ai", "pinyin", "type"):
        phrase = {"local": local, "ai": original, "pinyin": "jiu'xiang'zhe'yang"}.get(op, line[5:])
        for char in phrase:
            screen.keyPress("shift-" + char.lower() if char.isupper() else char)
            time.sleep(0.06)
    elif op == "open":
        actions = {
            "ax": "open 'x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility'",
            "wechat": "open https://z.weixin.qq.com/",
            "text": "open -a TextEdit",
            "chrome": "open https://www.google.com/chrome/",
            "claude": "open https://claude.ai/download",
            "code": "open https://code.visualstudio.com/download",
            "discord": "open https://discord.com/download",
            "field": "open -a 'Google Chrome' http://127.0.0.1:18761/field",
            "harper": f"open ~/Applications/{shlex.quote(app.name)}",
        }
        guest(actions[params[0]])
    elif op == "scroll":
        screen.mousePress(5 if params[0] == "down" else 4)
    elif op != "shot":
        print("Unknown action")


def read_selection():
    guest("pbcopy", b"")
    screen.keyPress("alt-a")
    time.sleep(0.3)
    screen.keyPress("alt-c")
    time.sleep(0.5)
    return guest("pbpaste").decode()


def full():
    guest("cat >/tmp/messages.py", mock.encode())
    guest("nohup /usr/bin/python3 /tmp/messages.py </dev/null >/tmp/checks 2>/dev/null &"
          " deadline=$((SECONDS + 30)); until nc -z 127.0.0.1 18761; do"
          " [ $SECONDS -lt $deadline ] || exit 1; sleep 0.5; done", timeout=60)
    routes = {"default": "com.apple.TextEdit", "chrome": "com.google.Chrome",
              "claude": "com.anthropic.claudefordesktop", "discord": "com.hnc.Discord",
              "alternative": "com.microsoft.VSCode"}
    stages = [
        ("migration", "Save an unrelated setting in Harper. Show General with ABC checked."),
        ("wechat", "TextEdit, WeChat IME, pinyin still composing, no Harper underline."),
        ("abc", "TextEdit, ABC, local sample. Check has, a, i and recieve."),
        ("off", "Uncheck ABC in Harper. Return to the same sentence. No lines."),
        ("on", "Recheck ABC. Return to TextEdit. All four lines restored."),
        ("reason", "Use the local mock. Hover go. Check go and meet are marked, went and its reason."),
        ("single", "Click went. Verify the edited text in TextEdit."),
        ("preview", "Restore the AI sample. Open Fix all. Verify both changes and reasons."),
        ("cancel", "Cancel. Verify unchanged text."),
        ("confirm", "Reopen Fix all and confirm. Verify edited text."),
        ("default", "TextEdit default handler"),
        ("chrome", "Chrome local form (open field)"),
        ("claude", "Claude unsent draft"),
        ("discord", "Discord unsent draft"),
        ("alternative", "VS Code default handler, optional"),
    ]
    failed = []
    for label, prompt in stages:
        print(label, prompt)
        if label in routes:
            print("Type local, click receive. Verify no submission. Use pass no-submit NOTE or skip REASON.")
        while True:
            line = input("action or pass/fail + observation > ").strip()
            if not line:
                continue
            verdict, _, note = line.partition(" ")
            if verdict == "skip":
                verdict = "未验证"
            if verdict in ("pass", "fail", "未验证") and note:
                shot(label)
                if label == "migration" and verdict != "未验证" and not migration():
                    verdict, note = "fail", "Persisted config mismatch. " + note
                if label == "reason" and verdict != "未验证":
                    checks = guest("cat /tmp/checks").splitlines()
                    if b"MATCH" not in checks or b"INVALID" in checks:
                        verdict, note = "fail", "Messages request check failed. " + note
                expected = {"single": corrected_one, "cancel": original, "confirm": corrected}
                if label in routes:
                    bundle = guest("osascript -l JavaScript -e 'ObjC.import(\"AppKit\"); "
                                   "$.NSWorkspace.sharedWorkspace.frontmostApplication.bundleIdentifier.js'").decode().strip()
                    expected[label] = local.replace("recieve", "receive")
                    if verdict == "pass" and (bundle != routes[label] or not note.startswith("no-submit ")):
                        verdict, note = "fail", "Wrong application or missing submission check. " + note
                    if label == "chrome" and verdict == "pass":
                        events = guest("cat /tmp/checks").splitlines()
                        submitted = b"/event/submit" in events or b"/event/enter" in events
                        if submitted or not all(b"/event/" + e in events for e in (b"original", b"edited")):
                            verdict = "fail"
                        note = f"submit_or_enter={submitted} " + note
                    note = f"frontmost={bundle} expected={routes[label]} " + note
                if verdict == "pass" and label in expected and read_selection() != expected[label]:
                    verdict, note = "fail", "Copied text mismatch. " + note
                print(label, verdict, note)
                with (out / "report.txt").open("a") as report:
                    print(label, verdict, note, file=report)
                if verdict == "fail" or (verdict == "未验证" and label != "alternative"):
                    failed.append(label)
                break
            try:
                control(line)
            except (KeyError, ValueError, IndexError, sp.CalledProcessError):
                print("Action failed, check the screen and retry")
            shot("current")
    if failed:
        sys.exit("Failed or unverified: " + ", ".join(failed))


def interrupt(signum, frame):
    sys.exit(128 + signum)


process = None
capacity()
sp.run(["tart", "clone", image, name], check=True)
try:
    for sig in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupt)
    url = boot()
    screen = api.connect(f"127.0.0.1::{url.port}", password=url.password, timeout=15)
    install()
    time.sleep(12)  # Allow WebKit to paint after a cold boot.
    shot("smoke")
    if args.full:
        full()
finally:
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, signal.SIG_IGN)
    if process and process.poll() is None:
        try:
            sp.run(["tart", "stop", name], timeout=90, check=True)
            process.wait(timeout=30)
        except (sp.CalledProcessError, sp.TimeoutExpired):
            process.terminate()
            process.wait(timeout=30)
    sp.run(["tart", "delete", name], check=True)
    print("Removed", name)
    api.shutdown()
PY
