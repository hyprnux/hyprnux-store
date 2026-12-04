---
title: "Privileged helper"
---

# Privileged helper

**Approved by the security review, with its conditions written in below as requirements.** No code
that runs as root is written before this document lands. The commit runs in a transient system
unit (section 10): that is decided, and it is the only way a commit starts. The AUR's
`install-aur` entry point ships in the helper package; the `build` entry point (section 9) is not
shipped.

The store runs as the user. A small root program, the helper, does the few things that need
root: it updates the system and installs and removes pacman packages; removing a stale pacman lock
(`unlock`) is not implemented: not shipped.
It takes a closed list of verbs, never a command line. It builds every pacman argv itself from
typed builders, and it checks again, as root, everything the app already checked.

## 1. Boundaries

| Runs as the user (never this helper) | Runs as root, through this helper |
|---|---|
| every read, plans in print mode, the private copy of the sync databases | the system update |
| Flatpak in the user scope, AppImage | pacman installs and removes |
| Flatpak in the system scope (Flatpak's own system helper and polkit) | `install_local`: the `-U` of a package the person built under their own account (section 9bis) |
| Snap (snapd asks polkit itself) | |
| AUR builds: makepkg under the person's own account (section 9bis); never as root | |

The helper never edits a repository and never writes `pacman.conf`. Turning on `multilib` or a Pro
or Enterprise repository trusts another set of signed packages, so it is a system setting. Settings
does it: it writes an include file in `/etc/pacman.d/` through its own pkexec path. The store
supplies that Settings page as a JSON manifest under `settings.d/hyprnux-store/`. When an offer
needs a repository that is off, the store shows "Not available: a required repository is turned
off" with a link to that page, and offers nothing it cannot install.

The helper never imports a key from a keyserver or a file of its choosing, never trusts or signs a
key id it was given, and never changes `DownloadUser`. Its one key run is the keyring repair of
section 7, step 4b: `pacman-key --populate archlinux hyprnux`, the one constant argv, reloads the
keys the installed key packages ship, as their own install scripts do (the argv table of section 4;
Arch's populate alone is refused: the repair needs `hyprnux-keyring`, which ships its check). The
argvs are protected by the allow-list of section 4. As documentation and as a test, these options never appear in any argv:
`--config`, `--root`, `--sysroot`, `--dbonly`, `--overwrite`, `--hookdir`, `--gpgdir`, `--nodeps`,
`--assume-installed`, `--disable-download-timeout`, and `--disable-sandbox` with its `-filesystem`
and `-syscalls` forms. The one exception is `--root`, in the base-tree stages of section 9.3 only,
on the build's own tree.

## 2. Install scope

The install contract carries a scope, `User` or `System`.

| Manager | Scopes it allows | Default | Who elevates for `System` |
|---|---|---|---|
| pacman | `System` | fixed | this helper |
| built AUR package | `System` | fixed | this helper (`install_local`, section 9bis) |
| Flatpak | `User`, `System` | `sources.flatpak.scope` (`system` by default; `System` for an administrator's account only) | Flatpak's own system helper |
| AppImage | `User` | fixed (`~/Applications`) | none |
| Snap | `System` | fixed | snapd |

- In `User` scope there is no helper, no polkit and no root.
- The choice is offered only for a manager that allows both scopes, and only when the
  administrator has not locked `sources.flatpak.scope`. Otherwise the scope is fixed and the UI
  shows no choice.
- Flatpak's default is `System`: an install by an administrator's account (`wheel` in
  its name's group list, as polkit reads it) is for everyone, unless the review's box « Seulement
  pour moi » is checked; a standard account's is in its own installation. Flatpak's `System` scope
  never reaches this helper: the store runs `flatpak --system` as the person, and Flatpak's own
  system helper asks polkit (Arch's rule: `wheel`), which with `--noninteractive` asks for no
  password to install or remove: the store's confirmation window is the only guard for an
  administrator, and only adding Flathub for everyone (`remote-add`) may ask for one. No polkit file
  of Hyprnux's is added. Flatpak's automatic updates and catalog stay in the person's installation
  (no system form exists for them).
- The helper is invoked only in `System` scope. A request whose scope is anything else is refused
  (exit 2) before any other check. A Flatpak run never is one.
- Basic wording: « Installer les apps pour : Tout le monde / Seulement moi » in Settings, « Seulement
  pour moi » in the review ("Install apps for: Everyone / Only me", "Only for me").

## 3. Entry points and polkit actions

One Rust program, `hyprnux-store-helper`, ships as one small executable per verb family in
`/usr/lib/hyprnux-store/`. Each is a thin `src/bin/` file over the store crate's `src/helper/`,
with its family fixed at compile time. None dispatches on `argv[0]`, and none is a link. Each has
its own polkit action, bound to its path with `org.freedesktop.policykit.exec.path`, as Settings
does for its helpers. The app runs `pkexec /usr/lib/hyprnux-store/<family>` with no argument.
Everything else arrives on stdin.
The entry points build without the `net` cargo feature: no HTTP or TLS code is compiled into
them, and `scripts/check-release-no-sim.sh` proves that build depends on no such crate. They hold
no toolkit or bus code either: the same script proves that no `iced`, `wgpu`, `winit` or `zbus`
code is in any of them. A separate crate comes only if a dependency graph without them is wanted.
The entry points never call `I18n::resolve`: their output is fixed words (section 5), and the app
renders the text. A root process that resolves a language anyway reads the system's files and the
compiled-in catalogs only, never a user's config folder.

| Entry point | Action id | Prompt message | Verbs | Keeps the grant |
|---|---|---|---|---|
| `update` | `org.hyprnux.store.update` | "Hyprnux Store needs your password to update the computer" | `sysupgrade` | for the session, for polkitd's `ExpirationSeconds` (`auth_admin_keep`) |
| `install` | `org.hyprnux.store.install` | "Hyprnux Store needs your password to install apps" | `install` | never |
| `remove` | `org.hyprnux.store.remove` | "Hyprnux Store needs your password to remove apps" | `remove` | never |
| `maintain` | `org.hyprnux.store.maintain` | "Hyprnux Store needs your password to repair the system" | `unlock` | never; not implemented: not shipped, no binary and no action in the policy |
| `install-aur` | `org.hyprnux.store.install-aur` | "Hyprnux Store needs your password to install software built on this computer and not checked by Hyprnux" | `install_local` (section 9bis), `install_aur` | for the session (`auth_admin_keep`) |

- Every action ships with `allow_any` and `allow_inactive` set to `no` and `allow_active` set to
  `auth_admin`, except `update` and `install-aur`, whose `allow_active` is `auth_admin_keep`.
  Never `yes`, never `auth_self`.
- `update` and `install-aur` keep their grant (decided): polkit keeps it per session and per action id, for the
  window polkitd sets (`ExpirationSeconds`, 300 s by default, set by the administrator), so the
  system updates, and several AUR apps install one after the other, without a new password each
  time during that window. `update` takes no package and no
  repository from its caller, so a process of the session that rides the kept grant can only start
  the same update. `install-aur` installs one package the person built under their own account, so
  that installing an AUR app and its AUR dependencies asks once; root holds every package it
  receives to section 9bis's checks and logs it, whoever sent it. `install-aur` keeps its grant by
  the author's decision: during the window, any process of the session can install a package that
  root copies, hashes and checks itself, without a prompt; security records that residual risk.
  The store's update queue revokes that kept grant (`install-aur`'s alone, in its pid's logind
  session, or the user's Display session when logind answers `NoSessionForPID`)
  before and after each row installed outside the store, so each of those asks again
  (`docs/architecture.md`, the Updates screen). Every other action asks each
  time: with a kept grant, any process of the session could send an install or a removal without a
  prompt. A `_keep` on any other action needs a new security review. The policy sets no `expiration-seconds` annotation and `update` takes no
  argument.
- No wording promises a single prompt. A second prompt is announced with "You may be asked for
  your password again".
- The policy file is `data/polkit/org.hyprnux.store.policy`, installed as
  `/usr/share/polkit-1/actions/org.hyprnux.store.policy`. Each action is bound to its entry point
  by `org.freedesktop.policykit.exec.path` alone, with fixed English and French messages: nothing
  from a request reaches the prompt (no `$(…)` substitution). Its test (`src/elevation/tests.rs`)
  freezes the four ids (none for `maintain`, not shipped), the paths, the defaults and the
  messages, holds `update` and `install-aur` to `auth_admin_keep` and each other action to
  `auth_admin` (it tries every other grant on every action), and refuses `yes` and `auth_self`
  anywhere in the file and any other `_keep`. The commit runner has no action.
- Before calling `pkexec`, the app checks each entry point and every folder from `/` down to it,
  by `openat` with `O_NOFOLLOW` and `fstat`: present, a regular file, root-owned, not group- or
  world-writable, not a link. A failure refuses before any prompt. The argv is exactly
  `/usr/bin/pkexec /usr/lib/hyprnux-store/hyprnux-store-helper-<family>` (`src/elevation.rs`). A
  release QA gate compares the installed files with the repository's copies.
- Packaging: one `PKGBUILD` builds two packages. `hyprnux-store` is the app;
  `hyprnux-store-helper` holds the four entry points (`maintain` is not shipped), the commit
  runner, the protected list and the polkit file, and does not depend on the app. The app depends on the helper at its own
  version, so an installed store always has it and a helper upgrade alone is refused while the app
  needs the old one; the app still shows "helper missing" if the files are gone. AUR building in a
  build account (section 9) is not packaged. The app and the helper stay out of a published
  repository or an ISO until the one real run (section 8) is approved.

**Reused from Settings' privileged write path:** the action naming (`org.hyprnux.<app>.<family>`),
one action per helper path with `exec.path`, the helper under `/usr/lib/<package>/`, the pre-spawn
install check, exit codes that avoid 126 and 127 (pkexec's own), the `Elevation` guards, and the
shape of `fake-pkexec` (section 8). **Not reused:** a shell-script helper and positional
arguments. This helper is a Rust binary, and its arguments are one JSON request on stdin.

## 4. Verbs and argvs

Every verb takes targets only as validated identifiers. Each target is placed after `--` in an argv
the helper builds itself.

| Verb | Arguments allowed | Checks done as root | Refused when |
|---|---|---|---|
| `sysupgrade` | none | protocol, scope, locks, edition hook, `db.lck`, run folder chain, download transcript, protected list over the resolved plan and its replacements, confirmation hash, the commit guard (section 7) | any check fails; a question pacman would ask; a missing key after the one keyring attempt |
| `install` | 1 to 64 `RepoPkg` (`repo/name`) or `PackageName`, no duplicate, each repository in `pacman-conf --repo-list` | as `sysupgrade`, plus each target listed as a package (not a group) in the helper's own databases | a group name; an unknown target; a target from a repository whose `Usage` lacks `Install` |
| `remove` | 1 to 64 `PackageName`, each installed | protocol, scope, locks, edition hook, `db.lck`, the removal plan in print mode against the protected list, confirmation hash, the commit guard | a protected package anywhere in the plan; a package another one needs |
| `unlock` (not implemented: not shipped) | none | `db.lck` exists; no process maps `libalpm.so` (read from `/proc/*/maps`); no process is named `pacman`, `pamac-daemon` or `packagekitd`; the lock has the same identity and mtime when it is removed as when it was checked | any doubt: the lock stays |
| `build` | 1 to 16 AUR nodes, each with its reviewed recipe files (section 9.2) | protocol `aur.1`, scope, locks, the recipe's hashes, the checker's `.SRCINFO` answer, the source rules, the cut, the `build_plan` hash (section 9) | section 9.2's `build_check` and `build_failed` reasons |
| `install_aur` | one build's id and 1 to 8 of its package files, each with its sha256 (section 9.7) | protocol `aur.1`, scope, locks, the checker's account, `LocalFileSigLevel`, an up-to-date system, the output folder by descriptor, the checker's `package` and `plan` answers, the protected list on every route, confirmation hash, the commit guard | section 9.7's `build_check` reasons; `changed`; `protected` |

The keyring repair's root runs (section 7, step 4b) are the only ones of these programs, each a
constant of `src/process.rs` (`ROOT_CALLS`) run by `Exec::run_root`, which refuses any other and
holds a `pacman-key` argv to `PACMAN_KEY_ARGVS`, its one entry, exactly. No argv holds a key id,
a fingerprint, a version or anything read; the throwaway GnuPG folder of `gpg` is the run folder's own
`/run/hyprnux-store/<id>/gpg-helper` or `gpg-runner`, made empty, root 0700. Each runs in its own
process group, the environment cleared but `LC_ALL=C` and `PATH=/usr/bin`, stdin `/dev/null`; past a
deadline the group gets `SIGTERM`, then `SIGKILL` 5 s later; past an output cap the run is killed
and refused, never cut.

| Run | argv | Where | Bounds |
|---|---|---|---|
| package files | `/usr/bin/pacman -Qkk -- archlinux-keyring hyprnux-keyring` (exit 0 required) | helper, then runner | 30 s, 64 KiB each stream |
| key listing | `/usr/bin/gpg --homedir <run folder>/gpg-{helper,runner} --batch --no-autostart --no-options --with-colons --show-keys -- /usr/share/pacman/keyrings/{archlinux,hyprnux}.gpg` | helper, then runner | 30 s, stdout 1 MiB, stderr 64 KiB |
| populate | `/usr/bin/pacman-key --populate archlinux hyprnux`, the only one (`--populate archlinux` alone is refused: the repair needs `hyprnux-keyring`) | runner, under `db.lck` | 120 s without a byte, 5 min in all, 1 MiB each stream |
| check | `/usr/share/libalpm/scripts/hyprnux-keyring-check /etc/pacman.d/gnupg /usr/share/pacman/keyrings {archlinux,hyprnux}` (exit 0 and an empty stdout required) | runner, under `db.lck` | 30 s, 64 KiB each stream |

Never: `--init`, `--recv-keys`, `--refresh-keys`, `--lsign-key`, `--edit-key`, `--import`,
`--import-trustdb`, `--keyserver`, `--updatedb`. Nothing writes under
`/usr/share/pacman/keyrings/`.

Names follow `src/ident.rs`:

- `PackageName` is ASCII `[A-Za-z0-9@._+-]`, does not start with `-` or `.`, and is at most 255
  bytes.
- `RepoName` is `[A-Za-z0-9._-]`, does not start with `-` or `.`, is at most 128 bytes, and is
  not `local` or `options`.
- `TransactionId` is lowercase hex, 16 to 64 characters.

The helper parses each operand again itself. A client-side parse counts for nothing.

A duplicate is the same package name, with or without a repository: `extra/vlc` with `vlc`, or
`extra/vlc` with `core/vlc`. A duplicate refuses the whole request (`request`); nothing is
silently merged. A `RepoPkg` names a repository of `pacman-conf --repo-list`, which the helper reads
itself; a request never names an unknown repository or a file path.

**Allow-list per stage.** The one private `Argv` constructor takes a stage and accepts, for that
stage, exactly the options in this table, in this order, with these values, then `--` and operands
of the listed kind. Anything else is refused, an option pacman would accept included. Only the
print and download stages take `--noconfirm`. Every stage that changes the system (a root stage
that is neither a download, `-w`, nor a print, `-p`: today the commit, the keyring install and the
removal commit) takes neither `--noconfirm` nor `--ask`, and runs under the commit guard (section 7); `--ask` alone
would turn `--noconfirm` on. On top of that, a refresh without the upgrade (`-Sy` without `u`) is
refused, and so is anything the constructor cannot parse. A test enumerates every builder and holds
it to the table.

| Stage | Runs as | Options, exactly | Operands |
|---|---|---|---|
| shown | nobody (copied by a person) | `-Syu --needed` | `[repo/]name`, or none |
| plan | the user | `--dbpath <copy> --logfile /dev/null -Sup --needed --print-format '%r/%n %v %s'` | as shown |
| download | root | `--dbpath <HelperDbPath> -Syuw --needed --noconfirm --ask 64` | as shown |
| commit | root | `--noprogressbar -Su --needed` | as shown |
| keyring download | root | `--dbpath <HelperDbPath> --cachedir <HelperCacheDir> -Sw --noconfirm --ask 64` | exactly `core/archlinux-keyring` |
| keyring install | root | `--noprogressbar -U` | exactly one, `<HelperCacheDir>/<PackageFileName>` |
| root plan | root | `--dbpath <HelperDbPath> --logfile /dev/null -Sup --needed --print-format '%r/%n %v'` | as shown |
| removal plan | root | `--logfile /dev/null -Rsp --print-format %n` | 1 to 64 `PackageName` |
| removal commit | root | `--noprogressbar -Rs` | as the removal plan |
| targets-only removal plan | root | `--logfile /dev/null -Rp --print-format %n` | as the removal plan |
| targets-only removal commit | root | `--noprogressbar -R` | as the removal plan |
| base plan, base download, base commit | root | section 9.3, on the build's own tree only | `core/base-devel core/archlinux-keyring extra/git` |
| deps plan, deps download | root | section 9.6 | 1 to 256 `PackageName` |
| built plan | root | `--dbpath <HelperDbPath> --logfile /dev/null -Up --print-format '%r/%n %v'` | 1 to 8 `/var/cache/hyprnux-store/built/<id>/<PackageFileName>` (`install_local`) |
| built deps download | root | `--dbpath <HelperDbPath> -Sw --needed --noconfirm --ask 64` | the `repo/name` lines of the checker's plan |
| built install | root | `--noprogressbar -U` | 1 to 8 `/var/cache/hyprnux-store/built/<id>/<PackageFileName>` |

The helper never forwards an operand it was sent. It checks the request (scope first, then its own
verb, the count, each operand parsed again, duplicates, the repositories) and builds its root argvs
from the parsed values only, through the builders of `src/backend/pacman/argv/`: `install` and
`sysupgrade` run download, root plan and commit; `remove` runs removal plan and removal commit,
or, when its request says `"remove_mode":"targets_only"`, the targets-only pair. Only a change of
version asks for it (the app it replaces goes, what it pulled in stays for the new version); every
other removal leaves the field out and is `-Rs`. The mode is a closed set: an unknown value is a line
that does not parse (`request`, `{"reason":"bad_message"}`), and the field on another verb refuses
it (`request`, `{"reason":"remove_mode"}`); both exit 2. Neither pair can say `-d`, `-c`, `-n` or `-u`.

The `install_aur` flow's plan of a built package is not a root stage: the unprivileged checker
runs it (`--dbpath /hyprnux/db --logfile /dev/null -Up --print-format '%r/%n %v'`, on its read-only
binds, section 9.7), and root reads its lines as typed values. `install_local`'s plan is the root
`built plan` stage.

How the constructor enforces it (`check_argv` in `src/backend/pacman/argv/guard.rs`; the
helper's own argvs go through `check_argv_for`, which takes root stages only and the helper's own
transaction id):

- It reads the argv as pacman's getopt does: bundles, `--opt=value`, and an option's value taken as
  a value whatever it looks like. A forbidden option inside `-Syuwd` is refused by name. Long options
  are read by their exact name only: an abbreviation pacman would accept (`--overw=`, `--noconf`) is
  refused, even of an allowed option, so no prefix rule of pacman's table matters. An unknown or
  ambiguous spelling is refused unread.
- Each stage's list is closed and complete: every option it names appears exactly once (a download
  step without `-w` would install), nothing else may. Short letters and long names are distinct
  spellings, since a letter changes meaning with the operation (`-d`).
- A fixed value must be exactly that value (`--ask 64`, `--logfile /dev/null`, the print format).
- **Root paths.** A root stage's `--dbpath` is exactly `/run/hyprnux-store/<id>/db` and its
  `--cachedir` exactly `/run/hyprnux-store/<id>/cache`, compared byte for byte: `<id>` must parse as
  a `TransactionId`, so no empty part, no `.` or `..`, no doubled or trailing slash, nothing
  relative. Every helper path of one argv names the same `<id>`, and for the helper's own argvs
  that `<id>` is its own transaction's: a path of another transaction, alone or mixed with its own,
  is refused. The user's plan only needs an
  absolute `--dbpath`, its private copy.
- **Operands.** Nothing before `--` may be an operand. No operand after it may be empty or start
  with `-`: pacman takes `-` there as "read the targets from stdin". The `-S` stages take only
  `[repo/]name` with the names above (split at the first `/`, so a second one is refused, and no
  `:`, so no `https://` or `file://`). The removal stages take a `PackageName` only, never
  `repo/name`. The keyring download takes exactly `core/archlinux-keyring`.
  The keyring install takes exactly one operand, `/run/hyprnux-store/<id>/cache/<PackageFileName>`
  for the argv's `<id>`: a plain file name, so no URL, no other folder and no `..`.

## 5. Checks as root

### 5.1 Process and environment

- The helper runs as uid 0 with `PKEXEC_UID` set to a numeric uid, parsed strictly. That uid only
  names who asked, in the log and the result: root never reads that user's home, XDG folders or
  any of their files. It reads nothing else from its environment. For every child it clears the
  environment and sets only `LC_ALL=C` and `PATH=/usr/bin`.
- It takes no argument: an `argv` of more than the program's own name exits 2 before anything
  else.
- A sandbox or test variable (`HYPRNUX_STORE_ROOT`, `HYPRNUX_STORE_ELEVATE_CMD`, any `FAKE_*`)
  is read only by debug builds, where it exits 9 before anything else when seen as uid 0. A
  release build never reads these names and does not contain them.
- The program set is closed, with absolute paths:
  - `/usr/bin/pacman` and `/usr/bin/pacman-conf`;
  - for the transient commit unit (section 10), `/usr/bin/systemd-run` and
    `/usr/bin/systemd-inhibit`;
  - for the AUR families only (section 9): `systemd-nspawn` (through `systemd-run --scope`),
    `/usr/bin/nft`, `/usr/bin/pasta`, `/usr/bin/unshare` (only to make a namespace, 9.5),
    `/usr/bin/systemctl` (only `list-units` on the build's scopes, and `stop` and `is-active` on the
    build's own scopes and the checker's own service), and
    the checker (through `systemd-run --pipe`).

  There is no shell, no `PATH` lookup, and no string built from catalog data.
- At start, the helper checks its own data files (the protected list, section 5.4) and their
  folder: root-owned, not group- or world-writable, not links.

### 5.2 The run folder

`HelperDbPath` and `HelperCacheDir` can only be `/run/hyprnux-store/<id>/db` and
`/run/hyprnux-store/<id>/cache`, for an id the helper picks itself (16 random bytes, hex). The app
never supplies a path or an id. The fixed id `00112233445566778899aabbccddeeff` is reserved to the
recorded fixtures and their recorder; the helper always draws a random id, with no fallback to it.
The helper creates and checks the folders in this order:

1. It opens `/run` with `O_DIRECTORY | O_NOFOLLOW` and `fstat`s it: root-owned, not group- or
   world-writable.
2. It runs `mkdirat(run, "hyprnux-store", 0755)`. This is the only step where `EEXIST` is
   accepted. It opens the folder with `openat(..., O_DIRECTORY | O_NOFOLLOW)` and `fstat`s it:
   owner root, group root, mode exactly 0755 (set with `fchmod` when it made the folder).
3. It runs `mkdirat(hyprnux-store, <id>, 0711)`, which must create the folder. `EEXIST` refuses:
   an existing folder is never reused. It opens the folder by `openat`, takes its run lock (below),
   sets 0711 again with `fchmod` whatever the umask, `fstat`s it (root, exactly 0711) and checks
   that the name still leads to it (same device and inode).
4. It makes `db/`, `db/sync/` and `cache/` the same way, each by `mkdirat` then `openat` from the
   descriptor above, and `fstat`s each one: root, exactly 0711.
5. It creates `db/local` as a link to `/var/lib/pacman/local`. The download step only reads it.

A folder the helper cannot trust refuses with `unsafe_install`, `{"reason":"run_folder"}` (exit 10).
The code is `src/helper/run_dir.rs`.

**The run lock.** A run folder is in use while a `flock` is held on a descriptor of it:

- the helper takes `LOCK_SH | LOCK_NB` on `<id>/` as soon as it opens it. Once `systemd-run`
  returns, even when its client died first (a `SIGTERM` at logout, which the helper ignores), it
  turns that lock into a blocking `LOCK_EX` on the same descriptor, which waits for the runner to
  let go. This wait has no timer, on purpose: it lasts as long as pacman and its hooks. Only then
  does it read the runner's files and remove `<id>/`; if the name no longer leads to the folder
  it holds, it reads nothing there and leaves it;
- the commit runner, which can outlive the helper, opens `<id>/` by the same chain, takes
  `LOCK_SH | LOCK_NB` before it reads anything, then checks that the name still leads to the
  folder it holds and that `plan` is there, or refuses. It holds the lock until the result file is
  written;
- cleanup takes `LOCK_EX | LOCK_NB` and skips a folder it cannot lock.

**Cleanup of ended runs.** At its start the helper removes the run folders of ended transactions,
only by `openat` and `unlinkat` from the `/run/hyprnux-store` descriptor. It reads the names first
and keeps only those of 32 lowercase hex digits, never the reserved id. It opens each without
following a link and skips anything that is not a folder of root's, or whose run lock it cannot
take. Inside, a link is unlinked itself, never followed, and it goes at most 8 folders deep. The
result files (`<id>.json`) are not folders and stay.
With a folder it removed, it unlinks that id's `.<id>.json.tmp` (a killed helper's), never followed.

The mode is 0711, not 0700, because pacman downloads as its `DownloadUser` (`alpm` on a stock
Arch). pacman makes a `download-XXXXXX` folder inside `db/sync/` or the cache, hands it to that
user, and that user opens it by absolute path. That user can neither list nor write the folders
above it. The helper never passes `--disable-sandbox` and never changes `DownloadUser`.

The file checks receive the `cache/` descriptor from this chain, never a path. That covers the
keyring file's owner and sha256, its `.PKGINFO`, and the `.sig` written beside it.

Before the helper is turned on, one real run in a throwaway VM is recorded. It must show four
things:

- the downloads work under these modes;
- the modes hold;
- who owns the files pacman leaves in `db/sync/`;
- nothing the download user could write ends up installed.

If pacman 7 leaves the databases owned by `DownloadUser`, the design goes back to review before
any code.

### 5.3 Locks and the edition policy hook

- The helper reads the administrator's locks itself, never trusting a value the client reports. It
  calls `hyprnux_policy::read_locks([/etc/hyprnux/store-locks.json,
  /usr/lib/hyprnux/store-locks.json], schema, Trust::system())` with the store's one compiled
  schema.
- If `/etc/hyprnux/store-locks.json` exists but is invalid (too large, bad JSON, an unknown key,
  the wrong owner), every verb is refused with `locks_unusable` (exit 4). The helper never falls
  back to the `/usr/lib` file. With no `/etc` file, the `/usr/lib` one is read whole; with
  neither, nothing is locked.
- `Trust::system()` is the only trust the helper reads with, in every build. The test trust is a
  dev-dependency feature; `scripts/check-release-no-sim.sh` proves no helper binary has it.
- The request carries `assumed`: the lockable keys the app's decision relied on, with the values the
  app had (for pacman, `sources.pacman.enabled`). The AUR families' own `assumed` (protocol
  `aur.1`) also takes `sources.aur.enabled` and `sources.aur.buildNetwork`; protocol 1's does not
  change.
  `assumed` takes these keys only: any other refuses the request. If one contradicts a lock, the
  helper refuses with `policy`, `{"reason":"contradiction","key":...}` (exit 4), and the app reads
  its config again. Independently of `assumed`, a verb whose source is locked off is refused with
  `policy`, `{"reason":"source_off","key":...}` (exit 4). Every entry point's source is pacman.
- The edition hook is the one function every verb passes through after its plan is resolved:
  `policy(verb, scope, resolved plan with each package's %r, locks) -> Allow | Refuse(key)`.
  - In v1 it applies the locks only. Any new rule needs a security review.
  - An edition ships its locks in `/usr/lib/hyprnux/store-locks.json`, and an administrator writes
    `/etc/hyprnux/store-locks.json`.
  - A refusal names the lock key, and the app explains it in Advanced. A key is always one of the
    compiled table's; the app refuses a line naming any other.
- The helper runs the shared policy vectors in its own tests, so the store, Settings and the helper
  reach the same verdict on the same file.

### 5.4 Protected packages

The protected list is a fixed root-owned data file shipped with the helper:
`/usr/lib/hyprnux-store/protected-packages.json` (from `data/helper/`), root 0644, in a root folder
with no group or other write. An administrator cannot edit it: there is no `/etc` override. The
helper opens each folder from `/` down, then the file, by `openat` with `O_NOFOLLOW` from the
folder's descriptor, and holds each one on its `fstat` to `hyprnux-policy`'s owner and write-bit
rule. It reads at most 64 KiB, as strict JSON version 1: an unknown field, a key twice, a name
that does not parse or a package in two groups refuses it. A missing or unusable file refuses
every verb (`unsafe_install`, exit 10). Entries are explicit names, never patterns, and each one
points to a group of allowed repositories.

```json
{ "version": 1,
  "repo_groups": {
    "ARCH":    ["core", "extra", "core-testing", "extra-testing"],
    "HYPRNUX": ["hyprnux-core", "hyprnux-pro", "hyprnux-enterprise", "hyprnux-testing"] },
  "packages": {
    "ARCH": ["base", "filesystem", "glibc", "gcc-libs", "bash", "coreutils", "util-linux",
             "shadow", "pam", "systemd", "systemd-libs", "systemd-sysvcompat", "pacman",
             "pacman-mirrorlist", "archlinux-keyring", "sudo", "polkit", "linux",
             "linux-firmware", "amd-ucode", "intel-ucode", "dracut", "refind", "efibootmgr",
             "networkmanager", "greetd", "hyprland"],
    "HYPRNUX": ["hyprnux-edition-community", "hyprnux-edition-pro",
                "hyprnux-edition-enterprise", "hyprnux-time-gating", "hyprnux-keyring",
                "hyprnux-mirrorlist", "hyprnux-pambase", "hyprnux-login", "hyprnux-configs",
                "hyprnux-hyprland", "hyprnux-shell", "hyprnux-settings", "hyprnux-store",
                "hyprnux-firstboot"] } }
```

- `hyprnux-time-gating` is protected because, without its `Include`, pacman refuses to run on Pro
  and Enterprise.
- `hyprnux-keyring` and `hyprnux-mirrorlist` are protected like their Arch counterparts: without
  them, pacman can no longer check the Hyprnux repositories' signatures or find their mirrors.
- `hyprnux-firstboot` is protected: without it, a machine whose first boot is not done has
  nothing to finish its setup. The list is static, so it stays protected after the first boot too.
- `hyprnux-testing` is in the `HYPRNUX` group: it is our own repository, signed like the others, where our
  packages are published until v1. A third-party repository is still outside every group.
- In v1, an Arch package curated by `hyprnux-pro` is not allowed from a `HYPRNUX` repository.
  Allowing it needs a reviewed update of the list, once those packages are signed.
- In v1, the store cannot remove `linux`, even when `linux-lts` is installed. A rule such as "at
  least one kernel stays" may come later.
- `hyprnux-hyprland` is the configuration package and depends on `hyprland`: it is not an
  alternative to it, and no replacement exists between them. Both stay protected.
- If a protected package ever needs to replace another, that goes through a reviewed update of
  the list (an allowed replacement pair), never a looser rule.

A plan is refused if any of its packages is protected and would be:

- **removed**, by any of these routes:
  - directly;
  - as a dependency removed with it (the whole `-Rsp` list, or the `-Rp` one);
  - by a replacement (`:: Replace <protected> with …` in the download transcript);
  - by a conflict. The commit guard answers no to a conflict question, so the commit aborts at
    preparation with nothing installed. The helper refuses earlier whenever its own transcript
    shows such a conflict.
- **updated or installed from a repository outside its group**: any line of the resolved plan whose
  name is protected and whose `%r` is not in that entry's group.

An update of a protected package under its own name, from a repository of its group, is allowed.
Otherwise the monthly updates of `pacman`, `systemd`, `glibc` or the kernel would be blocked.

The verdict (`src/helper/protected.rs`) is a pure function of the resolved plan: the removals
asked for, the `-Rsp` (or `-Rp`) list, the replacements, the conflicts, and each plan line with its `%r`. It
refuses with `protected` (exit 5), naming the first package found and its route: `direct`,
`dependency`, `replacement`, `conflict` or `other_repository`, checked in that order.

## 6. Protocol

JSON Lines over the helper's stdin and stdout, UTF-8, with these bounds:

- Each message is one object with a `t` field. Unknown fields or types refuse.
- A client line is at most 64 KiB, and the helper reads at most 16 client lines in a transaction.
  The app never writes a request it would refuse unread: more than 64 targets, or a line over
  64 KiB, is refused before it is sent (`request_line`, with the helper's own constants).
- The only binary data is a `build` request's recipe bytes, right after its request line
  (section 9.2). The app never sends source or package bytes.
- stderr carries only the helper's own fatal diagnostics.

```text
helper → app   {"t":"hello","protocol":2,"helper":"<package version>"}
app → helper   {"t":"hello","protocol":2}
app → helper   {"t":"request","verb":"install","scope":"system",
                "targets":["extra/vlc"],"assumed":{"sources.pacman.enabled":true}}
               (a removal may add "remove_mode":"targets_only"; without it, -Rs)
helper → app   {"t":"accepted","id":"<hex>"}
helper → app   {"t":"phase","phase":"syncing"|"downloading"|"checking"|"committing"|"finishing"}
helper → app   {"t":"line","stream":"stdout"|"stderr","text":"…"}     (the app shows them in Advanced)
helper → app   {"t":"cancellable","value":true|false}
helper → app   {"t":"keyring_offer","id":"…","key":{"id":"…","uid":"…"|null},
                "commands":[[argv],[argv]],"package":{"version":"…","sha256":"…"}}
helper → app   {"t":"keyring_repair_offer","id":"…","key":{"id":"…","uid":"…"|null},
                "keyrings":[{"name":"archlinux"|"hyprnux","package":"…","version":"…",
                             "files":{"gpg":"<sha256>","trusted":"<sha256>","revoked":"<sha256>"},
                             "trusted":["<40 hex>",…]}],
                "commands":[["/usr/bin/pacman-key","--populate","archlinux","hyprnux"]]}
app → helper   {"t":"keyring_consent","hash":"<sha256 of the keyring_offer or keyring_repair_offer line>"}
helper → app   {"t":"outcome","id":"…","verb":"…","targets":[…],
                "plan":[{"repo":"…","name":"…","version":"…","action":"install|upgrade",
                         "third_party":"<repo>"|null}],
                "replacements":[{"old":"…","new":"repo/name"}],
                "removals":[{"name":"…","version":"<installed>"}],
                "download_bytes":123,"commit_argv":[["/usr/bin/pacman",…]]}
app → helper   {"t":"confirm","hash":"<sha256 of the outcome line>"}
app → helper   {"t":"cancel"}
helper → app   {"t":"result","status":"done"|"done_with_problems"|"incomplete",
                "changed":[…],"pacnew":[…],"hook_failures":[…],"store_updated":bool}
helper → app   {"t":"refused","code":"<closed set>","detail":{…}}
helper → app   {"t":"cancelled"}
```

- **Version handshake.** Each side's first line is `hello`, and the major `protocol` must be
  strictly equal. On a mismatch the helper sends `refused` with `code: "protocol"` and exits 3, and
  the app says "Restart the store to continue." This is how an update that replaced the helper
  under an open store shows up. The major is 2 since `keyring_repair_offer`: an app
  still open on protocol 1 is refused at its `hello`, before anything runs, and asks for the
  restart; protocol 1's other lines are unchanged byte for byte. When a `result` says `store_updated`, the app offers a restart
  button.
- **Confirmation hash.** `hash` is the sha256 of the exact bytes of the `outcome` line the helper
  sent, without its newline. That line carries the id, the resolved plan and the exact commit
  argvs. The helper serializes the outcome once and keeps those bytes and their hash
  (`HashedOutcome` in `src/helper/outcome.rs`); the commit guard's plan can only be built from
  it. The helper compares the hash once. A wrong hash refuses (`code: "hash"`), and there is no
  second try.
- **Keyring hash.** `keyring_consent` carries the sha256 of the exact bytes of the `keyring_offer`
  line, id included. It is single-use and valid for that transaction only. The helper serializes
  the offer once (`HashedKeyringOffer` in `src/helper/keyring.rs`) and compares the hash once,
  which consumes the offer whatever the result; the keyring install's guard plan can only be
  built from the consent it gives. A wrong hash refuses (`hash`); a consent sent again is a
  message out of turn (`request`). `keyring_repair_offer` is answered by the same
  `keyring_consent`, bound the same way (`HashedRepairOffer` in `src/helper/keyring_repair.rs`);
  a transaction sends at most one offer of either kind. Both are closed structs: an unknown field
  refuses the line.
- **Auto-confirm.** The app may confirm an `outcome` on the person's earlier click only when its
  parsed content equals the reviewed plan as strict sets:
  - every plan line (repository, name, version, action);
  - the replacements;
  - the removals;
  - `commit_argv` equal to what the builder produces for that verb and those targets.

  Any difference, or anything new, needs a new click. A `keyring_offer` is never auto-confirmed.
- **`aur.1`.** The AUR entry points speak this framing with their own messages
  (`src/helper/aur/protocol.rs`, sections 9.2 and 9.7), under the protocol id `"aur.1"` that both
  `hello`s carry in place of the major. A numeric `hello` there, or `aur.1`'s at the other four,
  is a `protocol` refusal (exit 3), and neither reads the other's `request`. Its refusal codes are
  protocol 1's without the keyring ones, plus `build_failed` (exit 12); `build_check` is also in
  protocol 1's closed set, and only the AUR entry points send it. Both
  entry points check the request and the policy first (`sources.aur.enabled` assumed true and not
  locked off, `sources.pacman.enabled` too for `install_aur`, and no build network asked for).
  `install_aur` then runs section 9.7, its `outcome` hashed and confirmed as above.
- **Refusal codes.** `refused.code` is a closed set:
  - `protocol`, `request`, `scope`;
  - `policy`, `locks_unusable`, `protected`;
  - `locked` (a `db.lck`);
  - `question` (a provider, an unresolvable dependency, a conflict, an unknown prompt; with
    `reason` `unreadable`, pacman's output could not be read safely, which the app tells apart
    from a choice);
  - `key`, `keyring_fallback`, `hash`, `timeout`, `unsafe_install`;
  - `keyring_changed`, `keyring_uncertain` (the keyring install got its `y` and did not end
    cleanly: the keyring changed, or whether it did is unknown; step 4; or the keyring repair's
    populate failed, or its check still finds a problem; step 4b);
  - `keyring_files` (the keyring repair's checks of the key packages' files failed, before the
    populate: nothing changed; step 4b, exit 6);
  - `changed` (the local database, the root plan or the commit's package list differs from what
    was checked or hashed);
  - `failed` (a step failed with nothing above to say why: no network, a mirror error, a database
    pacman cannot read);
  - `build_check` (in protocol 1's closed set too; only the AUR entry points send it) and
    `build_failed` (`aur.1` only, exit 12; section 9).

  `detail` holds only names parsed by the `ident` parsers and fixed words, never raw pacman text.
  Raw text goes through `line`.
- **Bounded output.** Each relayed line is cut at 4 KiB and marked. The relayed total stops at
  64 MiB, with one `line` saying so. The transcripts the parsers read keep their own caps. Escapes,
  NUL and other control characters are stripped. stdout and stderr are read apart, and no run is
  ever killed on a timer: the helper ends one only by `SIGINT` through its pidfd
  (`RunningMutation` in `src/process.rs`).

## 7. Lifecycle

```text
start ─ hello ─ request ─ checks ─ run folder ─ download step ─┬─ outcome ─ confirm ═╪═ commit ─ result
                                                               └─ missing key (first time only):
                                                                   keyring_offer ─ consent ─ keyring
                                                                   download ─ file checks ─ keyring
                                                                   install ─ download step again
                                                               └─ missing key, archlinux-keyring
                                                                   current (first time only):
                                                                   keyring_repair_offer ─ consent ─
                                                                   populate ─ check ─ download step again
```

1. **One transaction.** The helper lives for one transaction. Each click that needs root is one
   pkexec and one helper process.
2. **Start.** The helper waits at most 30 s for the app's `hello` and `request`. It then runs the
   checks of section 5 and creates the run folder.
3. **Download step** (`-Syuw`). This is the only network the helper uses. There is no fixed
   timeout: pacman's own stall timeout stays on (`--disable-download-timeout` is never passed).
   `cancel`, EOF, SIGHUP, SIGTERM and SIGINT before the point of no return are enough to stop it.
   pacman's output is relayed as `line` messages, and `:: Retrieving packages...` starts the
   `downloading` phase. The helper parses its own transcript. A provider menu, an unresolvable
   dependency, a corrupted file, an unrecognised prompt or a key import refuses, with nothing
   installed. Each `install` target must then be a package, not a group, listed by the databases
   pacman just fetched into `<id>/db/sync/` (read by that folder's descriptor, never the user's
   copy), from a repository whose `Usage` holds `Install`; otherwise `request`.
4. **Keyring pre-step**, only when the download step stopped on a missing key, and once per
   transaction.
   - Every check is made before consent, on the entry of the helper's own `db/sync/core.db` (read
     by that folder's descriptor) and the local database (by descriptor from `/`): the entry is in
     `core`, the file name, `%PGPSIG%` and `%SHA256SUM%` are valid, the version is newer, the
     dependencies are met, and there is no conflict or replacement. The protected list and the
     locks are checked on its one line, `core/archlinux-keyring`.
   - The helper sends `keyring_offer` and waits for the consent bound to that offer's hash, in one
     `poll` bounded like the outcome's; `cancel`, EOF and the signals cancel.
   - Only then does it download the keyring package into `<id>/cache` (cancellable like any
     download), check the file through the `cache/` descriptor, write the `.sig` and run `-U`
     in the transient unit (section 10). The runner plans the keyring again from what it reads
     itself, checks the file again and runs `-U` under the commit guard, whose plan is the
     keyring at the offered version: any other
     `Packages (1)` gets `n` and `changed`.
   - A second key refusal, or any failed check, download or install that never reached pacman's
     commit, is the plain fallback (`keyring_fallback`): "update the keyring separately", with the
     command to copy. Without the guard's `y` nothing was installed: `-U` runs without
     `--noconfirm` and `--ask`, and pacman's installation question takes `n` or end of file as no.
   - Once the guard said `y`, pacman may have committed (and the package's scriptlet populated the
     keyring) whatever its exit. A run that then fails, or breaks, is settled by the system's
     local database, read again by descriptor from `/` (`settle_install` in
     `src/helper/keyring.rs`). First, a `db.lck` still there, or one that cannot be checked, is
     `keyring_uncertain`: pacman was killed, or the wait ended while it still ran. Then
     `archlinux-keyring` at the offered version is `keyring_changed`; at the version planned
     against, `keyring_fallback`; an unreadable database, another version or no entry is
     `keyring_uncertain`, never the fallback. The helper settles the same way when the runner
     left no readable end. Each is its own terminal `refused`, exit 6; no result file is written
     for the keyring install.
   - The keyring `-U` cannot be cancelled once it has started: the helper sends `cancellable`
     false and watches neither stdin nor the signals until the unit ends. Only when the keyring is
     installed does it send `cancellable` true: a cancellation sent meanwhile then stops the
     transaction, otherwise the download step runs again. Any other end goes straight to its
     terminal line.
4b. **Keyring repair**, in place of step 4 when the key is missing while `archlinux-keyring` is
   already current (the version `core` lists equals the installed one): a newer keyring cannot
   help, so the system's keys are reloaded from the installed key packages. Same rules as step 4:
   once per transaction, one offer of either kind, never auto-confirmed. Code:
   `src/helper/keyring_repair.rs`, `src/backend/pacman/keyring/repair.rs`.
   - Before the offer, in this order: `archlinux-keyring` and `hyprnux-keyring` installed (the
     local database by descriptor from `/`); pacman's keyring set up (`/etc/pacman.d/gnupg` holds a
     non-empty public keyring and a `.key` in `private-keys-v1.d`, all root's and not writable by
     others; the store never runs `--init`); `pacman -Qkk` of both packages exits 0; each
     package's `<name>.gpg`, `<name>-trusted` and `<name>-revoked` read by root by descriptor from
     `/usr/share/pacman/keyrings/` (regular, not a link, root's, not group or other writable,
     at most 16 MiB for the key file and 1 MiB for a list); every non-blank, non-`#` trusted line
     is `<40 upper hex>:<trust>:` (`4` for Arch's file, `3` for Hyprnux's, as each package ships
     it), 1 to 64 lines, no duplicate; every revoked line a fingerprint, none also trusted; each
     `.gpg` listed by `gpg --show-keys` in a throwaway folder, and every trusted fingerprint a
     primary key there (a subkey or an absent key refuses: the populate would trust it).
   - A missing package or keyring is `keyring_fallback`; a file, list or listing that fails
     (`-Qkk` not 0 or not run, a file's type, owner or size, a line off its shape or ownertrust, a
     list over its bound, a key both trusted and revoked, a listing that failed or was not read, a
     trusted subkey or absent key) is `keyring_files` (exit 6). Nothing is offered. `unsafe_install`
     keeps its meaning: the helper or its data not installed safely.
   - The protected list and the locks are checked on `core/archlinux-keyring`, then
     `keyring_repair_offer` (the key, each package's version, its files' sha256, its trusted
     fingerprints, and the populate argv) and one wait for `keyring_consent`.
   - After the consent: `cancellable` false and the transient unit (section 10). The runner takes
     `db.lck` by an exclusive create (there already: `locked`), checks everything again from what
     it reads itself, in its own throwaway folder, and seals the offer again: anything but the
     consented line, byte for byte, is `changed`; a file that now fails a check is
     `keyring_files`. Up to here nothing changed.
   - Then the populate (120 s without a byte, 5 minutes in all, not cancellable) and, for each
     package, the check `hyprnux-keyring` ships (exit 0 and an empty stdout). A populate that
     fails, hangs or prints too much, or a check that fails or finds anything, is
     `keyring_uncertain`, with a sentence and no command; there is no retry. Then `db.lck` is let
     go.
   - Repaired: `cancellable` true and the download step runs again. A second key refusal is the
     plain fallback. A bad database signature is never repaired.
5. **Outcome.** The helper resolves the plan in print mode against its own databases (`-Sup`, or
   `-Rsp` for `remove`, `-Rp` for a targets-only one). pacman's stdin is `/dev/null` there: print mode asks nothing, so a
   prompt-like line is an unanswered question and refuses with `question`. Each plan line must be
   the version the helper's database lists and appear in the download step's list, each
   replacement's new package must be in the plan and its old one installed, and each removal is
   given at its installed version; otherwise `changed`. The protected list and the locks are
   checked again on this resolved plan (the request's names alone were checked before the
   download). A third-party repository is one a `*.conf` file of `/etc/pacman.d/hyprnux-repos.d/`
   declares: the helper reads each file (opened from the folder's descriptor, never through a
   link, at most 64 KiB) and takes its `[section]` headers as pacman does (a `#` starts a
   comment, the line is trimmed), whatever the file is named. A plan line from one carries that
   repository in `third_party`, and its `SigLevel` must require signed packages and must not
   say `TrustAll` (`unsafe_install`, `unsigned_repository`). A folder or file there that is a
   link, not root's, writable by others or larger than 64 KiB, or a file that declares `[options]`,
   has an `Include` line (an included file's sections would escape the marking) or has a header
   that is not a repository name, refuses (`unsafe_install`,
   `third_party_repositories`): these files only add repositories. The helper takes the local database's fingerprint (the `FileStamp` of
   `/var/lib/pacman/local` and its entries), sends `outcome` and waits for `confirm` in one `poll`
   bounded by 15 minutes (`timeout` past it). After `confirm` it reads the protected list and the
   locks again and checks them on the hashed plan, then the fingerprint (`changed`).
6. **Point of no return: the helper accepts `confirm`.**
   - Before it, `cancel`, EOF on stdin, SIGHUP, SIGTERM or SIGINT cancel. They turn into
     `SIGINT` to the running pacman (a pidfd signal), and the helper waits for it to exit; with no
     pacman running, the helper simply stops. Either way it answers `cancelled`, exits 8 and
     removes `<id>/`: nothing changed. The helper blocks those three signals from its first line
     and takes them on one thread that writes to a pipe its `poll` watches
     (`src/helper/signals.rs`); each child starts with an empty signal mask, and with SIGINT,
     SIGQUIT, SIGHUP and SIGTERM at their default action even if the helper got them ignored.
   - After it, the helper ignores EOF, SIGPIPE, SIGHUP, SIGINT and SIGTERM. The commit runs in
     the transient unit (section 10), whose output goes to two root 0600 files whether or not
     anyone reads, and finishes even if the helper is killed.
7. **Commit, in this order**, run by the commit runner inside the transient unit (section 10).
   In this step, "the helper" is that runner. The helper and the runner both set umask 022
   first, so nothing pacman writes is group- or other-writable whatever umask they were started
   with.
   1. Take `db.lck` (an exclusive create). If it exists, refuse with `locked`.
   2. Under the lock, check the local database's fingerprint again. If it changed since the
      outcome, release the lock and refuse with `changed`: nothing is installed, not even the
      databases.
   3. Install the download step's sync databases into `/var/lib/pacman/sync`. The rules:
      - only `<repo>.db`, for each repository of `pacman-conf --repo-list`, read by the helper
        itself in this transaction, with its `<repo>.db.sig` when the download left one; never a
        `.part` or a leftover `download-*`;
      - each one is opened from the `db/sync/` descriptor with `O_NOFOLLOW`, and must be a regular
        file owned by root, with no group or other write, and at most 256 MiB (64 KiB for a
        signature); every one is checked before any is copied (`unsafe_install`,
        `sync_database`);
      - it is copied into a temporary file created by `openat` on an
        `O_DIRECTORY | O_NOFOLLOW` descriptor of `/var/lib/pacman/sync` (checked: root, no group
        or other write) with `O_CREAT | O_EXCL | O_NOFOLLOW`, set to 0644, then `fsync`ed,
        `renameat`ed onto its final name, and the folder is `fsync`ed;
      - a database installed without a signature removes the system's old `<repo>.db.sig`
        (`unlinkat` on the folder's descriptor), so no stale signature stays beside it;
      - nothing comes from the user's copy.
   4. Release `db.lck` and run the commit at once: `pacman -Su` with no `-y`. It is a full upgrade
      that resolves against exactly the databases that produced the hashed plan, and installs the
      files the download step left in the system's cache: neither step names another
      (`--cachedir`, `--config`, `--root`). The commit has no
      `--noconfirm` and no `--ask`; they stay on the print and download stages. The keyring
      install (`-U`) runs under the same guard, its plan being the keyring at the checked version.
   5. **The commit guard**, which fails closed. pacman's stdin is a pipe the helper owns.
      Without `--noconfirm`, pacman 7.1 writes every prompt to stderr and the lists before it
      (`Packages (N)`, a provider menu) to stdout, so the two pipes are read apart. Prompts are
      detected on a partial stderr line (no `\n`), with a bounded buffer, under `LC_ALL=C`; after
      each stderr read the helper drains stdout without blocking first (pacman flushes stdout
      before a yes/no prompt, not before a selection prompt: a provider menu's entries arrive
      after its prompt, only the header before. The flush matters for the installation question
      alone, and `Packages (N)` came before it in every recording). A stderr line too long for the buffer, or text after a prompt the
      guard did not answer, counts as an unknown prompt. The guard is `CommitGuard` in
      `src/backend/pacman/questions/guard.rs`. The only bytes the helper writes:
      - `y\n` at the exact prompt `Proceed with installation? [Y/n]` (or `Do you want to remove
        these packages? [Y/n]`), and only after pacman's printed `Packages (N)` list (name and
        version, in either list format) fully equals the hashed plan. stdin is closed right
        after, so any later prompt (a key import, a corrupt file) reads EOF, which pacman's
        question takes as no;
      - at `Replace A with repo/B? [Y/n]`: `y\n` only if that pair is in the hashed
        `replacements` (once per pair), otherwise `n\n`, and stdin is closed as below;
      - at any other prompt, or on any difference: `n\n`, then stdin is closed. A provider menu
        refuses `n`, asks again and reads EOF; the installation question then reads EOF too, so
        nothing is installed. The helper returns `refused` with `changed` for a plan that differs,
        an unanswered prompt, a line too long or a stall. When the prompt is a question the
        download could not see (a conflict, a provider menu, an unresolvable dependency) and
        pacman then stops on it with nothing changed, that question is the refusal: `question`,
        or `protected` for a conflict that would remove a protected package. A stop that is not
        read as such stays `changed`.

      It never sends an empty line, which would take the default yes. `SIGINT` is used only to
      cancel before the point of no return. What pacman did within the plan is reported in
      Advanced as "pacman chose X". A conflict or an unresolvable dependency aborts at
      preparation with nothing installed.

      **Inactivity watchdog.** Before the yes to Proceed, an unfinished stderr line that is not a
      known prompt, with no new byte for 120 seconds, closes stdin (EOF answers no) and the run is
      `changed`. It is one constant, calibrated by the recorded VM run. The I/O loop stays one
      blocking `poll` on the pipes and the pidfd, whose timeout is that deadline; every byte moves
      it. There is no periodic wake-up. After Proceed there is no watchdog: a blocked commit keeps
      its inhibitor, and the app shows it.
   6. **The accepted race.** Between the helper releasing `db.lck` and pacman taking it, only
      another root process can intervene. That race is accepted with this guard.
   7. **What the run came to.** pacman's exit code never proves a change: it exits 0 too with
      nothing to do, or after skipping a target whose question the guard refused. A refusal by the
      guard wins over the exit code: nothing is installed. Only a transcript that contradicts it
      (pacman read yes to the installation question and exited 0) leaves the run unproven. A change
      needs the guard's confirmation, pacman's confirmation line (the installation question and the
      yes it read) and a reread of the local database that shows it. A transcript not read whole
      leaves such a run committed (the reread decides), but turns "nothing to do" into unproven,
      never a claim that nothing changed. `commit_outcome` in
      `src/backend/pacman/questions/outcome.rs` reads the guard's verdict and the transcript
      together.

   **Recorded with pacman 7.1 in a throwaway VM** (`tests/fixtures/pacman/questions/guarded/`): EOF
   on stdin answers no to a question; a single selection takes its default, and the installation
   question that follows reads EOF and answers no, so nothing is installed; a multiple selection
   makes pacman exit 1 at once; a refused Proceed changes nothing. The helper's own VM run replays
   these cases.
8. **Result.** The runner writes `/run/hyprnux-store/<id>.json` (root 0644, fixed words and parsed
   names only): the `result`, or the `refused` of step 7 (`locked`, `changed`, `question`,
   `protected`, `unsafe_install`). The file is created by `openat` on the `/run/hyprnux-store`
   descriptor with `O_CREAT | O_EXCL | O_NOFOLLOW` under a temporary name (`.<id>.json.tmp`),
   synced, then `renameat`ed with `RENAME_NOREPLACE`: a name already taken refuses. Once
   `systemd-run --wait` returns and the runner let go of `<id>/` (the run lock, section 5.2), the
   helper sends that line. An internal failure of the runner once
   the databases are installed or pacman started writes `incomplete` itself, the same way, with what
   the local database shows changed; pacman is then never interrupted, only waited for with its
   stdin closed. A runner that wrote nothing (a failure before that point, or no file could be
   written) gives the helper's own `incomplete`, read the same way. `result` is `done` when the
   reread shows the plan, `done_with_problems` (exit 7) when a hook or an install script failed
   (`hook_failures` holds the failed hooks' numbers), and `incomplete` (exit 11) when the run
   changed something it cannot prove is the plan. The helper then removes `db/` and `cache/`. A
   later helper start removes the run folders of ended transactions, and `/run` is emptied at boot.
   The file stays in `/run/hyprnux-store/` for a reader that starts later; the store does not read
   it back yet.

**The other verbs:**

- `remove` follows steps 1, 2, 5, 6, 7 (without the database install) and 8, with no network. Its
  outcome is the `-Rsp` list, and its commit is `-Rs`; a targets-only one, the `-Rp` list and `-R`.
  The outcome carries no mode: its `commit_argv` says it, and the commit is rebuilt from the
  builder whose argv it is. A target another installed package still needs fails pacman's plan
  (`:: removing X breaks dependency 'D' required by Y`): `request`, `{"reason":"needed",
  "name":"X"}`, exit 2, nothing removed.
- `unlock` (not implemented: not shipped) runs steps 1, 2, 5 and 6, then removes the
  lock if every check of section 4 still holds.

**Exit codes** (none is 126 or 127):

| Code | Meaning |
|---|---|
| 0 | done |
| 1 | internal error |
| 2 | bad request or scope |
| 3 | protocol mismatch |
| 4 | policy |
| 5 | protected |
| 6 | plan refused (`keyring_files` included) |
| 7 | done with problems (a hook failed) |
| 8 | cancelled |
| 9 | a test variable as root |
| 10 | unsafe install or run folder |
| 11 | commit failed after the point of no return |
| 12 | build failed (the AUR's `build`, section 9) |

## 8. Test seams

Nothing in a test ever starts a real pacman, pkexec, sudo, makepkg or bwrap build, nor does a QA
run's own confirm (`--qa-confirm-review` takes `--qa-sim` only). A seam that cannot apply
**refuses**. It never falls back to the real action.

- **App side, `Elevation`** (`src/elevation.rs`, its table in `decide`).
  - `Pkexec` (the absolute path) comes from a non-test build: a debug one with no test override,
    as the package (the latest build a person runs from the checkout with `cargo run`,
    whatever its features), and a release one with the `pkexec` cargo feature only (the
    PKGBUILD's; `window-gate`, the first run's FIFO bench, implies it): one constant,
    `RELEASE_PKEXEC`, whose release test changes with it. A release build without the feature is
    `Refuse`. With pkexec but no helper installed, Install stays off and says the install assistant is
    not installed; nothing runs in its place. A release build that sees any `HYPRNUX_STORE_*` variable refuses, with a
    warning: it does not contain the test variables' names.
  - A debug build gets `Helper(stand-in)` only when `HYPRNUX_STORE_ELEVATE_CMD` and
    `HYPRNUX_STORE_ROOT` are both absolute (either one alone refuses), and the stand-in neither is
    nor resolves to `pkexec`, `sudo`, `doas` or `run0` (by name or as the same file), nor is setuid
    or setgid. It is checked again at each launch. Any other override refuses: it never falls
    back to the real pkexec.
  - Anything else is `Refuse`, which starts nothing. A test build, debug or release, gets
    `Refuse` and reads no variable.
- **App side, `Exec`.** The fixture runner answers by exact program and argv, and an unexpected
  argv is an error. The same holds for a user query (the print-mode plan), answered by its whole
  argv; `fake-pacman` answers it as its `plan` stage, on a private copy outside
  `/run/hyprnux-store/`. The app never runs a mutation itself; a debug helper runs its
  sandbox's stand-ins or nothing, never `Real`.
- **`tests/fixtures/fake-pkexec`** runs the helper built from the repository, unprivileged,
  against a sandbox root. Like pkexec, it sets `PKEXEC_UID`.
  - It refuses an entry point the package does not ship, running as uid 0, a missing sandbox,
    and a helper that is a release build (no sandbox) or comes from a system folder.
  - It also refuses a program stand-in (`fake-pacman`, `fake-pacman-conf`, `fake-systemd-run`,
    `fake-systemd-inhibit`, and the keyring repair's `fake-pacman-key`, `fake-gpg` and
    `fake-hyprnux-keyring-check`) that is missing, a link, is the real program, or a copy of it.
  - Its modes: `ok`, `cancel`, `dismiss` (126), `denied` and `no-agent` (127), `fail:<code>`,
    `plan-changed`, `replacement`, `protected`, `key-missing`, `keyring-fallback`,
    `commit-list-differs`, `commit-markers-missing`, `prompt-unexpected`, `replace-not-in-plan`,
    `question-conflict`, `question-providers`, `question-protected`, `local-db-changed`,
    `hook-failure`, `version-mismatch`, `locks-contradiction`, `slow`, `slow-keyring-download`,
    and the keyring repair's `keyring-repair-ok`, `-tampered` (`-Qkk` exits 1), `-subkey` (each
    trusted fingerprint listed as a subkey), `-populate-fails`, `-slow` (the populate silent until
    `SIGTERM`), `-still-broken` (the check prints a finding) and `-locked` (`db.lck` there when
    the runner starts).
  - The launch modes, which change how the helper is started: `password-gate` and `record-launch`
    run it after their step and leave its answers as in `ok`; `linger` and `flood` run no helper.
  - For the AUR entry points (`hyprnux-store-helper-build`, `-install-aur`) it also requires the
    checker built beside the helpers, and takes `aur-refuse:<code>[:<reason>]`: an `aur.1` hello,
    then that refusal and its exit code, for the app's tests of each `build_check` and
    `build_failed` reason. For the app's runner it runs no helper either and plays a whole run
    from `tests/fixtures/aur/`: `aur-build-ok` (the recipe read, the phases, `build_plan`, the
    answer checked against the sha256 of its line, then `built`), `aur-build-failed:<reason>`
    (`build_failed` after the confirm), `aur-build-check:<reason>` (`build_check` before any plan),
    `aur-build-stops:timeout|exit` (`build_plan`, then no answer read: its deadline's `timeout`,
    or its end) and, on `-install-aur`, `aur-install-ok` (`outcome`, the answer checked, then
    `result`). A `cancel` ends each with exit 8 and nothing more.
- **`fake-pacman-key`**, **`fake-gpg`** and **`fake-hyprnux-keyring-check`** sit at their
  programs' paths in the sandbox and take the store's exact argvs only (the table of section 4):
  anything else (`--init`, `--recv-keys`, a key id, a home off the run folder, another key file)
  exits 64 and does nothing but log its argv. A right argv not started as `Exec::run_root` starts
  it (another environment than `LC_ALL=C` and `PATH=/usr/bin`, stdin not `/dev/null`, and for
  the populate and the check, no `db.lck`) exits 65. None touches a GnuPG folder: `fake-gpg`
  prints a listing made from the sandbox's `<name>-trusted`, the populate writes
  `fake/populate.done`, and each logs its argv first (`fake/pacman-key.log`, `gpg.log`,
  `keyring-check.log`), so a test proves what never ran.
- **`tests/fixtures/fake-pacman`** and **`fake-pacman-conf`** sit at `<sandbox>/usr/bin/` and
  read their scenario from `<sandbox>/fake/`. `fake-pacman` takes exactly the helper's argv shapes
  (anything else exits 64), maps `/run/hyprnux-store/<id>/` into the sandbox, prints each
  stage's recorded transcript, and its download stage copies `fake/sync/*.db` into the run
  folder's `db/sync/`, with any `fake/sync/*.db.sig` (the keyring download, `fake/cache/*` into
  `cache/`). Its keyring install
  asks as pacman does, reads one answer from stdin and goes on only on `y`; it refuses a file
  with no `.sig` beside it. In the `slow` mode the download waits for `SIGINT`, then exits 130
  (`slow-keyring-download`: the keyring download only). The commits ask as the keyring install
  does: on `y` they apply `fake/<stage>.local` to the local database and print
  `fake/<stage>.after`; anything else exits 1. A FIFO `fake/<stage>.gate` holds a run before
  its question until the test writes to it. Each run records its umask.
  For `install_aur` it also takes the checker's plan (`check-plan`, only on `/hyprnux/built/`
  operands), the built deps download (`built-deps-download`) and the built install
  (`built-install`, only on files present under `/var/cache/hyprnux-store/built/<id>/`), which asks
  as the commits do.
- **`fake-systemd-run`** and **`fake-systemd-inhibit`** take only the unit's and the inhibitor's
  exact argvs. They start no unit and take no lock: they run the commit runner built from the
  repository (its path from `fake-pkexec`, refused if it is a link, in a system folder or a
  release build), with the sandbox, `LC_ALL=C`, umask 077 and its output in the two files. A FIFO
  `fake/unit.gate` holds the runner's start, `fake/watchdog-ms` shortens the watchdog of a
  debug runner, and `fake/runner-fail` holding `after-start` makes a debug runner fail inside
  right after pacman started (any other word: the runner refuses to run). `fake-pkexec` also takes `FAKE_PKEXEC_UMASK`, the umask the helper starts with.
  `fake-systemd-run --pipe` takes only the checker unit's exact argv (its unit name, properties,
  mode, and for `plan` its two read-only binds) and runs the checker built from the repository
  (a debug build, which it proves by the stand-in's witness string) on the sandbox, with a cleared
  environment; `fake/check-<k>.stdout` and `.status` stand in for a lying or failing checker.
  `tests/helper_transaction.rs`, `tests/helper_keyring.rs` and `tests/helper_aur_install.rs` drive the helper line by line through these fakes, as the app
  does. The helper's stand-in runner refuses a stand-in that is missing, a
  link, not executable, setuid or setgid, or the real program (same file or same bytes).
- **Helper side.** The sandbox root and the stand-ins are honoured only by a debug build and only
  when not uid 0 (exit 9 otherwise). The sandbox root (`HelperRoot::sandbox` in
  `src/helper/root.rs`) stands in for `/`: the protected list and the run folder chain are read
  under it with the same `mkdirat`, `openat` and `fstat` code; only the expected owner changes
  (the test's uid). A release build does not contain it (`scripts/check-release-no-sim.sh`), and a
  test holds the expected owner to root in a release build.
- **No trust bypass under the fakes.** No helper binary carries a looser trust rule: under
  `fake-pkexec` the helper reads the real lock paths with `Trust::system()` (absent on a bench, so
  no lock). A contradiction between `assumed` and a lock is proven by the library's own tests and
  by the recorded VM run, never by a test trust compiled into a binary.
- **Tests the helper must have:**
  - argvs: every builder against the allow-list; a forbidden option offered to each stage;
  - requests: hostile names, `--` injected, a leading option, a group name, a User scope;
  - protocol: a mismatch in both directions, a wrong hash, a second hash, a reused keyring hash;
  - lifecycle: EOF before and after the point of no return, `cancel` turning into SIGINT;
  - locks: a contradiction, an invalid `/etc` lock file;
  - protected list: each of the four removal routes, a repository outside the group, an allowed
    protected update;
  - folders and files: an existing `<id>/`, a link or a wrong mode at each folder level, a sync
    database that is a link, not root's, too large or not in the repository list;
  - commit guard: the fingerprint changed under the lock (nothing installed); the `Packages (N)`
    list differs and gets `n`; an unexpected prompt gets `n`; a replacement pair outside the
    hashed plan gets `n`; the markers are missing; stdin is closed after every answer that ends
    the dialogue; no answer is ever an empty line;
  - `unlock`: a process mapping `libalpm.so`, each named daemon, a lock replaced between check and
    removal.
- **The one real run** is in a throwaway VM or container: an official Arch image, no host mounts,
  deleted afterwards. It is recorded and reviewed before the release `Elevation` stops being
  `Refuse`. Never on a developer's system.

## 9. Building AUR packages: the `build` and `install_aur` verbs

**Not shipped.** No package installs the `build` entry point, the stage program, the checker or
the build account; the policy has five actions and no `build`; and the `install-aur` entry point
refuses `install_aur` once its request is read (`request`, `unavailable`, exit 2). Where this
section says otherwise (a third package, six actions, `install-aur` at `auth_admin` and never
kept), sections 3 and 9bis hold. The AUR is built under the person's own account and installed
with `install_local` (section 9bis).

The two AUR entry points of section 3 build an AUR package in a container (`build`) and install
the result (`install_aur`), each behind its own password prompt. `sources.aur.enabled` is off by
default in every edition and an administrator lock can keep it off; both entry points refuse
(`policy`, exit 4) otherwise. The app's half of the review is in `docs/architecture.md` (AUR).

### Overview

An AUR recipe (`PKGBUILD`, `.install`, patches) is arbitrary code, and the package it makes installs
as root. So the work is split in two password prompts, and nothing runs before a person has read
the recipe:

```text
app (user)                   build (root, one pkexec, entry point build)
review every file, tick ─▶ checks ─ snapshot ─ base tree (signed) ─ announce (.SRCINFO, data)
network per package          ─ FETCH (userns, fetch netns, curl + git, no recipe code) ─ sums, pins
                             ─ CUT (pasta stopped, only lo checked, netns destroyed)
                             ─ evaluate (userns, offline: first recipe code) ─ resolve
                             ─ build_plan ═ confirm
                             ─ per node: prep (signed, root) ─ build (userns; fresh opt-in netns
                               only if ticked, else offline) ─ export (opaque) ─ checker ─ built
app shows the summary ─▶  install (root, second pkexec, entry point install-aur)
                             ─ checker plan (-Up, unprivileged) ─ outcome ═ confirm ─ pacman -U
```

- **Phase A** is everything before `pkgver()` and `prepare()`. It covers fetching the declared
  sources (no recipe code, network up) and then evaluating the recipe (`--printsrcinfo`, recipe
  code, offline).
- **Phase B** is makepkg's `prepare()`, `pkgver()`, `build()` and `package()`: all recipe code.
  It has network only when ticked.
- Root never runs makepkg, never runs recipe code outside a user namespace, and never parses what
  the AUR produced. The person's account never runs recipe code.
- No recipe code ever runs in a namespace that has had a source host's network in it.

### 9.1 Entry points and polkit actions

| Entry point | Action id | Prompt message | Verbs | Keeps the grant |
|---|---|---|---|---|
| `build` | `org.hyprnux.store.build` | "Hyprnux Store needs your password to build software not checked by Hyprnux" (« La Boutique Hyprnux a besoin de votre mot de passe pour construire un logiciel non vérifié par Hyprnux ») | `build` | never |
| `install-aur` | `org.hyprnux.store.install-aur` | "Hyprnux Store needs your password to install software built on this computer and not checked by Hyprnux" (« La Boutique Hyprnux a besoin de votre mot de passe pour installer un logiciel construit sur cet ordinateur et non vérifié par Hyprnux ») | `install_local` (9bis); `install_aur` is refused | for the session (`auth_admin_keep`) |

- `/usr/lib/hyprnux-store/hyprnux-store-helper-build` and `…-helper-install-aur`: two new
  `Family` values (`Build`, `InstallAur`) of the same `src/bin/` file, each bound to its action by
  `org.freedesktop.policykit.exec.path`. Same rules as section 3: no argument, no `argv[0]`
  dispatch, no `net` feature, no toolkit or bus code.
- **`auth_admin`, never `auth_admin_keep`**, on `build` (not shipped). A kept `build` grant would let any process of
  the session start builds for five minutes, each writing `/var` and burning hours of CPU, with no
  prompt. `install-aur` is `auth_admin_keep` (section 3, the author's decision): a kept grant lets a
  process of the session install any other output folder of the same person, and security records
  that risk. The app says "You may be
  asked for your password again".
- **Protocol scope.** The two AUR entry points speak section 6's framing (JSON Lines, its line and
  byte caps) with their own message types (`AurRequest` and the lines of 9.2 and 9.7) under the
  protocol id `aur.1`, announced in their `hello`. The protocol 1 entry points keep it
  byte for byte. `Request`, `Assumed` and their tests do not change, including the test that
  refuses `sources.aur.enabled` in `assumed`.
- **Packaging.** A third package, `hyprnux-store-aurbuild`, holds both entry points, the stage
  program (9.3), the checker (9.7) and the sysusers file. It depends on `hyprnux-store-helper` at
  the same version, `systemd` (nspawn), `nftables`, `passt` and `util-linux` (`unshare`). It also
  needs Linux 6.9 or later:
  the base commit's death check opens a thread pidfd (`PIDFD_THREAD`, 9.3), with no fallback, so
  an older kernel refuses every base commit (`base_unusable`). The two actions live in the one
  policy file. Root build code lands on a system only when someone installs that package, and it
  follows the helper's rule: no published repository and no ISO before its own VM proof (9.10).
- **Off by default.** `sources.aur.enabled` defaults to false in every edition. The Advanced
  setting reads « avancé : construit sur votre ordinateur des logiciels non relus par Hyprnux »,
  and an administrator lock can keep it off. Both entry points refuse (`policy`, exit 4) unless
  `assumed` says `sources.aur.enabled: true` and no lock says otherwise.

### 9.2 The `build` verb

**What it can start.** The helper's program set (section 5.1) gains, for the AUR families only:

- `/usr/bin/systemd-nspawn`, only inside `/usr/bin/systemd-run --scope` (9.3);
- `/usr/bin/nft`, only with `-f -` (fixed ruleset on stdin) and `-j list table inet
  hyprnux_aurbuild`, run in the fetch namespace or an opt-in namespace (9.5);
- `/usr/bin/pasta` (9.5);
- `/usr/bin/unshare`, only as `--user --net -- /usr/bin/cat`, run as `hyprnux-aurnet` to make a
  fetch or opt-in namespace (9.5);
- `/usr/bin/systemctl`, only `list-units` on the build's scopes, and `stop` and `is-active` on the
  build's own scopes and the checker's own service;
- the checker, only through `systemd-run --pipe` (9.7).

Each argv is built by one typed builder from fixed text and typed values only: the transaction id
(`TransactionId`), a step (`Init`, `Prep(n)`, `Fetch(n)`, `Evaluate(n)`, `Build(n)`, with `n` from
0 to 7, rendered as fixed text), and the computed limits of 9.3. No catalogue
string, package name, URL or recipe text reaches an nspawn, systemd-run, nft or pasta argv: bind
paths name nodes and sources by index. There is no shell on the root side and no `PATH` lookup. The
program inside a container is always the stage program, which takes no argument and reads its plan
from a bound file. The pacman argvs the helper adds go through the section 4 allow-list.

**The request.** One JSON line, then the recipe bytes:

```text
app → helper  {"t":"request","verb":"build","scope":"system",
               "build":{"nodes":[{"base":"foo","aur_deps":[1],"network":false,"ignore_arch":false,
                                  "files":[{"name":"PKGBUILD","size":1234,"sha256":"…"},…]},
                                 {"base":"libfoo","aur_deps":[],"network":false,"ignore_arch":false,"files":[…]}]},
               "assumed":{"sources.aur.enabled":true}}
              <the bytes of every file, node by node, in the listed order, back to back>
```

Checked as root, in this order; the first rule broken refuses the whole request:

1. Scope `system`, verb `build`, entry point `build`.
2. `assumed` holds `sources.aur.enabled: true`. When any node has `"network":true`, it also holds
   `sources.aur.buildNetwork: true` (`not_assumed` otherwise). Then a node with `"network":true`,
   or `sources.aur.buildNetwork: true` in `assumed`, refuses the whole request, whatever the locks
   say (`policy`, `{"reason":"source_off","key":"sources.aur.buildNetwork"}`, exit 4); nothing is
   built without the network instead. The build network stays refused until
   `sources.aur.buildNetwork` is a key of the Store's lock schema, so that an administrator can
   forbid it; there is no setting for the person. A lock that says otherwise than `assumed`
   refuses (`policy`, exit 4).
3. **Nodes.** 1 to 8. Node 0 is the app the person asked for. Each `base` is an `AurBase` and
   appears once. `aur_deps` are indexes of other nodes; the graph has no cycle and a depth of at
   most 2 (node 0 is depth 0). A deeper graph refuses; it is never cut. `network` is a boolean,
   required, with no default.
4. **Files.** 1 to 32 per node; each `name` a `RecipeFileName`; `size` at most 256 KiB, at most
   2 MiB per node; `sha256` 64 lowercase hex digits; a `PKGBUILD` and a `.SRCINFO` present; no
   name twice.
5. **Bytes.** Exactly `size` bytes per file, hashed while root writes them (9.4). A short read or a
   wrong sha256 refuses (`build_check`, `recipe_changed`).

**New names** in `src/ident.rs`, each with its accept/refuse tables:

- `AurBase`: aurweb's package-base rule, `[a-z0-9][a-z0-9.+_-]*`, 1 to 255 bytes, and a valid
  `PackageName`. The exact rule is copied from aurweb's `git/update` hook before code.
- `RecipeFileName`: ASCII `[A-Za-z0-9._+@-]`, 1 to 128 bytes, not starting with `-`, not `.` or
  `..`, no `/`. A recipe with a subfolder is refused in v1 (`recipe_layout`).
- `Sha256Hex`, `GitObjectId` (40 or 64 lowercase hex), `CommitId`, `TreeHash`, `GitRef` (9.4), `SourceSum`.

**Lifecycle** (one transaction, one helper process; section 7 rules unless said otherwise):

| Step | What root does | Time bound |
|---|---|---|
| B1 start | `hello`, request, checks above, recipe bytes | 30 s for `hello` and the request line; recipe bytes: no byte for 60 s refuses (`timeout`) |
| B2 folders | run folder (section 5.2); work folder `/var/cache/hyprnux-store/build/<id>/` (recipes, sources, bundles; root 0700); trees folder `/var/lib/hyprnux-store/aurbuild/trees/<id>/` (root 0700, same file system as the base); output folder `/var/cache/hyprnux-store/built/<id>/` (root 0755 inside `built/`, root 0700). Each is made by the `mkdirat`/`openat`/`fstat` chain from its root. Then the machine-wide build lock (`flock` `LOCK_EX \| LOCK_NB` on `/var/lib/hyprnux-store/aurbuild/.lock`, held to the end; taken: `build_check`, `busy`), and at least 20 GiB free (`fstatvfs`). Then, under that lock, the sweep of what a killed helper left (below) | none |
| B3 snapshot | the section 4 download step (`-Syuw`, no target), then the root plan (`-Sup`, no target). A non-empty plan refuses (`build_check`, `system_outdated`) | pacman's stall timeout |
| B4 base tree | bring the base tree to this snapshot; `Init` when new (9.3) | pacman's stall timeout; section 7 watchdog |
| B5 announce | the checker parses each node's reviewed `.SRCINFO` (data, not code: no recipe code has run) into the declared sources; root applies the source rules (9.4) and the early protected-name check; each file an `install` names is a reviewed recipe file (`install_script_unreviewed`) and text, UTF-8 with no NUL (`install_script_not_text`) | 120 s per checker run |
| B6 fetch | when a node declares a remote source: the fetch namespace (9.5), then one `Fetch(n)` per such node, which downloads and clones exactly the declared sources (9.4); root copies them out, checks each sum and records each pin | 600 s per node, 2 h in all |
| B7 cut | stop pasta, check that only `lo` is left in the fetch namespace, destroy it (MUST h). Nothing after this point ever joins it | 30 s |
| B8 evaluate | one `Evaluate(n)` per node, user namespace, offline: the first recipe code (9.4). The checker parses its output; the sources must equal those of B5 (`sources_mismatch`), and so must each package's `install` file (`install_script_unreviewed`) | 120 s per node, 120 s per checker run |
| B9 resolve | dependencies (9.6): plan and download repository dependencies | pacman's stall timeout |
| B10 build_plan | send `build_plan`, wait for `confirm` | 15 min (section 7) |
| B11 build | per node, deepest first: `Prep(n)`; a fresh opt-in namespace when the node is ticked (9.5); `Build(n)` (in that namespace, else `--private-network`); the export copy; the checker's `package` mode (9.3, 9.7); then the opt-in namespace is destroyed | Prep 600 s; Build 7200 s per node; 4 h for the whole build |
| B12 built | send `built` | |
| B13 end | delete every tree by descriptor, the work folder and the run folder; stop any pasta; unmount and remove any namespace file | |

`cancel`, EOF, SIGHUP, SIGTERM and SIGINT stop the build at any step. A running container gets
`SIGTERM` through its pidfd, and the helper answers `cancelled` (exit 8). A build has no point of no
return: nothing it does changes the system. Every container (`systemd-run`) and pasta also get
`PR_SET_PDEATHSIG` (`SIGTERM`) before exec, so a killed helper takes its build down with it: the
hook then checks that its parent is still the pid read before the fork, and the start fails
(`ESRCH`) if not. The kernel ties the signal to the thread that forked, so both start from the
helper's main thread only (the real runner refuses to start either from another thread). The kernel
clears the signal when a process changes its credentials, which pasta does for its `--runas`: for
pasta, the sweep below is the floor. The namespace maker of 9.5 starts as `hyprnux-aurnet`, so it
gets the signal after its credentials change and keeps it; it lives only while root writes its
maps. Closing the store cancels the build.

**Sweep of a killed helper's leftovers (B2).** A helper killed outright (`SIGKILL`, the OOM killer)
runs no B13. The next build, once it holds the build lock (so no other build runs), stops every
`hyprnux-store-build-<id>-<step>.scope` still loaded (listed by `systemctl list-units`, a name taken
only when it is exactly a build id's and a step's scope name, never this build's; at most 64),
kills the pasta recorded in a run folder's `pasta-<pid>` file (root 0600, the process's start time;
killed through a pidfd only while that pid still started at that time, never found by its name),
and unmounts and removes the `fetch.netns`, `fetch.userns`, `optin-<n>.netns` and
`optin-<n>.userns` holders of the other run folders
(each worked on under its run lock, taken exclusively, and left when held; at most 256). It says
nothing when nothing is left. `install_aur` runs the same sweep first thing, before it cleans the
ended run folders, under the same build lock taken without waiting: it sweeps nothing while a build
holds it, so a live build's traces are never touched, and a pasta left by a killed helper does not
live until the next boot when no build follows.

**Output bounds.** The container's console (`--console=pipe`) is relayed as `line` messages with
section 6's caps (4 KiB per line, 64 MiB per transaction, escapes and control characters
stripped). Root relays those bytes; it does not parse them. The other caps are 256 KiB per
`.SRCINFO` and per evaluation; 2 GiB per fetched file or bundle and 4 GiB of sources per build;
2 GiB per output file and 4 GiB of output in all.

**New lines** (protocol `aur.1`):

```text
helper → app  {"t":"phase","phase":"preparing"|"fetching"|"evaluating"|"building","node":0}
helper → app  {"t":"build_plan","id":"…","nodes":[{"base":"…","version":"…","pkgnames":[…],
               "repo_deps":[{"repo":"…","name":"…","version":"…"}],"aur_deps":[…],
               "sources":[{"file":"…","url":"https://…","sum":{"algo":"sha256","hex":"…"},"bytes":123,"pinned":false}],
               "git":[{"name":"…","url":"https://…","ref":{"kind":"branch","value":"main"},
                       "commit":"<GitObjectId>","tree":"<GitObjectId>","bundle_bytes":123}],
               "network":false,"ignore_arch":false,"fetchers":["cargo"]}],
               "fetched_bytes":123,"download_bytes":123,"base_tree":"current"|"updated"|"created",
               "resolvers":["9.9.9.9","149.112.112.112","2620:fe::fe","2620:fe::9"]}
app → helper  {"t":"confirm","hash":"<sha256 of the build_plan line>"}
helper → app  {"t":"built","id":"…","packages":[{"node":0,"name":"…","version":"…",
               "file":"<PackageFileName>","sha256":"…","size":123,"summary":{…}}]}
```

`build_plan` is serialized once and hashed like `outcome` (section 6). The app may confirm it on
the earlier Build click only when it equals what the review announced: each node's dependencies,
sources, git remotes and refs, `network`, and `fetchers`, read from `.SRCINFO`. The pinned commit
and tree are always new, so a node with a `-git` source always needs a click on this screen. Any
other difference needs a new click too, with both lists shown. By then the sources are already
fetched and checked, and the network is already cut. The build verb reads at most 16 lines: the
app sends no source bytes.

Two refusal codes are added: `build_check` (a check failed) and `build_failed` (makepkg, git, curl
or the container did not produce what was planned; exit 12). Each comes with a reason from a closed set
of fixed words. Source refusals carry Advanced detail: the node's base, the source's index, the
source text as the checker read it, and the rule broken (9.4).

### 9.3 The builder

**Two kinds of step.**

| Step | Kind | User namespace | Network | Recipe code | Writes the tree |
|---|---|---|---|---|---|
| `Init` | Signed | no | none | no | root: `pacman-key --init`, `--populate archlinux`, `systemd-sysusers` for the in-container `aurbuild` account (uid and gid 1000), which root then checks in the base |
| `Prep(n)` | Signed | no | none | no | root: the node's repository dependencies, signed, from the run cache |
| `Fetch(n)` | Contained | yes | fetch namespace (up) | no: no recipe bound, no makepkg; `curl` and `git` on untrusted data | container root: `/hyprnux/export` only |
| `Evaluate(n)` | Contained | yes | none (`lo` only, checked) | yes (`--printsrcinfo`) | container root: `/hyprnux/export` only |
| `Build(n)` | Contained | yes | a fresh opt-in namespace if ticked, else none (`lo` only, checked) | yes (`prepare`, `pkgver`, `build`, `package`) | container root: AUR dependencies, then read-only; `/hyprnux/export` |

The base tree and every `Signed` step only ever see signed official packages and the stage
program. Recipe code and untrusted bytes only ever run or get parsed in a `Contained` step.

**The container.** Every step runs as:

```text
/usr/bin/systemd-run --scope --quiet --collect --unit=hyprnux-store-build-<id>-<step>
    -p MemoryMax=<mem> -p MemorySwapMax=4G -p TasksMax=512 -p CPUQuota=<cpu>%
    -p CPUWeight=20 -p IOWeight=20 -p RuntimeMaxSec=<secs> -p TimeoutStopSec=15s
  /usr/bin/systemd-nspawn --quiet --settings=no --register=no --keep-unit
    --template=/var/lib/hyprnux-store/aurbuild/base
    --directory=/var/lib/hyprnux-store/aurbuild/trees/<id>/<step>     (Init: --directory=<base>, no --template;
                                                                       Build(n): the tree Prep(n) made, no --template)
    --machine=hyprnux-aurbuild-<id>-<step> --hostname=aurbuild
    --as-pid2 --console=pipe --no-new-privileges=yes --link-journal=no
    --resolv-conf=off --timezone=off
    --drop-capability=<frozen list> --system-call-filter=<frozen list>
    Signed:    --private-users=no --private-network
    Contained: --private-users=pick --private-users-ownership=chown
               and one of: --network-namespace-path=/run/hyprnux-store/<id>/fetch.netns (Fetch only),
                           --network-namespace-path=/run/hyprnux-store/<id>/optin-<n>.netns (ticked Build(n) only),
                           --private-network (Evaluate, unticked Build)
    --tmpfs=/build:mode=0755,size=12G,nr_inodes=2000000 --tmpfs=/tmp:mode=1777,size=1G
    --tmpfs=/var/tmp:mode=1777,size=1G
    --bind-ro=/usr/lib/hyprnux-store/hyprnux-store-aurbuild-stage:/hyprnux/stage
    --bind-ro=/run/hyprnux-store/<id>/stage/<step>.json:/hyprnux/plan.json
    --bind-ro=/var/cache/hyprnux-store/build/<id>/recipe/<n>:/hyprnux/recipe      (Evaluate, Build)
    --bind-ro=/var/cache/hyprnux-store/build/<id>/src/<n>:/hyprnux/src            (Build)
    --bind-ro=/run/hyprnux-store/<id>/cache:/var/cache/pacman/pkg                 (Prep)
    --bind-ro=/var/cache/hyprnux-store/built/<id>:/hyprnux/aurdeps                (Build, with AUR deps)
    --bind-ro=/run/hyprnux-store/<id>/resolv.conf:/etc/resolv.conf                (Fetch; ticked Build)
    /hyprnux/stage
```

- **`--settings=no`**: no `.nspawn` file can add binds or privileges. **`--register=no
  --keep-unit`**: no machined; the container lives in the scope that carries the limits, a system
  unit outside the person's session.
- **`--template`, not `--ephemeral`**: each `Contained` step, and each `Prep`, gets its own copy of
  the base (a btrfs snapshot, or a reflink or plain copy elsewhere, timed in 9.10). The copy lives
  on after the container ends, so root can read its export, then delete it. `Build(n)` reuses the
  tree `Prep(n)` made.
- The capability and system-call lists are frozen by a test against systemd 262's defaults.
  Container root keeps only `CAP_CHOWN`, `CAP_DAC_OVERRIDE`, `CAP_FOWNER`, `CAP_FSETID`,
  `CAP_KILL`, `CAP_SETUID`, `CAP_SETGID`, `CAP_SYS_CHROOT` and `CAP_SYS_ADMIN` (the read-only
  remounts below). It never keeps `CAP_NET_ADMIN`, `CAP_NET_RAW`, `CAP_MKNOD` or
  `CAP_SYS_PTRACE`. In a `Contained` step these are capabilities of the container's user
  namespace only. The filter adds `~@clock @cpu-emergency @debug @module @obsolete @raw-io @reboot
  @swap` to nspawn's own.

**User namespaces, ownership and idmapping (MUST e).**

- **How it switches.** Root-run work (base stages, `Init`, `Prep`) happens on trees that hold
  only signed content, without a user namespace. The first `Contained` container on a tree makes
  nspawn pick a free 65536-uid range starting at R (R ≥ 524288, a multiple of 65536, locked by
  nspawn for the container's lifetime), then chown the tree into that range by descriptor. So
  nspawn only ever chowns trees that signed content wrote: the base copy for `Fetch` and
  `Evaluate`, and the `Prep` tree for `Build`. A tree that recipe code has touched is never chowned
  again, only deleted.
- **Who is who.**

  | Object | On the host | Inside the container | Written by |
  |---|---|---|---|
  | base tree | root, real modes | `Signed` steps only | base stages, `Init` |
  | tree of a `Contained` step | uids R … R+65535 (nspawn's chown) | container root = R; `aurbuild` = R+1000 | container root (the stage program; in `Build` also AUR dependencies' scriptlets) |
  | `/hyprnux/export` in that tree | R, 0700 | container root only | the stage program |
  | host binds (stage, plan, recipe, sources, cache, AUR outputs, `resolv.conf`) | root, 0644 files and 0755 folders, read-only | `nobody` (unmapped), readable, never writable | host root |
  | `/build`, `/tmp`, `/var/tmp` | tmpfs, memory | `/build/work`, `/build/home`, `/build/out` made by the stage program for `aurbuild`, 0700; in `Build`, `/build/srcdest` root's, 1777 | the build account |
  | output folder `built/<id>/` | root, files 0644 in a 0755 folder, inside `built/` 0700 | read-only bind for `Build` of a dependent node | host root, opaque copy (below) |

- **How the user-namespace build writes the output.** The build account writes only to
  `/build/out` (tmpfs). When makepkg ends, the stage program, as container root, kills every other process in
  the container (each by pidfd, `SIGKILL`, up to 8 rounds, never PID 1 or itself) and fails if any
  is left. It then copies the regular files of `/build/out` (names fitting `PackageFileName`,
  ending `.pkg.tar.zst`, `nlink` 1, at most 16 files and 2 GiB each) to `/hyprnux/export`, written
  `O_CREAT | O_EXCL`, so they land on the host as R-owned files inside an R-owned 0700 folder. Any
  other entry, or none, fails the step. Root caps the total at 4 GiB when it collects.
- **How root collects it.**
  1. Root waits until the scope has ended and its cgroup is gone, so no writer is left.
  2. Root takes R from the `fstat` of the tree's root folder and checks it as above.
  3. From the tree's descriptor, root opens `hyprnux/export` with `openat2` and `RESOLVE_BENEATH |
     RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS | RESOLVE_NO_XDEV`, then checks it is a folder of
     R's, 0700.
  4. It lists the folder. Each name must fit the step's closed set. For `Fetch`: `file-<i>`, or
     `bundle-<i>`, `commit-<i>` and `tree-<i>`, where `<i>` is a declared source's index. For
     `Evaluate`: `srcinfo`. For `Build`: `PackageFileName`s.
  5. Each entry is opened `O_RDONLY | O_NOFOLLOW | O_NONBLOCK` and must be a regular file of R's,
     with `nlink` 1, within its cap.
  6. Root copies each file as opaque bytes, hashing them, into the work or output folder
     (`O_CREAT | O_EXCL | O_NOFOLLOW`, root). A fetched `file-<i>` is stored under its declared
     source file name, and the recipe's sum for it (`sha256`, `sha512` or `b2`) is computed during
     the copy.
  7. `commit-<i>` and `tree-<i>` are read as at most 64 bytes of lowercase hex (`GitObjectId`),
     nothing more.
  8. Root reads nothing else from the tree and parses nothing from it, then deletes the tree by
     descriptor (`unlinkat`, links never followed, mounts never crossed).

**The base tree** is `/var/lib/hyprnux-store/aurbuild/base/` (root, 0755, in a root 0700 folder),
about 1.6 GB: `core/base-devel`, `core/archlinux-keyring`, `extra/git` and their dependencies.

- **Who builds it**: the `build` verb, at step B4 of every build, from the snapshot of step B3.
  Never the app, never a timer, never a package scriptlet. The first build downloads about 320 MB,
  and the app says so before the Build click.
- **How**: three new root stages, allow-listed like section 4. `<Base>` is exactly the path above,
  `<BaseDb>` exactly `<Base>/var/lib/pacman`:

  | Stage | Options, exactly | Operands |
  |---|---|---|
  | base plan | `--root <Base> --dbpath <BaseDb> --cachedir <HelperCacheDir> --logfile /dev/null -Sup --needed --print-format '%r/%n %v'` | `core/base-devel core/archlinux-keyring extra/git` |
  | base download | `--root <Base> --dbpath <BaseDb> --cachedir <HelperCacheDir> -Suw --needed --noconfirm --ask 64` | as the plan |
  | base commit | `--root <Base> --dbpath <BaseDb> --cachedir <HelperCacheDir> --noprogressbar -Su --needed` | as the plan |

  Before the plan, root copies the step B3 sync databases into `<BaseDb>/sync/` with the commit's
  copy routine (section 7, step 7.3). Every plan line must come from a repository of the `ARCH`
  group of the protected list, or the base is refused (`build_check`, `base_unusable`). The commit
  runs under the commit guard, its hashed plan being the base plan. `--root` is on section 1's list
  of options never used; the base stages are the one exception, with a value fixed byte for byte.
- **The commit's namespaces**: the base commit runs in a private mount namespace and a PID
  namespace of its own. A helper thread unshares both (`CLONE_NEWNS | CLONE_NEWPID`, as `unshare
  --mount --pid --fork --propagation private`), makes every mount there private and starts pacman,
  which is that PID namespace's first process, then waits until pacman ended. pacman is killed
  (`SIGKILL`, `PR_SET_PDEATHSIG`) when that thread ends, so a helper that dies takes the base
  commit and its whole namespace with it: no root pacman is ever left in the base. The thread
  opens a pidfd of itself before the fork (`pidfd_open(gettid(), PIDFD_THREAD)`, Linux 6.9 or
  later); pacman's child side, once its signal is set, polls it with a zero timeout and does not
  start (`ESRCH`) when the thread already ended, or when the poll fails (`getppid` cannot serve:
  in its own PID namespace it is 0). The pidfd is close-on-exec and never reaches pacman. A
  kernel that refuses `PIDFD_THREAD` gets no fallback: the commit does not start. Root opens
  `<Base>`, `<Base>/proc` and `<Base>/dev` in the helper's namespace; after the unshare, the
  thread opens them again from its own `/` (`openat2`, `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS |
  RESOLVE_NO_MAGICLINKS`), refuses any whose device and inode differ from root's, and closes
  root's before the fork: a folder opened in the helper's namespace, and any lookup from it,
  stays there, and a mount onto it from the new namespace fails (`EINVAL`). Before its
  hardening, pacman's child side mounts,
  in this order and by descriptor only (`fsopen`, `fsmount`, `open_tree`, `move_mount`, never a
  path in the base): a new procfs of that namespace, `nosuid,nodev,noexec,hidepid=invisible`, onto
  `<Base>/proc` (never the host's `/proc`); a tmpfs, `nosuid,noexec,mode=0755`, onto `<Base>/dev`;
  and, onto empty files in it, the host's `null`, `zero`, `full`, `random`, `urandom` and `tty`,
  read-write, each checked to be that character device. Nothing else: no `/sys`, no `/run`. Root
  makes `<Base>/proc` (0555) and `<Base>/dev` (0755), `filesystem`'s modes, when a new base has
  none. The mounts end with the namespace, when pacman exits. Once it ended, from its own namespaces, root refuses the base
  (`base_unusable`) when `/proc/self/mountinfo` has a mount at or under `<Base>`, or when
  `<Base>/dev/null` is a regular file (links never followed). A base stage whose pacman does
  not start (the namespaces, the mount points, the death check, the mounts, the `exec`), or
  whose run cannot be read, refuses the base the same way (`build_check`, `base_unusable`): the
  log names the error and its number (`errno 3, ESRCH`), never a word of pacman's, and the base
  is deleted, never stamped.
- **Its stops end in `SIGKILL`**: as PID 1 of its namespace, pacman drops every signal it has no
  handler for but `SIGKILL` and `SIGSTOP`. pacman 7.1 handles `SIGINT` and `SIGHUP` only
  (`sighandler.c`), and only from just after its start until its cleanup; a hook may never end.
  What a stop sends it:

  | Stop | What pacman gets |
  |---|---|
  | `cancel`, the request's end of file, a relay the app no longer reads, the helper's own `SIGINT`, `SIGTERM` or `SIGHUP` | `SIGINT`, then `SIGKILL` 10 s later if it has not ended |
  | an unanswered question past the watchdog, or the guard closing | its stdin closed, no signal: pacman reads the end of file as "no" and ends |
  | the run dropped (an error while reading it) | `SIGKILL`, then reaped |
  | the helper killed or dead | `SIGKILL` (`PR_SET_PDEATHSIG` of the waiting thread) |
  | a terminal's `^C` or `^\`, when the helper runs in one | the terminal's signal (`SIGQUIT` dropped), and the helper's own stop above |

  The base is deleted after any stop, so a kill leaves nothing to keep consistent.
- **A failed hook or install script**: pacman's `error: command failed to execute correctly`,
  on either stream, read by the reader of the commit's `done_with_problems` (section 7), must never appear.
  When it does, pacman still ends 0, but the base is refused (`base_unusable`), deleted and never
  stamped, and `Init` never runs on it.
- **The build account, checked**: `systemd-sysusers` ends 0 even when it added nothing. After
  `Init`, root reads the base's `etc/passwd` and `etc/group` (no link followed, regular root files
  with no group or other write, text of at most 1 MiB) and refuses (`base_unusable`) unless each
  holds the `aurbuild` line exactly once (`aurbuild:x:1000:1000:Hyprnux AUR
  build:/build/home:/usr/bin/nologin`, `aurbuild:x:1000:`) and no other entry has id 1000.
- **Its stamp**: `/var/lib/hyprnux-store/aurbuild/base.json` (root 0600) holds the sha256 of each
  sync database it was brought to and whether `Init` finished. It is written last. A base without
  a readable stamp, a failed base stage, a failed hook or install script, a commit that left a
  mount or a regular `dev/null`, a failed account check, or a cancelled base step is deleted by
  descriptor and created again at the next build. A stamp of another version reads as none: a
  base stamped before the account check (version 1) is made again. The base itself is never run in a user namespace
  and never written by a `Contained` step (they get copies).

**The accounts.**

- In the container: `aurbuild`, uid 1000 in its own group `aurbuild` (gid 1000), made by `Init`
  (`g aurbuild 1000`, then `u! aurbuild 1000:aurbuild "Hyprnux AUR build" /build/home
  /usr/bin/nologin`), with no password, no supplementary group and `nologin`. On the host it is R+1000, a uid no host account has, which owns nothing outside its
  deleted tree.
- On the host: `hyprnux-aurbuild`, from `/usr/lib/sysusers.d/hyprnux-store-aurbuild.conf`
  (`u! hyprnux-aurbuild - "Hyprnux Store community builds" /var/empty /usr/bin/nologin`). It is a
  locked system account with no supplementary group and no sudoers entry. It runs only the checker
  (9.7) and owns no file.
- On the host: `hyprnux-aurnet`, from the same file (`u! hyprnux-aurnet - "Hyprnux Store
  community builds network" /var/empty /usr/bin/nologin`), the same kind of account. It owns the
  user namespace of each fetch and opt-in namespace (9.5) and runs only pasta and, briefly, the
  `unshare` that makes those namespaces. No step and no checker runs as it, so the checker, which
  reads what recipe code made, never holds a capability over a namespace pasta serves.
- Before each build (B2), root reads `/etc/passwd` and `/etc/group` (strict, bounded) and refuses
  (`unsafe_install`, `build_account`) unless each of the two accounts exists once with a system
  uid no other account has, a gid equal to it, its own primary group with no member,
  `/usr/bin/nologin` exactly, and no supplementary group: one check for both, since systemd gives
  the checker unit every group its `User=` is in. The install checks `hyprnux-aurbuild` the same
  way. NSS also
  adds groups `/etc/group` does not list (systemd-userdb, LDAP, sssd): before it reads anything,
  the checker itself refuses (exit 6, `build_check`, `checker`) any group but its own.

**The stage program**, `hyprnux-store-aurbuild-stage`, is built from the helper's source like the
commit runner: not a pkexec target, no polkit action, no network, UI or bus code of its own. It
reads rtnetlink for the namespace check only, and drives `curl` and `git` only in `Fetch`. It runs
as container root, reads `/hyprnux/plan.json` (typed, at most 64 KiB), and checks the step's
user-namespace rule (MUST e). In every recipe-code step it also checks the network rule (MUST h)
before anything else. Then, by step:

- `Init`: `pacman-key --init`, `pacman-key --populate archlinux`, `systemd-sysusers` on the
  `aurbuild` fragment (its group first, then the user).
- `Prep(n)`: `pacman --noconfirm --noprogressbar -S --needed --asdeps -- <names>` from the bound
  run cache (signed repository packages only), then nothing else.
- `Fetch(n)`: no recipe is bound and makepkg is never run. It makes `/hyprnux/export`, drops to
  `aurbuild`, and runs the closed `curl` and `git` sequences of 9.4 on the declared sources listed
  in `plan.json`, nothing else. Then, as container root, it copies each downloaded file, bundle and
  pair of hex files to the export.
- `Evaluate(n)`: checks that the namespace holds only `lo` (MUST h) and makes `/hyprnux/export`
  (0700). It makes `/build/srcdest` for `aurbuild` (0755, left empty: makepkg checks it is
  writable even for `--printsrcinfo`). It checks each recipe file against the plan's sha256, copies
  the recipe to `/build/recipe`, and drops to `aurbuild`. It runs `makepkg --printsrcinfo` there, capturing
  stdout through a pipe it owns into `/hyprnux/export/srcinfo` (at most 256 KiB; more refuses).
- `Build(n)`:
  1. checks the network rule (MUST h): only `lo` when unticked, or the opt-in namespace's cookie
     from `plan.json` when ticked. Then it makes `/hyprnux/export` and installs the node's AUR dependencies from `/hyprnux/aurdeps`
     (`pacman --noconfirm --noprogressbar -U --asdeps -- <files>`), so their scriptlets run as
     container root in the user namespace;
  2. kills every other process in the container and checks `/proc` holds none (a scriptlet can
     leave a daemon);
  3. writes `/etc/gitconfig` (a `-git` node only, MUST a),
     `/etc/makepkg.conf.d/hyprnux-nodownload.conf` (MUST i) and `/build/srcdest` (9.4): root's
     folder, mode 1777 (sticky), each tarball a root 0644 copy, each mirror made by `aurbuild`;
  4. remounts `/` read-only (`MS_REMOUNT | MS_BIND | MS_RDONLY`). `/build/srcdest` becomes a
     mount of its own, writable and `nosuid,nodev,noexec`, and each mirror a read-only bind on
     itself in it. From here the writable places are `/build`, `/tmp`, `/var/tmp` and the export;
     only container root can write the export, and in `srcdest` the build account can only add
     names: it cannot write, move or remove root's tarballs (sticky, `EPERM`) nor change a mirror
     (`EROFS`, and a mount point does not move);
  5. checks every recipe file against the plan's sha256 and copies the recipe to
     `/build/recipe`. It runs the git pin check (MUST a) and checks that every declared source is
     in `SRCDEST` as root left it (MUST i): `SRCDEST` root's 1777 folder, each tarball a regular
     root 0644 file (never a link), each mirror a folder;
  6. drops to `aurbuild` and runs `makepkg --noconfirm --nocheck --noprogressbar --holdver`, with
     `--ignorearch` added only for a node whose `ignore_arch` is set, and an environment it sets
     whole: `PATH=/usr/bin`, `HOME=/build/home`, `LC_ALL=C.UTF-8`,
     `BUILDDIR=/build/work`, `SRCDEST=/build/srcdest`, `PKGDEST=/build/out`,
     `SRCPKGDEST=/build/srcpkg`, `LOGDEST=/build/log`, `PKGEXT=.pkg.tar.zst`,
     `GNUPGHOME=/build/gnupg`, `PACKAGER=Hyprnux Store local build`, `MAKEFLAGS=-j<cpu>`. Never
     `--skipinteg`, `--skipchecksums`, `--skippgpcheck`, `--nodeps`, `--syncdeps`, `--install` or
     `--rmdeps`. `OPTIONS+=(!debug)` in `/etc/makepkg.conf.d`; a `-debug` package the recipe asks
     for anyway is left out of the output by root. makepkg runs `prepare()`, then `pkgver()`, then `build()` and `package()`: all
     recipe code, in this container, under this step's network rule;
  7. kills the build account's processes and exports the output (above).
- **Dropping to `aurbuild`**: `setgroups(0)`, `setresgid`, `setresuid`, then a check that no
  supplementary group (`getgroups`) and no capability in any set is left. `PR_SET_NO_NEW_PRIVS` is
  already set by nspawn. Then a seccomp filter of the stage's own refuses `unshare`, `setns`,
  namespace flags on `clone`, `clone3` (`ENOSYS`), the mount family (`mount`, `umount2`,
  `pivot_root`, `open_tree`, `open_tree_attr`, `move_mount`, `fsopen`, `fsconfig`, `fsmount`,
  `fspick`, `mount_setattr`), `keyctl`, `add_key`, `request_key`, `bpf`, `perf_event_open`,
  `userfaultfd`, `io_uring_setup`, `io_uring_enter`, `io_uring_register` and `ptrace`. x32 calls
  get `EPERM`; other architectures are killed. Rlimits: `RLIMIT_CPU`
  7200 s, `RLIMIT_FSIZE` 2 GiB, `RLIMIT_NOFILE` 4096, `RLIMIT_CORE` 0.
- The stage program's own argvs are a closed list (the ones above and in 9.4). It refuses anything
  else in its plan, and it reports through its exit code and the fixed-name export files only:
  root reads no record or JSON from a container.

**Limits, with numbers:**

| Resource | Limit | Enforced by |
|---|---|---|
| memory | `MemoryMax` = min(8 GiB, half the RAM); refused below 2 GiB (`build_check`, `too_small`) | cgroup |
| swap | `MemorySwapMax` 4 GiB | cgroup |
| tasks | `TasksMax` 512 | cgroup |
| CPU rate | `CPUQuota` = (online CPUs − 1) × 100 %, at least 100 %; `CPUWeight` 20; `MAKEFLAGS=-j` the same count | cgroup |
| CPU time | `RLIMIT_CPU` 2 h per process; in all at most `RuntimeMaxSec` × `CPUQuota` | rlimit, cgroup |
| wall time | `RuntimeMaxSec`: Evaluate 120 s, Init 300 s, Prep 600 s, Fetch 600 s per node (2 h in all), Build 7200 s; 4 h for one transaction. **DEBT D1 (accepted)** | systemd |
| disk (build) | `/build` tmpfs 12 GiB and 2 M inodes, `/tmp` and `/var/tmp` 1 GiB each; every tmpfs page counts in `MemoryMax` + `MemorySwapMax`, so 12 GiB in all whatever the sizes. **DEBT D2 (accepted)** | tmpfs, cgroup |
| disk (tree) | a `Contained` tree is writable by container root until the read-only remount (AUR dependencies and their scriptlets), and its export until the end; no quota. **DEBT D3 (accepted)** | 20 GiB free at B2; wall time; export caps in the stage program |
| disk (host) | recipes 2 MiB per node, sources and bundles 2 GiB per file and 4 GiB per build, repository dependencies 4 GiB, output 4 GiB, all written by root; 20 GiB free checked at B2 | helper |
| file size | `RLIMIT_FSIZE` 2 GiB | rlimit |

**DEBT, accepted** (tolerated in the preliminary review, accepted in its decisions on
v2; recorded, not a condition):

- **D1** `RuntimeMaxSec` stops a build by wall time. A slow but honest build on a weak computer
  can be killed at 2 h; nothing is mid-write on the system when it is.
- **D2** tmpfs pages count in the memory cgroup, so a build has 12 GiB of memory and scratch space
  together, whatever the tmpfs sizes say.
- **D3** no disk quota on a user-namespace tree. Root-owned limits stop at the free-space check
  and wall time; a btrfs qgroup or a loop-mounted image per tree is the later fix.

The output folder also gets `build.json` (root 0644, in a 0755 folder): the asking uid
(`PKEXEC_UID`), the build time, and per node its base, version, `pkgnames`, `network` flag,
reviewed recipe file sha256s and each package's file, name, sha256, size and `install` file. An
output folder older than 24 hours is refused at install (`expired`); it is removed after its
install's result.

### 9.4 Review, pinning and phase A

**What the person sees, before any click that leads to root.** The app downloads the AUR snapshot
(section 5 of `docs/architecture.md`, its own network stack) and unpacks it in Rust with the caps
of that section. The review shows, for every node:

- every file of the recipe, each in full and verbatim. A file that is not UTF-8 text is listed as
  "binary file, N bytes" with its sha256. When an earlier review of the same base exists, a diff
  against it comes first;
- what `.SRCINFO` declares: sources, git remotes and refs, dependencies, and the `fetchers` of
  MUST d. The declared sources are exactly what the store will fetch (and nothing else), and the
  evaluation must declare the same ones;
- the network choice: one checkbox per node, off, never remembered, with the warning of 9.5 (not
  offered in this version, see 9.5);
- the label "Community, not checked" (« Communauté, non vérifiée »), the maintainer, and the
  AUR metadata as untrusted text.

The Build button stays off until every file of every node has been opened. No recipe code runs
before that click, and none runs before the sources are fetched and the network cut.

**Pinning the recipe.** The review holds each file's sha256. At the Build click the app reads the
files again and sends them only if every hash still matches; otherwise it says "The recipe changed
since you read it" and stops. Root hashes the bytes again as it writes them to
`/var/cache/hyprnux-store/build/<id>/recipe/<n>/` (root 0644 files in root 0755 folders, under the
0700 work folder) and refuses any difference (`recipe_changed`). Every container binds that root
copy read-only, and the stage program checks the hashes again before use. Root never fetches the
recipe.

**Phase A**, in this order. No recipe code runs before step 5, and by then the network is cut.

1. **Announce (B5).** Root passes each node's reviewed `.SRCINFO` bytes (opaque, at most 256 KiB)
   to the checker (9.7). `.SRCINFO` is data: aurweb requires it, the person saw it, and parsing it
   runs no code. The checker parses it strictly: only the keys of pacman 7.1's `--printsrcinfo`
   output, any unknown key refuses, and the `x86_64` arrays are kept. It answers in typed JSON.
   Root reads that answer with `deny_unknown_fields` and caps, and re-validates every value as its
   own type. It then refuses (`build_check`) a node whose:
   - `pkgbase` is not the request's base (`base_mismatch`);
   - `arch` has neither `x86_64` nor `any` (`architecture`), unless the person chose to try it
     anyway (the node's `ignore_arch`, then `makepkg --ignorearch`, offered only when its x86_64
     sources resolve to pinned sources); `ignore_arch` on a node that builds here is refused
     (`request`);
   - name is protected;
   - sources break a rule below.
2. **Source rules**, with the reason and the Advanced detail of 9.2:

   | Source | Accepted when | Refused as |
   |---|---|---|
   | file of the recipe | always | — |
   | `https://` URL | a `sha256`, `sha512` or `b2` sum; or none, `SKIP` or only `md5`, `sha1` or `ck`, with root's sha256 pin | — |
   | `git+https://…` | fragment absent, `branch=`, `tag=` or `commit=<full hex>`; no `?signed`; `SKIP` or a sum | `unsupported_source` (other scheme, see MUST c), `git_fragment`, `signed_source` |
   | `http`, `ftp`, `file`, `scp`, `rsync`, `git://`, `git+http`, `git+ssh`, `git+file`, `svn+`, `hg+`, `bzr+`, `fossil+` | never | `unsupported_source` |
   | any source, when `validpgpkeys` is set | never | `signed_source` |

   At most 32 remote sources per node and 16 git sources per build.

   A downloaded source needs a strong integrity anchor: either a sha256 declared in the recipe, or
   a sha256 pin computed by root and confirmed by the person on the plan screen; never a silent
   build with an absent, `SKIP` or weak-only sum. The pin is root's sha256 of the file fetched in
   `Fetch(n)`. The plan's one confirmation lists every pinned source on its own line, with its
   sha256, its size and « no integrity check from the author », and the confirmed hash covers
   exactly those pins; `Build(n)` uses only the pinned file, with the network cut. A weak sum is
   still checked, by makepkg, on that file.
3. **Fetch (B6, MUSTs b, c and h).** One `Fetch(n)` per node that declares a remote source, in the
   fetch namespace (9.5) and a user namespace. No recipe is bound, makepkg is not run, and the
   source list comes from `plan.json`, which root wrote from step 1. As `aurbuild`, with an
   environment set whole (`HOME=/build/home`, no proxy variable, `GIT_CONFIG_NOSYSTEM=1`,
   `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_TERMINAL_PROMPT=0`, `GIT_ALLOW_PROTOCOL=https`):
   - **a tarball** (source index `i`): `curl -q --globoff --proto =https --proto-redir =https
     --tlsv1.2 --fail --location --max-redirs 10 --max-filesize 2147483648 --connect-timeout 30
     --speed-limit 1024 --speed-time 120 --no-progress-meter --output /build/fetch/file-<i> --
     <url>`. Here `-q` comes first, so no `.curlrc` is read; every redirect hop must be https; and
     the namespace's table holds every hop and every DNS answer to public addresses;
   - **a `-git` source**: every git call carries `-c protocol.allow=never -c
     protocol.https.allow=always -c http.followRedirects=false -c transfer.fsckObjects=true -c
     core.hooksPath=/dev/null -c submodule.recurse=false -c credential.helper=`, and the sequence
     is:
     1. `git init --bare /build/git/repo-<i>`;
     2. `git fetch --tags --no-recurse-submodules -- <url> +<refspec>:refs/hyprnux/fetched`, where
        the refspec is `HEAD` (no fragment), `refs/heads/<b>`, `refs/tags/<t>` or `<commit>`;
     3. commit = `rev-parse --verify refs/hyprnux/fetched^{commit}` (for `commit=`, it must equal
        the fragment); tree = `rev-parse <commit>^{tree}`;
     4. keep only tags merged into the commit (`for-each-ref --merged <commit> refs/tags`), so that
        `git describe` in `pkgver()` works and no object outside the commit's history travels;
     5. `git bundle create /build/fetch/bundle-<i> refs/hyprnux/fetched <those tags>` (at most
        2 GiB), and the commit and tree into `commit-<i>` and `tree-<i>`.

   Container root copies them to the export. Root copies them out (9.3) to
   `/var/cache/hyprnux-store/build/<id>/src/<n>/` (root 0644). For a tarball, root computes the
   recipe's sum during the copy and refuses a mismatch (`source_checksum`). For a git source, root
   records the bundle's sha256, the commit and the tree. A failed download or clone, a missing ref,
   or a file over its cap refuses (`build_failed`, `fetch_failed`, `git_fetch_failed` or
   `source_too_large`). The URL and the tool's exit status go in Details. Root computes hashes; it
   never unpacks a source or reads a git object.

   Submodules are never fetched. A recipe that needs one lists it as its own pinned git source,
   which is the Arch packaging practice.
4. **Cut (B7, MUST h).** pasta stopped; only `lo` checked in the fetch namespace; the namespace
   destroyed. From here, nothing in the transaction can reach a source host except a ticked
   `Build(n)` in its own fresh namespace.
5. **Evaluate (B8).** `Evaluate(n)` runs `makepkg --printsrcinfo` on the reviewed bytes, offline
   (`lo` only, checked) and in a user namespace. This is the first time recipe code runs: after
   the review, after the cut, and inside the sandbox. The checker parses its output as in step 1.
   Root refuses the node if its sources (entries, order, file names, URLs, fragments, sums,
   `validpgpkeys`) differ from those of step 1 in any way (`sources_mismatch`; Details show both
   lists and say that the recipe's `.SRCINFO` is out of date). Dependencies and pkgnames are taken
   from this evaluation, since that is what makepkg will use. Differences from `.SRCINFO` go to the
   `build_plan` click, and dependencies to 9.6.
6. **The `build_plan` (B10)** shows each source's URL, file name, sum or pin and size, and each git
   source's remote, ref, commit and tree hash (MUST a). The person confirms it (9.2), before any
   phase B code. "The reviewed commit" is this confirmed commit, or, with `commit=`, the recipe's
   own commit, which the person read in the recipe and which the fetch checked.

**Why the sources are fetched first, from `.SRCINFO`.** The rule is that no recipe code
runs while a namespace has network, `pkgver()` included. Evaluating the recipe to learn its sources
is itself recipe code, so the source list has to come from data. `.SRCINFO` is that data, and the
person reviewed it. Requiring the evaluation to declare exactly the same sources keeps makepkg and
the fetch in agreement: a recipe whose top-level code computes other sources fails with
`sources_mismatch` and never gets them. The cost is that a recipe with an out-of-date `.SRCINFO` is
refused until its maintainer regenerates it. Tarballs move from the app into `Fetch` for the same
reason as git (MUST b): one fetch path, in the sandbox, behind the same table, with no source
download on the host network.

**makepkg never downloads (MUST i), and why this way.** makepkg has no "do not download" option.
Its download step goes over each source:

- a file of the recipe is used from the recipe;
- a remote file already present in `SRCDEST` is used as is (makepkg logs "Found");
- a VCS source whose folder is present in `SRCDEST` is updated only without `--holdver`.

So the store fills `SRCDEST` before makepkg starts: copies of root's checked tarballs, and the
pinned git mirrors (below). It always passes `--holdver`. makepkg's download step then has nothing to do,
while extraction, the checksum check, `prepare()`, `pkgver()`, `build()` and `package()` stay
makepkg's own. As defense in depth, `DLAGENTS` points every protocol at `/usr/bin/false` (MUST i),
the stage program checks every declared source is present before makepkg starts, and an unticked
build has no network anyway.

`SRCDEST` stays writable: makepkg refuses to start (exit 11) unless it can write there. So MUST i
does not rest on a read-only `SRCDEST` but on `Build` having no network (unticked), `DLAGENTS`, the
presence check before makepkg, and each source immutable for the build account: a tarball is
root's 0644 file in a sticky folder, a mirror a read-only bind. `SRCDEST` is in the container's
tmpfs, never a host path. A tarball is copied, not hard-linked (`/hyprnux/src` is another mount),
so the copies count against `/build`'s tmpfs, and so against `MemoryMax`.

The alternatives are wrong:

- `--noextract` skips extraction and `prepare()` together. The store would have to rebuild
  makepkg's `srcdir` itself (bsdtar, `git clone -s`, the fragment's checkout) for every source type,
  and `prepare()` would never run;
- `--skipchecksums` and `--skipinteg` do not stop any download. They only drop makepkg's second
  sum check, a defense the store keeps;
- `--verifysource` in a networked container downloads by running makepkg, so it sources the
  recipe with network up, which is what security forbids.

**The pinned git source in `Build(n)` (MUST a).** Before the remounts, the stage program, as
`aurbuild`:

1. checks the bundle's sha256 against `plan.json`;
2. runs `git init --bare /build/srcdest/<dir>`;
3. runs `git fetch /hyprnux/src/bundle-<i> refs/hyprnux/fetched:refs/heads/<branch>
   'refs/tags/*:refs/tags/*'` with `transfer.fsckObjects`, where `<branch>` is the fragment's
   branch or `main`. This is a local file: the git config already refuses network transports, and
   the namespace has none;
4. points `HEAD` at `<branch>` and sets `remote.origin.url` to the URL;
5. as container root, copies each tarball source from `/hyprnux/src/` into
   `/build/srcdest` (root 0644), checking its sha256 on the way.

Container root then makes `/build/srcdest` its own `nosuid,nodev,noexec` mount and binds each
mirror read-only on itself. Then the check, again as `aurbuild`:

- the mirror's refs are exactly `HEAD`, `refs/heads/<branch>` and tags whose commits are
  ancestors of the pin;
- the ref makepkg will check out (`HEAD` with no fragment, `refs/heads/<b>`, `refs/tags/<t>`, or
  the commit) resolves to the pinned commit;
- `<commit>^{tree}` is the pinned tree.

Any difference: `build_failed`, `git_pin_mismatch`, before makepkg starts. makepkg then finds the
mirror present and, with `--holdver`, runs no fetch: it clones it with `git clone -s` into its
`srcdir` and checks out the same ref.

**Why this restores the bounded-source property.** A tarball source is bounded because the
reviewed recipe fixes a cryptographic sum, and the build can only use bytes that match it. A
`-git` source with `SKIP` follows a moving ref, so what is built is whatever the remote serves at
build time. The pin closes that gap:

- the commit id is a hash over the commit object, which names the tree hash, which hashes every
  file and folder below it (a Merkle tree);
- git recomputes every object id on receipt (`fsckObjects`), and the build mirror is made from
  those objects, holds only refs that resolve to that commit or its ancestors, and is read-only;
- makepkg cannot fetch, and the commit and tree are checked before any phase B code.

So the git input of the build is exactly the content named by the hashes the person saw, the same
property a sum gives a tarball. Two differences remain:

- the pin is set when the store fetches, not by the recipe's author (except with `commit=`): it
  binds what was shown, and nobody reviews upstream code (the same as for tarballs);
- most repositories hash with SHA-1. git uses SHA-1 with collision detection (sha1dc), which
  refuses the known collision attacks, and no second-preimage attack is known. A SHA-256
  repository gives SHA-256 ids.

**`pkgver()` is recipe code.** makepkg runs it in `Build(n)`, after `prepare()` and before
`build()`, so it falls under phase B's network rule: none unless ticked (MUST h). `--printsrcinfo`
does not run it. A `-git` package's real version is therefore known only from the built package
(`built`); `build_plan` shows the recipe's own `pkgver` and the commit.

### 9.5 Network

**Three kinds of namespace, never shared.**

| Namespace | Who joins it | Network | Lifetime |
|---|---|---|---|
| private (`--private-network`) | every `Signed` step, `Evaluate(n)`, an unticked `Build(n)` | `lo` only, never anything else (checked by the stage program in recipe-code steps) | the container's |
| fetch (`/run/hyprnux-store/<id>/fetch.netns`) | `Fetch(n)` only | pasta, egress table | from B6 until the cut at B7 |
| opt-in (`/run/hyprnux-store/<id>/optin-<n>.netns`) | the ticked `Build(n)` only | pasta, egress table | made after `Prep(n)`, destroyed after `Build(n)`'s scope ends |

A private namespace has its own abstract Unix sockets, so the host's are out of reach too. No
recipe code ever runs in the fetch namespace, and no two nodes share an opt-in namespace.

**The cut (B7, MUST h).** After the last `Fetch` scope has ended and its cgroup is gone:

1. Root sends `SIGTERM` to pasta through its pidfd and waits for it to exit (`SIGKILL` after
   10 s). Its tap device goes away with it.
2. A helper thread joined to the fetch namespace (`setns`) dumps its links (`RTM_GETLINK`) and
   addresses: there must be exactly one link, `lo`. It also dumps the routes: there must be none
   except loopback.
3. Root unmounts and removes the holder file and records the namespace's cookie
   (`SO_NETNS_COOKIE`, given once and never again; never its inode, which the next namespace made
   can get once this one is gone). Every later `plan.json` carries that cookie, and the stage
   program refuses to run if its own namespace has it.
4. Any failure stops the transaction (`build_check`, `network_cut`) before any recipe code. The
   cut is not skipped when no node declared a remote source: then no fetch namespace was made, and
   B7 checks that the holder file does not exist.

**The opt-in, for phase B, per package and per build.**

Not offered in this version: the review draws no checkbox and the helper refuses `network:true`
(9.2, rule 2) until `sources.aur.buildNetwork` is a key of the Store's lock schema. Every package
builds without the network. What follows is the opt-in as it will come back.

- One checkbox per node on the review, off, never remembered, never a setting, never ticked by the
  store. After a failed offline build, the app may offer "Build again with network". That button
  only opens the same review with the box still off.
- **One uniform warning** for every ticked package, whatever its sources or tools (decided
  for v2). The app shows it verbatim before the Build click:
  - « ce paquet se construit avec accès réseau ; son script peut récupérer du code non relu, le
    contenu du paquet n'est donc pas borné par les sources affichées »
  - and, as its own emphasized line: « le contenu n'est pas borné par les sources affichées ».
  - When the node has `fetchers` (MUST d), it adds: « ces builds tirent des dépendances non
    relues, le contenu n'est pas borné par les sources affichées ». That line comes in addition,
    never in place of the warning.

  The control for a networked build is the per-package opt-in, this warning, the user-namespace
  sandbox and the install review. There is no `git_offline_only` rule.
- `network:true` travels in the request and in the hashed `build_plan`, is recorded in
  `build.json`, and marks the history entry and the installed app's provenance "built with
  network" (« construit avec accès réseau »).
- **What it covers, accepted by security: all of phase B**, so `prepare()`, `pkgver()`, `build()`
  and `package()`, and nothing in phase A. makepkg runs them in one process, and a network
  namespace is attached for a container's whole life. Arch's guidelines also put `cargo fetch` and
  `go mod download` in `prepare()`. `--printsrcinfo` stays offline, and source fetching stays in
  `Fetch`, with no recipe code.

**Making a fetch or opt-in namespace** (same steps for both; `<ns>` is `fetch` or `optin-<n>`):

1. **Holder.** Root starts `/usr/bin/unshare --user --net -- /usr/bin/cat` as `hyprnux-aurnet`
   (its uid and gid, no group), so the user namespace is made first and owns the network
   namespace. Once `cat` echoes a line, root writes the child's `/proc/<pid>/setgroups` (`deny`),
   `uid_map` and `gid_map` (`0 <aurnet id> 1` each) and reads each back, then bind-mounts its
   `/proc/<pid>/ns/user` onto `/run/hyprnux-store/<id>/<ns>.userns` and its `/proc/<pid>/ns/net`
   onto `/run/hyprnux-store/<id>/<ns>.netns` (empty root 0600 files), closes the child's stdin
   and waits for it to end 0 (5 s). Root then opens both holders and checks them with the
   namespace ioctls: each is an nsfs file of the right type, the user namespace's owner
   (`NS_GET_OWNER_UID`) is `hyprnux-aurnet` and its parent the host's, the network namespace's
   owner (`NS_GET_USERNS`) is exactly that user namespace, and neither is root's own. Any
   failure removes both holders and refuses (`network_setup`).

   Root keeps `CAP_NET_ADMIN` over the namespace (it is an ancestor's owner), so it loads and
   checks the rules. Container root, in its own user namespace, has none over it and cannot change
   its rules, routes or addresses, even before `--drop-capability`; nor can `hyprnux-aurbuild`,
   which does not own it. An opt-in namespace is always new: its cookie must differ from the
   fetch namespace's and from any earlier opt-in namespace's, or root refuses (`network_setup`).
2. **Rules.** A helper thread joined to it (`setns`) brings up `lo`, and runs `/usr/bin/nft -f -` with the
   fixed ruleset below plus the host's networks, read by root over rtnetlink and typed as IP
   prefixes: each address and its on-link prefix (its real length, host bits cleared), and the
   destination of each route of link scope or without a gateway. pasta copies the host's
   addresses with their prefixes, so without these the namespace would reach every device on the
   host's links (a global IPv6 /64, a public IPv4 LAN). A default route is never one, and an
   address `/0` adds itself alone. A network around a frozen block keeps only its parts outside
   it. Root then runs `nft -j list table inet hyprnux_aurbuild` there and compares it to what
   it loaded. Any difference, or no nftables, refuses (`build_check`, `network_setup`). Before
   each `Fetch(n)`, root reads the host's networks again; when they changed, it replaces the
   table in one `nft -f -` transaction (`delete table` then the table) and compares it again.
3. **Link.** `/usr/bin/pasta --userns /run/hyprnux-store/<id>/<ns>.userns --netns
   /run/hyprnux-store/<id>/<ns>.netns --runas hyprnux-aurnet --config-net --no-map-gw -t none
   -u none -T none -U none --quiet --foreground` (no `--dns-forward`). Its option names are
   frozen by a test against Arch's `passt` version, including the newer `--map-host-loopback none`
   spelling where it replaces `--no-map-gw`. pasta drops to `hyprnux-aurnet` and joins the user
   namespace that account owns, then the network namespace, so it holds `CAP_NET_ADMIN` there to
   make its tap device, routes and addresses. A live pasta is the only process running as that
   account, and it has no child.

   **Ready.** pasta sets its link up after it starts, so root waits for it before anything uses
   the namespace: it listens for rtnetlink link, address and route events in the namespace, and
   dumps the links, addresses and routes on each, until one link other than `lo` is up with an
   address that is neither loopback nor link-local and a unicast default route out through it, in
   the same family. The wait polls pasta's pidfd too and is bounded (5 s). pasta ending first, or
   the time running out, refuses (`network_setup`); so does pasta found gone once its link is up.
   Before each `Fetch(n)`, root checks again that pasta is alive.
4. **DNS.** `/run/hyprnux-store/<id>/resolv.conf` (root 0644) names fixed public resolvers, Quad9
   `9.9.9.9`, `149.112.112.112`, `2620:fe::fe` and `2620:fe::9`. It is bound read-only on
   `/etc/resolv.conf` in `Fetch` and a ticked `Build`. Port 53 is allowed to those addresses only.
   - Root writes it as the last step of making the fetch or an opt-in namespace
     (`O_CREAT|O_EXCL|O_NOFOLLOW|O_CLOEXEC`, exactly that text). One already there is kept only
     when it is root's regular 0644 file with the same bytes; anything else refuses
     (`network_setup`), and it is never written again. The namespace's proof carries the path it
     wrote, the only one the argv binds.
   - The host's resolver is out of reach. `127.0.0.53` is the namespace's own loopback;
     `/run/systemd/resolve` and the host's D-Bus are not bound; abstract sockets are per
     namespace; and pasta does not forward DNS.
   - `build_plan` lists the resolvers, so a person on a network that blocks public DNS sees why a
     fetch fails (`fetch_failed` or `git_fetch_failed`, with the resolver error in Details).
   - Which public resolver to use is a product choice. Any fixed one works the same way.

**The table** (frozen text; the address sets follow `docs/architecture.md` section 2a, Network):

```text
table inet hyprnux_aurbuild {
  set blocked4 { type ipv4_addr; flags interval; elements = { 0.0.0.0/8, 10.0.0.0/8,
      100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.0.0.0/24, 192.0.2.0/24,
      192.168.0.0/16, 198.18.0.0/15, 198.51.100.0/24, 203.0.113.0/24, 224.0.0.0/4, 240.0.0.0/4,
      <host IPv4 networks> } }
  set blocked6 { type ipv6_addr; flags interval; elements = { ::/127, ::ffff:0:0/96,
      64:ff9b::/96, 64:ff9b:1::/48, 100::/64, 2001:db8::/32, 2002::/16, fc00::/7, fe80::/10,
      ff00::/8, <host IPv6 networks> } }
  set dns4 { type ipv4_addr; elements = { 9.9.9.9, 149.112.112.112 } }
  set dns6 { type ipv6_addr; elements = { 2620:fe::fe, 2620:fe::9 } }
  chain output { type filter hook output priority filter; policy drop;
    oif "lo" accept
    ct state established,related accept
    icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-solicit } accept
    ip daddr @dns4 meta l4proto { tcp, udp } th dport 53 accept
    ip6 daddr @dns6 meta l4proto { tcp, udp } th dport 53 accept
    ip daddr @blocked4 drop
    ip6 daddr @blocked6 drop
    tcp dport { 80, 443 } ct state new accept
  }
  chain input { type filter hook input priority filter; policy drop;
    iif "lo" accept
    ct state established,related accept
    icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-advert } accept
  }
}
```

So only new TCP connections to ports 80 and 443 of public addresses and DNS to the fixed resolvers
leave the namespace. That rules out other UDP (no QUIC; clients fall back to TCP) and any port to
LAN, link-local, loopback, multicast, mapped or host addresses, or the host's own networks. A
route to a public prefix through a gateway (a company VPN that routes public space, say) is not
on-link: those addresses stay reachable on 80 and 443, like the Internet. `Fetch` uses only 443
and DNS: curl's `--proto =https --proto-redir =https` and git's settings hold it to https
(MUST c). No namespace outlives the transaction. B13 stops any pasta still running and unmounts
and removes any holder file.

**When a build fails offline** with a network sign in its output ("Could not resolve host",
"Temporary failure in name resolution", "Network is unreachable", "getaddrinfo", "dial tcp"), the
result is `build_failed` with `network_suspected`:

- The helper reads each line an unticked `Build(n)` relays, matching the signs without regard to
  ASCII case. When that step then fails as a step fails (`step_failed`), the reason becomes
  `network_suspected`; the step and the node stay, and the detail's text is the matching lines
  (the first 4, each at most 512 bytes, control characters made spaces, joined by ` | `). A
  timeout, a cancel or any other end stays what it was, and a ticked `Build(n)` is never judged.
- Basic: "This app needs the internet while it builds. Nothing was installed." (« Cette app a besoin
  d'Internet pendant sa construction. Rien n'a été installé. »)
- Details: the matching lines, the step, "network: off".

Nothing retries by itself.

### 9.6 Dependencies

- **Repository dependencies** go into a `Prep` tree only, never onto the computer.
  1. At B9, root takes each node's `depends` and `makedepends` from the checker's typed answer
     (`checkdepends` are not needed with `--nocheck`). It re-parses each as a `PackageName` with
     an optional version.
  2. It splits them: a name that a node of the request provides (its evaluated `pkgname` or
     `provides`) is an AUR edge; any other is a repository dependency.
  3. It plans them against a database folder whose `local` is the base tree's
     (`/run/hyprnux-store/<id>/basedb/`, made like `db/`, a new `HelperFolder`):

  | Stage | Options, exactly | Operands |
  |---|---|---|
  | deps plan | `--dbpath <BaseRunDb> --cachedir <HelperCacheDir> --logfile /dev/null -Sp --needed --print-format '%r/%n %v %s'` | 1 to 256 `PackageName` |
  | deps download | `--dbpath <BaseRunDb> --cachedir <HelperCacheDir> -Sw --needed --noconfirm --ask 64` | as the plan |

  A name pacman cannot find refuses (`unreviewed_dependency`: neither in the repositories nor
  reviewed). Each plan line comes from a repository of `pacman-conf --repo-list`, and the total is
  at most 4 GiB. The files land in the run folder's `cache/`, which `Prep(n)` binds read-only as
  its package cache. These are signed packages, installed by root without a user namespace and
  without recipe code; that is the "root parses only signed content" side of 9.7.
- **AUR dependencies**: depth 2 at most, 8 nodes at most. Root computes the depth again on the
  evaluated edges, not on the request's claim. An edge that leads deeper than 2, or to a base that
  is not a node of the request, refuses before any build (`too_deep`, `unreviewed_dependency`):
  never cut, never extended. Basic: "This app depends on too many other community apps. Nothing was
  installed." (« Cette app dépend de trop d'autres apps. Rien n'a été installé. ») Details: the chain of bases.
- **Every AUR dependency is reviewed like the app**: same screen, same pinning, same source rules,
  its own network checkbox.
- Nodes build deepest first. `Build(n)` installs only the files of its own AUR dependencies from
  the read-only output folder, as container root in its user namespace (9.3). A dependency's
  package and scriptlets therefore never run outside a user namespace before the person's install.

### 9.7 Installing the result: `install_aur`, and what root parses

**The boundary: host root parses only signed content.**

```text
                        signed official (Arch keyring)          │ untrusted (recipe, upstream, git remote, AUR-built)
host root (no userns)   base stages, Init, Prep, deps -Sw,       │ hash, copy by descriptor, size caps, name grammar,
                        built deps -Sw, sync databases           │ hex ids; typed JSON from the checker (re-validated)
                                                                 │ ── ONE parse: the commit's pacman -U <BuiltFile> ──
container root (userns) —                                        │ pacman -U of AUR deps and their scriptlets (Build)
aurbuild (userns)       —                                        │ Fetch: curl, git (no recipe code); Evaluate, Build:
                                                                 │ makepkg and recipe code, git unbundle (network cut)
hyprnux-aurbuild (host) —                                        │ checker: srcinfo, package, pacman -Up plan
```

| Untrusted input | Made by | Parsed by | What host root does with it |
|---|---|---|---|
| recipe bytes | the AUR, through the app | makepkg as `aurbuild` (userns); the app for display | hashes and writes; never parses |
| `.SRCINFO` | the AUR maintainer, reviewed | the checker (`srcinfo`) | copies at most 256 KiB opaque; reads the checker's typed JSON |
| tarball sources | upstream, downloaded by curl as `aurbuild` in `Fetch` (userns, fetch namespace) | makepkg as `aurbuild` (userns) | copies opaque bytes, computing the recipe's sum; never unpacks |
| git objects | the remote | git as `aurbuild` (userns), in `Fetch` and `Build` | copies the bundle as opaque bytes; reads `commit` and `tree` as at most 64 hex bytes |
| `--printsrcinfo` output | recipe code (userns) | the checker (`srcinfo`) | copies at most 256 KiB opaque; reads the checker's typed JSON |
| the built package | recipe code (userns) | the checker (`package`, `plan`); pacman in a dependent `Build` (userns); **the commit's `pacman -U`** | copies by descriptor with a hash; hands it to the checker on stdin or a read-only bind; names it in the commit argv |
| checker JSON | the checker (may be fed hostile bytes) | root: `serde_json`, `deny_unknown_fields`, 256 KiB cap, every value re-validated as its newtype | uses it for display, early refusals and typed `PackageName`s; never as the last word on safety |
| `-Up` plan lines | pacman as `hyprnux-aurbuild` | root: the guard's existing typed line parser | hashes them into `outcome`; the commit guard holds the real `-U` to them |
| console output | the container | nobody: relayed | strips controls, cuts lines, relays |
| export folder metadata | container root (userns) | root: `fstat` and file names only | checks owner R, type, `nlink`, size and the name grammar |

**The checker**, `hyprnux-store-aurbuild-check`, is built from the helper's source with its own
copy of the pure-Rust tar and zstd readers (the keyring's caps: 64 MiB unpacked metadata,
entry-count and per-entry caps). It runs as:

```text
/usr/bin/systemd-run --pipe --wait --collect --quiet --service-type=exec
    --unit=hyprnux-store-check-<id>-<k>
    -p User=hyprnux-aurbuild -p Group=hyprnux-aurbuild -p NoNewPrivileges=yes
    -p CapabilityBoundingSet= -p PrivateNetwork=yes -p RestrictAddressFamilies=
    -p PrivateTmp=yes -p PrivateDevices=yes -p PrivateIPC=yes -p PrivateUsers=yes
    -p ProtectSystem=strict -p ProtectHome=yes -p ProtectProc=invisible -p ProcSubset=pid
    -p ProtectKernelTunables=yes -p ProtectKernelModules=yes -p ProtectKernelLogs=yes
    -p ProtectControlGroups=yes -p ProtectClock=yes -p ProtectHostname=yes
    -p RestrictNamespaces=yes -p LockPersonality=yes -p MemoryDenyWriteExecute=yes
    -p RestrictRealtime=yes -p RestrictSUIDSGID=yes -p SystemCallArchitectures=native
    -p SystemCallFilter=@system-service -p MemoryMax=1G -p TasksMax=16 -p RuntimeMaxSec=120
    -p TemporaryFileSystem=/var/cache/hyprnux-store:ro -p TemporaryFileSystem=/run/hyprnux-store:ro
    [plan: -p BindReadOnlyPaths=/run/hyprnux-store/<id>/db:/hyprnux/db
           -p BindReadOnlyPaths=/var/cache/hyprnux-store/built/<id>:/hyprnux/built]
  /usr/lib/hyprnux-store/hyprnux-store-aurbuild-check srcinfo|package|plan
```

- `RestrictAddressFamilies=` is empty on purpose. systemd.exec(5)'s "an empty value resets the
  list" is the unit-file parser's: over `systemd-run -p` (D-Bus) an empty value is an empty
  allow-list, which denies every family, and `none` is refused (`EINVAL`), so no unit would
  start; a unit file would have to say `none`. Re-verified on systemd 261.3: `AF_UNIX`,
  `AF_INET`, `AF_INET6`, `AF_NETLINK`, `AF_PACKET`, `AF_VSOCK` and `AF_ALG` all fail with errno
  97 (`EAFNOSUPPORT`). An explicit list such as `AF_UNIX` would allow that family. The checker's
  own socket check, below, is the floor should the two parsers diverge.
- Before it reads its mode or any input, the checker tries a socket of each of `AF_UNIX`,
  `AF_INET`, `AF_INET6` and `AF_NETLINK`. Each must fail with `EAFNOSUPPORT`, what
  `RestrictAddressFamilies=` answers. If one opens (it is closed at once), or fails with any
  other error (`EMFILE`, `ENOMEM`, `EPERM`…), its sandbox is not proven: it exits 7 and reads
  nothing, and root refuses (`build_check`, `checker_sandbox`),
  never going on without it. pacman (`plan`) never exits 7. A debug build's sandbox
  (`HYPRNUX_STORE_ROOT`) has no unit around it and skips the check, as it skips the groups
  check; a release build always runs both.
- The mode is one fixed word. In `srcinfo` and `package` mode, root streams the opaque file on
  stdin.
- `srcinfo`: the typed fields of 9.4 and 9.6, the source list with its classification,
  `fetchers`, and each package's `install` file (its own, else the base's).
- `package`: `pkgname`, `pkgbase`, `pkgver`, `arch`, `depends`, `provides`, `conflicts`,
  `replaces`, whether there is an `.INSTALL` and its sha256, and the summary flags: setuid and
  setgid entries, files outside `/usr`, systemd units, pacman hooks, and the entry count. An
  `.INSTALL` that is not text (not UTF-8, or a NUL) refuses. The tar is read raw, so that each
  entry has the name libarchive (pacman's reader) gives it: POSIX ustar headers only, sizes and
  modes in plain octal, a path made of the `prefix`, a `/` unless the prefix ends with one, and
  the name, or the `path` of the pax header just before it. A pax header holds whole records,
  each key once, and only `path`, `linkpath`, `hdrcharset=BINARY` (first), `mtime`, `atime`,
  `ctime` and `user.` extended attributes: what bsdtar writes for makepkg. A GNU long name or
  long link, a pax global header, any other pax key (`size`, owners, sparse, a file capability),
  a pax header not followed by one entry, and a folder or link that carries data refuse.
- `plan`: runs `/usr/bin/pacman --dbpath /hyprnux/db --logfile /dev/null -Up --print-format
  '%r/%n %v' -- /hyprnux/built/<file>…`. pacman's print mode takes no lock and does not need root.
- At most 256 KiB of JSON comes back on stdout. A non-zero exit, a timeout or bad JSON refuses
  (`build_check`, `checker`; exit 7, `checker_sandbox`).
- A run that ended without an answer gets one closed line on the helper's stderr (the journal),
  from its exit alone: with `--wait`, systemd-run ends with the unit's own code, 255 for a unit
  killed by a signal, and 1 for its own failures (the unit refused or never started, its time
  ran out). The checker never ends 1 or 255 (its codes are 2 to 7), and systemd's own codes for a
  unit it could not set up are 200 and above. So 1 reads "systemd-run refused the unit (rc 1)",
  2 to 7 "the checker ended with code N", 255 "the checker was killed by a signal (rc 255)",
  any other "the unit ended with rc N", and a systemd-run killed itself "systemd-run killed by
  signal N".
- That run's stderr (up to 64 KiB captured) goes to one file and nowhere else: never the
  journal, the wire, a reply or the app. `/var/lib/hyprnux-store/aurbuild/checker-last.stderr`,
  root 0600, is replaced by each such run and survives the transaction. The folder is reached
  by descriptor, never through a link, each level root's with no group or other write bit, the
  folder itself exactly 0700; the file is written under a new temporary name (`O_CREAT | O_EXCL
  | O_NOFOLLOW | O_CLOEXEC`, 0600) and renamed over the name, which replaces a link there
  without following it; the existing file is never opened, and the temporary one is removed on
  any failure. Before it, each regular file of the folder named exactly as a temporary one
  (`.checker-last.stderr.<32 lowercase hex>.tmp`, what a killed helper leaves) and last written
  an hour ago or more is removed, read with `fstatat` and no link followed; a link of that name
  stays. The age is there because two writes can overlap: builds hold the build lock,
  `install_aur` does not. It holds a closed header (the build's id, the node or the install's file, the
  unit, the mode, the closed line above, the time), then the stderr: invalid UTF-8 replaced,
  every control character but `\n` and `\t` dropped, and every format character (Unicode 16's
  category Cf, Settings' 21 ranges: bidi overrides and isolates, zero-width ones, tags), all of it at most 64 KiB, a cut one ending
  with `[cut]`. That stderr is untrusted (the checker may have read hostile bytes): nothing reads,
  parses or shows the file back; it is for a person reading it as root. A folder that cannot be
  trusted, or any failure, writes nothing, and the refusal is the same either way.
- If the checker is ever subverted by a hostile package, it can lie only about advisory checks.
  The removal, replacement and conflict decisions come from pacman's own resolution at the
  commit, under the guard.

**Root's own checks on a built package**, from the checker's answer:

- `pkgname` is one of the node's evaluated pkgnames (a `-debug` package is dropped, never
  installed), `pkgbase` is the node's base, `arch` is `x86_64` or `any`;
- no `pkgname`, `provides`, `conflicts` or `replaces` names a protected package (`protected`,
  exit 5);
- the `.INSTALL` sha256, if there is one, equals the sha256 of the reviewed recipe file the
  `.SRCINFO`'s `install` names for that package, which `build.json` records per package, and of
  no other file (`install_script_unreviewed` otherwise);
- the summary that `built` carries and the install binds.

**The install request**, on the `install-aur` entry point:

```text
app → helper  {"t":"request","verb":"install_aur","scope":"system",
               "built":{"build":"<TransactionId>","files":[{"name":"<PackageFileName>","sha256":"…"}]},
               "assumed":{"sources.pacman.enabled":true,"sources.aur.enabled":true}}
```

**Lifecycle**:

1. The checks of section 4 for this family: scope `system`; 1 to 8 files, no file twice; the
   locks on `assumed`. Then the checker's account (9.3: `/etc/passwd` and `/etc/group` read by
   descriptor, at most 1 MiB each), else `unsafe_install` / `build_account`.
2. `pacman-conf LocalFileSigLevel` must not say `Required`, else `build_check` /
   `local_signature_required`.
3. The section 4 download step and root plan with no target. A non-empty plan refuses
   (`system_outdated`).
4. Root opens `/var/cache/hyprnux-store/built/<id>/` by the descriptor chain, and each file with
   `O_NOFOLLOW | O_NONBLOCK`. Each must be a regular root file, 0644, `nlink` 1, at most 2 GiB
   (4 GiB in all), with the request's sha256 (computed, not parsed). `build.json`'s uid must be
   the asking `PKEXEC_UID` (`other_user`), and the folder at most 24 hours old (`expired`).
5. The checker's `package` mode runs again on these bytes, with root's checks above.
6. The checker's `plan` mode gives the plan lines. The protected verdict runs on them: the four
   removal routes as today, plus the `.PKGINFO` routes from the checker. A conflict question in
   print mode refuses (`question`).
7. The **built deps download** stage, `--dbpath <HelperDbPath> -Sw --needed --noconfirm --ask 64`
   on the plan's `repo/name` lines, fetches signed repository packages.
8. `outcome`: plan lines from a file carry `"source":"built"` and their summary, so the confirm
   hash binds them. The auto-confirm of section 6 applies only when the summary equals the one
   shown after the build. Anything new against the last install of the same package needs one
   more click.
9. `confirm`, then the commit of section 7. `PlanFile` gains a third kind, the built install. The
   runner rebuilds the argv `/usr/bin/pacman --noprogressbar -U -- <BuiltFile>…` with the builder,
   and the guard says yes only when `Packages (N)` equals the hashed plan; it says no to every
   conflict and replacement question.
10. The output folder is removed after the result. A refusal before the commit keeps it until it
    expires.

New in `argv/guard.rs`: the operand kind `BuiltFile`, exactly
`/var/cache/hyprnux-store/built/<id>/<PackageFileName>` for the argv's own id; the stages built
deps download and built install (`--noprogressbar -U`, root); and the checker's `plan` argv, which
is not a root stage but is frozen by the same kind of test. All files of one `-U` install as
explicit, AUR dependencies included (9.9).

**`pacman -U` is the one root parse: the residual risk and what bounds it.** The commit's pacman
reads the archive as root: tar, zstd, `.PKGINFO`, `.MTREE`, `.INSTALL`, then extraction and the
scriptlet. A flaw in libalpm or libarchive reachable from a hostile archive would run as root.
This is unavoidable, since installing the package is the point. It is bounded by:

- the mandatory review and a second, separate prompt (`install-aur`, `auth_admin_keep`: kept
  for a few minutes after the first password; only after a click on the summary);
- a signature-free local install: no signing key is made on the computer (a local key would let
  anything that reaches it sign packages pacman trusts), and pacman applies the editions'
  `LocalFileSigLevel = Optional` to a file the person chose;
- the protected-list check on pacman's resolved plan, and the commit guard on the real `-U`;
- size caps: 2 GiB per file, 4 GiB in all, at most 8 files;
- the archive already parsed without root: by the checker, and by pacman in a dependent `Build`.
  A crash there refuses before root sees the file.

### 9.8 Threat model

| Threat | Mitigation | Residual risk |
|---|---|---|
| Malicious `PKGBUILD` (top-level code, `prepare`/`pkgver`/`build`/`package`) | read in full before any execution; first execution after the review and after the network cut, offline, in a user namespace as `aurbuild` (no capability, `no_new_privs`, the stage's seccomp filter); inputs limited to reviewed bytes, checked sums and pinned git objects | `package()` can put anything in the package, which installs as root. Only the review, the label and the summary stand against that: an isolated build is not a safe package |
| Malicious `.install` | its sha256 must be a reviewed file's; the summary flags it | a reviewed script that is malicious and not noticed runs as root |
| Malicious upstream tarball | a sha256 fixed in the reviewed recipe, or root's sha256 pin of the bytes fetched, confirmed per source; fetched by curl as `aurbuild` in `Fetch` (https only on every hop, the egress table on every address); checked by root and again by makepkg | a release that was malicious when its sums were written, or, for a pinned download, the bytes served at fetch time; a curl flaw lands on R+1000 in a tree with no recipe code |
| Network leak into recipe code (unticked) | sources from `.SRCINFO`, fetched before any recipe code; the cut (pasta stopped, only `lo` checked, namespace destroyed); recipe-code steps on `--private-network`, `lo` only checked by the stage program; the fetch namespace's cookie refused; makepkg kept from downloading (MUST i) | none known; VM proof 14 tries it from the top level, `pkgver()` and `prepare()` |
| Recipe computes other sources than `.SRCINFO` declares | the evaluation must declare exactly the fetched sources (`sources_mismatch`) | a stale `.SRCINFO` blocks an honest recipe until regenerated |
| Malicious or moving git remote | https only; fetched by unprivileged git in a user namespace in the fetch namespace; `fsckObjects`; commit and tree shown and confirmed; read-only mirror of the pin only; checked before phase B; `--holdver` | the pinned commit itself is malicious; nobody reviews upstream code; SHA-1 ids for most repositories (sha1dc) |
| Network opt-in abused (code pulled at build time, abuse traffic, LAN probing) | off by default, per package and per build, verbatim warnings; namespace owned by the host user namespace; egress table: TCP 80/443 to public addresses, DNS to fixed resolvers; LAN, link-local, loopback, multicast, mapped and host addresses and the host's on-link networks dropped; no host credential, socket or resolver in the container | what the recipe fetches is unbounded (that is the warning); traffic leaves from the person's IP; a network the host joins during one `Fetch` or `Build` (the table is read when each namespace is made and before each `Fetch`) is not in the table until then; a public prefix routed through a gateway (a company VPN) stays reachable on 80/443, like the Internet |
| Pin bypass from recipe code with the opt-in | read-only mirror; `/etc/gitconfig` refuses network transports; pin checked before makepkg | recipe code can still fetch other code by its own means; disclosed by the uniform warning, accepted by security (no `git_offline_only`) |
| Container root after AUR dependencies' scriptlets | user namespace (R is an unmapped uid on the host); no `CAP_NET_ADMIN` over the namespace; processes killed and `/proc` checked before the remount; root reads only names, metadata and opaque bytes from the tree | a kernel flaw reachable from a user namespace. That surface is wider than v1's, but container root is no longer host root |
| nspawn escape as `aurbuild` | user namespace, no capability, `no_new_privs`, nspawn's filter plus 8 groups plus the stage's filter (no `unshare`, `mount`, `bpf`, `io_uring`, `ptrace` …), read-only `/` and mirror, no device, D-Bus, Wayland, home or `/run/user`; cgroup limits | a kernel flaw reachable from an unprivileged process; it lands on uid R+1000 |
| Hostile export (links, FIFOs, huge or swapped files) | the scope has ended first; `openat2` with `RESOLVE_BENEATH \| RESOLVE_NO_SYMLINKS \| RESOLVE_NO_XDEV`; `O_NOFOLLOW \| O_NONBLOCK`; owner R, regular, `nlink` 1, name grammar, caps; copied by root | none known |
| Hostile archive against a parser | the checker (unprivileged, no network, `ProtectSystem=strict`, 1 GiB, 120 s) and pacman in a dependent `Build` (userns) parse it first; root code cannot call the reader (compile-time) | the commit's `pacman -U` (9.7) |
| Lying checker | root re-validates its JSON; safety decisions come from pacman's commit resolution under the guard | a `provides` of a protected name passes if the checker is subverted (no removal follows from it) |
| TOCTOU between review and build | recipe held by hash; root hashes it again and binds its own copy read-only; the stage checks again; `build_plan` bound by the confirm hash; sources against reviewed sums; bundles against their sha256 | malware already running as the person can change what the app shows |
| TOCTOU between build and install | output copied by root, hashed; the install names the hash; root rereads it and checks uid and age; the checker runs again | none known |
| Package replaces or conflicts with a protected package | checker routes at build and install; protected verdict on the plan; the guard says no to any replacement not hashed and to any conflict | a reviewed list update is the only way to allow one |
| Tampered base tree | root-owned, written only by base stages (signed `ARCH` packages, guard) and `Init`; never run in a user namespace; never written by a `Contained` step (they get copies); stamp checked | a malicious signed official package |
| Runaway or disk-filling build | `TasksMax`, `RuntimeMaxSec`, `RLIMIT_CPU`, `CPUQuota`, tmpfs in the memory cgroup, read-only `/`, 20 GiB free | DEBT D1-D3, accepted by security |
| Kept grant, prompt fatigue | `auth_admin` on `build`, never kept; `install-aur` is `auth_admin_keep` (the author's decision, risk recorded by security); prompts only after a click | a kept `install-aur` grant, a few minutes, per session |

### 9.9 Not in v1

- Network for any recipe code in phase A (`--printsrcinfo`), or for `build()` alone (9.5). The
  network opt-in remembered, or as a setting. makepkg downloading anything.
- Sources other than those `.SRCINFO` declares; a recipe whose evaluation disagrees with its
  `.SRCINFO` (`sources_mismatch`).
- Non-https sources; `git://`, `git+http`, `git+ssh`, `git+file`; other VCS (`svn`, `hg`, `bzr`,
  `fossil`); a download with no sum, `SKIP` or only `md5`/`sha1`/`ck` built without its confirmed pin; git fragments
  other than `branch`, `tag` and a full `commit`; submodules fetched by the store (a submodule must
  be its own pinned source); git LFS.
- PGP-signed sources (`validpgpkeys`, `?signed`): no key fetch.
- More than 8 bases, 32 remote sources per node or 16 git sources; AUR depth above 2; recipes with
  subfolders; source files or bundles over 2 GiB, or over 4 GiB of sources per build.
- `check()` (`--nocheck` always), `checkdepends`.
- Builds on a computer that is not up to date; reuse of a build after 24 hours.
- Install reason: AUR dependencies are installed explicit (a later `-D --asdeps`).
- Automatic AUR updates; one build at a time per machine; other architectures than `x86_64`.
- A disk quota per tree (DEBT D3, accepted); deleting the base tree from the app.
- Any AUR package in `pool/` or a Hyprnux repository: never, not only in v1.

### 9.10 Tests and the VM proof

**Tests** (no test starts a real nspawn, systemd-run, makepkg, git, curl, nft, pasta or pacman;
section 8):

- requests: hostile `AurBase` and `RecipeFileName` values, size and count caps, short and long
  bytes, a wrong hash, a cycle, depth 3, nine nodes, a missing `network`, `network:true` or
  `sources.aur.buildNetwork: true` refused whatever the locks, the AUR locked off, `install_aur`
  on `install` and `built` on `install` (MUST g);
- the checker: `.SRCINFO` and `--printsrcinfo` output; each refusal of 9.4 with its Advanced
  detail; `sources_mismatch` on each field (entry, order, name, URL, fragment, sum,
  `validpgpkeys`); the git URL tables (MUST c);
  `fetchers` detection (MUST d); unknown keys; oversized input; a protected name in each route; a
  zstd bomb, a tar with links, `..` and devices; root-side re-validation of every JSON field;
- argvs: systemd-run, nspawn, nft, pasta, curl, git and checker argvs frozen byte for byte per
  step.
  Property tests: no request, recipe or URL string ever appears in a root argv; every `Contained`
  argv has `--private-users=pick`, and no `Signed` argv binds untrusted bytes (MUST e); every
  `Fetch` argv has the fetch namespace path, and no `Evaluate` or `Build` argv names it (MUSTs b
  and h); no `Fetch` argv binds the recipe; a ticked `Build` names only its own opt-in namespace. Capability and filter lists against systemd 262;
  the stage's seccomp list; the seven new root pacman stages against the allow-list, each offered
  every forbidden option; `--root` refused on every stage but the base ones;
- the base commit: started only through its namespaced start, and that start for no other stage;
  the six `/dev` nodes against the host's; a failed hook line refuses and deletes the base; a
  regular `<Base>/dev/null` refuses (a link or a FIFO does not); the mountinfo reader (escapes, a
  sibling sharing the prefix); the order of the child's hooks; the start's thread waiting for
  pacman's end, a killed helper's base commit ending by `SIGKILL`, a `SIGINT` pacman ignores
  ending in `SIGKILL` past the bound, a dropped run killed, a base commit that does not start
  refused `base_unusable` with no base left. The stand-in pacman runs through the same thread
  but in no namespace (a test is not root). Without root, a test re-runs the test binary under
  `unshare --user --map-root-user` and runs the real thread with real mount points on a scratch
  base: pacman's stand-in is PID 1 with a new `hidepid=invisible` procfs and the six nodes,
  holds no pidfd, and dies with a killed helper; nothing is left mounted. It needs unprivileged
  user namespaces and fails, never skips, without them; a package build may lack them, so a
  release run leaves it to a gate step of its own. The death check refuses a thread that
  already ended. PID 1's signal rules and the real pacman are the VM's;
- compile-time: a `trybuild` test that the AUR modules cannot call the keyring reader (MUST f);
- stage program: `uid_map` checks; the git pin checks (an extra ref, a foreign tag, a wrong
  tree, a wrong bundle hash) and the fragment-to-ref table (MUST a); the network check (an extra
  link, a default route, the fetch namespace's cookie, a wrong opt-in cookie) (MUST h); a missing
  source in `SRCDEST`, a tarball that is a link or not root's 0644 file, a `SRCDEST` that is not
  root's 1777 folder, each stopping before makepkg, and the `DLAGENTS` file (MUST i); the export rules (a link, a FIFO, a
  device, 17 files, a file over 2 GiB, a wrong suffix);
- root export reader: a link at each level, a FIFO, `nlink` 2, a wrong owner, a name outside the
  set, a tree still busy;
- install: a wrong uid, an expired folder, a wrong sha256, a file swapped for a link, an outdated
  computer, `LocalFileSigLevel = Required`, a conflict, a replacement outside the hash, a
  `Packages (N)` that differs;
- the lifecycle order (no recipe-code step before a successful cut) and the cut itself with a fake
  netlink dump (an extra link, pasta alive, a busy holder) (MUST h);
- the base: the account check after `Init` (missing, changed, doubled or shadowed entries, a link,
  a writable file) and a version 1 stamp made again;
- host tools (debug runs; a release gate step): the real `systemd-sysusers` on a scratch root adds
  exactly the account root checks (the old gid-only fragment ends 0 and adds nothing); under
  `unshare --user --mount`, the stage's own `SRCDEST` steps and mounts on a `nodev` tmpfs give
  one tmpfs mount at `SRCDEST`, `rw,nosuid,nodev,noexec`, root's, mode 1777, a regular root 0644
  tarball and a `ro` mirror mount, and the real makepkg passes its `SRCDEST` check there and fails
  it read-only;
- the network table text and its read-back comparison, the resolver file (written once before the
  proof, another one refused), every run folder path a networked argv binds there once its proof
  is, the opt-in copy (the
  uniform warning for every ticked package, plus the `fetchers` line, verbatim);
- polkit: six actions, `build` and `install-aur` at `auth_admin`, `exec.path` each, no `_keep`
  anywhere (MUST g);
- seams: `fake-systemd-run` (`--scope` and `--pipe`), `fake-systemd-nspawn`, `fake-nft` and
  `fake-pasta` take only the frozen argvs. `fake-systemd-nspawn` runs the stage program from the
  repository against a sandbox folder, with `fake-makepkg`, `fake-git` and `fake-curl` replaying
  recorded transcripts and fixture packages, bundles and files. `fake-makepkg` refuses an argv
  without `--holdver` or with `--skipchecksums`, `--skipinteg` or `--noextract` (MUST i). `fake-pkexec` gains both entry points and modes
  for each `build_check` and `build_failed` reason;
- a mutation run on every check of 9.2 to 9.7, as for the other verbs.

**The VM proof**, before the first real build on any real machine: a throwaway Arch VM
(pacman 7.1, systemd 262, the editions' `pacman.conf`), official packages from a local mirror, a
test git server, a test https file server and a test registry at an address outside the blocked
ranges, a LAN-address server, no host mounts, deleted afterwards, recorded and reviewed by security. A driver plays the
app over the real helper.

1. The first build creates the base tree: no failed hook, no host hook run, the host's `db.lck`
   and local database untouched; its commit sees its own procfs (`hidepid=invisible`, its own
   processes only) and six `/dev` nodes, no mount is left in the host's table and no regular
   `dev/null` in the base, a cancel during the commit reaches pacman, and a process its hooks
   left (a `gpg-agent`) ends with it; timing and size recorded on btrfs and on ext4, including each
   `--template` copy and chown.
2. A small test recipe (a patch, an `.install`) builds, its summary is right, it installs through
   `install-aur` after a second prompt (a third `install-aur` prompts again, MUST g), leaves with
   `remove`, and `pacman -Qkk` is clean.
3. A depth-2 chain of three test recipes builds and installs in one `-U`; a depth-3 chain is
   refused before any container starts.
4. Network: probes from an offline build all fail (DNS, a public address, the gateway, LAN,
   link-local, each host address, the host's abstract sockets and `127.0.0.53`). From a ticked
   build and from `Fetch`, the public test servers and the fixed resolvers work. The gateway, LAN,
   link-local, each host address, the host resolver, UDP other than 53, and `nft` or `ip route`
   changes from container root all fail. `ss -tnp` on the host shows only pasta (MUST b).
5. User namespace (MUST e): `uid_map` from a recipe in `Evaluate` and `Build`; ownership on the
   host (R, R+1000); container root cannot write any host bind.
6. Escape and abuse probes as `aurbuild`: writes to `/usr`, `/etc`, `/var` and a mirror in
   `/build/srcdest` (`EROFS`), a write, move or removal of a tarball there (`EPERM`) and writes to
   the export (`EACCES`); `sudo`, a setuid file, `mknod`, `mount`, `unshare`,
   `ptrace` and `kill` of the stage program; filling `/build` (killed at `MemoryMax`); a fork bomb
   (`TasksMax`); an endless loop (`RuntimeMaxSec`); a 3 GiB file (`RLIMIT_FSIZE`); a daemon left
   behind, by the build account and by an AUR dependency's scriptlet (killed before the export or
   the remount).
7. Output abuse: a link to `/etc/shadow`, a FIFO, a hard link and a 5 GiB file in `PKGDEST` or in
   the export are refused. `strace` shows the built file read by root only for the copy, then by
   the checker, then by the commit's pacman (MUST f).
8. Protected names in each `.PKGINFO` route are refused at the build, and again at the install of
   a forged output folder.
9. TOCTOU: a recipe byte changed after the review; a bundle or output file swapped as root between
   steps; another uid installing the result. Each refuses.
10. Cancel, EOF and a killed helper at each step: no scope, machine, tree, namespace file or pasta
    left; the run and work folders removed; the base intact or marked for rebuild.
11. `-git` (MUSTs a, b, c): a test recipe pinned on a branch, a tag and a commit builds the shown
    commit. The remote force-pushed between `Fetch` and `Build` changes nothing. `git fetch`,
    `git submodule update --init` and `git update-ref` from `prepare()` fail. A `git://` source is
    refused at B5. An https remote that redirects to `http://`, and a remote on a LAN address,
    fail in `Fetch`.
12. cargo, npm and go (MUST d): a test recipe for each fails offline with `network_suspected` and
    builds with the opt-in, its crates or modules fetched through the namespace only, with both
    warnings shown.
13. An outdated computer is refused at B3; a stale base is upgraded at B4.
14. **Network cut and no download by makepkg (MUSTs h and i), with the box unticked.** A test
    recipe whose `.SRCINFO` declares one https tarball and one `-git` source fetches both in
    `Fetch`. Then its top-level code (run by `--printsrcinfo`), `pkgver()` and `prepare()` each try:
    - DNS through the fixed resolvers and through `127.0.0.53`;
    - an https request to the public test server;
    - `git ls-remote` and `git fetch` on the test remote;
    - a connection to the gateway and to each host address.

    **Every try fails.** The recipe writes each outcome into its package, and the test reads them
    back from the checker's file list as "failed". During that build:
    - root's log shows the cut (pasta gone, `lo` only, holder removed) before the first
      `Evaluate`;
    - the stage program's check shows `lo` only in `Evaluate` and `Build`;
    - makepkg logs "Found" for every source, and an audit of `execve` in the `Build` scope shows
      no `curl` and no network `git` call.

    The same recipe, ticked, reaches the public server from `pkgver()` and `prepare()` in a
    namespace whose cookie differs from the fetch namespace's, and still fails from
    `--printsrcinfo`. A second recipe whose `.SRCINFO` is stale is refused with `sources_mismatch`
    and fetches nothing beyond what its `.SRCINFO` declares.

### 9.11 Checklist of the requirements

| MUST | Requirement | Section | Enforcement, in short | Test |
|---|---|---|---|---|
| (a) | `-git` pin enforced: no fetch in phase B, no submodule or ref update, commit checked in the tree before the build | 9.4, 9.3 | mirror of the pin only, read-only; ref, commit and tree checked before makepkg; `--holdver`; `/etc/gitconfig` refuses transports; no network without the opt-in. With the opt-in, recipe code fetching by other means is disclosed by the uniform warning (security: no `git_offline_only`) | stage unit tests (extra ref, foreign tag, wrong tree, wrong bundle hash); fragment-to-ref table; `--holdver` seam test; VM 11 |
| (b) | source fetch (git and tarballs) inside the fetch namespace, never the host network | 9.4, 9.5 | `Fetch` builder requires the fetch namespace path; namespace and table checked before any fetch; its user namespace owned by `hyprnux-aurnet` and checked by ioctl; pasta waited for (link, address, default route) and found alive before each fetch; root and app never run git or curl against a source host | argv property test; setup-failure test; ownership and readiness tests; fake-nspawn refusal; VM 4 and 11 (`ss`, audit of git and curl in the host namespace) |
| (c) | remote https only; `git://`, `http://`, ssh and file refused | 9.4 | checker parser and root re-check at B5, before any network; git `protocol.allow=never` + `https` only, `GIT_ALLOW_PROTOCOL=https`, no redirects; curl `--proto =https --proto-redir =https` | parser accept/refuse tables; frozen git and curl argvs and environment; VM 11 |
| (d) | cargo, npm and go under the same conditions, with the added warning | 9.5 | same opt-in, fresh namespace and table, no proxy, no credentials; the uniform warning for every ticked package, plus the `fetchers` line; both in the hashed `build_plan` | detection tests; copy snapshot tests; app request test; VM 12 |
| (e) | user namespace for every phase running recipe code, `--printsrcinfo` included | 9.3 | `Signed` vs `Contained` builder types; stage `uid_map` check; nspawn chowns only signed-content trees | frozen argvs; userns property test; stage unit tests; VM 5 |
| (f) | produced package parsed unprivileged; `pacman -U` the only root parse | 9.7 | `OpaqueFile` in root; reader `pub(in crate::keyring)`; checker for `package` and `-Up` plan; only the commit's `pacman -U` | `trybuild` compile-fail; zstd-bomb root-path test; frozen checker argv; VM 7 (`strace`) |
| (g) | `install-aur` separate action, `auth_admin`, never kept | 9.1, 9.7 | own entry point, `Family`, `exec.path` and protocol id; `install` unchanged | policy test (six actions, no `_keep`); family and verb tables; protocol tests; VM 2 |
| (h) | network cut before any recipe code, `pkgver()` included; recipe code gets network only when ticked, in a fresh opt-in namespace | 9.4, 9.5 | sources from `.SRCINFO` fetched first; the cut (pasta stopped, `lo` only checked, namespace destroyed) before `Evaluate`; recipe-code steps on `--private-network`, checked `lo` only by the stage program, fetch cookie refused; one opt-in namespace per ticked node | lifecycle-order test; cut tests with a fake netlink dump; stage network-check tests; argv property test; VM 14 (unticked top level, `pkgver()` and `prepare()` fail to reach the network) |
| (i) | makepkg never downloads | 9.4 | no network in an unticked `Build`; `DLAGENTS` set to `/usr/bin/false`; presence check before makepkg; each source immutable for the build account (root 0644 tarball copies in a sticky 1777 `SRCDEST`, mirrors read-only binds); `--holdver`; never `--noextract`, `--skipchecksums` or `--skipinteg` | stage unit tests (a missing or altered source stops before makepkg); host makepkg `SRCDEST` test; `fake-makepkg` argv refusals; VM 14 ("Found" for every source, no download `execve`) |

## 9bis. Installing a package built under the person's account: `install_local`

The app builds an AUR package with `makepkg` under the person's account, never as root. The
`install-aur` entry point installs the result. Root never reads the person's files: pkexec closes
every descriptor above 2, so the package travels on the helper's stdin.

**Channel.** After `hello`, one request line (at most section 6's line cap):

```json
{"t":"request","verb":"install_local","scope":"system",
 "local":{"id":"<32 hex>","name":"<pkgname>","version":"<pkgver>","sha256":"<64 hex>","size":<bytes>,"has_install":<bool>},
 "assumed":{"sources.pacman.enabled":true,"sources.aur.enabled":true}}
```

Then exactly `size` bytes of the package, then the protocol's lines again (`confirm` or `cancel`).
The header never shares a line with the bytes. `size` is 1 to 2 GiB (`request`, `bad_size`
otherwise, before any byte is read). The app opens the file it built (`O_NOFOLLOW`, a regular file of the confirmed
size), hashes it, reads its name, version and `.INSTALL` for the person, then streams it in 1 MiB
chunks.

**Checks, in order.** The header is the client's: root trusts none of it.

1. A journal entry of the attempt; without it nothing is done (`unsafe_install`, `journal`).
2. The copy: `/var/cache/hyprnux-store/built/<id>/package.pkg.tar.zst`, its folder root `0700`
   and new, the file root `0600`, `O_CREAT | O_EXCL | O_NOFOLLOW`. Bytes are hashed as they are
   written. A stream that ends short is refused (`changed`), one that stalls 60 s times out, and
   the sha256 is compared before anything reads the copy (`changed`). Bytes past `size` are the
   next line, never the package.
3. The copy read in-process, bounded (`src/aurcheck/package.rs`): `.PKGINFO`'s `pkgname` and
   `pkgver` must be the header's, and the copy must have an `.INSTALL` exactly when `has_install`
   says so, both ways, so the "scripts run as root" warning shown before the password cannot lie
   (`changed`). An unreadable archive or an `arch` other than `x86_64` or `any` is refused
   (`unsafe_install`). A protected `pkgname`, or a `provides`, `conflicts` or `replaces` naming a
   protected package, is refused (`protected`).
4. Then as `install_aur` (9.7): `pacman-conf`, the system up to date, the `-U`'s plan in print
   mode on the helper's database copy, any repository package it adds downloaded, `outcome`, one
   `confirm`, then the commit unit. Its only command is
   `/usr/bin/pacman --noprogressbar -U -- /var/cache/hyprnux-store/built/<id>/package.pkg.tar.zst`,
   the argv the guard allows for that stage (no `--overwrite`, `--nodeps`, `--dbonly`, `--root`,
   `--config` or `--hookdir`), which the app shows in Details.
5. The copy and the run folder are removed however it ended.

The app checks the `outcome` against what the person confirmed (id, name, version, `.INSTALL`,
the one command, no removal or replacement) and confirms without a second question. An `outcome`
whose plan adds a package from the repositories is refused before `confirm`: the person confirmed
one package, and the repository packages its build needed were installed, with their own question,
before it was built (`makepkg` refuses to build without them).

**Log.** Two entries in the system journal, sent by root on the native socket under the entry
point's name: the attempt and the end. Their fields are `HYPRNUX_STORE_VERB`,
`HYPRNUX_STORE_UID` (who ran pkexec), `HYPRNUX_STORE_NAME`, `HYPRNUX_STORE_VERSION`,
`HYPRNUX_STORE_SHA256` (the header's checked values) and `HYPRNUX_STORE_OUTCOME` (`attempt`,
`done`, `done_with_problems`, `incomplete`, `refused <code>`, `cancelled`, `failed`). No message
quotes the package's content.

## 10. Transient commit unit

**Decided: the commit always runs in a transient system unit.** It replaces how step 7's commands
are started, and nothing else.

**Why.** The store starts on the session bus, so pkexec's children, root included, stay in the
user's `user@.service` cgroup. When the last session closes (with no linger), systemd stops that
manager and kills the whole cgroup, pacman included, in the middle of writing.

A recorded run in a throwaway Arch VM showed this. It used pacman 7.1, systemd 262 and polkit 127,
and a `-Su` of the kernel plus twelve slow packages:

| Scenario | `pkexec pacman` directly | transient unit around `systemd-inhibit` |
|---|---|---|
| last session closed | pacman SIGKILLed after 4 of 12 packages, `db.lck` left behind | finished, no lock left |
| power off (logind or root) | the machine did not boot: the kernel was recorded as upgraded but missing from `/boot` | refused by the inhibitor, transaction finished |
| suspend | resumed and finished | refused, transaction finished |
| `kill -9` of the store | finished | finished |

pacman ignores SIGPIPE in every variant, and output written to a file depends on no reader. A
power cut or `poweroff --force` still bypasses the inhibitor.

**Design.** For step 7, and for the keyring `-U`, the helper writes the confirmed plan to
`<id>/plan` (root 0600). It pre-creates `<id>/commit.stdout` and `<id>/commit.stderr` (root 0600,
exclusive create). It then runs:

```text
/usr/bin/systemd-run --wait --collect --unit=hyprnux-store-commit-<id>
    -p StandardOutput=file:/run/hyprnux-store/<id>/commit.stdout
    -p StandardError=file:/run/hyprnux-store/<id>/commit.stderr
    -p Environment=LC_ALL=C
    /usr/bin/systemd-inhibit --what=shutdown:sleep:handle-lid-switch --mode=block
        --who="Hyprnux Store" --why="Installing updates"
        /usr/lib/hyprnux-store/hyprnux-store-commit <id>
```

- **The commit runner.** `hyprnux-store-commit` is not a pkexec target and has no polkit action.
  It is built from the helper's source, so it holds no UI, bus or network code. It takes only
  the id. It re-opens `<id>/` by the descriptor chain of section 5.2, reads `<id>/plan`, and
  rebuilds the argv with the typed builders. It then runs step 7 in its order (lock, fingerprint,
  databases, commit, guard) and writes the result file of step 8. Its signals stay blocked and
  are never read: only the end of pacman ends it. Past the point of no return an internal
  failure writes `incomplete` (step 8).
- **Output.** There is no `--pipe` and no journal as the result channel. The two files are the
  output, and a run without a terminal cannot block on a reader.
- **Following the run.** The helper uses no timer. It reads the two files by inotify, with bounded
  reads, and relays them as `line`. `systemd-run --wait` returning ends the relay, not the unit:
  its client can die first, so the helper then waits for the runner's run lock (section 5.2). If
  the helper is killed at logout, the unit continues. The result file and `/var/log/pacman.log`
  (world-readable) keep the end; a restarted store does not read them back yet.
- **The lid.** `handle-lid-switch` is in `--what` because `LidSwitchIgnoreInhibited=yes` ignores a
  sleep lock.
- **Lifetime.** The unit lives only for this commit. It is not a resident service: nothing runs
  between two transactions, and the helper and its verb list are unchanged.
- **One path.** There is no direct launcher: the helper never runs a commit as its own child. A
  second path, never used in production, would be root code no recorded run covers.

**If the unit is cut anyway** (a power cut, `poweroff --force`), the store does not detect an interrupted
update at start yet. The signs a later check reads are a `db.lck` with no live pacman, or a
`pacman.log` transaction without its end. The store never removes the lock, and never offers to. During
the commit, Basic says "Finishing… Don't turn off the computer."

**Alternatives not taken:**

- PackageKit, a root daemon that Arch ships. It refreshes the system databases outside an upgrade,
  so a later `pacman -S` becomes a partial upgrade. It covers neither AUR nor Flatpak well, and it
  hides the exact command.
- A resident root daemon of the store's own: one more permanent root program to audit.

## 11. Failure modes

| Cause | Basic | Advanced | State |
|---|---|---|---|
| entry point missing or unsafely installed | "The store can't make changes on this computer." | the path and the failed check | unchanged, no prompt |
| prompt dismissed (126) | nothing: back to the plan | | unchanged |
| not authorized or no agent (127) | "Your account can't install software." / "Couldn't ask for your password." | pkexec's exit | unchanged |
| protocol mismatch | "Restart the store to continue." + Restart | both majors | unchanged |
| User scope reached the helper | "Something went wrong. Nothing was changed." | `scope` refusal | unchanged |
| a lock forbids it, or the app's view contradicts a lock | "Your administrator doesn't allow this." | the lock key and file | unchanged |
| `/etc` lock file unusable | "Your administrator's settings can't be read." | the file and why | unchanged |
| protected package | "This would remove a part your computer needs." | the package, the route (direct, dependency, replacement, conflict, other repository) | unchanged |
| another pacman holds `db.lck` | "Another update is running." | the lock's age | unchanged; plans again when it ends |
| offline or mirror failure at the download | "You're offline." / "The download server isn't answering." | pacman's lines | unchanged |
| pacman would ask (provider, conflict, unknown prompt) | "This update needs attention." | the question, the candidates, the command to copy | unchanged |
| plan differs from the review | "The update changed since you looked." | old and new plan | unchanged; waits for a click |
| missing key, first time | the keyring consent screen | the key and the two commands | unchanged until consent |
| missing key, keyring current | the keyring consent screen, same button | a sentence: the keys are reloaded from the installed key packages; no command | unchanged until consent |
| keyring repair: a key file, list or listing off its shape, a trusted subkey or absent key, `-Qkk` not 0 (`keyring_files`, exit 6) | "The system's key files were changed. Nothing was changed." / « Les fichiers de clés du système ont été modifiés. Rien n'a changé. »; no Retry; headless: `keyring_needed` | words only; the reason on the helper's stderr | unchanged |
| keyring repair: no keyring set up, a key package missing (`keyring_fallback`) | as the keyring fallback | | unchanged |
| keyring repair: pacman's `db.lck` there (`locked`), or the files changed after the offer (`changed`) | as anywhere: "Another installation is in progress." / the plan to review again | the code | unchanged (found before the populate) |
| keyring repair: populate failed, too long, or the check still finds a problem (`keyring_uncertain`) | "The security keys may have been updated. The operation stopped." | the code; no command | unknown: keys only at most |
| keyring fallback | "The update couldn't be verified." | `sudo pacman -Sy archlinux-keyring && sudo pacman -Su` to copy, never run | unchanged |
| keyring install confirmed, then failed, keyring installed (`keyring_changed`) | "The update couldn't finish, but your computer's security keys were updated." | pacman's lines; the update did not run | keyring only |
| keyring install confirmed, then failed, effect unknown (`keyring_uncertain`) | "It isn't known whether your computer's security keys were updated." | `pacman -Q archlinux-keyring` to copy, never run | unknown: keyring only at most |
| no confirm in 15 min, store closed, EOF, Cancel | nothing, or "Cancelled. Nothing was changed." | the step that was stopped | unchanged |
| local database changed before the commit | "The update changed since you looked." | `changed` | unchanged |
| commit's package list differs, or markers missing | "The update changed since you looked." | `changed`, both lists; "use Update the system before any pacman command by hand" | lists refreshed, no package changed (pacman stopped before processing) |
| conflict at the commit's preparation | "Nothing was installed. What was downloaded is kept for next time." | the conflict; "use Update the system before any pacman command by hand" | lists refreshed, no package changed |
| `unlock` finds a package tool running | "Another update is running." | the process found | lock kept |
| AUR install: `LocalFileSigLevel` requires a signature (`local_signature_required`) | "This computer only installs signed packages, so a package built here can't be installed." | the setting | unchanged, output kept |
| AUR install: the system is not up to date (`system_outdated`) | "Update the computer first, then install." | the pending upgrades | unchanged, output kept |
| AUR install: the output is another person's (`other_user`) or over a day old, or gone (`expired`) | "Build it again to install it." | the reason | unchanged |
| AUR install: an output file differs from the build's (`changed`), or the folder is unsafe (`unsafe_install`) | "The built app changed since it was built. Build it again." | the file, by its index | unchanged, output kept |
| AUR install: the checker failed or its answer differs (`checker`), a wrong `arch` (`architecture`), an install script that is not the reviewed file its `install` names (`install_script_unreviewed`) | "This app can't be installed." | the check that failed | unchanged, output kept |
| AUR build or install: the checker could open a socket, its sandbox is not in place (`checker_sandbox`) | "Build stopped: the safety check couldn't run in isolation. Nothing was changed." | the reason; the run's stderr in `checker-last.stderr` only (9.7) | unchanged, output kept |
| hook failure | "Finished with a problem." | the hook's lines | changed |
| commit killed (power cut, forced power-off) | nothing at start yet; the later check says "An earlier update didn't finish." | `pacman.log`, `db.lck` | partly changed |
| store updated itself | "Restart the store to finish." + Restart | | changed |

## 12. Out of scope

- Enabling or editing a repository, writing `pacman.conf`, and importing a key.
- Flatpak (the system scope uses Flatpak's own helper), Snap (snapd) and AppImage (no root).
- In the first helper: the build verbs, cache cleanup and a separate keyring repair verb.
- Accepting a pacman conflict, downgrades and offline updates.
- Removing `db.lck` without a click.
- A resident service, PackageKit and a daemon (section 10).
