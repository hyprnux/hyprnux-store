# Hyprnux Store

The app store of Hyprnux, and the editorial data it reads. The store finds,
installs, updates and removes apps (pacman, the AUR and Flatpak) from one
window that follows the desktop's theme and accent color.

This repository holds two folders, each with its own licence:

| Folder | What it holds | Licence | Text |
|---|---|---|---|
| `hyprnux-store` | the store, a Rust application (the app, its privileged helpers and the settings page) | GPL-3.0-or-later | `LICENSE-GPL-3.0` |
| `hyprnux-store-editorial` | `editorial.json`, the picks the store features (Discover, popular apps, collections) | MIT | `LICENSE-MIT` |

The test icons made by Hyprnux under `hyprnux-store/tests/fixtures/swcatalog`
(listed in its `PROVENANCE.md`) are under CC BY 4.0, author Hyprnux; the
text is `LICENSE-CC-BY-4.0`.

The store looks for the editorial file in the folder beside its own, so keep
the two folders side by side in a checkout.

## Build and test

```bash
cd hyprnux-store
cargo test
cargo run --release
```

`hyprnux-store` builds against the Hyprnux toolkit
([hyprnux/hyprnux-toolkit](https://github.com/hyprnux/hyprnux-toolkit)), taken
by git at the tag its `Cargo.toml` names; its `Cargo.lock` locks that tag. More
in `hyprnux-store/README.md` and `hyprnux-store/CONTRIBUTING.md`.

The Arch packages `hyprnux-store`, `hyprnux-store-helper` and
`hyprnux-store-editorial` are built from the recipes of
[hyprnux/hyprnux-packages](https://github.com/hyprnux/hyprnux-packages).

## Add the Hyprnux repository

Hyprnux has its own pacman repository, named `hyprnux-testing`. It is signed, so pacman can check every package. You add it once per machine, in three steps:

1. **Show the key and check the fingerprint.** Get the repository key and look at it:

   ```bash
   curl -fsSLO https://www.hyprnux.org/hyprnux.gpg
   gpg --show-keys hyprnux.gpg
   ```

   `pub` is the first line of the key's description; the line under it must read:

   ```text
   BF3FA18AE63F226028A83A2E3DA59F85B9821E2C
   ```

   That line is the key's fingerprint, its identifier. If yours is different, stop.

2. **Trust the key.** Tell pacman to trust it:

   ```bash wrap
   sudo pacman-key --add hyprnux.gpg
   sudo pacman-key --lsign-key BF3FA18AE63F226028A83A2E3DA59F85B9821E2C
   ```

3. **Add the repository to `pacman.conf`.** Add this to `/etc/pacman.conf`, above the line `[core]`. Hyprnux's own packages are found first, because pacman takes a package from the first repository that has it.

   ```ini
   [hyprnux-testing]
   SigLevel = Required DatabaseRequired
   Server = https://repo.hyprnux.org/$repo/os/$arch
   ```
