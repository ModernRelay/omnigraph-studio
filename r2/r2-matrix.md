# Round 2: signed-in Claude Code acceptance runs

Claude Code 2.1.328 (Sonnet 5.5), signed in, driven through Studio's real app offscreen with keys as a person types; each run in disposable folders; sentinel credentials in Studio's environment. Full results are in spec 056, "Acceptance matrix".

| Still | Run |
|---|---|
| r2-00 | Before (`ac3fc53a`, demo): the approval card |
| r2-01 | A real Write approval: the full path and content; Allow by `ctrl-y` wrote the file, Deny by `ctrl-alt-n` wrote nothing |
| r2-02 | A real AskUserQuestion card; key `1` answered "Red" |
| r2-03 | A message sent while a story streamed, answered after the story's result |
| r2-04 | The empty state's trust text, from the provider's policy row |
| r2-05 | The access menu, its tooltip no longer over it |
| r2-06 | Restarted after quitting with a command running: the session kept, nothing resent; resumed, Claude recalled the exact command |
| r2-07 | Full access refused by Claude Code as root (shown), a new folder starting fresh, local agents turned off mid-turn ending the command and refusing the next message |
