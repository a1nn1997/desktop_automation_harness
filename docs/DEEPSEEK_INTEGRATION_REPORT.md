# DeepSeek integration report

| Check | Result |
|---|---|
| Real backend runs | PASS: `@deepseek-ai/dsh-compaction-basic` 0.3.0-rc.4 returned compaction IDs |
| Occupancy reduced | PASS: 3123 to 2160 estimated tokens, source 1..4, retained 5..6 |
| Summarizer has no tools | PASS: 0 tools in the captured request |
| Fallback labelled | PASS: `auto` with packages missing reports native and the reason |
| Timeout | PASS: no summary applied, no helper process or temp directory left |
| Obsolete result | PASS (unit test): discarded when another compaction was committed first |

The model endpoint was a local fixture, so summary quality with a real model is UNVERIFIED. An obsolete compaction is rejected when saved; it is not cancelled while running. Evidence: `evidence/deepseek-compaction.txt`.
