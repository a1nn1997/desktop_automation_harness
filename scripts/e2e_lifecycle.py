#!/usr/bin/env python3
"""End-to-end checks for piped input, crash recovery, background subagents,
images/attachments, token reporting and log events of the Harness CLI.

Uses temporary directories and a loopback model fixture only.

    python3 scripts/e2e_lifecycle.py [--bin target/release/harness] [--kills 60]
"""
import argparse, base64, json, os, random, re, signal, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ap = argparse.ArgumentParser()
ap.add_argument("--bin", default="target/release/harness")
ap.add_argument("--kills", type=int, default=200)
opts = ap.parse_args()
BIN = str(Path(opts.bin).resolve())
requests, failed = [], []
script = {"fn": lambda req: "ok"}


def call(name, **args):
    return {"role": "assistant", "content": None, "tool_calls": [
        {"id": f"c{random.random()}", "type": "function", "function": {"name": name, "arguments": json.dumps(args)}}]}


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *a): pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(req)
        out = script["fn"](req)
        usage = {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}
        if isinstance(out, tuple): out, usage = out
        msg = out if isinstance(out, dict) else {"role": "assistant", "content": out}
        body = json.dumps({"id": "t", "object": "chat.completion", "created": 1, "model": "fixture", "choices": [
            {"index": 0, "message": msg, "finish_reason": "tool_calls" if msg.get("tool_calls") else "stop"}], "usage": usage}).encode()
        try:
            self.send_response(200); self.send_header("Content-Type", "application/json"); self.end_headers(); self.wfile.write(body)
        except OSError: pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
threading.Thread(target=server.serve_forever, daemon=True).start()


def check(label, ok, detail=""):
    if not ok: failed.append(label)
    print("PASS" if ok else "FAIL", label, "|", detail, flush=True)


class Env:
    def __init__(self, agents=None, **harness):
        self.tmp = tempfile.TemporaryDirectory(); base = Path(self.tmp.name)
        self.root = base / "ws"; self.root.mkdir(); self.data = base / "data"; self.cfg = base / "cfg.json"
        h = dict(base_url=f"http://127.0.0.1:{server.server_port}/v1", model="fixture", api_key="fixture",
                 auto_discover_local=False, request_timeout_secs=20, compaction_backend="native",
                 context_window_tokens=131072); h.update(harness)
        self.cfg.write_text(json.dumps(dict(data_dir=str(self.data), freefall=dict(enabled=False), harness=h, agents=agents or {})))

    def cmd(self, *a): return [BIN, "--config", str(self.cfg), *a]
    def run(self, *a, **kw):
        kw.setdefault("stdin", subprocess.DEVNULL)
        if "input" in kw: kw.pop("stdin")
        return subprocess.run(self.cmd(*a), cwd=self.root, capture_output=True, text=True, timeout=120, **kw)
    def ask(self, text, sid=None, *a): return json.loads(self.run(*(["-r", sid] if sid else []), *a, "-p", text, "--format", "json").stdout)
    def repl(self, sid=None): return subprocess.Popen(self.cmd(*(["-r", sid] if sid else [])), cwd=self.root, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    def export(self, sid): return json.loads(self.run("session", "export", sid).stdout)
    def file(self, sid): return next(self.data.rglob(f"{sid}.json"))


def last_user(req): return str([m for m in req["messages"] if m["role"] == "user"][-1]["content"])
def tail_role(req): return req["messages"][-1]["role"]
def rss(pid): return int(re.search(r"VmRSS:\s+(\d+)", Path(f"/proc/{pid}/status").read_text())[1]) // 1024


# ---- CLI-10 ------------------------------------------------------------------
env = Env()
for label, args in (("run", ["run", "HELLO"]), ("-p", ["-p", "HELLO"])):
    r, w = os.pipe(); requests.clear(); t0 = time.time()
    p = subprocess.Popen(env.cmd(*args), cwd=env.root, stdin=r, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True); os.close(r)
    try: out, err = p.communicate(timeout=30)
    except subprocess.TimeoutExpired: p.kill(); out, err = p.communicate(); err = "HUNG"
    os.close(w)
    check(f"CLI-10 {label} with an open silent pipe", p.returncode == 0 and len(requests) == 1 and last_user(requests[0]) == "HELLO",
          f"{time.time() - t0:.1f}s {err.strip()[:60]}")
t0 = time.time(); env.run("-p", "HELLO"); took = time.time() - t0
check("CLI-10 /dev/null adds no wait", took < 2, f"{took:.2f}s")
requests.clear(); env.run("-p", "HELLO", input="PIPED\nलाइन")
check("CLI-10 piped input is kept", "<stdin>\nPIPED\nलाइन\n</stdin>" in last_user(requests[0]))
requests.clear(); p = subprocess.run(["bash", "-c", '(echo ONE; sleep 4; echo TWO) | "$0" "$@"', *env.cmd("-p", "HELLO")], cwd=env.root, capture_output=True, text=True, timeout=60)
check("CLI-10 slow producer is read to the end", "ONE\nTWO" in last_user(requests[0]))
requests.clear(); p = subprocess.run(["bash", "-c", '(sleep 5; echo LATE) | "$0" "$@"', *env.cmd("run")], cwd=env.root, capture_output=True, text=True, timeout=60)
check("CLI-10 without a prompt stdin is awaited", p.returncode == 0 and last_user(requests[0]).strip() == "LATE")
f = env.root.parent / "in.txt"; f.write_text("FROM_FILE"); requests.clear()
with f.open() as h: env.run("-p", "HELLO", stdin=h)
check("CLI-10 redirected file", "FROM_FILE" in last_user(requests[0]))

# ---- UI-12 (shared token accounting) -----------------------------------------
(env.root / "note.txt").write_text("NOTE")
script["fn"] = lambda q: "done" if tail_role(q) == "tool" else call("read_file", path="note.txt")
r = env.ask("read it")
u = r["usage"]; ev = [e for e in env.export(r["session_id"])["events"] if e["type"] == "turn_completed"][-1]["data"]["usage_delta"]
check("UI-12 two requests of four tokens", u["output_tokens"] == 8 and u.get("final_response_output_tokens", "absent") == 4
      and ev["completion_tokens"] == 8 and ev.get("final_completion_tokens") == 4, json.dumps(u))
script["fn"] = lambda q: ("done", {}) if tail_role(q) == "tool" else call("read_file", path="note.txt")
u = env.ask("read it")["usage"]
check("UI-12 omitted final usage is not invented", u["output_tokens"] == 4 and u.get("final_response_output_tokens", "absent") is None, json.dumps(u))
script["fn"] = lambda q: "ok"

# ---- Crash recovery ----------------------------------------------------------
env = Env(); sid = json.loads(env.run("-p", "BASE", "--format", "json", input="x" * 400_000).stdout)["session_id"]
acked, corrupt, leftovers = ["BASE"], 0, 0
for i in range(opts.kills):
    mark = f"CRASH_{i:03d}"
    p = subprocess.Popen(env.cmd("-r", sid, "-p", mark, "--format", "json"), cwd=env.root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    try: out, _ = p.communicate(timeout=random.uniform(0.005, 0.12))
    except subprocess.TimeoutExpired: p.send_signal(signal.SIGKILL); out, _ = p.communicate()
    try:
        if json.loads(out)["subtype"] == "success": acked.append(mark)
    except (ValueError, KeyError): pass
    leftovers += len([x for x in env.data.rglob(".*.json.tmp-*")])
    try: json.loads(env.file(sid).read_text())
    except ValueError: corrupt += 1
requests.clear(); p = env.run("-r", sid, "-p", "AFTER", "--format", "json")
rec = env.export(sid); seen = json.dumps(requests[0]["messages"]) if requests else ""
lost = [m for m in acked if sum(x["role"] == "user" and str(x["content"]).startswith(m) for x in rec["messages"]) != 1 or m not in seen]
check(f"Crash recovery: {opts.kills} random kills", p.returncode == 0 and not corrupt and not lost and 0 < len(acked) - 1 < opts.kills,
      f"acknowledged={len(acked) - 1} killed={opts.kills - len(acked) + 1} corrupt={corrupt} lost={lost}")
(env.file(sid).parent / f".{sid}.json.tmp-999999-0").write_text('{"messages":["PRIVATE')
env.run("-r", sid, "-p", "CLEAN")
check("Crash recovery: partial files are removed", not list(env.data.rglob(".*.json.tmp-*")), f"seen during kills: {leftovers}")

# ---- Background subagents ----------------------------------------------------
def agent_env(body):
    e = Env(); sh = e.root.parent / "agent.sh"; sh.write_text(f"#!/bin/sh\n{body}\n"); sh.chmod(0o755)
    c = json.loads(e.cfg.read_text()); c["agents"] = dict(program=str(sh), use_opencode_flags=False)
    c["permission_mode"] = "bypassPermissions"; e.cfg.write_text(json.dumps(c)); return e
def say(p, line, pause): p.stdin.write(line + "\n"); p.stdin.flush(); time.sleep(pause)

env = agent_env('sleep 1; echo "RESULT_OF $1"')
def launch(q):
    return call("subagent", description="side task", prompt="SIDE_TASK") if "subagent" in last_user(q) and tail_role(q) != "tool" else "ok"
script["fn"] = launch; requests.clear()
p = env.repl(); time.sleep(1); say(p, "start a subagent please", 3)
started = "running" in json.dumps(requests[-1]["messages"][-1]); requests.clear()
say(p, "what happened", 1.5); first = last_user(requests[0]); say(p, "and now", 1.5); second = last_user(requests[-1]); history = json.dumps(requests[-1]["messages"])
check("Subagents: finished result reaches the next message", started and "RESULT_OF SIDE_TASK" in first, f"started={started}")
check("Subagents: result is delivered once", "RESULT_OF" not in second and history.count("RESULT_OF SIDE_TASK") == 1)
check("Subagents: output is never a system message", not any("RESULT_OF" in str(m["content"]) for m in requests[-1]["messages"] if m["role"] == "system"))
say(p, "/exit", 0.5); p.wait(10)

env = agent_env('echo "RESULT_OF $1"'); requests.clear()
def late(q):
    if tail_role(q) == "tool":
        n = sum(m["role"] == "tool" for m in q["messages"])
        if n == 1: time.sleep(7); return call("wait_agent", timeout_ms=3000)
        if n == 2: return call("wait_agent", timeout_ms=300)
        return "ok"
    return call("subagent", description="side task", prompt="LATE_TASK")
script["fn"] = late; env.ask("use a subagent and wait_agent")
tools = [str(m["content"]) for m in requests[-1]["messages"] if m["role"] == "tool"]
check("Subagents: wait_agent reports a run that finished long ago, once", len(tools) == 3 and "RESULT_OF LATE_TASK" in tools[1] and "RESULT_OF" not in tools[2], str([t[:40] for t in tools]))

env = agent_env('sleep 777 & echo $! > "$PWD/child.pid"; wait'); script["fn"] = launch
env.ask("start a subagent please"); time.sleep(0.5); pid = int((env.root / "child.pid").read_text())
alive = Path(f"/proc/{pid}").exists() and ") Z " not in Path(f"/proc/{pid}/stat").read_text()
if alive: os.kill(pid, 9)
check("Subagents: no orphan processes after exit", not alive, f"pid {pid}")

# ---- Images and attachments --------------------------------------------------
env = Env(); img = b"\x89PNG\r\n\x1a\n" + os.urandom(8 * 1024 * 1024); (env.root / "big.png").write_bytes(img)
script["fn"] = lambda q: "ok" if tail_role(q) == "tool" else call("read_image", file_path="big.png")
p = env.repl(); time.sleep(1); requests.clear(); samples = []
for i in range(24):
    n = len(requests); say(p, f"read_image number {i}", 0)
    while len(requests) < n + 2: time.sleep(0.02)
    time.sleep(0.15); samples.append(rss(p.pid))
say(p, "/exit", 0.5); p.wait(10); size = max(x.stat().st_size for x in env.data.rglob("ses-*.json"))
raw = base64.b64encode(img[:300]).decode()[:200]
check("Images: 24 reads of 8 MB do not accumulate", samples[-1] - samples[7] < 40 and size < 1_000_000
      and raw not in json.dumps(requests[-1]), f"RSS MB after 1/8/24 reads: {samples[0]}/{samples[7]}/{samples[-1]}, session file {size} bytes")
url = "data:image/png;base64," + "A" * 400_000
script["fn"] = lambda q: "ok"
env = Env(context_window_tokens=16000, context_output_reserve_tokens=512); sid = env.ask("first")["session_id"]
for i in range(3): env.ask(f"t{i}", sid)
rec = env.export(sid); now = rec["messages"][0]["timestamp"]
rec["id"] = "ses-image"; rec.pop("context"); rec["messages"][2]["content"] = [{"type": "text", "text": "LOOK"}, {"type": "image_url", "image_url": {"url": url}}]
exp = env.root.parent / "exp.json"; exp.write_text(json.dumps(rec)); out = env.run("session", "import", str(exp))
requests.clear(); env.run("-r", "ses-image", "-p", "go on", "--format", "json"); body = json.dumps(requests[0]["messages"]) if requests else ""
bad = [c for m in (requests[0]["messages"] if requests else []) if isinstance(m["content"], list) for c in m["content"] if c.get("type") == "image_url" and not c["image_url"]["url"].startswith("data:")]
check("Images: an image over budget leaves a valid request, original kept", bool(body) and len(body) < 60_000 and not bad
      and url in json.dumps(env.export("ses-image")["messages"]), f"request={len(body)} bytes, invalid image parts={len(bad)} {out.stderr[:80]}")
(env.root / "att.txt").write_text("ATTACHED_TEXT " * 50); requests.clear()
r = env.ask("use the file", None, "-f", "att.txt"); requests.clear(); env.ask("again", r["session_id"])
check("Attachments: kept once in the conversation", json.dumps(requests[0]["messages"]).count("<attached_file") == 1)

# ---- Observability -----------------------------------------------------------
env = Env(context_window_tokens=8000, context_input_budget_tokens=6000, context_output_reserve_tokens=512)
dbg = {**os.environ, "RUST_LOG": "debug", "NO_COLOR": "1"}; log = ""; sid = None
for i in range(12):
    q = env.run(*(["-r", sid] if sid else []), "-p", f"SECRET_TEXT_{i} " + "word " * 300, "--format", "json", env=dbg); log += q.stderr; sid = json.loads(q.stdout)["session_id"]
env2 = Env(compaction_backend="auto", dsh_package_root="/nonexistent"); s2 = env2.ask("a " * 900)["session_id"]; env2.ask("b " * 900, s2)
log += env2.run("-r", s2, input="/compact\n/stats\n/exit\n", env=dbg).stderr
(env2.file(s2).parent / f".{s2}.json.tmp-999999-0").write_text("{"); log += env2.run("-r", s2, "-p", "x", env=dbg).stderr
names = ["context_reconciliation_started", "context_reconciliation_completed", "context_compaction_started", "context_compaction_completed",
         "context_backend_fallback", "session_recovery_completed", "session_revision", "context_revision", "context_occupancy_tokens", "context_budget_tokens",
         "compaction_duration_ms", "compaction_reduction_ratio", "context_rebuild_duration_ms", "session_commit_duration_ms", "process_resident_memory_bytes", "active_helper_processes"]
missing = [n for n in names if n not in log]
check("Observability: events and metrics are emitted", not missing, f"missing={missing}")
check("Observability: logs contain no conversation text", "SECRET_TEXT" not in log and "word word" not in log, f"{len(log)} bytes of debug log")

print(len(failed), "failed checks", failed)
sys.exit(bool(failed))
