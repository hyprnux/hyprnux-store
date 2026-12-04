# Provenance of the pacman question fixtures

Read by the tests of `src/backend/pacman/questions/`. Every file here is read by a test, and a test
holds `real/` to exactly the set listed below.

## Environment

Recorded on 2026-10-01 in a throwaway container (image `archlinux@sha256:b21322c6...`,
pacman 7.1.0 / libalpm 16.0.1, `LC_ALL=C`, stdout and stderr piped apart, run as root).
`real/meta.txt` holds the exact image and versions. Source reading was done on the Arch packaging
tag `7.1.0.r9.g54d9411-2` (`src/pacman/{callback,util,sync,pacman}.c`, `lib/libalpm/{sync,deps,signing}.c`).
Package names, versions and sizes are whatever the mirror served that day.

## `real/` (recorded, 174 files)

One transcript per run: `<case>.<mode>.{cmd,stdout,stderr}.txt` plus `<case>.<mode>.status` (exit
code). `cmd.txt` is the command line run; the tests check it against the mode.

| Mode | Command | Cases kept |
|---|---|---|
| `w-private` | `pacman --dbpath /priv -Syuw --needed --noconfirm -- <targets>` (download step) | clean, clean-uptodate, conflict, conflict2, conflict3, ignore, ignore-dep, ignore-upgrade, replace, providers, unresolvable, unresolvable-upgrade, corrupted, import-key, notfound-in-repo, notfound-repo; **with `--ask 64`** (see below): import-key-ask64, clean-ask64 |
| `step3-Su`, `step3-S` | `pacman -Su` / `-S --needed --noconfirm -- <targets>` (commit, after a download step / cold; the mode name is the recorded files' own; **stand-ins**: the store's commit is `--noprogressbar -Su --needed` without `--noconfirm`, under the commit guard; its layout is in `guarded/` below) | conflict, conflict2, conflict3, providers, ignore (both); ignore-dep, replace, unresolvable-upgrade (`-Su`) |
| `print`, `print-after-w` | `pacman -Sup --needed --print-format '%r/%n %v %s' -- <targets>` | clean, clean-uptodate, providers, conflict, replace, ignore, notfound, notfound-in-repo, notfound-repo, unresolvable, unresolvable-upgrade; `clean.print-after-w` shows sizes of 0 once cached |

Setup of each case, in a fresh container (the scripts are not kept): `conflict` has `jack2`
installed and targets `pipewire-jack`; `conflict2` the reverse; `conflict3` has `pulseaudio`
installed and targets `pipewire-pulse`; `ignore` adds `IgnorePkg = tree` to `pacman.conf`
(`ignore-dep`: `glibc`, target `figlet`; `ignore-upgrade`: `tzdata`, target `tree`); `unresolvable`
removes `[core]` from `pacman.conf` so that `acpi_call` cannot get `linux` (`unresolvable-upgrade`:
a stand-in `acpi_call` is installed instead, and the target is `tree`); `replace` installs a
stand-in package `man`, which `core/man-db` replaces; `corrupted` appends one byte to the cached
`tree` package; `import-key` deletes the packager key that signed `tree` from the keyring.
`clean-uptodate` is `clean` on a fully upgraded system.

Left out as redundant: `w-default` (byte-identical to `w-private` everywhere), `print-after-w-private`,
the `setup` scripts, the print runs of cases already covered, and every `.merged.txt` but one.
`conflict.step3-Su.merged.txt` (a separate run of the same case, not the merge of the two
recorded streams) stays as the documented example of why the streams are read apart:
stdout and stderr merged put pacman's `error:` lines on the question line
(`... Remove jack2? [y/N] error: unresolvable package conflicts detected`), so the question is lost.

What each case shows:

- Print mode never asks: providers pick the first silently (424 MB for `jdk-openjdk`), conflicts are
  not evaluated, an `IgnorePkg` target is planned, a replacement lists only the replacer.
- `-w` forces `NOCONFLICTS`: the three conflict cases download cleanly and only fail at the commit.
- An `IgnorePkg` target is accepted silently at the download step; the question exists only at
  `-Su`/`-S`. Ignored dependencies and upgrades are `warning:` lines on stderr.
- `providers` (11 candidates, default 1) exits 0 at both steps: pacman takes the default.
- `unresolvable*`: question on stdout, `warning: cannot resolve ...` and the `error: ... could not
  satisfy dependencies` on stderr.
- `import-key` exits 0 and has already imported the key into the system keyring.
- `import-key-ask64` / `clean-ask64`: see "Recorded with `--ask 64`" below.
- `corrupted`: the delete question, then `error: failed to commit transaction`.
- `conflict` / `conflict2` (reversed order) carry a reason in brackets, `conflict3` does not.

## Recorded with `--ask 64` (2026-10-01, 15:58 UTC)

Command (the download step as the store now builds it): `pacman --dbpath /priv -Syuw --needed
--noconfirm --ask 64 -- extra/tree`. Image `archlinux@sha256:b21322c663be387c0ed9cbc7bbbfe18e41633ad4e7b7c77cfad45f128be20040`,
pacman 7.1.0 / libalpm 16.0.1, `LC_ALL=C`, stdin `/dev/null`, no tty, stdout and stderr to separate
files, run as root in a throwaway container (no mounts but an output folder, public mirrors only).
Setup as for the older cases: keyring initialised and populated, `pacman -Sy`; `/priv` holds only
`local -> /var/lib/pacman/local`.

- `import-key-ask64`: the packager key that signed `extra/tree` was deleted first
  (`pacman-key --delete C06086337C50773E`, cache emptied). Exit **1**. stdout is the clean run up to
  `checking keyring...`, `downloading required keys...`, then
  `:: Import PGP key C06086337C50773E, "Jelle van der Waa <jelle@archlinux.org>"? [Y/n] ` and
  `Errors occurred, no packages were upgraded.`; stderr is `error: required key missing from keyring`
  and `error: failed to commit transaction (unexpected error)`. So the question is still printed
  (with key and uid) but answered No: the key is **not** imported (the older `import-key` exits 0 and
  imports it), and the run fails.
- `clean-ask64`: a clean target on the same fresh setup. Exit 0; stdout and stderr are
  byte-identical to `clean.w-private` (diffed), so `--ask 64` changes only the key import answer.

The older `w-private` recordings predate the flag; the tests read them as before and compare the
builder's command to theirs without ` --ask 64`.

## Synthesized (source-only cases that could not be recorded)

- `providers-two-repos.txt`: one menu over two repositories, numbering continues across them.
- `providers-singular.txt`: the `There is 1 provider available` form pacman never prints for a lone
  provider; kept so the parser stays closed if it ever does.
- `group-select.txt`: `Enter a selection (default=all):`. The store refuses group names, so this is
  the unknown-prompt path.

## `guarded/` (recorded, 20 cases, 128 files)

The commit and the keyring install as the root helper runs them, answered by a recorder over a stdin
pipe, with pacman's stdout and stderr on two pipes. The argv is the builders' own
(`SyncInstall::commit_step`: `/usr/bin/pacman --noprogressbar -Su --needed [-- <repo/name>]`;
`KeyringUpdate::install_step`: `/usr/bin/pacman --noprogressbar -U -- <file>`), with no `--noconfirm`
and no `--ask`; the environment is `LC_ALL=C` and `PATH=/usr/bin`, nothing else. A test holds each
`cmd.json` to the builders and the folder to the files below.

Per case: `<case>.events.jsonl` (the source of truth: one line per chunk read on stdout or stderr,
per write on stdin, the close of stdin, and the exit, in the order the recorder saw them, with
millisecond times), `<case>.cmd.json` (argv, environment, targets, whether stdin was closed before
pacman started, which `pacman.conf`), `<case>.plan.json` (the plan the guard of that run is given:
what the print-mode run below printed, plus the confirmed removals and replacements) and, for a case
with a target, `<case>.print.{cmd.txt,stdout.txt,stderr.txt,status}` (the print-mode run that made the
plan, as the user runs it, against a private copy of the sync databases). The keyring cases have no
print run.

**Method.** An official Arch Linux cloud image (qcow2, sha256
`360f0fa49db6813bdc8e35bed230a2dc2ae3567b7b5ab74719c0a706e4e34e87`), booted under QEMU/KVM on a
throwaway overlay, upgraded once online against a public mirror (the only networked step, with one
older `archlinux-keyring` pair fetched from archive.archlinux.org), its package cache filled, then
sealed. Each case then ran on a new overlay of that base with **the network cut**, which the run
proves: the only interface is `lo` (`-nic none`, the control channel is vsock only), and three probes
fail (the host address, a public address, a name lookup). pacman 7.1.0.r9.g54d9411-2 (libalpm
16.0.1, `Pacman v7.1.0`), gnupg 2.4.9-3, gpgme 2.2.0-1, archlinux-keyring 20260909-1, glibc
2.44+r50+g1848099f063e-1, systemd 262-1, python 3.14.7-1. Recorded 2026-10-02, 20:41 to 21:26 UTC.
pacman ran as root in the VM only.

- The recorder is `tools/record-guarded.py`. The runs were recorded with a copy whose sha256 is
  `b8db532803fae6b5384041fb5ae9f6b04ec30f0102a9ed214ca77137cdaf7e8f` (it is in each run's start line).
  The committed copy differs from it only by its two header comment lines and the wording of two
  lines that named tickets (one in the docstring, one a comment), and its sha256 is
  `1112c82944c99ad240b0ad0e86180440aec4031ca3754ffcde5cf0b5756020f7`. It refuses to run unless it is
  root, `systemd-detect-virt --vm` succeeds and the host name is the recording VM's, with no option to
  skip any of them; it opens no network and no package installs it.
- The older keyring (for the keyring cases): `archlinux-keyring-20260727-1-any.pkg.tar.zst`, sha256
  `694c4236ff403b5be549436d2df2910092cb6d778bb027fd232be9dddf4ea090`, and its `.sig`, sha256
  `7a031ea0c9cf912a85ab117db6bf6ffd4b7d8f41d2593ddaed72569dc3997301`; its signature verified against
  the VM's keyring before any case used it.
- Two `pacman.conf`s: the image's own (sha256
  `d6f6ca86104df026462ab634efa1ecc850bccfa748ed5a6a88283e7659ec90c5`) and the same with two
  throwaway local repositories added (sha256
  `08ce71f6e6ba4c67353f1dfae8cec0ee0ddef714c18caf3cf45ca3f8ec9d431d`). Their small packages
  (`recorder-*`, `man 1.0-1`) were built in the VM and signed with two throwaway keys, one of which
  the VM's keyring trusts and one it never saw (`Hyprnux Test <test@hyprnux.invalid>`). The `loud`
  cases add `Color` and `VerbosePkgLists`.
- **The fixed transaction id** `00112233445566778899aabbccddeeff` in the keyring cases' paths is
  reserved to these fixtures, their tests and the recorder. The real helper draws a random id for
  every transaction, with no fallback to this one.
- The scan of the folder (a test) fails on the recording VM's name, its address range, the recording
  user and home folders, its machine id and ssh host key, and the names of the machine the tests run
  on. Nothing was edited after the recording: a case that holds one of them is recorded again.
- Versions and package names are whatever the mirror served that day. The recorder never answers
  with an empty line: only `y\n` or `n\n`.

| Case | Starting state | argv | Answers | pacman |
|---|---|---|---|---|
| `clean` | nothing | commit `extra/tree` | `y` to the installation question | exit 0, `tree` installed |
| `clean-loud` | `Color`, `VerbosePkgLists` | same | same | exit 0, the table layout, no escape byte |
| `replace` | stand-in `man 1.0-1` installed | commit, no target | `y` to `Replace man with core/man-db?`, `y` to the installation question | exit 0, `man` removed, `man-db` installed |
| `replace-loud` | same, loud | same | same | same, table with the removal row |
| `conflict-via` | `fcron` installed | commit `extra/cronie` | `n` | exit 1, nothing changed; the reason `(cron)` |
| `conflict-direct` | `atop` installed | commit `extra/pcp-atop` | `n` | exit 1, nothing changed; no reason |
| `providers` | nothing | commit `extra/bemenu` (3 providers of `bemenu-renderer`) | `n` to the menu | pacman refuses `n`, asks again and reads end of file (default), then the installation question reads end of file: exit 1, nothing changed |
| `ignore` | `IgnorePkg = tree` | commit `extra/tree` | `n` to `Install anyway?` | `warning: skipping target: tree`, `there is nothing to do`, exit 0, nothing changed |
| `unresolvable` | stand-in `recorder-plug 1-1`; the repository has 2-1 with a missing dependency | commit `recorder/recorder-app` | `n` to the skip question | exit 1, nothing changed |
| `proceed-declined` | `recorder-lib 1-1` installed; plan printed, then `IgnorePkg = recorder-lib` | commit `recorder/recorder-app` | `n` (the list is not the plan) | exit 1, nothing changed |
| `proceed-control` | `recorder-lib 1-1` installed | same, no `IgnorePkg` | `y` | exit 0, `recorder-lib` 2-1 and `recorder-app` installed |
| `key-su` | the signing key of `recorderu/recorder-keytest` is unknown | commit it | `y`; the key question then reads end of file | exit 1, `required key missing from keyring`, nothing changed |
| `corrupted` | one byte appended to the cached `tree` file | commit `extra/tree` | `y`; `Do you want to delete it?` reads end of file | exit 1, file kept, nothing changed |
| `keyring-u` | an older real `archlinux-keyring` installed | `-U` of the current file | `y` | exit 0, keyring updated, `--populate` output |
| `keyring-u-loud` | same, loud | same | same | exit 0, the table has a `Package (1)` row with old and new version and no repository |
| `keyring-u-key` | same, and the signer's key deleted from the VM's keyring | same | `n` to the key import | exit 1, nothing changed |
| `eof-replace` | `man 1.0-1` installed | commit, no target | stdin closed before pacman starts | the replacement question reads no: `there is nothing to do`, exit 0, nothing changed |
| `eof-proceed` | nothing | commit `extra/tree` | stdin closed | the installation question reads no: exit 1, nothing changed |
| `eof-select` | nothing | commit `extra/bemenu` | stdin closed | the menu takes its default, the installation question reads no: exit 1, nothing changed |
| `eof-multiselect` | nothing | commit `recorder/recorder-group` | stdin closed | a multiple selection (`Enter a selection (default=all):`) exits 1 at once, with no installation question and nothing changed |

"Nothing changed" is measured, not read from the output: in every such case the installed packages,
the local database folder (names, sizes, hashes) and the count of `pacman.log` install lines are the
same before and after, no file of `/usr`, `/etc` or `/boot` is newer than a mark taken before the
run, and the cache is unchanged; the cases that change the system show the same measures seeing it.
The test `the_guard_answers_every_recorded_prompt_as_recorded` feeds each case to the real guard and
holds the verdict to a table written in the test.

## Question strings the parser matches (whole lines, C locale)

Under `--noconfirm` every line below is on the stream given. Without it (the commit and the keyring
install, recorded in `guarded/`), every prompt, up to and with its final space, is on **stderr**, and
the answer pacman read follows it on the same line, then `\n` (stdin is a pipe); at end of file
nothing follows the prompt and pacman's next stderr text lands on its line. stdout is flushed before a
yes/no prompt but not before a selection prompt, so the entries of a menu come after the prompt, and
the lines of a conflict summary after its question.

| Line | `--noconfirm` | Commit (stdin a pipe) |
|---|---|---|
| `:: There are N providers available for X:`, `:: Repository R` | stdout | stdout, before the prompt |
| `   1) a  2) b` (the menu's entries) | stdout | stdout, **after** the prompt |
| `Enter a number (default=N): ` (a newline before it) | stdout | stderr |
| `:: There are N members in group G:`, `Enter a selection (default=all): ` | stdout | `Enter a selection` on stderr; end of file exits 1 at once |
| `:: A-v and B-v are in conflict[ (reason)]. Remove B? [y/N] ` | stdout | stderr; the summary `:: A-v and B-v are in conflict` (no reason) is on stdout after it |
| `error: unresolvable package conflicts detected`, `error: failed to prepare transaction (conflicting dependencies)` | stderr | stderr |
| `:: Replace A with R/B? [Y/n] ` | stdout | stderr, before `resolving dependencies...` |
| `:: X is in IgnorePkg/IgnoreGroup. Install anyway? [Y/n] ` | stdout | stderr, before anything else is printed |
| `:: The following package cannot be upgraded due to unresolvable dependencies:` and its names (`packages` in the plural, from the source), `:: Do you want to skip the above package for this upgrade? [y/N] ` | stdout | the header and names on stdout, the question on stderr after `warning: cannot resolve ...` |
| `warning: cannot resolve "D", a dependency of "P"`, `error: failed to prepare transaction (could not satisfy dependencies)` | stderr | stderr |
| `:: unable to satisfy dependency 'D' required by P` | stdout | stdout |
| `:: File F is corrupted (reason).` / `Do you want to delete it? [Y/n] ` | stdout | stderr, both |
| `:: Import PGP key ID, "uid"? [Y/n] ` (a `-U` file shows no uid) | stdout | stderr; `error: required key missing from keyring` follows on the same line at end of file |
| `:: Proceed with download? [Y/n] ` | stdout | not asked (download step only) |
| `:: Proceed with installation? [Y/n] ` | stdout | stderr, after the `Packages (N)` list on stdout |
| `Packages (N) ...` or `Package (N)  Old Version  New Version  Net Change` (`VerbosePkgLists`) | stdout | stdout, before the installation question in every recording |
| `error: target not found: X`, `error: database not found: R` | stderr | stderr |

Any other line that ends like a prompt (`[Y/n]`, `[y/N]`, `(default=...): `) is an unknown question
and is refused.
