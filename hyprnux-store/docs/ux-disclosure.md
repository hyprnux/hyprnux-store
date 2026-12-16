---
title: "Basic and Advanced"
---

# Basic and Advanced

The store has two disclosure levels and no third.

- **Basic** answers "what is going to happen to me": which apps change, how
  long, whether a password or a restart is needed, and what to do when it
  goes wrong.
- **Advanced** answers "what exactly happens": sources, names, versions,
  each command, its output.

Advanced only adds. A screen never hides in Advanced what Basic shows, and
Basic never needs Advanced to finish a task.

## Where the level comes from

- The level is Settings' `showAdvanced` key (a boolean) in
  `$XDG_CONFIG_HOME/hyprnux-settings/preferences.json`. The store reads that
  key only, never the others. Settings saves the file atomically (it writes
  a temporary file and renames it over), so the store watches the
  `hyprnux-settings/` folder with inotify, not the file, and reads the file
  again when an event names it. It never writes it and keeps no copy. A
  missing or invalid file, one over 64 KiB or not a regular file, a missing
  key or a value that is not `true` means Basic. A debug build's
  `--qa-level` fixes the level: the file is then neither read nor followed.
- **See details** opens the Advanced sections of one transaction (its
  review, progress and result, or an error). It lives in memory with that
  transaction, is never saved, and leaves the level alone.

## Per screen

| Screen | Basic | Advanced adds |
|---|---|---|
| Discover | Shelves of featured apps and collections and "New on Hyprnux" when editorial data exists, the category tiles | Nothing |
| Search | Apps as you type, one row per app, sort and the Free software only filter, and the Hyprnux picks filter when the catalog holds a pick, "More results" folded, community apps last under their own heading when AUR is on, "No results" that offers to widen | Each result's source; the Source filter, when there is more than one source; AUR apps also when they are only seen (the "See AUR apps without installing them" setting) |
| App page | Name, tagline, one main button, "Source" and "Another source" when there are several offers, one safety line, About, Information, screenshots when there are some, similar apps, add-ons, Remove | The technical sheet per source: name, version, license, sizes, maintainer, what it needs and what needs it, files, install reason; Flatpak permissions; the AUR review |
| Installed | Apps, then Tools, "Came with Hyprnux" badges, "See system components (N)" | The detail of the system update's action panel; planned: each row's source, install reason, local installs (a row's package name shows at both levels) |
| System | Fonts, Drivers, Runtimes, Libraries and tools, read only | Nothing yet (the screen is read only at both levels; install and remove, `.pacnew` files and cleanup are planned) |
| Updates | "System update" with its size and one button, one row per Flatpak or Snap app, Community apps when AUR is on, "Update everything", the news banner | The list behind "System update" (old and new versions), the full news items, the transactions history |
| Sources | One card per source: on, off or absent, what it brings and costs in one sentence, "Manage sources" | Each source's manager, its repositories or remotes, the Flatpak scope |
| Transaction review | What changes in plain words, the download size, the password note, "Restart to finish" when known | Every package with its version, replacements, what gets pulled in, each step's exact command (copyable) and who runs it |
| Transaction progress | The phase ("Downloading…", "Finishing… Don’t turn off the computer."), progress, the queue | The live output |
| Transaction result | One sentence and one action ("Try again", or "See the new plan" when the plan changed; Open and Restart are planned), per `copywriting.md` | The log, what pacman decided by itself, the command to run by hand |
| My toolbox | Slots, the recommended app and why, Install, "Other choices", "6 of 9" | Each choice's source, name and exact command |

Planned, not built: the Sources and My toolbox screens, the "Came with Hyprnux" badge, "Manage
sources" and "Restart to finish".

In Basic, review, progress, result and every error offer "See details".

## In the catalogs

Where a string sits in `locales/*.json` says who sees it.

- A key with an `advanced` segment is Advanced: a group of strings shown
  only there (`store.plan.advanced.chosen.key`,
  `store.plan.refused.advanced.problem.long_line`).
- A key with a `detail` segment is Advanced: the facts half of a
  `basic`/`detail` pair (`store.plan.refused.conflict.detail`).
- Every other key is Basic. Name a Basic button that opens details
  `see_details`, never `detail`.

`cargo run -- --check-locales` refuses (`basic-word`) a Basic string that
uses a word of the list in `copywriting.md`, naming the key, the language
and the word. The match is a whole word, any case, plurals included;
placeholders and the source tag "(pacman)" are left out. The words live in
`src/i18n/wording.rs`.

The Settings pages' catalogs (`settings.d/hyprnux-store/locales/*.json`)
have no such segments: a string there is Advanced when its page puts it
under a section or control marked `"advanced": true`, Basic otherwise (a
string no page uses included). The same check holds the Basic ones to the
same words.
