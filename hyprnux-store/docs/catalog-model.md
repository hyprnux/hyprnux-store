---
title: "Catalog model"
---

# Catalog model

What the store shows is built from two values, in `src/catalog/`. The layer has no iced, no
network and no process; it holds what the backends and the AppStream data say, grouped for the
screens. The design around it is in `architecture.md` section 2b.

## Offering: the atom

An **Offering** is one concrete package in one source. Everything with a state lives here.

| Field | Meaning |
|---|---|
| `key` | the package's identity in its source (below) |
| `status` | `available` with the version offered, or `installed` with its version, why (`explicit` or `dependency`), the version the source offers now (`null` when it no longer offers it) and `update` (whether the source updates it to the offered version with what waits; it makes the card "Update") |
| `download_bytes` | what an install downloads, when the source says |
| `siblings` | the other apps the same package holds: installing one installs them all |
| `listing` | what this source says about it: AppStream id, name, summary, description, developer, license, categories, keywords |

Versions are the source's own strings, shown as is; only a backend compares them.

### The package key

Each source has its own key type, never one name for all: a name alone cannot tell apart a
Flatpak in the person's installation and the same ref in the system one, two branches of one app,
or an AppImage file. The source follows from the key, so a key cannot name one source's package
under another.

| Source | Key | Note |
|---|---|---|
| pacman | `repo`, `name` | installs name `repo/name`; `repo` is `null` for a package installed that no sync database has, which can be removed, never installed |
| Flatpak | `installation` (`user` or `system`), `remote`, `ref` (`app/<id>/<arch>/<branch>`) | user and system, `stable` and `beta`, are distinct Offerings. An install is asked for everyone (`system`) by default: the review's `ForWhom` decides, from the settings and whether the account is an administrator, and falls back to `user` when no source for everyone allows it. A `system` Offering already installed and not the person's (read from disk, never from `flatpak`) is shown installed with its badge and no button |
| AppImage | `file` | the file's name in the store's folder, given by the store (below) |
| Snap | `name` | the channel is a choice made at install, not an identity |
| AUR | `name` | |

Every part is a validated identifier, read back through the same parser.

An AppImage's key is the app's sanitized name, without version or architecture: `Foo.AppImage`, or
`Foo-2.AppImage`, `Foo-3.AppImage`… when the name is taken. The store gives it once, when it moves
the file into `~/Applications`, and records it in `~/.local/share/hyprnux-store/appimages.json`
with where the file came from. The dropped file's own name (`Foo-1.2.3-x86_64.AppImage`) is never
the key, so an update keeps it. A file renamed by hand outside the store no longer matches its
record and counts as absent. The key's parser refuses a name with a `.` before the suffix, an
architecture word or a number after the first word; the naming function drops the version.

## App: a grouping

An **App** is one to N Offerings that share an identity, and nothing more: its `id` (the
AppStream id), its `aliases` (the other ids merged into it: an untyped component folded in by its
launchable, such as `org.birdfont.birdfont` into `birdfont.desktop`, or an editorial alias, once the
editorial format carries them; a lookup, search or link by an alias reaches the App), its `kind` and
its `offerings`. It has no
state of its own: whether it is installed is whether one of its Offerings is. Building one sorts
the Offerings by key and the aliases by name, so the same Offerings in any order give the same
App; an App with no Offering, or with one package twice, is refused.

`kind` is the Application or System flag, with one more value: `application`, `tool` (an app for
the terminal, listed after the apps) or `system` (libraries, drivers, fonts, runtimes, kept out of
the app lists).

Which Offerings form one App is decided on identifiers only: the normalized AppStream id, the
desktop-id launchable, editorial aliases and Flathub's `provides` (below).
Similar names are never merged silently.

## Localized text

A localized field maps a language to its value, in JSON one object with the untranslated value
under `C`:

```json
{ "C": "Fast, Private & Safe Web Browser", "fr": "Navigateur web rapide, privé et sûr" }
```

A lookup tries the language asked for, each shorter form of it (`fr-CA`, then `fr`), the
untranslated value, then `en`, and stops there: a field never shows another language, and when
none of these exists the caller takes the field from its next source. Language tags are stored in
one spelling (`pt-BR`, `zh-Hant-TW`). Reading skips and counts an entry whose tag is refused (a
POSIX modifier such as `sr@latin`) or that repeats a language, and keeps the rest of the field.

## The main button

The main button follows one Offering:

1. an installed Offering wins, so the button follows the source the app came from;
2. otherwise the editorial `recommended_source` (once the editorial format carries it), then the
   person's source order (by default
   pacman, Flatpak, AppImage, Snap, AUR, apt);
3. AUR and Snap are never preselected while another source offers the app, whatever the order or
   the recommendation says; when one of them is the only source, it is. An order that puts them
   above pacman, Flatpak or AppImage has that part ignored and reported: they move just after
   those three, keeping their own order;
4. two Offerings of one source go by their key, the person's Flatpak installation first. Within
   pacman the order must be pacman.conf's repo order, never alphabetical, so that a package is
   installed from the first repo providing it and edition gating holds; the pacman catalog reader
   brings this by giving an Offering only for that repo.

The first rule sits alone in one function, so it changes in one place.

## Flathub and Arch: linking and budget

The Flathub catalog is the AppStream the person's installation has fetched; what it installs
goes to the installation `ForWhom` picks (everyone by default, above). It is linked to Arch's
entries by identifier only (`src/catalog/flatpak_link.rs`), by the first
of four automatic rules that holds:

1. the normalized AppStream ids (a final `.desktop` removed, case kept) are equal;
2. the AppStream desktop-id launchable (`<launchable type="desktop-id">`, an identifier the
   component declares) they share, unique on both sides;
3. an editorial alias (`src/catalog/flatpak_link/aliases.rs`): a catalog id and a Flathub id, each
   line with its proof (the Arch package's url and Flathub's homepage, or why they are one project);
4. a `<provides><id>` (the ids an app was known by), either way: an id Flathub's component provides
   is the catalog app's id, or one folded into it; or an id the catalog app's components provide is
   the Flathub app's id. Either way the id names one Flathub app and one catalog app. `<provides>`
   is parsed only when the reader's `Origin` asks (`with_provides`): for the remote named `flathub`
   and for Arch's catalog (`swcatalog.rs`), at most 16 ids a component (more skips the component;
   Arch's most is 4), each a valid app id (else dropped and counted).

The four rules join Flathub's apps only. An app of another remote joins a catalog app only through
an editorial alias that names that remote (`REMOTE_ALIASES`, none yet); otherwise it is an app of
its own, never put with pacman's or Flathub's offers: its id when no other app has it (two such
remotes with one id are one app), else `<id>.<remote>`. Its page says where it comes from, at both
levels (« Flatpak depuis gnome-nightly »).

The name and homepage never join (`src/catalog/suggest.rs`): a Flathub app nothing joined and a
catalog app with no Flathub offer, of the same normalized name and a shared upstream, are only a
suggestion, never applied, counted by `--check-catalog` and shown in Advanced as one line on each
page; Basic shows nothing. The `NEVER_JOINED` pairs are never suggested.

The proven alias goes before `<provides>`, which any Flathub packager writes, and an app an alias
names (on either side, its other side offered or not) is never joined by a provided id: another app
that claims Bitwarden's id never takes Bitwarden's card.

A Flathub ref names the id as written: `app/org.telegram.desktop/…` is Telegram's own ref, whose
`.desktop` is part of its name, so such an app is offered too. An id that appears twice on one
side is never merged and is counted. The pairs of `NEVER_JOINED` (real ids: Arch's Chromium and
Google Chrome or Brave, Code - OSS and Visual Studio Code, Thunderbird and its ESR, Zed and Zed
Preview, Godot and Godot 3 or GodotSharp, gPodder and gpodder-adaptive, virt-manager and
virt-viewer) are never joined by rules 2 to 4, whichever side holds which id. Each build logs one
line with how many apps each rule joined, how many joins the pairs refused and how many ids were
ambiguous: counts only. The result does not depend on the order of its inputs and linking twice
changes nothing.

An app in both sources is one App with a pacman and a Flatpak Offering (pacman main, Flathub
second); an app only Flathub has gets Flathub as its main Offering. An Offering of another remote
joins an App only by its remote's alias (above), and is never main in front of a Flathub one.
The status is `installed` when the
person's installation or the system's holds the id from that remote, else `available`. On the
app's page the choice then reads « Version »: « Version officielle » and « Version Flathub », and
under it one line per version says what it is: « mise à jour avec le système » for the
official one, « isolée, non vérifiée par Hyprnux » for Flathub's.

Arch and Flathub share one budget of retained memory, 64 MiB with the search index
(`src/catalog/budget.rs`): a component that does not fit is dropped whole and the collection says
it was cut for the budget. Three rules keep Flathub from crowding Arch out or hiding its own cost:
the Flatpak read counts only the translations it keeps (the language it reads, then the
untranslated text); the search index is counted by the distinct words and trigrams it holds, not
by a flat figure per app; and the pacman documents' index share is reserved before the Flatpak
read, which gets the rest (Flathub first among the remotes, so a cut falls on another remote's
apps). The design is in `architecture.md` section 2b.

## Editorial marks

An editorial entry (a pick, a starter, a new app) names an app id and one or more pacman
`(repo, package)` pairs. Its id resolves as any lookup does, an alias included; it marks that App
only when one of the App's own Offerings is one of those pairs and pacman certainly installs that
name from that repo first (every repo before it read in full). A name alone, a package of the same
name in another repo, or another App holding the alias never gets the mark. The mark records the
key of the Offering that matched (`Marks::matched_offering`): what shows it must target that key,
or show it only when the chosen offer is that key.

## Example

Firefox from pacman (installed), Flathub and Snap, as `src/catalog/golden/firefox.json` holds it
(listings shortened):

```json
{
  "id": "org.mozilla.firefox",
  "aliases": ["firefox.desktop"],
  "kind": "application",
  "offerings": [
    { "key": { "source": "pacman", "repo": "extra", "name": "firefox" },
      "status": { "state": "installed", "version": "156.0.1-1", "reason": "explicit",
                  "offered": "156.0.1-1", "update": false },
      "download_bytes": 88960503, "siblings": [], "listing": { "…": "…" } },
    { "key": { "source": "flatpak", "installation": "user", "remote": "flathub",
               "ref": "app/org.mozilla.firefox/x86_64/stable" },
      "status": { "state": "available", "version": "156.0.1" },
      "download_bytes": null, "siblings": [], "listing": { "…": "…" } },
    { "key": { "source": "snap", "name": "firefox" },
      "status": { "state": "available", "version": "156.0.1-1" },
      "download_bytes": null, "siblings": [], "listing": { "…": "…" } }
  ]
}
```

The main button follows the pacman Offering, since it is installed; without it, Flathub.
