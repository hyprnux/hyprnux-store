# The activation service

`hyprnux-store --activation-service` is a user service that installs a package the Store was asked to
turn on, writes the key that turns it on, starts its unit, and tells the page that asked. It is generic:
it names no package and no action. Every package it can act on is an *entry*, a JSON file in
`/usr/share/hyprnux/store/activation.d/` (see `headless-install.md`, "Activation entries"); the page of
an entry is shipped by whoever ships the entry.

## Files

The folder is `$HOME/.local/state/org.hyprnux.store/activation/` (taken from `$HOME`, not from
`$XDG_STATE_HOME`: the service and the page both resolve it the same way). The service makes it, mode
0700. Everything in it is the user's and untrusted: a file that is a link, not a regular file, owned by
someone else, writable by others or too large is refused and removed, never read.

| File           | Written by | Content                                                       |
|----------------|------------|---------------------------------------------------------------|
| `request.json` | the page   | one request, at most 512 bytes                                |
| `cancel.json`  | the page   | a cancellation, same grammar as a `cancel` request            |
| `state.json`   | the service| the run and the plans, rewritten whole at each change         |
| `reload.pending` | the service | an empty file, made after a clean install, just before `done`; the page's provider removes it (see "Settings provider") |

A page writes a file whole: to a temporary name in the folder, then a hard link of it onto the final
name, which fails when the name is taken (so nothing is replaced and a click twice is one request),
and the temporary name is removed again. The Settings provider does it that way. A name that starts
with a dot is never read by the service.

### Requests

```json
{ "v": 1, "op": "install", "entry": "<id>" }
```

| `op`      | `entry`  | Effect                                                                    |
|-----------|----------|---------------------------------------------------------------------------|
| `install` | required | installs the entry's package, then activates it                           |
| `plan`    | required | computes the entry's plan again                                           |
| `cancel`  | optional | stops the run that is going on, while it can still be stopped             |

The object has exactly these keys, `v` is `1`, and `entry` is the id of a loaded entry. Anything else,
an unknown key included, is refused: the run becomes `failed` with `error: "failed"` and no entry, and
nothing is run. A `cancel` that names an entry other than the running one, or one that comes with
nothing running, changes nothing.

The service deletes `request.json` **before** doing anything with it. A request that comes while a run
goes on is deleted without effect, except a `cancel`: one run at a time, and the page asks again after
it. `cancel.json` is taken the same way; a stale one is removed when a cycle begins.

### State

```json
{ "v": 1, "seq": 12,
  "run": { "entry": "demo", "phase": "downloading", "busy": true,
           "cancellable": true, "error": null },
  "plans": { "demo": { "state": "ready", "downloadMegabytes": 3 } } }
```

- `seq` goes up by one at each write; a page that sees it unchanged has missed nothing.
- `run` is `null` until a first request. `entry` is `null` for a refused request.
- `phase`: `idle`, `authorizing`, `syncing`, `downloading`, `checking`, `committing`, `finishing`,
  `activating`, `done`, `failed`, `cancelled`. `busy` is true from `authorizing` to `activating`.
- `cancellable` is true from the start of the install until the point of no return (the review's
  `confirm`); a cancellation after it is dropped.
- `error`, set only with `failed`: `denied`, `offline`, `refused`, `updates-pending`, `store-busy`,
  `unsettled`, `activate-failed`, `failed`. Closed words; no text of the install is copied.
- `plans`: one per loaded entry. `state` is `loading`, `ready` or `failed`; `downloadMegabytes` is
  the download size rounded up to the megabyte (`0` when the package is installed already), or `null`.

`state.json` is written to a temporary name created exclusively (mode 0600), synced, renamed into
place, and the folder synced.

## One cycle

The service is a `Type=oneshot` unit. A path unit starts it when `request.json` exists, and the
session starts it once to compute the plans. One start is one cycle:

1. Open the folder and take its lock. Another service holding it ends this one at once (its request
   waits for the next start).
2. Crash recovery: a state whose run is busy belonged to a service that died. It becomes `failed`,
   `unsettled`. A state that is not ours is started over. Plans of entries that are gone are dropped.
3. While there is anything to do: a request first, else the plan of an entry not computed yet. The
   plans are the last thing a cycle does.
4. Leave.

`--activation-service --settle` is step 2 alone, and nothing else. The unit runs it from
`ExecStopPost`, so a service that was killed, or crashed, or timed out does not leave a run `busy`.
It does nothing while another service holds the lock.

## The install

The install runs in this process: `headless::run::install`, the code of `--install-headless`, held to
a list made from the loaded entries (each package, from the Hyprnux repositories only). Its lines are
read as they are written and move the run; only their closed words count. While it runs, a thread
watches the folder by inotify and sends a cancellation to the install once, and only while the
install can still be cancelled. A SIGTERM or SIGINT stops the install the same way and starts no other
work.

The install ends with one of:

| End of the install                                           | Run                              |
|--------------------------------------------------------------|----------------------------------|
| `result` `done` or `done_with_problems`                      | the three steps below            |
| `cancelled`                                                  | `cancelled`                      |
| `refused`: password dismissed, refused, or not an admin      | `failed`, `denied`               |
| `refused`: offline                                           | `failed`, `offline`              |
| `refused`: rule, reason `updates_pending`                    | `failed`, `updates-pending`      |
| `refused`: any other rule                                    | `failed`, `refused`              |
| `refused`: busy, locked                                      | `failed`, `store-busy`           |
| `refused`: incomplete, unsettled; a stream with no end       | `failed`, `unsettled`            |
| any other refusal; no stream                                 | `failed`, `failed`               |

## The three steps

After a clean install the run is `activating`, and:

1. **Key.** The entry's key is set to `true` in `~/.config/hyprnux/<file>` (`$XDG_CONFIG_HOME` when
   set), by a dot path (`example.enabled` is `{"example": {"enabled": true}}`). The folders are made,
   a final link is followed, other keys are kept, the file is replaced atomically. The `version` key
   is set to the entry's when absent; a file at another version is left untouched and the run fails
   (`activate-failed`).
2. **Reload.** `org.freedesktop.systemd1.Manager.Reload` on the user's session bus.
3. **Start.** `StartUnit(<unit>, "replace")`, then the job's `JobRemoved` is awaited: `done` is a
   success, anything else a failure. The listener is subscribed before the call, so no end is missed.

Each step has a 30 s bound on its call; the job's end has the same bound. A failure is `failed`,
`activate-failed`; the package stays installed and a new `install` request runs the steps again.
On success the run is `done` and the entry's plan is computed again.

## The user units

`data/systemd/hyprnux-store-activation.path` and `.service`, both joined through
`hyprnux-session.target`.

- The service has **no** `NoNewPrivileges` and no sandbox: the install starts `pkexec`, a setuid
  program, and each of those settings would make it fail. The boundary is the user's session; the
  service's own limits are in code (entries, request grammar, repository rule).
- `TimeoutStartSec=infinity`: an install waits for a password and a download. `KillMode=mixed` and
  `TimeoutStopSec=30`: SIGTERM first, so the install can be cancelled.
- The default start limit stays. The path unit starts the service while `request.json` exists; a
  service that could not delete it would otherwise loop.
- The path unit is not ordered `After=graphical-session.target`: that is an ordering cycle with
  `paths.target`.

## Settings provider

`provider/` is a crate of its own (the binary `settings-provider`, no dependency on this crate): the
`live@1` provider that Settings starts, as the user and in its sandbox, for a page that turns an entry on.
It is generic like the service: it names no package and no page. `settings.d/hyprnux-store/activation.json`
declares it as the provider `activation`, as a technical page (`"technical": true`, id `activation`,
no name, icon, category, order or section, and no text) that exports `provider:activation`; the page of
an entry's package binds it. The program is shipped as `/usr/lib/hyprnux-store-settings/settings-provider`.

**It starts nothing.** The sandbox has no network and no bus, and a batch lasts 30 seconds. A call writes
one small file in the activation folder and answers `ok` at once; the path unit starts the service, which
does the work and writes `state.json`.

### Calls

| Action    | Class      | Writes                                                      |
|-----------|------------|-------------------------------------------------------------|
| `install` | `user`     | `request.json` with `"op":"install"`                         |
| `plan`    | `readOnly` | `request.json` with `"op":"plan"`                            |
| `cancel`  | `user`     | `cancel.json`, only for the run that is this entry's and cancellable |

The entry arrives in `with`, from the page that uses the provider, which another app wrote: it is
`{"entry": "<id>"}` and nothing else (no other key, no missing key), and `<id>` must match
`[a-z][a-z0-9-]{0,31}`. Anything else is refused with `action.unknown`. An id that has the grammar but
is not a usable entry (see below) is refused with `unavailable`, as is a folder that cannot be used.
`list`, `row` and `args` are ignored. The file written is the request grammar above, at most 65 bytes (the limit is 512),
mode 0600, whole, never over a file that is there. A call that the service would drop is not written:
`install` and `plan` while a run goes on (the state says busy), `cancel` when the run is not this entry's
or cannot be cancelled. An unreadable `state.json` does not stop a request: the service decides.
The answer is `ok` with no notice and no effect.

### Snapshot

Six keys for each entry that is in `activation.d/` and valid, sorted by id, at most 42 entries (the
snapshot holds 256 keys): the words are those of `state.json`.

| Key                           | Value                                                            |
|-------------------------------|------------------------------------------------------------------|
| `<id>.phase`                  | the run's phase when the run is this entry's, else `idle`         |
| `<id>.busy`                   | the run is this entry's and busy                                  |
| `<id>.cancellable`            | busy and cancellable (never `null`)                               |
| `<id>.error`                  | the run's error word when the run is this entry's, else `null`    |
| `<id>.plan.state`             | `loading`, `ready` or `failed`                                    |
| `<id>.plan.downloadMegabytes` | a whole number, or `null`                                         |

With no `state.json` yet, or no folder yet, every plan is `loading`. A `state.json` that is not exactly
what the service writes (another format, an unknown word, a link, writable by others, over 64 KiB) is
not read at all: every plan is `failed`. `watch` is the activation folder (`~/.local/state/org.hyprnux.store/activation`,
written with `~`, so it is valid before the folder exists), so each write of `state.json` is a new
snapshot. The page's `access.write` is that same folder, and nothing else: the entries are under `/usr`,
which is read-only in the sandbox already.

### The reload marker

A clean install may add a page (the package's own). `Snapshot.reload_pages` is `true` once after a
successful install, never otherwise: the service writes `reload.pending` just before the write of
`done`, and the first snapshot that finds it removes it and asks Settings to read the pages again. Settings
honors the request in a snapshot it asked after an event of a followed folder, which is the one that
the write of `done` brings. A snapshot that Settings asks for another reason and that finds the marker
first uses it up and is ignored by Settings, which has read every page afresh at that point anyway.
A failed run, a cancelled one and a plan never write it.

### Where the folder is

The sandbox has no `HOME` and no `XDG_STATE_HOME`, and the folder is bound at its absolute path by
descriptor. The provider reads `/proc/self/mountinfo` (a bounded read) and takes the one mount point
whose last four parts are `.local/state/org.hyprnux.store/activation`. No such mount: the folder is not
there yet (the plans are `loading`, a call is `unavailable`). More than one: refused (`ambiguous`, the plans
are `failed`), never a pick. The path is then opened one part at a time from `/` with no link followed,
and must be a folder of the current user, closed to the group and others.

### The entries

The provider reads each entry only to not offer what the service would refuse at once; the service, outside
the sandbox, reads and validates the whole file and is the barrier that counts. It opens
`/usr/share/hyprnux/store/activation.d/` one level at a time from `/` with no link followed. Each level and
the file must not be writable by the group or others and must not belong to the current user (root's files
show as user 65534 in the sandbox, so the rule is "not the current user", never "root"; the sandbox's own
`/` is exempt, being a mount of the user's). The file is a regular file of at most 4 KiB, whose JSON object has
`"v": 1` and an `id` equal to its own name. At most 64 names are read; more, and none is listed.

### What is copied from the service

The provider does not depend on this crate, so a few words and numbers are copied: the entry format, size
and id grammar, the file names, the phases, errors and plan states, and the marker's name. Tests read the
service's source (`src/activation/*.rs`) next to the crate and fail when a copy and its original differ.

### Tests

Unit tests of each part (mount search, folder, entries, state), of each call and of the snapshot, in a
tree of the test's own: `Places::sandbox` stands in for `/` and for the mounts, and refuses to open
anything when it cannot be applied, never falling back to the real system. A replay of
`provider/tests/vectors/activation-live.json` (request lines in, answer lines and files left compared; the
file's `about` gives the rules) and a check of the page.

## Tests

Pure parts have their own tests (state, request, folder, feed, plan, key writer). The service is
driven through a scripted `Installer` that writes the lines a real install writes, so each transition
is observed; the real headless install, with a fixture pacman and `fake-pkexec`, runs in
`service/tests/e2e.rs` (debug builds): ok, denied, offline, updates pending, failed, done with
problems, a cancel during a slow download, a held lane. The user manager is a trait; a real
implementation is tested against a fake `Manager` on a private bus.
