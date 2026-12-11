# Agent skills for working on Studio

Skills that coding agents load when they work in this repository. Codex reads `.agents/skills/`;
`.claude/skills` is a symlink to it, so Claude Code reads the same files.

## jakubkrehel/skills

Every folder in the table below is a copy of a skill of that name, unmodified: `skills/` from
[jakubkrehel/skills](https://github.com/jakubkrehel/skills) at commit
`547d415dc10a23e66088eba5aa6664e6e772432c` (2026-11-18). They are MIT-licensed;
`LICENSE-jakubkrehel-skills` is their license.

| Skill | Use it for |
|---|---|
| `better-interface` | A review of a view across all the skills below, as one ranked report |
| `better-ui` | Polish: radius, optical alignment, elevation, icons, motion |
| `better-layout` | Grouping, alignment, reading order, room for longer text |
| `better-typography` | Type scale, spacing, truncation, numbers |
| `better-colors` | Palettes, semantic tokens, contrast |
| `better-accessibility` | Keyboard and focus, accessible names, motion, zoom |
| `better-writing` | Labels, errors, empty states, confirmations |
| `interface-review` | The interface problems a branch or PR introduced (user-invoked) |
| `explain-interface` | How a site or effect was built, from a URL or a screenshot (user-invoked) |
| `build-design` | Building a view from a Figma file or an image |
| `break`, `state-machine`, `variant` | A component under every scenario, every state, or several variants (user-invoked) |
| `afk`, `upskill` | Unattended improvement passes; skills and hooks from past sessions (user-invoked) |

Their examples are CSS, Tailwind and React, and some render on a web page. Studio is GPUI, so:

- Express each fix in GPUI and Studio's design tokens, never in a second styling system.
- Where Studio already has a rule, Studio's rule wins: nested corners through
  `ds::radius::around`/`within` and Zed's buttons at `radius::BUTTON` (spec 002, Visual language),
  colours and sizes as tokens only (`script/check-design-tokens.py`), what a keystroke may
  draw (`docs/drawing.md`), and a destructive action confirmed with ↵ or its button, never by
  typing a name (constitution IV; `better-writing`'s "Type 'acme-web' to confirm" does not
  apply).
- Advice that only applies to a browser (`will-change`, `text-wrap`, `-webkit-font-smoothing`,
  the browser's Animations panel) has no GPUI counterpart; skip it, or use its GPUI
  equivalent where one exists. ARIA has one: GPUI's elements take a `role` and `aria_*`
  properties (`aria_label`, `aria_description`, `aria_selected` and the rest, on `div`), which
  reach the platform's accessibility tree through AccessKit. Apply `better-accessibility`'s
  ARIA advice through them.
- Where a skill renders a component on a throwaway web page (`break`, `state-machine`,
  `variant`), draw it in a GPUI test or an offscreen snapshot instead
  (`crates/studio/examples/snapshot.rs`).

To move to a newer upstream version, replace these folders with that commit's `skills/` and its
`LICENSE`, and update the commit and date above.

## zed-industries/gpui

`gpui-test` and `gpui-bench` are copies of the skills of those names, unmodified: `.agents/skills/`
from [zed-industries/gpui](https://github.com/zed-industries/gpui) at tag `v0.3.0`, commit
`531fd5df2f7fb9c6f8406f885c5254dfa5755ba9` (2026-12-09), the release GPUI's own repository first
published. GPUI writes them for applications built on it as well as for work on GPUI. They are
Apache-2.0; `LICENSE-gpui-skills` is their license (GPUI's `LICENSE-APACHE`).

| Skill | Use it for |
|---|---|
| `gpui-test` | `#[gpui::test]`: its arguments, seeds and iterations, `TestAppContext`, a test that will not park, a flaky test made to repeat |
| `gpui-bench` | `#[gpui::bench]` and `BenchAppContext`: a benchmark shaped like production, its frame and responsiveness numbers, before and after a change |

Studio takes GPUI from Zed's release tag (`docs/zed-pin.md`), not from this release, so a skill
can name an API the pinned GPUI does not have yet, or no longer has. Where they differ, the
code at the pin is right: read it under the pinned tag in Cargo's git checkout. Studio's own
rules still win, as above: what a keystroke may draw (`docs/drawing.md`) and the draw-count
tests it asks for.

To move to a newer upstream version, replace these two folders with that commit's and its
`LICENSE-APACHE`, and update the tag, commit and date above.
