#!/usr/bin/env python3
"""Live desktop approval-expiry check.

Launches the release Harness-UI window on a private X display, requests a
governed write in Ask-Every-Time mode, leaves the approval modal unanswered for
the real TTL (~120 s), and verifies that the approval expires fail-closed with
no file write and an `approval_expired` audit event.

Same driver/environment requirements as e2e_desktop.py:

    python3 scripts/e2e_desktop_timeout.py --display :8 --bin-dir target/release
"""
import json
import sys
import time

import e2e_desktop as d
from e2e_desktop import CHAT, HERO, check, click, requests, shot, type_text, xdo

WS = d.ws
cfg = json.loads(d.cfg.read_text())
cfg["permission_mode"] = "default"
d.cfg.write_text(json.dumps(cfg))


def do_POST(self):
    req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
    requests.append(req)
    user = str([m for m in req["messages"] if m["role"] == "user"][-1]["content"])
    msg, reason = {"role": "assistant", "content": "final answer"}, "stop"
    if user.startswith("WRITE_TIMEOUT") and req["messages"][-1]["role"] != "tool":
        msg = {"role": "assistant", "content": None, "tool_calls": [{
            "id": "c-timeout", "type": "function", "function": {
                "name": "write_file",
                "arguments": json.dumps({"path": "timeout-file.txt", "content": "WRITTEN"})}}]}
        reason = "tool_calls"
    self.reply({"id": "t", "object": "chat.completion", "created": 1, "model": "fixture",
                "choices": [{"index": 0, "finish_reason": reason, "message": msg}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}})


d.Fixture.do_POST = do_POST


def send(text, where=CHAT):
    requests.clear()
    click(*where)
    type_text(text)
    xdo("key", "Return")
    time.sleep(1.5)


def main():
    target = WS / "timeout-file.txt"
    audit = d.base / "data" / "audit.jsonl"
    import os
    wait_secs = float(os.environ.get("HARNESS_TIMEOUT_WAIT_SECS", "135"))

    ui = d.start_ui()
    send("WRITE_TIMEOUT timeout-file", HERO)
    started = time.time()
    shot("timeout-pending")
    check("Approval timeout: tool not executed while modal is pending",
          not target.exists(), f"requests={len(requests)} elapsed={time.time()-started:.1f}s")

    expired = False
    deadline = started + wait_secs
    while time.time() < deadline:
        if audit.exists() and "approval_expired" in audit.read_text():
            expired = True
            break
        time.sleep(1.0)
    elapsed = time.time() - started
    shot("timeout-expired")
    check("Approval timeout: real 120s modal expiry denies without execution",
          expired and not target.exists(),
          f"expired={expired} elapsed={elapsed:.1f}s file={target.exists()}")
    # UI remains responsive after expiry: a plain follow-up gets a reply.
    send("after timeout", CHAT)
    check("Approval timeout: UI remains responsive after expiry",
          len(requests) >= 1 and not target.exists(), f"requests={len(requests)}")
    d.stop_ui(ui)
    print(len(d.failed), "failed checks", d.failed)
    sys.exit(bool(d.failed))


if __name__ == "__main__":
    main()
