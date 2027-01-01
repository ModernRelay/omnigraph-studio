# Connections, redesigned (spec 068)

`before/` is a0cb6bec (the page with its top Look up form); `after/` is f23dccee.
`page-light`, `page-dark` (1440x900), `narrow-light`, `narrow-dark` (640x900): a control plane, a server that asks for a token (`before`: the same server added through the old form) and the environment server, all loopback.
`after/` only: `dialog-light` (Add connection, pasted address), `error-light`, `error-dark` (an address that answers nothing, said in the dialog), `dialog-narrow`. `before/error-light` is the old form's error.
Each capture ran with a fresh empty temporary HOME, OMNIGRAPH_HOME, OMNIGRAPH_STUDIO_DATA and XDG dirs, a clean environment, and loopback fixture servers only.
