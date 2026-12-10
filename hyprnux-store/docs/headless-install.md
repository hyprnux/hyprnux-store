---
title: "Headless install"
---

# Headless install

The contract of the window-less mode that Settings runs to install one package, the package of an
activation entry that Settings turns on (§11). The code is `src/headless/` and `src/root_lane.rs`;
§16 lists where it refines this text.

## 1. Hard-stop check

**Verdict: nothing new is needed.** No new root right, no new helper verb, no new polkit action,
and nothing but the existing helper runs pacman as root. The headless mode is the GUI's install
path without the window. It follows the Flatpak enabler of the Flathub card: a listed package, planned by
the pacman backend, run by the `PacmanRunner` through the helper's `install`.

| Requirement | Holds because | Evidence |
|---|---|---|
| No new root right | The Store stays unprivileged. Root work is the `install` entry point, which already takes 1 to 64 `PackageName` or `RepoPkg` | `docs/privileged-helper.md:150`; `src/helper/mod.rs:126,160` |
| No new verb | The request is the GUI's own `request_line(Family::Install, …)` | `src/planner/helper_client.rs:78-99`; `src/planner/pacman_runner/mod.rs:424-445` |
| Precedent | The Flathub card installs `FLATPAK_PACKAGE` (a constant) through the same runner and verb | `src/backend/flatpak/mod.rs:196`; `src/actions/mod.rs:73-95`; `src/app/flathub_flow.rs:43-49` |
| No new polkit action | `org.hyprnux.store.install` (`auth_admin`, never kept) is bound to `/usr/lib/hyprnux-store/hyprnux-store-helper-install`, started as `/usr/bin/pkexec <entry>` | `data/polkit/org.hyprnux.store.policy:40-52`; `src/elevation.rs:49,52,558`; the four frozen ids in `src/elevation/tests.rs:24-45` |
| No other root pacman/flatpak | The Store's own pacman runs are user queries on its private copy (`-Sup`). No flatpak in this flow | `src/process.rs:2673` (`USER_QUERY_STAGES`); `src/backend/pacman/backend.rs:581-606` |

**What would turn this into a hard stop** (all four avoided below): a prompt naming the package (new
action or message substitution, forbidden by §3); a kept grant (`_keep` needs a new security
review); Settings choosing the repository, or a third-party one; headless consent to a `keyring_offer` or a `keyring_repair_offer`.

## 2. Summary

- `hyprnux-store --plan <name> --json` plans as the user, with no window, no root and no network.
- `hyprnux-store --install-headless <name> --json-lines` plans the same way and checks the plan
  against the Store's rule (§8). If the rule refuses, it stops before any password prompt. Otherwise
  it runs the plan through the unchanged `PacmanRunner` and `Client`
  (`src/planner/pacman_runner/`). Each `Progress` becomes one JSON line on stdout.
- The auto-confirm is the client's existing one. `confirm` is written only when
  `ExpectedOutcome::matches` holds (`src/backend/pacman/helper_run.rs:173`;
  `src/planner/pacman_runner/client.rs:430-432`), so Settings never confirms anything.
- Both modes are dispatched in `main` before the session-bus single instance, like
  `--check-updates` (`src/main.rs:153`). They never open a window and never take the name
  `org.hyprnux.Store`.

## 3. Invocation and exit codes

- **Binary:** `/usr/bin/hyprnux-store` (`PKGBUILD`: `install -Dm755 "$release/hyprnux-store"`), in
  the release build with features `net,pkexec`. Settings runs it by this absolute path, without
  `PATH` and without a shell. A missing file (`ENOENT`) means « Store not installed ».
- **Flags:** exactly `--install-headless <name> --json-lines` or `--plan <name> --json`, both
  `--flag value` and `--flag=value` as in `src/cli.rs`. Any other flag, a second mode, or a missing
  `--json`/`--json-lines` exits 2 with no output on stdout. `--help` is such a flag: on a headless
  line it does not win, the line is refused. A name that does not parse also exits 2 with no
  output, and stderr does not echo it.
- **`<name>`:** the bare pacman package name, `hyprnux-example`.
  Parsed with `PackageName::from_str` (`src/ident.rs`: ASCII `[A-Za-z0-9@._+-]`, no leading `-`
  or `.`, at most 255 bytes), then it must be in the closed list (§11). Not an AppStream
  `AppId` (no catalog entry to resolve), and not `repo/name` (`/` fails the parse): the repository
  is the index's choice (`PacmanIndex::install_target`, `src/backend/pacman/index/mod.rs:1003`),
  since a caller pinning one could skip an edition's gating (`index/install_target.rs:6-11`).
- **Exit codes.** They reuse the helper's numbers (`src/helper/exit.rs:64-76`). None is 126 or
  127. The final JSON line is authoritative; the exit code is a coarse summary.

| Code | Meaning |
|---|---|
| 0 | `result` done, or nothing to do (already installed); `--plan` printed `ready` or `installed` |
| 1 | internal error (`internal`); `--plan` printed `failed`. A run as root is refused this way: `internal` after `hello`, or `--plan`'s `failed` / `plan` |
| 2 | bad command line, a name that does not parse, a name not on the list, the helper's `request` |
| 3 | `protocol`: the Store and the helper differ in version (restart the Store) |
| 4 | `policy`, `locks_unusable` |
| 5 | `protected` |
| 6 | plan refused: `rule`, `question`, `changed`, `locked`, `busy`, `key`, `keyring_needed`, `failed`; `--plan` printed `refused` |
| 7 | `result` done_with_problems |
| 8 | `cancelled`, or `timeout` (the helper's own deadline) |
| 10 | `unsafe_install`, `not_installed` |
| 11 | `incomplete`, `unsettled` |
| 13 | **headless only:** `password_dismissed`, `password_refused`, `not_admin` |
| 14 | **headless only:** `offline` |

## 4. Plan command

`hyprnux-store --plan hyprnux-example --json` prints one JSON object on stdout and exits. It uses
camelCase, like `updates.json`:

```json
{"version":1,"state":"ready","downloadBytes":1234567,"packages":3,"upgrades":0}
{"version":1,"state":"installed"}
{"version":1,"state":"refused","cause":"rule","reason":"third_party"}
{"version":1,"state":"failed","cause":"plan"}
```

- **`downloadBytes`:** `Transaction::download_bytes()` (`src/backend/transaction.rs:223`), the sum
  of each line's `%s` from `EstimatedPlan` (`src/backend/pacman/estimate.rs`). A file already in
  the cache counts as 0. The value is `null` when one line's size is unknown. It is an estimate.
- **`packages` / `upgrades`:** the number of plan lines, and how many of them are `upgrade` (see
  open question 1).
- **What it runs:** `pacman-conf` (5 s); `RuntimeDbCopy::prepare`, which seeds the private copy
  from the system's databases; one `pacman -Sup` user query (`QUERY_LIMITS`: 60 s, 4 MiB stdout);
  the third-party files; the install's rule (§8) on the reviewed plan.
- **What it never does:** no root, no pkexec, no window, no network (the copy is not refreshed).
- **Offline:** the same answer, computed from the copy's last state (the system's databases, or the
  last update check's refresh). Settings must not present it as live.
- **Duration:** usually under 3 s. Overall cap 90 s, after which it prints `failed` with
  `cause: "timeout"`. In `--install-headless` the same cap covers the refresh and the plan together;
  past it the run ends `refused` `timeout` before any prompt.

## 5. Install stream

One JSON object per line on stdout, UTF-8, `\n`-terminated, in this order. Exactly one terminal
line comes last: `result`, `refused` or `cancelled`.

| Line | When | Helper equivalent |
|---|---|---|
| `{"t":"hello","protocol":"headless.1","store":"<version>"}` | first | Like the helper's `hello`, but with a protocol id of its own (as `aur.1` does) so that the two streams cannot be confused. Settings refuses any other id |
| `{"t":"waiting_for_lock"}` | `db.lck` is held before the prompt (`Progress::WaitingForLock`, `lock.rs:26`); cancellable | headless only |
| `{"t":"password","state":"asked"}` | pkexec started (`Progress::Password(Asked)`, `client.rs:267`) | headless only: the helper never sees the prompt |
| `{"t":"password","state":"given"}` | **The password was accepted.** The helper's `hello` arrived, and pkexec starts the helper only after polkit's grant (`client.rs:344`) | headless only |
| `{"t":"cancellable","value":true}` | right after `given` (: the helper itself sends it only around the keyring step) | same shape |
| `{"t":"accepted","id":"<hex>"}` | the helper made its run folder | identical |
| `{"t":"phase","phase":"syncing"\|"downloading"\|"checking"\|"committing"\|"finishing"}` | helper phases, in order | identical names |
| `{"t":"outcome",…}` | the helper's outcome, once it matches the reviewed plan and passes the rule | identical shape (`src/helper/protocol.rs:430`) |
| `{"t":"cancellable","value":false}` | just before `confirm` (the client's own report, `client.rs:492`) | same shape |
| `{"t":"confirm","hash":"<sha256 of the outcome line>"}` | the Store wrote `confirm`. The point of no return | same shape, but here it informs Settings: the direction differs |
| `{"t":"result","status":"done"\|"done_with_problems","changed":[…],"pacnew":[…],"hook_failures":[…],"store_updated":b}` | success | identical (`CommitResult`) |
| `{"t":"refused","code":"…","detail":{…}}` | any refusal (§6) | same shape. The code set adds the headless codes |
| `{"t":"cancelled"}` | cancelled before the point of no return | identical |

**Where the headless stream differs from the helper's, and why:**

- **No `line`:** pacman's text is untrusted and long; it goes to the journal's `.out`, as in the GUI.
- **No `keyring_offer` or `keyring_repair_offer`:** a headless run cannot ask, so its client never consents to either (`Client::with_keyring_ask` is the window's only): `refused` `keyring_needed`. The helper's `keyring_files` (key files that failed the repair's checks, before any offer) is the same `keyring_needed`, exit 6, with its existing sentence.
- **Phases and `outcome` need a small unprivileged change:** the client folds `syncing` and
  `checking` into the planner's `Preparing` (`client.rs:703-709`) and keeps the outcome to itself,
  so `Progress` must pass the helper's own phase and the matched outcome through.
- **Nothing to do:** an already installed package ends with `result` `done`, `changed: []`, and no
  `password` line.
- **Phases:** a phase the helper repeats is printed once.
- **Caps:** the 32nd line is kept for the terminal line. A `result` whose lists would reach 4 KiB
  drops their last entries (the longest list first) until it fits; the journal keeps them all.
- **Journal (§15.3):** the run writes its journal entry like a window action, with
  `origin: "settings"`, whose words are « Installé par Réglages » / "Installed by Settings"
  (`store.activity.settings`). It is written in the journal; Activity does not show it yet: the
  screen lists this window's own actions only and reads no journal.

## 6. Refusal codes

`detail` holds fixed words and parsed names only, as in the helper. Some codes are the
helper's `RefusalCode` (`src/helper/protocol.rs:133-161`), reached through `HelperFailure`
(`src/planner/pacman_runner/mod.rs:52`); the others belong to the headless mode.

| Code | Meaning | Before the password | Settings' group |
|---|---|---|---|
| `password_dismissed` | pkexec 126: the dialog was closed (`StoreError::PasswordDismissed`) | — | password |
| `password_refused` | pkexec 127, wrong password or no agent (`HelperFailure::AuthFailed`) | — | password |
| `not_admin` | pkexec 127, and the account is not in `wheel` (`HelperFailure::NotAdmin`) | — | password |
| `offline` | NetworkManager says none or captive portal (`bus::nm::read_once`). Unknown is tried | yes | network |
| `failed` | a helper step failed with no better word: no network mid-download, a mirror error | no | network or other |
| `rule` | the Store's rule (§8), `detail.reason` ∈ `removal`, `replacement`, `third_party`, `target`, `plan_differs`, `updates_pending` | yes, except `plan_differs` and anything seen only in the outcome | rule |
| `failed` (plan) | `--install-headless` only: the user's own plan failed (`pacman -Sup` refused, the copy unusable) | yes | other |
| `request` | `reason` `not_allowed` / `bad_target`, or the helper's own (`unknown_target`, `group`, `not_for_install`) | mostly | other |
| `policy`, `locks_unusable` | the pacman source is off or locked, or the lock file cannot be used | yes (the Store reads the locks too) | other |
| `protected` | the plan touches a protected package | no | other |
| `locked`, `busy` | pacman's `db.lck` at the commit; another Store transaction (§12) | `busy`: yes | other |
| `question`, `key`, `keyring_needed`, `changed` | pacman would ask; a missing key; the keyring is too old, or its files failed the repair's checks (`keyring_files`); the databases moved | no | other |
| `timeout` | the helper's own deadline (`HelperFailure::Stopped`) | no | other |
| `unsafe_install`, `not_installed` | the helper cannot be trusted, or is missing | yes | other |
| `protocol` | the Store and the helper versions differ, the helper refused a hash, or a bad line was read on stdin (§7, `detail.reason` `bad_message`) | — | other |
| `incomplete`, `unsettled` | after `confirm`: part done, or unknown. The client keeps no `changed` list (`client.rs:690`) | no | other: open the Store |
| `internal` | anything else (launch failure, journal `not_recorded`) | — | other |

## 7. Cancel

- **How Settings asks:** it writes `{"t":"cancel"}\n` on the Store's stdin (the helper's
  `ClientMessage::Cancel` shape). It may also send SIGTERM, SIGINT or SIGHUP. Closing stdin (EOF)
  also means cancel, so a Settings that dies stops the run.
- **How the Store applies it:** a stdin reader thread calls the job's cancel; from there it is
  the GUI's path, unchanged: during the prompt pkexec gets SIGINT (`Action::Interrupt`); while the
  helper plans, the Store writes `cancel` and closes its stdin. The stream ends `{"t":"cancelled"}`, exit 8.
- **Non-cancellable phase:** after `{"t":"cancellable","value":false}`, a cancel is ignored and no
  new line is written. The run goes on to its `result` or `refused`. The Store then also ignores
  EOF, SIGTERM, SIGINT and SIGHUP, so it can still report the result. The commit itself runs
  in the transient unit and finishes even if the Store dies (`docs/privileged-helper.md` §10).
- **SIGKILL:** this cannot be blocked. Settings sees stdout end with no terminal line and must
  show it as `unsettled`.

## 8. Confirmation rule

The Store auto-confirms only when all six checks hold.

It is checked before any prompt, on the reviewed `Transaction` of `PacmanBackend::plan_install(&[name])`
(`src/backend/pacman/backend.rs:865`: one `StepCommand::PacmanHelper(run)`, `run.expected()` an
`ExpectedOutcome`, `helper_run.rs:52`), and again on the helper's `Outcome` (`protocol.rs:430`)
before `confirm`. The GUI's review is `src/ui/review/` over the same `Transaction`, with `src/planner/engine.rs`.

| # | Condition, in types | Refusal |
|---|---|---|
| 1 | No removal: no `ChangeAction::Remove` in `changes()`, and `outcome.removals` is empty, beyond the package a replacement takes away (the helper lists that one in `removals` too; it is condition 2's) | `rule` / `removal` |
| 2 | No replacement: `replacements()` is empty and `outcome.replacements` is empty. Print mode never sees one; only the outcome can show it | `rule` / `replacement` |
| 3 | No third-party repository: every `PlanPackage.third_party` is `None`, in `expected.plan()` and in `outcome.plan` | `rule` / `third_party` |
| 4 | The target is exactly the requested package: one step, `run.family() == Family::Install`, `expected.targets()` has one element whose package name is `<name>`, and the plan line for `<name>` is an `Action::Install` from a repository of its list entry (§11) | `rule` / `target` |
| 5 | The applied plan equals the reviewed plan: `ExpectedOutcome::matches(&outcome)` and `outcome.id == accepted` (existing). `planner::confirm` holds the fingerprint (`StalePlan` → `changed`) | `rule` / `plan_differs` |
| 6 | No pending upgrade rides along: no `Action::Upgrade` line in the plan or the outcome (default of §15.1) | `rule` / `updates_pending` |

- **Checking an outcome that does not match.** `HelperPlanDiffers(outcome)` is cancelled by the
  client before anything changed. The Store checks conditions 1 to 3 on that outcome to choose the
  reason; otherwise the reason is `plan_differs`. Headless never adopts a new plan.
- **Dependencies:** new dependencies are plan lines with `Action::Install`, and conditions 1 to 3
  apply to them. Pending upgrades: see open question 1.

## 9. Limits

| Item | Value |
|---|---|
| stdout line length | at most 1 MiB for `outcome` (`HELPER_LINE_MAX`, `src/process.rs:3268`); every other line under 4 KiB |
| stdout line count | at most 32 (no relayed lines) |
| stdin | one line, `{"t":"cancel"}`, at most 1 KiB, at most 4 lines. Anything else before the point of no return cancels the run and ends as `refused` `protocol` / `bad_message`; afterwards it is ignored |
| stdin lifetime | Settings keeps stdin open for the whole run. EOF before the point of no return is a cancel; after it, EOF is ignored |
| Overall timeout | none after the password, by design: no run is ever killed on a timer (§6 of `privileged-helper.md`). Settings offers Cancel |
| Before the prompt | the plan, capped at 90 s (`timeout`); `db.lck` wait: no timer, cancellable (GUI's behavior) |
| Password prompt | no timer (polkit's agent); cancel interrupts pkexec |
| Download | pacman's own stall timeout; no fixed timeout |
| Commit | the helper's 120 s inactivity watchdog before Proceed only (`src/helper/commit.rs:98`) |
| stderr | free-form `hyprnux-store: …` diagnostics for logs, in English, never parsed, never pacman's text. pkexec's stderr goes to the journal |

## 10. Polkit text

Keep `org.hyprnux.store.install` and its fixed message, « Hyprnux Store needs your password to
install apps » / « La Boutique Hyprnux a besoin de votre mot de passe pour installer des apps »
(`data/polkit/org.hyprnux.store.policy:40-52`).

Reason: the message is bound to the one entry point this request really reaches, and truly says who asks.
A new action means a new pkexec target and root surface: a hard stop and a security review.

The prompt names no package, so Settings says it first, beside the toggle: « Pour activer cette
fonction, la Boutique va installer hyprnux-example ».

## 11. Closed list

**Yes.** A closed list, made of the system's activation entries (see « Activation entries » below)
and used by both modes: one line `(package, HYPRNUX)` for each valid entry
(`headless::list::of_system`, the list the activation service is held to as well). HYPRNUX is the
repository group of `protected-packages.json` (`hyprnux-core`, `hyprnux-pro`, `hyprnux-enterprise`,
`hyprnux-testing`: ours, signed). A name with no valid entry, or on a system with no entry at all,
exits 2 with `request` / `not_allowed`, before any read. No package is named in the Store.

**Where the package is published.** An entry names a package, not a repository. Until the package
is in a HYPRNUX repository the plan has no line from one and the run ends `refused` `rule` /
`target`, or `failed` when no repository has it. The tests use doubles only.

- **It is not a privilege boundary.** Any process of the user can already run `pkexec` on the
  install entry point. The password, asked each time (`auth_admin`), and the helper's own checks
  stay the boundary.
- **What it closes is the Store as a confused deputy.** Headless, the Store confirms with no person
  reviewing, behind a generic prompt. Without a list, any process of the session could have it
  install anything from an official repository behind « install apps »; with it, that prompt can
  only lead to a reviewed, named package.
- **The rule-based alternative** (any official package, conditions 1 to 5): a future Settings toggle
  needs no Store release; but it allows hooks, services and system-wide packages nobody chose for a
  toggle, and every rule gap becomes reachable behind a password that reads like routine.
- **Cost of the list:** one entry file, shipped by the package that wants to be activated, and no
  Store release. The entry is root's and its grammar is closed; a Settings manifest can never
  extend the list.

### Activation entries

The Store names no package it turns on. A package that wants the Store to activate it ships one
entry, a JSON file `/usr/share/hyprnux/store/activation.d/<id>.json`:

```json
{ "v": 1, "id": "demo", "package": "hyprnux-example", "unit": "hyprnux-example.service",
  "file": "example/example.json", "key": "example.enabled", "version": 1 }
```

| Field     | Meaning                                                                                  |
|-----------|------------------------------------------------------------------------------------------|
| `v`       | The entry format, `1`.                                                                   |
| `id`      | A short word, `[a-z][a-z0-9-]{0,31}`, equal to the file name without `.json`.            |
| `package` | The pacman package to install. It still has to pass the rule of §8: Hyprnux repositories only. |
| `unit`    | The user unit to start once it is installed: a plain name ending in `.service`, `[a-z0-9][a-z0-9._-]*`, at most 64 characters. |
| `file`    | The JSON file the key is written in, relative to `~/.config/hyprnux/`: at most 8 parts, no `..`, no hidden part, ends with `.json`. |
| `key`     | The boolean set to `true` there: a dot path of at most 8 words `[A-Za-z][A-Za-z0-9_-]*`. |
| `version` | The positive integer `version` the file is pinned at when the key is written.            |

The reader is strict and closed. The folder and each file in it must be root's and writable by
nobody else, and neither may be a link. A file is at most 4096 bytes, and a folder holds at most 64
names. An unknown or repeated field, a missing one, or a value outside its grammar leaves the
entry out, with one line on stderr; nothing is guessed. Two entries with the same id are both left
out. A folder that is not there is an empty list. The code is `src/activation/entries.rs`.

## 12. Concurrency

**What exists:** the GUI serializes root work in-process only (`Lane::Root`, `src/planner/action.rs:83-92`);
the runner waits for `db.lck` before pkexec (`pacman_runner/lock.rs:26`, reused as is, §5); the
helper takes `db.lck` itself and refuses `locked` at the commit (§7.1); each helper run has its own
`/run/hyprnux-store/<id>/`; the private copy is shared under its `flock` (`dbcopy.rs`). **No
cross-process « one Store transaction » lock exists.**

**Rule:** the headless run holds `flock(LOCK_EX|LOCK_NB)` on
`$XDG_RUNTIME_DIR/hyprnux-store/root-lane.lock` (private 0700 folder, `O_NOFOLLOW`) from before the
plan to its end; held means `refused` `busy` at once, before any prompt (a second headless run
included). The GUI takes the same lock around each root step (a small GUI change); held, the
window's step ends before pkexec with its existing « busy » words, nothing changed. Without that
GUI half, both reach pkexec and the later one loses at `db.lck` (`locked`), nothing changed. A
lane folder that is a link or not private ends the headless run `internal`, before any prompt.

## 13. Network calls

- **Store, as the user:** `--plan` makes no HTTP call. `--install-headless` refreshes the private
  copy first with the update check's existing `.db` fetch (default of §15.2). Two local
  system-bus reads: NetworkManager's `read_once` (bounded), and the `wheel` lookup after a 127.
- **The sync goes through the helper:** the helper's `pacman -Syuw` (root), the existing row
  « pacman (root) | `pacman-conf` servers | a transaction » of `docs/architecture.md` §5.
- No new row is needed. Step 1 adds « a headless install from Settings » to that row's « When ».

## 14. Test plan

Never a real install, never a real pkexec (`docs/privileged-helper.md` §8).

- **Unit tests:** the rule as a pure function over `Transaction` and `Outcome` (one case per
  condition and reason); the list; the CLI parse (hostile `<name>`, `repo/name`, a second mode);
  the `Progress`→line renderer against golden lines; exit mappings exhaustive over
  `HelperFailure::ALL` and `RefusalCode::ALL`.
- **Runner:** `PacmanRunner::with_pkexec_under` with `tests/fixtures/fake-pkexec`, in the modes
  `ok`, `cancel`, `dismiss` (126), `denied` and `no-agent` (127), `plan-changed`, `replacement`,
  `protected`, `slow` (cancel mid-download), `version-mismatch`, `locks-contradiction`,
  `hook-failure`, `key-missing`, with `fake-pacman`, `fake-systemd-run` and the gates.
- **Process:** the debug binary with `HYPRNUX_STORE_ELEVATE_CMD` and `HYPRNUX_STORE_ROOT` on a
  sandbox, whose own activation entries are the list (`tests/headless_cli.rs`): the refusals before the plan only (command line, list, `busy`,
  a lane folder that is a link), each with one terminal line and no window. A debug binary plans
  with the system's own `pacman-conf` and `pacman`, which no test runs, so stdin cancel, EOF and
  signals in every phase are runner tests over the same code (`src/headless/run_tests.rs`).
- **Release gate:** a release build still refuses every `HYPRNUX_STORE_*` variable (existing).
- **`--plan`:** the fixture runner answers the whole `-Sup` argv (`fake-pacman`'s `plan` stage);
  also an offline case and a timeout case.

## 15. Open questions, with the defaults chosen

1. **Pending upgrades.** The plan is `-Sup` and the commit `-Su` (`argv/mod.rs:17-27`), so installing
   `hyprnux-example` would also apply every pending system upgrade, kernel included. **Default: a sixth
   check**, « no `Action::Upgrade` line », refused as `rule` / `updates_pending` before the password;
   Settings then offers « Mettre à jour d'abord », which opens the Store's Updates page. A toggle never
   upgrades the system unseen. Alternative (`--variant headless-upgrades=allow`): allow upgrades.
2. **Stale copy.** Without a copy refresh, the helper's fresh `-Syuw` can see newer versions and end
   as `plan_differs` after the password. **Default: refresh the private copy first**, as the user,
   through the update check's existing `.db` fetch (row already in `docs/architecture.md` §5, so no
   new kind of call; §13 gains « a headless run » in its « When »). Offline, the refresh is skipped and
   the run refuses `offline` before the prompt. With check 6, newer versions found by the refresh
   end as `updates_pending` before the password, not after it. `--plan` does not refresh (§4).
3. **Activity.** **Default: yes**, headless runs write the journal with a new `Origin::Settings`
   (« Installé par Réglages »). It is written in the journal; Activity does not show it yet
.
4. **Repository.** That the package of an entry is published in a HYPRNUX repository is not verified
   here; the package's maintainers confirm it.
5. **Turning the toggle off.** It removes nothing: removal is out of scope (`remove` is another
   action).

## 16. Where the code refines this contract

- **Exit of a helper `hash` refusal:** the client reads it as `protocol` (`HelperFailure::Protocol`),
  so the stream says `protocol`, exit 3, where the helper itself exits 6.
- **Other helper failures:** `unreadable` questions are `question`; an unsigned third-party
  repository is `unsafe_install`; a launch failure is `internal`; the AUR's failures, unreachable
  here, are `not_installed` or `failed`.
- **Refresh (§13, §15.2):** it is `PacmanBackend::check_once` with the network seam, the update
  check's own call, without its AppStream fetch. It runs on a metered link too: the install is the
  person's explicit act, so `updates.onMetered` does not apply. A refresh that fails or finds
  `db.lck` held is not a refusal: the plan works from the copy as it is.
- **The list's root:** the entries are read from the system's `/`. A debug build run under the test
  stand-in (§14) reads the stand-in's sandbox instead; a release build never reads a sandbox.
- **Builds without `net`:** no refresh and no `offline` check; the plan uses the copy as it is.
- **Signals and stdin:** they are taken by threads of the Store and only ask the run to cancel;
  after `cancellable:false` the run ignores them, and a bad stdin line ends the reading of stdin.
