# Connections, final (spec 068)

The "before" is `b7/clean/after/` (f23dccee): rows with a persistent token field and a graph-ID field.
Here (1bdb212a): `page-light`, `page-dark` (1440x900), `narrow-light`, `narrow-dark` (640x900): a control plane, a server that requires a token, one that lists no graphs to the credential, and the environment server, all loopback.
Dialogs: `token-dialog-light|dark|narrow`, `token-dialog-empty-error` (↵ with nothing typed), `open-by-id-dialog`, `add-dialog`, `add-error-light|dark`. No credential was typed in any frame.
Each capture ran with a fresh EMPTY temporary HOME, OMNIGRAPH_HOME, OMNIGRAPH_STUDIO_DATA and XDG dirs, a clean environment, and loopback fixture servers only.
