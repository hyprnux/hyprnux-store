---
title: "Architecture"
---

# Architecture

The design of the Hyprnux Store, written before the code. It says what the store does in its first
version, how it is layered, how it runs package managers safely, and which choices are still open.
Contributors read it before touching anything that talks to a package manager or the network.

The store is an iced 0.14 application on `hyprnux-ui`, with one window titled `Hyprnux Store`
(Hyprland rules match the `Hyprnux ` prefix). It reads its settings from a JSON file that Hyprnux
Settings writes. Facts about Arch data were checked on 2026-10-01 against
`archlinux-appstream-data-20260910`, pacman 7.1 (libalpm 16) and the edition files in this repo.

The root helper boundary is decided (section 3, `docs/privileged-helper.md`), its commit in a
transient system unit included. AUR building (section 2a) follows `docs/privileged-helper.md`
section 9, which security reviewed. Native backends without a daemon (section 2a) wait for a decision. Everything else
is settled unless section 9 lists it.

## 1. Goals and non-goals (v1)

Goals: find an app in seconds (one search field, apps first, plain words); show apps, not packages,
with libraries, drivers, fonts and runtimes in a separate "System" area; one page per app, merged
across sources; macOS-level polish with editorial banners, screenshots and taglines; a "My toolbox"
assistant that helps fill the handful of everyday roles; novices never meet a terminal word, while
advanced users get the exact command, its output and the source one click away; every package
manager optional and detected at runtime; safe by construction (argv only, validated identifiers,
`pkexec` only where root is unavoidable, root never reads a user-writable path, test seams that
refuse).

Non-goals for v1: an own solver (pacman solves, previews included); partial upgrades, ever;
automatic system updates without a click; reviews, ratings, accounts, usage statistics or
telemetry; a global system rollback (only a minimal one-app downgrade, in the advanced phase); a
real apt backend (an honest stub only); AUR packages that depend on other AUR packages, and
third-party AUR helpers; a resident privileged service; online updates of the editorial data with
a key embedded in the app; AVIF and rasterized SVG screenshots; silent heuristic merges of similar
apps; firmware updates and hardware-driven driver choice (`hyprnux-droplet`'s job); editing
`pacman.conf`, mirrors or the gating config; screen reader support, which iced 0.14 lacks: the
limit is documented, keyboard navigation, visible focus and the text scale are required.

## 2. Layering

```
 +----------------------------------------------------------------+
 | UX layer   screens, toolbox, search, Basic/Advanced, wording   |
 | Catalog    Offering/App model, merge, classify, editorial      |
 | Planner    plans and jobs across backends, the job queue       |
 | Backend    pacman | Flatpak | AppImage | Snap | AUR | apt stub |
 | Seams      Exec  Elevation  Net  Bus  Watch                    |
 +----------------------------------------------------------------+
```

Each layer only calls the ones below; nothing spawns a process, opens a socket or reaches the
network except through a seam, and every seam has `Real`, `Fixture` and `Refuse`. Exec classifies
each call as **local read**, **network read** (`flatpak remote-ls`, `update --appstream`,
`remote-info`) or **mutation**; network reads follow `Net`'s policy and QA gating, so a run with the
network refused cannot go online through a child. `Exec` also has `StandIn`, which runs a sandbox's
stand-in programs (debug and test builds). `Bus` (zbus) covers notifications, logind,
NetworkManager (connectivity, metered) and the store's `org.freedesktop.Application` interface.
Planned, not built: `UnixHttp` (HTTP over `/run/snapd.socket`), the editorial `Media`, and a
timedate1 route on the bus.

### 2a. Backend layer

One module per package manager under `src/backend/`, with a free `detect()` each; today only
pacman (and the debug simulation) have a module. A backend exposes
only what it can do, as optional capabilities rather than flags plus "unsupported" errors. The
backends are native, behind these traits, with no PackageKit and no daemon (recommended, pending
the author with the root helper boundary): PackageKit's alpm backend would add a root daemon,
refresh the system databases outside an upgrade, cover neither AUR nor Flatpak in practice, and
hide the exact pacman command. We write and test each backend; every command stays visible.

```rust
pub enum Detection { Present(Arc<dyn Backend>), Absent(AbsentInfo), Broken(Missing), Disabled(DisabledBy), NotSupportedYet }

pub trait Backend: Send + Sync {
    fn source(&self) -> SourceId;
    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError>;
    fn fingerprint(&self) -> Result<DbFingerprint, BackendError>;   // what a plan now comes from
    fn local_catalog(&self) -> Option<&dyn LocalCatalog> { None }   // AppStream, package lists
    fn remote_search(&self) -> Option<&dyn RemoteSearch> { None }   // takes a CancelToken
    fn updater(&self) -> Option<&dyn Updater> { None }              // check_updates, plan_update(scope)
    fn installer(&self) -> Option<&dyn Installer> { None }          // plan_install, by name
    fn remover(&self) -> Option<&dyn Remover> { None }              // plan_remove
}
```

- Plans never change anything but may use the network and go stale, so each carries the database
  fingerprint it came from. The Planner, not a backend, executes a reviewed `Transaction` as a job.
- A `Transaction` lists packages added, upgraded and removed (with the provider pacman picked and
  every replacement), sizes, warnings (restart, new permissions, protected package) and `steps`:
  typed commands (program, argv, user or root). Advanced renders the exact command from that value;
  the root helper prints the command it actually runs, and a test compares the two. The model is
  persisted once with its raw output and reused by the Details pane and the history.
- The queue has a lane for root jobs and one per source whose steps run as the user. A running
  job holds its backend's `Arc`, so a registry rebuild (a manager came or went) never drops it.
- `Progress`: `Phase`, `Step { done, total }` (the step's index in the plan, whose command only
  Advanced shows), `Bytes` when known, `Line(text)` capped per job then `OutputTruncated`,
  `Cancellable(bool)`; pacman's download bytes, from inotify `IN_CLOSE_WRITE` in its cache against
  planned sizes, are planned: today only the simulation reports `Bytes`. Without a measure the bar
  is indeterminate, never an invented percentage.
  No report names a step's command: the plan carries the commands, and Basic's "See details" reads
  the `Transaction` (a test runs a multi-step plan and checks every report).

**Plan, review, confirm, execute.** A backend's `plan_*` returns a `Transaction`
(`backend/transaction.rs`, since the backend builds it) and changes nothing. The UI shows it for
review, Advanced with each step's command and, under it, each command that really runs
(`Step::details`): a pacman step is one run of the root helper (`HelperRun`), shown as the `-Syu`
to copy, with the keyring pre-step's download and install when it was planned, the download step
(`-Syuw`, the helper's private sync of the databases) and the commit (`-Su`), each from the argv
builder root gets. A Flatpak install is two runs, never the one command a person could type (Flatpak
takes no `--commit` to install): its `Step::details` are the download alone (`--no-deploy`) and the
deployment alone (`--no-pull`), the two argv the runner starts after it read the review again; any
other Flatpak step is its one command. On the click, the planner's `confirm` checks the plan's source and fingerprint
against the backend as it is now and returns a `ConfirmedTransaction`, the only value `execute`
takes; a stale plan is planned and shown again. `execute` (and `spawn_execute`, its job) takes it
by value and it is not `Clone` (a compile-time check), so one confirmation runs once. Only a
backend builds a `Step`, so a runner gets steps only from `execute`. `execute` runs the steps in
order through a `StepRunner` on a job thread and checks Cancel before each step. A job
(`planner/job.rs`) reports `Progress` then one result over a channel whose receiver is a `Stream`
the app maps to messages, so the planner stays free of iced. Only a backend builds a
`Transaction` and its fields are read-only, so the plan confirmed is the plan reviewed. A plan's
fingerprint is taken before its inputs are read; it is a sha256 over each input file's path and
`FileStamp` (`backend/stamp.rs`: device, inode, size, modification and change times, by `fstat`
without following a link, the stamp the sync index cache keys on too), so a database replaced by
rename or rewritten in place with the mirror's time and size still makes the plan stale. Calls that may use the network (`check_updates`,
`plan_*`, remote search) take the job's `CancelToken`. `plan_update` takes a scope (`All`, or
`Only` for a held-back app's own button); pacman refuses `Only`. In a release build the runner is
`PacmanRunner` (through the root helper) when pkexec and the helper are present, else `Refuse`;
`backend/sim.rs`, an in-memory backend, and its `SimRunner` exist in debug and test builds only
(`scripts/check-release-no-sim.sh` proves the release binary holds none of it).

For the real runner, later: it is reachable only through `execute` with a `ConfirmedTransaction`,
and it refuses `StepCommand::Sim` with an explicit match arm returning `Refused`, never a fallback.
A debug QA mode that wires the sim to the registry takes an explicit flag, shows a permanent
"Simulation mode" banner in the window, and is exclusive: every backend is simulated, `SimRunner`
is the only runner, no real runner is loaded, and a requested mode that cannot apply refuses.

**Capabilities.** The UI offers an action only when `Capabilities`, read from the accessors, says
so; the planner reaches a capability through `Registry::backend_for` or `require_*`, which refuse
with `NotOffered`. An Absent, Broken or Disabled source offers nothing; `Disabled` says whether
the person or the policy turned it off. The registry refuses a backend filed under another
source's id or a source given twice. The intended matrix:

| Source | Installed | Local catalog | Remote search | Updates | Install | Remove |
|---|---|---|---|---|---|---|
| pacman | local database | sync databases, AppStream | no | whole system only | root, through the helper | root |
| Flatpak | `flatpak list --user`, plus the system installation read from disk without `flatpak` | AppStream of the person's Flathub | no | all or some, the person's installation only | for everyone (`--system`, Flatpak's own polkit) for an administrator by default, else `--user`; never through the store's helper | yes, the person's installation; an app installed for everyone from its install's « Retirer » only |
| AppImage | `appimages.json` | no | no | with `.upd_info` | no (a dropped file) | yes |
| Snap | snapd | no | snapd, after a notice | yes | yes | yes |
| AUR (later phase) | foreign packages | no | AUR RPC | yes | built, then root | root |
| apt | Absent on Arch | no | no | no | no | no |

**Startup and detection** (`src/sources/`, iced-free). `sources::System::real()` is the one function
that pairs the real root `/` with the real process runner; the app's startup and the
`--check-sources`, `--check-updates` and `--check-catalog` runs
are its only callers, and under `cfg(test)` it panics before either half is made (tests build
`System::sandboxed`). At startup the app hands it to a thread (`sources::follow`) and goes on: the
thread starts the settings' watcher (`store.json` in `$XDG_CONFIG_HOME`, else `~/.config`, both
lock files), detects, sends
the result over a channel the app turns into an iced `Task`, and detects again each time the
watcher publishes new settings (`ConfigCell::wait_beyond`, a condvar the watcher wakes, no timer).
Detection walks the effective `sources.order` (a lock on it wins). A source switched off is
`Disabled` and keeps its place, since the Sources screen shows a card per manager: `Policy` when
its `sources.<id>.enabled` key is locked, else `User`, and nothing is looked for behind it. pacman
runs its own `detect`: a stat of `/usr/bin/pacman` and of `/usr/bin/pacman-conf`, a check that
`/var/lib/pacman/local` is a folder, `$XDG_RUNTIME_DIR` opened and checked (owner, mode). Flatpak,
AppImage, Snap, AUR and apt are `NotSupportedYet` until their backends exist: nothing is looked
for, so nothing claims a manager is there or not. Flatpak is detected by `FlatpakBackend::detect`
(see the Flatpak section of 2a): a debug build gets `NotSupportedYet`, an absent `flatpak` program
is `Absent` with no card and no error, and a present one is read. A rebuild keeps a present backend that stays
on (its `Arc`, its index, its watcher) and is skipped when neither the order nor a switch changed,
so a `Broken` source (pacman's `Missing::RuntimeDir`, say) is not retried until one does or the
store restarts.
The app keeps the last `SourcesUpdate` (the settings, whether they are followed, the registry or
why it could not be built); the app reads it for the source order, `updates.includeApps` and the
AUR switches, and the Sources screen reads what is present from it. Neither `update` nor `view` waits for it. A
watcher that cannot start leaves the settings read once,
and one that stops ends the thread with the last detection sent again as no longer followed.
**Processes**: detection runs none; pacman's index, with its one `pacman-conf` run (and one per
rebuild), starts when the window's catalog builder first asks for it, so a launch runs it. No
network.

**`--check-sources`** runs the same detection with no window and no Wayland, reads the settings
once (no watcher) and prints JSON: the effective order; the locks (`free`, `applied` with the file
and its keys, or `unusable` with the file and the policy error's code); which file fixes
`sources.order` and each switch; why `store.json` was not used and which keys had a bad value; per
source, `present`, `absent` (how to add it, as a kind), `broken` (what is missing), `disabled`
(`by` the `user` or the `policy`) or `not-supported-yet`. For a present pacman it builds the index
(`pacman-conf` once, the private copy written under `$XDG_RUNTIME_DIR`), then takes the files'
fingerprint now (`pacman-conf` once more), and prints the repository order with each repository's
`Usage`, both fingerprints (first 8 bytes, and whether they match), the entries per repository,
installed and names, the databases unread or read in part, the skipped entries, why the index is
stale and the age of a pacman lock. Its `"aur"` line is `"installed"` or `"not-installed"`, the
reading the window's AUR gate makes (opening folders and files, starting nothing), and
`"aurMissing"` lists the `install-aur` entry point's installed path when it is missing. Counts and
fixed words only: no package name, and no text a program or a database printed. Exit 0, or 1 when
the registry or the report cannot be built, whatever the AUR line says.

#### pacman

- **Read**: parse `/var/lib/pacman/local/<name>-<version>/{desc,files}` (no `%REASON%` = explicit;
  2081 packages read in 22 ms here) and the gzip tar sync databases, with a decompressed cap.
  Repositories and servers come from `/usr/bin/pacman-conf`. The `alpm` crate is not used (it
  targets libalpm 15): no library and no solver of our own,
  conflicts are cross-checked by hand, mutations run the pacman CLI in the helper.
- **Catalog read**: search, info and the installed list come from one in-memory index
  (`pacman/index`), built from the private copy of the sync databases and the local `desc` files.
  It holds one entry per package name, offered by the **first repository, in `pacman-conf`'s order,
  that `pacman -S name` looks in** (its `Usage` has `Install` or `Upgrade`) and that lists it, so
  `hyprnux-core` beats `extra` only when `pacman.conf` says so, never by the alphabet. An installed
  package carries its reason (`%REASON%`), its install date (`%INSTALLDATE%`), the package base it
  was built from (`%BASE%`, catalog reading only: a fault in it is a missing base, never the loss
  of the other facts, and the early check and the root helper's details never keep it) and its
  origin: the repository it is offered from, `Local` when no repository lists it, or unknown when
  that cannot be told. `foreign_facts` is `foreign` with each package's base and install date.
  - **A target is qualified only when sure.** `InstallTarget` is `repo/name` (`Pinned`, which only
    the index can build) or the bare name (`ByName`). It is pinned when the order is known, the
    repository is the first one listing the package and every repository before it was read. In
    any other case (the order cannot be read, an earlier database is missing, corrupt or over a
    bound, an earlier database had entries the reader skipped, the index is stale) it stays bare and
    pacman resolves it in its own order; Advanced says which case it was. A target is also bound to
    the files it was read from: the index keeps the fingerprint taken before it read, a target is
    qualified only while the files still have it (an index behind a change, or whose rebuild waits
    for `db.lck`, qualifies nothing), and a plan is stamped with that fingerprint, so it is refused
    once the files moved on. The one target not taken from the index is the keyring pre-step's
    `core/archlinux-keyring`: its trust root is Arch's, so it comes from `core` whatever an edition
    lists before it. A repository whose `Usage` has neither `Install` nor `Upgrade` is skipped:
    pacman's lookup by name skips it, while a `repo/name` qualified with it would install from it
    whatever its usage, so the index never pins to it and it never hides a later repository's
    package. Origin is `Local` only when no repository is skipped.
    With no known order, a name that several repositories list differently is shown without a
    version.
  - **One process, bounded.** `pacman-conf` (no argument: the whole dump, 1 MiB of stdout at most)
    runs through `src/process.rs`: a fixed absolute path, a fixed argv, a cleared environment
    (`LC_ALL=C`, `PATH=/usr/bin`), a timeout that holds even against a child that floods stderr,
    capped output, no elevation. The dump is parsed strictly: one line it does not accept, an
    unknown `Usage` value included, makes the whole order unknown. A test runner that has no answer
    refuses the call and never falls back to the real program, and a sandbox root is never paired
    with the real runner.
  - **Kept current by inotify, never a timer.** One thread follows `sync/`, `local/`, `pacman.conf`,
    `pacman.d/` and `db.lck` with `TargetsWatch`. A burst of events gives one rebuild; while
    `db.lck` exists the rebuild waits, and the lock's removal wakes it. A lock pacman never
    released (it was killed) would freeze the index silently, so the thread keeps the lock's own
    modification time each time it looks (no link followed, nothing read) and Advanced says the
    lists wait for another update, adding that the file may be left over once it is 30 minutes old
    (checked against the clock when the line is built, not by a timer). The store never offers to
    remove it and never does. A rebuild that fails, or one that ran while the lock was held, is
    marked stale (a failed one keeps the last index): nothing is qualified from it, and the reason
    shows in Advanced. A reader that can read the repository order the last build could not asks
    the thread for one rebuild (a socket the thread polls with the watch, not a timer). Unchanged
    databases are not parsed again.
  - **Search** is a linear scan over names and summaries folded once at build (lower case, Latin
    marks removed), every typed word must match, name matches first, at most 500 results.
    Budget: under 50 ms on about 15,000 packages. Measured in a release build on 15,000 synced and
    1,500 installed packages: a search takes 0.3 to 0.9 ms (median) and under 1 ms at worst; the
    first build takes about 150 ms and a rebuild that finds the databases unchanged about 15 ms.
    Rerun with `cargo test --release -- --ignored --nocapture pacman_index_benchmark`; in a
    release build it fails when a search takes 50 ms or more.
- **Update computation, without root**: a dbpath under `$XDG_RUNTIME_DIR/hyprnux-store/pacman/`
  holds a copy of the sync databases (seeded from `/var/lib/pacman/sync` with their mtimes, then
  refreshed from the network, below, which also fetches a database the system lacks) and a link to
  the real `local/`. Such a fetched pair stays while `pacman-conf` lists its repository with `Sync`
  (the update check's preparation, `RuntimeDbCopy::prepare_for_refresh`, prunes it otherwise, or
  when the order is unknown; a plan's preparation keeps it); once root's sync brings the system's
  own, the newer of the two pairs is kept, as for any database. The root helper never reads the
  copy: no source under `src/helper/` or `src/bin/` names it (a test holds that). A `PlanQuery` runs `pacman
  --dbpath <db> --logfile /dev/null -Sup --needed --print-format '%r/%n %v %s' -- <repo/names>`
  (removal: `-Rsp`, or `-Rp` for a change of version). It runs as the user through the process seam's `Query` (`Exec::query`): only
  the `Plan` stage makes one, its argv is checked against that stage's allow-list again, and it
  is bounded (60 s, 4 MiB of stdout, 64 KiB of stderr), the copy's `flock` held shared across the
  run. Each printed line is a change of the plan, with its repository, and the plan's root step
  carries the `outcome` the helper must announce for it (`ExpectedOutcome`).
  An empty system-update plan while a repository of the order has no database in the copy
  (`PacmanIndex::lacks_a_database`: the system never synced it, so `-Sup` passed over it) is not
  "up to date": it is the helper's `update` run with no line and an `outcome` with no line, the
  same verb, polkit action and password as any update. Only a review's click runs it (the local
  build's up-to-date check only reads it, and refuses). Its `-Syuw` fetches every list; when the
  sync then finds updates, the outcome differs, the app writes no `confirm` and the found plan
  comes back to be reviewed (step 6 of section 3). With every database there, an empty plan is
  still nothing to do, with no step. Since the refresh fetches the lists the system lacks, that is
  the usual case on a fresh install too, `/var/lib/pacman/sync` still empty (accepted: nothing is
  outdated, and the helper's first install or update syncs it with `-Syuw`). A plan with lines
  always goes through the helper's `-Syuw`, then `-Su`, however complete the copy is.
  Print mode needs no root and no lock, and never asks anything: it takes the first
  provider, evaluates no conflict and plans an `IgnorePkg` target without a word, so the plan
  alone cannot show those choices (see the next item). `/var/lib/pacman/sync` is never refreshed outside
  an upgrade: that state turns a later `pacman -S` into a partial upgrade. The window refreshes the
  copy itself (below) before each plan; offline, plans use the copy as it is (seeded from the
  system databases) and say "Up to date as of <date>".
- **The copy's refresh** (`net` feature) asks each repository whose `Usage` has `Sync` once, on
  the `Server` values `pacman-conf` prints, in order: `GET <Server>/<repo>.db` with
  `If-Modified-Since` set to the copy's mtime. A repository the copy lacks (the system never synced
  it) is asked the same way with no `If-Modified-Since` (`fetched`: about 9 MB for `extra.db`, once,
  conditional after that) and joins the copy's lists in the same check. A 304 changes nothing; a 200 older than the copy (a
  mirror behind) is ignored; else the new database takes the answer's `Last-Modified` as its mtime
  (now when it has none, and never later than now, so a date ahead of the clock never becomes the
  next `If-Modified-Since`).
  The next server is tried only after a failure another server could escape (not offline, a captive
  portal, an unusable proxy or a cancel), at most 10 per repository; a `file://` or query server is
  passed over. The body is written as is, never parsed by the refresh. Before anything is written,
  the repository's database `SigLevel` (`pacman-conf`'s; a level the reader cannot take counts as
  `Required`) decides the signature: `Required` and `Optional` fetch `<Server>/<repo>.db.sig` from
  the same server, never conditionally, and check it (`sigcheck::verify_db`): `/usr/bin/gpgv`
  against `/etc/pacman.d/gnupg/pubring.gpg` on sealed `memfd` copies of the very bytes then written,
  its status lines read as a whitelist, the primary key in a `/usr/share/pacman/keyrings/*-trusted`
  list (what `pacman-key --populate` signs locally: gpgv reads no trust database, so a key root
  added without signing it would pass otherwise; `TrustAll` gets the same rule, stricter than
  pacman, never laxer) and neither key in a `*-revoked` list, each list read by `HelperRoot`'s
  descriptor chain (no link, root's, not writable by others, at most 64 KiB). A 404 is `missing`
  for `Required`, and for `Optional` writes the database alone (the copy's old signature goes);
  `Never` fetches no signature and runs no gpgv. A refused signature (`stage: verify`, `missing`,
  `bad`, `untrusted`, `revoked` or `unavailable`), or one that does not come, keeps the old pair, is
  that repository's failure, and ends its round: no other server is asked. A taken pair replaces the
  copy's together or not at all.
  The scheduled check then makes one more call to the same servers, for the AppStream data; see
  **The AppStream data** below.
- **The window's refresh** (`net` feature, `PacmanBackend::refresh_copy`): the same
  round, from the same `pacman-conf` run and servers (an edition's gated mirrors included), a
  database the system lacks fetched too, with no AppStream call and no list read. The window asks it at its start (the first catalog), on
  entering Updates, and before each pacman plan (install, update, removal, Réessayer's replan),
  on the plan's own thread, then plans; never on a timer. NetworkManager is read first, by the
  update check's rule: offline, a captive portal, or a metered link while `updates.onMetered` is
  off open no socket, and the plan is made on the copy as it is, without a word. pacman's `db.lck`
  skips the round. One round runs at a time (`one_round`): a call while one runs waits for it and
  takes its answer. The live index follows the system's files, not the copy, so the backend
  remembers the copy's databases (their `FileStamp`s) as its last index read them; a refresh that
  finds them otherwise (replaced now, or by the daily check since) asks the watcher for one
  rebuild, the catalog builder publishes a new snapshot and what waits is read again: « Mettre à
  jour le système » shows as soon as the system is behind. The helper's own check stays the
  guard: a plan that still changed at the commit comes back to be reviewed (on the Flatpak card:
  the review of the new plan opens, never a failure).
- **The pair scheme**: both files are written in full to temporary files beside them (`O_EXCL`,
  `O_NOFOLLOW`, 0600, fsynced, the folders checked private again first); then, under an exclusive
  `flock` on `pacman/`, the signature is renamed into place, then the database, then the folder is
  fsynced. In between, the copy holds the old database with the new signature, which pacman
  refuses: never a new database with an old or missing signature. A repository without a signature
  loses the copy's `.sig` first. A writer killed between the renames leaves the database's temporary
  file, and the next seed takes that pair from the system again. A reader in another process takes
  the same lock, shared.
- **Install is always the `-Syu <pkg>` form.** The argv builders have one sync operation,
  `SyncInstall { targets: Vec<InstallTarget> }`. Its `argv()` renders `pacman -Syu --needed --
  <repo/names or names>` (no targets: the system update), the self-contained command for a human, shown and
  copied in Advanced; its `download_step` (`-Syuw`) and `commit_step` (`-Su`, no refresh, on the
  databases the helper installed itself) are the two argvs root really runs (steps 2 and 5 of
  section 3): together the same full upgrade, never a partial one. `download_step` takes a
  `HelperDbPath`, which can only be built from a validated `TransactionId` (lowercase hex, 16 to 64
  bytes) and is always `/run/hyprnux-store/<id>/db`: never a path from the app, never the user's
  copy. `PlanQuery` builds the print-mode plan. No builder
  can produce `-Sy` without `u`: the one private `Argv` constructor refuses it, and a unit test
  enumerates every builder output and proves it. The constructor also takes the builder's stage and
  refuses any option outside that stage's closed list (`docs/privileged-helper.md`, section 4).
  Basic counts what comes with the app: "Flatpak and 32 system updates"
  (« Flatpak et 32 mises à jour du système »). The per-package plan shown before the click is a labelled estimate; the result shows
  the list that was really installed.
- **Choices pacman would ask** refuse with a plain message, never answered silently. Print mode
  never asks (it picks the first provider, skips conflicts and accepts ignored targets without a
  word), so the questions are read where pacman really asks them:
  - the transcript of the download step (step 2 below) is analysed by the helper before the point
    of no return: a provider menu, an unresolvable dependency, a corrupted cache file or a key
    import refuses the plan, and nothing is installed. Replacements are shown, not refused.
    Anything that ends like a prompt and is not recognised is refused as an unknown question;
  - **a key import** is turned into a refusal before it happens: the download step passes exactly `--ask 64`
    (`ALPM_QUESTION_IMPORT_KEY`, answered No instead of its default Yes), so a missing key stops
    the run before anything is imported. The refusal never advises a command: it says the Store
    never imports a key itself (the keys come from the keyring pre-step, section 2a). Recorded on pacman 7.1: the question
    line is still printed on stdout with its key and uid, stderr says `error: required key missing
    from keyring`, the exit is 1, and the rest of a clean run is byte-identical. The commit step
    has no `--ask`;
  - **early conflict detection** is a GUI-side planner check, unprivileged and pure, run at the
    preview (`early_conflict`). It refuses only on a sure direct conflict, by name or by `provides`,
    between a target or a package of the print plan's closure and an installed package that the
    plan neither replaces nor upgrades, read in both directions as pacman does: the incoming
    `%CONFLICTS%` against the installed names and `%PROVIDES%`, and the installed `%CONFLICTS%`
    (local database) against the incoming name and `%PROVIDES%`. A `%REPLACES%` entry of any
    incoming package clears the installed one it names, constraint or not (wider than pacman, whose
    replacers match the name only: when unsure, nothing is refused). A conflict carrying a
    version constraint (`<`, `>` or `=`, before any `": "` description, as libalpm cuts it) never
    refuses, the version being left to pacman (the `vercmp` port serves the keyring pre-step only);
    nor does anything not understood, nor a plan in
    which two incoming packages conflict with each other (pacman may drop one before it looks at
    the installed ones). The reason in brackets is left out when it is either package's name, as
    pacman words it. The answer is `Result<Option<Refusal>, EarlyError>`: an error (a database
    it cannot read, a plan package the copy lacks or lists at another version) is logged at info
    level and treated as no refusal, and the commit-time guard below decides. Its readers (`syncdb`)
    take the sync databases from the user's private copy, never `/var/lib/pacman/sync`, as
    `.db.tar.gz` only (found by magic bytes; zstd, xz or anything else is unsupported), in memory,
    nothing extracted (`clippy.toml` bans the `tar` crate's extraction methods): only a regular
    `<dir>/desc`, whose `<dir>` is `<name>-<version>`, is read. libalpm and the `tar` crate must
    agree on the entries, so a GNU long name or link, a pax or Solaris extension header, a sparse,
    device or other special entry, a folder or link with data, and any `<dir>/depends` or
    `<dir>/files` (libalpm merges those, `%REPLACES%` included) make the whole database
    unsupported, which defers. A `desc` header is only recognised at the top level (after a blank
    line), as libalpm reads a list up to its blank line: a header-shaped line inside a section
    makes that `desc` unusable. Every input is bounded (compressed 256 MiB, decompressed 256 MiB,
    200,000 entries, 64 KiB per `desc`, 1 KiB per line read, 8,192 items per list, 1,000,000 list
    items per index, 500,000 packages, 64 databases) and a bound hit is a typed error; the local
    database is read from `/var/lib/pacman/local` without following a link. Accepted false
    negatives, all caught by the guard: version-constrained conflicts, conflicts between two
    incoming packages, conflicts that appear through a choice pacman makes later, file conflicts,
    and the replacements the check counts and pacman does not (a replacer naming a provision of
    the installed package, a constraint the installed version fails, `IgnorePkg`, a repository
    without the `Upgrade` usage). The caller runs it off the UI thread (about 36 MB to
    decompress; `early_conflict_cached` keeps the parsed sync index in a `SyncIndexCache`, keyed on
    the copy's database files: identity, size, mtime and ctime, so a refresh re-reads it, and a key that
    cannot be taken reads without caching); `Ok(None)` and `Err` are "not known", never relax the commit-time guard or
    change the guard's answers, and are never passed to the helper;
  - the other conflicts only exist at the commit's preparation (`-w` switches the check off), so
    they refuse late, with nothing installed: "Nothing was installed. What was downloaded is kept
    for next time." Advanced shows the conflict and, since root had installed the validated
    databases by then, says to use "Update the system" first (a lone `pacman -S` on refreshed lists
    is a partial upgrade). No command is offered: the review's Basic names what is in
    the way, "Remove X first, then try again." with "View X" to that app's page (its own Remove and
    review), or "X is part of the system: the Store does not remove it." when X has no app page. Accepting a conflict from Advanced (a libalpm hook, owned by the security review) is
    a later-phase item (phase 8);
  - `IgnorePkg` and `IgnoreGroup` are checked separately against the targets (pure function), since
    the download step accepts such a target silently;
  - what pacman answered itself during the commit (a provider it picked, an ignored target it
    installed, a replacement, a key it imported) is a report, not a gate: Advanced shows "pacman
    chose X";
  - Basic shows one simple sentence; Advanced lists the candidates, the default one and the
    reason. The default provider is listed. Optional dependencies are never installed in v1 (a test
    proves no argv builder adds them), only listed in Advanced.
  The parsers are pure functions over captured stdout, stderr and exit status (never merged: the
  `error:` lines glue onto the question line), in `src/backend/pacman/questions/`. They cap bytes,
  lines and line length, strip escapes and NUL, and take names only through the `ident` parsers, so
  a package named like a question cannot create one. They read pacman 7.1's C-locale wording, and
  whoever starts a run sets `LC_ALL=C` itself: the process seam, the helper at the download step and the
  commit runner. They also fail closed on output they do not recognise: a successful run must show
  its confirmation ("Proceed with download?" at the download step, "Proceed with installation?" at the
  commit) or "there is nothing to do", else it is refused as unrecognised (at the commit, where the
  system has already changed, the report is marked incomplete instead).
- **Outdated keyring.** When the download step refuses for a missing key, the store may offer a consented
  pre-step that installs only `core/archlinux-keyring`, once per transaction. Only the helper's own
  transcript of its download step makes a transaction eligible. Before offering it, the helper reads
  the package's entry from its own download databases (never the user's copy) and refuses unless:
  it is listed in `core`; `%FILENAME%` is a plain `.pkg.tar.zst` file name for that version;
  `%PGPSIG%` is bounded base64 and `%SHA256SUM%` 64 lowercase hex digits; the keyring is installed
  and the offered version newer (`vercmp`, a port of libalpm's); every `%DEPENDS%` is met by the
  local database; no `%CONFLICTS%` touches an installed package in either direction, and no
  `%REPLACES%` names one. The window asks with one button, « Mettre à jour les clés », and a few
  words under it; Advanced says in words what root does, never a command. Only the click consents:
  the client writes `keyring_consent` with the sha256 of the offer's exact line, once, and uses
  nothing else of the offer but its transaction id. Cancel, a closed window or the helper's own
  15-minute wait end the run with nothing changed; a headless run, which cannot ask, ends on the
  offer. After the keyring's install the update is planned again, and a plan that differs from the
  reviewed one is still « Voir le nouveau plan », a second click. After consent, under the same authorization as the update, the helper runs `pacman
  --dbpath <its db> --cachedir /run/hyprnux-store/<id>/cache -Sw --noconfirm --ask 64 --
  core/archlinux-keyring` (no refresh; the download is signature-checked as any `-S`). It then
  checks the file it fetched: opened without following a link, a regular root-owned file not
  writable by others, sha256 on the same handle within a size bound, then its `.PKGINFO`, read on
  that handle, must give the entry's name, version and relation lists. That last check is the one
  a plain `-S` makes and the `-Sw` then `-U` split skips: the databases are unsigned, so without it
  a mirror could pass an old, validly signed keyring off as a newer one, or hide a dependency. The
  helper writes `<file>.sig` from `%PGPSIG%` (exclusive create, no link followed, 0644, then renamed)
  so the install really verifies the signature against keys already trusted, then runs `pacman
  --noprogressbar -U -- <cache>/<file>` under the commit guard (section 3); the update is then
  planned again. The store never imports a key: `--ask 64` answers no at the download, the guard
  answers no to any key prompt at the install, and only the package's own install script runs
  `pacman-key --populate`. Any failed condition, or a second key refusal, ends with a plain
  sentence (the keys could not be updated, were updated, or it is not known) and « Réessayer »;
  no command is ever shown. A future Hyprnux repository key must already be in the keyring,
  shipped by a package the ISO installs.
- **Broken keyring, current package** (`docs/privileged-helper.md` section 7, step 4b).
  When the key is missing while `archlinux-keyring` is already current (`core` lists the installed
  version), a newer package cannot help: the keys the installed key packages ship are missing from
  pacman's keyring. In that case only, the helper offers instead a repair, the run's one keyring
  offer, asked with the same button and hint; Advanced says in words that the keys are reloaded
  from the installed key packages, checked by the system, never a command. Before the offer, root
  checks both key packages installed, pacman's keyring set up (the store never runs `--init`),
  `pacman -Qkk` of both packages, each package's three files read by descriptor and parsed to a
  strict shape, and, by `gpg --show-keys` in a throwaway folder, every trusted fingerprint a
  primary key; a file that fails any of these is `keyring_files` (nothing changed, exit 6). The
  consent (`keyring_consent`, the sha256 of the exact `keyring_repair_offer` line) leads to the
  commit unit, where the runner takes `db.lck`, checks everything again and
  must seal the very line consented to, then runs `pacman-key --populate archlinux hyprnux` (a
  constant argv, the one key run of the store, what the packages' own install scripts run) and
  the check `hyprnux-keyring` ships, for each package. A check that still fails is
  `keyring_uncertain`, shown as a sentence; there is no retry, and a bad database signature is
  never repaired. The helper's protocol major went to 2 for it: a store still open on protocol 1
  gets the version refusal and asks to be restarted.
- **Live updates**: the system updates while running, including Hyprland, Mesa, the shell and the
  store itself. Every prompt comes before the commit, then the result says "Log out to finish" or
  "Restart to finish" when needed (restart detection below). Offline updates are a later option,
  for Enterprise.
- **Mutations** go through the root helper (section 3). Installs name `repo/name` from the chosen
  Offering, so a third-party repo above `extra` cannot substitute its package; groups are refused.
- **Disabled repositories**: no `pacman.conf` editing in v1. Steam shows "Not available: the
  multilib repository is turned off" with a link to the Settings page that turns it on.
- **Editions**: the store never passes `--config` or a server to the real pacman. Pro and Enterprise
  gate `[core]`, `[extra]` and `[multilib]` through `/etc/pacman.d/hyprnux-gated` (shipped off for
  now, described with the editions' update gating), so the store sees the gated snapshot by itself. Where useful
  the store says "Flatpak, AUR, AppImage and Snap apps are not held back by your edition."
  That sentence is a fact, not a promise to fix: the 7-day (Pro) and 30-day (Enterprise) delay is a
  property of the pacman repositories, so a Flatpak app comes from Flathub at Flathub's pace in
  every edition. The store adds no edition lock on Flatpak (see Flatpak, "Editions", below).
- **Do not reuse** `hyprnux-droplet`'s pacman wrappers (`PATH` lookup, no `--`, no timeout).

#### AUR

AUR building is **off by default in every edition**. The user turns it on in Settings' Advanced
level (« avancé : construit sur votre ordinateur des logiciels non relus par Hyprnux »), and an
administrator can lock it off. The recipe is built **under the person's own account**, never as
root, after a mandatory review of every recipe file; root only installs the finished file, after a
confirmation that names it and a password. The whole design (the review, `makepkg` under the
person, the built file read without following a link, `install_local`) is
`docs/privileged-helper.md` section 9, and it needs the `hyprnux-store-helper-install-aur` entry
point. With `sources.aur.confirmEachInstall` on (the default) a plain warning comes first, every
time Install is pressed, before the recipe is downloaded.

- **Read**: when AUR is on, the metadata archive `aur.archlinux.org/packages-meta-ext-v1.json.gz`
  (14.3 MB, ETag) is fetched on update checks and indexed locally under a decompressed cap. Search,
  signals (votes, popularity, maintainer, out-of-date, submitted, modified), dependencies and
  `Provides` come from it, so no search term or package list is sent. RPC v5 `info` confirms the
  latest version at review time; its `URLPath` gives the snapshot.
  Search never uses RPC search (it sends every keystroke). Community apps appear in search in Basic
  and in Advanced when AUR is on (`sources.aur.enabled`), after every other result, each with the
  community badge; with `sources.aur.browse` alone they appear in Advanced only.
- **Shown (built)**: the AUR's apps are shown when `sources.aur.enabled` or `sources.aur.browse` is
  on, one value computed in one place (`EffectiveConfig::aur_shown`): `enabled` shows them, and
  `browse` (off by default, Advanced only in Settings, lockable) shows them read only, to see
  without being able to install. The exception is an administrator who locked `browse` off: the
  AUR stays hidden even with `enabled` on (an unusable lock file locks every key to its default,
  which shows nothing; a locked `enabled` leaves `browse` as it is). The one value decides the
  archive's fetch and its consent proof, the catalog's reading of the archive, what search and
  the app page show, the community versions (together with `enabled`) and the community updates
  (together with `enabled`). Installing, the review and every guard depend on
  `sources.aur.enabled` alone: `browse` shows, nothing more: no install, build, update or
  automatic action comes from it. Turning `enabled` on or off while the store runs is a detection
  like any other: the archive's check starts (or the apps go), with no timer. When `base-devel`
  is known not to be installed (pacman's rows), an AUR app's page says before any press that the
  build first offers to add some tools; the install's own question (step 1 of the build) adds
  them in the same gesture, with its password prompt.
  - *Why the archive and not RPC search*: nothing is sent while the person types; one `GET` a day
    at most, of a file every client gets alike; the search runs locally. The AUR learns that the
    archive was fetched, never what was searched or viewed.
  - *Fetch* (`src/aur/fetch.rs`): only while the AUR is shown (its proof read again when the request
    runs), from `--check-updates` unless `updates.mode` is `off`, at most once in 22 h. The window
    runs the same stage (`src/aur/check.rs`: same proof, NetworkManager route and cache, on a
    thread, no process) when the AUR turns on to be shown, and at startup when it is shown and no
    archive is kept; meanwhile the search and the app page say the catalogue is loading, or, if it
    failed, a calm line with « Réessayer » (the fixed cause in Advanced), at the levels that see the
    AUR's apps. An archive kept that will not show
    fails the same way: the catalog read it and refused it (`unread`), or the catalog is gone
    (`catalog`). One at a time: the window starts
    none while its own runs, and an `flock` on `aur/` makes a second fetch wait, then find the
    archive recent. One `GET`
    of `https://aur.archlinux.org/packages-meta-ext-v1.json.gz` through the `Net` seam: strict TLS,
    that host only, a redirect to another host or to `http` refused, no cookie or credential,
    15 s connect and 60 s stall timeouts, `If-None-Match` with the kept version. Off: nothing is
    read, fetched or written. A 429, a 5xx, a refusal or a body refused keeps the archive kept.
  - *Bounds* (`src/aur/archive.rs`): 32 MiB of gzip; 256 MiB of JSON, counted as it inflates,
    the archive refused whole past it (a gzip bomb stops there); 200,000 entries; per field a
    name of 255 bytes, a version of 128 (printable ASCII), a description of 2 KiB, a URL of
    1 KiB, a maintainer of 128, 32 licenses or keywords of 128 each, dates up to 2100.
  - *Untrusted input*: typed serde visitors stream the array, one entry at a time; unknown fields
    are skipped by `IgnoredAny`, no `serde_json::Value` is built. A malformed entry is dropped and
    counted; broken JSON refuses the archive. Text is plain (controls and bidi marks become spaces),
    the upstream address is kept only as an `http`/`https` URL and shown as text, never a link.
    No field ever reaches a command, a path or a shell.
  - *Advisory only*: the archive is not signed by the AUR. It is a search index, never a trust
    source: its votes, popularity and maintainer are its words, each app says « Communauté, non
    vérifiée par Hyprnux », and nothing installs from it (« Installation depuis l’AUR : bientôt »).
  - *Kept* in `~/.cache/hyprnux-store/aur/` (0700; the archive and `state.json`, 0600, written
    beside and renamed in, read without following a link, refused if another user's or writable
    by others). The catalog follows the archive's name by inotify; with the setting on, an
    Advanced search lists the apps that match after the system's own results, under their own
    heading, with the generic icon. Basic never shows them, and off they are dropped.
- **Tracked**: the packages the store installed, in
  `$XDG_STATE_HOME/hyprnux-store/community-installs.json` (name, version, AUR base, commit, time).
  Another foreign package is `Elsewhere` or `Excluded` (see Updates).

- **Reviewed** (`src/aur/recipe.rs`, `snapshot.rs`, `recipes.rs`): Install on a Community app,
  with the AUR switch on, fetches the recipe of its base and of each AUR package it needs as cgit
  snapshots (`aur.archlinux.org/cgit/aur.git/snapshot/<base>.tar.gz`, one `GET` each, at most
  nine), unpacks them in memory and plans the build (`src/aur_recipe/`). A snapshot is refused
  whole past 4 MiB of gzip or 2 MiB of files counted as it inflates, past 32 files or 256 KiB per
  file, or with a link, a device, a subfolder, a path outside `<base>/`, a name a build does not
  take, or no `PKGBUILD` or `.SRCINFO`; nothing is written from it but the files themselves. Each
  reviewed recipe is kept in `~/.cache/hyprnux-store/aur/recipes/<base>/` (0700, files 0600);
  Build reads each file again without following a link and sends it only while its sha256 is the
  one reviewed. No recipe code runs in the app, and root checks everything again. The commit
  git's pax global header names (`comment=`, read only as exactly one record of 40 lowercase hex
  digits, else none, never a refusal) is kept as data on the snapshot, then on the node
  (`LocalNode.commit`) and on the package's confirmation (`PackageAsk.commit`); nothing is
  decided or sent to root from it.

**Building and installing** (`src/planner/local_runner/`, `src/aur/local/`), in this order:

1. The warning (only with `sources.aur.confirmEachInstall` on), then the recipe's review: every
   file shown in full, Build stays off until each was opened.
2. The repository dependencies the recipes declare (`depends`, `makedepends`, `base-devel`) are
   planned and shown as their own question (with the updates that come along), then installed
   through the usual install verb (one password).
3. For each AUR package in dependency order, `makepkg --noconfirm --noprogressbar --nocheck
   --cleanbuild -f` runs as the person (no root, no `-s`) in
   `~/.cache/hyprnux-store/aur/build/<base>/`, its output in `~/.cache/hyprnux-store/aur/pkg/<id>/`,
   through the process seam. A missing signing key is a clear refusal.
4. The built file is opened without following a link (a regular file, bounded size, one file per
   expected package), hashed, and its `.PKGINFO` and `.INSTALL` read. The store then shows its
   name, version, fingerprint and, when there is an `.INSTALL`, that root runs its scripts.
   **This confirmation comes before any authentication and cannot be switched off**; Advanced
   shows the exact `makepkg` and `pacman -U` commands.
5. The helper's `install_local` entry point takes the file's bytes (the fingerprint shown is the
   fingerprint of the bytes sent) and installs it with one `pacman -U`.
6. The build folders and the run folder are removed.

**Changing an app's version to the community's** (`LocalJob::replacing`) runs in the same action:
steps 1 to 4 as above, each built package confirmed, and nothing removed yet. Then, read-only,
the run refuses what would fail: a name to remove that is not the app's, is a built package's
name or is named (without its version) in no built package's `provides` or `conflicts`, a built package the protected list covers (its name, `provides`, `conflicts` or `replaces`),
or a system not up to date (an update plan that is not empty). Then the removal is planned (the
app's packages and what pacman removes with them, the protected list checked again) and asked as a
removal's review, « Retirer et remplacer »; any other answer removes nothing. The removal runs
through the usual remove verb (one password), then the confirmed packages are installed from the
files already open, as in step 5 (a second password). A cancel after the removal is honoured before
the install and the app then says it is no longer installed; the built files go with the run, so
installing again prepares the version again. The sandboxed AUR runner has no removal at all: its
job cannot name packages to remove.

The app's own network stack downloads only the AUR metadata and the recipe snapshot; `makepkg`
fetches the sources the recipe declares, as the person. Cancelling after the repository
dependencies were installed leaves them installed.

**The honest limits.** Nothing isolates the build: the recipe's code runs as the person, who
reads it first. The package installs as root: its files land in `/usr`, its `.install` script runs
as root. Installing an AUR package gives its author root, and the store says so ("Community, not
checked", « Communauté, non vérifiée »). The defenses are the review, the label, the confirmation
before the password and the helper's own check of the file. The sums a recipe declares are
verified by `makepkg`; a `SKIP` sum is not checked.

#### Flatpak

Flatpak is a source of its own in the person's account. The decisions below are written once here;
the code is `src/backend/flatpak/`, `src/planner/flatpak_runner/`, `src/sources/flathub_offer.rs`,
`src/app/flathub_flow.rs` and `flathub-file/`.

**The CLI, not libflatpak.** The store runs the `flatpak` program; it links nothing of libflatpak,
glib or ostree.

- *Why.* Separation: a C library with its own threads, signals and file handling stays out of the
  store's process, and no FFI is written. Bounds: every call goes through `Exec` with an absolute
  program, a typed argv checked again against its shape, `LC_ALL=C`, explicit columns, a timeout and
  a capped streamed read, the same contract as pacman. One seam: `FixtureExec` and `Exec::Refuse`
  (a debug build refuses to start a real `flatpak`) cover every Flatpak call, and no test can reach
  a real one.
- *Cost.* A `flatpak` without a terminal prints nothing usable as progress, and the store never
  parses its text for one. The progress of a Flatpak step is indeterminate, and it can be
  cancelled only before it starts (`Progress::Cancellable(false)` once running). The review and
  the result still tell what changes and what happened.
- *The alternative.* libflatpak on a worker thread would give byte progress and cancellation, at the
  price of an FFI, a native dependency and a second way to run things that the seam does not
  cover. It is not built; it would be revisited only if the indeterminate progress proves too poor.
  The choice rests on these reasons, not on a measured spike.

**`--user`, except an install for everyone.** Every argv that changes something (`install`,
`uninstall`, `update`, `remote-add`, `remote-modify`, `remote-delete`) carries `--user`, except the
system runs of an install for everyone below. A test builds each form and checks it. There is no polkit rule of
Hyprnux's, no `pkexec` and no store helper for Flatpak.

**For everyone.** `sources.flatpak.scope` is `system` by default (Settings › Store ›
Sources, « Installer les apps pour : Tout le monde / Seulement moi », outside Advanced). An install
is then for everyone when the account is an administrator's and the review's box « Seulement pour
moi » stays unchecked, and the review then says « Pour tous les comptes de cet ordinateur » under
the box; otherwise it is the person's, and a standard account reads « Seul un compte
administrateur peut installer pour tout le monde. » under a greyed, checked box.

- *Administrator.* `src/admin.rs`: the account's **name** has `wheel` in its group list
  (`getgrouplist(name, primary gid)`), polkit's own `isInGroup` rule on Arch; never the process's
  `getgroups()`, which misses a `wheel` added since the login. Injectable (`Accounts`); a test
  build reads no real group.
- *The runs.* `FlatpakArgv::System(SystemRun)` wraps a person's form and swaps `--user` for
  `--system`, in the same place, once; `--installation` stays refused. Only the install (its pull
  and its deploy), the removal, their reads (`remote-ls`, `remote-info`), `AddFlathub` and the reviewed update with its two reads (`ListUpdatesOf`, the updates of ONE named
  remote, and `info --show-metadata`) have one. The list of every remote's updates, the AppStream
  refresh and the person's own lists have none, and the automatic updates refuse any system run
  (`autoupdate::install::stdout_of`): automatic updates, the catalog and a person who said « Pas
  maintenant » can never reach the system installation or Flathub for it. The write goes through Flatpak's own helper and polkit
  (`org.freedesktop.Flatpak.app-install`, `runtime-install`, `app-uninstall`, `configure-remote`,
  Arch's rule for `wheel`). With that rule and `--noninteractive`, the install and the removal ask
  for no password: the store's own confirmation window is the only guard for an administrator, and
  only `remote-add` (`configure-remote`) can ask for one. A refusal (`not allowed for user`,
  `Authorization error`) and a standard account's attempt (refused before any run) end in one fixed
  sentence.
- *Flathub for everyone.* Only from the checked file: when the system has no remote `flathub`, the
  runner checks `/usr/share/hyprnux-store/flathub.flatpakrepo` as for the person's add and runs
  `remote-add --system --if-not-exists --from` before the install (it reads the commit from the
  system Flathub); a system `flathub` that is not Flathub, unsigned or off means no install for
  everyone, never a repair. The review knows this when the plan is made
  (`FlatpakBackend::everyone_adds_flathub`, carried by `ForWhom::Everyone`'s `adds_flathub`) and
  says « Flathub sera aussi ajouté pour tous les comptes de cet ordinateur. » then, and only then:
  not when a usable system Flathub exists, not with the box checked, not for a standard account,
  not for a removal. It only displays; the runner decides again from its own read of the system.
  When the system's `flathub` cannot be used, the review falls back to the person's own
  install and says so: one grey line in Basic (« Pour vous seulement : la source pour
  tout le monde est inutilisable. »), and in Advanced the reason the
  store can tell apart (`EveryoneRefused`: the system `flathub` at another address, unsigned, off,
  or an app that is not Flathub's), with no box. An app that is not Flathub's has its own Basic
  line, since the source is fine: « Pour vous seulement : cette app ne vient pas
  de Flathub. ». The grey lines under the box, for every form of who an install
  is for, come from one function (`ForWhom::lines_under_the_box`). Display only: no new
  run, no new read.
- *What is read for it.* The system installation is read from disk, by descriptor from the trusted
  root (`/var/lib/flatpak`): owner uid 0 and no group or other write at every level, no link
  followed, nothing read where an account can write. The commit pulled (the review's `X`) is read
  again just before the deploy; another one is a new plan to confirm. After the deploy, the active
  commit must be `X`: otherwise the end says so, shows what is installed and offers « Retirer ».
  « Réessayer » on that removal keeps its installation: it is asked again for everyone, from the
  system's remote, never as the person's own copy.
- *Updates.* The automatic installs touch the person's installation only: system apps' updates
  are never installed on their own. The Updates screen lists them for an
  administrator's account and « Tout mettre à jour » takes them after the review (see Updates in
  section 4); the system catalogue is still not listed.

*Why.* The research behind this design (read from flatpak 1.18.4's code and
Arch's package) found that this flatpak imports `/usr/share/flatpak/remotes.d/flathub.flatpakrepo`
as a **system** remote, in the `default` installation only, the first time any process opens the
system repository. On a normal account the root system helper does it for any active local user
without a password. The `--user` installation is never concerned. Three common actions trigger it:
launching any Flatpak app from its menu entry (the exported launchers run `flatpak run` without
`--user`, so they open the system installation, even for an app installed with `--user`), opening
Settings' Flatpak page (`remotes --system`, `list --system`), and starting GNOME Software. Once
imported and removed, the remote does not come back (`xa.applied-remotes`), and a copy under
`/etc/flatpak/remotes.d` does not mask the `/usr/share` one in 1.18.4, whatever the manual says.
A store that stays on `--user` triggers nothing; the file is why the next point exists.

*Still to prove.* The finding comes from reading the code, not from running it. On a fresh
installation, once `NoExtract` is in place, the proof is: `flathub.flatpakrepo` absent from
`/usr/share/flatpak/remotes.d/` and `/etc/flatpak/remotes.d/` (checked without starting `flatpak`),
the store started once, `flatpak remotes --system` empty and no `[remote "flathub"]` in
`/var/lib/flatpak/repo/config`. Until then this part is a design claim.

**The file, and the image's `NoExtract`.** Arch's `flatpak` package ships that remote file, so the
distribution's `pacman.conf` files (each edition's and the ISO's) carry
`NoExtract = usr/share/flatpak/remotes.d/flathub.flatpakrepo` (set by the Hyprnux OS image:
nothing of the store touches `pacman.conf` or the ISO's package lists). Consequence: on a Hyprnux
installation the file is not there, and the source of `remote-add --user` is a copy the store ships.

- `/usr/share/hyprnux-store/flathub.flatpakrepo`, installed by the store's PKGBUILD from
  `data/flathub.flatpakrepo` (an exact copy of Arch's file), outside every `remotes.d`. The path is
  one constant, `FLATHUB_FILE`, in the shared crate `hyprnux-flathub-file` (`flathub-file/`).
- The store runs `flatpak remote-add --user --if-not-exists --from -- flathub <FLATHUB_FILE>`.
  Before each run it checks the file with the crate's reader, the one Settings also uses: walked by
  descriptor from `/`, root-owned folders and file without a link or write access for others,
  at most 16 KiB, one `[Flatpak Repo]` group, `Url` exactly `https://dl.flathub.org/repo/`, a
  non-empty `GPGKey`. A refusal is `AddFlathubError::File`, and nothing starts. Flatpak reads the path
  again afterwards; the window is closed because the file and every parent belong to root and no
  one else can write them: what is checked is what is read.
- `flatpak` is not a dependency of the store, of `hyprnux-desktop` or of an edition: the store keeps
  its optional dependency and the ISO's package lists bring `flatpak`. An existing
  installation therefore has a store without Flatpak, which is the next case.
- Settings keeps its own copy of the reader until it moves to the shared crate (not blocking); both
  carry the same constant, and a test of the crate checks its literal value.

**Detection and the consent matrix.** `detect_flatpak` returns `Detection::Absent` when the
`flatpak` program is missing: this is "package absent", the same rule as any absent manager, with
no Flatpak source shown in Basic (Advanced says "Flatpak is not installed") and no error; the
card offers to turn Flatpak on (below). Otherwise `detect::flathub_state(user, system)` gives a `FlathubState` from the user
remotes (`flatpak remotes --user`, columns explicit) and the system ones (the disk read below). A
remote is Flathub when its URL is exactly `https://dl.flathub.org/repo/` (one trailing `/` ignored)
with GPG on, whatever its name.

| State | First-launch card | "Add Flathub (recommended)" | Catalog |
|---|---|---|---|
| `flatpak` absent, the system's apps installable | yes, "The Store installs Flatpak and adds Flathub for you." with "Turn on Flatpak" | none until Flatpak is installed, then the chain below | no Flatpak Offering until then |
| `sources.flatpak.enabled` off by the person, or locked by the administrator | none; no network command | none | none |
| debug or test build (`Exec::Refuse`) | none (except `--qa-flathub`) | none | none |
| Flathub in the person's installation (`User`) | none | none | the person's Flathub |
| there, but disabled (`UserDisabled`) | none | none | none from it; Advanced says "Flathub is turned off" |
| nowhere (`Nowhere`) | yes, the standard text | `AddFlathub`, read the remotes again, then refresh AppStream | after the add |
| only in the system installation (`SystemOnly`) | yes, "already there for the whole computer; adding it for you lets you install without a password" | the same `AddFlathub --user`: another installation, not a duplicate | after the add; the system remote is listed "For the whole computer", no action |
| a user remote named `flathub` that is not Flathub (`Foreign`) | none | never (the name is taken) | its Offerings, labelled with its name, never the main one; Advanced: "A source named flathub is not Flathub" |
| answer recorded as `declined` | none | none | none; Advanced has "Add Flathub", same flow and check |
| answer `added` but the state is no longer `User` | none (the decision stands) | none | none; Advanced has "Add Flathub" |

The card is the same in every edition. It shows two buttons; nothing is added before the main one
is pressed. "Add Flathub (recommended)": add, then record `added`. "Not now": record `declined`,
run nothing.
Escape, the close button or a crash writes nothing and the card returns at the next launch. Under
`--qa-flathub` (debug builds only) "Add Flathub (recommended)" adds and writes nothing: the card
closes and a line over the page says "Simulation: nothing is added." The text says the apps of
Flathub are not checked by Hyprnux; in Pro and Enterprise it adds that they are not held back 7 or
30 days.
If the add fails, the failure is typed and nothing is swallowed: the remotes are read once more
(a failed run can come after the source was written). Flathub found as `User` takes the path of an
add that worked; found as `Foreign`, the not-Flathub path; anything else keeps the card with
"Flathub could not be added. You can try again.", which says nothing about what was changed, and
nothing is written. If the remotes read after the add do not give `User`, the answer is recorded
as `added_unverified`, an alert says the source added is not Flathub, and no catalog is read.

**Turning Flatpak on from the card.** Without the `flatpak` program the card keeps
its title, body and "Not now", adds "The Store installs Flatpak and adds Flathub for you." and its
main button is "Turn on Flatpak" (`FlathubMsg::Enable`). Nothing new runs as root:

1. The press opens the normal review of `Intent::Install([flatpak])` under
   `Origin::Enabler(Enabler::Flatpak)`. The target is the constant
   `backend::flatpak::FLATPAK_PACKAGE`, never read from the catalog. Only that review's confirm
   queues it, through the pacman runner and the helper's `install` verb, with the polkit action
   `org.hyprnux.store.install` and its password, as for any app of the system's. The card waits
   while it runs.
2. The action's end (its `Event::Done`, never a timer) detects Flatpak again off the UI thread
   with the sources' own probe (`sources::FlatpakProbe::detect`). The backend found replaces the
   absent one in the sources the window holds, and in every later update that still says absent:
   the sources' thread detects again only on a change of the settings.
3. Then Flathub, with no second card: when the default installation is "For everyone" and the
   account an administrator's, `FlatpakBackend::add_flathub_for_everyone` runs the system
   `remote-add` above. That is Flatpak's own run and its own polkit, and only when the system has
   no remote named `flathub`; the file is checked first and the system is read back. Then the
   person's `AddFlathub`, which the catalog reads. Its end is an add's end, as above.
4. A failed install says "Flatpak could not be installed. You can try again." and offers the
   review again; a cancel says nothing. Flatpak installed with Flathub not added (or Flatpak not
   found) says "Flatpak is installed, but Flathub couldn’t be added. Try again."; its
   button retries only that part, with no review and no install. Nothing is recorded until the
   person's Flathub reads back.

The card goes once Flathub is the person's (`User`), as in the matrix. A system Flathub alone still
shows the `SystemOnly` card, since the catalog reads only the person's remotes. Outgoing calls: none
new. pacman downloads through the helper as for any install, and Flatpak's two `remote-add` are the
ones described here.

The answer is `~/.local/state/hyprnux-store/flathub-offer.json`
(`{"version":1,"answer":"added"|"added_unverified"|"declined","at":<epoch seconds>}`, at most 4 KiB,
unknown fields refused, read without following a link, written atomically in a 0700 folder). An
unreadable or unknown file reads as no answer: the card shows again.

**Reading the system installation, read-only.** Apps and remotes in `/var/lib/flatpak` (put there
by something else) are listed without starting `flatpak` and with no `--system` argv, by
`backend/flatpak/system_read.rs`, opened from the descriptor of the trusted root (`SystemRoot::trust`)
with `var/lib/flatpak` read relative to it. Everything read is untrusted data.

- Each level opens with `openat(O_NOFOLLOW|O_DIRECTORY)` from a descriptor; folders and files must
  be root's (the test sandbox's uid in tests) and not writable by anyone else. A missing path is
  nothing; a link or another file type is refused and counted. No link is followed, except `active`.
- `active` is a link to the deployment folder: `readlinkat` it, require **one** component of 64
  hexadecimal characters, then `openat` that name relative to the parent. Nothing else is followed.
- `repo/config` (at most 64 KiB, 64 remotes, 512 lines per group, 4 KiB per line) gives each
  `[remote "<name>"]` its `url`, `gpg-verify` and `xa.disable`; other keys are ignored.
- `app/<id>/<arch>/<branch>/active` (at most 4096 entries, 2048 apps) must form a valid
  `FlatpakRef`; the origin is the one remote with a regular file
  `repo/refs/remotes/<remote>/app/<id>/<arch>/<branch>` (at most 128 bytes). Zero or several
  remotes: the app is skipped and counted (`OriginUnknown`).
- The system installation's AppStream is not read in this version: such an app shows with its id.
  Reading it would double the catalog's budget and is a separate card.

A system app is an installed Offering with `PackageKey::Flatpak{installation: System, …}`, badged
"For the whole computer", with **no action**: no Remove, no Update. `remove_targets` and
`install_targets` never return it, so the same app installed for the person and for the whole
computer is removed or updated unambiguously, on the person's copy only (a test covers it).

**Actions.** `Intent` is unchanged (a Flatpak id is a valid `PackageName`). The remote comes from
the planner: `FlatpakBackend::for_remote(remote)` gives a backend that implements `Backend`,
`Installer`, `Remover` and `Updater` for that user remote only, and a `Planner` holding it replans
on its own. The review sends `ActionMsg::ReviewFlatpak` when the chosen Offering is a user Flatpak.

- *Install*: validates the id, resolves the branch (the only one, else `stable`, else refused),
  reads the commit and the metadata, then plans `Install` holding that commit, with the
  permissions shown in the review. **`flatpak install` has no `--commit` in 1.18.4**
  (`app/flatpak-builtins-install.c` defines none; `update` has it), so the install form is a plan
  value, not a command: its argv (the line a person could type, which Advanced shows first) is
  refused by `check()` and no runner can start it as one run; `Step::details` lists the two runs
  that really start (`--no-deploy`, then `--no-pull`), which the journal records with the plan. The runner does the install in four moves, all under the inhibitor, all
  `--user` with `--` before the names:
  1. **Check before it starts.** It reads the remote again: the ref must still be followed (an
     `eol` or `eol-rebase` option, or a ref that is gone, is refused), the commit it offers must
     be the reviewed one, and that commit's metadata must give exactly the permissions the review
     showed (a review that showed none counts as changed). Any difference is `PlanChanged` with a
     fresh plan, which Activity shows with « Voir le nouveau plan »; nothing was downloaded.
  2. **`install --no-deploy -- <remote> <ref>`** downloads only. The runner then reads the
     commit the person's own repo now holds for that ref
     (`<user dir>/repo/refs/remotes/<remote>/app/<id>/<arch>/<branch>`, opened with `openat`
     from the user dir, `O_NOFOLLOW`, owned by the person and not writable by others, exactly 64
     lowercase hexadecimal characters). A different commit, or a file that cannot be read this
     way, refuses the install and **the deploy never runs**.
  3. **`install --no-pull -- <remote> <ref>`** deploys what was just checked.
  4. **Read it back.** The `active` link of the deployment is read (`readlinkat`, one 64-hex
     name). If another version than the reviewed one is deployed (the remote moved between the
     check and the deploy), its metadata is read, bounded, and compared with the reviewed one. A
     version that asks for more gives a message in Activity that lists what it asks for and a
     « Retirer » button that opens the usual removal review; a version that asks for nothing more
     gives a line in Advanced only; a version that cannot be read gives a message with the same
     button. The store never removes the app itself.

  A remote whose name ends in `.flatpakref`, `.flatpak` or `.flatpakrepo` (any case) is not used
  by any form: flatpak 1.18.4 reads such an operand as a file (`install.c`), so `check()` refuses
  it and `for_remote` gives no backend for it.
- *Update*: only the person's apps of that remote, pinned with `--commit=`. An update that adds
  permissions is held out of "Update everything", with its own button and the new accesses listed;
  it is never applied without the review. An `eol-rebase` is reported, never followed. An app
  already at the commit the remote offers is left out. `flatpak list --json` names each column by
  its title, lower case with `_` (`application_id`, `active_commit`, English under `LC_ALL=C`;
  `app/flatpak-table-printer.c`), and cuts the active commit to its first 12 hex digits
  (`app/flatpak-builtins-list.c`), so the store keeps it as a `CommitPrefix`, never as a commit,
  and compares by prefix: another commit with the same 12 digits only leaves the app out of that
  plan, it never pins or runs anything.
- **Permissions in the review.** The summary keeps the bus names (talk and own, cleaned and
  bounded) and the counts of all of them, the features and the persistent folders, and raises
  flags **before any cut**: `escapes_sandbox` (talk or own on `org.freedesktop.Flatpak`,
  `org.freedesktop.Flatpak.*`, `org.freedesktop.systemd1`, the portal permission store, a wildcard
  that covers them, `*`, or a whole `session-bus` / `system-bus` socket), `devel`
  (`features=devel`), `secrets_sockets` (`ssh-auth`, `gpg-agent`, `pcsc`), `printing` (`cups`) and
  `starts_with_session` (write access, or no `:ro`, on autostart, `~/.bashrc`, `~/.profile`,
  `~/.zshrc`, the systemd user config, Flatpak's own data folder, `~/.local/bin`, the launchers,
  or a folder that holds one; absolute spellings of the user's own folder and `.` / `..` are resolved). Whole-home
  spellings such as `~/.` raise the home flag. A conditional grant (`if:NAME:cond`) counts as a
  grant. The first four flags are Basic lines with a warning icon, at the head of the list, before
  the network line; Advanced lists the raw bus names, features and persistent folders. Any new
  part of any key, flag included, makes an update an addition (`:ro` becoming `:create`
  too), so it waits for the review. The characters that hide or reorder text (U+00AD, U+061C,
  U+180E, U+2028, U+2029, U+2060 to U+206F, the tag block U+E0000 to U+E007F) are dropped from
  every shown value (`invisible::is_invisible`, the AppStream reader's list too). A key the
  summary does not read (`[Policy …]`, `[USB Devices]`, `[X-DConf]`, `[Accessibility Bus Policy]`,
  an unknown section or `[Context]` key; not `[Environment]`, `unset-environment`, `[Extra Data]`
  or the app's own description) sets `unlisted`: a Basic line says the app asks for more than the
  store details, and « Rien en dehors de sa propre fenêtre » is never said.
- *Remove*: the person's copy; several installed branches are refused (`Refused`).
- A `FlatpakRunner` runs these steps with no elevation (`Runners::can_confirm_in` accepts the
  Flatpak lane even when the root helper is missing). Failure, timeout or truncated output is a
  fixed-phrase `BackendError::Refused`: no command text, no stderr.
- The child's environment adds only `HOME` and `XDG_DATA_HOME` (absolute, no `..`); never
  `FLATPAK_USER_DIR`, `FLATPAK_SYSTEM_DIR`, `FLATPAK_CONFIG_DIR`, `DBUS_*`, `DISPLAY` or `WAYLAND_*`.
  The folder the store reads (`FlatpakUserDir::resolve`) is computed by the same function.

**Catalog and refresh.** The person's Flathub AppStream is
`<user dir>/appstream/<remote>/x86_64/active/appstream.xml.gz`, read like the system tree (`active`
by `readlinkat` and one hexadecimal component, `O_NOFOLLOW`, owned by the person, not writable by
others), through the existing bounded AppStream reader, never a second parser, and counted in the
catalog's total budget (2b). `flatpak update --appstream` runs right after a verified add and at
launch when `active` is over 24 hours old and the network is up (read with `statat`, no timer,
the existing NetworkManager follower), never when the source is off or locked. Inotify
`NameWatch`es on the remote's folder and on `<user dir>/app/` rebuild the snapshot. Icons come
only from `active/icons/` under that tree; a path like `/home/x/secret.png` in AppStream is refused.

**Editions: Flatpak is not held back.** Pro's 7-day and Enterprise's 30-day delay hold back the
pacman repositories only. Flatpak, AUR, AppImage and Snap are not delayed by it: a Flatpak app is
the one Flathub publishes now. The store takes no edition lock on Flatpak: it is allowed in
Community, Pro and Enterprise, and `store-policy.json` locks only AUR and Snap. What remains is
the person's `sources.flatpak.enabled` and the administrator's lock of that key in
`store-locks.json` (no card, no network command, "Disabled by your administrator" in Advanced).
Pro and Enterprise state it twice: the card says Flathub apps are not held back, and the store
says "not held back by your edition" where an Arch-held app is shown next to one. The edition
that note speaks of is read from `VARIANT_ID` in `/etc/os-release`, else `/usr/lib/os-release`
(`src/edition.rs`): bounded to 64 KiB, opened non-blocking and checked as a regular file on the
descriptor, links followed on purpose (`/etc/os-release` is one), the last assignment wins, bare,
double-quoted or single-quoted, and only `community`, `pro` and `enterprise` are valid. Anything
else, or no file, gives no edition and no note. `HYPRNUX_EDITION` is a development override read
only in a debug build.

**Order.** The default order is unchanged: pacman before Flatpak. An app in both shows pacman as
the main Offering and Flathub as the second one; an app only Flathub has gets Flathub as main;
AUR stays the last resort, in Advanced. An Offering from a user remote that is not Flathub is main
only if nothing else exists, never in front of a Flathub one.

- **Trust**: `--noninteractive` accepts new permissions silently and any remote can publish a famous
  id, hence a safety line per Offering, Flathub's verified badge, a warning for an end-of-life
  runtime, and other remotes labelled and never preferred (one more network read per update).
- **Updates**: `flatpak remote-ls --user --updates --app`, `flatpak update --user --appstream`. Permissions are
  compared (`flatpak info --user --show-permissions` against `remote-info --user --show-metadata`).
  The person's apps that wait are listed on the Updates screen and taken by « Tout mettre à jour »
  (see 2c, Updates): the same reads and update runs, no new one.
- **Uninstall** offers "Also delete this app's data" (`--delete-data`), unchecked by default.
- **Launchers**: after the first Flatpak install the person logs out once to see the apps in the
  launcher. The exported launchers run `flatpak run` without `--user`; see the file's rationale above.

#### AppImage, Snap, apt

**AppImage**: dropped files only. The user opens or drops a `.AppImage`; the store reads its
desktop entry and icon from the squashfs in process (`backhand`, bounded), never runs the binary
and never calls `--appimage-extract`, moves it to `~/Applications`, writes the desktop entry and
records it in `~/.local/share/hyprnux-store/appimages.json`. It is labelled "Not checked by
Hyprnux"; updates use its `.upd_info` when present; a missing `libfuse.so.2` offers `fuse2`. No
curated catalog and no `appimage.github.io`.

**Snap**, off by default, exists only when `/run/snapd.socket` does: `/v2/snaps` with
`X-Allow-Interaction: true` (snapd asks polkit), progress from `/v2/changes/<id>` woken by the
`/v2/notices` long-poll; classic confinement confirmed explicitly, channels in Advanced. Snap
search sends what the user types, so it runs only after a one-time notice. snapd is AUR-only on
Arch and needs AppArmor: the Sources card says so.

**apt**: a stub that reports Absent on Arch with a clear sentence. A container route (distrobox,
podman) is a design note after v1.

### 2b. Catalog layer

**AppStream is the backbone.**

- Arch: `archlinux-appstream-data`, a hard dependency, installs
  `/usr/share/swcatalog/xml/{extra,multilib}.xml.gz` (`core` is empty) and JPEG XL icons in
  `icons/archlinux-arch-<repo>/{48x48,64x64,128x128}/`. `<pkgname>` links a component to a package.
  The data lags the sync databases, so Offerings whose package left them are dropped. If the data
  package is missing: "App details are missing" with one Install button.
- Flatpak: AppStream of the person's Flathub (`<user dir>/appstream/flathub/x86_64/active/`);
  `<bundle type="flatpak">` gives the ref. Installed software:
  `/usr/share/metainfo/` and desktop files. The Hyprnux repos' AppStream is generated by the repo
  pipeline; until it ships, their apps are visible uninstalled only through editorial entries.
- **Retained-memory budget.** One budget bounds everything the catalog keeps: 64 MiB in total
  (`MAX_RETAINED_BYTES`, `src/catalog/budget.rs`), index included. `parse_budgeted` takes a
  `RetainedBudget`; each component counts the bytes it keeps when it ends, and past the budget it is
  dropped and `Truncation::Budget` is set, never a partial component. `parse` is `parse_budgeted`
  with no limit. Arch's data and Flathub's share it.
  - **Only the translations kept are counted.** The Flatpak read gives its budget the language it
    reads (`RetainedBudget::keep_language`): the parser drops, before counting, the translations
    `retain_language` would drop (name, summary, developer, description, keywords, screenshot
    captions; untranslated and unparsable tags stay), so an app with 50 translations costs what
    its kept text costs. Arch's read still counts every language until `retain_language` runs.
  - **The search index is counted by what it holds**, not by a flat figure per app
    (`IndexTally`, `src/catalog/budget.rs`): each distinct word and trigram is paid once across
    all documents, each document has a fixed overhead, `MAX_DOC_WORDS` and `MAX_WORD_BYTES` apply,
    and the old per-document figure is the floor. A Flathub app with 1,000 long keywords costs far
    more than the flat share did.
  - **Arch's part is reserved first.** Before the Flatpak read, the pacman documents' index share
    is reserved (`index_reserve`, rounded up to 1 MiB); the Flatpak read gets the limit minus that
    reserve and is read again if the reserve grows. Flathub is read first among the remotes
    (`flathub_first`), so when something is cut it is another remote's app, not Flathub's.
  - **One budget for the read and the build.** The read's bytes count against the same limit the
    snapshot build then uses, and the Flatpak rows are linked by borrowing: the cut is made before
    anything is cloned.
- Parsing: streaming XML, the subset used (id, type, name, summary, description, icon, categories,
  keywords, urls, screenshots, releases, launchable, provides, extends, pkgname, bundle, developer,
  license, custom), no DTD, no entity beyond the predefined five, caps on decompressed size, depth
  and strings; an invalid component is counted and skipped. Localized fields repeat per
  `xml:lang`, translations often first (GIMP's first `<name>` is Arabic): keep the UI language, its
  base language, then the untranslated value; drop the rest at parse time; one snapshot per
  language. `description` markup becomes plain blocks. The reader, `catalog/appstream/`, holds
  its bounds, the DOCTYPE rule and the icon resolver's contract in its module docs; it keeps every
  language unless its budget is given the one to read (the Flatpak read does).

**Offering/App model** (`docs/catalog-model.md`). The **Offering** is the atom: one concrete
package from one source, with its own state and listing. Its identity is a key per source
(`repo/name` for pacman, installation, remote and ref for Flatpak, the name the store gave the
file for an AppImage), never one name for all. An **App** is only a grouping of Offerings that
share an identity (id, aliases, kind); it holds no state of its own beyond what its Offerings and
the editorial entry give.

```
Offering { key: PackageKey, status: Available | Installed, download_bytes, siblings: Vec<AppId>,
           listing: Listing }        // name, summary, description: Vec<Block>, developer, …
App      { id: AppId, aliases: Vec<AppId>, kind: Kind, offerings: Vec<Offering> }
```

Localized strings are maps from language to text with one fallback order; an entry with a refused
tag is skipped and counted. One package can hold many apps (LibreOffice 7, `puzzles` 40). Each
component keeps its page but the Offering is the package: Install and Remove say "Also installs
Calc, Impress…", search folds components of one package into a card, editorial `hide` drops
helpers (Foot Server, Avahi's bssh).

**Merging** is by identifier only: the AppStream id without `.desktop`, the desktop-id launchable
(an AppStream identifier too: `<launchable type="desktop-id">`), editorial aliases (the authority)
and `<provides><id>`. Arch ids are often desktop file names (`discord.desktop`, Flathub:
`com.discordapp.Discord`): components with the same name and homepage are never merged
(`src/catalog/suggest.rs`). A Flathub app nothing joined and a catalog app with no
Flathub offer whose names are equal once normalized (folded as the search folds, letters and digits
only) and that share an upstream (homepage or `vcs-browser`, normalized as the AUR's variants are)
are a suggestion: never applied, skipped for the `NEVER_JOINED` pairs, sorted so the order of the
entries does not matter, counted in `Counts::suggestions` (printed by `--check-catalog`, which
builds without the Flatpak data, so 0 there today), and shown as one Advanced line on both apps'
pages (« Peut-être la même app que … (même nom et même site), non fusionnée »); Basic shows nothing.
AUR variants (`-bin`, `-git`) stay Offerings of the same App. Known non-merges are tested (Chrome
and Chromium, VS Code and Code - OSS), with one golden across pacman, the AUR and Flathub
(`the_three_sources_join_by_identifiers_only_in_any_order_and_twice`) built twice and on turned
inputs.

**Linking Flathub to Arch** (`src/catalog/flatpak_link.rs`) uses four
automatic rules, in this order: the normalized AppStream ids are equal (case-sensitive, a final
`.desktop` removed); else the AppStream desktop-id launchable (`<launchable type="desktop-id">`)
they share, unique on both sides; else an editorial alias (`flatpak_link/aliases.rs`, each line
with its proof: the Arch package's url and Flathub's homepage); else a `<provides><id>`, either
way: an id Flathub's component provides is the catalog app's id (or one folded into it), or an id
the catalog app's components provide is the Flathub app's id, naming one Flathub app and one
catalog app. The proven alias goes before `<provides>`, which any packager writes, and an app an
alias names (either side) is never joined by a provided id, so no other app can take its card.
`<provides>` is read for Flathub's remote (`Origin::with_provides` in `flatpak_source.rs`) and for
Arch's catalog (`swcatalog.rs`; 101 components of `extra` carry one, 4 ids at most, 2026-11):
at most `MAX_PROVIDES` (16) ids a component, more skips the component, a value that is no `AppId`
is dropped and counted. The catalog app keeps its provided ids (`AppEntry::provides`, every
collection's and the folded components'). A Flathub
ref may keep the id's `.desktop` (`app/org.telegram.desktop/…`): such an app is offered. An id
that appears twice on one side is not merged and is counted as ambiguous. The `NEVER_JOINED` pairs
(real ids, both ways round, every id normalized, the catalog app's folded ids included) are never
joined by rules 2 to 4: Arch's `chromium.desktop` and `com.google.Chrome` or `com.brave.Browser`,
`code-oss.desktop` and `com.visualstudio.code`, Thunderbird and its ESR, Zed and Zed Preview, Godot
and Godot 3 or GodotSharp, gPodder and gpodder-adaptive, virt-manager and virt-viewer. Each build
logs one line of counts (`Linked::log_line`: joined by id, launchable, alias, provides; refused by
the pairs; ambiguous), never an app's name. The link is idempotent and does not depend on the order
of its inputs. A fused app has one App with a pacman and a Flatpak Offering (pacman main); the
status is `Installed` when the person's installation or the system's holds that id from that
remote, else `Available`; a system copy the person has not is an `Installed` Offering with its
badge and no button. The app's page names the choice « Version » (« Version officielle », « Version
Flathub », and a line under Flathub's when shown), unless a remote added by hand offers it too.

The four rules join Flathub's apps only. An Offering from a Flatpak remote other than Flathub
merges only through an editorial alias naming that remote (`REMOTE_ALIASES`: remote, catalog id,
that remote's id; none yet), never by id, launchable, Flathub alias or provides; otherwise it is an
app of its own, never put with another source's offers: under its id when no other app has it (the
same id in two such remotes is one app), else as `<id>.<remote>`, one per remote. Its page names
the remote at both levels (« Flatpak depuis gnome-nightly », `store.app.source_from_remote`). A
system copy goes with the offer of the remote it came from. Linking and applying stay idempotent. An untyped component folds into the one application
whose id or launchable its own launchable names, when it names a package and every package it
names is one of that application's (`birdfont.desktop` and its upstream metainfo
`org.birdfont.birdfont`): the application keeps its id and its fields, takes what it lacks, and the
folded id becomes an alias that every lookup resolves. Never on a shared package alone, and never
when two applications qualify (xpra's two). Merging is idempotent and independent of order.

**AUR variants** (`src/catalog/community/variant.rs`): one page per AUR software. `foo` (built on
this computer), `foo-bin` (the author's prebuilt binary) and `foo-git` (the development version)
are one item holding one AUR Offering per variant, tagged with its kind, and named after the built
one, else the binary, else the development version. Two packages group only when their stems match
AND their upstream URLs are equal once normalized (scheme and host in lower case, default port,
trailing `/` and `.git` dropped); a missing URL never matches and the name alone never merges.
`foo-bin` and `foo-git` group without a `foo` by the same rule; other version-control suffixes
(`-hg`, `-svn`, `-bzr`, `-fossil`) stay apart. The metadata archive has no `provides` or
`conflicts`: those are checked in the build plan's reviewed `.SRCINFO`. « Installer » with no
variant chosen takes `sources.aur.preferredVariant` (the binary by default) when the item has it,
the one variant of a single-variant item, and otherwise asks which, never refusing; the plan is
always shown, and a binary's says it is not built here and its source is not reviewed.

**Community versions** (`src/catalog/link.rs`): with the AUR shown and
`sources.aur.enabled` on, an AUR item joins a catalog app (one card, one page) only when its stem is
the name of one of the app's pacman packages AND its normalized upstream URL is that same package's
`%URL%` (never another package's of the app), the component's homepage or its `vcs-browser`. The name alone or the URL alone never joins;
an item two apps could claim joins neither; a variant named as a repository package is left out
(`pacman -S` takes the repository's). An installed variant is attached to the app, so it is
installed once. The page offers « Version officielle » / « Version de la communauté » (Advanced:
the repository / AUR), shows the official one unless the community's is the one installed, and on
the community choice keeps the community badge, the variant picker and the AUR flow. Changing the
version of an installed app (`ui/switch.rs`, `app/switch_flow.rs`) asks first. To the official
version, it runs the store's own removal, then, only once it ended well, the official install: two
actions, two passwords. To the community's, the AUR flow runs as for an install, and its one
action removes the app only once the community version is built and confirmed (see Building and
installing): the password is asked several times. No new privileged path either way. Every end
that is not the other version installed leaves a line over the page: nothing changed, the removal
did not finish, or the app was removed and is no longer installed (with how to install it again).

**Source preference** (ruled, awaiting the author's confirmation): the editorial
`recommended_source`, then pacman, Flatpak, AppImage, Snap, AUR. AUR and Snap are never
preselected when another source exists, and are when they are the only one; an installed Offering
always wins, and the main button follows the source it came from. The order is reorderable in
Settings, except that AUR and Snap never go above pacman, Flatpak or AppImage.
`recommended_source` may be a map by edition, for apps that go stale under a 30-day gate.

**Editorial layer** (planned, not built: the YAML below, `editorial-check` and `editorial-pack`
do not exist; today's data is the JSON file of "What the store reads today", in
`hyprnux-store-editorial/editorial.json`): `hyprnux-store/catalog-editorial/` in
this repo, YAML, one file per app, localized fields as language maps (English required, French
expected):

```yaml
id: org.mozilla.firefox                      # apps/firefox.yaml
aliases: [firefox.desktop]
sources: { pacman: [extra/firefox],
           flatpak: [{ remote: flathub, ref: app/org.mozilla.firefox/x86_64/stable }] }
recommended_source: pacman                   # or a map by edition: { community: pacman, enterprise: flatpak }
pick: true                                   # « Choix de Hyprnux »: a flag, no text
category: internet
tagline: { en: "Browse freely", fr: "Naviguez librement" }
summary: { en: "A fast, private web browser.", fr: "Un navigateur rapide et respectueux." }
keywords: { en: [web, internet], fr: [web, internet] }
jobs: { en: [browse the web], fr: [naviguer sur le web] }
banner: { sha256: "…", width: 2400, height: 800, license: hyprnux-original }
screenshots: [{ sha256: "…", width: 1600, height: 1000, license: MPL-2.0, attribution: Mozilla,
                source_url: "https://…" }]
```

- Files: `apps/<slug>.yaml`, `collections/<slug>.yaml` (localized title, ordered slugs,
  `featured`), `roles/<slug>.yaml`, `toolbox.yaml` and `powerups/<slug>.yaml` (below).
- Rules: plain text only; tagline ≤ 60 characters, summary ≤ 280; 3 to 5 screenshots; unknown keys
  fail; `kind` overrides AppStream. Every asset carries its sha256, dimensions, an SPDX license or
  `hyprnux-original`, attribution and `source_url`; an asset without a license is refused. The dev
  binary `editorial-check` validates, prints errors with the field path, generates a JSON Schema,
  and with `--against-snapshot` flags ids an AppStream snapshot no longer knows (Flathub renames).
- **Proprietary apps**: no image of theirs is ever mirrored. Their banner is generated by us (from
  the icon's dominant color, as for any app without a banner), their screenshots come from the
  vendor's AppStream URLs at runtime, after image consent. There is no "through the Hyprnux mirror"
  option in v1 (awaiting the author's confirmation).
- **Delivery**: `editorial-pack` converts to WebP, hashes, embeds ~32 px placeholders, and
  produces the YAML bundle (≤ 2 MB; ≤ 1.2 MB of images per app) plus a write-once folder of
  `store/assets/<sha256>.webp`. The bundle ships as the data package `hyprnux-store-editorial`,
  signed by the repo key and following the edition's gating, installed in
  `/usr/share/hyprnux-store/editorial/`; each image hash is in the signed YAML. The repo Worker
  serves `store/assets/<sha256>.webp` immutably and refuses every other path. Deploying the route,
  uploading to R2 and publishing the first package each need the author's go.
- **What the store reads today** (`src/catalog/editorial.rs`): one JSON file,
  `/usr/share/hyprnux-store/editorial/editorial.json`, schema `version` 1, and no other name of the
  folder; no variable, cache or user folder (`~/.local/share/hyprnux-store/` is never read). An
  entry is an app id, a `kind` (`pick`, `starter`, `new`, `featured` or `popular`, the pair
  unique), 1 to 8 sources, each
  `{"pacman": {"repo", "package"}}` (any other source refuses the file), an optional tagline (canonical
  language keys, `en` required, at most 16, each 1 to 60 characters and 240 bytes, no control,
  separator or format character but ZWNJ and ZWJ, no space at either end) and, for `new` only,
  `added` (`YYYY-MM-DD`, a real day, 2020 to 2100). An optional `collections` list holds at most 8
  themed collections, each `{"id", "title", "apps"}`: the id 1 to 32 bytes of `a-z`, `0-9` and `-`
  (no `-` at either end, unique), the title a tagline's text by the same rules, the apps 1 to 24
  app ids, each once and each the id of an entry of the same file. A collection names apps, never
  sources: it shows an app only through that entry's match. Nothing in the file is a path, a URL, a
  command or markup. Images, aliases, `recommended_source`, `hide` and `kind` overrides are not in
  v1: unknown keys refuse the file. Bounds: 256 KiB, nesting 6, 1024 entries, 48 starters, 48 new,
  48 popular, 8 featured, no key twice, UTF-8 with no BOM. Any fault refuses the whole file,
  never partly applied; a missing file is normal, a refused one is one log line per change of the
  file; either way there is no editorial data, never the last good read. Each folder from `/` down
  and the file are opened without following a link and must be root's and closed to group and
  others (`HelperRoot`, as root's own files are read); the file must be a regular file.
- **Matching**: an entry's id resolves as the snapshot resolves any id (its own, then an alias),
  then marks that item only if one of its own Offerings is a `(repo, package)` the entry names and
  the index proved `repo` the first repository of `pacman.conf`'s order that lists the name (every
  one before it read in full): what `pacman -S package` installs. A name alone never matches, a
  third party's package of the same name is no match, and an entry that matches nothing is never
  tried on another item; it is logged once by id and reason, never by repository. A pick sets the
  item's `endorsement` before the search index is built (its boost); the mark records the matched
  Offering's key (`Marks::matched_offering`), which whatever shows the mark must target. The
  featured, picked, popular and new apps and the collections are lists of the snapshot that
  Discover draws (only the apps not installed); a featured app's tagline is its story's headline,
  drawn as plain text and never indexed. The starters are a list no screen shows yet. `popular` is
  the editors' list, built from public figures (Arch's pkgstats, Flathub's install counts); the
  store never ranks from its own measurements and sends no telemetry.
  The file is followed by inotify on its folder: libalpm writes it to an `alpmtmp.*` name and
  renames it over `editorial.json`, so a read sees the old file or the new one, never half of one.
  The file comes from the package `hyprnux-store-editorial` (the `hyprnux-store-editorial` folder),
  the store depends on it; the store's test reads the shipped file with the real reader, within the
  size it reads, and checks that it fills each shelf of Discover's showcase.
- **Fallback** per field: editorial (UI language, then English), the best source, the desktop
  `Comment`, else hidden; provenance kept per field, never two languages in one field. An app with
  no Offering here is hidden; one only an absent manager offers says "Needs Flatpak".

**My toolbox data** (planned, not built). Roles are editorial data, in the same schema, checker and
signed package as the rest, never code:

```yaml
id: web-browser                              # roles/web-browser.yaml
name: { en: "Web browser", fr: "Navigateur web" }
icon: globe
detect: { categories: [WebBrowser], mime: [x-scheme-handler/https] }
choices: [org.mozilla.firefox, org.chromium.Chromium, com.brave.Browser]
recommended: { app: org.mozilla.firefox, why: { en: "Fast, private, made by a non-profit." } }
default_app: browser
```

`toolbox.yaml` lists the base roles in order (word processor, web browser, music player, video
player, file manager, mail, image viewer…); a power-up (`powerups/developer.yaml`: localized name,
icon, ordered roles such as code editor, terminal, Git client, containers) adds niche roles. The
checker refuses a role whose `choices` or `recommended` name an unknown app. A choice with no
Offering on this system is hidden; the recommendation follows the source preference and the
edition's policy. `default_app` names the Settings default-app row the role maps to, if any.

**Search index** (`src/catalog/search/`), in memory, built for one language, case- and
accent-insensitive: names, ids and aliases, package names of every sync database package,
keywords, editorial jobs, summaries, taglines. Every term must match; a term matches a word
exactly, as a prefix, or with typos (0 edits up to 3 characters, 1 up to 7, 2 beyond). A short
French and English synonym table maps a job (« traitement de texte », "photo editor") to
categories or keywords. Ranking, by tier: the whole name (or id, alias, package name), the whole
name with typos, then name, alias or package, keyword, summary, each exact, then prefix, then
typo; within a tier applications, tools, then system entries, a small installed and editorial
boost, then name. System entries go under « Plus de résultats », except on an exact name. Budget:
15 ms median per query, 100 ms at the 95th percentile, on 15,000 entries (release).

**Snapshot** (`src/catalog/snapshot.rs`): the catalog in one language, built off the UI thread and
shared read-only (`Arc`). The pacman index's rows and the AppStream folder (`swcatalog.rs`: opened
once, each file relative to it, no link, no fifo, 32 files of 64 MiB at most) go through the merge
(`merge.rs`: one App per id, an untyped component folded into the application its launchable
names, a component with no package left dropped, siblings for a shared package) into items with
their text in that language, the installed lists (apps, tools, system components by group), the
ten categories (`categories.rs`), the recently installed and the search
index. Only the UI language and its fallbacks are kept of each component. A builder thread
rebuilds on each index publication (its inotify watcher) and on a language change, waiting on the
index's condition variable with no timer; it ends when nobody listens. The AppStream data it reads
(`source.rs`) is the system's folder, or the tree the update check left in the user's cache when
that one is newer than the installed `archlinux-appstream-data` (or none is installed): its
catalogs and icons together, never one from each. The cache's tree is opened from one descriptor of
`current/`, every folder and file the user's and closed to others; anything refused, or no catalog
that reads, gives the system's folder. Each index publication looks again (one manifest read), and
the folder is read again only when the choice or the package's version changed. A tree swapped in
while the store runs (the timer's check, in another process) is seen at once: an inotify watch on
`appstream/` for the name `current` (no timer) wakes the builder, which reads it with the same checks. Until desktop files and
file lists are read, a package with no component sorts by its own facts only, so terminal programs
sort as system components. `--check-catalog` prints its counts as JSON, never a name; with `net`,
the counts also carry `flatpakJoined`, `flatpakAlone`, `flatpakAmbiguous` and `flatpakLeftOut`
(camelCase, like the others).

Each item also carries its license, the date it was last built and the sources that offer it
(with the repositories, for pacman). The license is read from `%LICENSE%` (at most 64 entries of
256 printable ASCII characters, counted with the other list items), else from the component's
`<project_license>`, and classified by `catalog/license.rs` on an embedded table of SPDX ids
(OSI-approved or FSF-libre is free; a few ids that state a restriction are not free): `OR` is free
when one branch is, `AND` and `WITH` only when every part is known and free, and a `LicenseRef`,
a custom or an unknown id is unknown, never guessed free. A card of several packages shows the
least free of theirs. The date is `%BUILDDATE%` (whole seconds, from 1 to year 2100, else missing).
A bad `%LICENSE%` drops that package's facts, never the package.

**Sort and filters** (`src/catalog/listing.rs`, pure): a `ListQuery` (a sort and the filters that
are on) applied to a list of candidates gives the kept items in order, the counts the filters
window needs and, for each filter that is on, how many results the list would have without it.
Sorts: relevance (the order of the candidates, searches only), A-Z (the default of a category) and
recently updated (newest build first, no date last); a tie breaks by folded name, then by id.
Filters combine with AND: free software only (an unknown or missing license is left out and
counted as "no information"), source (shown only when the candidates are offered by more than
one source) and « Choix de Hyprnux » (the items with an `endorsement`; a toolbar switch shown only
while the snapshot holds a pick, `Counts::picks_offered`, which `Snapshot::list` sets because
`apply` sees only the items it is given, and only the catalog can call `apply`). There is no filter
for sandboxing or verified publishers until the data exists. A search reads every match, filters
and sorts them, and only then cuts each list at 120, so a filtered match is never lost to the cut.
Budget: the 15 ms of the search, on 15,000 items (`listing/latency.rs`).

The signature policy is read from the same `pacman-conf` dump as the order: the global `SigLevel`
of `[options]` (printed resolved, `Required` and `TrustedOnly` when the configuration gives none)
and each repository's, which `pacman-conf` prints merged only when the repository sets one. Each
of the package and the database aspects is `Never`, `Optional` or `Required` with `TrustedOnly`
or `TrustAll`, laid over the global level setting by setting as libalpm does. A package is
signature-verified when its repository requires package signatures and the signing key is one this
machine's keyring fully trusts; that includes keys signed locally, as a third-party repository's
usually are, so it never shows that the distribution or Hyprnux signed it. A `SigLevel` value the
reader does not know (a token that is not libalpm's) makes the level of its scope unknown, not
verified: the repository's, or every repository's when it is in `[options]`. The token is never
shown or logged, and the order, the usage and the servers stay strict.

**Media**: icons from local catalogs (cached JXL or PNG; `stock` icons through the icon theme;
`remote` ignored). Remote images (editorial assets, AppStream screenshots) load only after consent:
`images.remote` is `ask` (default), `on` or `off`. One answer covers every host, `repo.hyprnux.org`
included. With `ask`, a card on the first launch is to ask "Show screenshots from the internet?" (planned: no
such card yet); until it is answered, or when it is `off`, pages show the placeholders shipped in
the editorial bundle and the same question in one line. The answer is to be kept in the store's
state (planned, not built: the store's own `state.json` is not written; the only `state.json` that
exists is the AUR cache's); Settings' `on` or `off` wins. Every image: 8 MiB read cap, decoded
off the UI thread under `image::Limits` (4096 px, 64 MiB) like
`hyprnux-settings/src/images/thumb.rs`; an expected sha256 is checked before the cache write; PNG,
JPEG, WebP, and JPEG XL through `jxl-oxide` with header dimensions checked first; no GIF. SVG: local
files only, size-capped, usvg with external `href` resolution disabled.

**Screenshots (built, `net` feature)**: only the app page shown loads pictures, only
the addresses of its catalog screenshot list (public https on 443, `ThirdPartyMediaUrl`), in
order, and only while the image consent holds (`src/app/shots_flow.rs`, `src/media.rs`). With
`ask` never answered, the page shows « Aperçu » and one quiet button, « Afficher les images »,
that records the consent's yes (`ImageAnswer::Yes`) for the session only (no `state.json` yet); no
first-launch card yet. Two loads at a time, no more pictures shown or on their way than the strip
draws (6), a failed one giving its place to the next address; leaving the page cancels its loads
and drops their late answers and its pictures. Each load: the cache, else NetworkManager read
once and one `Request::media` (8 MiB counted while reading, 30 s, 5 checked redirects); PNG, JPEG
or WebP by signature only (no JPEG XL yet), decoded on the load's thread under `image::Limits`
(4096 px a side, 64 MiB), then scaled to 1920 px a side at most; a failure drops the picture
silently. The body, once decoded, is kept in `~/.cache/hyprnux-store/media/<sha256 of the URL>`
(folder 0700, files 0600, written beside and renamed, read back without following a link and
under the same caps; the oldest files go past 64 MiB in all). Debug builds load them too, like
every `net` request.

### 2c. UX layer

**Kinds**, first match wins:

1. Editorial `kind`.
2. AppStream `desktop-application` or `web-application`: Application.
3. `addon`: on the page of the app it `extends`, and under System.
4. `console-application`, or an installed package without AppStream whose desktop file says
   `Terminal=true`, or one installed on purpose (not as a dependency) that ships `/usr/bin` files
   and no desktop file: Tool. Libraries pulled in as dependencies often ship a program too.
5. Other AppStream types (font, codec, runtime, firmware, driver, inputmethod…): System.
6. No AppStream: Application for an installed package with a launchable desktop file (no
   `NoDisplay`, `Hidden` or `OnlyShowIn` excluding Hyprland; `*-debug` skipped), a Flatpak app, a
   snap with a desktop file. An unmapped AUR package is a Community app, reclassified after
   install. `mapped` is computed, never assumed: true for an app linked to AppStream or a Flatpak
   id (a catalog identity), false for a package entry and for a community item, which no identity
   maps (`community::classification`); an AUR item joined to an app is no item of its own. Anything else: System ("Other system components").

How each rule is read where it leaves a choice: `ux-apps-vs-system.md`.

Arch has 13 `console-application` components (none for htop or yt-dlp), hence rule 4. Uninstalled
packages without AppStream (no file lists in sync databases) sit in search's "More results", Basic
included.

**Navigation**: a glass sidebar led by the search field, then Discover, Updates, Installed, the
ten categories with their counts, and Sources at the foot (under Activity when the `activity`
variant puts it there); back and forward between pages;
Discover shows the categories alone when the editorial data is empty or offline. The screens,
the sort and the filters are specified in `ux-information-architecture.md`.

**Screens**:

- **Discover**: the shop window, drawn from the editorial file alone (`src/ui/discover/`): the
  featured apps as stories on a band of their icon's color with their tagline as the headline,
  then « Choix de Hyprnux », « Populaires », « Nouveau chez Hyprnux » and the themed collections,
  then the ten categories. Only apps not installed show; a shelf shows with at least 3 apps. Three
  looks behind `--variant discover=hero|magazine|mosaic`, `hero` the default. With no editorial
  data, the categories alone, as posters, and no « Populaires » shelf. « Populaires » is an
  editorial list (`kind: popular`, at most 48 entries) in the signed editorial package, built by
  the editors from public figures (pkgstats, Flathub install counts); the store never ranks from its
  own measurements and sends no telemetry, ever. When the showcase is empty, one sentence over the
  categories says why (`ShowcaseGap::of`, kept in the snapshot as `showcase_gap`): entries held
  back by a repository with no database (`Miss::DoubtfulRepo` while `lacks_a_database`) say the
  suggestions come after a system update, with « Mettre à jour », which only opens Updates; any
  other cause (no file, a refused one, nothing matched) says they are not available. The snapshot
  is rebuilt by inotify when the list arrives; no timer. « Installées récemment » is the Installed page's:
  the three newest (`--variant recent=last`: the newest alone) and « Voir plus » for up to twelve.
- **Updates**: what waits, apps first (a card per app the catalog knows, else its name; in
  Advanced each update with its two versions), then the system folded to one link. The list is
  the source's own (pacman's index: no command, no network), sorted by the one split of
  `updates.json` (`sources/updates/ready.rs`), so the screen and the desktop's badge agree; the
  sidebar counts one line per app and one for the system. pacman updates the whole system or
  nothing (`-Syu`), so while the source says it updates nothing apart (`Updater::updates_apart`,
  `false` for pacman) there is one button, « Tout mettre à jour » (`5 apps et 309 composants
  système`), and Advanced says why. A source that updates a part on its own (Flatpak) adds
  « Mettre à jour le système » and « Mettre à jour les apps », each planning its group only.
  pacman's apps carry no button of their own: each says « Se met à jour avec le système ».
  When the list cannot be read (`Listed::Unknown`: an index being read again, none, or a repository unread)
  the screen says so, never « à jour », and still offers « Mettre à jour le système » under that line while
  the source offers updates: the whole `-Syu` does not depend on the list and its review plans from pacman.
  Installées has no button then.

  **Community apps** (`sources/updates/community.rs`), while the AUR is shown and
  `sources.aur.enabled` is on: each installed package no repository lists against the kept
  archive's version (libalpm's `vercmp`, no command, no network). `-git` and other development
  builds show in Advanced only, as not checkable, with no button. Each line has « Mettre à jour »,
  greyed with « Mettez d'abord le système à jour » while pacman has updates (`install_local`
  refuses a system that is behind anyway). Both buttons open the app's own AUR flow: the warning
  (as `confirmEachInstall` says), the recipe review, the build, the check and `install_local`
  (`install-aur`, `auth_admin_keep`: see the polkit table below). Never a build of several at
  once, never a recipe accepted in advance.

  **Who a group update may take** (`community::provenance`, pure): a name a synchronization
  repository lists is never eligible. Otherwise what the store installed (the list below) is
  `Store`, the only kind « Tout mettre à jour » takes; any other foreign package is `Elsewhere`
  only when its local `%BASE%` is the AUR's `PackageBase` and the AUR package was first submitted
  at or before the local install date, and is `Excluded` with a reason when the base is missing
  or differs (`OtherRecipe`), the package was submitted after the install (`Recreated`: deleted
  and created again, probably by someone else) or there is no install date (`Unknown`).

  **The store's own installs** (`sources/updates/store_installs.rs`):
  `$XDG_STATE_HOME/hyprnux-store/community-installs.json` (0600, `{"version":2,"packages":
  [{"name","version","base","commit","installed_at"}]}`), the name and version of each package an
  AUR install of the store put in (a change of version too), with the recipe it was built from
  (the AUR package base, the 40-hex commit of its snapshot, the time in seconds), written when its
  `install_local` ends in Done. A package whose snapshot did not say its commit is not recorded
  (the commit is not optional in an `Install`). Version 1 (name and version only) is still read,
  and its entries are carried into a file written as version 2 with none of the three recipe
  fields (an entry has all three or none); an older store reads a version 2 file as empty. It
  only narrows a queue: a package missing from it, at another version, or with the file missing or refused, is
  « Installée hors de la Boutique » and updates through its own line only. The screen says so
  (text only), in a few words: no note under a button or on a row is more than about ten words, a
  user never reads more, and the detail (the warning, the password, one app at a time) is in each
  app's review. With `updates.includeApps` on, the note under « Tout mettre à jour » ends with
  how many community apps it does not include (« Pas incluses : 25 apps installées hors de la
  Boutique. »); a line points to the rows when only such apps remain (« 3 apps de la communauté
  à mettre à jour ci-dessous. »); and each row says where it comes from (its author may have
  changed), plus, for an `Excluded` row with the AUR install On (`model::community_row_note`),
  why the group's button leaves it out (`model::skipped_text`, a few words per `Exclusion`:
  « Laissée de côté : recette recréée depuis votre installation. »). An app the store updated
  from its own line (an install that ends in Done is recorded, whoever installed the app first)
  joins « Tout mettre à jour » afterwards, without the screen promising it.

  **A group at a time** (`ui/updates/model.rs`, `buttons`): beside « Tout mettre à jour », two
  top buttons, each only when it has something to do and each with a note of what it takes and
  leaves out. « Mettre à jour le système » is pacman's whole `-Syu` (the repository apps with it,
  never a part) without the community apps, shown only while the system waits and « Tout » takes
  some of them (otherwise the two would do the same; with `updates.includeApps` off « Tout » is
  the system alone and its own note says « Sans les N apps de la communauté »). « Mettre à jour
  les apps de la communauté »
  is the queue of the store's own and of the `Elsewhere` ones, never an `Excluded` one, without
  the system (its note says in a few words that the apps are not checked by Hyprnux, and, when it
  takes `Elsewhere` apps, that those are not checked either); it needs the AUR install On, is
  greyed, with « Mettez d'abord le système à jour »
  under it, while the system is behind, and is not shown when « Tout » is that same queue (system
  up to date, `updates.includeApps` on, no `Elsewhere` app): never two buttons doing the same
  thing. The community group's header has no button.

  **The queue** (`app/update_queue.rs`, `ui/updates/queue.rs`): « Tout mettre à jour » runs the
  system's review first; once its action ends in Done the list is read again, and the latest read
  answered is taken once pacman's index is the one of the files (a read behind waits for the next
  catalog's; one behind with no rebuild to come, or behind again after a rebuild, ends with the
  list unknown), then each app the store installed goes through its own AUR flow, one after the
  other (`Scope::Everything`; `Scope::Store` with the system up to date). « Mettre à jour les apps
  de la communauté » (`Scope::Community`) also takes the `Elsewhere` apps, without the system and
  only while it is up to date; its end lists the `Excluded` ones it left out, to update on their
  own line.

  **A row installed outside the store** (`Elsewhere`, or `Excluded` on its own line) is reviewed
  and authorised on its own. Before its flow opens and once its row ends (whatever the end, and
  when the window closes on it), the queue revokes the `install-aur` grant polkit keeps
  (`bus/polkit.rs`, off the UI thread: logind's `GetSessionByPID` for the store's own pid and the
  session's `Id`; only on logind's error `org.freedesktop.login1.NoSessionForPID` (a store launched
  from the desktop runs in a scope of the user's manager, in no session, and polkitd keeps its
  grants under the user's Display session), `GetUserByPID` for the same pid and that user's
  `Display` (a `(so)`: its session id); any other error, or an empty id, fails, and no environment
  variable is read; then polkit's `EnumerateTemporaryAuthorizations` for that session, then
  `RevokeTemporaryAuthorizationById` for each grant whose action id is exactly
  `org.hyprnux.store.install-aur`; never `RevokeTemporaryAuthorizations`, never another action's
  grant), so its install asks for the password again. A revoke that fails stops the queue: before
  the row, nothing opens (`PasswordKept`, whose end names the row it stopped before); after it,
  the end says a password may still be kept. Its review says above the sheet that the author may
  have changed (`AurFlow::caution`, from the queue's row; for a `Recreated` row, also that it may
  not be the same app).
  Its prepare checks it again with the AUR's RPC `info` of the moment (`aur::archive::read_info`,
  256 KiB and 16 results at most): no answer, or the name not listed, is a failed prepare; for the
  group's button the local `%BASE%` and install date must still make it `Elsewhere` (otherwise the
  failure says why the group no longer takes it and to update it on its own line). And a review
  where a recipe declares a package a synchronization repository lists is refused.

  A refusal, a cancel, a closed sheet or a failure stops a queue at once; the end says what was
  updated and what was not, and only the ends the list may get past (unknown list, system still
  behind, the system moved) offer « Réessayer », which restarts the same queue (the group's stays
  the group's). While it runs, the screen's
  other buttons do nothing. **The queue lives in the window only**: it is never written, closing
  the window or restarting the store ends it, and nothing starts by itself at the next launch.
  The timer (`--check-updates`) counts community apps from the kept archive with no network call
  of its own; it never installs and never asks for a password.

  **The person's Flatpak apps**, while Flatpak is on and one of the person's
  remotes is one the store uses: `FlatpakBackend::updates` (`backend/flatpak/updates.rs`) puts
  each such remote's `FlatpakRemoteBackend` together as one source, `FlatpakUpdates`, with no read
  or run of its own: its list is each remote's `check_updates` end to end (one remote that cannot
  tell makes the whole list unread, never shorter), its plan each remote's `plan_update` joined by
  `Transaction::joined` (one fingerprint, the person's installation; `All` still leaves out an
  update that asks for more permissions). Each read of the system's list also reads it, off the UI
  thread (`app/flatpak_updates.rs`, `Message::FlatpakUpdatesRead`, the same read number), kept
  apart: `Pending.flatpak` is `FlatpakListed::{None, Read, Unread}`, so a Flatpak that cannot tell
  says « Mises à jour Flatpak : vérification impossible pour l’instant. Les autres restent
  proposées. » under its own header and hides nothing of the system's. The screen lists them under « Apps Flatpak » (Basic: the app's card or
  name and « Mise à jour disponible »; Advanced: both versions), the sidebar counts one per app,
  and « Tout mettre à jour » counts them in its note. Its press (`ActionMsg::ReviewEverything`)
  opens ONE review: the system's, with the Flatpak apps' plan made beside it
  (`ui/review/everything.rs`, `ActionMsg::PlannedBeside`; Confirm waits for both plans), or theirs
  alone when the system is up to date (`Origin::FlatpakUpdates`). The review names the apps,
  counts those left for their own review, and in Advanced lists their plan as any plan. Nothing
  runs before Confirm, which queues the system's plan and the Flatpak one, each in its own lane:
  the Flatpak one with `FlatpakRunner`, as the person (`flatpak update --user --noninteractive
  --assumeyes --commit=<read> -- <ref>` under `systemd-inhibit`, the form an app's own update
  already runs). With the community queue the press is the queue's, and the Flatpak plan is made
  beside its system review; with the system up to date the queue keeps its button and « Mettre à
  jour les apps Flatpak » is the Flatpak review alone. No new root right, helper verb, polkit
  action or `FlatpakArgv` form. Outgoing calls: none new (flatpak's `--user` reads and updates of
  the table in section 5).

  **The apps installed for everyone**, for an administrator's account (the same
  `Accounts::is_admin` the runner holds a run for everyone to) and a system remote at Flathub's
  address, checked and enabled (`updates.rs`, `system_remotes`; any other system remote is never
  asked, its apps are not listed): `FlatpakUpdates` also holds, read on disk at each read and
  plan, one `FlatpakRemoteBackend::for_system_updates` per such remote that holds an app. It reads
  and plans with the same code as the person's (`plan.rs`, `Reads` with `system`: each read is the
  `SystemRun` of the person's form, the installed apps come from `system_read`, the list of
  updates is `ListUpdatesOf` the one remote, `remote-ls --system --updates --app
  --columns=ref,origin -- <remote>`, parsed by the same `parse_updates`, and the remote's refs by
  the same hardened `parse_remote_listing`); each step is the system run of the same pinned
  update, `systemd-inhibit … -- flatpak update --system --noninteractive --assumeyes
  --commit=<read> -- <ref>`, which `check` reads back as `FlatpakArgv::System(Update)`. Flatpak's
  own helper writes it under Flatpak's own polkit (`app-update`, `runtime-update`: `allow_active`
  `yes`; a new runtime is `runtime-install`, Arch's `wheel` rule), never the store's root helper;
  the store's runner refuses it before any run for a standard account (`EVERYONE_REFUSED`). The
  updates that ask for more permissions are left out of `All` and counted in the review, as the
  person's. The two lists are kept apart (`FlatpakLists { mine, everyone }`,
  `Pending.flatpak_everyone`): one that cannot be read says so in its own line (« Les mises à jour
  des apps installées pour tout le monde ne peuvent pas être vérifiées pour l’instant. Les autres
  mises à jour restent proposées. ») and hides neither the person's nor the system's; the plan
  takes the apps for everyone only when their list was read with some in it
  (`StoreApp::flatpak_plan_source`). They are in the same « Apps Flatpak » group (Basic: the card
  of the catalog's system copy, or the id; Advanced: « Mise à jour disponible · pour vous » or
  « · pour tout le monde » on each line, and on each change of the review's details), the sidebar
  counts them, and they are in the same single review: its first line counts the system's updates
  and the Flatpak apps' beside them (« 3 mises à jour »; no size, a Flatpak update says none).
  While the system's list cannot be told (`Listed::Unknown`) the « Apps Flatpak » group is still
  drawn, with « Mettre à jour les apps Flatpak » (their review alone). Without a system Flathub, or
  for a standard account, nothing changes but the « pour vous » word in Advanced. No new helper
  verb, polkit action of the store's or root run; no new host: the system installation's reads
  and update go to the system's Flathub (`dl.flathub.org`), the host the person's own update
  reads reach at the same moment and an install for everyone already reads (table in
  section 5).
- **Search**: results as you type, one row per app, with sort and filters; Community apps, when
  AUR is on (Basic and Advanced) or only seen (Advanced), last, under their own heading; "More results" collapsed at the
  bottom; zero results is never a dead end: it offers to widen the filters, or other next steps.
- **App page**: a banner with the icon, name, developer, tagline and one main button (Install,
  Open, Update, or the job's phase); the source ("Source: …", with "Another source" only when the
  app has several offers); one safety line per Offering ("Runs in a sandbox", "Can see all your
  files", "Not sandboxed"); About, Information, screenshots only when the app has some, and
  similar apps; in Advanced the technical sheet and a comparison of offers (the same technical
  sheet component as the Advanced package details); Remove is secondary. The layout is in
  `ux-information-architecture.md`.
- **Installed**: everything installed explicitly, apps first, then "Tools"; "Came with Hyprnux"
  badges (planned, not built: `hyprnux-edition` would ship the app list, and Remove would be
  disabled only for the shell, terminal, file manager, Settings and the store); a link "See system
  components (N)" opens **System**: Fonts, Drivers, Runtimes, Libraries
  and tools, read-only in Basic (read-only in Advanced too today; install and remove there are
  planned); hardware drivers linking to `hyprnux-droplet` is planned.
- **Updates** (the multi-source shape, planned, not built; the screen as built is above):
  "System update · 350 MB" with one button (the list in Advanced); one row per Flatpak or Snap
  app; "Community apps" when AUR is on, run after the system, each build failing alone; "Update
  everything" in that order; an Arch news banner (below).
- **Sources** (`ui/sources.rs`, window side `app/sources_flow.rs`): the sidebar's foot
  and the `sources` action. « Sur cet ordinateur » lists the sources the detection holds as
  present (the system's apps, Community, Flatpak). « Ajouter une source » offers only what the
  store adds itself, Flatpak: while it is absent and the system's apps can be installed, with the
  Flathub card's words and its very flow (the review of `Enabler::Flatpak`'s fixed install, the
  detection when the action ends, then Flathub; Flathub's part again if only that failed). It is
  offered whatever answer the card kept, so a Flatpak removed after Flathub was added comes back
  here (the card and the banner stay as they were). Opening the screen reads Settings' presence
  again and, Flatpak absent, detects it once more off the UI thread (no timer; nothing is added).
  Then « Réglages › Sources » as plain text, and « Gérer les sources » (`Exec::open_settings_sources`,
  section 3), hidden when Settings is not installed. Advanced adds « Autres sources »: Snap (system
  setup the store does not do), apt (not on this system), AppImage (later). Planned: a card per
  manager with what it brings and costs, and "Log out once to see these apps in the launcher".
- **Transaction sheet**: what changes, a password note, progress, the queue, the result; reachable
  from an indicator while browsing.

**My toolbox.** A short list of slots, one per everyday role, that the user fills at their own
pace. Opening a slot shows the role's well-known choices, the one Hyprnux recommends with its "why"
sentence, and a free search over the whole catalog; picking one installs it through the ordinary
transaction flow, and the slot fills. The toolbox is outside the current navigation: it has no
sidebar entry and no card on Discover until its entry point is designed, and the `toolbox` deep
link stays reserved and opens no page.

| Slot state | Means | Shows |
|---|---|---|
| Empty | nothing installed fills the role, no recommendation available here | the role, "Choose" |
| Recommended | nothing installed fills the role | Hyprnux's pick, its why, Install, "Other choices" |
| Installed | an installed app fills the role, picked here or detected | a check and the app |
| Skipped | the user chose "I don't need this" | greyed, "Add back" |

- **Detection**: an installed app fills its role by itself when it is one of its `choices` or
  matches its `detect` rules (desktop `Categories=`, MIME types, AppStream categories).
- **Progress**: "6 of 9" over the roles not skipped; no score, streak or deadline, nothing
  required, no wording that blames the user; the toolbox closes at any time.
- **Default apps**: filling a role with a `default_app` offers, once and only when asked, "Make it
  your default browser?", which opens Settings › Applications › Default apps on that row; the store
  never changes defaults itself.
- **Power-ups**: off until the user turns one on (developer, designer, musician, gamer…); each adds
  its slots below the base list, with the same mechanics.
- Advanced shows each choice's source, package and exact command. Choices, skips and power-ups
  live in the store's state.

**Basic and Advanced** (two levels): the boolean `showAdvanced` key of
`$XDG_CONFIG_HOME/hyprnux-settings/preferences.json` (that key only, read-only, false when absent or
invalid, at most 64 KiB, a regular file), followed by inotify on the `hyprnux-settings/` folder, since Settings saves
by rename (`src/settings_level.rs`; a debug build's `--qa-level` fixes the level and reads nothing). "See details" on one
transaction is in-memory state, never persisted, and does not change the level. Advanced adds per
Offering: source, repository or remote, package name, version, license, sizes, maintainer,
dependencies, "required by", files, install reason; per plan: each step's exact command, copyable,
and who runs it; the live output, then the log; Flatpak permissions; the AUR review; System actions,
Local packages, `.pacnew` files, cleanup, and the Transactions history. Basic never shows "package",
"repository", "shell", "terminal" or "sudo"; the locale check fails when a Basic string does.
Per screen and wording: `ux-disclosure.md`, `copywriting.md` (they win over the examples here).

**Wording**, Basic: "Updates for your computer", "Update", "Security fixes and improvements. Keep
working while it runs." Install on pacman with system updates: "<app> and 32 system updates".
Prompts are never counted: a second one is announced with "You may be asked for your password
again", and a notification says when a prompt waits behind a hidden window. A Hyprnux repo app is
"Updated with the system". Commit: "Finishing… Don't turn off the computer.", then "Restart to
finish" or "Log out to finish" when needed, decided from the real state: "Restart" when the
running kernel's modules folder is gone or the GPU driver, Mesa, glibc, systemd or the microcode
changed, "Log out" for Hyprland and the shell. Planned, not built: under 20 % on battery, "Plug in your
computer first", with "Update anyway". The rule built today is for automatic updates only: on
battery, or when UPower gives no answer, nothing installs. AUR (if allowed): "Made by a community member, not checked by Hyprnux. It
can harm your computer if its author is careless or malicious. Install only if you trust it.",
plus "Used by many people" / "by few people", "Not updated in 2 years", "No one looks after it".

**Arch news** (planned, not built: no banner and no call yet) before a system update, every
edition: the `archlinux.org` feed (bounded, cached),
items newer than the last successful update only. A manual step blocks Update in Basic with an
explanation and a link, and asks for a confirm in Advanced; an unreachable feed never blocks
("News not checked" in Details). **Closing the window** with nothing past its point of no return
cancels the actions (`SIGINT`, or the password prompt closes) and closes once they stopped. With a
step past it, the store asks: the commit goes on by itself in its own unit even if the store
closes, and only its result is not shown; the keyring's install ends, then the update stops. "Stay
open" changes nothing. "Close" stops what can still stop (as above), then closes without waiting for
the step past its point of no return, and sends nothing to it; with nothing else running it closes
at once.

**Errors**: one sentence, one action, raw output behind "Details"; before the commit, "Nothing was
changed. Your computer is fine to use." A full interruption and recovery specification opens the
pacman phase, each case tested on fixtures. The two rows about an earlier update are the signs a
check at start reads; the store does not run that check yet.

| Cause (detected from) | Basic message | Action |
|---|---|---|
| NetworkManager: no connectivity | "You're offline." | Retry |
| NetworkManager: captive portal | "Sign in to the network first." | Retry |
| mirror 404, "failed to synchronize" | "The download server isn't answering." | Retry later |
| `db.lck` and a pacman process | "Another update is running." | re-plan when it ends, wait for a click |
| `db.lck`, no pacman process in `/proc` | "An earlier update was interrupted." | Advanced: the lock's path; the store never removes it |
| `pacman.log` start without "completed" | "An earlier update didn't finish." | Run the update again |
| not enough space | "Not enough free space (needs 1.2 GB)." | Advanced: free up space |
| signature error, clock not synced | "Your computer's clock is wrong." | Settings' date page |
| other signature or keyring error | "The update couldn't be verified." | Advanced: repair keys |
| a foreign package blocks the upgrade | "<App> (not from Hyprnux) blocks the update." | Remove it; Update it first if store-built |
| removal required by another package | "<Other app> needs this." | Details |
| pacman would ask (providers, conflicts), dependency errors | "This update needs attention." | Details; the Flathub Offering if any; Advanced: the command to copy |
| hook failure (`error: command failed to execute correctly`, exit 0) | "Finished with a problem." | Details, never "Done" |
| plan changed at the root step | "The update changed since you looked." | the new plan |
| helper protocol version differs | "Restart the store to continue." | Restart |
| pkexec 126 (dismissed) | nothing: back to the plan | |
| pkexec 127, account not in `wheel` | "Your account can't install software." | |
| pkexec 127, other (no agent, wrong passwords) | "Couldn't ask for your password." | Retry |

## 3. Privileged execution and security model

The root helper boundary is decided: a pkexec helper with a closed verb list, no repository
verb, and protected packages refused on the root side. The full design is
`docs/privileged-helper.md`, approved by the security review with its conditions written in. No root
code is written before it lands. The commit always runs in a transient system unit with its own
inhibitor; there is no other path. The AUR's entry points are in
`docs/privileged-helper.md` sections 9 and 9bis.

- **As the user:** every read, plans in print mode, the private sync copy, Flatpak (every Flatpak
  argv that writes carries `--user`, except an administrator's install or removal for everyone and
  its Flathub add, which carry `--system` and go through Flatpak's own helper and polkit, never the
  store's), AppImage, snapd calls, and Settings opened on its Sources page (below).
- **As root, through the helper:** the system update, install and remove. With AUR on, also the
  `-U` of a package the person built under their own account (`install-aur`); the build-account
  containers are not shipped. Removing a stale lock (`unlock`) is planned, not built.

### The execution seam

`src/process.rs` is new (Settings' `process.rs` resolves names through `PATH` and captures without
a limit, so it is not the model):

- `Program`: a closed enum of absolute paths (`pacman`, `pacman-conf`, `flatpak`, `systemd-run`,
  `systemd-inhibit`, `gpgv`, `getent`, `whoami`, `makepkg`, `hyprnux-settings`, and the AUR
  build's `nft`, `pasta`, `unshare` and `systemctl`; the root helper's own, section 3); pkexec is
  `elevation::PKEXEC`. No `PATH`, no shell; a program outside the enum is inexpressible.
- Argv from typed builders: fixed flags, `--`, validated newtypes only; environment cleared, then
  `LC_ALL=C`, `PATH=/usr/bin` and what the program needs (`HOME`, `XDG_*`, `GNUPGHOME`, proxies).
- Newtypes in `src/ident.rs`, each with accept/refuse tables: `PackageName` (makepkg's lint rule:
  ASCII `[[:alnum:]+_.@-]`, not starting with `-` or `.`, at most 255 bytes), `RepoName`
  (`[A-Za-z0-9._-]`, not starting with `-` or `.`, at most 128 bytes, `local` and `options`
  refused), `RepoPkg` (the pinned `repo/name`), `AurBase`, `RemoteName`,
  `FlatpakRef`, `SnapName` and `AppId`; `DesktopId` is in the catalog's AppStream module; the URL
  types are in `src/url.rs` (`MirrorUrl`, `MirrorPackageUrl`, `HyprnuxAssetUrl`,
  `ThirdPartyMediaUrl`, `AurInfoQuery`). Cache and state files
  deserialize through these parsers (`serde(try_from)`), never a plain derive.
- Reads: a timeout and a capped streamed read (pacman-conf 5 s and 1 MiB, flatpak reads 120 s and
  1 MiB, 8 MiB for a remote's list).
  Mutations: no kill timeout, a blocking `wait()` on a worker thread, output to the log (64 MiB).
- **Settings' Sources page** (`process_settings.rs`): `Exec::open_settings_sources` is
  the one start of `/usr/bin/hyprnux-settings`, with the fixed argv `--page store-sources`, as the
  person, never elevated, no network. Its environment is `PATH=/usr/bin` and an allow-list of the
  session's variables (display, bus, `XDG_*` folders, language; each at most 4 KiB), never
  `LC_ALL=C`; its own session, signals reset, stdin, stdout and stderr on `/dev/null`. It returns
  at once: a thread of its own waits for its end (no timer), and one runs at a time. No regular
  executable at the path refuses it (`SettingsOpenError::Missing`) before anything starts, with no
  fallback; a fixture runner records the start, the refusing runner starts nothing.
- **Open** (`process_launch.rs`): `Exec::launch` is the one start of an installed app, for a typed
  `LaunchTarget`. Nothing here is chosen from catalog text without a check: a launcher file is a
  `DesktopFileName` (`[A-Za-z0-9._+@-]`, no leading `-` or `.`, at most 128 bytes, no `/`, suffix
  `.desktop`), a Flatpak target takes a typed `app/` ref and the installation it is installed in.
  The argv is always `/usr/bin/systemd-run --user --collect --quiet --service-type=exec
  --property=ExitType=cgroup --slice=app-graphical.slice --` followed by one of
  `/usr/bin/gio launch /usr/share/applications/<name>.desktop`,
  `/usr/bin/flatpak run --user <ref>` or `/usr/bin/flatpak run --system <ref>`: the person's own
  service manager starts the app, so it lives in its own scope and not in the store's. The seam
  reads the target back from the argv's parts and refuses any word more, less or other, and a
  launcher file that is not an ordinary file (a link, a folder, a missing file) at the time of the
  start. `systemd-run` is given `PATH=/usr/bin`, `LC_ALL=C`, `XDG_RUNTIME_DIR` (required, an absolute
  path) and `DBUS_SESSION_BUS_ADDRESS` (optional), each at most 4 KiB; stdin is closed, stdout and
  stderr are capped at 4 KiB, and the call is waited for 10 s at most (it returns once the program
  is executed, so a later failure of the app itself is not reported). A missing program, an absent
  manager or a failure is a typed `LaunchError`, never another way to start the app; a fixture
  runner records the argv and starts nothing, the refusing runner starts nothing, and `Exec::real`
  panics in a test build. The window starts it off the UI thread, one call per app at a time, and
  says a failure in one line over the page (the reason in Advanced only).
  What an app opens with is chosen once per snapshot, in the builder thread (`catalog/launch.rs`):
  a Flatpak app by its ref; a pacman app by a launcher file its package itself lists in the local
  database (`/usr/share/applications/<name>.desktop`), the one its AppStream component declares
  (`launchable`) or that carries the component's id, else the package's only visible launcher. A
  terminal app, a hidden launcher, two candidates or none open nothing: the pill then says
  « Installé » and opens the page. **Restart** (a logind call, refused while a root job runs) is
  planned, not built.

### The transaction protocol

What root runs is what the user reviewed. The steps (details in `docs/privileged-helper.md`
sections 6 and 7):

1. **Handshake.** On a click, the app runs `pkexec
   /usr/lib/hyprnux-store/hyprnux-store-helper-<family>` with no
   argument. Each side's first line is a JSON `hello` with a major `protocol`, which must be
   strictly equal. On a mismatch, the app says "Restart the store to continue". This happens when
   an update replaced the helper under an open store; after a transaction that updated the store,
   the app offers a restart button.
2. **Request.** The app sends `{"t":"request","verb":…,"scope":"system","targets":[…],
   "assumed":{…}}`. The helper refuses a scope other than `system`; User scope never reaches it.
   It re-reads the administrator's locks itself (`hyprnux_policy::read_locks`, `Trust::system()`)
   and refuses a request whose `assumed` values contradict them.
3. **Run folder.** The helper (root) creates its run folder by a descriptor chain:
   - `/run` is opened `O_NOFOLLOW`;
   - `mkdirat` creates `<id>/` and never reuses an existing folder;
   - each of `<id>/`, `db/`, `db/sync/` and `cache/` is root 0711, checked by `fstat` going down
     by `openat`;
   - the file checks take the `cache/` descriptor from that chain.

   0711 rather than 0700: pacman downloads as its `DownloadUser` (`alpm` on a stock Arch) through a
   `download-XXXXXX` folder it makes inside `db/sync/` or the cache and gives to that user, who must
   be able to search the folders above it. That user can neither list nor write them. The helper
   never passes `--disable-sandbox` and never changes `DownloadUser`.
4. **Download step.** With `LC_ALL=C` set by itself, the helper runs
   `pacman --dbpath /run/hyprnux-store/<id>/db -Syuw --needed --noconfirm --ask 64 -- <repo/names>`
   (`SyncInstall::download_step`): the sync and the download of the `-Syu`, into its own databases
   and the real package cache. The user's display copy is never read by root.
   - The helper parses its own transcript. A provider menu, an unresolvable dependency, a corrupted
     file or a key import refuses, with nothing installed.
   - `--ask 64` answers a key import with no. The first missing key may lead to the consented
     keyring pre-step (section 2a). That consent is bound to the hash of the helper's
     `keyring_offer` line, comes before the keyring download, and has one attempt per transaction.
   - Before the point of no return, `cancel`, EOF or SIGTERM stop the transaction: `cancel` becomes
     `SIGINT` to the running pacman. There is no fixed download timeout, and pacman's stall timeout
     stays on.
5. **Outcome.** The helper resolves the plan in print mode against its own databases
   (`-Sup --print-format '%r/%n %v'`, or `-Rsp --print-format %n` for removals, so cascades count;
   `-Rp` for a change of version, which removes the app alone)
   and checks it against the protected list. It takes the local database's fingerprint and sends
   the outcome.
6. **Confirm.** The app confirms with the sha256 of the exact outcome line, which carries the commit
   argvs. It confirms on the earlier click only when the parsed outcome equals the reviewed plan as
   strict sets: every line, the replacements, the removals, and the argv the builder produces.
   Otherwise the new plan replaces the preview and waits for a click. EOF, or no confirm within 15
   minutes, aborts with nothing changed. Accepting the confirm is the point of no return: from
   there, EOF never cancels.
7. **Commit**, in this order:
   1. take `db.lck`;
   2. check the local database's fingerprint again: if it changed, nothing is installed
      (`changed`);
   3. install the helper's own `<repo>.db` files into `/var/lib/pacman/sync`. Only the
      repositories of `pacman-conf --repo-list` count, each file root-owned, a regular file of
      bounded size, opened `O_NOFOLLOW` from the `db/sync/` descriptor. Each is copied through an
      `O_CREAT | O_EXCL | O_NOFOLLOW` temporary file, then `fsync`, `renameat` and an `fsync` of
      the folder;
   4. release the lock and run `pacman --noprogressbar -Su --needed -- <repo/names>`
      (`SyncInstall::commit_step`). There is no `-y`: still a full upgrade, resolving against
      exactly the databases that produced the hashed plan. There is no `--noconfirm` and no
      `--ask` at any stage that changes the system; they stay on the print and download stages.

   **The commit guard** answers pacman over a stdin pipe the helper owns. Prompts are detected on
   a partial line of pacman's output, with a bounded buffer, under `LC_ALL=C`. The only bytes it
   writes:
   - `y\n` at `Proceed with installation? [Y/n]` (or `Do you want to remove these packages?
     [Y/n]`), only once the printed `Packages (N)` list equals the hashed plan; stdin is closed
     right after, so any later prompt (a key import, a corrupt file) reads EOF, which pacman takes
     as no;
   - at `Replace A with repo/B? [Y/n]`, `y\n` only if that pair is in the hashed replacements,
     otherwise `n\n`;
   - at any other prompt, or on any difference, `n\n`, then stdin is closed (`changed`).

   It never sends an empty line, which would take the default yes. `SIGINT` only cancels before
   the point of no return. A conflict or an unresolvable dependency aborts at preparation with
   nothing installed. Recorded with pacman 7.1 in a throwaway VM: EOF answers no to a question; a
   single selection takes its default, and the installation question that follows reads EOF and
   answers no, so nothing is installed; a multiple selection makes pacman exit 1 at once; a refused
   Proceed changes nothing.
8. **Result.** A root 0644 result file `/run/hyprnux-store/<id>.json` (`O_CREAT | O_EXCL |
   O_NOFOLLOW`, then `renameat`) and `/var/log/pacman.log` hold the outcome whether the store is
   still open or not. The store reads it only from its own run: it does not read it back after a
   restart yet, so a result that came while it was closed is not shown. Keeping the id in the store's
   `state.json` is planned, not built.

**Surviving logout and shutdown.** The store starts on the session bus, so pkexec's children stay
in the user's `user@.service` cgroup, which is killed when the last session closes. In a throwaway
Arch VM, two failures showed up without a unit:

- a logout of the last session SIGKILLed pacman mid-transaction and left `db.lck` behind;
- a power-off during the commit left the machine unbootable.

With a transient unit and an inhibitor, every scenario finished, so that is the production path,
and the only one: the commit of step 7 (and the keyring `-U`) runs as
`systemd-run --wait --collect --unit=hyprnux-store-commit-<id>` around
`systemd-inhibit --what=shutdown:sleep:handle-lid-switch --mode=block`. It writes its output to two
root 0600 files under `/run/hyprnux-store/<id>/`, followed by inotify, with no `--pipe` and no
journal channel. The helper has no direct launcher.

**AUR installs** are `docs/privileged-helper.md` section 9bis: `makepkg` builds under the
person's account, and the helper's `install-aur` entry point (`install_local`) takes the package's
bytes on stdin, into a root copy it hashes and reads, then runs one `pacman -U` of that copy. Root
never resolves a path under a user's home. The entry point refuses `install_aur`; the build in a
build account (section 9) is not shipped.

### Root helper and polkit

`hyprnux-store-helper` ships as one small executable per verb family in `/usr/lib/hyprnux-store/`
(`hyprnux-store-helper-<family>`), beside the commit runner `hyprnux-store-commit`. Each is built
from one library, with the family fixed at compile time: never a link, never an
`argv[0]` dispatch. Each of these entry points has its own polkit action, as in
`hyprnux-settings/data/helpers/` (the commit runner has none: it is not a pkexec target):

| Entry point | Action id | Verbs | Keeps the grant |
|---|---|---|---|
| `update` | `org.hyprnux.store.update` | `sysupgrade` | for the session, a few minutes |
| `install` | `org.hyprnux.store.install` | `install` | never |
| `remove` | `org.hyprnux.store.remove` | `remove` | never |
| `maintain` | `org.hyprnux.store.maintain` | `unlock` | never; not implemented: not shipped |
| `install-aur` | `org.hyprnux.store.install-aur` | `install_local` | for the session, a few minutes |

`allow_any` and `allow_inactive` are `no`, and `allow_active` is `auth_admin` on every action but
`update` and `install-aur`, which are `auth_admin_keep` (`data/polkit/org.hyprnux.store.policy`):
polkit keeps the grant per session and per action id for the window polkitd sets
(`ExpirationSeconds`, 300 s by default, set by the administrator). `update` takes no package or
repository from its caller; `install-aur` installs one package the person built, held by root to
`docs/privileged-helper.md` section 9bis's checks and logged, so an AUR app and its AUR
dependencies ask once, and several AUR installs of the store's own in a row ask once for the
window; an update queue revokes the kept grant around each row installed outside the store, so
each of those asks again. `install-aur` keeps its grant by the author's decision: during the window, any process of the session can install a
package that root copies, hashes and checks itself, without a prompt; security records that residual
risk. With a kept grant, any process of the session could send an install or a
removal without a prompt during that window, so no other action keeps one. No wording promises a prompt or the lack of
one: the review says "You may be asked for your password." and the waiting state says "Waiting for
permission…", since the store cannot know whether a prompt is on screen. `repair-keyring` and
`clean-cache` are not in the first helper: the keyring cases are the in-transaction pre-step and repair, and cleanup comes in
a later phase. The helper:

- builds every pacman argv with the private `Argv` constructor, which takes an **allow-list per
  stage**: exactly that stage's options and values, then `--` and targets of its type. Anything
  else is refused. The list of options never used (`--config`, `--root`, `--overwrite`,
  `--hookdir`, `--dbonly`, `--nodeps`, `--disable-sandbox`…) stays as documentation and a test;
- takes no argument, reads only `PKEXEC_UID` from its environment (to name who asked, never to
  read that user's files), and sets `LC_ALL=C` and `PATH=/usr/bin` for every child (pkexec keeps
  `LANG` and `LC_*`, and a `systemd-run` unit inherits `LANG` from `/etc/locale.conf`). The parsers
  also fail closed on output they do not recognise (section 2a);
- re-validates every operand with the newtype patterns, refuses group names, a duplicate (the
  same package name, with or without a repository: the whole request) and a repository outside
  `pacman-conf --repo-list`;
- re-reads the locks and passes every verb through the edition hook,
  `policy(verb, scope, plan with %r, locks)`. In v1 the hook applies the locks only, and any new
  rule needs a security review;
- refuses a plan that would remove a protected package by any route (directly, as a dependency, by
  a `replaces`, by a conflict), or that would update or install one from outside its repository
  group. The list is a root-owned data file shipped with the helper,
  `/usr/lib/hyprnux-store/protected-packages.json`, with no `/etc` override; an unusable file
  refuses every mutation. Its repository groups are `ARCH` (`core`, `extra`, `core-testing`,
  `extra-testing`) and `HYPRNUX` (`hyprnux-core`, `hyprnux-pro`, `hyprnux-enterprise`, `hyprnux-testing`: ours, signed), and its v1
  names are in `docs/privileged-helper.md` section 5.4;
- for `unlock` (not implemented: not shipped), refuses unless `db.lck` exists, no process maps `libalpm.so` (`/proc/*/maps`), none
  is named `pacman`, `pamac-daemon` or `packagekitd`, and the lock has the same identity and mtime
  at removal;
- reports "installed as …pacnew" lines and hook failures. Its record is the relayed output and
  `pacman.log`; there is no log folder of its own;
- exits with documented codes that avoid 126 and 127 (pkexec's). A debug build exits 9 when a
  sandbox or fake variable is set while it runs as uid 0; a release build never reads those
  variables;
- is built without `net`, and holds no `iced`, `wgpu`, `winit` or `zbus` code
  (`scripts/check-release-no-sim.sh` checks each entry point).

Before `pkexec`, the app checks each entry point and every folder from `/` down to it, by
descriptor: present, root-owned, not group- or world-writable, not a link (`src/elevation.rs`). A
failure refuses before any prompt. Comparing the installed
helpers with the repository's copies is a release QA gate.

### Test and QA seams

The same guards as Settings' `Elevation` (`write.rs`):

- `Elevation` (`src/elevation.rs`, its table in `decide`): `Pkexec` (absolute) in a non-test
  build: a debug one, as the package (the latest build run by `cargo run`), and a release
  one with the `pkexec` feature only; a test build, debug or release, gets `Refuse`. A debug build
  gets `Helper(stand-in)` instead when `HYPRNUX_STORE_ELEVATE_CMD` **and** `HYPRNUX_STORE_ROOT` are
  absolute (either alone refuses) and the stand-in neither is nor resolves to `pkexec`, `sudo`,
  `doas`, `run0`, nor is setuid/setgid; an override that cannot apply is `Refuse`, never the real
  pkexec. A release build that sees any `HYPRNUX_STORE_*` variable refuses. `Refuse` spawns
  nothing.
- `Exec`: `Real`, `Fixture(dir)` (by program and argv; an unexpected argv fails), `Refuse`; the
  app never runs a mutation itself (the root helper does, through the elevation above), and a
  debug helper runs only its sandbox's stand-ins or nothing; a missing fixture is an error. `Net`
  and the state and cache folders are the real ones in every build but a test, a debug one
  included (`seam::app_real_decision`); the session bus and the timer's units folder stay off in a
  debug build (`seam::real_decision`); tests default to `Refuse`.
- `Root`: an absolute sandbox folder (debug only) replacing the system paths the store reads and
  the helper writes.
- `--qa-appstream-dir <dir>` (debug builds only, absent from the release binary): the AppStream
  folder the catalog reads instead of the system's. A folder that is missing or refused stops the
  run; it never falls back to `/usr/share/swcatalog`. pacman stays the real one, read-only.
- `--qa-editorial-dir <dir>` (debug builds only, absent from the release binary): that folder's
  `editorial.json` alone is the editorial file, read with every check of the system's (the folder
  and the file the developer's, closed to others, no link). A file that is missing or refused stops
  the run and `--check-catalog`; the system's file is never read in its place. Its entries are
  matched like the real ones, `(repo, package)` and pin included; `--qa-filters picks` needs it.
- `--qa-sim <fixture.json>` (debug builds only, absent from the release binary): every plan is a
  `SimBackend`'s and every run a script's (`src/runners/sim_script.rs`), in every lane; the window
  says so in a banner above every page and sheet. `Runners::Sim` holds no `Elevation`, and
  `Elevation::from_env` is never called, so no pacman runner can be built. The fixture is opened
  `O_NOFOLLOW`, must be a regular file by `fstat`, at most 64 KiB by the read, and has no unknown
  field; anything else exits 2 before the window, with nothing run in its place. A `hold` waits in
  one `poll` on `$XDG_RUNTIME_DIR/hyprnux-store/qa-sim-step` (0600, ours, not a link) and the
  action's cancel, with no timeout; `printf n >` it releases one hold. A simulation neither forwards
  to a running store nor answers other launches. In a `net` build, the Updates screen's community
  apps are then the installed packages the sim does not offer, against the kept archive.
- `--qa-queue all|store|community` (debug builds only, absent from the release binary; only with
  `--qa-sim`, else exit 2): once the Updates list is read with the catalog built, the queue starts
  as its button starts it, and the system's review it opens is confirmed once planned. Runners
  that are not the simulation refuse it (said on stderr, nothing started), never a real action.
- `tests/fixtures/fake-pkexec` runs the repo's helper unprivileged against `fake-pacman`,
  `fake-pacman-conf`, `fake-systemd-run` and `fake-systemd-inhibit` transcripts. It refuses an
  unknown entry point, uid 0, a missing sandbox and a stand-in that is the real program. Modes and
  the helper's own tests: `docs/privileged-helper.md` section 8. Nothing in a test or QA run starts
  a real pacman, pkexec, sudo, makepkg, nspawn or network command.
- One launch verdict, like Settings' `launch::Instance::for_launch`, computed once before any
  elevation: any QA flag or fixture variable makes a QA instance whose seams are fixtures or
  `Refuse`. Real root runs only in a throwaway Arch
  container (the repo's Docker setup).

### Threat model

| Threat | Defense |
|---|---|
| Malicious catalog or editorial text | plain text, control characters (C0, C1), bidi controls, zero-width and other invisible characters (`invisible::is_invisible`) stripped from the catalog's shown text (name, summary, developer, description, captions, keywords, license; ids and URLs are checked as written), length caps, bounded XML; the editorial file refused whole on any control, separator or format character, unknown key or broken bound, never stripped |
| An editorial mark on an app another repository would install | a mark needs the `(repo, package)` pair on the app's own Offering and the index's proof that pacman installs that name from that repository first; an unproven order marks nothing; no fallback to a name, an alias holder or the last good file |
| Names reaching a command, option injection | newtypes, argv only, `--`, `repo/name`, helper re-validation |
| A sync without the upgrade (partial upgrade) | one `-Syu` builder, `-Sy` alone inexpressible and tested |
| Reviewed plan differs from what runs | the shown plan is an estimate; root parses its own download step and the user's confirmation binds the hash of that outcome and the commit argv. At the commit, root takes `db.lck`, re-checks the local database's fingerprint, then installs those same validated databases into `/var/lib/pacman/sync` (atomic `renameat`, from its own root folder, never the user's copy) and runs `-Su`. The commit guard answers pacman's prompts over stdin: yes to Proceed only when the `Packages (N)` list equals the hashed plan, yes to a replacement only when the pair is hashed, no to anything else, then stdin is closed; a conflict or unresolvable dependency aborts at preparation with nothing installed |
| Root following links planted in a user-owned folder | root never uses a user path as a `--dbpath`: `HelperDbPath` is only `/run/hyprnux-store/<id>/db` for a validated id, `<id>/` is made by `mkdirat` and never reused, each level is checked by `fstat` going down by `openat`, the file checks take the `cache/` descriptor, and the user's display copy is never read by root |
| A stale or tampered client view of the administrator's locks | the helper re-reads the locks itself and refuses a request whose `assumed` values contradict them |
| A kept polkit grant used by another process of the session | `update` and `install-aur` keep their grant (a few minutes, per session). `update` takes no argument, so the other process can only start the same update; `install-aur` installs only a package root copies, hashes and reads itself, never a protected name or relation, with a journal entry of each attempt (kept by the author's decision; security records the residual risk). Every other action asks each time |
| Third-party repo or remote shadowing an app | `repo/name`; other remotes labelled, never preferred |
| AUR package, foreign package taken for one | off by default in every edition and lockable, plain warning before every download (`sources.aur.confirmEachInstall`) and label, every recipe file opened before Build, `makepkg` under the person's own account (never root), the built file read without following a link and confirmed (name, version, fingerprint) before the password, one `pacman -U` by the helper; only store-built packages tracked. Nothing isolates the build and the installed package is the author's code as root (`docs/privileged-helper.md` section 9) |
| Commit cut by Cancel, logout, crash, shutdown, lid | download and commit split; Cancel only before the point of no return; commit in a transient system unit with its own inhibitor |
| Network: downgrade, LAN probing, DNS rebinding, tracking | https-only redirects, an allow-list of public addresses checked on the resolved address at every hop, `no_proxy` targets checked too, an unusable proxy refused, images only after consent, no identifiers, no network code in the helper's build |
| A tampered sync database from a mirror (the private copy) | the repository's database `SigLevel` before a byte is written: the signature checked by gpgv on the bytes written, its primary key in a `*-trusted` list and no key in a `*-revoked` one; a refused signature keeps the old pair and no other server is asked. Accepted risk: a repository at `DatabaseOptional` (Arch's) whose mirror serves no signature is taken unsigned, as pacman takes it; root's own `-Syuw` checks again with pacman's rules before anything is installed |
| A tampered AppStream package from a mirror | `%SHA256SUM%` and gpgv against pacman's keyring before a byte is unpacked, the sync databases' rule: its primary key in a `*-trusted` list and no key in a `*-revoked` one, so a key root added without `pacman-key --lsign-key` signs nothing taken; the bytes checked are the bytes unpacked (sealed `memfd`) |
| Another user's or a linked tree in the user's AppStream cache | the catalog and its icons read it only from a private folder of the user's, each folder and file theirs and closed to others, no link followed, with the system folder's bounds; whoever can write it already runs as the user. Accepted risk: the catalog maps an app to a package name, so a tampered tree could make a click install another package from the configured repositories, still signed and still behind the administrator's prompt |
| Image and archive bombs, traversal, symlink swaps | byte, pixel and decompressed caps; extraction beneath a fresh folder; root never walks a user path |
| Deep links as an attack path | the IPC opens pages only, never an action |
| Prompt fatigue | prompts only after a click, never from a background check |
| An app installed for everyone that is not the one reviewed | an install for everyone only by an administrator (`wheel` by name), from the system Flathub or the checked file; the system installation read by descriptor, root's and closed at every level; the pulled commit read again just before the deploy, the active one after it, « Retirer » offered when it differs. Accepted (Arch's polkit, `app-update allow_active=yes`): any active account can update a system app or runtime without a password |

## 4. Data flow and state

```
launch (D-Bus activated, org.hyprnux.Store implements org.freedesktop.Application)
  |- second launch: Activate / Open(uri) / ActivateAction(page) on the running one, then exit
  |- read $XDG_CONFIG_HOME/hyprnux/store.json (else ~/.config/…), the edition's store-policy.json and store-locks.json, Settings' preferences.json
  |- build the catalog snapshot in memory (building state until the first one lands)
  |- detect backends (file and socket checks only, off the UI thread: src/sources/)
  '- background: fingerprint inputs (path, size, mtime); rebuild if any changed; swap it in
```

The `.desktop` has `DBusActivatable=true`. The IPC only navigates: `Open` takes
`hyprnux-store://app/<id>`, `hyprnux-store://updates` (the Updates screen; exactly that text), `appstream:<id>` or a `.flatpakref` whose `Url` parses to
`https://dl.flathub.org/repo/` (the app's page; one page per call, the last valid link),
`ActivateAction` takes `search(<text>)`, `updates` (the Updates screen), `sources` (the Sources screen) or `toolbox` (reserved, no page yet); none
installs, removes or updates. The command line takes the same links and `--search <text>`. The
catalog snapshot is built in memory off the UI thread; the UI shows a building state until the
first one lands; nothing is persisted yet.

**Watches** (inotify only, `hyprnux_appearance::file_watch::TargetsWatch`):

| File | Means |
|---|---|
| `/var/lib/pacman/db.lck` | a pacman run started or ended; re-check after each drain (a short run can coalesce) |
| `/var/lib/pacman/sync/<repo>.db` | the system databases changed |
| `/var/lib/pacman/local/` | a package was installed, upgraded or removed |
| `/etc/pacman.conf` and the whole `/etc/pacman.d/` folder | servers or gating changed: re-check |
| `store.json`, `store-policy.json` and `store-locks.json` (`/usr/lib` and `/etc`) | settings or policy changed |
| `/usr/share/hyprnux-store/editorial/editorial.json` (its name in the folder: created, renamed in or closed after a write; `alpmtmp.*` wakes nothing) | editorial data changed: the file is read again and the catalog rebuilt |
| `~/.config/hyprnux-settings/preferences.json` | Basic or Advanced changed |
| `~/.icons`, each data folder's `icons/` and the active theme's folders, `/usr/share/pixmaps` | an icon was installed or a theme changed: the icon cache is cleared |
| `/run/hyprnux-store/<id>.json`, and the transient unit's two output files under `/run/hyprnux-store/<id>/` | a running or finished commit's outcome and progress |

The person's Flatpak folders are watched by inotify too: the name `active` under
`<user dir>/appstream/<remote>/x86_64/` (a refreshed catalog rebuilds the snapshot) and
`<user dir>/app/` (an install or removal made elsewhere). Never a timer.

Planned, not built: watching `/usr/share/swcatalog/xml/<repo>.xml.gz` (Arch AppStream updated),
the system installation's `.changed`, `/usr/bin/flatpak` and `/run/snapd.socket` (a source
appeared or vanished).

**App icons** (`src/icons/`, iced-free; `src/ui/icons.rs` for the window): an app's `Icon=` value
becomes a bitmap through `hyprnux-icons` (the freedesktop theme lookup, then a PNG or SVG rasterizer
for hostile files), off the UI thread. The theme is `iconTheme` of the merged `appearance.json`
(Settings' own read), the folders are `~/.icons`, each data folder's `icons/` (Flatpak's exports
included) and `/usr/share/pixmaps`. A view asks `IconService::request_icon(name, cached, size)` for each icon it
draws, every frame: it takes one lock, answers from the cache, or queues the key and answers "not
yet"; it never reads a file or waits. Two workers draw with `render_bounded` only (250 ms each, the
file and decode limits of `hyprnux-icons`); a name the theme does not know, or a bitmap that is not
the exact one asked for, is `Missing` and the card shows the initial-letter tile. A file the theme has
but no bitmap came for (refused, too slow, pool busy) is a late miss: the card keeps the loading
tile, and the key is queued again, twice at most, only when nothing else is queued or drawing, on a
view pass that something else caused (a busy pool answers at once, and nothing says when it frees).
A key already queued or being drawn is not queued again. The queue holds 256 keys and serves the newest first: when it is full the oldest
is dropped, since by then it scrolled off screen, and a view that still shows it asks again. The
cache keeps 1024 answers and 32 MiB (500 cards at two sizes: a 96 px and a 64 px bitmap each, 25 MiB),
the least recently used first out. Bitmaps are drawn at twice the logical size and become one iced
image handle each, once, on the worker. The theme's folders are followed by inotify
(`IconResolver::folders` for the sizes asked); an event clears the whole cache (it names a folder,
not an icon) and the next frame asks again; a watch that cannot be built leaves the cache as it is
and `is_following()` false. A finished drawing wakes the window through a subscription, never a
timer.

**Catalog icons**: an app that is not installed has no file in the icon theme, so AppStream's
`<icon type="cached">` fills the gap. Order for one card, a single request carrying the stock name
and the cached reference: the theme lookup above (active theme, `Inherits`, `hicolor`, loose
folders, `/usr/share/pixmaps`); when the theme has no file of that name, the cached icon; when
neither exists, or the cached icon is refused, the initial-letter tile. A late miss stays a late
miss (loading tile, retried), never a step down the order. The cache key is the stock name, the
cached reference and the pixel side, in the same LRU and the same 32 MiB budget; no disk cache (a
decode takes 1 to 4 ms, 56 ms at worst over the 3 843 Arch icons on a loaded machine). If one is
ever needed: under `$XDG_CACHE_HOME/hyprnux-store/` (absolute only, else none), folder 0700, written
to a temporary name and renamed, read back with every cap below as an untrusted source.

- **Trust root**: `/usr/share/swcatalog/icons` (from the `SystemRoot`), or the `icons/` of the
  cache's tree the catalog read, and nothing else in v1: no `type="remote"`, no Flatpak
  `active/icons/` (with the Flatpak catalog, after its own review). Each collection's cached icons
  carry the tree it was read from, and are looked up there only. The system's is opened once per
  generation with `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`; `fstat` must show a folder owned by root
  with no group or other write bit. The cache's is the descriptor the catalog's read opened (a
  private folder of the user's), and an icon of an older read is not looked up. The same check
  applies to each origin and size folder and to each file, with the user as the owner in the
  cache's tree. A failed check, or `openat2` missing from the kernel, turns catalog icons off for
  the generation: letter tiles, one counted reason, no other path tried.
- **Origin binding**: a component's cached icon resolves only under the folder named by its own
  collection's `origin` (`archlinux-arch-extra`), carried with the component through the merge to
  the item, never mixed with another collection's. The origin is an `OriginName`: ASCII letters,
  digits and `_ . -`, not starting with `.` or `-`, 1 to 255 bytes; a collection without a valid
  one gives no cached icon. Size folders come from a closed list: `48x48`, `64x64`, `128x128` and
  `48x48@2`, `64x64@2`, `128x128@2` (Arch declares 86 `@2` icons but ships no `@2` folder). The
  pick: among the sizes the component declares, in pixels (side times scale), the smallest at or
  above the side asked (112 px for a tile, 80 for a row: `128x128`), else the largest; the
  renderer scales it to the exact side. A missing file or folder tries the next declared size;
  any refusal ends the lookup for that icon.
- **Name**: an `IconName` (one component, no `/`, `.` or `..`, no control character, at most 255
  bytes; Arch's longest is 79) whose extension is `.png` or `.jxl` and whose bytes start with that
  format's signature. Opened by `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS |
  RESOLVE_NO_MAGICLINKS)` from the size folder's fd (itself opened the same way from the origin's,
  and that from the root's), `O_RDONLY | O_NONBLOCK | O_NOCTTY | O_CLOEXEC`; `fstat` must show a
  regular file of at most 256 KiB, read with a cap of one byte more. 256 KiB is the raw size of
  the largest declared bitmap (256 x 256 RGBA) and eight times the largest real file (32 KiB).
- **Decoding**: on the icon workers through `render_bounded` only (250 ms, the process-wide
  pool). PNG under `image::Limits` as above. JPEG XL is needed from v1: Arch ships its cached
  icons as `.jxl` only, at every size, so a PNG-only reader would show none. The decoder is
  `jxl-oxide` 0.12.6, pure Rust, with `default-features = false` (no rayon, no lcms2 or moxcms;
  15 new crates), not `forbid(unsafe_code)` (its `unsafe` is SIMD kernels and buffer views), in a
  `jxl` feature of `hyprnux-icons`, off by default, that only the store enables. Its version is pinned by the lock,
  and a bump is called out in its own commit. Bounds: `JxlThreadPool::none()`,
  an `AllocTracker` of `MAX_DECODE_ALLOC` for its pixel buffers, the header read (`try_init`)
  before any frame. The image is refused unless its width and height equal the folder's side, it
  has no animation and no embedded ICC profile (no color management is built in); then keyframe
  0, to 8-bit RGBA. All 3 843 Arch icons pass: lossless, sRGB, still, exact size. The decoder
  runs only on `render_bounded`'s worker (its 4 MiB stack: a test decodes every real icon on a
  stack that size, since an overflow would end the process), and panics unwind (no
  `panic = "abort"` in either crate's profiles): a decoder panic is a counted `decode` refusal.
- **Limits of the trust**: these inputs are root's files from signed packages, which is what
  makes the decoder acceptable. A source that is not root's (a Flatpak remote's icons, an AUR
  build) never reaches it without its own review and a fuzzing pass. The `SystemRoot` is always
  `/` in a release build; only tests and debug builds move it. A configurable root in release
  would need the whole parent chain checked.
- **Refusals** are counted by a fixed reason (`not-owner`, `writable`, `link`, `not-regular-file`,
  `too-large`, `bad-extension`, `bad-signature`, `bad-header`, `decode`), logged once per reason,
  never with a name.
- **No path from metadata**: an `IconName` holds no `/`, so catalog data never reaches the theme
  lookup's absolute branch (`hyprnux-icons`' `lookup`, kept for a desktop entry's own `Icon=`);
  `type="local"` icons stay dropped (`Origin::default()` trusts no folder).
- **Tests** use fixture folders under `tests/fixtures/swcatalog/icons/<origin>/<size>/` through a
  sandbox `SystemRoot`, never the real `/usr/share`; the expected owner is root in every build,
  the test's own uid only through a test-only seam. Cases: theme hit wins, cached fill, letter
  tile; another origin's file is never found; size pick and fallback to the next size; links (file
  and folder), a fifo and a group-writable folder made at run time in the test folder;
  oversize, truncated, wrong-signature, wrong-size, animated and ICC JXL; a missing root; each
  refusal counted once.

**Update checks**: the one check that fetches is `hyprnux-store --check-updates`, run on the
settings' schedule by the user `hyprnux-store-updates.timer`
(packaged `OnCalendar=*-*-* 12:00:00`, `Persistent=true`, `RandomizedDelaySec=10min`), enabled for everyone
by a static link in `/usr/lib/systemd/user/hyprnux-session.target.wants/`, so it runs in a Hyprnux
session only, where the notification server lives; `mask` turns it off. It is the one sanctioned timer:
the "no timers" rule targets file watching, which stays inotify everywhere. The window reads
what waits from its index (no command), rebuilt through inotify whenever pacman's sync or local
databases, `pacman.conf` or `pacman.d` change (`backend::pacman::live`), and reads it again after
a queue's system update. It also refreshes its private copy of the lists by itself:
at its start, on entering Updates and before a plan, the timer's own conditional round on the
same mirrors (**The window's refresh**, section 2a, pacman), never a list check of its own, no
notification and no state file. There is no "Check now" and no libalpm hook. `hyprnux-store
--check-updates` has no window, is read-only and never prompts, skips metered links unless allowed
and runs unless `updates.mode` is `off`; it writes `~/.local/state/hyprnux-store/updates.json`
atomically (the shell's badge reads it with inotify) and sends at most one notification per new
update set, with an "Open" action. An `flock` keeps it and the app apart. Nothing installs without
a click.

**The schedule** (`src/autoupdate/`): `updates.frequency`, `updates.weekday`, `updates.monthDay`
and `updates.time` are read into closed types (an enum, an enum, 1–28, `HH:mm` read strictly on
its 5 bytes); a value they cannot hold is that key's default. `hyprnux-store --apply-schedule`
writes the timer's drop-in `~/.config/systemd/user/hyprnux-store-updates.timer.d/schedule.conf`
from those types alone (`[Timer]`, an empty `OnCalendar=`, the new calendar, the fixed spread and
`Persistent=true`, nothing else), replacing whatever was there, 0600 in a 0700 folder opened
without following a link; the default schedule removes it. Only on a change, it asks the user's
systemd on the session bus to `Reload` and `TryRestartUnit` the timer. It is started by
`hyprnux-store-schedule.path` (`PathChanged=` on `%E/hyprnux/store.json` and both lock files,
inotify through
systemd) and once per session; its service may write that folder only. Each run reads the settings
again: nothing earlier is trusted.

**Installing by themselves** (`src/autoupdate/install.rs`, `net` builds): each scheduled run also
starts `hyprnux-store-autoupdate.service` (`Wants=` from the updates service), which runs
`hyprnux-store --auto-update`. It does nothing unless `updates.mode` is `install-apps` and Flatpak
is on. Then, each step leaving at its first « no »: NetworkManager must say full connectivity on a
link that is not metered (metered only with `updates.onMetered`; unknown is a « no »); Flatpak lists
the person's apps with an update (`--user` only: the system's Flatpak apps and pacman are never
touched, there is no root and no pkexec here; without Flatpak installed the run stops as
`flatpak-missing`, exit 0, while any other unreadable list is `list-failed`, exit 1); UPower must
say mains (the battery or no answer: every update waits). Each app is then vetted: its remote still
follows it (it is listed, with no `eol` or `eol-rebase` option: without `--all`, Flatpak 1.18.4
leaves an ended app out and prints each followed ref alone, its empty options trimmed with their
tab, so a ref alone is followed unless some line has options, and a ref with a tab and only blanks after it is a line of an end-of-life text, never followed), the commit the remote offers is read, the metadata of
that commit and of the installed app are compared, the new runtime must be followed by the same
remote, and any added permission (a new value, key or section outside the app's own description, or
a dropped `!` negation) keeps the app waiting. A vetted app is updated alone, pinned to that commit
(`--commit=`), under `systemd-inhibit --what=sleep:shutdown --mode=block`. Every Flatpak run is an
argv built from typed values (`src/flatpak_argv.rs`) and checked again against its shape before
`Exec::flatpak` starts it. One notification tells the counts (updated, failed, waiting), never a
name. A debug build refuses every run: it reports and installs nothing.

Today `--check-updates` reads `updates.mode` first: `off` leaves at once, with no
NetworkManager read, no `pacman-conf` run, no request, and no state folder made. It removes an old `updates.json` (under the state folder's `flock`, silently skipped when another check holds it), so the badge goes at the next scheduled check, not the moment Off is chosen. It refuses to
run as root. It takes an exclusive, non-blocking `flock` on the state folder until the file is
written (held by another check: `busy`, nothing written), reads NetworkManager once, runs the
check and writes `updates.json`, version 2 (the format and a reader's rules: `docs/updates-json.md`): the state (`ok`, `offline`, `portal`, `metered`,
`busy`, `failed`), the copy's date, the badge's two counts `ready: {apps, system}` (`ready.rs`), what the refresh did per repository, and the list (source,
name, from, to, repository, and `seenAt`, kept while the same version is offered). At most 4,096
entries and 1 MiB, else `truncated`; an entry out of the rules (printable ASCII without space, at
most 255 bytes a name and 128 a version) is left out and counted. A check that cannot make a list
keeps the previous one, and so does a check whose refresh left a repository behind while the
network served (a failed or skipped repository, or a round stopped part way: `failed`, cause
`not-refreshed`); the copy's date is its oldest database, so a repository left behind is never
hidden by a newer one; `db.lck` writes nothing. The folder is 0700 and the user's, the file 0600,
written beside its name and renamed; a reader takes a link, a file that is not the user's or is
open to others, a file too large, of another version or with a count above 4,096 as absent. The state folder is a seam like
`Net`: the real one in every build but a test, which panics when it asks for it (a refusing seam
writes nothing and reports `"state-file":"refuse"`). The report on stdout holds fixed words, numbers and
repository names, never a package name or a server (which may carry credentials), and what was
done about the notification (`sent`, `off`, `nothing-new`, `no-server`, `refuse`, `not-tried` when
busy, `not-built` without the `net` feature).

**The AppStream data** lags the databases (the package is rebuilt about weekly), so the same check,
with the network allowed, fetches it into the user's cache when its repository has a newer one;
nothing runs as root and `/usr/share/swcatalog` is never written. The entry is pacman's: the first
repository of the order that upgrades from and lists `archlinux-appstream-data`, read from the
private copy. That repository must be `extra` or a Hyprnux repository (`HYPRNUX_REPOS` in
`ident.rs`: the editions', and `hyprnux-testing`, where our packages are published until v1) and
declared by no file of `hyprnux-repos.d`, else nothing is fetched (`source`), never from the next
one. Nothing is fetched when the installed package, or the cache, is at that version or newer.
The file comes from the
repository's servers (an `https` URL, no query, at most 64 MiB), must match `%CSIZE%` and
`%SHA256SUM%`, then `/usr/bin/gpgv` checks `%PGPSIG%` against `/etc/pacman.d/gnupg/pubring.gpg`
(the very check of the copy's refresh, `sigcheck.rs`): both in sealed `memfd`s, the signature at
descriptor 3, its status lines read as a whitelist (exactly one good signature, nothing else), the
primary key in a `/usr/share/pacman/keyrings/*-trusted` list (`untrusted-key` otherwise), and
neither the signing key nor its primary key in a `*-revoked` list (gpgv reads no trust database;
`revoked-key`). The archive is hostile:
one zstd frame (window ≤ 64 MiB, ≤ 64 MiB decoded, nothing after), raw tar headers of types `0` and
`5` only, at most 16,384 members, a whitelist of paths (`.PKGINFO`, whose name and version must be
the entry's, `.BUILDINFO`, `.MTREE`, `usr/share/swcatalog/xml/<repo>.xml.gz`, the icons of the read
sizes), each with its bound and all within `%ISIZE%`; anything else refuses the whole archive. It is
unpacked into `appstream/staging-<random>/` by descriptors, with names built by the store, flushed,
then swapped with `appstream/current/` in one `renameat2(RENAME_EXCHANGE)`; the old tree becomes
`previous/`, and a failure leaves `current/` as it was. `current/manifest.json` says which package it
came from. The report's `appstream` gives the outcome (`replaced`, `current`, `system-newer`,
`older`, `no-network`, `absent`, `source`, `refuse`, or `failed` with a cause), never a URL or a gpgv
line. The catalog reads the tree, from the moment it is swapped in, while it is newer than the installed package (Snapshot, above);
`--check-catalog` says which it read (`appstream.folder`: `system`, `cache` or `qa`).

**The notification** goes out when `updates.notify` is on, the list is not empty and one of its
entries was first seen after `notifiedAt` (or nothing was ever told): a list that only shrinks or
stays the same says nothing, and one run sends at most one. It is a plain `Notify` on the session
bus to `org.freedesktop.Notifications`, the shell's server, like any app's: the app's name,
`system-software-install`, a summary that is the count in its plural form (never a package name, and
counted from the entries the file keeps), a fixed body escaped for markup, hints
`desktop-entry=org.hyprnux.Store` and `urgency=1`, the server's own expiry. With `--await-open`
(the unit passes it) it also carries the actions `default` and `open` (« Open »): subscribed before
`Notify` to the signals of the server's unique name on its path (64 queued at most), the process
waits, once the file is written and the lock let go, at most 8 hours: `ActionInvoked` `default` or
`open` for that id from that sender sends one `ActivateAction("updates")` to `org.hyprnux.Store`
(the bus starts the store if needed), with the server's `activation-token` when valid;
`NotificationClosed` for that id ends the wait; at its end the notification is closed
(`CloseNotification`). Any other sender or id is ignored. Without `--await-open`: no subscription,
no action, and the process exits after its report. The name's owner is asked first, and the call
goes to that unique name; the server's identity (the bus's id and that unique name, neither ever reused) is kept with
`notificationId`, which is passed as `replaces_id` only to that same server, else 0. `notifiedAt`,
`notificationId` and `notificationServer` are written only after a server answered, under the same
`flock` and in the same atomic write as the list; with no server nothing is recorded and the next
run tries again, and nothing is sent when the state folder refuses (it could not be recorded). The
session bus is a seam like the state folder, but the real one in a release build only: a debug
build's state folder is the user's, its session bus refused (it never takes the session's single
instance).

**The units** (`data/systemd/`, installed with the package): the timer above and
`hyprnux-store-updates.service`, a `oneshot` that runs `/usr/bin/hyprnux-store --check-updates
--await-open` directly (no shell) as the session's user, `PartOf=graphical-session.target`,
`Nice=10`, idle I/O, bounded by `TimeoutStartSec=9h` (an hour for the downloads, then the 8-hour
wait; the timer starts no second run while it is active). Its sandbox: `NoNewPrivileges`, `ProtectSystem=strict` with only
`%t/hyprnux-store`, `%S/hyprnux-store` and `%C/hyprnux-store` writable (made 0700 by systemd before the run),
`RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, `LockPersonality`, `RestrictNamespaces`,
`SystemCallArchitectures=native`, `UMask=0077`.

The pacman update list is read from the same index: an installed package is listed when its
origin is a repository (the first repository of the order serves upgrades), that repository offers
a version and `vercmp` finds it newer than the installed one, and `IgnorePkg` and `IgnoreGroup` do
not hold it back. Both come from the `[options]` of the one `pacman-conf` run of the check (the
store never reads `pacman.conf` or its included files itself; at most 1,024 entries a list, 255 bytes
an entry), and are read as libalpm reads them: globs over the whole name, the last matching entry
decides, `!` is an exception. The groups are the ones of the offered entry, read from `%GROUPS%`
(at most 64 of up to 255 printable characters, counted with the other list items); a package whose
groups could not be read is not listed while a group pattern exists. One check is one
`pacman-conf` run, one private copy and one index; it stops as busy when `db.lck` exists and
starts no watcher. A first repository with `Install` but without `Upgrade` leaves its packages
out, a false negative.

| Path | Content |
|---|---|
| `$XDG_CONFIG_HOME/hyprnux/store.json` (else `~/.config/hyprnux/store.json`) | settings, written by Settings |
| `/usr/lib/hyprnux/store-policy.json`, `/etc/hyprnux/store-policy.json` | the edition's source policy, read-only |
| `/usr/lib/hyprnux/store-locks.json`, `/etc/hyprnux/store-locks.json` | the locked keys, `store.json`-shaped, read-only |
| `$XDG_RUNTIME_DIR/hyprnux-store/pacman/` | the private copy of the sync databases |
| `~/.cache/hyprnux-store/` | `appstream/` (the fetched AppStream data); `aur/` if AUR (the archive, and `recipes/<base>/` once reviewed); `media/` (the app pages' screenshots, 64 MiB at most) |
| `~/.local/state/hyprnux-store/` | `updates.json`; `transactions/`; `community-installs.json` if AUR; `appimages.json` lives in `~/.local/share/hyprnux-store/` |
| `/run/hyprnux-store/`, `/var/cache/hyprnux-store/` | root run folders and result files; built AUR packages |

Planned, not built: the editorial assets in `media/`, `news.json` and catalog snapshots in the cache; `state.json`
(window, running unit, read news, image consent answer, toolbox) and `transactions.json` in the
state folder.

Caches may be deleted at any time. User logs past 90 days or 200 runs are pruned at startup; each
run's history entry lists the `.pacnew` files it produced. The history reads `pacman.log`
(read-only) only for what happened outside the store.

**The journal's locks** (`planner/journal.rs`, `planner/journal/recovery.rs`). Every running store
(a second login of the same user is a second one) holds a shared `flock` on `transactions/` from
its first opening, waiting for it before it writes anything, and writes its own actions beside the
others'. Reading back the records an earlier session left unended, and settling one, need that
lock exclusive, so they only happen while no other store lives; whoever tries first takes the
`flock` of `transactions/recovery/`, the only way to ask for the exclusive lock. Linux lets a
shared `flock` go before it turns it exclusive: holding `recovery/` makes that gap safe, since
nobody else can read back or settle meanwhile. A store that finds either lock taken reads back
nothing and settles nothing. The app does not call the reading back yet, only its tests do: nothing
an earlier session left unended is settled.

```json
{ "sources": { "order": ["pacman", "flatpak", "appimage", "snap", "aur"],
               "flatpak": { "enabled": true, "scope": "system" }, "snap": { "enabled": false },
               "aur": { "browse": false, "confirmEachInstall": true, "enabled": false,
                        "preferredVariant": "binary", "showBuildScript": false } },
  "updates": { "mode": "notify", "frequency": "daily", "weekday": "mon", "monthDay": 1,
               "time": "12:00", "notify": true, "includeApps": true, "onMetered": false },
  "images": { "remote": "ask" } }
```

Missing keys take the policy's defaults; unknown keys are kept; a non-object file is ignored (the
defaults apply, the reason is kept for Advanced). `updates.mode` is `notify`, `install-apps` or `off`;
`sources.flatpak.scope` is `system` (the default: an administrator's installs are for everyone) or
`user` (only the person), shown outside Advanced.

**Edition policy**: `/usr/lib/hyprnux/store-policy.json`, shipped by `hyprnux-edition-*` and
overridable in `/etc/hyprnux/store-policy.json`, gives each source `allowed` and `default_enabled`.
**Locks** are a second file, `store-locks.json` (same two folders, `/etc` replacing `/usr/lib` as a
whole), shaped like `store.json` and holding only the locked keys with their imposed value, so
Settings greys them from its `policyFile` without knowing this format. Starting values: Community
allows every source with AUR and Snap off by default; Pro the same; Enterprise locks Snap off and
ships AUR off, which an administrator can lock. AUR is off by default in every edition. A locked key takes that value whatever the user file says; the app applies it on every read of
the user file and the helper enforces it at root; the app has no per-edition code.

## 5. Network

No install id, account or telemetry. Every request the store itself makes goes through one seam,
`Net` (`src/net/`), behind the `net` cargo feature (on by default; the root helper builds without
it, so no HTTP or TLS code reaches root). `Net::real` panics under `cfg(test)` and is the real
network in every other build, a debug one included; tests run the same hop loop over `FixtureNet`.

- **Client**: `ureq` 3 pinned exactly, HTTP/1.1, rustls with the system trust store
  (`rustls-platform-verifier`), no gzip, no cookies, the library's own redirects off. A closed
  header set: `User-Agent: hyprnux-store/<version>`, `Accept`, `Accept-Encoding: identity`,
  `If-None-Match`, `If-Modified-Since`. A bump of `ureq`, `ureq-proto` or
  `rustls-platform-verifier` is its own commit, with the resolver-to-connector path read again: no
  resolution and no "happy eyeballs" may connect to an address our resolver did not return.
- **Addresses**: the resolver is ours and the connector connects only to the addresses it
  returned. For public kinds an address must be public: IPv4 outside the IANA special-purpose
  registry, IPv6 inside `2000::/3` and outside its registry, with 6to4, NAT64, Teredo and
  v4-mapped addresses judged by the IPv4 inside. Anything no rule names is refused. The check runs
  at every hop, so a public name resolving to a private address is refused.
- **Redirects**: followed by the store, at most 5, never from https to http, each hop checked
  against its kind's hosts; a Hyprnux asset follows none.
- **Proxies**: `https_proxy`, `HTTPS_PROXY`, `http_proxy`, `all_proxy`, `ALL_PROXY` and
  `no_proxy`/`NO_PROXY`. Only an `http://` proxy is used, through CONNECT; only that proxy's own
  address skips the check. A target `no_proxy` excludes goes direct, with the full check. A SOCKS,
  `https://` or unreadable proxy value refuses the request ("Your network settings use a type of
  proxy the store can't use."), never a direct fallback.
- **Bounds**: 15 s to resolve, 15 s to connect, 60 s without a byte, 16 KiB of headers; a response
  is bounded bytes only, and each consumer brings its own parser bounds (decompressed size,
  entries, pixels).

| Kind | Hosts | Body cap | Total time | Redirects |
|---|---|---|---|---|
| `.db` | the `pacman-conf` server; another host gets the public rules | 64 MiB | 300 s | 5 |
| `.db.sig` | same | 64 KiB | 30 s | 5 |
| `archlinux-appstream-data` package | same | 64 MiB | 600 s | 5 |
| news | `archlinux.org`, `www.archlinux.org` | 1 MiB | 30 s | 5 |
| Hyprnux asset | `repo.hyprnux.org`, checked against its sha256 name | 4 MiB | 30 s | 0 |
| screenshot | any public https host, default port | 8 MiB | 30 s | 5 |
| AUR archive / info | `aur.archlinux.org` only, `https` only | 32 / 4 MiB | 300 / 30 s | 5 |
| AUR snapshot | `aur.archlinux.org` only, `https` only | 4 MiB | 60 s | 5 |

The news and Hyprnux asset kinds are defined and bounded; nothing calls them yet. The screenshot
kind is the app page's (section 2b, « Screenshots »).

`pacman-conf` servers are admin configuration: LAN, IP literals, credentials and `http://` are
allowed for the display-only copy (pacman's own checks apply at the commit); the store's refresh
passes over a `file://` server. A `.db` and its `.db.sig` are replaced together or not at all. Images need the image
consent, the AUR archive the AUR being shown (`sources.aur.enabled` or `sources.aur.browse`, less a locked `browse`) and the other AUR calls `sources.aur.enabled`, each read
again when the request runs. Logs never hold a
URL, a query or a proxy value, and no logger is installed for the libraries' own records.

**Offline**: NetworkManager's connectivity is followed on the system bus (signals, never polling).
Only "none" and "captive portal" stop a request before the socket; no answer from NetworkManager
reads as unknown, and requests are tried. The update check decides before any socket: offline, a
captive portal, or a metered link (NetworkManager's yes or guessed yes) while `updates.onMetered`
is off, and it opens none, makes its list from the system's databases and says why in its state.

**Session bus**: the update check's only calls there are `GetNameOwner` of
`org.freedesktop.Notifications` (which activates nothing) and at most one `Notify` to that owner,
each bounded by 25 s; it subscribes to nothing. Fixed texts and a number, never a package name. A server that could not be
reached shows "You're offline." but never stops the next attempt: an action or Retry always tries.
No outbound call exists outside this table:

| Caller | Host | When | Sent | Cache |
|---|---|---|---|---|
| store | `pacman-conf` servers | update check | `GET /<repo>.db` with `If-Modified-Since`, then `/<repo>.db.sig` | the runtime copy |
| store (window) | the same `pacman-conf` servers as the update check (an edition's gated mirrors included) | the window's start, entering Updates, before each pacman plan; not offline, behind a captive portal or on a metered link unless `updates.onMetered`; one round at a time | the same requests as the update check, conditional; nothing else, no telemetry | the runtime copy |
| pacman (root) | same | a transaction | pacman's requests | pacman's cache |
| store | `pacman-conf` servers of the official repository (`extra`, an edition's or `hyprnux-testing`; never a third-party one) that lists `archlinux-appstream-data` | update check, only when that repository lists a newer version than the installed one and the cache holds none as new | `GET /<file>.pkg.tar.zst`, never conditional (the name is the version), with the closed header set | `appstream/` of the user cache |
| flatpak (`--user`) | the person's remotes (Flathub: `dl.flathub.org`) | adding Flathub after consent, AppStream refresh, checks, permissions, installs | flatpak's requests, with `Flatpak-Ref` and `Flatpak-Upgrade-From` headers Flathub counts as download statistics; the shipped file itself is local | the person's Flatpak repo |
| flatpak (`--system`, an administrator's account) | the system's Flathub only (`dl.flathub.org`), never another system remote | an install for everyone; the update check and a confirmed update of the apps installed for everyone: the same host and the same moment as the person's own reads | flatpak's requests, as above | the system's Flatpak repo (written by Flatpak's own helper) |
| store (specified, not wired yet) | `repo.hyprnux.org/store/assets/` | an app page opens, after image consent | the hash | `media/<sha256>` |
| store | AppStream screenshot hosts (`dl.flathub.org/media`, raw.githubusercontent.com, cdn.kde.org…), public https on 443 only | an app page is shown, after image consent; its own listed addresses only, 2 at a time, 6 shown at most, none on a cache hit | one `GET` of the path with the closed header set, never conditional; the host learns which app was viewed | `media/<sha256 of the URL>`, 64 MiB at most |
| store (specified, not wired yet) | `archlinux.org/feeds/news/` (and `www.`) | before a system update | `If-None-Match`, `If-Modified-Since` | `news.json` |
| snapd | `api.snapcraft.io` | Snap refresh | snapd's requests, with its device serial | snapd's |
| store (AUR shown: `sources.aur.enabled` or `sources.aur.browse`) | `aur.archlinux.org/packages-meta-ext-v1.json.gz` | the daily update check, and the window when the AUR turns on to be shown or no archive is kept; at most once in 22 h | one `GET` with `If-None-Match`; no search term, name or cookie | `aur/` |
| store (if AUR) | `aur.archlinux.org` `rpc/v5/info` and the recipe snapshot | AUR on: review, build | the names asked about | `aur/` |
| AUR build (if AUR) | the declared sources' hosts | `makepkg` fetches the declared sources as the person, after the review | the source URLs | `aur/build/`, removed after the run |

App icons of installed apps are local theme files: no call, offline or not.

**Offline**: browsing, search, app pages (cached images, else the icon and placeholders), the
toolbox, Installed, the last known updates with their time, and removals keep working; installs and
updates say "You're offline" before any prompt; a failed check never clears the last good result.

The update list is advisory: it tells what to show, and no install path takes a name or a version
from it. An update recomputes its plan from pacman's own databases, after the refresh, at the
click.

## 6. Settings integration

Pages in `hyprnux-store/settings.d/hyprnux-store/`, installed under
`/usr/share/hyprnux/settings.d/hyprnux-store/` with their `locales/`; category `Applications`, group
"App Store", `"configFile": "~/.config/hyprnux/store.json"`, `"configFormat": "json"`.

- **"Sources"** (`store-sources`, order 1010): one toggle per source, greyed with a reason and a
  link to the store's Sources screen when absent; pictures from the internet (ask, on, off) under
  "Privacy"; the preference order as a reorder-only list
  (requested from Settings: `widget_layout` adds and removes items); AUR's toggle, when the policy
  allows it, with a `confirm` dialog carrying the warning. "Install apps for" (`sources.flatpak.scope`:
  everyone, the default, or only me). Advanced: "Show the full script, not just the summary" (the build script
  is always reviewed before a build; this only chooses between its summary and the whole script),
  "Prefer" (`sources.aur.preferredVariant`: the author's binary, the default, building on this
  computer, or the development version), both greyed until AUR is on.
- **"Updates"** (`store-updates`, order 1011): what to do (notify, install apps by themselves,
  off), how often and when (daily, weekly, monthly, time), notify, include apps in "Update
  everything", check on metered connections.
- Keys locked by the policy show greyed, "Set by your administrator" (a lock-aware read, requested).
  Turning on `multilib` is Settings' job (an `/etc` write through its elevated path).

**Config keys** (`~/.config/hyprnux/store.json`, nested JSON; Settings shows a `default` but never
writes it, so the store applies these when a key is missing, then the edition policy):

| Key | Type | Default |
|---|---|---|
| `sources.order` | array of source ids | `["pacman","flatpak","appimage","snap","aur","apt"]`; read tolerantly (dedupe, append missing) |
| `sources.pacman.enabled` | bool | `true` |
| `sources.flatpak.enabled` | bool | `true` |
| `sources.flatpak.scope` | `"user"` \| `"system"` | `"system"` (an administrator's installs for everyone) |
| `sources.appimage.enabled` | bool | `true` |
| `sources.snap.enabled` | bool | `false` |
| `sources.aur.browse` | bool | `false` (shows the AUR's apps read only; `sources.aur.enabled` shows them too) |
| `sources.aur.confirmEachInstall` | bool | `true` (the warning before every AUR download and install; the confirmation before the password is never optional) |
| `sources.aur.enabled` | bool | `false` |
| `sources.aur.preferredVariant` | `"binary"` \| `"build"` \| `"nightly"` | `"binary"` |
| `sources.aur.showBuildScript` | bool | `false` |
| `sources.apt.enabled` | bool | `false` |
| `updates.mode` | `"notify"` \| `"install-apps"` \| `"off"` | `"notify"` |
| `updates.frequency` | `"daily"` \| `"weekly"` \| `"monthly"` | `"daily"` |
| `updates.weekday` | `"mon"` … `"sun"` (weekly only) | `"mon"` |
| `updates.monthDay` | whole number 1–28 (monthly only) | `1` |
| `updates.time` | `"HH:mm"`, 24 h | `"12:00"` |
| `updates.notify` | bool | `true` |
| `updates.includeApps` | bool | `true` |
| `updates.onMetered` | bool | `false` |
| `images.remote` | `"ask"` \| `"on"` \| `"off"` | `"ask"` |

**Reading it** (`src/config/`, iced-free). A missing file is the defaults; one bad value is that key's
default, counted and kept for Advanced; a file that is unreadable, over 256 KiB, not JSON or not an
object is the defaults with its reason; unknown keys are ignored. Nothing fails a load. The
administrator's locks go on top at every read, because the Settings lock only greys a control (the
file can still be edited by hand, written by another page, or by a debug Settings given other
pages with `--settings-dir`):
`hyprnux-policy` reads `/etc/hyprnux/store-locks.json`, else `/usr/lib/hyprnux/store-locks.json`
(the first that exists, whole), over one compiled table of the 21 lockable keys that tests hold to
Settings' pages (keys, types, defaults) and the shared policy vectors. A locked value always wins.
**A lock file that exists but cannot be used fails closed**: every lockable key takes its built-in
default, whatever `store.json` or the other lock file says, and the reason is kept for Advanced.
The effective config says which file fixes a key, for "Set by your administrator". A watcher thread
follows `store.json` and both lock files by inotify (never a timer) and re-reads when any changes.
`store.json` is read in the configuration folder: `$XDG_CONFIG_HOME` when it is an absolute path,
else `$HOME/.config` (the rule by which Settings puts its pages' `~/.config/` file); without either,
the locks apply over the defaults. Reads only: no outgoing call.

The Sources screen's « Gérer les sources » opens the first with `/usr/bin/hyprnux-settings --page
store-sources` (section 3). Planned, not built: `store-updates`, and the Default apps page for the
toolbox. Settings never runs package managers; the store never writes its config or Settings'
preferences.

## 7. Crate and module layout

One crate, like hyprnux-settings, and one binary: the window, the headless `--check-updates` mode,
`--check-sources` (detection as JSON, section 2a), `--check-catalog` (the snapshot's counts as JSON),
read-only subcommands (`search`, `info`, `list`, with `--json` and `--dry-run`, which prints the
same `Transaction` as the preview) in the advanced phase, mutations later through the same seams.
`backend/`, `planner/`, `catalog/` and `icons/` stay free of iced so a `core` crate can be split
out later.

```
hyprnux-store/
├── data/        .desktop (DBusActivatable), D-Bus service, helper/protected-packages.json, polkit/,
│                systemd/, sysusers/
├── settings.d/  hyprnux-store/{sources,updates,repositories}.json, locales/
├── src/         main cli app (and app/) i18n/ config/ (store.json, locks, watcher); ident; url;
│                private_dir state_dir cache_dir seam; process elevation
│                net/ (the Net seam: address, resolve, proxy, request, redirect, validators,
│                status, consent, real, fixture) bus/ (nm: NetworkManager; polkit: the kept grant's revoke; the session bus;
│                test_bus: a test's private daemon) settings_level (Settings' Advanced switch, followed)
│                runners/ (who may run a plan) actions/ autoupdate/ helper/ (the root side)
│                bin/ (the helper's entry points, the AUR build's stage and checker)
│   ├── aur/     the AUR's archive (bounded typed reader), cache, fetch (`net`), check, snapshot,
│   │            recipe, recipes, local (the person's own builds)
│   ├── sources/ the real system's one pairing, detection in the settings' order, the follower
│   │            thread, `--check-sources`
│   ├── icons/   service (workers, queue), cache (LRU), watch (inotify), dirs (theme, folders)
│   ├── backend/ traits (Detection, Backend, capabilities), types, transaction, registry, stamp;
│   │            pacman/ (backend index live conf argv helper_run dbcopy questions syncdb
│   │            early_conflict vercmp keyring); sim (in-memory, debug and test builds only)
│   ├── planner/ action, engine (confirm, execute), journal, job (the channel to iced),
│   │            helper_client, pacman_runner, aur_runner, local_runner, test_runner
│   ├── catalog/ key, localized, model, prefer; appstream, swcatalog, source, desktop, merge, classify,
│   │            categories, editorial, license, search, snapshot, community (the AUR's
│   │            apps), link, listing, check (`--check-catalog`)
│   └── ui/      icons (app_icon, the iced side of icons/); discover search page browse installed
│                system updates review activity history nav
├── scripts/     check-release-no-sim.sh (release gate), record-fixtures.sh (dev-only),
│                tests/check-release-no-sim-packages.sh (in `scripts/tests/`)
└── tests/fixtures/  appstream aur catalog editorial net pacman sim swcatalog locales; fake-* stand-ins
                     (pkexec, pacman, pacman-conf, systemd-run, …)
```

Missing widgets go to `hyprnux-ui` as generic components and into its showcase, asked for once in
three batches ordered by the phase that needs them; a throwaway local module holds their final
contract until then.

## 8. Testing strategy

- **Fixtures**: pacman local and sync trees; real pacman transcripts for the question parsers,
  recorded from a throwaway container (`tests/fixtures/pacman/questions/real/`: stdout, stderr,
  exit status and command per run, provenance in `questions/PROVENANCE.md`); one catalog system
  (`tests/fixtures/catalog/`: Arch AppStream with several `xml:lang`, sync databases and
  synthesized installed packages of the same apps, public data only, recorded by
  `scripts/record-fixtures.sh`, plus hand-made cases; JXL and stock icons come with the icon
  reader); a Flatpak user installation and a system one with recorded outputs, one with a
  permission change; snapd answers; an editorial folder with roles and power-ups.
- **Unit tests**: newtypes and URL types (accept and refuse tables), argv builders (exact vectors;
  no builder yields `-Sy` without `u`), AppStream parsing, merges and non-merges, classification,
  plan parsing and question detection, the confirm hash, the protocol handshake, error mapping, the
  Net policy and image consent, role detection and slot states; UI state tests on `sim.rs`; seams
  default to `Refuse`, a release build cannot build a stand-in, a missing fixture refuses. Tests
  never run pacman or touch the network: the parsers read the recorded transcripts, and the
  recording itself happened once, outside the test suite.
- **Editorial**: three valid and one invalid example per rule; `--against-snapshot` flags a wrong
  id; a role naming an unknown app fails.
- **Helper** (once decided): refusal matrices unprivileged with a sandbox root, like Settings'
  `locale-gen` tests. In the Arch container, as root, on a fixture repo: install, update, `Install
  Reason`, Cancel during download, the store killed mid-commit, plan drift, a failing
  hook, a protected package reached through a cascade, a version mismatch.
- **Visual QA and gates**: `--theme`, `--variant`, `--qa-page`, `--qa-open`, `--qa-filters`,
  `--qa-sim` on the usual bench; `cargo fmt -- --check` (this crate only: `--all` would also check
  path dependencies), `cargo clippy --all-targets -- -D warnings`, `cargo test`,
  the editorial checker, the helper tests, `--check-locales`.
- **Release proof**: `scripts/check-release-no-sim.sh` builds the release binary (`--locked`) and
  fails if it holds a sim marker (`SIM_PROGRAM`), the fixture runner's refusal or the lock files'
  test trust: `cargo test --release` cannot prove it, since `cfg(test)` compiles the sim in. It also
  fails if a build with `net` holds the network fixture, or if the build without `net` depends on
  an HTTP or TLS crate or holds their strings. The `PKGBUILD` runs it in `build()`, not `check()`, so
  `makepkg --nocheck` cannot skip it. That one `PKGBUILD` builds two packages, `hyprnux-store`
  and `hyprnux-store-helper` (the root helper, section 3). The app depends on the helper at the
  same version, so the helper package stays out of any published repository and any ISO, with the
  app, until its real run in a throwaway VM is approved.
- **Network**: tests never touch the network. The hop loop runs over `FixtureNet`
  (`tests/fixtures/net/`, hand-made); the real transport's resolver and error mapping are tested
  with IP literals and built values only.

## 9. Open decisions

**Decided**: the root helper boundary (section 3, `docs/privileged-helper.md`), approved by the
security review with conditions, with its commit in a transient system unit and no direct path.
Every polkit action asks for the password each time, except `update` and `install-aur`, whose grants are kept for the session, a few minutes.
The AUR build design (section 2a) is a later phase, reviewed by security again before any code.

**Waiting for the author** (the design holds the recommendation, nothing is coded before the
answer): native backends without a daemon (section 2a). Flatpak's install scope is decided
(for everyone by default, through Flatpak's own polkit).

**Ruled defaults** shipped as written and awaiting a one-word confirmation: the source order, no
hosted images of proprietary apps, the editorial trust root, the edition policy, the `-Syu`
install, dropped AppImages only, the protected-package mechanism and the daily update timer.

**Still open, small**: where the toolbox is entered (decided with its own design); the exact
protected-package list (security and OS reviews).

## 10. Roadmap

Nine phases, each small, shippable and gated; v1 ships at the end of the ninth.

1. **Skeleton and read-only pacman browsing**: real pacman apps browsed and searched, apart from
   System, in French and English, light and dark; nothing installs.
2. **Install, remove, update with pacman**: all three work end to end through pkexec with exact
   Details, tested on fixtures and fake-pkexec, security review passed (after the helper decision).
3. **Flatpak, multiple sources, source settings**: one page for a pacman and Flatpak app, Flatpak
   turned on from the store, sources set in Settings.
4. **Editorial layer, rich pages, My toolbox**: rich pages for well-known apps and a clean fallback
   for the rest, offline included; toolbox slots filled from editorial roles.
5. **AUR** (later phase): installs after review and confirm; the build never reaches the system
   and reaches the internet only for sources, or after consent; security review passed.
6. **Update checks, shell and editions**: the shell shows "N updates" without polling; the edition
   policy is applied and explained.
7. **AppImage, Snap, apt**: a dropped AppImage integrates and removes cleanly, Snap works when
   snapd is present, apt is explained honestly.
8. **Advanced features**: history, pinning, cleanup, export and import, CLI, keyboard, advanced
   search, one-app downgrade, accepting a pacman conflict from Advanced (a libalpm hook, reviewed
   by security), all without weighing on Basic.
9. **Delivery, accessibility and polish**: installs from the repo, starts with no optional manager,
   passes the release check and the accessibility checklist.
