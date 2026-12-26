#!/usr/bin/env python3
"""End-to-end verification of the final remediation fixes against a Harness
binary. Uses only temporary directories, disposable sessions and a loopback
OpenAI-compatible fixture provider; no user state or remote endpoint is touched.

    python3 scripts/e2e_remediation.py --bin target/release/harness
"""
import argparse
import base64
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ap = argparse.ArgumentParser()
ap.add_argument("--bin", default="target/release/harness")
opts = ap.parse_args()
BIN = str(Path(opts.bin).resolve())
BRIDGE_ROOT = os.environ.get(
    "HARNESS_NODE_BRIDGE_ROOT",
    str((Path(__file__).resolve().parent.parent / "node_modules/@deepseek-ai")),
)
CONFIG_KEY = "sk-config-secret-987654"
BODY_SECRET = "sk-provider-body-secret-123456789"
PROMPT_SECRET = "PRIVATE_USER_TOKEN_ABC"
HUGE_SUMMARY = "INEFFECTIVE_HUGE_SUMMARY " * 1200

state = {"mode": "normal", "target": None, "delay": 0.0}
requests = []
failed = []


def check(label, ok, detail=""):
    if not ok:
        failed.append(label)
    print("PASS" if ok else "FAIL", label, "|", detail, flush=True)


def message_text(msg):
    content = msg.get("content")
    if isinstance(content, str):
        return content
    return json.dumps(content, ensure_ascii=False)


def last_user_text(body):
    for msg in reversed(body.get("messages") or []):
        if msg.get("role") == "user":
            return message_text(msg)
    return ""


def all_text(body):
    return "\n".join(message_text(m) for m in body.get("messages") or [])


def is_bridge_summary(body):
    return "CONTEXT CHECKPOINT COMPACTION" in all_text(body)


def sse(chunks):
    return 200, "text/event-stream", "".join(
        f"data: {json.dumps(c)}\n\n" for c in chunks
    ) + "data: [DONE]\n\n"


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        body = json.dumps({"object": "list", "data": [{"id": "fixture"}, {"id": "vision-test"}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        req = json.loads(raw)
        requests.append(req)
        mode = state["mode"]
        if state["delay"]:
            time.sleep(state["delay"])
        if mode == "auth_error":
            prompt = last_user_text(req)[:160]
            body = json.dumps({"error": {
                "message": f"Incorrect API key provided: {BODY_SECRET} for {CONFIG_KEY}; echoed {prompt}",
                "type": "authentication_error", "code": "invalid_api_key"}}).encode()
            self.reply(401, "application/json", body)
            return
        if mode == "context_overflow":
            body = json.dumps({"error": {
                "message": "maximum context length exceeded: 9000 tokens > 8192",
                "code": "context_length_exceeded"}}).encode()
            self.reply(400, "application/json", body)
            return

        msgs = req.get("messages") or []
        prompt = last_user_text(req)
        tool_msgs = [m for m in msgs if m.get("role") == "tool"]
        if is_bridge_summary(req):
            reply = HUGE_SUMMARY if mode == "ineffective_summary" else "Compaction summary fixture."
            status, ctype, body = sse([
                {"choices": [{"delta": {"role": "assistant", "content": reply}, "finish_reason": None}]},
                {"choices": [{"delta": {}, "finish_reason": "stop"}],
                 "usage": {"prompt_tokens": 40, "completion_tokens": 10, "total_tokens": 50}},
            ])
            self.reply(status, ctype, body)
            return

        if mode == "read_image" and not tool_msgs:
            call = {"id": "call_img", "type": "function", "function": {
                "name": "read_image", "arguments": json.dumps({"file_path": "pixel.png"})}}
            status, ctype, body = sse([
                {"choices": [{"delta": {"role": "assistant", "tool_calls": [dict(call, index=0)]},
                              "finish_reason": None}]},
                {"choices": [{"delta": {}, "finish_reason": "tool_calls"}],
                 "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}},
            ])
            self.reply(status, ctype, body)
            return

        if mode == "send_tool" and not tool_msgs and state["target"]:
            call = {"id": "call_send", "type": "function", "function": {
                "name": "session_send_message",
                "arguments": json.dumps({"session_id": state["target"], "message": state.get("marker", "QUEUED_MARKER")})}}
            status, ctype, body = sse([
                {"choices": [{"delta": {"role": "assistant", "tool_calls": [dict(call, index=0)]},
                              "finish_reason": None}]},
                {"choices": [{"delta": {}, "finish_reason": "tool_calls"}],
                 "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}},
            ])
            self.reply(status, ctype, body)
            return

        reply = "OK " + prompt[:40]
        status, ctype, body = sse([
            {"choices": [{"delta": {"role": "assistant", "content": reply}, "finish_reason": None}]},
            {"choices": [{"delta": {}, "finish_reason": "stop"}],
             "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}},
        ])
        self.reply(status, ctype, body)

    def reply(self, status, ctype, body):
        if isinstance(body, str):
            body = body.encode()
        try:
            self.send_response(status)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
server.request_queue_size = 64
threading.Thread(target=server.serve_forever, daemon=True).start()
PORT = server.server_port


class Env:
    def __init__(self, model="fixture", **harness):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name)
        self.root = base / "ws"
        self.root.mkdir()
        self.data = base / "data"
        self.cfg = base / "cfg.json"
        h = dict(
            base_url=f"http://127.0.0.1:{PORT}/v1",
            model=model,
            api_key=CONFIG_KEY,
            auto_discover_local=False,
            request_timeout_secs=10,
            compaction_backend="native",
            context_window_tokens=131072,
            context_output_reserve_tokens=128,
        )
        h.update(harness)
        body = {"data_dir": str(self.data), "freefall": {"enabled": False}, "harness": h}
        self.cfg.write_text(json.dumps(body))

    def configure(self, **harness):
        cfg = json.loads(self.cfg.read_text())
        cfg.setdefault("harness", {}).update(harness)
        self.cfg.write_text(json.dumps(cfg))

    def cmd(self, *args):
        return [BIN, "--config", str(self.cfg), *args]

    def run(self, *args, input="", timeout=90):
        return subprocess.run(self.cmd(*args), cwd=self.root, input=input, text=True,
                              capture_output=True, timeout=timeout)

    def ask(self, text, sid=None, extra=()):
        args = ["-r", sid] if sid else []
        p = self.run(*args, *extra, "-p", text, "--format", "json")
        try:
            return p, json.loads(p.stdout)
        except ValueError:
            return p, {}

    def export(self, sid):
        return json.loads(self.run("session", "export", sid).stdout)

    def prompt_tool(self, marker, target):
        state.update(mode="send_tool", target=target, marker=marker, delay=0.0)
        p, _ = self.ask("send message via session_send_message tool")
        state["mode"] = "normal"
        return p


def marker_count_in_request(body, marker):
    return all_text(body).count(marker)


# ---------------------------------------------------------------------------
print("\n=== MSG-01 cross-session delivery (CLI-to-CLI, restart, concurrency) ===")
msg_env = Env()
p, target = msg_env.ask("TARGET_BASE")
target_id = target.get("session_id", "")
check("MSG-01 target session created", p.returncode == 0 and bool(target_id), target_id)
p = msg_env.prompt_tool("CLI_TO_CLI_MARKER_001", target_id)
rec = msg_env.export(target_id)
check("MSG-01 tool queues message in target inbox", p.returncode == 0 and p.stdout != "" and
      (len(rec.get("inbox") or []) == 1 and rec["inbox"][0]["message"] == "CLI_TO_CLI_MARKER_001"),
      f"exit={p.returncode} inbox={rec.get('inbox')}")
requests.clear()
p, r = msg_env.ask("NEXT_TURN_AFTER_QUEUE", target_id)
count = sum(marker_count_in_request(body, "CLI_TO_CLI_MARKER_001") for body in requests)
rec = msg_env.export(target_id)
check("MSG-01 queued message reaches next model request once", p.returncode == 0 and count == 1,
      f"exit={p.returncode} occurrences={count} requests={len(requests)}")
check("MSG-01 delivery acknowledged only after success", not rec.get("inbox") and
      any(e["type"] == "session_message_delivered" for e in rec.get("events", [])),
      f"inbox={rec.get('inbox')} events={[e['type'] for e in rec.get('events', []) if 'session_message' in e['type']]}")

# Kill a writer after claim; restart must recover and deliver exactly once.
msg_env.prompt_tool("CLI_KILL_RESTART_MARKER_002", target_id)
state.update(delay=5.0, mode="normal")
requests.clear()
p = subprocess.Popen(msg_env.cmd("-r", target_id, "-p", "SLOW_CANCELLED_TURN", "--format", "json"),
                     cwd=msg_env.root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                     stderr=subprocess.PIPE, text=True)
deadline = time.time() + 8
claimed = False
while time.time() < deadline:
    if any("CLI_KILL_RESTART_MARKER_002" in all_text(req) for req in requests):
        claimed = True
        break
    time.sleep(0.05)
p.send_signal(signal.SIGKILL)
p.wait(10)
state["delay"] = 0.0
rec = msg_env.export(target_id)
check("MSG-01 claimed message survives killed turn/restart", claimed and len(rec.get("inbox") or []) == 1 and
      rec["inbox"][0]["message"] == "CLI_KILL_RESTART_MARKER_002",
      f"claimed={claimed} inbox={rec.get('inbox')}")
requests.clear()
p, _ = msg_env.ask("RECOVERY_TURN_AFTER_KILL", target_id)
count = sum(marker_count_in_request(body, "CLI_KILL_RESTART_MARKER_002") for body in requests)
rec = msg_env.export(target_id)
check("MSG-01 crashed claim recovered once on next request", p.returncode == 0 and count == 1 and not rec.get("inbox"),
      f"exit={p.returncode} occurrences={count} inbox={rec.get('inbox')}")

# Concurrent turns: queued message appears in exactly one provider request.
msg_env.prompt_tool("CONCURRENT_SINGLE_MARKER_003", target_id)
state["delay"] = 0.35
requests.clear()
def turn(marker):
    return msg_env.run("-r", target_id, "-p", marker, "--format", "json", timeout=60)
with ThreadPoolExecutor(2) as pool:
    runs = list(pool.map(turn, ["CONCURRENT_TURN_A", "CONCURRENT_TURN_B"]))
state["delay"] = 0.0
count = sum(marker_count_in_request(body, "CONCURRENT_SINGLE_MARKER_003") for body in requests)
rec = msg_env.export(target_id)
check("MSG-01 concurrent turns do not duplicate queued delivery",
      all(r.returncode == 0 for r in runs) and count == 1 and not rec.get("inbox"),
      f"exits={[r.returncode for r in runs]} occurrences={count} requests={len(requests)} inbox={rec.get('inbox')}")

# Failed provider turn with a tool step must not acknowledge the message.
msg_env.prompt_tool("FAILED_PROCESSING_MARKER_004", target_id)
# Trigger a turn where the model fails before producing a final answer.
state["mode"] = "context_overflow"
p, _ = msg_env.ask("PROVIDER_FAILS_AFTER_CLAIM", target_id)
state["mode"] = "normal"
rec = msg_env.export(target_id)
check("MSG-01 failed turn preserves pending queued message", len(rec.get("inbox") or []) == 1 and
      rec["inbox"][0]["message"] == "FAILED_PROCESSING_MARKER_004",
      f"inbox={[x.get('message') for x in rec.get('inbox') or []]}")
requests.clear()
p, _ = msg_env.ask("RETRY_AFTER_PROVIDER_FAILURE", target_id)
count = sum(marker_count_in_request(body, "FAILED_PROCESSING_MARKER_004") for body in requests)
rec = msg_env.export(target_id)
check("MSG-01 pending message delivered on later successful turn",
      p.returncode == 0 and count == 1 and not rec.get("inbox"),
      f"exit={p.returncode} occurrences={count} inbox={rec.get('inbox')}")

# ---------------------------------------------------------------------------
print("\n=== IMG-01 actual multimodal image payload and validation ===")
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGElEQVR42mNkEGQgCTAxMIxqGNUwXDUAAGf+ADE+z+cXAAAAAElFTkSuQmCC")
PNG_B64 = base64.b64encode(PNG).decode()
img_env = Env(model="vision-test")
(img_env.root / "pixel.png").write_bytes(PNG)
requests.clear()
state.update(mode="read_image", delay=0.0)
p, _ = img_env.ask("READ_IMAGE inspect pixel.png")
state["mode"] = "normal"
check("IMG-01 vision model turn completed with tool loop", p.returncode == 0 and len(requests) == 2,
      f"exit={p.returncode} requests={len(requests)}")
if len(requests) >= 2:
    body = requests[-1]
    blob = json.dumps(body, ensure_ascii=False)
    parts = [part for m in body.get("messages", []) if isinstance(m.get("content"), list)
             for part in m["content"] if part.get("type") == "image_url"]
    payload_ok = (len(parts) == 1 and parts[0]["image_url"]["url"] == f"data:image/png;base64,{PNG_B64}"
                  and PNG_B64 in blob and "16x16" in all_text(body))
    check("IMG-01 outbound request contains actual image_url bytes", payload_ok,
          f"parts={len(parts)} bytes_in_payload={PNG_B64 in blob}")

# IMG-E2E-02 through read_image tool flow, capturing provider requests.
trunc_env = Env(model="vision-test")
(trunc_env.root / "pixel.png").write_bytes(PNG[:33])
requests.clear()
state.update(mode="read_image", delay=0.0)
p, _ = trunc_env.ask("READ_IMAGE inspect truncated pixel")
state["mode"] = "normal"
trunc_b64 = base64.b64encode(PNG[:33]).decode()
tool_error_seen = False
invalid_forwarded = False
for body in requests:
    text_body = all_text(body)
    if "IMAGE_TRUNCATED" in text_body:
        tool_error_seen = True
    if "image_url" in json.dumps(body, ensure_ascii=False) or trunc_b64 in json.dumps(body, ensure_ascii=False):
        invalid_forwarded = True
check("IMG-E2E-02 truncated read_image forwards zero invalid image bytes",
      p.returncode == 0 and len(requests) >= 2 and tool_error_seen and not invalid_forwarded,
      f"exit={p.returncode} requests={len(requests)} error_seen={tool_error_seen} invalid_forwarded={invalid_forwarded}")

text_env = Env(model="deepseek-chat")
(text_env.root / "pixel.png").write_bytes(PNG)
requests.clear()
state.update(mode="read_image", delay=0.0)
p, _ = text_env.ask("READ_IMAGE inspect pixel.png")
state["mode"] = "normal"
blob = json.dumps(requests, ensure_ascii=False)
check("IMG-01 unsupported model handled explicitly without image bytes",
      p.returncode == 0 and len(requests) >= 2 and "image_url" not in blob and PNG_B64 not in blob
      and "not vision-capable" in blob and "vision_capable=true" in blob,
      f"exit={p.returncode} image_url={'image_url' in blob} notice={'not vision-capable' in blob}")

(text_env.root / "fake.png").write_text("not an image")
p = text_env.run("call", "read_image", "--args", json.dumps({"file_path": "fake.png"}))
check("IMG-01 invalid image format rejected even with .png extension",
      p.returncode != 0 and ("not a supported" in (p.stdout + p.stderr) or "signature" in (p.stdout + p.stderr)),
      f"exit={p.returncode} out={(p.stdout + p.stderr).strip()[:120]}")
huge = bytearray(PNG)
huge[16:24] = (20000).to_bytes(4, "big") * 2
(text_env.root / "huge.png").write_bytes(bytes(huge))
p = text_env.run("call", "read_image", "--args", json.dumps({"file_path": "huge.png"}))
check("IMG-01 oversized dimensions rejected", p.returncode != 0 and
      ("IMAGE_DIMENSIONS_EXCEEDED" in (p.stdout + p.stderr) or "exceed" in (p.stdout + p.stderr)),
      f"exit={p.returncode} out={(p.stdout + p.stderr).strip()[:140]}")
truncated = PNG[:33]
(text_env.root / "truncated.png").write_bytes(truncated)
p = text_env.run("call", "read_image", "--args", json.dumps({"file_path": "truncated.png"}))
check("IMG-02 truncated 33-byte PNG rejected with IMAGE_TRUNCATED",
      p.returncode != 0 and "IMAGE_TRUNCATED" in (p.stdout + p.stderr),
      f"exit={p.returncode} out={(p.stdout + p.stderr).strip()[:160]}")

# CLI image attachment through the shared validator + multimodal construction.
state["mode"] = "normal"
requests.clear()
p = img_env.run("-p", "describe attached image", "--format", "json", "-f", "pixel.png")
blob = json.dumps(requests, ensure_ascii=False)
attached_parts = [part for req in requests for m in req.get("messages", []) if isinstance(m.get("content"), list)
                  for part in m["content"] if part.get("type") == "image_url"]
check("IMG-02 valid CLI image attachment reaches vision model payload",
      p.returncode == 0 and len(requests) == 1 and len(attached_parts) == 1
      and attached_parts[0]["image_url"]["url"] == f"data:image/png;base64,{PNG_B64}",
      f"exit={p.returncode} requests={len(requests)} parts={len(attached_parts)}")

(img_env.root / "truncated.png").write_bytes(PNG[:33])
requests.clear()
p = img_env.run("-p", "describe bad attachment", "--format", "json", "-f", "truncated.png")
out = p.stdout + p.stderr
check("IMG-02 truncated CLI image attachment rejected before provider call",
      p.returncode != 0 and "IMAGE_TRUNCATED" in out and len(requests) == 0,
      f"exit={p.returncode} requests={len(requests)} out={out.strip()[:180]!r}")

# Text-only model: attachment remains present as an explicit error marker, with
# no image bytes or image_url in the provider request.
requests.clear()
p = text_env.run("-p", "describe attached image", "--format", "json", "-f", "pixel.png")
blob = json.dumps(requests, ensure_ascii=False)
check("IMG-02 text-only model attachment sends explicit capability error and no image bytes",
      p.returncode == 0 and "image_url" not in blob and PNG_B64 not in blob
      and "MODEL_VISION_UNSUPPORTED" in blob and "does not support image inputs" in blob,
      f"exit={p.returncode} requests={len(requests)} code={'MODEL_VISION_UNSUPPORTED' in blob}")

# IMG-E2E-07: rejected image bytes are absent after session export/restart.
restart_env = Env(model="vision-test")
(restart_env.root / "pixel.png").write_bytes(PNG[:33])
state.update(mode="read_image", delay=0.0)
p, created = restart_env.ask("READ_IMAGE inspect truncated pixel")
state["mode"] = "normal"
sid = created.get("session_id", "")
requests.clear()
p2, _ = restart_env.ask("continue after restart", sid)
rec = restart_env.export(sid) if sid else {}
trunc_b64 = base64.b64encode(PNG[:33]).decode()
all_blob = json.dumps([requests, rec], ensure_ascii=False)
check("IMG-E2E-07 rejected image absent from restored context after restart",
      p.returncode == 0 and p2.returncode == 0 and trunc_b64 not in all_blob
      and "IMAGE_TRUNCATED" in all_blob,
      f"exit={p.returncode}/{p2.returncode} serialized={len(all_blob)}")

# ---------------------------------------------------------------------------
print("\n=== MEM-22 repeated correction and compaction across restart ===")
mem_env = Env(compaction_backend="native", context_window_tokens=131072)
mem_env.configure(context_window_tokens=131072, context_input_budget_tokens=None,
                  context_output_reserve_tokens=128)
state["mode"] = "normal"
requests.clear()
batch1 = [
    "Goal: migrate billing to PostgreSQL 16 before March 14.",
    "Use pgloader for the bulk copy.",
    "Correction: do not use pgloader; use a custom COPY script in tools/copy_tables.py instead.",
]
batch1 += [f"filler A{i} migration detail and verification checks " + "x" * 60 for i in range(8)]
first = mem_env.run("--session-id", "mem22", input="\n".join(batch1) + "\n", timeout=180)
check("MEM-22 initial turns persisted", first.returncode == 0, first.stderr[-120:])
# Switch to the small budget only for explicit /compact calls, like a user
# changing the configured window; filler turns stay under the large budget so
# automatic compaction does not obscure the explicit cycles under test.
mem_env.configure(context_window_tokens=4096, context_input_budget_tokens=2400,
                  context_output_reserve_tokens=128)
compact_outs = []
for cycle in range(3):
    p = mem_env.run("-r", "mem22", input="/compact\n/exit\n", timeout=120)
    compact_outs.append((p.returncode, p.stdout[-500:], p.stderr[-200:]))
    if cycle == 0:
        mem_env.configure(context_window_tokens=131072, context_input_budget_tokens=None)
        batch = [f"filler B{i} migration detail and verification checks " + "x" * 60 for i in range(10)]
        batch.append("Correction: actually use tools/new_copy.py instead of tools/copy_tables.py for the bulk copy.")
        batch += [f"filler C{i} new copy script verification detail and rollback checks " + "x" * 55 for i in range(16)]
        p2 = mem_env.run("-r", "mem22", input="\n".join(batch) + "\n", timeout=180)
        assert p2.returncode == 0, p2.stderr[-200:]
        mem_env.configure(context_window_tokens=4096, context_input_budget_tokens=2400,
                          context_output_reserve_tokens=128)
    elif cycle == 1:
        mem_env.configure(context_window_tokens=131072, context_input_budget_tokens=None)
        batch = [f"filler D{i} migration detail and verification checks " + "x" * 60 for i in range(10)]
        batch.append("Correction: use tools/final_copy.py instead of tools/new_copy.py for the bulk copy.")
        batch += [f"filler E{i} final copy script smoke test and rollback verification " + "x" * 55 for i in range(16)]
        p2 = mem_env.run("-r", "mem22", input="\n".join(batch) + "\n", timeout=180)
        assert p2.returncode == 0, p2.stderr[-200:]
        mem_env.configure(context_window_tokens=4096, context_input_budget_tokens=2400,
                          context_output_reserve_tokens=128)
rec = mem_env.export("mem22")
comps = rec.get("context", {}).get("compactions", [])
summary = comps[-1]["summary"] if comps else ""
check("MEM-22 three compaction cycles occurred", all(c[0] == 0 for c in compact_outs) and len(comps) == 3,
      f"exits={[c[0] for c in compact_outs]} compactions={len(comps)}")
check("MEM-22 final summary retains latest correction and provenance",
      "tools/final_copy.py" in summary and "supersedes" in summary
      and "Use pgloader for the bulk copy" not in summary
      and "Use tools/new_copy.py for the bulk copy" not in summary,
      f"summary={summary[-260:]!r}")
history_len = len(rec.get("context", {}).get("history", []))
check("MEM-22 recoverable committed history retained", history_len == len(rec.get("messages", [])) and history_len > 100,
      f"history={history_len} messages={len(rec.get('messages', []))}")
mem_env.configure(context_window_tokens=131072, context_input_budget_tokens=None)
requests.clear()
p, r = mem_env.ask("MODEL_VISIBLE_AFTER_RESTART", "mem22")
blob = json.dumps(requests, ensure_ascii=False) if requests else ""
check("MEM-22 restart model-visible context has latest correction, not old active instruction",
      p.returncode == 0 and "tools/final_copy.py" in blob and "<compacted-summary" in blob
      and "Use pgloader for the bulk copy" not in blob
      and "Use tools/new_copy.py for the bulk copy" not in blob,
      f"exit={p.returncode} latest={'tools/final_copy.py' in blob} old={'Use pgloader for the bulk copy' in blob}")

print("\n=== ERR-01 provider error propagation, classification and redaction ===")
err_env = Env()
state["mode"] = "auth_error"
requests.clear()
p, r = err_env.ask(f"AUTH_PROMPT {PROMPT_SECRET}")
result = str(r.get("result", "")) + " " + p.stderr
check("ERR-01 authentication failure preserved and classified",
      p.returncode != 0 and r.get("is_error") is True and "[authentication]" in result
      and "Incorrect API key provided" in result and "401" in result,
      f"exit={p.returncode} result={result.strip()[:200]!r}")
check("ERR-01 credentials and prompt content redacted",
      CONFIG_KEY not in result and BODY_SECRET not in result and PROMPT_SECRET not in result,
      f"leaked={[s for s in (CONFIG_KEY, BODY_SECRET, PROMPT_SECRET) if s in result]}")
rec = err_env.export(r.get("session_id", "")) if r.get("session_id") else {}
events_blob = json.dumps(rec.get("events", []))
check("ERR-01 redaction also applied to persisted session error events",
      CONFIG_KEY not in events_blob and BODY_SECRET not in events_blob and PROMPT_SECRET not in events_blob,
      f"events={len(rec.get('events', []))}")

state["mode"] = "context_overflow"
p, r = err_env.ask("OVERFLOW_PROMPT")
result = str(r.get("result", ""))
check("ERR-01 context overflow distinguished with underlying error",
      p.returncode != 0 and "[context_overflow]" in result and "maximum context length exceeded" in result,
      result.strip()[:180])
state["mode"] = "normal"

timeout_env = Env(request_timeout_secs=1)
state["delay"] = 1.6
p, r = timeout_env.ask("TIMEOUT_PROMPT")
state["delay"] = 0.0
result = str(r.get("result", "")) + " " + p.stderr
check("ERR-01 timeout distinguished", p.returncode != 0 and "[timeout]" in result, result.strip()[:180])

# Closed loopback port -> connection error.
sock = socket.socket()
sock.bind(("127.0.0.1", 0))
dead_port = sock.getsockname()[1]
sock.close()
conn_env = Env(base_url=f"http://127.0.0.1:{dead_port}/v1")
p, r = conn_env.ask("CONNECTION_PROMPT")
result = str(r.get("result", "")) + " " + p.stderr
check("ERR-01 connection failure distinguished", p.returncode != 0 and "[connection]" in result, result.strip()[:180])

# Real installed Compaction bridge against a failing provider endpoint.
bridge_env = Env(compaction_backend="node-bridge", node_bridge_root=BRIDGE_ROOT,
              context_window_tokens=4096, context_input_budget_tokens=1400,
              context_output_reserve_tokens=128)
state["mode"] = "normal"
p, created = bridge_env.ask("BRIDGE_AUTH_PROMPT setup " + "word " * 80)
sid = created.get("session_id", "")
bridge_env.ask(f"turn with sensitive {PROMPT_SECRET} preserve detail " + "x" * 80, sid)
for i in range(4):
    bridge_env.ask(f"turn {i} preserve detail " + "x" * 80, sid)
before_rec = bridge_env.export(sid)
state["mode"] = "auth_error"
requests.clear()
p = bridge_env.run("-r", sid, input="/compact\n/context\n/exit\n", timeout=120)
out = p.stdout + "\n" + p.stderr
after_rec = bridge_env.export(sid)
check("ERR-01 Compaction bridge preserves underlying provider error and classification",
      "Compaction failed" in out and "[authentication]" in out and "Incorrect API key provided" in out
      and "401" in out and "could not produce a smaller summary" not in out,
      f"out={out.strip()[-300:]!r}")
leaked_lines = [line for line in out.splitlines() if any(s in line for s in (CONFIG_KEY, BODY_SECRET, PROMPT_SECRET))]
check("ERR-01 bridge error redacts credentials and sensitive content",
      CONFIG_KEY not in out and BODY_SECRET not in out and PROMPT_SECRET not in out,
      f"leaked={[s for s in (CONFIG_KEY, BODY_SECRET, PROMPT_SECRET) if s in out]} lines={leaked_lines[:3]}")
check("ERR-01 failed Compaction bridge preserves history/projection",
      not after_rec.get("context", {}).get("compactions")
      and len(after_rec.get("context", {}).get("history", [])) == len(before_rec.get("context", {}).get("history", [])),
      f"compactions={len(after_rec.get('context', {}).get('compactions', []))}")

# Bridge ineffective summarization: provider returns a summary larger than input.
state["mode"] = "ineffective_summary"
requests.clear()
p = bridge_env.run("-r", sid, input="/compact\n/context\n/exit\n", timeout=120)
out = p.stdout + "\n" + p.stderr
after_ineff = bridge_env.export(sid)
check("ERR-01 ineffective summarization distinguished and fails closed",
      ("[ineffective_summarization]" in out or "could not produce a smaller projection" in out
       or "summary is not smaller" in out)
      and not after_ineff.get("context", {}).get("compactions"),
      f"out={out.strip()[-260:]!r}")
state["mode"] = "normal"

server.shutdown()
print(f"\n{len(failed)} failed checks", failed)
sys.exit(bool(failed))
