# Provenance of the database fixtures

Read by the tests of `src/backend/pacman/syncdb/` and `src/backend/pacman/early_conflict/`. Every
file under `root/` is read by a test, and a test holds the folder to exactly the set listed below
(about 5 KB in all).

## Environment

Copied on 2026-10-01 from an Arch Linux machine (pacman 7.1.0 / libalpm 16.0.1, packaging tag
`7.1.0.r9.g54d9411-2`), read-only: `/var/lib/pacman/sync/{core,extra}.db`, the public databases
every mirror serves. Package names, versions and the signature fields are whatever the mirror
served that day. Nothing comes from that machine's installed packages.

## `root/var/lib/pacman/sync/`

The two files are **rebuilt**, not copied: a ustar tar holding only the entries below, each
`<name>-<version>/` folder and its `desc` byte for byte as the real database has it, gzip'd with a
zero modification time (so the bytes do not depend on the day they are made). The real databases
are gzip'd tars of the same shape (plain ustar entries, no extension headers).

| Database | Entries |
|---|---|
| `extra.db` | `jack2-1.9.22-2`, `pipewire-jack-1:1.6.9-1`, `pulseaudio-17.0+r98+gb096704c0-1`, `pipewire-pulse-1:1.6.9-1` |
| `core.db` | `man-db-2.13.1-2` |

## `root/var/lib/pacman/local/`

Two installed packages, `jack2-1.9.22-2` and `pipewire-pulse-1:1.6.9-1`, **synthesized**: each
`desc` is the package's public sync entry in libalpm's local layout, with a fixed `%INSTALLDATE%`
(`1790000000`), `%VALIDATION%` `pgp` and no `%REASON%` (installed explicitly). Their `files` and
`mtree` are left out: the reader never opens them.

What the tests rely on: `pipewire-jack` conflicts with `jack` (which `jack2` provides),
`pulseaudio` and `pipewire-pulse` conflict with each other by name, and `man-db` conflicts with
nothing installed.
