---
title: "updates.json"
---

# updates.json

The store's last update check, written for the desktop's updates badge. The store is the only
writer; any other program only reads it.

## Where

`$XDG_STATE_HOME/hyprnux-store/updates.json` (by default `~/.local/state/hyprnux-store/updates.json`).
The folder is the user's and mode 0700, and the file is 0600. Every write creates a temporary file
in the folder and renames it over `updates.json`, so a reader never sees a partly written file.
Watch the folder with inotify (`IN_MOVED_TO`, `IN_CLOSE_WRITE`, `IN_DELETE`) rather than the file:
each write replaces the inode. Never poll.

## When it changes

After each update check: `hyprnux-store --check-updates`, which the daily
`hyprnux-store-updates.timer` runs. A check that finds another check, or pacman, holding the files
(`busy`) writes nothing. With Automatic updates Off, the scheduled check removes the file (under the
folder's flock; skipped when another writer holds it).
The notification fields go with the file: when the setting comes back to Notify, the next check
finds no file, so `notifiedAt` starts again empty and the updates then waiting are told once more.

After an update made in the store's window, once the window knows what still waits: the file is
rewritten with that list and its `ready` counts (zero when nothing waits), so the badge does not
wait for the next check. The rewrite keeps what the last check wrote besides the list: `checkedAt`,
`state`, `cause`, `copyAsOf`, `repos` and the notification fields. It makes no file that is not
there, and writes nothing while a check holds the folder (that check writes the file itself).

## Format (version 2)

```json
{
  "version": 2,
  "checkedAt": 1759400000,
  "state": "ok",
  "copyAsOf": 1759390000,
  "ready": { "apps": 5, "system": 309 },
  "repos": [ { "repo": "core", "outcome": "not-modified" } ],
  "updates": [
    { "source": "pacman", "name": "zqxtool", "from": "1.0-1", "to": "1.1-1",
      "repo": "core", "seenAt": 1759400000 }
  ],
  "skipped": 0,
  "truncated": false,
  "notifiedAt": 1759400000,
  "notificationId": 12,
  "notificationServer": "<bus id>/:1.42"
}
```

| Field | Type | Meaning |
|---|---|---|
| `version` | integer | Must be `2`. |
| `checkedAt` | integer | Seconds since the epoch, when the last check ended. |
| `state` | string | One of `ok`, `offline`, `portal`, `metered`, `busy`, `failed`. Anything else makes the file invalid. |
| `cause` | string, optional | For `failed`: a fixed word. |
| `copyAsOf` | integer or null | Date of the oldest database the list was made from: every repository is at least that recent. |
| `ready.apps` | integer | Updates ready for apps (rule below). |
| `ready.system` | integer | Every other update ready. |
| `repos` | array | What the last refresh did per repository (`repo`, an `outcome` word such as `replaced`, `not-modified` or `fetched`, a list the system had none of, and, for `failed`, a `stage` and a `cause`). Not needed for a badge. |
| `updates` | array | The update list. Not needed for a badge. |
| `skipped` | integer | Entries the writer left out because they broke the rules. |
| `truncated` | boolean | The list was cut to fit the limits. The `ready` counts are not cut, except after a `failed` check that dropped entries from a kept list: `ready` then counts only what is listed. |
| `notifiedAt`, `notificationId`, `notificationServer` | optional | Belong to the store's own notification. A reader ignores them. |

A field this table does not name is ignored. A check fails (`failed`) when it cannot make the whole
list, a repository that could not be read in full included (`cause`: `incomplete`), or when the
network served but a repository could not be refreshed (`cause`: `not-refreshed`: a failed or
skipped repository, or a round stopped part way): it never writes a part of one, nor a list some
repository of which is not today's. The previous list is then kept, less the entries whose package is no longer installed
at their `from` (updated or removed since), and `ready` counts what stays; a first check that fails
lists nothing (`ready` 0 and 0).

A repository whose new database the signature check refused is `failed` at `stage` `verify`, its
`cause` one of `missing` (its `SigLevel` asks a signature the mirror does not have), `bad` (gpgv
did not say exactly one good signature), `untrusted` (the key is in no `*-trusted` list),
`revoked` (a key is in a `*-revoked` list) or `unavailable` (gpgv or a key list could not be read).
Its old database stays, so the check is `failed` with `cause` `not-refreshed`.

### Apps and system

Each update counts in exactly one of the two numbers. An update counts in `apps` when its package
is installed and its entry in pacman's local database lists a launcher directly under
`usr/share/applications/` (a `.desktop` file), or when it is a community app's (`"source": "aur"`,
updated on its own and never with the system); every other update counts in `system`, tools and
libraries included. The store's Updates screen sorts its list with the same rule, so the badge and
the screen agree. Example: 5 apps and 309 other updates give `"ready": { "apps": 5, "system": 309 }`.

## Limits

- File: at most 1 MiB (1,048,576 bytes).
- `updates`: at most 4,096 entries.
- `ready.apps` and `ready.system`: whole numbers from 0 to 4,096.
- `name`: at most 255 bytes. `from`, `to`: at most 128 bytes. `notificationServer`: at most 288 bytes. Fixed words (`outcome`, `stage`, `cause`): at most 128 bytes.
- Every text a rule reads: not empty, printable ASCII, no space (bytes 0x21 to 0x7E).
- `repo`: 1 to 128 bytes of `A-Z a-z 0-9 . _ -`, not starting with `-` or `.`, and never `local` or
  `options`.

## Rules for a reader

Read the file as absent, and show no badge, no error and no placeholder, when any of these holds:

1. `updates.json` is missing, or the folder is.
2. It is a symbolic link. Open it with `O_NOFOLLOW` (and `O_NONBLOCK`, so a FIFO cannot block the
   reader), then check the open descriptor, not the path.
3. It is not a regular file, is not owned by the reading user, or can be read or written by the
   group or others.
4. It is larger than 1 MiB. Check the size before reading, and stop reading at 1 MiB + 1 byte.
5. It is not valid JSON, `version` is not `2`, or a field above has the wrong type.
6. `ready` is missing, or a count is not a whole number from 0 to 4,096.
7. An entry of `updates` or `repos` breaks a text rule above. An entry out of the rules makes the
   whole file count as absent; a reader does not skip it and go on.

Then:

- Show the badge only when `ready.apps + ready.system > 0`. At zero, hide it.
- Build the badge text from the two numbers only. Never show a name, a version or a repository
  from the file.
- Never build a command, a path, a URL or a bus name from any value of the file. A click on the
  badge opens the store on its Updates screen by a fixed request: the D-Bus
  `ActivateAction("updates")` on `org.hyprnux.Store`.
- A file left from an older store (`version: 1`) reads as absent. The badge comes back with the
  next check.

When the store is not installed, its folder and file do not exist: rule 1 covers it, and the badge
takes no space.

## Shared cases

`updates-json-vectors.json`, next to this file, holds the format's rules as cases: each case is a
file's exact text, whether a reader must accept it and, when it must, the two counts it reads. The
store's tests read every case, and so must every reader's. A reader that disagrees with one case
has drifted from the format.
