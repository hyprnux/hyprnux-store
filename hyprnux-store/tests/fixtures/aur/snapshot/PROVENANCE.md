# AUR snapshot fixtures

Read by `src/aur/snapshot/tests.rs` and `src/aur/recipe/tests.rs`. None was
fetched: each is built by hand in the shape cgit serves
`https://aur.archlinux.org/cgit/aur.git/snapshot/<base>.tar.gz` (`git
archive --prefix=<base>/`): a pax global header with the commit id as its
comment, the `<base>/` folder, then the recipe's files, owner root, mode
0664, one mtime.

| File | Kind | What it holds |
|---|---|---|
| `paru.tar.gz` | hand-made | `paru/.SRCINFO` (the `../srcinfo/paru.SRCINFO` fixture), `paru/.gitignore`, a `paru/PKGBUILD` written from memory; the commit id and the checksum are placeholders |

Hostile archives (links, devices, subfolders, `..`, long names, caps, gzip
bombs, broken streams) are built in the tests themselves, header by header.
