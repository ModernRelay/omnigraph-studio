# Omnigraph Studio

The Knowledge IDE for [Omnigraph](https://github.com/ModernRelay/omnigraph): a fast,
GPU-rendered desktop app to visualize your ontology and graph, inspect knowledge, and review
what agents change before it merges.

![Studio switching the Person table to a branch, whose rows show what it adds, changes and removes inline, then opening a person as a page, exploring their relationships on the canvas and in the tree, catching a typo in a query before it runs, and reviewing the branch's changes before the merge](docs/images/demo.gif)

## Download

| Platform | File | Needs |
|---|---|---|
| macOS, Apple silicon | [Omnigraph-Studio-arm64.dmg](https://github.com/ModernRelay/omnigraph-studio/releases/latest/download/Omnigraph-Studio-arm64.dmg) | macOS 12 or later |
| Windows, x86_64 | [omnigraph-studio-windows-x86_64-setup.exe](https://github.com/ModernRelay/omnigraph-studio/releases/latest/download/omnigraph-studio-windows-x86_64-setup.exe) (installer) or [.zip](https://github.com/ModernRelay/omnigraph-studio/releases/latest/download/omnigraph-studio-windows-x86_64.zip) | Windows 10 1809 or later |
| Linux, x86_64 | [omnigraph-studio-linux-x86_64.tar.gz](https://github.com/ModernRelay/omnigraph-studio/releases/latest/download/omnigraph-studio-linux-x86_64.tar.gz) | glibc 2.35 or later |
| Linux, arm64 | [omnigraph-studio-linux-aarch64.tar.gz](https://github.com/ModernRelay/omnigraph-studio/releases/latest/download/omnigraph-studio-linux-aarch64.tar.gz) | glibc 2.35 or later |

The macOS app is signed and notarized, and installs its own updates. The Windows installer
needs no administrator rights. Neither Windows file is signed yet, so SmartScreen may ask
first: choose More info, then Run anyway. Every version is on the
[releases page](https://github.com/ModernRelay/omnigraph-studio/releases).

## Open a graph

Studio keeps its own list of graphs. File → Open Graph… shows them, the servers your
`omnigraph` CLI's operator file names (`~/.omnigraph/config.yaml`, which Studio reads and never
writes), and the clusters of Omnigraph Cloud once you sign in. Add by address takes a server's
URL and a graph id, or another control plane's address. A server that asks for a token gets one
from you, kept in Studio's own keychain item.

A graph has a link that opens it on any computer whose Studio can reach it, with that person's
own access: Copy Link (⌘⌥C) copies the one to the tab in front, and the CLI opens one too:

```bash
omnigraph studio --target <target> --graph <graph>
```

That needs a CLI that sends links by address (`protocols.studio` 2 in `omnigraph version
--json`). A link to a graph in your list opens it. One to a cluster of a control plane you hold,
or to a server your operator file names, asks before adding the graph; any other is refused.
On Linux,
the link reaches Studio once its desktop entry handles the scheme: copy `share/applications/omnigraph-studio.desktop` from the tarball to
`~/.local/share/applications`, put `omnigraph-studio` on your `PATH`, then run
`xdg-mime default omnigraph-studio.desktop x-scheme-handler/omnigraph-studio`. The Windows
installer registers the scheme itself.

A program you run, such as a coding agent in a terminal or a script, can drive Studio's windows
with the actions you run yourself, through Studio's control socket: a local socket only your
user account can open. It reads what the windows show with `omnigraph-studio view` and runs an
action with `omnigraph-studio do`: it opens a type's nodes as a table or as cards, a node, a
query or a branch's review, saves a view, or proposes text that you save. It cannot write a
graph or change a setting. This is on as Studio comes, and the status bar says "Control on"
while it is. While a program runs an action, the same place says which program and which action,
then whether it was done or declined and why; a click lists the recent ones. Turn off
Settings › Control › Allow other programs, such as agents, to control Studio, and a program can
only ask what Studio offers.
`omnigraph-studio skill show` prints the guide to give an agent, and `omnigraph-studio actions`
lists what it may run.

To put `omnigraph-studio` on your PATH, run "Studio: install command" from the command palette.
On macOS it links it into `/usr/local/bin`, asking for your password when that folder needs it;
on Linux into `~/.local/bin`; on Windows it adds Studio's folder to your PATH. A terminal opened
afterwards finds it.

The server needs to run Omnigraph 0.14 or later.

A server that asks for a token gets it from Studio's own keychain item for that server: type it
where Studio asks. A token never goes in a link or an argument.

## What you can do

- **Browse.** A table for each node and edge type, with sorting, filters, grouping and saved
  views, read page by page on the server. Edit cells, or stage edits across rows and save them
  as one change.
- **Explore.** Open any node as a page, then follow its relationships in a tree or on a canvas.
  The ontology view draws the schema's types and how they relate.
- **Query.** Write `.gq` queries with highlighting, completion and errors as you type. ⌘↵ runs
  the query under the cursor, and a mutation asks first, naming the branch it writes to.
- **Review and merge.** See each entity a branch changed whole, with its unchanged values and
  relationships around what changed. What you have not opened stands out; reject one entity, a
  type or the whole branch, and one action then undoes what you rejected on the branch and
  merges the rest.
- **Go back in time.** Open any table, query or node as it was at an older commit.

⌘K opens the command palette, ⌘P goes to any type or node, and `?` lists every shortcut.

## How it's built

Studio is a Rust app built on [GPUI](https://github.com/zed-industries/gpui),
the framework the Zed editor is made with, and it reuses Zed's editor, UI and theme crates.
Every frame is drawn on the GPU (Metal on macOS, Vulkan on Linux, DirectX on Windows), with no
web view in between. On an M5 Pro a table frame takes about 4.4 ms
([perf reports](docs/perf/)).

If you use Zed, a lot will feel familiar: `keymap.json` takes Zed's keymap format, and
`settings.json` reloads when you save it. The query editor links `omnigraph-compiler`, the same
parser and type checker the server runs, so you get the server's errors before you run
anything.

To build it and run it against a sample graph, see [docs/development.md](docs/development.md).

## License

GPL-3.0-or-later, because Studio links Zed's GPL-3.0 crates ([LICENSE](LICENSE)). Omnigraph
itself is MIT and is not affected: Studio talks to it over HTTP and links only the MIT-licensed
`omnigraph-compiler`. The Inter font is under the SIL Open Font License 1.1, and the
[Nucleo](https://nucleoapp.com) icons in `assets/icons/nucleo/` are used under Nucleo's own
licence, not the GPL ([NOTICE](assets/icons/nucleo/NOTICE)). The agent panel ports parts of
[MonoCode](https://github.com/hardbeat920/monocode)'s conversation UI
([NOTICE](crates/agent_chat/NOTICE)) and the design of [bb](https://github.com/get-bb/bb)'s
provider bridge ([NOTICE](crates/agent_provider/NOTICE)), both under the MIT licence.
