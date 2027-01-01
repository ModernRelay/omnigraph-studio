# Review fix: Rename… from a graph's menu (offered graph)

`before/` is 171ebd1a, `after/` is ea127321. Steps: Add connection (a loopback fake that lists one graph, `ledger`), Open a graph, search "ledger", Shift-F10 (menu), ↓ ↵ (Rename…), type "Ledger (books)".
`1-menu`: the menu. `2-rename-chosen`: after Rename…: before, no field is drawn for an offered graph; after, the name field with Save. `3-rename-typed`: before, the typing went into the search ("ledgerLedger (books)"); after, it is in the name field.
Each capture ran with a fresh EMPTY temporary HOME, OMNIGRAPH_HOME, OMNIGRAPH_STUDIO_DATA and XDG dirs, a clean environment, and loopback fixtures only (the dev server and a small fake on 127.0.0.1).
