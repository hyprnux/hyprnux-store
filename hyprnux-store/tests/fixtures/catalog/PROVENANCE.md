# Provenance of the catalog fixtures

One sandboxed system for the catalog layer (`root/`, a `SystemRoot::sandbox`), where the AppStream
data, the sync databases and the installed packages describe the same few apps, a recorded
AppStream excerpt of the component kinds `root/` lacks and a search corpus (`appstream/`), the
search's golden queries (`search/`), plus hand-made AppStream cases (`handmade/`), hostile ones
among them (`handmade/hostile/`). A test holds the folder to exactly the files listed here, under
200 KB in all.

## Privacy rule

Only public data is recorded: the public sync databases and the public AppStream data. Nothing
here comes from this machine's installed packages (`/var/lib/pacman/local`), and no file may hold a
home folder, a user name, a host name or a machine id. `scripts/record-fixtures.sh` refuses to
write a file that does, and a test refuses any fixture file that does, reading the values it looks
for from the environment and `/etc` when it runs. The test skips a user or host name too common to
tell a machine (`user`, `desktop`, `localhost`…), never the home path or the machine id.

The check exists twice and the two split words slightly differently: the script's Python check
blocks writing, the Rust test blocks the commit.

## Recorded: `root/`

Written by `scripts/record-fixtures.sh` on 2026-10-01 (dev-only, never run by a test), from:

- `archlinux-appstream-data` 20260910-1 (`extra`): `usr/share/swcatalog/xml/{core,extra,multilib}.xml.gz`;
- the sync databases `core`, `extra` and `multilib` of that day (pacman 7.1.0 / libalpm 16.0.1).

| File | What it holds |
|---|---|
| `usr/share/swcatalog/xml/core.xml.gz` | the real file's text, unchanged (`core` has no component) |
| `usr/share/swcatalog/xml/extra.xml.gz` | `org.mozilla.firefox`, `org.videolan.vlc`, `org.gimp.GIMP`, `org.gnome.cantarell`, `blobby`, `acme.desktop` |
| `usr/share/swcatalog/xml/multilib.xml.gz` | `com.valvesoftware.Steam.desktop` |
| `var/lib/pacman/sync/core.db` | `zlib-1:1.3.2-3` |
| `var/lib/pacman/sync/extra.db` | `archlinux-appstream-data-20260910-1`, `blobby2-1.1.1-3`, `cantarell-fonts-1:0.311-1`, `firefox-156.0.1-1`, `gimp-3.2.6-2`, `plan9port-20260826-1`, `vlc-3.0.23_2-16` |
| `var/lib/pacman/sync/multilib.db` | `steam-1.0.0.87-3` |
| `var/lib/pacman/local/ALPM_DB_VERSION` | `9`, as libalpm writes it |
| `var/lib/pacman/local/firefox-156.0.1-1/{desc,files}` | **synthesized**, installed explicitly |
| `var/lib/pacman/local/zlib-1:1.3.2-3/{desc,files}` | **synthesized**, installed as a dependency |
| `var/lib/pacman/local/cantarell-fonts-1:0.311-1/{desc,files}` | **synthesized**, installed as a dependency |

The AppStream components are cut out of the real files with their text unchanged, except that
only the untranslated value and the `ar`, `de`, `fr` and `pt-BR` translations stay, and at most
three releases per component. The sync databases are rebuilt: a ustar tar of each kept
`<name>-<version>/` folder and its `desc`, byte for byte as the real database has it. Every gzip'd
file has a zero modification time, so a new recording of the same data gives the same bytes.

The installed packages are **synthesized**, not copied: each `desc` takes the fields libalpm
writes from the package's public sync entry, in libalpm's order, with a fixed `%INSTALLDATE%`
(`1790000000`), `%VALIDATION%` `pgp` and `%REASON%` `1` for a dependency; each `files` is a short
hand-written list.

What the real data shows: GIMP's first `<name>` is Arabic and its `<provides>` lists the older id
`gimp.desktop`; `blobby` is a legacy id with no dot, which `AppId` refuses; `acme.desktop` is a
desktop-file id with no translation; Firefox's screenshots have a source image and no thumbnail
(no component of the Arch data has a thumbnail); GIMP's releases carry `<ul>` lists; Cantarell is
a `font` component; zlib is a library with no component.

## Recorded: `appstream/extra-kinds.xml.gz`

Written by `scripts/record-fixtures.sh --appstream-only` on 2026-10-02, from the same
`archlinux-appstream-data` 20260910-1 `extra.xml.gz` as `root/` (header time
2026-09-10T20:29:17Z), with the same trimming (the untranslated value, `ar`, `de`, `fr` and
`pt-BR`, at most three releases). `root/` was left as it was: its sync databases are of
2026-10-01.

| Component | Why |
|---|---|
| `org.freedesktop.appstream.cli` | a `console-application`, with `<em>` and `<code>` in its description and its translations |
| `io.github.syllo.nvtop` | a `console-application` with a desktop-id launchable and no translation |
| `fr.apdu.pcsclite` | a component with no `type`, so `generic`: a library |
| `org.gtk.Gtk3theme.elementary` | a `runtime` |
| `org.pwmt.zathura-pdf-poppler` | an `addon` that `<extends>` another component |

## Recorded: `appstream/search-corpus.xml.gz`

Written by `scripts/record-fixtures.sh --appstream-only` on 2026-10-02, from the same
`archlinux-appstream-data` 20260910-1 `extra.xml.gz` (header time 2026-09-10T20:29:17Z): the
corpus of the search's golden queries, 42 well-known apps two or three to a job (browsers, mail,
office, graphics, video, audio, files, terminals, games…), so that a query has rivals to rank.
Only what the search reads stays (`id`, `pkgname`, `name`, `summary`, `categories`,
`keywords`), in the untranslated value and French, the text unchanged. The ids are listed in
the script (`SEARCH_CORPUS`).

## Reference cases: `search/`

Written on 2026-10-02 for the search's golden test (`src/catalog/search/golden.rs`).

| File | What it holds |
|---|---|
| `packages.json` | pacman packages without an AppStream component (`mesa`, `linux`, `htop`…): the public name, repository and `%DESC%` of each in the Arch sync databases of that day, and its kind as the classifier gives it; `installed` is a scenario |
| `queries.json` | 40 French and English queries (typos, case and accents, prefixes, synonyms, several terms, system packages, no result), the app each must find in its top 3, and the snapshot of that top 3 |

## Reference cases: `classify/cases.json`

Written on 2026-10-02, one entry per case of the classifier (`src/catalog/classify.rs`): a
real, public package name, the signals the public data gives it, the kind and rule expected, a
one-line reason, and where the signals come from (`evidence`). Nothing comes from this machine's
installed packages; an installed package is only a scenario (`installed`: `explicit`,
`dependency` or none).

The signals are of three sorts. A case marked `recorded` takes its AppStream type from the
recorded data above, and a test checks the type, the id and the package against it. The others
come from the public `archlinux-appstream-data` 20260910-1 (the same release), where a package
with no component is one the file has none for, and from the public file lists of the Arch
packages on archlinux.org, read on 2026-10-02: whether a package ships files under `usr/bin` and
which desktop files. A desktop file is shown abridged (translations and long text left out, the
keys the reader looks at kept as the package ships them). Some cases have no public package
source and say so in their evidence: the Flatpak refs, the snap's entry (a minimal text written
for the case) and the AUR packages.

## Hand-made: `handmade/tricky.xml`

Written by hand, every component marked `HAND-MADE` and named under `org.hyprnux.fixture` or
`hyprnux-fixture`: a legacy id with no domain, a desktop-file id renamed through `<provides>` (with
an invalid id beside it), a description with every allowed markup plus an element the
specification does not allow, missing locales (a summary with no untranslated value, a developer
name in German only), and every screenshot shape (source only, thumbnail only, both, a video).

## Hand-made: `handmade/hostile/`

Written by hand, every file marked `HAND-MADE`, every id under `org.hyprnux.fixture`, every
package under `hyprnux-fixture`: the hostile input the AppStream reader must refuse or contain.
Beside the hostile component, most files hold a good one, which must survive.

| File | What it holds |
|---|---|
| `doctype.xml` | a DTD declaring entities, one of them external (`SYSTEM "file:///etc/hostname"`), used in a component: the document is refused |
| `deep.xml` | elements nested past the depth bound inside one component |
| `long-field.xml` | a summary past the text bound |
| `truncated.xml` | input that ends inside the second component |
| `no-id.xml` | a component with no `<id>` and one with an empty `<id>` |
| `bad-lang.xml` | `xml:lang` values `Lang` refuses (`../../etc`, `x-test`, `sr@latin`, empty) |
| `latin-1.xml` | a document declared and written in ISO-8859-1: refused, only UTF-8 is read |

The gzip bomb is not a file: its test makes one, 8 MiB of spaces that deflate to a few kilobytes.

## Licensing

AppStream component metadata comes from each project's metainfo file, whose metadata license the
AppStream specification limits to a short list of free licenses, mostly CC0-1.0; the Arch package
that collects them is labelled `GPL`. The sync entries are the public package metadata of the
Arch Linux repositories. A handful of entries is kept, for testing only.
