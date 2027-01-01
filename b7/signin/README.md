# Sign in to Omnigraph Cloud, one action (28ed932d)

`before/` is 1bdb212a, `after/` is 28ed932d. `empty-window` (no graph: "Open a graph", then "Sign in to Omnigraph Cloud"), `picker-graph-open` (the Graphs scope: the row after the graphs, before Connections…), `palette-graph-open` and `palette-no-graph` (⌘K, "sign in"; All scope).
Sign in was never invoked: no browser, no network, no credential. Each capture ran with a fresh EMPTY temporary HOME, OMNIGRAPH_HOME, OMNIGRAPH_STUDIO_DATA and XDG dirs, a clean environment and one loopback fixture server (none in the no-graph frames).
The first-run Open dialog cannot open in the headless tool with no graph; its row is the same one as in `picker-graph-open`, covered by a headless test.
