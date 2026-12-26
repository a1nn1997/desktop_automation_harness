#!/usr/bin/env python3
"""Desktop checks for tool approvals, new-session drafts and token labels.

Same requirements and options as e2e_desktop.py, whose driver it uses:

    python3 scripts/e2e_desktop_approval.py --display :77 --prefix m2
"""
import json, sys, time
import e2e_desktop as d
from e2e_desktop import CHAT, HERO, NEW, check, click, requests, shot, type_text, xdo

WS = d.ws
cfg = json.loads(d.cfg.read_text()); cfg["permission_mode"] = "default"; d.cfg.write_text(json.dumps(cfg))


def do_POST(self):
    req = json.loads(self.rfile.read(int(self.headers["Content-Length"]))); requests.append(req)
    user = str([m for m in req["messages"] if m["role"] == "user"][-1]["content"])
    msg, reason = {"role": "assistant", "content": "final answer"}, "stop"
    if user.startswith("WRITE") and req["messages"][-1]["role"] != "tool":
        names = user.split()[1:]
        msg = {"role": "assistant", "content": None, "tool_calls": [{"id": f"c-{n}", "type": "function", "function": {
            "name": "write_file", "arguments": json.dumps({"path": f"{n}.txt", "content": "WRITTEN"})}} for n in names]}
        reason = "tool_calls"
    self.reply({"id": "t", "object": "chat.completion", "created": 1, "model": "fixture",
                "choices": [{"index": 0, "finish_reason": reason, "message": msg}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}})


d.Fixture.do_POST = do_POST
exists = lambda n: (WS / f"{n}.txt").exists()
APPROVE, DENY, CLOSE = (416, 543), (531, 543), (915, 313)



def send(text, where=CHAT):
    requests.clear(); click(*where); type_text(text); xdo("key", "Return"); time.sleep(1.5)


def result():
    tools = [str(m["content"]) for m in (requests[-1]["messages"] if requests else []) if m["role"] == "tool"]
    return tools[-1] if tools else ""


def main():
    ui = d.start_ui()
    send("WRITE approved", HERO); before = exists("approved"); shot("1-approval-dialog")
    check("Approval: nothing runs before a decision", not before and len(requests) == 1, f"requests={len(requests)}")
    click(*APPROVE, 1.5); shot("2-approved")
    check("Approval: Approve once runs the tool and finishes the turn", exists("approved") and len(requests) == 2, result()[:60])
    send("WRITE again"); pending = not exists("again")
    click(*DENY, 1.5); shot("3-denied")
    check("Approval: each action asks again and Deny blocks it", pending and not exists("again") and len(requests) == 2 and "denied" in result().lower(), result()[:80])
    send("WRITE closed"); click(*CLOSE, 1.5)
    check("Approval: closing the dialog denies", not exists("closed") and "denied" in result().lower(), result()[:80])
    send("WRITE q1 q2"); click(*APPROVE, 1.2); click(*DENY, 1.5)
    check("Approval: two actions are decided separately", exists("q1") and not exists("q2") and len(requests) == 2)
    send("WRITE escaped"); xdo("key", "Escape"); time.sleep(1.5); shot("4-escape")
    check("Approval: Escape denies", not exists("escaped"), result()[:80])
    send("WRITE exiting"); d.stop_ui(ui); time.sleep(0.5)
    check("Approval: closing the app does not run the tool", not exists("exiting"))

    # UI-11 and UI-12 in a fresh window
    ui = d.start_ui(); requests.clear()
    click(*HERO); type_text("IDEA_ONE"); click(*NEW); shot("5-first-draft-parked")
    click(*HERO); type_text("IDEA_TWO"); click(*NEW)
    click(*d.ROWS[2]); shot("6-first-draft-restored")      # newest draft first: TWO, ONE
    check("UI-11 drafts are never sent by switching", not requests)
    send("_SENT", HERO)
    users = [m["content"] for m in requests[0]["messages"] if m["role"] == "user"] if requests else []
    check("UI-11 restored draft is sent alone", users == ["IDEA_ONE_SENT"], str(users))
    click(*d.ROWS[1]); send("_SENT", HERO); shot("7-second-draft-sent")
    users = [m["content"] for m in requests[0]["messages"] if m["role"] == "user"] if requests else []
    check("UI-11 second draft keeps its own text", users == ["IDEA_TWO_SENT"], str(users))
    send("WRITE tokens"); click(*APPROVE, 1.5); shot("8-token-label")
    d.stop_ui(ui)

    # What an earlier version saved on a normal exit, though nobody chose it.
    prefs = d.base / "data" / "ui.json"
    saved = json.loads(prefs.read_text()) if prefs.exists() else {"theme": "dark"}
    prefs.write_text(json.dumps({**saved, "permission": "Workspace Write"}))
    ui = d.start_ui(); send("WRITE restarted", HERO); shot("9-after-restart")
    asked = len(requests) == 1 and not exists("restarted")
    click(*APPROVE, 1.5)
    check("Approval: configured ask-every-time beats saved preferences", asked and exists("restarted"), f"asked={asked}")
    d.stop_ui(ui)
    print(len(d.failed), "failed checks", d.failed)
    sys.exit(bool(d.failed))


if __name__ == "__main__":
    main()
