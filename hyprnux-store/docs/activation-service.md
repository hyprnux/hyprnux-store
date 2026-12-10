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

A page writes a file whole: to a temporary name in the folder, then a rename onto the final name.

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

## Tests

Pure parts have their own tests (state, request, folder, feed, plan, key writer). The service is
driven through a scripted `Installer` that writes the lines a real install writes, so each transition
is observed; the real headless install, with a fixture pacman and `fake-pkexec`, runs in
`service/tests/e2e.rs` (debug builds): ok, denied, offline, updates pending, failed, done with
problems, a cancel during a slow download, a held lane. The user manager is a trait; a real
implementation is tested against a fake `Manager` on a private bus.
