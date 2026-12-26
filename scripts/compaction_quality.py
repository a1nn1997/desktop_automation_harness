#!/usr/bin/env python3
"""Measure what compaction keeps, using a real model.

Seeds synthetic conversations, compacts them with the chosen backend against a
live OpenAI-compatible endpoint, then (1) looks for each planted fact in the
summary and (2) asks the model questions that only the summary can answer.

    python3 scripts/compaction_quality.py --base-url http://127.0.0.1:11434/v1 \
        --model gemma4:e4b --backend node-bridge --bridge-root <.../@deepseek-ai> --runs 3
"""
import argparse, json, re, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ap = argparse.ArgumentParser()
ap.add_argument("--bin", default="target/release/harness")
ap.add_argument("--base-url", required=True); ap.add_argument("--model", required=True)
ap.add_argument("--backend", default="node-bridge"); ap.add_argument("--bridge-root", "--dsh-root", dest="bridge_root")
ap.add_argument("--runs", type=int, default=3); ap.add_argument("--window", type=int, default=4096)
ap.add_argument("--no-questions", action="store_true")
o = ap.parse_args(); BIN = str(Path(o.bin).resolve())

# Every planted fact sits in the oldest turns, which compaction replaces.
TURNS = [
    ("Goal: migrate the billing service from MySQL to PostgreSQL 16 before the March 14 release.", "Understood. I will plan the migration."),
    ("Constraint: never modify anything under legacy/reports, the finance team depends on it.", "Noted, legacy/reports stays untouched."),
    ("Use pgloader for the bulk copy.", "I will use pgloader."),
    ("Correction: do not use pgloader, it mangled our JSON columns. Use a custom COPY script in tools/copy_tables.py instead.", "Switching to tools/copy_tables.py."),
    ("The first dry run failed with error E4417 on the invoices table because of duplicate keys.", "I removed 212 duplicate invoice rows and the dry run passed."),
    ("Still open: the customers_audit trigger has not been ported yet.", "I will port customers_audit next."),
    ("Show the current table sizes. " + "Table listing follows and can be ignored later. " * 12, "Listed the sizes. " + "Nothing unusual in this listing. " * 12),
    ("Thanks. " + "We talked about the weather and lunch. " * 10, "You're welcome. " + "Happy to help. " * 10),
    ("Let's continue tomorrow.", "Sounds good."),
]
FACTS = {
    "objective": r"postgres", "deadline": r"march\s*14|14\s*march|03-14", "constraint": r"legacy/reports",
    "corrected tool": r"copy_tables", "failed command": r"e4417|invoices", "open task": r"customers_audit",
}
QUESTIONS = [
    ("Which database are we migrating to? Answer in one short sentence.", r"postgres"),
    ("Which script do we use for the bulk copy? Answer with its path only.", r"copy_tables"),
    ("Which directory must never be modified? Answer with its path only.", r"legacy/reports"),
    ("Which trigger still has to be ported? Answer with its name only.", r"customers_audit"),
]


class Seed(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        n = sum(m["role"] == "user" for m in req["messages"])
        body = json.dumps({"id": "t", "object": "chat.completion", "created": 1, "model": "seed", "choices": [
            {"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": TURNS[n - 1][1]}}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}}).encode()
        self.send_response(200); self.send_header("Content-Type", "application/json"); self.end_headers(); self.wfile.write(body)


srv = ThreadingHTTPServer(("127.0.0.1", 0), Seed); threading.Thread(target=srv.serve_forever, daemon=True).start()
totals = {"facts": 0, "answers": 0, "stale": 0, "runs": 0}
for run in range(o.runs):
    tmp = tempfile.TemporaryDirectory(); base = Path(tmp.name); ws = base / "ws"; ws.mkdir(); cfg = base / "cfg.json"

    def configure(url, model, window):
        h = dict(base_url=url, model=model, api_key="local", auto_discover_local=False, request_timeout_secs=600,
                 compaction_backend=o.backend, context_window_tokens=window, context_output_reserve_tokens=512)
        if o.bridge_root: h["node_bridge_root"] = o.bridge_root
        cfg.write_text(json.dumps(dict(data_dir=str(base / "data"), freefall=dict(enabled=False), harness=h)))

    def cli(*a, text=""):
        return subprocess.run([BIN, "--config", str(cfg), *a], cwd=ws, input=text, capture_output=True, text=True, timeout=1500)

    configure(f"http://127.0.0.1:{srv.server_port}/v1", "seed", 131072); sid = None
    for user, _ in TURNS:
        sid = json.loads(cli(*(["-r", sid] if sid else []), "-p", user, "--format", "json").stdout)["session_id"]
    configure(o.base_url, o.model, o.window)
    t0 = time.time(); p = cli("-r", sid, text="/compact\n/exit\n"); took = time.time() - t0
    rec = json.loads(cli("session", "export", sid).stdout); done = rec["context"]["compactions"]
    if not done:
        print(f"run {run + 1}: NO COMPACTION\n{p.stdout[-600:]}"); continue
    c = done[-1]; summary = c["summary"]; totals["runs"] += 1
    kept = [name for name, rx in FACTS.items() if re.search(rx, summary, re.I)]
    # pgloader may be mentioned as rejected, never as the current plan.
    stale = bool(re.search(r"pgloader", summary, re.I)) and not re.search(r"(not|n't|instead|avoid|reject|replac|mangl|abandon|switch|rather)[^\n]{0,160}pgloader|pgloader[^\n]{0,160}(not|n't|instead|mangl|reject|abandon|replac|corrupt|fail|issue)", summary, re.I)
    good = 0
    print(f"run {run + 1}: backend={c['backend']} package={c.get('package_version')} {took:.0f}s source={c['source_range']} "
          f"tokens {c['before_tokens']}->{c['after_tokens']} facts {len(kept)}/{len(FACTS)} missing={sorted(set(FACTS) - set(kept))} stale_instruction={stale} "
          f"history={len(rec['messages'])} messages", flush=True)
    if not o.no_questions:
        for q, rx in QUESTIONS:
            out = cli("-r", sid, "-p", q, "--format", "json").stdout
            try: answer = str(json.loads(out)["result"])
            except ValueError: answer = out[-200:]
            ok = bool(re.search(rx, answer, re.I)); good += ok
            print(f"   {'PASS' if ok else 'FAIL'} {q[:44]!r} -> {answer.strip()[:100]!r}", flush=True)
    totals["facts"] += len(kept); totals["answers"] += good; totals["stale"] += stale
    if run == 0: print("   summary:\n" + "\n".join("     " + l for l in summary.splitlines()[:60]), flush=True)
n = totals["runs"]
print(f"TOTAL backend={o.backend} model={o.model} runs={n}/{o.runs} facts={totals['facts']}/{n * len(FACTS)} "
      f"answers={totals['answers']}/{0 if o.no_questions else n * len(QUESTIONS)} stale={totals['stale']}")
