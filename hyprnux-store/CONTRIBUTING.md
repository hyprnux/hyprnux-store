# Contributing to hyprnux-store

The Hyprnux app store: a standalone iced window, built on `hyprnux-ui`,
that lets people find, install, update and remove apps without knowing
which package manager is behind them. The design lives in
`docs/architecture.md`; read it before touching anything that talks to a
package manager or the network. This guide gives the rules a change must
keep and where to start reading.

## Build and test

```bash
cd hyprnux-store
cargo build
cargo test
cargo run                  # a debug build: acts as the package does (see rule 1)
cargo run -- --check-locales   # no window; exit 1 on any error
```

The store builds against the Hyprnux toolkit
([hyprnux/hyprnux-toolkit](https://github.com/hyprnux/hyprnux-toolkit)), taken
by git at the tag `Cargo.toml` names; `Cargo.lock` locks it. Do not commit a
`Cargo.lock` rewritten for a local toolkit checkout. The editorial file the
store shows in Discover comes from the `hyprnux-store-editorial` folder, beside
this one.

## Rules

These are contracts other parts of Hyprnux rely on. Breaking one is a bug,
whatever the tests say.

1. **Never change the real system from a test.** No test installs,
   removes or updates a real package, and a debug run never confirms an
   action for you. A debug build outside the tests (`cargo run`) acts as
   the package does, for the person at the screen: the real network, and
   the real `pkexec` to the installed root helper (`src/elevation.rs`).
   Every package-manager action goes through one bounded execution
   seam: a fixed program, an argv array, never a shell, never a string
   built from catalog data or a package name; a timeout; bounded output.
   Elevation only through `pkexec`, and only when indispensable. A test or
   QA seam that cannot apply REFUSES the action; it never falls back to the
   real one.
2. **Package managers are optional.** Each one (pacman, Flatpak, others) is
   detected at runtime and may be absent. None is a hard dependency.
3. **Plain language.** The UI says "app", "install", "update", not shell,
   terminal, repository or package, whenever a simpler word exists. The
   technical details sit one click away in an Advanced mode. There are
   exactly two disclosure levels: Basic and Advanced.
   The key path says who sees a string: under an `advanced` or `detail`
   segment it is Advanced, anywhere else Basic, and `--check-locales`
   refuses the words of `docs/copywriting.md` in Basic
   (`src/i18n/wording.rs`) and any Settings string or Basic string of the app
   over 12 words (`long-text`, an error; six listed consent texts may hold 15,
   see `LONG_TEXT_EXCEPTIONS` in `src/i18n/check.rs`). Per-screen split: `docs/ux-disclosure.md`.
4. **Source configuration lives in Settings**, as JSON manifests under
   `settings.d/hyprnux-store/`. No hard-coded settings pages.
5. **File watching is inotify only**
   (`hyprnux_appearance::file_watch::TargetsWatch`). Never a timer, never
   polling.
6. **The network is explicit.** No network in tests (recorded fixtures), no
   telemetry. Every outgoing call is documented in `docs/architecture.md`.
   Editorial content is read as plain text; images are decoded with size
   limits.
7. **Missing widgets go to `hyprnux-ui`** as generic primitives, never as
   local copies here.
8. **Theme from the desktop.** Colors, accent and dark/light come from the
   appearance (`apply_appearance`); never hard-code one.
9. **Keep `.antialiasing(false)`** in `main.rs`: the window controls draw
   canvas glyphs, which the MSAA path drops.
10. User-facing strings: the source strings live in `locales/en.json`;
    `fr.json` is built in; other languages are `<tag>.json` files (this
    folder, the system folder or the user folder). The code names them
    through the constants of `src/i18n/keys.rs`. The window title is
    `Hyprnux ` plus the translated name: Hyprland rules match the prefix.

## Where things live

- `src/main.rs`: entry point, builds the iced daemon.
- `src/cli.rs`: command-line flags; `--check-locales`, `--check-sources` and `--check-catalog` are
  runs of their own. `--qa-appstream-dir <dir>`, `--qa-open sort|filters`, `--qa-filters free|picks` (`picks` needs a `--qa-editorial-dir`, else it is refused),
  `--qa-level basic|advanced`, `--qa-open-review <app id>` (the review of that app's install opens once the catalog is built; navigation only unless `--qa-confirm-review` is given), `--qa-sim <fixture.json>` (the simulation: every plan is a sim's and every run a script's, in every lane, under a banner; its format is in `src/runners/sim_script.rs`, its fixtures in `tests/fixtures/sim/`, and a fixture that cannot be used exits 2 before the window), `--qa-confirm-review` (no value; only with `--qa-open-review` and `--qa-sim`, else exit 2: once that review's plan is made the window confirms it as a press of « Installer » does, so a QA run reaches the progress panel and the end states with no input; once, and only when the runners are the simulation, else it refuses on stderr and the review stays open), `--qa-date YYYY-MM-DD` (the date over Discover), `--qa-siglevel required|unknown` (the app page's signature line, display only) and `--qa-editorial-dir <dir>` (that folder's `editorial.json` alone is the editorial file, with every check of the system's; missing or refused stops the run), `--variant <axis>=<value>` and `--qa-page <route>` exist in debug builds only (a release build refuses them and does not hold their
  strings: `scripts/check-release-no-sim.sh`). `AXES` lists the open
  A/B variants (`sidebar`, `results`, `pill`, `discover`, `cards`, `pick`, `review`, `recent`, `activity`, `activity_badge`, `sources`; each screen module holds its own value list, first =
  default; `activity=page|sheet|sidebar` is where Activity opens, `activity_badge=ring|label` how the header's indicator looks, both in `ui/activity.rs`; `sources=sidebar|installed`: `installed` has no sidebar Sources entry and shows the same content as a block at the bottom of Installed, the `sources` link then opening Installed unscrolled; `Placement` in `ui/sources.rs`). `--qa-page <route>` opens on a screen (`discover`, `category:<id>`,
  `updates`, `installed`, `system`, `activity`, `sources`, `search:<text>`, `app:<app id>`). `--search <text>`
  and a link (`hyprnux-store://app/<id>`, `hyprnux-store://updates`, `appstream:<id>`, a `.flatpakref` path or `file://` URI)
  ask for a page; the last one wins, a bad one exits 2.
- `src/link/`: the one parser for a page asked from outside (command line and bus), pure and
  bounded: `OpenRequest` only names a page (an app, a search, a `.flatpakref` to read), never an
  action. `flatpakref.rs` opens the file `O_NOFOLLOW|O_NONBLOCK`, reads at most 64 KiB, keeps only
  `Name` and a `Url` that parses to Flathub's. `reads.rs`: the last link wins; each read has its
  own thread, at most 4 at once, the newest extra one pending. Hostile cases are table tests in
  `tests.rs`.
- `src/app.rs`: state, messages, update, view; it turns the answers of `ui/browsing.rs` into tasks
  (read or put back a scroll, focus a card) and the engine's effects into tasks. Only
  `ActionMsg::Confirm` of the review on screen queues an action (`app/action_tests.rs` sends every
  message and checks it).
- `src/actions/`: the window's side of the engine (`ActionsState`): enqueue, each event folded into
  the action's display (`fold.rs`: phase, step, bytes, the wait for the lock, the last line, the
  steps' reports) before the engine moves the state, Cancel, dismiss, each app's last action.
  `outcome.rs`: the end text of every final state (`EndText`, no wildcard; Retry only for a refused
  authentication or a dismissed password). `activity.rs`: what the session's actions add up to,
  in memory only: each one's `Group` on the Activity screen and the indicator's `Summary`, an end
  weighed by `EndText` alone and told until it is seen (`ActionsState::see`, `see_finished`).
- `src/runners/`: who may run an action the window starts (`Runners`), decided once at startup from the build's elevation; the review's confirm button reads it and is off, with its reason, when nothing may run. `runner_for` gives a root plan of pacman's the pacman runner with that elevation and every other plan `planner::Refuse`. `sim_script.rs` (debug builds): `Runners::Sim`, which holds no elevation, so no pacman runner can be built under `--qa-sim`. The elevation is `src/elevation.rs`'s table (`decide`): a test refuses; a debug build takes the real `pkexec` to the installed helper, or the `fake-pkexec` stand-in when given `HYPRNUX_STORE_ELEVATE_CMD` and `HYPRNUX_STORE_ROOT` (an override that cannot apply refuses, never the real one); a release build takes `pkexec` with the `pkexec` feature only. So a QA debug run without `--qa-sim` is the package's: it fetches, keeps its state and cache in the user's folders, and Install asks for the real password; a QA run confirms only under `--qa-sim`.
- `src/ui/`: the screens and what they share, all drawn from hyprnux-ui components. `review.rs` (+ `review/`): the review an Install press opens: `Reviews` (state; a plan for another review is dropped), `planning` (the read-only plan on a thread of its own, answered on a channel), `facts` (every string, Basic then the Advanced details with the exact `Step::display_for_reading()` command) and `view` (a sheet, a dialog, or `progress`: the sheet that stays and follows the action it queued; the `review` variant). Its Confirm hands the plan to the app once (`take_confirmed`); no key confirms it.
  `closing.rs`: closing the window while an action runs (`Closing`, `CloseMsg`): every close request (chrome button, compositor) asks the engine first; nothing running closes, what can stop is stopped under a status nothing dismisses, and a step past its point of no return gets a question whose words the engine picks (`CloseQuestion`: the commit goes on by itself and only its result is not shown, named by the work; or the keyring's install ends and the update then stops) with « Rester ouvert » (default, Escape, a click beside it) or « Fermer », which stops what can still stop (under the status), then closes without waiting for the step and sends nothing to it (at once when nothing else runs); no key picks the second. A question nobody answered goes away when the step ends (the engine's `DropQuestion`) and the window stays open.
  `activity.rs`: Activity, the session's actions in three groups (running, waiting, the ends
  newest first), each with its `action_panel`, and in Advanced the reviewed plan's commands and a
  log of the output; the header's indicator (`indicator`, one Tab stop `indicator_id` in both
  styles). The `activity` variant (`Mode`) opens it as the `activity` route (`page`, the default),
  a sheet over the current screen (`sheet`), or that route with an entry at the foot of the
  sidebar (`sidebar`); `activity_badge` (`BadgeStyle`) draws the indicator as a ring and a count
  (`ring`) or a button with words (`label`). `app/activity_flow.rs` wires it: the sheet's close
  gives the focus back to the indicator, or to the search field when the sheet saw every end and
  the indicator went with them.
  `action_panel.rs`: an action as shown (`Panel`: the line, the bar, Cancel on until the point of no return then off with why, the end with Retry or « Voir le nouveau plan »; Advanced adds the step, the problems and the last line) and what the app's buttons show of it (`overlay`).
  `page.rs`: the drawing context (`Ctx`), the ids (`scroll_id`, `search_field_id`, `item_id`), the
  skeleton and unavailable states, the one scrolling body the history reads. `history.rs`: `Route`,
  `QaPage`, `History` (at most 100 entries; each keeps its scroll offset, the card to focus and how far its list was opened; a search
  is one entry updated in place). `browsing.rs`: the plain state behind the window (history, search
  text and results, folded lists, scroll to restore) and the rules for a move: it is made in two
  beats, the page being left is asked for its scroll offset first. `shortcuts.rs`: the key map
  (`/`, Ctrl+K, Ctrl+F, Alt+arrows, Ctrl+1 to Ctrl+3, Escape); Tab, Enter and Down in the field belong to
  hyprnux-ui. `nav.rs`: sidebar and rail (the search field on top of the sidebar, Découvrir, Mises à jour (with how many lines wait), Installées, the ten
  categories on tinted tiles with their count; the `sidebar` variant; at the foot Activity (one
  `activity` variant) and Sources, always). `sources.rs`: the Sources screen (the sources
  present, Flatpak to add with the Flathub card's own flow, « Réglages › Sources » as plain text and
  « Gérer les sources »; Advanced adds Snap, apt and AppImage with their reasons; window side in
  `app/sources_flow.rs`). `header.rs`: Back/Forward,
  then the screen's overline, title and count with its tools (`list_header`), the search field as a
  tool in the rail only; `heading` is the pure rule of what each route shows. `cards.rs`: `card`, the one card every list uses (stable tree, id =
  `item_id`, pill labelled by the card state). `discover.rs`: Discover in its home state (the ten categories under the date overline; the `discover`
  variant picks posters, tiles or a list; no editorial shelf until editorial data exists). `updates.rs`: the Updates screen
  (`updates/model.rs`: its list, sorted by the one split of `updates.json`, and its buttons: « Tout mettre à jour »,
  pacman's whole update, never a part (`Updater::updates_apart`); beside it, when community apps wait,
  « Mettre à jour le système » and « Mettre à jour les apps de la communauté », each with what it takes and leaves out (« Tout » takes only the store's own apps, the group's button also the ones installed outside the store from the AUR's recipe, `community::provenance`; each row outside the store says why the group leaves it out, `community_row_note`); when the list cannot be read, « Mettre à jour le système » alone under the unknown line, `offers_system_update_unread`; Installées shows none then). `installed.rs` starts with the
  recently installed apps as a sideways strip. `categories.rs`: the ten categories' names,
  icons, the category colour (`poster_tint`, the one source), and the page of
  one category (200 cards at a time, then « Afficher plus », whose count is kept with the history
  entry, and the first card it reveals takes the focus; the `cards` variant picks feature cards,
  tiles or rows). `refine.rs`: the sort menu, the Filters window, the chips and the empty-result
  line of a category page; `Bar` holds their strings (owned by `StoreApp`, rebuilt after each update, since
  hyprnux-ui's widgets borrow labels), `Meta` is a card's license and, in Advanced, source.
  « Libre uniquement » only claims the license the packager declared, and says so on its second line.
  The card's license text is the packager's own in Advanced; Basic says « Custom license » for a lone `custom`/`LicenseRef-*` entry (`License::custom`), « License not specified » only when nothing is declared, and any other declared license keeps its short text. A search's « Add a filter » shows only while a filter of the level is still off. A search whose kept results are all in the fold shows them as the list.
  The sort and filters are kept in each history entry (Back and Forward bring the entry's back) and in
  `Browsing`'s session copies, which a new visit starts with: one for all the categories and another for the
  searches (`Route::list_context`); nothing is written to a file. A search's tools, chips, « Ajouter un
  filtre », widen link and empty result are the category page's `refine::Bar`, built over a `Basis` (context,
  query, counts, widen); the empty result's three apps are `search::Suggested`. The `Bar` is rebuilt only when
  its inputs (language and region, level, open tools, basis) changed.
  `level.rs`: Basic or Advanced, which `src/settings_level.rs` reads (or `--qa-level` fixes). `browse.rs`: the app page (`browse/hero.rs` draws it: the band, the facts, the screenshots of `shots.rs`). `installed.rs`, `system.rs` (five groups, no remove action), `search.rs` (apps, tools, folded
  rest; `find_with` is the pure split), `format.rs` (sizes with the digits and decimal mark of the formatting region; a `--lang` run formats for its own language). No screen
  starts an action by itself: Install and Retry on a card and the Updates screen's start buttons open a review; only the
  review's Confirm and the AUR review's build button queue an action. « Ouvrir » on an installed app that
  has something to start (`Item::launch`, chosen with the snapshot by `catalog/launch.rs`) starts it
  (`Message::Launch`, `app/launch_flow.rs`) and opens no page; an installed app with nothing to start says
  « Installé » and opens its page, like every other pill.
- `src/i18n/`: the store's side of the shared `hyprnux-i18n` crate (resolution, CLDR chains and
  plurals, number formats, the shared catalog rules): which files a run may read (`language.rs`:
  root reads system files only, a config folder must be the user's own), which catalogs it loads
  (`catalog.rs`), `keys.rs` (the typed keys), `check.rs` (`--check-locales`: the shared rules plus
  the store's), `settings_pages.rs` (which strings of the Settings catalogs are Advanced, read from
  the page manifests). A new language is a `<tag>.json` pack, no code.
- `locales/`: `en.json` and `fr.json` (i18next v4, keys under `store.*`),
  compiled in; other `<tag>.json` files here are read in a checkout. Add a string: one line in `keys.rs`, then both files.
- `src/ident.rs`: validated names (`PackageName`, `RepoName`, `RepoPkg`, `TransactionId`, `ActionId`,
  `PackageFileName`, `AppId`, the recipe's `AurBase`, `RecipeFileName`, `SourceFileName` (one shared
  `plain_file_name` rule with `PackageName` and `PackageFileName`), and the per-source keys' parts `RemoteName`, `FlatpakRef`,
  `SnapName`, `AppImageName`) and the closed sets `SourceId` and `FlatpakInstallation`; the only way a name
  reaches an argv. A list of app ids goes through `AppId::parse_each`: a bad id is counted and
  skipped, never failing the list.
  Every SHA-256 value is an `ident::Sha256Hex` (64 lowercase hex digits, parsed again as root);
  never add another digest type.
- `src/aur_recipe/`: an AUR recipe read and judged before any of it runs, pure: no
  process, no network, no file. `srcinfo.rs` is the bounded `.SRCINFO` reader (size, line, values
  per key and package caps; unknown keys, control characters and checksum arrays whose lengths
  differ from their sources' refuse it, with the line, never the text). `source.rs` types each
  entry (`Https`, `Git` with its full `#commit=`, `#tag=` or `#branch=`, `Local`, or `Unsupported`
  with why) under a `SourceFileName` (one plain component: no `/`, no leading `.` or `-`), and
  `sum.rs` types each sum as a fixed-length digest per algorithm. `policy.rs`: `check_sources`
  gives each x86_64 source `Allowed`, `NeedsPin` (git over https) or `Refused` with a typed reason
  (its section 9.2 code, Basic and Advanced strings in `store.recipe.refused.*`): https only, a
  sha256/sha512/b2 sum on downloads, local files from the reviewed snapshot, no `validpgpkeys`,
  32 remote and 16 git sources at most; `check_evaluation` refuses an evaluation whose sources
  differ from the reviewed `.SRCINFO` (`sources_mismatch`). `deps.rs`: the AUR plan over the
  caller's `RepoDeps` and `AurRecipes`, depth 2 at most and 8 recipes, fail-closed (a deeper chain
  or a cycle is an error naming it, `store.recipe.plan.*`). `pin.rs`: `GitPin` (URL, commit, tree;
  SHA-1 or SHA-256), stored with the review, and `pin_problems`. `fetch.rs`: `fetch_checks`, per
  source what a fetcher verifies before makepkg gets it (the content sums, or the pinned commit
  and tree). Fixtures: `tests/fixtures/aur/srcinfo/` (`PROVENANCE.md`; none fetched).
- `src/private_dir.rs`: a folder private to the user and the atomic writes into it: `RuntimeDir`
  (`$XDG_RUNTIME_DIR`), `ensure_private_dir`, the `private` rule (owner, closed to group and others),
  and `TempFile` (`O_EXCL|O_NOFOLLOW`, 0600, flushed, renamed). `pacman/dbcopy.rs` builds on it.
- `src/state_dir.rs`: the `StateDir` seam for `$XDG_STATE_HOME/hyprnux-store/` (`Real` panics in a
  test, in a debug build too, `Sandbox` for tests, `Refuse`), built on `private_dir`, beside
  `cache_dir.rs`; the `flock` and `StateFolder` the update check's file lives in.
- `src/flock.rs`: the app's one set of `flock` calls (the state folder, the private database
  copy, the AUR cache, the action journal): `try_lock` (only `EWOULDBLOCK` reads as held, any
  other errno is an error), `wait`, `wait_at_most` (tries again with growing pauses up to a bound,
  then `FlockError::TimedOut`; never a blocking `flock`), `unlock`, and `can_take` for the tests.
- `src/seam.rs`: the two rules for a seam's real side. `app_real_decision` (`Net::real`,
  `StateDir::real`, `CacheDir::real`): a test panics, every other build, debug included, gets the
  real one, as the package. `real_decision` (`Bus::session`, `UserUnitDir::real`, `--auto-update`'s
  runs, and the helper's and the checker's runners): a test panics, a debug build refuses, a release
  build gets the real one, so a dev run never takes the session's single instance or the installed
  schedule, and a debug helper runs only under the tests' stand-in.
- `src/process.rs`: the one way the store starts a process: `Program` is a closed set of absolute
  paths, a `Call` (local reads only, never pacman) has fixed arguments and limits (timeout, capped
  output), the environment is cleared, and an `Exec` is `Real`, a `Fixture` or a `StandIn` (debug
  and test builds) or `Refuse`. The root helper's pacman runs are a `Mutation`, made only from an
  `Argv` that passes `check_argv_for` for its stage and transaction, and driven event by event
  (`Exec::start`, `RunningMutation`): the caller holds stdin, stdout and stderr are read apart,
  the relay is cut at 4 KiB per line and stops at 64 MiB, cancellation is `SIGINT` through the
  pidfd, and nothing kills on a timer. A runner that cannot apply refuses; it never falls back to
  the real program (a stand-in that is missing, a link, setuid or the real program refuses). Tests
  also start their private bus daemon there (`start_test_dbus_daemon`, test builds only).
  `clippy.toml` bans `Command::new` elsewhere. `src/process_settings.rs`: the one start of
  Settings (`Exec::open_settings_sources`): `/usr/bin/hyprnux-settings --page store-sources`,
  fixed, as the person, detached (own session, null stdio, a thread reaps it), one at a time;
  absent, it refuses and the Sources screen has no button.
  `src/process_launch.rs`: the one start of an installed app (`Exec::launch`): `systemd-run --user`
  (the person's own manager, `app-graphical.slice`) over `/usr/bin/gio launch /usr/share/applications/<file>`
  or `/usr/bin/flatpak run --user|--system <ref>`; typed targets only, the argv read back from its
  parts at the seam, no shell and no `PATH`, a launcher file that is not an ordinary file refuses.
- `src/net/` (`net` feature, on by default): the one way the store makes an HTTP request. A
  `Request` is built from a typed URL per call kind (images need an `ImageConsent`, the AUR
  archive an `AurBrowse`, other AUR calls an `AurEnabled`, each read again at send time); `Net` is `Real` (every build but a test,
  where it panics), a `Fixture` (`FixtureNet`, test builds only, `tests/fixtures/net/`) or
  `Refuse`. One hop loop runs for every seam: address allow-list on the resolved address,
  redirects, proxies, caps, conditional GET. A response is bounded bytes; its parser brings its
  own bounds. `src/bus/`: the D-Bus seam (`Bus::system`, which panics in a test; `Bus::session`,
  which panics in a test and refuses in a debug build; a private address in tests), in every build
  (zbus brings no HTTP or TLS). `application.rs`: one store per session, `org.hyprnux.Store` asked
  with `DoNotQueue` before the window; a second launch forwards its page over
  `org.freedesktop.Application` and exits 0; the calls reach the window through a bounded channel
  and only open pages. A debug build has no session bus, so it is never single-instance. `polkit.rs`:
  the revoke of the `install-aur` grant polkit keeps for the store's own session, around an update
  queue's row installed outside the store (`Authority`, a fake in tests; never another action's grant). `nm.rs`
  (`net`):
  NetworkManager's connectivity, followed by signals. `test_bus.rs` (tests only): a private
  `dbus-daemon` with no service folder and a fake notification server. The root helper builds
  without `net`.
- `src/aur/`: the AUR shown (`sources.aur.enabled`, or read only with `sources.aur.browse`; one value: `EffectiveConfig::aur_shown`): `archive.rs` reads the metadata
  archive with typed serde visitors under compressed, decompressed, entry and field caps (never a
  `Value` tree); `cache.rs` keeps it in `~/.cache/hyprnux-store/aur/`; `fetch.rs` (`net`) is the
  one daily conditional GET (one at a time, an `flock` on `aur/`), run by the update check and by
  `check.rs` (the window's run of the same stage on a thread, when the AUR turns on to be shown or no
  archive is kept; `FakeChecker` in tests, `app/aur_catalogue.rs` keeps what it shows). `catalog/community.rs` turns it into items apart from
  the catalog's own, which only an Advanced search lists. One item per software:
  `community/variant.rs` groups `foo`, `foo-bin` and `foo-git` (same stem AND same normalized
  upstream) and picks the variant an install takes (`install_choice`). `catalog/link.rs` joins an
  AUR item to a catalog app (stem is one of its pacman packages AND upstream is that same
  package's `%URL%`, or the homepage or vcs-browser); `ui/switch.rs` and `app/switch_flow.rs`
  change an installed app's version (to the official: removal, then install; to the community's:
  the local run builds and confirms first, then removes, then installs, `LocalJob::replacing`);
  both removals are `RemoveMode::TargetsOnly` (`-Rp`/`-R`: what the app pulled in stays), every
  other removal `WithOrphans` (`-Rsp`/`-Rs`),
  and every end that is not the other version installed leaves a `SwitchEnd` line. With `sources.aur.enabled`,
  `recipe.rs` prepares the review: cgit snapshots fetched (`net`), unpacked in memory by
  `snapshot.rs` (one `<base>/` folder, regular files only, the build request's caps, refused whole
  otherwise), planned by `aur_recipe`, kept by `recipes.rs` in `aur/recipes/<base>/`;
  `PreparedReview::build_input` reads each file again and sends it only while its sha256 is the
  reviewed one. Tests use `prepare_with` and `tests/fixtures/aur/snapshot/` (`PROVENANCE.md`; none
  fetched).
- `src/config/`: the store's own settings, iced-free. `StoreConfig` (the 21 keys of `store.json` and
  their defaults) read tolerantly, then the administrator's locks applied by the store itself on every
  read (`hyprnux-policy`; a lock file that exists but is unusable fails closed to the defaults).
  `schema.rs` is the one key table, held by tests to Settings' pages and the shared policy vectors;
  `watch.rs` re-reads on inotify (`ConfigWatcher`, `ConfigCell`, whose `wait_beyond` blocks until
  the next config, no timer). `ConfigSource::for_config_home` reads `hyprnux/store.json` in the
  configuration folder (`i18n::language::user_config_home`: `$XDG_CONFIG_HOME` when absolute, else
  `$HOME/.config`, the rule by which Settings writes its pages' `~/.config/` file), or the locks
  alone without one.
  `hyprnux-policy` is a normal dependency without `test-trust`, which only the dev-dependency turns
  on.
- `src/autoupdate/`: the automatic updates. `schedule.rs` (the schedule as closed types and the
  timer drop-in made from them alone), `unit_dir.rs` (the drop-in's folder behind its seam, written
  0600 by rename, never through a link), `systemd.rs` (`Reload` and `TryRestartUnit` on the session
  bus; a fake manager for tests), `apply.rs` (`--apply-schedule`). Its units:
  `data/systemd/hyprnux-store-schedule.{path,service}`. With `net`: `install.rs`
  (`--auto-update`, the person's `--user` Flatpak apps only, every reading behind `Seams`),
  `flatpak.rs` (Flatpak's answers read strictly, and the added-permissions comparison) and
  `power.rs` (UPower's `OnBattery`, a fake for tests); Flatpak's argvs are `src/flatpak_argv.rs`,
  run through `Exec::flatpak`. Its unit: `data/systemd/hyprnux-store-autoupdate.service`, pulled
  in by the updates service.
- `src/sources/`: iced-free, above `backend/` and `config/`. `System::real()` is the only place the
  real root meets the real runner (the app's startup and `--check-sources` call it; a test that
  reaches it panics). `Sources::detect` walks `sources.order`: a source off is `Disabled` (`Policy`
  when its switch is locked), pacman runs its file-only detection, the others are
  `NotSupportedYet`; a rebuild keeps a backend that stays on. `follow.rs`: the thread that detects
  again on each new config and sends a `SourcesUpdate`, which the app keeps. `check.rs`:
  `--check-sources`, JSON of counts and fixed words, never a package name or a program's text.
  `updates/`: `--check-updates`. `mod.rs` is `run` (the setting first, then the state folder's
  `flock`, NetworkManager once through the `Network` trait, `check_once`, the file) and
  `refuse_root`; `file.rs` `updates.json`, its entry rules, bounds, `seenAt`, bounded reader and
  atomic writer (format: `docs/updates-json.md`, cases `docs/updates-json-vectors.json`); `ready.rs`
  the one apps/system split (a launcher in pacman's local entry), shared with the Updates screen;
  `notify.rs` (`net`) the "updates
  are ready" notification, recorded in the same write as the list; `action.rs` (`net`) its « Open »,
  with `--await-open` only (no action, no subscription without it): `run` hands back the wait, and
  after it returns (the lock let go) at most `ACTION_WAIT_MAX` on the server's signals for that id,
  then one `ActivateAction("updates")` to the store, never a process.
- `src/icons/`: iced-free app icons from the local icon theme; local files only, no network, no
  process. `service.rs`: `IconService` takes an `Icon=` value and a pixel size and answers with a
  bitmap or `Missing`, drawn by two worker threads that only ever call `hyprnux_icons::render_bounded`
  (its `unbounded-render` feature is a dev-dependency, for fixtures); `request` takes one short lock
  and never reads a file or waits, a key in flight is never queued twice, the queue is bounded (newest
  first, the oldest dropped); a drawing that gave no bitmap for a file the theme has is a late miss,
  tried again twice, only while the service is idle (the loading tile shows meanwhile). `cache.rs`:
  the LRU, bounded by entries and bytes. `watch.rs`: follows the theme's folders by inotify and clears
  the cache on a change (a watch that cannot be built is `is_following() == false`, the cache
  stays). `dirs.rs`: the theme name and folders as Settings reads
  them. A test reads a sandbox only (`assert_sandboxed` refuses any other folder). `src/ui/icons.rs`:
  the iced side: one `image::Handle` per cache entry, `Icons::app_icon` (the icon clipped to
  `app_icon_radius`, `hyprnux-ui`'s loading tile, or its fallback tile) and the subscription that
  wakes `view`.
- `src/search_text.rs`: the folding (lower case, Latin marks removed) and word splitting a search
  compares (`tokens` for a query, `words` with parts and case humps for indexed text), shared by
  the backends and the catalog search.
- `src/settings_level.rs`: Basic or Advanced from Settings' `showAdvanced`
  (`$XDG_CONFIG_HOME/hyprnux-settings/preferences.json`): that key only, read-only, bounded
  (64 KiB, a regular file, opened without blocking), anything but `true` is Basic; followed by a
  `NameWatch` armed before the first read, each read sent as `Message::LevelChanged`.
  `--qa-level` fixes the level: no read, no watch.
- `src/backend/`: iced-free package-manager code. `mod.rs` has `SystemRoot`
  (`/` in production, a sandbox in tests). `traits.rs`: `Detection`, the `Backend` trait, its
  optional capabilities (`LocalCatalog`, `RemoteSearch`, `Updater`, `Installer`, `Remover`) and
  `Capabilities`, the only gate for offering an action. `types.rs`: what backends return,
  `SearchQuery`, `CancelToken`, `BackendError`. `transaction.rs`: `Transaction`, the plan to
  review, read-only outside `backend/`, whose `Step`s are typed commands (`StepCommand` wraps a
  typed builder, never a string; only a backend builds a `Step`; `details()` lists each command
  that really runs) and which carries its `DbFingerprint` (a sha256 over its inputs' `FileStamp`s).
  `stamp.rs`: `FileStamp`, a file as `fstat` names it (identity, size, mtime, ctime), shared by
  the fingerprint and the sync index cache. `registry.rs`: every source's detection, in order; a
  source given twice is refused. A source this build has no backend for is `NotSupportedYet`.
  `sim.rs`: an in-memory backend, debug and test builds only (`cfg(any(test, debug_assertions))`).
  `pacman/argv.rs` builds `Argv`s
  (install is always a full upgrade, never a lone refresh; a lone `-Sy`, an unknown option or a missing
  option value panics in the one constructor and a test proves no builder
  emits one). The root steps have typed builders: `SyncInstall::download_step`
  (takes a `HelperDbPath`, only buildable from a `TransactionId`, for
  `/run/hyprnux-store/<id>/db`) and `commit_step` (`-Su`, no refresh); `argv()` is only the command to
  show and copy. `KeyringUpdate` builds the keyring pre-step's two steps (`-Sw` into the
  transaction's `HelperCacheDir`, then `-U` of the checked file). `RootSync` and `RootRemove` are
  the helper's own steps (root plan, download, commit; removal plan and commit, in the request's
  `RemoveMode`), built for one
  `TransactionId`. `pacman/helper_run.rs`: `HelperRun`,
  a pacman step as the root helper's commands in order (the keyring pre-step's two when planned,
  download, commit). `pacman/dbcopy.rs` keeps the private copy
  of the sync databases under `$XDG_RUNTIME_DIR` that plans run against.
  `pacman/questions/` turns pacman's questions into refusals: pure parsers
  over captured stdout, stderr and exit status (`parse_download`, `parse_commit`,
  `parse_print_plan` into an `EstimatedPlan`, `parse_plan_failure`,
  `ignored_targets`, which matches through the shared `pacman/fnmatch.rs`); a successful run must show pacman's confirmation line
  or `there is nothing to do`, else it is refused as unrecognised (another
  language fails closed). `commit_outcome` reads the guard's verdict with the commit report: a
  guard refusal wins, and exit 0 never proves a change. Their module docs say where each plugs in. Tests read the recorded runs in `tests/fixtures/pacman/questions/`
  (`PROVENANCE.md` lists them; a test holds the folder to that list); `recorded.rs` loads the twenty VM
  recordings of the guarded commit and `replay.rs` feeds them to the real `CommitGuard`, which must write
  what the recorder wrote at every point.
  `pacman/syncdb/` reads the sync databases (the user's `RuntimeDbCopy`,
  gzip tar only, in memory, nothing extracted: `clippy.toml` bans the `tar`
  crate's `unpack*`; a plain tar of `desc` files, any other shape defers) and the local one
  (`SystemRoot`, no link followed) into `SyncIndex` and `LocalIndex`, every
  input bounded and untrusted (`SyncIndexCache` keeps the last `SyncIndex` while the copy's
  database files keep their identity, size, mtime and ctime). `pacman/early_conflict/` is the check built on
  them: a sure conflict (name or provides, either direction, no version
  constraint, nothing the plan replaces or upgrades) becomes a
  `Refusal::Conflict` for `Stage::Preview`; any doubt or error is no refusal
  and the commit-time guard decides. Fixtures: `tests/fixtures/pacman/syncdb/`.
  `syncdb::read_helper_package` is the root helper's narrow entry point: one
  package's file facts from its own databases, same grammar and bounds.
  `pacman/vercmp.rs` ports libalpm's `alpm_pkg_vercmp` and dependency check
  (pacman's own test vectors). `pacman/keyring/` is the outdated-keyring
  pre-step: eligibility from the helper's own transcript, one attempt, every
  check before consent, the file checks over a folder handle (owner, sha256,
  then `pkginfo.rs` holds the file's `.PKGINFO` to the entry), the `.sig`
  written from `%PGPSIG%`, and the consent and fallback texts. It never
  imports a key.
  `pacman/index` is the in-memory catalog (the first repo of `pacman.conf`'s order whose `Usage`
  has `Install` or `Upgrade` offers a package, as `pacman -S name` looks; installed packages carry
  reason and origin, `InstallTarget` is `repo/name` only when sure), `pacman/live.rs` rebuilds it
  on inotify events (`TargetsWatch`, never a timer, never during `db.lck`, whose age Advanced tells
  without ever touching it), `pacman/conf.rs` reads
  `pacman-conf`'s whole dump strictly (the order, each repo's `Usage`, each repo's `SigLevel` merged over the global one as libalpm does (`packages_verified`), and `IgnorePkg` and `IgnoreGroup` of `[options]`, matched by `pacman/fnmatch.rs`, libalpm's list reading), `available_updates()` of `pacman/index` is the advisory update list, `pacman/backend.rs` is
  detection (`probe` keeps the backend as itself, for `status()`) and the `Backend` and
  `LocalCatalog` implementations. One process, `pacman-conf`, through `src/process.rs`, run when
  the index is first needed (never by detection); `check_once` (tests in `backend/check_tests.rs`)
  is one update check: one `pacman-conf` run, one copy, `Busy` when `db.lck` exists, no watcher.
- `src/helper/` and `src/bin/hyprnux-store-helper.rs`: the root helper
  (`docs/privileged-helper.md`). The entry points `update`, `install` and `remove` and the
  commit runner (`hyprnux-store-commit`) are built from that one file (`maintain`, whose `unlock`
  is not implemented, is not built or shipped; `Family::Maintain` and its stub stay
  for it), whose `Entry` is a constant taken from
  the binary's name at build time (`Entry::from_bin_name`), and
  which pulls the helper's modules in by `#[path]`: no UI, bus or network module is part of it. `env.rs`: no
  argument, `PKEXEC_UID` for attribution only, the test variables in debug builds only (exit 9 as
  root); a debug build given `HYPRNUX_STORE_ROOT` runs in that sandbox with its program stand-ins,
  any other debug build with the refusing runner. `protocol.rs`: the JSON Lines messages both sides share and the bounded line reader.
  `exit.rs`: the exit codes (never 126 or 127; 12 is the AUR's `build_failed`). `request.rs`: the request checked as root (scope
  first, its own verb, 1 to 64 targets parsed again, no package twice, repositories from
  `pacman-conf --repo-list`) and its root argvs rebuilt by the argv builders, each held by
  `check_argv_for` to the helper's own transaction id. `root.rs`: `HelperRoot`, `/` owned by root
  (a sandbox in debug and test builds only, never as uid 0), and the descriptor walk every folder
  of the helper's own goes through. `protected.rs`: the protected list
  (`data/helper/protected-packages.json`, installed to `/usr/lib/hyprnux-store/`), read by
  descriptor and held to `hyprnux-policy`'s rule, and the pure verdict over a resolved plan.
  `policy.rs`: the locks read again with `Trust::system()` and the app's key table
  (`config/schema.rs`, pulled into the helper by `#[path]`), `assumed` checked against them, and
  the edition hook `policy()`; its tests run the shared vectors too. `run_dir.rs`: the random
  transaction id, the run folder made by descriptor (exact modes whatever the umask), its run lock
  (a `flock` the executor holds too), the result file, and the cleanup of ended run folders.
  `transaction.rs`: one transaction (download, targets, root plan, outcome, the checks again
  after `confirm`, then the commit unit and its result); `unit.rs`: the one `systemd-run` argv
  and the files the helper and the runner exchange in `<id>/`; `follow.rs`: the helper's side of
  the unit (output relayed by inotify, no timer); `commit.rs`: the runner (the plan rebuilt,
  `db.lck`, the fingerprint under it, the sync databases installed, the guarded run under the
  inactivity watchdog, the result file, and the keyring install); `third_party.rs`: the
  repositories of `/etc/pacman.d/hyprnux-repos.d/` and their signature rule; `keyring.rs`: the keyring pre-step (`HashedKeyringOffer`, the
  offer serialized once with its hash, consumed by the consent, the only source of the keyring
  install's `GuardPlan`); `download.rs`: one watched pacman run (`run_step`: relay,
  cancellation by `SIGINT`); `targets.rs`: the helper's own sync databases and the targets'
  checks; `outcome.rs`: `HashedOutcome`, the outcome serialized once with its hash, the only
  source of a `GuardPlan`; `signals.rs`: HUP, TERM and INT blocked and taken through a pipe (the
  crate's `unsafe`, with the emptied child mask in `src/process.rs`); `local.rs`: the local
  database's versions and fingerprint. Its tests run in the app's test build; the app's half is `planner/helper_client.rs`.
  `tests/helper_*.rs` run the built helper end to end under `tests/fixtures/fake-pkexec`
  (`helper_transaction.rs` and `helper_keyring.rs` talk to it line by line), in a
  sandbox whose `fake-pacman` and `fake-pacman-conf` take only the helper's own argvs, and whose
  `fake-systemd-run` and `fake-systemd-inhibit` run the built commit runner in the unit's place;
  every fake refuses what it cannot stand in for, the real program included.
  `Family` has two more entry points, `Build` and `InstallAur` (`hyprnux-store-helper-build`,
  `-install-aur`), which speak `Protocol::Aur1` (`aur.1`, `helper/aur/`): the same framing with their
  own messages; each side refuses the other's `hello` (exit 3), and protocol 1 stays byte for byte.
  Both check the request and the locks first (`docs/privileged-helper.md` section 9).
  The entry point answers `install_aur` with `unavailable` (exit 2), and the release gate checks
  those words are in the packaged binary: since 2026-10-09 the AUR is built under the person's
  account and installed with `install_local` (section 9bis). What follows is the code its tests run.
  `install_aur` (`helper/aur/install.rs`, 9.7) reuses protocol 1's download, root plan, commit unit
  and guard (`PlanFile::BuiltInstall`, `GuardPlan::of_aur`) and checks, in order: the checker's
  account in `/etc/passwd` and `/etc/group` (`account.rs`, 9.3), `LocalFileSigLevel`,
  an up-to-date system, the output folder by descriptor (`output.rs`, against the root-written
  `build.json` of `record.rs`), the checker's `package` then `plan` answer, the protected list on
  every `.PKGINFO` route; after `confirm` it reads the list, the locks and the local database again.
  Root never parses a built package: the checker (`src/aurcheck/`, its own binary
  `hyprnux-store-aurbuild-check`, unprivileged through `systemd-run --pipe`, `helper/aur/checker.rs`)
  does, and root re-validates its closed JSON (`aurcheck/answer.rs`, the one file both compile).
  `keyring::pkginfo` stays private to the keyring, and a test proves no AUR module names it.
  `tests/helper_aur_install.rs` drives it under the fakes (`fake-systemd-run --pipe` runs the
  checker built here; `fake/check-<k>.*` stands in for a lying one). On the app side only the review
  sheet exists (`src/ui/review/aur/`: every file opened before Build, one network tick per package
  with the 9.5 warning verbatim, and « Essayer quand même » only for a recipe made for neither
  x86_64 nor `any`, which sets that node's `ignore_arch`), the window flow
  (`src/ui/review/aur_confirm/`, `src/app/aur_flow.rs`) and the `aur.1` client
  (`src/planner/aur_runner/client.rs`); the AUR install itself goes through `install_local`. The app
  depends on
  the helper, which ships `install-aur`, so an installed store always has it: `elevation::APP_FAMILIES`
  keeps the app's three verbs, and `install_aur_installed()` (the AUR gate and `--check-sources`'s
  `aur` line; `build` plays no part) only covers a broken install, files gone, like "helper missing".
  `aur_build_installed()` (both entry points) gates the old build flow only.
- `src/planner/`: iced-free, above the backends. `confirm` binds a reviewed plan to the
  backend's current fingerprint, `execute` (and `spawn_execute`, its job) consumes a
  `ConfirmedTransaction`, which is not `Clone` (a compile-time check), and runs it through a
  `StepRunner` (`Refuse` until the execution seam; `SimRunner` for the sim), `StoreError`. `job.rs`: a worker
  thread that reports `Progress` (output lines capped per job) and one result over a `futures`
  channel the app turns into an iced `Task`.
  `action.rs`: one action (`Action`: id, `Lane`, `Intent`, the reviewed plan, `ActionState`) and
  its states; `ActionState::next` is the one transition table (a pair it lacks is `Refused`; the
  table is in the file's header and written out again in its tests); `Transaction::same_plan`
  (`backend/transaction.rs`) is the strict test that a plan read again is the one reviewed.
- `src/catalog/`: iced-free, no network, no process (`docs/catalog-model.md`). `key.rs`:
  `PackageKey`, one key type per source. `localized.rs`: `Lang` and `Localized`, text per
  language with one fallback order. `model.rs`: `Offering` (the atom), `App` (a sorted grouping of
  Offerings), `Kind`, `Listing`, `Status`. `prefer.rs`: `SourceOrder` and `main_offering`, with
  the installed-wins rule alone in `installed_wins`. Golden JSON: `golden/firefox.json`.
  `classify.rs`: the pure classifier of `docs/ux-apps-vs-system.md` (`Signals` in, `Classification`
  `{ kind, reason }` out; every input gets a kind, every `Reason` has an Advanced sentence under
  `store.catalog.advanced.sorted`; `ComponentKind::catalog_kind` is its AppStream-only case);
  its reference cases are data, `tests/fixtures/catalog/classify/cases.json`. `desktop.rs`: the
  bounded reader of one desktop file's text (facts only, no file read, no `Exec` interpreted).
  `appstream/`: the bounded reader of AppStream collections (`parse`, plain or gzip'd, into
  `Component`s); every bound is a named constant, a DOCTYPE or a custom entity refuses the
  document, and `icon.rs` types icons so catalog data never names a free path (it holds the
  resolver's contract). `search/`: the in-memory search index (`SearchDoc`s in, `search(query,
  Disclosure, limit)` gives `Results { main, more }`); its tiers, typo bounds and synonym table
  are in its module doc and `synonyms.rs`, its golden queries in
  `tests/fixtures/catalog/search/queries.json`; `latency.rs` checks the budget in release (ignored in release runs: the latency check below runs it; a debug run checks its results).
  `swcatalog.rs`: the bounded reader of `/usr/share/swcatalog/xml` (folder opened once, files
  relative to it, no link, no fifo, capped; one bad file costs itself). `merge.rs`: pacman's
  `PackageRow`s joined with the components on `<pkgname>` into classified `Entry::App` /
  `Entry::Package`. `flatpak_link.rs` (with `net`): Flathub's apps joined to the catalog's by
  identifier only (id, desktop-id launchable, alias, `<provides>` either way); another remote's
  only by a `REMOTE_ALIASES` line naming it, else an app of its own. `suggest.rs` (with `net`):
  same name + upstream pairs, never applied, counted and shown in Advanced only. `license.rs`: the bounded SPDX classifier (free, non free, unknown) on the embedded table of
  `license/table.rs`; add an id there with its source, never a `LicenseRef`. `listing.rs`: the pure sort (relevance, A-Z, recently updated; ties by name then id) and filters (free only, source; AND) of a list, with the counts and `widen` (results without each filter on); a search filters every match before its lists are cut (`ui/search.rs`, `find_with`). `categories.rs`: the ten categories as a data table. `snapshot.rs`: the
  read-only `Snapshot` per language and the builder thread (rebuilds on an index publication or
  a language change, no timer). `check.rs`: `--check-catalog`, counts and fixed words only.
- `src/test_support.rs`: the scratch folder tests use (never `/tmp`) and the
  shared database fixtures (`system_fixture`, `runtime_fixture`, `fixture_copy`, `syncdb_root`,
  `catalog_root`, `catalog_rows`) and `db`, which builds `desc` text and gzip'd tar databases in memory (hostile
  ones included). `fixtures.rs` checks the fixtures themselves: none names this machine or its
  user, and `tests/fixtures/catalog/` is what its `PROVENANCE.md` lists. A test that calls
  `SystemRoot::real()` panics.
- `scripts/record-fixtures.sh`: dev-only, run by hand, never by a test; records
  `tests/fixtures/catalog/root/` from public data only (never `/var/lib/pacman/local`), and with
  `--appstream-only` the AppStream excerpts `tests/fixtures/catalog/appstream/` alone.
- `tools/record-guarded.py`: dev-only, run by hand inside a throwaway VM, never by a test or a package;
  it refuses to run unless it is root in a VM with the recording VM's host name, and records the streams
  and stdin writes of one guarded pacman run as `tests/fixtures/pacman/questions/guarded/<case>.events.jsonl`
  (`PROVENANCE.md` there says how the twenty cases were recorded).
- `data/org.hyprnux.Store.desktop`: the launcher entry (`DBusActivatable`, the link types);
  `data/org.hyprnux.Store.service`: its session-bus activation file.
- `data/systemd/`: the user timer and service of the daily `--check-updates --await-open`
  (installed with the package; a test holds their keys: no shell, never root, the sandbox, a
  timeout past the wait).

## Checks

Run from the `hyprnux-store` folder; all must pass before a change is merged.

```bash
cargo fmt -- --check          # this crate only (--all would also check hyprnux-ui)
cargo clippy --all-targets -- -D warnings
cargo test
cargo test --release --locked    # the packaged build: no dev tier
cargo test --locked --release -- --ignored latency --test-threads=1  # required: the two 15 ms latency budgets (listing, search), ignored in release runs so machine load never fails a package build (debug runs still check their results); run alone, also with --features net,pkexec
cargo test --locked --release -- --ignored process::aur::tests::the_base_commit_  # required: the base commit in its real namespaces under `unshare --user` (needs unprivileged user namespaces; fails, never skips, without them), ignored in release runs because a package build may lack them (debug runs run it)
cargo test --locked --release -- --ignored the_netns_maker_  # required: the namespace maker under the real `unshare --user --net`, its maps written and its ownership read back by ioctl (needs unprivileged user namespaces; fails, never skips, without them), ignored in release runs because a package build may lack them (debug runs run it)
cargo test --locked --release -- --ignored host_tools_ 2>&1 | grep -F 'test result: ok. 2 passed'  # required, exactly 2: the real `systemd-sysusers` on a scratch root and `SRCDEST` as the stage makes and mounts it, read back with the real makepkg, under `unshare --user --mount` (needs both programs and unprivileged user namespaces; fails, never skips, without them), ignored in release runs because a package build may lack them (debug runs run them)
cargo run -- --check-locales   # no window; exit 1 on any error
cargo clippy --all-targets --no-default-features -- -D warnings  # the helper's build: no net
cargo test --no-default-features
cargo clippy --release --all-targets --locked -- -D warnings  # test-only helpers exist only in the builds that run their tests
cargo clippy --release --all-targets --locked --no-default-features -- -D warnings
cargo clippy --all-targets --no-default-features --features net,pkexec -- -D warnings  # the packaged app's features
scripts/check-release-no-sim.sh  # needs the PKGBUILD of the hyprnux-packages repository beside the crate; no sim, fixture, test bus, lock test trust or debug-only QA flag in the release binary, no HTTP or TLS code without net, and none of that nor UI, bus or test variable in each helper binary; the packaged app (--features net,pkexec) has pkexec on and no window gate (cargo test --release cannot tell; the package recipe runs it in build(), not check())
scripts/check-release-no-sim.sh --package FILE... | --dir build-<commit12>/  # the same checks on the PUBLISHED packages (a rebuild does not prove the shipped bytes): sha256 against the MANIFEST, the file list against the allowlist table at the top of the script, the polkit policy; never builds. A new file or program is one table row
scripts/tests/check-release-no-sim-packages.sh  # skipped without that PKGBUILD; the package mode on fake packages, and the allowlist table against the PKGBUILD install lines: run it whenever the script, the table or the PKGBUILD changes
```

The packaging recipe (a PKGBUILD in the hyprnux-packages repository, not part of this repository) builds two packages: `hyprnux-store` (app) and `hyprnux-store-helper` (entry points including `install-aur`, protected list, polkit file; no dependency on the app; the app depends on it at the same version, so both stay out of any repository or ISO until its VM run is approved). AUR building in a build account (`build`, the stage program, the checker) stays in the crate, not packaged; the app builds AUR packages under the person's account and installs them with `install_local` (`docs/privileged-helper.md` section 9bis). The packages are built by Hyprnux's packaging tooling from an exported folder (not part of this repository), never in a git checkout. The editorial file the store reads comes from `hyprnux-store-editorial` (its own recipe, same tooling); the test `the_shipped_editorial_file_is_read_whole` reads that file with the real reader, so a file the store would refuse, an oversized one or one too short to fill Discover's showcase fails the tests. The app depends on that package (plain data: it depends on nothing back, and conflicts with stores older than the first one that reads its format). Tests that read the recipe, or a file that is not part of this repository, print `skipped: <path> is ...` on stderr and stop without failing when it is not there.

A bump of `ureq`, `ureq-proto` or `rustls-platform-verifier` is its own commit, with the
resolver-to-connector path read again (`docs/architecture.md` section 5).

`--check-sources` and `--check-catalog` are not checks to run on every change: they read the real system and run
`pacman-conf`. Their tests run the same reports on a sandbox. `--qa-appstream-dir <dir>` (debug
builds) points the catalog at another AppStream folder, `--qa-editorial-dir <dir>` at another
editorial file (its `editorial.json`); one that is missing or refused stops the run, never falls
back to the system's. Without it, a debug build run from the source checkout (not installed, not as
root; e.g. `cargo run`) reads `hyprnux-store-editorial/editorial.json` through
`checkout_sibling` and `Scope::dev_checkout`, as the translations' dev tier does, with the same
trust walk as the QA folder (your own, closed to group and others) and no stop of the run; a release
build holds no checkout path and reads only the system's file. `--check-catalog` reports the
editorial file's state and match counts.

Check screens with `--qa-page installed|system|search:<text>` (and
`--variant`, `--theme`, `--lang`), never on a live desktop from a test. Discover's showcase reads the demo file `tests/fixtures/editorial/showcase/editorial.json` through
`--qa-editorial-dir` (copied to a folder of your own, closed to others); the shipped file is a real,
short selection; the demo file is a longer one.
A debug build given `HYPRNUX_STORE_QA_SCROLL_PROBE=<px>` scrolls the page's body by itself once
settled, `<px>` per frame down then up, and prints per pass the body's update, draw and layout
times and the frame interval (p50/p95/max ms) on lines starting `store-scroll-probe:`; a release
build holds none of it.

Never launch the window to test a flag error: `cargo run -- --bogus` must
exit 2 without opening one.
