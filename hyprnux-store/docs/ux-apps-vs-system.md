---
title: "Apps, tools and system components"
---

# Apps, tools and system components

Every package the store knows gets one kind: an **application**, a **tool** (a program you give
commands to, listed after the apps) or a **system component** (fonts, drivers, runtimes,
libraries). The kind decides where it shows (`ux-information-architecture.md`, section 4). The
code is `src/catalog/classify.rs`; it only reads facts it is given, and its reference cases are in
`tests/fixtures/catalog/classify/cases.json`.

## The rules, in order

The first rule that matches decides.

| # | Rule | Kind | Example |
|---|---|---|---|
| 1 | The editorial data names a kind (reserved: no per-app kind in the v1 editorial file yet) | that kind | the team keeps `fcitx5` out of the apps |
| 2 | AppStream says desktop application or web application | application | `firefox`, `cockpit` |
| 3 | AppStream says add-on | system component, also on the page of the app it extends | `zathura-pdf-poppler` on Zathura's page |
| 4 | AppStream says console application | tool | `nvtop`, `appstream` |
| 4 | No AppStream, installed, and a launcher that opens a text window | tool | `htop` |
| 4 | No AppStream, installed on purpose, programs in `usr/bin` and no desktop file | tool | `yt-dlp` |
| 5 | Any other AppStream type (font, runtime, input method, driver…) | system component | `cantarell-fonts` |
| 6 | No AppStream, installed, with a launcher a window opens from | application | `xterm` |
| 6 | A Flatpak app | application | `org.gnome.Calculator` |
| 6 | A snap with such a launcher | application | a snap with a desktop file |
| 6 | An AUR package nothing is known about, not installed yet | application (community) | sorted again once installed |
| 6 | Anything else | system component | `mesa`, `linux`, `noto-fonts`, `glibc` |

Debug packages (`firefox-debug`) are system components, whatever their source.

A **launcher** is a desktop file for an application with a name and a command, that is not hidden
(`NoDisplay`, `Hidden`) and is not limited to other desktops (`OnlyShowIn`, `NotShowIn`, judged
against Hyprland). Its text is read by `src/catalog/desktop.rs`, never interpreted.

## Where the rules are narrow

When a rule can be read two ways, the reading that keeps an odd package out of the apps wins.

- A hidden or other-desktop entry is not a launcher. A package whose only entries are such, with
  programs in `usr/bin`, is a system component, not a tool: it has a desktop file, so the last
  clause of rule 4 does not apply.
- A package with a launcher that opens a text window is a tool even when it also has a graphical
  one.
- Programs in `usr/bin` make a tool only when the person installed the package on purpose. A
  library installed because something needs it (`glibc`, `python`, a toolkit) stays a system
  component.
- A command-line tool pulled in as a dependency (or marked as such) shows under the system
  components, not under Tools, until the person installs it themselves or moves it.
- AppStream is trusted as written: a desktop application with a hidden entry is still listed
  as an app. The person's correction, below, is for those.
- A package that is not installed has no file list the store can read, so without AppStream it is a
  system component and waits in the search's "More results".

## What the person sees

- **Basic.** Apps and tools in Discover, categories and search; system components only on an exact
  name, under "More results". Installed lists apps, then tools, and ends with one link, « Voir les
  composants du système (N) » / "See system components (N)", where N counts the installed items
  sorted as system components. A component's page says « Composant du système » / "System
  component" (planned, not built).
- **Advanced.** The same lists, and on an app's page one line that says why it sits there, in
  plain words: « Classé automatiquement : aucune fenêtre à ouvrir » / "Sorted automatically:
  nothing to open". There is one sentence per rule above (Advanced strings under
  `store.catalog.advanced.sorted`).

## Correcting it (coming next)

The sorting is sometimes wrong, so the person will be able to correct it, on an app's page and in
a row's "…" menu: « Ranger dans le système » / "Move to system components" for an app, « Montrer
parmi mes applications » / "Show with my apps" for a component. The item moves at once, a toast
offers « Annuler » / "Undo", and the choice, kept per app, wins over the automatic sorting from
then on. Where the item now sits it shows « Rangé par vous » / "Moved by you" in place of the
automatic reason. Moving changes where an item shows, never what it is: removing a component
that something needs still goes through the review.
