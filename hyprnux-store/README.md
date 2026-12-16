---
title: "Hyprnux Store"
audience: contributor
---

# Hyprnux Store

The Hyprnux app store: find, install, update, remove and open apps from one
window that follows your desktop's theme and accent color. "Open" starts an
installed app in your own session; an app with nothing to start (a terminal
app, a tool with no launcher) says "Installed" and opens its page.

## Build and run

```bash
cargo run --release
```

## Command line

| Flag | Meaning |
|------|---------|
| `--lang <tag>` | Interface language, for example `fr` or `pt-BR`; by default the one Settings picks |
| `--search <text>` | Open the search for this text |
| `<link>` | Open a page: `hyprnux-store://app/<id>`, `hyprnux-store://updates`, `appstream:<id>`, or a Flathub `.flatpakref` file |
| `-h`, `--help` | Show the flag list and exit |

An unknown flag or a bad value prints a message and exits with code 2
without opening a window.

The other flags serve the store's own background runs, Settings and the
tests and checks of development; `hyprnux-store --help` lists them.

One store runs per session. Launched again, it hands its search or link to
the open window and exits. Links only open pages: nothing is installed,
removed or started from one. `hyprnux-store://updates` (exactly that, no
parameter) opens the Updates screen, so a launcher or a Settings page can
start the store there; in a running store it just shows that screen.

## Development

See `CONTRIBUTING.md` for the rules and the checks to run, and
`docs/architecture.md` for the design.
