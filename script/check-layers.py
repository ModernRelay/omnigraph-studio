#!/usr/bin/env python3
"""Fail if a crate depends on a Studio crate in the same or a higher layer.

Layers are defined in docs/architecture.md; keep this table in step with it.

`--wasm-packages` prints the `-p` arguments for the crates that build for a browser
(wasm32-unknown-unknown), which CI's `wasm` job checks, and does nothing else.
"""
import glob
import sys
import tomllib

LAYERS = {
    "studio_actions": 0,
    "address": 1,
    "studio_settings": 1,
    "studio_theme": 1,
    "graph_client": 2,
    "control_client": 2,
    "oauth_client": 2,
    "model": 2,
    "agent_provider": 2,
    "gq_language": 2,
    "studio_ui": 2,
    "graph_store": 3,
    "studio_update": 3,
    "filter_words": 3,
    "studio_workspace": 4,
    "change_cards": 4,
    "studio_control": 5,
    "command_palette": 5,
    "type_table": 5,
    "relationship_tree": 5,
    "graph_canvas": 5,
    "query_editor": 5,
    "review": 5,
    "history": 5,
    "agent_chat": 5,
    "studio": 6,
    "studio_bench": 6,
}
NO_GPUI = {
    "address",
    "graph_client",
    "control_client",
    "gq_language",
    "oauth_client",
    "model",
    "agent_provider",
    "filter_words",
}
# The crates without GPUI that build for a browser today (wasm32-unknown-unknown), checked by CI
# so they keep building. The rest of NO_GPUI need work first: `graph_client`, `oauth_client` and
# `model` reach `async-io` through `smol`, and `filter_words` through `model`. `agent_provider`
# never will: it starts the agent as a process on this computer.
WASM = {
    "address",
    "control_client",
    "gq_language",
}

if sys.argv[1:] == ["--wasm-packages"]:
    print(" ".join(f"-p {name}" for name in sorted(WASM)))
    sys.exit(0)

errors = []
for manifest in sorted(glob.glob("crates/*/Cargo.toml")):
    data = tomllib.load(open(manifest, "rb"))
    name = data["package"]["name"]
    if name not in LAYERS:
        errors.append(f"{name}: not in the layer table (docs/architecture.md, script/check-layers.py)")
        continue
    deps = set(data.get("dependencies", {}))
    for table in data.get("target", {}).values():
        deps |= set(table.get("dependencies", {}))
    for dep in sorted(deps):
        if dep in LAYERS and LAYERS[dep] >= LAYERS[name]:
            errors.append(f"{name} (layer {LAYERS[name]}) depends on {dep} (layer {LAYERS[dep]})")
    if name in NO_GPUI and deps & {"gpui", "ui", "theme", "gpui_tokio"}:
        errors.append(f"{name} must not depend on GPUI")
for name in sorted(WASM - NO_GPUI):
    errors.append(f"{name} builds for a browser (WASM) but is not in NO_GPUI")

if errors:
    print("\n".join(errors))
    sys.exit(1)
print(f"layers ok: {len(glob.glob('crates/*/Cargo.toml'))} crates")
