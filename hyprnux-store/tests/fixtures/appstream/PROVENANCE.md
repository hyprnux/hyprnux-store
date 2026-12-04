# Provenance of the AppStream fetch fixtures

The packages, archives and zstd frames of the fetch's tests are built in
the test (`src/backend/pacman/appstream_fetch/tests.rs`); nothing here is
one of them.

| File | What it holds |
|---|---|
| `gpgv-good.status` | What gpgv 2.4.9 printed on `--status-fd 1` for the real `archlinux-appstream-data-20260910-1-any.pkg.tar.zst`, its `.sig` and this machine's `/etc/pacman.d/gnupg/pubring.gpg` (exit 0). Public data: the packager's key and user id are in Arch's keyring. |
| `gpgv-bad.status` | The same run with the package's bytes changed (exit 1). |
| `gpgv-nokey.status` | The same run with a keyring that lacks the packager's key (exit 2). |

Run as `env -i LC_ALL=C gpgv --homedir /var/empty --status-fd 1 --keyring <keyring> -- /dev/fd/3 - 3<sig <package`.
