# PR #232 round 3 media

| File | What it shows |
|---|---|
| r3-01 | Signed-in Claude Code running `python3 -c 'import time; time.sleep(300)'` when Studio quits (head aaf0b413) |
| r3-02 | Studio restarted: the session kept, the cut-off turn noted once, nothing sent again; no program started by reopening |
| r3-03 | The next message resumed the same Claude session (59eb7f2d), which named the exact command |
| r3-04 | A demo conversation after 100 more turns, still streaming (row-rebuild measurement, docs/drawing.md) |

The command's process was present before quit and gone after Studio exited (probe of the run's folder).
