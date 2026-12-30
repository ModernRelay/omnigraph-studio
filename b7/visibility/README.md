# PR #261 frames (synthetic servers and config only)

`before/` is main at 992c8d03; `after/{light,dark,narrow}` is the PR. `narrow` is a 640 px
window with both docks open (the settings tab is about 360 px there).

After, in order: 01 picker · 02 graph menu (right click) · 03 after Hide · 04 Settings ›
Connection with the hidden graph · 04b after Show · 05 picker with the graph back · 06 Settings ›
Storage · 07 clear confirmation · 08 after clearing (`after-clear-files.txt`: the saved query
stays, the tabs file is gone) · light/09 Clear off while the graph is open.

**Partly superseded by spec 068** (`../connections/`): frames 04 and 04b show the old Connection section with its "Manage connections…" button, which the Connections page replaces. The other frames are current.
