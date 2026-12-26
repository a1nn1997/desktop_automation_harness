#!/usr/bin/env python3
"""Desktop checks for drafts and CLI/UI synchronization on a private X display.

Needs a display nobody else uses (for example `Xvfb :77 -screen 0 1280x860x24`),
xdotool and Pillow. Input is only ever sent to the display given by --display.

    python3 scripts/e2e_desktop.py --display :77 --shots docs/screenshots
"""
import argparse, ctypes, json, os, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from PIL import Image

ap = argparse.ArgumentParser()
ap.add_argument("--display", required=True)
ap.add_argument("--bin-dir", default="target/release")
ap.add_argument("--shots", default="docs/screenshots")
ap.add_argument("--prefix", default="ui-09")
opts = ap.parse_args()
if opts.display in (":0", os.environ.get("DISPLAY")):
    sys.exit("refusing to send input to the active desktop")
BIN, SHOTS = Path(opts.bin_dir).resolve(), Path(opts.shots)
SHOTS.mkdir(parents=True, exist_ok=True)
requests, failed = [], []


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *a): pass

    def do_GET(self):
        self.reply({"object": "list", "data": [{"id": "fixture", "object": "model"}]})

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(req)
        user = [m for m in req["messages"] if m["role"] == "user"][-1]["content"]
        self.reply({"id": "t", "object": "chat.completion", "created": 1, "model": "fixture",
                    "choices": [{"index": 0, "finish_reason": "stop",
                                 "message": {"role": "assistant", "content": f"reply to {user}"}}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}})

    def reply(self, value):
        body = json.dumps(value).encode()
        self.send_response(200); self.send_header("Content-Type", "application/json"); self.end_headers()
        self.wfile.write(body)


class XImage(ctypes.Structure):
    _fields_ = [("width", ctypes.c_int), ("height", ctypes.c_int), ("xoffset", ctypes.c_int), ("format", ctypes.c_int),
                ("data", ctypes.POINTER(ctypes.c_char)), ("byte_order", ctypes.c_int), ("unit", ctypes.c_int),
                ("bit_order", ctypes.c_int), ("pad", ctypes.c_int), ("depth", ctypes.c_int),
                ("bytes_per_line", ctypes.c_int)]


x11 = ctypes.CDLL("libX11.so.6")
x11.XOpenDisplay.restype = ctypes.c_void_p
x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]; x11.XDefaultRootWindow.restype = ctypes.c_ulong
x11.XGetImage.restype = ctypes.POINTER(XImage)
x11.XGetImage.argtypes = [ctypes.c_void_p, ctypes.c_ulong] + [ctypes.c_int] * 2 + [ctypes.c_uint] * 2 + [ctypes.c_ulong, ctypes.c_int]
dpy = x11.XOpenDisplay(opts.display.encode())


def xdo(*args):
    return subprocess.run(["xdotool", *map(str, args)], env={**os.environ, "DISPLAY": opts.display},
                          capture_output=True, text=True).stdout

W, H = map(int, xdo("getdisplaygeometry").split())


def shot(name):
    im = x11.XGetImage(dpy, x11.XDefaultRootWindow(dpy), 0, 0, W, H, 0xFFFFFFFF, 2).contents
    img = Image.frombuffer("RGB", (W, H), ctypes.string_at(im.data, im.bytes_per_line * H), "raw", "BGRX", im.bytes_per_line, 1)
    path = SHOTS / f"{opts.prefix}-{name}.png"; img.save(path); return img


def click(x, y, pause=0.7):
    xdo("mousemove", x, y); time.sleep(0.15); xdo("click", 1); time.sleep(pause)


def type_text(text): xdo("type", "--delay", "25", text); time.sleep(0.5)


def check(label, ok, detail=""):
    if not ok: failed.append(label)
    print("PASS" if ok else "FAIL", label, "|", detail, flush=True)


tmp = tempfile.TemporaryDirectory(); base = Path(tmp.name)
server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
threading.Thread(target=server.serve_forever, daemon=True).start()
ws = base / "ws"; ws.mkdir(); cfg = base / "cfg.json"
cfg.write_text(json.dumps(dict(data_dir=str(base / "data"), freefall=dict(enabled=False), harness=dict(
    base_url=f"http://127.0.0.1:{server.server_port}/v1", model="fixture", api_key="fixture",
    auto_discover_local=False, compaction_backend="native"))))
env = {**os.environ, "DISPLAY": opts.display, "WINIT_UNIX_BACKEND": "x11", "LIBGL_ALWAYS_SOFTWARE": "1"}
env.pop("WAYLAND_DISPLAY", None)


def start_ui():
    p = subprocess.Popen([str(BIN / "harness-ui"), "--config", str(cfg), "--workspace", str(ws)], env=env,
                         stdout=subprocess.DEVNULL, stderr=open(base / "ui.log", "ab"), stdin=subprocess.DEVNULL)
    time.sleep(4)
    win = xdo("search", "--onlyvisible", "--pid", p.pid).split()
    if win:
        xdo("windowmove", win[-1], 0, 0); xdo("windowsize", win[-1], W, H); xdo("windowfocus", win[-1]); time.sleep(1)
    return p


def stop_ui(p): p.terminate(); p.wait(10)


def cli(*args):
    return subprocess.run([str(BIN / "harness"), "--config", str(cfg), *args, "--format", "json"], cwd=ws,
                          capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=30)


def sent(marker, req=None): return marker in json.dumps(req if req is not None else requests)
def export(sid): return json.loads(subprocess.run([str(BIN / "harness"), "--config", str(cfg), "session", "export", sid], cwd=ws,
                                                  capture_output=True, text=True, stdin=subprocess.DEVNULL).stdout)
def user_count(req, marker): return sum(m["role"] == "user" and marker in str(m["content"]) for m in req["messages"])


# Layout at 1280x860 with the default sidebar.
NEW = (138, 86)
ROWS = [(90, 448), (90, 480), (90, 512)]      # session list, most recent first
HERO, CHAT = (700, 430), (700, 765)


def main():
    sid = json.loads(cli("-p", "SESSION_A first").stdout)["session_id"]
    ui = start_ui()
    # The first row is always the "New Session" draft.
    click(*ROWS[1]); click(*CHAT); type_text("UNSENT_ONLY_A"); shot("1-draft-in-a")
    click(*NEW); shot("2-new-session")
    requests.clear()
    click(*HERO); type_text("MESSAGE_FOR_B"); xdo("key", "ctrl+z"); time.sleep(0.2); xdo("key", "ctrl+shift+z"); time.sleep(0.2)
    xdo("key", "Return"); time.sleep(2); shot("3-session-b")
    users = [m["content"] for m in requests[0]["messages"] if m["role"] == "user"] if requests else []
    check("E2E-04 new session starts empty", users == ["MESSAGE_FOR_B"], f"provider saw {users}")
    check("E2E-04 payload excludes the other draft", bool(requests) and not sent("UNSENT_ONLY_A"), f"requests={len(requests)}")
    click(*ROWS[2]); shot("4-back-in-a")
    check("E2E-04 drafts are never auto-submitted", not sent("UNSENT_ONLY_A"))
    requests.clear(); click(*CHAT); xdo("key", "End"); type_text("_SENT"); xdo("key", "Return"); time.sleep(2)
    last = requests[-1] if requests else {"messages": []}
    check("E2E-04 returning to A restores its draft", user_count(last, "UNSENT_ONLY_A_SENT") == 1
          and user_count(last, "SESSION_A first") == 1 and not sent("MESSAGE_FOR_B"),
          str([m["content"] for m in last["messages"] if m["role"] == "user"]))

    # E2E-05: the CLI extends the conversation that is open in the UI.
    cli("-r", sid, "-p", "FROM_CLI")
    requests.clear(); click(*CHAT); type_text("FROM_UI"); xdo("key", "Return"); time.sleep(2); shot("5-cli-turn-visible")
    marks = ["SESSION_A first", "UNSENT_ONLY_A_SENT", "FROM_CLI", "FROM_UI"]
    last = requests[-1] if requests else {"messages": []}
    check("E2E-05 open UI session sees CLI turns", all(user_count(last, m) == 1 for m in marks), str([user_count(last, m) for m in marks]))
    stop_ui(ui)
    requests.clear(); cli("-r", sid, "-p", "CLI_AFTER_RESTART"); from_cli = requests[-1]
    ui = start_ui(); click(*ROWS[1]); click(*CHAT)
    requests.clear(); type_text("UI_AFTER_RESTART"); xdo("key", "Return"); time.sleep(2); shot("6-after-restart")
    from_ui = requests[-1] if requests else {"messages": []}
    chat = lambda req: [(m["role"], m["content"]) for m in req["messages"] if m["role"] != "system"]
    check("E2E-05 both applications use equivalent context", all(user_count(from_cli, m) == 1 for m in marks)
          and chat(from_ui)[:len(chat(from_cli))] == chat(from_cli), f"cli={len(chat(from_cli))} ui={len(chat(from_ui))} messages")
    check("E2E-05 history has every turn once", [sum(m["content"] == t for m in export(sid)["messages"])
          for t in [*marks, "CLI_AFTER_RESTART", "UI_AFTER_RESTART"]] == [1] * 6)
    stop_ui(ui)
    print(len(failed), "failed checks", failed)
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
