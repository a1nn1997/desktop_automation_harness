#!/usr/bin/env python3
"""End-to-end conversation-memory checks for the Harness CLI.

Everything runs in temporary directories against a loopback model fixture; no
user session, configuration or remote provider is touched.

    python3 scripts/e2e_memory.py [--bin target/release/harness] [--iterations 20]
"""
import argparse, json, signal, subprocess, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ap = argparse.ArgumentParser()
ap.add_argument("--bin", default="target/release/harness")
ap.add_argument("--iterations", type=int, default=20)
ap.add_argument("--payloads", help="write sanitized (synthetic) follow-up payloads here")
opts = ap.parse_args()
BIN = str(Path(opts.bin).resolve())

requests, failed, payloads = [], [], []
state = {"delay": 0.0, "tool": False}


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *a): pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(req)
        time.sleep(state["delay"])
        users = [m for m in req["messages"] if m["role"] == "user"]
        text = str(users[-1]["content"]) if users else ""
        msg, reason = {"role": "assistant", "content": "reply to " + text[:60]}, "stop"
        if state["tool"] and req["messages"][-1]["role"] != "tool":
            msg = {"role": "assistant", "content": None, "tool_calls": [{
                "id": "call-" + text[-8:], "type": "function",
                "function": {"name": "read_file", "arguments": json.dumps({"path": "note.txt"})}}]}
            reason = "tool_calls"
        body = json.dumps({"id": "t", "object": "chat.completion", "created": 1, "model": "fixture",
                           "choices": [{"index": 0, "message": msg, "finish_reason": reason}],
                           "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}}).encode()
        try:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass


def check(label, ok, detail=""):
    if not ok: failed.append(label)
    print("PASS" if ok else "FAIL", label, "|", detail, flush=True)


class Env:
    def __init__(self, port, **harness):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name)
        self.root = base / "ws"; self.root.mkdir()
        (self.root / "note.txt").write_text("TOOL_RESULT_NOTE")
        self.data = base / "data"
        self.cfg = base / "cfg.json"
        self.port = port
        self.configure(**harness)

    def configure(self, **harness):
        h = dict(base_url=f"http://127.0.0.1:{self.port}/v1", model="fixture", api_key="fixture",
                 auto_discover_local=False, request_timeout_secs=20, compaction_backend="native")
        h.update(harness)
        self.cfg.write_text(json.dumps(dict(data_dir=str(self.data), freefall=dict(enabled=False), harness=h)))

    def cmd(self, *args): return [BIN, "--config", str(self.cfg), *args]

    def cli(self, *args, stdin=""):
        return subprocess.run(self.cmd(*args), input=stdin, text=True, capture_output=True, timeout=90, cwd=self.root)

    def prompt(self, text, sid=None):
        p = self.cli(*(["-r", sid] if sid else []), "-p", text, "--format", "json")
        try: return p, json.loads(p.stdout)
        except ValueError: return p, {}

    def export(self, sid): return json.loads(self.cli("session", "export", sid).stdout)

    def file(self, sid): return next(self.data.rglob(f"{sid}.json"))


def convo(req): return [m for m in req["messages"] if m["role"] != "system"]
def count(value, marker):
    return sum(m["role"] == "user" and marker in json.dumps(m["content"]) for m in value)
def protocol_ok(msgs):
    """Every tool result directly follows the assistant call that requested it."""
    open_ids = set()
    for m in msgs:
        if m["role"] == "tool":
            if m["tool_call_id"] not in open_ids: return False
            open_ids.discard(m["tool_call_id"])
        else:
            if open_ids: return False
            open_ids = {c["id"] for c in m.get("tool_calls") or []}
    return not open_ids


def follow_up(env, sid, text="FOLLOWUP"):
    requests.clear()
    p, _ = env.prompt(text, sid)
    return p, convo(requests[0]) if requests else []


def concurrent(env, sid, markers):
    state["delay"] = 0.25
    with ThreadPoolExecutor(len(markers)) as pool:
        runs = list(pool.map(lambda m: env.prompt(m, sid), markers))
    state["delay"] = 0.0
    return runs


server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
server.request_queue_size = 64
threading.Thread(target=server.serve_forever, daemon=True).start()
port = server.server_port

# E2E-01 concurrent recall
good = 0
for i in range(opts.iterations):
    env = Env(port)
    _, r = env.prompt("BASE_001"); sid = r["session_id"]
    env.prompt("SEQ_111", sid)
    marks = ["CONC_AAA", "CONC_BBB"]
    runs = concurrent(env, sid, marks)
    exported = env.export(sid)["messages"]
    _, msgs = follow_up(env, sid)
    _, again = follow_up(env, sid, "AFTER_RESTART")
    every = ["BASE_001", "SEQ_111", *marks]
    ok = (all(p.returncode == 0 for p, _ in runs)
          and all(count(exported, m) == 1 for m in every)
          and all(count(msgs, m) == 1 for m in every)
          and all(count(again, m) == 1 for m in [*every, "FOLLOWUP"]))
    good += ok
    if i == 0: payloads.append({"test": "E2E-01", "messages": msgs})
check("E2E-01 concurrent recall", good == opts.iterations, f"{good}/{opts.iterations} iterations")

# E2E-02 multi-writer, with tool calls
for writers in (2, 4, 8, 16):
    env = Env(port)
    _, r = env.prompt("BASE"); sid = r["session_id"]
    marks = [f"W{writers}_{i:03d}X" for i in range(writers)]
    state["tool"] = True
    t0 = time.time(); runs = concurrent(env, sid, marks); took = time.time() - t0
    state["tool"] = False
    rec = env.export(sid)
    _, msgs = follow_up(env, sid)
    acked = [m for m, (p, _) in zip(marks, runs) if p.returncode == 0]
    check(f"E2E-02 {writers} writers", len(acked) == writers
          and all(count(rec["messages"], m) == 1 and count(msgs, m) == 1 for m in acked)
          and protocol_ok(msgs) and rec["usage"]["total_tokens"] == 14 * (1 + 2 * writers),
          f"acked={len(acked)} recalled={sum(count(msgs, m) == 1 for m in acked)} "
          f"tool_protocol={protocol_ok(msgs)} tokens={rec['usage']['total_tokens']} {took:.2f}s")

# E2E-03a long conversation, large window: nothing may vanish without a summary
env = Env(port, context_window_tokens=131072)
_, r = env.prompt("ORIGINAL_OBJECTIVE ship the parser"); sid = r["session_id"]
for i in range(1, 60): env.prompt(f"turn {i:03d}", sid)
_, msgs = follow_up(env, sid)
check("E2E-03a 60 turns under budget keep the objective", "ORIGINAL_OBJECTIVE" in json.dumps(msgs), f"projection={len(msgs)}")

# E2E-03b long conversation, small window
env = Env(port, context_window_tokens=16000, context_input_budget_tokens=12000, context_output_reserve_tokens=512)
_, r = env.prompt("Goal: ORIGINAL_OBJECTIVE ship the parser"); sid = r["session_id"]
for i in range(1, 100):
    text = "Correction: you must use LATEST_RULE_77 instead" if i == 70 else f"turn {i:03d} " + "detail " * 90
    env.prompt(text, sid)
rec = env.export(sid); ctx = rec["context"]
_, msgs = follow_up(env, sid)
blob = json.dumps(msgs)
check("E2E-03b 100 turns with compaction", len(ctx["compactions"]) >= 3 and "ORIGINAL_OBJECTIVE" in blob
      and "LATEST_RULE_77" in blob and count(msgs, "turn 099") == 1 and len(rec["messages"]) == 200
      and len(ctx["history"]) == 200,
      f"compactions={len(ctx['compactions'])} objective={'ORIGINAL_OBJECTIVE' in blob} correction={'LATEST_RULE_77' in blob} "
      f"projection={len(msgs)} history={len(ctx['history'])} messages={len(rec['messages'])}")

# E2E-10 repair of an already divergent projection + idempotence
env = Env(port)
_, r = env.prompt("BASE"); sid = r["session_id"]
for m in ("LOST_MIDDLE", "KEPT_AFTER"): env.prompt(m, sid)
path = env.file(sid); rec = json.loads(path.read_text()); c = rec["context"]
drop = [i for i, e in enumerate(c["history"]) if "LOST_MIDDLE" in json.dumps(e["message"])]
for key in ("history", "projection", "projection_spans"):
    c[key] = [v for i, v in enumerate(c[key]) if i not in drop]
for e in c["history"]: e.pop("turn_ref", None)          # previous schema
c.pop("context_revision", None)
path.write_text(json.dumps(rec))
_, msgs = follow_up(env, sid)
order = [m["content"] for m in msgs if m["role"] == "user"]
_, again = follow_up(env, sid, "AGAIN")
check("E2E-10 divergent legacy projection repaired", order == ["BASE", "LOST_MIDDLE", "KEPT_AFTER", "FOLLOWUP"]
      and all(count(again, m) == 1 for m in order), str(order))
rec = json.loads(path.read_text()); rec.pop("context"); path.write_text(json.dumps(rec))
_, msgs = follow_up(env, sid, "NO_CONTEXT")
check("E2E-10 pre-context schema loads", all(count(msgs, m) == 1 for m in [*order, "AGAIN"]), f"{len(msgs)} messages")

# E2E-06 writer killed during inference
env = Env(port)
_, r = env.prompt("BASE"); sid = r["session_id"]
state["delay"] = 3
p = subprocess.Popen(env.cmd("-r", sid, "-p", "KILLED_TURN", "--format", "json"), cwd=env.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(0.8); p.send_signal(signal.SIGKILL); p.wait(); state["delay"] = 0
p, msgs = follow_up(env, sid)
check("E2E-06 killed writer leaves a usable session", p.returncode == 0 and count(msgs, "BASE") == 1 and protocol_ok(msgs)
      and count(msgs, "KILLED_TURN") == 0, f"{[m['role'] for m in msgs]}")

# MEM-21 undo must not erase another process's committed turn; redo restores
env = Env(port)
_, r = env.prompt("BASE"); sid = r["session_id"]
repl = subprocess.Popen(env.cmd("-r", sid), cwd=env.root, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
def say(line, pause=1.0): repl.stdin.write(line + "\n"); repl.stdin.flush(); time.sleep(pause)
time.sleep(0.5); say("REPL_OWN")
env.prompt("FOREIGN_TURN", sid)
say("/undo")
after_undo = env.export(sid)["messages"]
say("/redo")
after_redo = env.export(sid)["messages"]
requests.clear(); say("REPL_NEXT"); msgs = convo(requests[0]) if requests else []
say("/exit", 0.2); repl.stdin.close(); repl.wait(10)
check("MEM-21 undo keeps concurrent turns", count(after_undo, "FOREIGN_TURN") == 1 and count(after_undo, "REPL_OWN") == 0,
      f"foreign={count(after_undo, 'FOREIGN_TURN')} own={count(after_undo, 'REPL_OWN')}")
check("MEM-21 redo restores once", count(after_redo, "REPL_OWN") == 1 and count(after_redo, "FOREIGN_TURN") == 1,
      f"foreign={count(after_redo, 'FOREIGN_TURN')} own={count(after_redo, 'REPL_OWN')}")
check("MEM-19 live session sees external turns", count(msgs, "FOREIGN_TURN") == 1 and count(msgs, "REPL_OWN") == 1,
      f"foreign={count(msgs, 'FOREIGN_TURN')} own={count(msgs, 'REPL_OWN')}")

# MEM-21 undo after compaction keeps the committed history
env = Env(port)
_, r = env.prompt("OLDEST_TURN " + "x" * 800); sid = r["session_id"]
for i in range(5): env.prompt(f"mid{i} " + "y" * 800, sid)
env.cli("-r", sid, stdin="/compact\n/exit\n")
env.cli("-r", sid, stdin="/undo\n/exit\n")
rec = env.export(sid)
check("MEM-21 undo after compaction keeps history", count(rec["messages"], "OLDEST_TURN") == 1 and len(rec["messages"]) == 10
      and rec["messages"][0]["content"].startswith("OLDEST_TURN"), f"messages={len(rec['messages'])}")

# MEM-14 workspace isolation
env = Env(port)
env.prompt("SECRET_WS_A")
other = env.root.parent / "other"; other.mkdir()
requests.clear()
subprocess.run(env.cmd("-c", "-p", "hello", "--format", "json"), cwd=other, capture_output=True, text=True, input="", timeout=30)
check("MEM-14 workspace isolation", requests and "SECRET_WS_A" not in json.dumps(requests), f"requests={len(requests)}")

# E2E-08 model switching and oversized input
env = Env(port, context_window_tokens=131072)
_, r = env.prompt("Goal: KEEP_OBJECTIVE"); sid = r["session_id"]
for i in range(30): env.prompt(f"turn {i} " + "lorem ipsum " * 60, sid)
rows = []
for window in (131072, 65536, 32768, 16384, 8192, 4096, 131072):
    env.configure(context_window_tokens=window, context_output_reserve_tokens=512)
    p, _ = follow_up(env, sid, f"window {window}")
    size = len(json.dumps(requests[0]["messages"]) + json.dumps(requests[0].get("tools") or [])) // 4
    rows.append((window, p.returncode == 0 and size <= window - 512 and "KEEP_OBJECTIVE" in json.dumps(requests[0])))
check("E2E-08 model window switching", all(ok for _, ok in rows) and len(env.export(sid)["messages"]) == 2 * 38, str(rows))
env.configure(context_window_tokens=8192, context_output_reserve_tokens=512)
p, msgs = follow_up(env, sid, "HUGE " + "word " * 20000)
check("E2E-08 oversized input is refused, not cut", p.returncode != 0 and not msgs and "too large for the model context" in p.stdout + p.stderr
      and count(env.export(sid)["messages"], "HUGE") == 0, f"exit={p.returncode} requests={len(requests)}")

if opts.payloads: Path(opts.payloads).write_text(json.dumps(payloads, indent=2))
print(len(failed), "failed checks", failed)
sys.exit(bool(failed))
