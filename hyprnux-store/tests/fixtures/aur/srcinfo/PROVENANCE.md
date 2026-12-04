# `.SRCINFO` fixtures

Read by `src/aur_recipe/tests.rs`. None was fetched: each is written by hand,
the real ones from memory of the AUR package of that name, so their shape
(keys, order, arrays) is the one `makepkg --printsrcinfo` writes, but their
versions may be dated and **every checksum is a placeholder**.

| File | Kind | What it covers |
|---|---|---|
| `yay-bin.SRCINFO` | from memory | binary download, sha256, per-architecture `source_*`/`sha256sums_*` |
| `yay-git.SRCINFO` | from memory | `git+https` source with `SKIP`, `name::` |
| `paru.SRCINFO` | from memory | cargo build (`makedepends = cargo`), `name::https`, eight architectures |
| `ttf-ms-fonts.SRCINFO` | from memory | md5 only, `arch = any`, `#` comment lines, a local file |
| `split-handmade.SRCINFO` | hand-made | split package: overrides, `depends = ` emptied, `epoch`, `install`, local files, sha256 and b2 |
| `skip-handmade.SRCINFO` | hand-made | `SKIP` on an https download |
| `http-handmade.SRCINFO` | hand-made | `http://` source |
| `git-protocol-handmade.SRCINFO` | hand-made | `git://` source |

Hostile inputs (huge file, long line, control bytes, bad arrays, deep and
cyclic AUR graphs) are built in the tests themselves.
