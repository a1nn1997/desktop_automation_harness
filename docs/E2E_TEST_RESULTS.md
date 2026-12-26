# End-to-end results: milestone 2

## Lifecycle
```
PASS CLI-10 run with an open silent pipe | 3.1s note: no piped input arrived, continuing with the prompt onl
PASS CLI-10 -p with an open silent pipe | 3.0s note: no piped input arrived, continuing with the prompt onl
PASS CLI-10 /dev/null adds no wait | 0.02s
PASS CLI-10 piped input is kept | 
PASS CLI-10 slow producer is read to the end | 
PASS CLI-10 without a prompt stdin is awaited | 
PASS CLI-10 redirected file | 
PASS UI-12 two requests of four tokens | {"final_response_output_tokens": 4, "input_tokens": 20, "output_tokens": 8, "requests": 2, "tool_calls": 1, "total_tokens": 28}
PASS UI-12 omitted final usage is not invented | {"final_response_output_tokens": null, "input_tokens": 10, "output_tokens": 4, "requests": 2, "tool_calls": 1, "total_tokens": 14}
PASS Crash recovery: 200 random kills | acknowledged=97 killed=103 corrupt=0 lost=[]
PASS Crash recovery: partial files are removed | seen during kills: 1
PASS Subagents: finished result reaches the next message | started=True
PASS Subagents: result is delivered once | 
PASS Subagents: output is never a system message | 
PASS Subagents: wait_agent reports a run that finished long ago, once | ['{\n  "agent": "side-task",\n  "description', '{\n  "completions": [\n    {\n      "agent"', '{\n  "completions": [],\n  "note": "No new']
PASS Subagents: no orphan processes after exit | pid 416064
PASS Images: 24 reads of 8 MB do not accumulate | RSS MB after 1/8/24 reads: 17/37/41, session file 116481 bytes
PASS Images: an image over budget leaves a valid request, original kept | request=9620 bytes, invalid image parts=0 
PASS Attachments: kept once in the conversation | 
PASS Observability: events and metrics are emitted | missing=[]
PASS Observability: logs contain no conversation text | 51743 bytes of debug log
0 failed checks []
```
The previous build failed 10 of these 21.

## Desktop approvals and drafts
```
PASS Approval: nothing runs before a decision | requests=1
PASS Approval: Approve once runs the tool and finishes the turn | Wrote 7 bytes to approved.txt
PASS Approval: each action asks again and Deny blocks it | approval denied: denied by user
PASS Approval: closing the dialog denies | approval denied: denied by user
PASS Approval: two actions are decided separately | 
PASS Approval: Escape denies | approval denied: denied by user (Escape)
PASS Approval: closing the app does not run the tool | 
PASS UI-11 drafts are never sent by switching | 
PASS UI-11 restored draft is sent alone | ['IDEA_ONE_SENT']
PASS UI-11 second draft keeps its own text | ['IDEA_TWO_SENT']
PASS Approval: configured ask-every-time beats saved preferences | asked=True
0 failed checks []
```
The previous build failed 3 of these 11. Screenshots: `screenshots/m2-*.png`.

---

# Previous milestone

# End-to-end results

Release binaries, temporary sessions, local model fixture. The desktop ran on an isolated Xvfb display.

## Memory, original binary
```
FAIL E2E-01 concurrent recall | 0/20 iterations
FAIL E2E-02 2 writers | acked=2 recalled=1 tool_protocol=True tokens=70 0.54s
FAIL E2E-02 4 writers | acked=4 recalled=1 tool_protocol=True tokens=126 0.54s
FAIL E2E-02 8 writers | acked=8 recalled=1 tool_protocol=True tokens=238 0.55s
FAIL E2E-02 16 writers | acked=16 recalled=1 tool_protocol=True tokens=462 1.61s
FAIL E2E-03a 60 turns under budget keep the objective | projection=81
FAIL E2E-03b 100 turns with compaction | compactions=180 objective=False correction=False projection=3 history=200 messages=200
FAIL E2E-10 divergent legacy projection repaired | ['BASE', 'KEPT_AFTER', 'FOLLOWUP']
PASS E2E-10 pre-context schema loads | 11 messages
PASS E2E-06 killed writer leaves a usable session | ['user', 'assistant', 'user']
FAIL MEM-21 undo keeps concurrent turns | foreign=0 own=0
FAIL MEM-21 redo restores once | foreign=0 own=1
FAIL MEM-19 live session sees external turns | foreign=0 own=1
FAIL MEM-21 undo after compaction keeps history | messages=3
PASS MEM-14 workspace isolation | requests=1
12 failed checks ['E2E-01 concurrent recall', 'E2E-02 2 writers', 'E2E-02 4 writers', 'E2E-02 8 writers', 'E2E-02 16 writers', 'E2E-03a 60 turns under budget keep the objective', 'E2E-03b 100 turns with compaction', 'E2E-10 divergent legacy projection repaired', 'MEM-21 undo keeps concurrent turns', 'MEM-21 redo restores once', 'MEM-19 live session sees external turns', 'MEM-21 undo after compaction keeps history']
```
## Memory, new binary
```
PASS E2E-01 concurrent recall | 20/20 iterations
PASS E2E-02 2 writers | acked=2 recalled=2 tool_protocol=True tokens=70 0.54s
PASS E2E-02 4 writers | acked=4 recalled=4 tool_protocol=True tokens=126 0.54s
PASS E2E-02 8 writers | acked=8 recalled=8 tool_protocol=True tokens=238 0.55s
PASS E2E-02 16 writers | acked=16 recalled=16 tool_protocol=True tokens=462 0.59s
PASS E2E-03a 60 turns under budget keep the objective | projection=121
PASS E2E-03b 100 turns with compaction | compactions=23 objective=True correction=True projection=10 history=200 messages=200
PASS E2E-10 divergent legacy projection repaired | ['BASE', 'LOST_MIDDLE', 'KEPT_AFTER', 'FOLLOWUP']
PASS E2E-10 pre-context schema loads | 11 messages
PASS E2E-06 killed writer leaves a usable session | ['user', 'assistant', 'user']
PASS MEM-21 undo keeps concurrent turns | foreign=1 own=0
PASS MEM-21 redo restores once | foreign=1 own=1
PASS MEM-19 live session sees external turns | foreign=1 own=1
PASS MEM-21 undo after compaction keeps history | messages=10
PASS MEM-14 workspace isolation | requests=1
PASS E2E-08 model window switching | [(131072, True), (65536, True), (32768, True), (16384, True), (8192, True), (4096, True), (131072, True)]
PASS E2E-08 oversized input is refused, not cut | exit=1 requests=0
0 failed checks []
```
## Desktop, new binary
```
PASS E2E-04 new session starts empty | provider saw ['MESSAGE_FOR_B']
PASS E2E-04 payload excludes the other draft | requests=1
PASS E2E-04 drafts are never auto-submitted | 
PASS E2E-04 returning to A restores its draft | ['SESSION_A first', 'UNSENT_ONLY_A_SENT']
PASS E2E-05 open UI session sees CLI turns | [1, 1, 1, 1]
PASS E2E-05 both applications use equivalent context | cli=9 ui=11 messages
PASS E2E-05 history has every turn once | 
0 failed checks []
```
The original desktop binary failed all 7 checks; its provider received `UNSENT_ONLY_AMESSAGE_FOR_B`. Screenshots: `screenshots/ui-09-*.png`, `evidence/ui-09-before.png`.

Rerun: `python3 scripts/e2e_memory.py` and `python3 scripts/e2e_desktop.py --display :77`.
