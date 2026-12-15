# PR #232 review fixes: media

Before: the PR's previous head `4a768657`. After: `ac3fc53a`. Both recorded offscreen with Studio's snapshot example by `record.sh` (every frame drawn), encoded by `encode.sh`; the demo replays its checked-in recordings, no graph is open.

| Still | Before | After |
|---|---|---|
| 01 A message with no demo | Studio starts the installed `claude` in the folder it was launched from (`tmp`), with its whole environment | "Local agents are off": nothing starts until the setting is on, and the footer says so |
| 02 The approval | "Allow for this session" (a tool-wide grant); no file named | Deny / Allow once; the file the edit writes is named |
| 03 After Deny | "Edited cards.rs", as if the file changed | "Declined an edit" |
| 04 Access menu | Tooltip "What the agent may do without asking" | The words of the provider's policy row: what the program was told at launch |

`regression-tests-on-4a768657.txt`: each regression test, or the same scenario, run on the old code (failing). `regression-tests-now.txt`: the regression tests passing at the new head.
