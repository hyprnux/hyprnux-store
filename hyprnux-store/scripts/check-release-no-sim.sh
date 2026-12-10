#!/usr/bin/env bash
# Proves the packaged binary carries no in-memory sim backend
# (src/backend/sim.rs), no fixture process runner (`FixtureExec`, which
# answers `pacman-conf` from data) or stand-in runner (`StandInExec`, which
# runs a sandbox's `fake-pacman` in pacman's place), no test trust for the administrator's
# lock files (hyprnux-policy's `Trust::for_tests`, which trusts any owner and
# any folder), no test stand-in for pkexec, no debug-only QA flag (`--qa-appstream-dir`, which reads
# the AppStream catalogs from another folder; `--qa-editorial-dir`, which
# reads the editorial file from another folder; `--qa-open`, `--qa-open-review`,
# `--qa-confirm-review` (confirms that review in a simulation), `--qa-filters`
# `--qa-level`, `--qa-siglevel` and `--qa-date`, which open a menu, turn a
# filter on, pick the level, override the signature policy shown and freeze
# Discover's date; `--qa-flathub`, which draws Flathub as being somewhere;
# `--variant`, which picks a design variant, and
# `--qa-page`, which opens on a screen; `--qa-picks`, removed, must not come
# back; `--qa-sim`, the simulation that scripts every end of an action;
# `--qa-queue`, which starts the Updates screen's queue in that simulation;
# the scroll probe's variable `HYPRNUX_STORE_QA_SCROLL_PROBE`), and no test bus
# (the private `dbus-daemon` the bus tests start, and the fake notification server on it).
# `cargo test --release` cannot: under cfg(test) both are compiled in. So this
# builds the real release binary and looks for their own strings in its bytes.
#
# It also proves the build without the `net` feature (the one the root
# helper's entry points use) holds no HTTP or TLS code: the dependency graph
# names none of those crates, and that binary holds none of their strings.
# A build with `net` must not hold the network fixture (`FixtureNet`).
#
# Each of the root helper's entry points (hyprnux-store-helper-*) and its
# commit runner (hyprnux-store-commit), in both builds, must hold none of that network code, no UI, bus or windowing code
# (iced, wgpu, winit, zbus), no test seam (the sandbox root standing in for
# `/` included), and not the names of the sandbox and test variables a debug
# build reads. `cargo tree` lists a package's
# dependencies, not a binary's, so for them the bytes are the proof.
# hyprnux-store-helper-install-aur must hold the words of its refusal of
# `install_aur`, which this build does not offer.
#
# It also proves the packaged app is the one that starts the real pkexec,
# and nothing more: the PKGBUILD builds it with the `pkexec` feature
# (`--features net,pkexec`), which alone turns pkexec on in a release build;
# that build resolves `pkexec` and not `window-gate`, and its binary says
# its release pkexec is on. `window-gate` (the first real run's FIFO bench:
# the wait for the person's `G` before `confirm`, on a private FIFO; it
# implies `pkexec`) is named neither by the PKGBUILD nor by the default
# features, which turn on neither feature, and no binary holds the gate's
# words, its refusal, or the FIFO wait it compiles in. No binary holds
# `fake-pkexec`'s inputs or gates or the test-only refusal of pkexec, and
# no helper binary holds pkexec turned on or pkexec's path.
#
#
# The same checks run on the bytes that are published: Rust builds are not
# reproducible, so a rebuild proves the code, not the packages that ship.
#
#   scripts/check-release-no-sim.sh                        rebuild from source (the default)
#   scripts/check-release-no-sim.sh --package FILE...      check these two packages as built
#   scripts/check-release-no-sim.sh --dir DIR              the same, for the packages in DIR
#
# `--package` takes the packages of this PKGBUILD (the names in the allowlist
# below), told apart by the `pkgname` in their .PKGINFO. `--dir` takes the
# folder Hyprnux's packaging tooling leaves when it builds the packages from
# an exported folder (not part of this repository), finds the two there, and
# requires its MANIFEST. Each package is copied into a private folder (mktemp
# under $TMPDIR, removed on exit) and read from the copy, never written next
# to. Per package:
#   - its sha256 is printed; a MANIFEST next to it must list that file with
#     that sha256 (and nothing in it may be a line this script cannot read);
#   - its file list (bsdtar -tvf) must be the allowlist's, nothing more: no
#     other file, no polkit rules file, no setuid or setgid bit, no write
#     bit for group or other, no owner but root;
#   - its programs are extracted and get the rebuild's own checks
#     (check_helper_binary, check_packaged_app);
#   - the polkit policy is parsed (xmllint, from libxml2, which libarchive
#     and so pacman need): exactly the actions of the `root` rows, each once,
#     allow_any and allow_inactive no, allow_active the one value the
#     `action_grants` table gives that action (auth_admin_keep for
#     org.hyprnux.store.update and org.hyprnux.store.install-aur alone,
#     auth_admin for every other action, so a `_keep` anywhere else, or a
#     plain auth_admin on those two, fails),
#     and an exec.path that names the program of that action, shipped.
#     The policy may hold as many `_keep` as the table has rows with one.
# The package mode never builds: a missing package, a missing or extra file,
# an unreadable archive, an unknown package name or a MANIFEST that does not
# match is a failure.
#
# Rebuild mode: run from the hyprnux-store folder. Exit 0: no sim; exit 1: a marker found,
# a marker missing, or no binary to check. Exit 2: bad arguments.
set -euo pipefail

# The PKGBUILD, and the features it builds the packaged app with.
pkgbuild=PKGBUILD
app_features=net,pkexec

# The folder this crate is built in: no binary may hold it (a release package
# must not carry the build machine's paths; `env!("CARGO_MANIFEST_DIR")` is
# not rewritten by --remap-path-prefix, so a dev path left in release code
# would put it in the package). Both marker lists below get it.
crate_dir=$(pwd -P)

release="${CARGO_TARGET_DIR:-target}/release"
binary="$release/hyprnux-store"

# The allowlist: every file each package may ship, one row each. The one
# place to add a program or file: a row here and an `install` line in the
# PKGBUILD (tests/check-release-no-sim-packages.sh runs the PKGBUILD's
# package functions and refuses a table that differs from what they
# install). Rebuild mode takes its list of root programs from the same rows.
#
#   package | kind | path | detail
#
#   app     the app; checked with check_packaged_app; mode 755
#   provider  a program of the app's package that is not the app (the
#           Settings provider): mode 755, checked with check_provider_binary
#           (its own control string, and none of the app's sim, fixture,
#           test-seam or QA-flag markers)
#   root    a root program, checked with check_helper_binary; mode 755;
#           detail: the polkit action that runs it, or - when none does
#   policy  the polkit policy file; mode 644
#   file    a plain file; mode 644
#   link    a symbolic link; detail: its target
#   tree    a folder of plain files (644) and folders (755), no link
#   dir     a folder the package ships empty on purpose (755): nothing under
#           it is allowed
#
# Folders are allowed as the parents of these paths, mode 755.
#
# maintain has no row: it is not shipped until its unlock verb is written
# (docs/privileged-helper.md section 4), so a package holding it, or a
# policy with its action, fails.
# BEGIN allowlist
package_files=(
    'hyprnux-store|app|usr/bin/hyprnux-store|-'
    'hyprnux-store|file|usr/lib/systemd/user/hyprnux-store-updates.service|-'
    'hyprnux-store|file|usr/lib/systemd/user/hyprnux-store-updates.timer|-'
    'hyprnux-store|file|usr/lib/systemd/user/hyprnux-store-schedule.service|-'
    'hyprnux-store|file|usr/lib/systemd/user/hyprnux-store-schedule.path|-'
    'hyprnux-store|file|usr/lib/systemd/user/hyprnux-store-autoupdate.service|-'
    'hyprnux-store|file|usr/lib/systemd/user/hyprnux-store-activation.service|-'
    'hyprnux-store|file|usr/lib/systemd/user/hyprnux-store-activation.path|-'
    'hyprnux-store|link|usr/lib/systemd/user/hyprnux-session.target.wants/hyprnux-store-updates.timer|../hyprnux-store-updates.timer'
    'hyprnux-store|link|usr/lib/systemd/user/hyprnux-session.target.wants/hyprnux-store-schedule.path|../hyprnux-store-schedule.path'
    'hyprnux-store|link|usr/lib/systemd/user/hyprnux-session.target.wants/hyprnux-store-schedule.service|../hyprnux-store-schedule.service'
    'hyprnux-store|link|usr/lib/systemd/user/hyprnux-session.target.wants/hyprnux-store-activation.path|../hyprnux-store-activation.path'
    'hyprnux-store|link|usr/lib/systemd/user/hyprnux-session.target.wants/hyprnux-store-activation.service|../hyprnux-store-activation.service'
    'hyprnux-store|file|usr/share/applications/org.hyprnux.Store.desktop|-'
    'hyprnux-store|file|usr/share/dbus-1/services/org.hyprnux.Store.service|-'
    'hyprnux-store|tree|usr/share/hyprnux/settings.d/hyprnux-store|-'
    'hyprnux-store|provider|usr/lib/hyprnux-store-settings/settings-provider|-'
    'hyprnux-store|dir|usr/share/hyprnux/store/activation.d|-'
    'hyprnux-store|file|usr/share/hyprnux-store/flathub.flatpakrepo|-'
    'hyprnux-store|file|usr/share/licenses/hyprnux-store/LICENSE|-'
    'hyprnux-store-helper|file|usr/lib/hyprnux-store/protected-packages.json|-'
    'hyprnux-store-helper|file|usr/share/licenses/hyprnux-store-helper/LICENSE|-'
    'hyprnux-store-helper|root|usr/lib/hyprnux-store/hyprnux-store-helper-update|org.hyprnux.store.update'
    'hyprnux-store-helper|root|usr/lib/hyprnux-store/hyprnux-store-helper-install|org.hyprnux.store.install'
    'hyprnux-store-helper|root|usr/lib/hyprnux-store/hyprnux-store-helper-remove|org.hyprnux.store.remove'
    'hyprnux-store-helper|root|usr/lib/hyprnux-store/hyprnux-store-helper-install-aur|org.hyprnux.store.install-aur'
    'hyprnux-store-helper|root|usr/lib/hyprnux-store/hyprnux-store-commit|-'
    'hyprnux-store-helper|policy|usr/share/polkit-1/actions/org.hyprnux.store.policy|-'
)

# What each action's polkit allow_active must be, exactly (one row per action
# of the `root` rows above, and no other): the administrator's password each
# time, except for update and install-aur, which ask for it once per session
# (polkit keeps it for the session, a few minutes, per action). Update takes
# no package and no repository from its caller; install-aur installs one
# package the person built and confirmed, after root's own checks of its
# copy. No other action is allowed a `_keep`.
#
#   action | allow_active
action_grants=(
    'org.hyprnux.store.update|auth_admin_keep'
    'org.hyprnux.store.install|auth_admin'
    'org.hyprnux.store.remove|auth_admin'
    'org.hyprnux.store.install-aur|auth_admin_keep'
)
# END allowlist

# What the table gives: the packages, the root programs (rebuild mode looks for these names in the build folder) and the path each
# action must run.
package_names=()
helpers=()
declare -A action_path=()
for row in "${package_files[@]}"; do
    IFS='|' read -r row_package row_kind row_path row_detail <<<"$row"
    [[ " ${package_names[*]:-} " == *" $row_package "* ]] || package_names+=("$row_package")
    if [[ $row_kind == root ]]; then
        helpers+=("${row_path##*/}")
        [[ $row_detail == - ]] || action_path[$row_detail]="/$row_path"
    fi
done
unset row row_package row_kind row_path row_detail
# ... and the grant of each action, and how many `_keep` the policy may hold.
declare -A action_grant=()
grants_kept=0
for row in "${action_grants[@]}"; do
    IFS='|' read -r row_action row_grant <<<"$row"
    action_grant[$row_action]=$row_grant
    [[ $row_grant != *_keep ]] || grants_kept=$((grants_kept + 1))
done
unset row row_action row_grant
# The files makepkg puts in every package; no other file starts with a dot.
package_metadata=(.PKGINFO .BUILDINFO .MTREE)
# The control string must be in every build, or an empty search proves nothing.
control='--check-locales'

# The window gate's own words (`#[used]`, in every binary built with it),
# its refusal, and the FIFO wait it compiles into a release build
# (src/fifo_wait.rs, which only the gate and the debug simulation use).
window_gate_markers=(
    'hyprnux-store: window gate'
    'the window gate: '
    'is not mode 0600'
)
# The switch's words: on in the packaged app, off everywhere else.
pkexec_on='hyprnux-store: release pkexec is on'
pkexec_off='hyprnux-store: release pkexec is off'

# The words install-aur's refusal of `install_aur` writes (src/helper/aur/mod.rs,
# INSTALL_AUR_UNAVAILABLE).
install_aur_unavailable='install_aur is unavailable in this build'

# The helper's control string is the one variable it reads. The markers: the
# sandbox and test variables' names; ureq's and rustls' source paths; the
# test trust, the fixture and stand-in runners and the sim; the UI,
# windowing and bus crates' names, which their paths and symbols carry; the
# release pkexec turned on, its test-only refusal, `fake-pkexec`'s gate, the
# window gate, and
# pkexec's own path: the helper never starts pkexec (the app's execution
# point, compiled into the helper with the rest of process.rs, stays out of
# its bytes).
helper_markers=(
    'HYPRNUX_STORE_ROOT'
    'HYPRNUX_STORE_ELEVATE_CMD'
    'FAKE_'
    'ureq-3.'
    'rustls-0.23'
    'Trust::for_tests:'
    'HelperRoot::sandbox:'
    'no fixture for'
    'the stand-in for '
    'src/backend/sim.rs'
    'iced'
    'wgpu'
    'winit'
    'zbus'
    "${window_gate_markers[@]}"
    "$pkexec_on"
    'a test never starts the real pkexec'
    'password.gate'
    '/usr/bin/pkexec'
)

# Flatpak is the person's, never root's: the helper starts no Flatpak. The
# app's Flatpak code (`Program::Flatpak`'s path, `flatpak_argv`'s runs) is
# compiled with `net` only, and the Flathub file's crate is the app's alone,
# so the packaged root helpers, built without `net`, hold none of these
# words. The helper of the default build (`net`) compiles the Flatpak argvs
# in as unused code, so it is not held to them.
helper_flatpak_markers=(
    '/usr/bin/flatpak'
    'flathub.flatpakrepo'
    'dl.flathub.org'
    'remote-add'
)

# check_helper_binary <helper> <path> <build> [<source>]: one root program,
# <build> naming the build in the messages; <source> says where it came from
# when that is not <path> (a packaged one is read from a private copy).
check_helper_binary() {
    local helper=$1 path=$2 build=$3 source=${4:-$2} marker
    if [[ ! -f "$path" ]] || ! grep -aqF -e 'PKEXEC_UID' "$path"; then
        echo "check-release-no-sim: FAIL: no $helper ($build) at $source, or the search is broken" >&2
        exit 1
    fi
    if [[ $helper == hyprnux-store-helper-install-aur ]] && ! grep -aqF -e "$install_aur_unavailable" "$path"; then
        echo "check-release-no-sim: FAIL: the root helper $helper ($build) lacks '$install_aur_unavailable': it does not refuse install_aur" >&2
        exit 1
    fi
    for marker in "${helper_markers[@]}"; do
        if grep -aqF -e "$marker" "$path"; then
            echo "check-release-no-sim: FAIL: the root helper $helper ($build) contains '$marker'" >&2
            exit 1
        fi
    done
    # Only the builds without `net` (the packaged helpers, and their
    # `without net` build) hold no Flatpak word.
    if [[ $build != 'with net' ]]; then
        for marker in "${helper_flatpak_markers[@]}"; do
            if grep -aqF -e "$marker" "$path"; then
                echo "check-release-no-sim: FAIL: the root helper $helper ($build) contains '$marker': Flatpak code reached the root helper" >&2
                exit 1
            fi
        done
    fi
}

check_helpers() {
    local build=$1 helper
    for helper in "${helpers[@]}"; do
        check_helper_binary "$helper" "$release/$helper" "$build"
    done
}

# The sim's program path (SIM_PROGRAM) and its source path, which panic
# locations of any sim code would carry; the fixture runner's refusal of a
# call it has no answer for, the stand-in runner's refusals, and the
# network fixture's (and its source path); the string every binary that builds
# `Trust::for_tests` contains (the policy crate's README names it), and
# the one every build with the helper's sandbox root contains; the
# debug-only flag's own name; the test bus daemon's program path and the
# name of its socket, which the fake server's tests share; the helper's
# sandbox and test variables (`FAKE_` is not one here: a dependency of the
# app holds it), `fake-pkexec`'s own, and the words of the app's test
# stand-in for pkexec (`Elevation::Helper`); the window gate (its words, its
# refusal and its FIFO wait), the release switch of pkexec turned off, the
# test-only refusal of pkexec and `fake-pkexec`'s gate; the simulation's flag,
# its source path, its hold FIFO's name and the words its startup log begins
# with.
app_markers=(
    '/nonexistent/hyprnux-store-sim'
    'src/backend/sim.rs'
    'no fixture for '
    'the stand-in for '
    'no network fixture for '
    'src/net/fixture.rs'
    'Trust::for_tests:'
    'HelperRoot::sandbox:'
    '--qa-appstream-dir'
    '--qa-editorial-dir'
    '--qa-open-review'
    '--qa-confirm-review'
    '--qa-open'
    '--qa-filters'
    '--qa-level'
    '--qa-siglevel'
    '--qa-date'
    '--qa-flathub'
    '--qa-page'
    '--variant'
    '--qa-picks'
    'HYPRNUX_STORE_QA_SCROLL_PROBE'
    'store-scroll-probe'
    '/usr/bin/dbus-daemon'
    'hyprnux-store-test-bus'
    'HYPRNUX_STORE_ROOT'
    'HYPRNUX_STORE_ELEVATE_CMD'
    'FAKE_PKEXEC'
    'test stand-in'
    "${window_gate_markers[@]}"
    "$pkexec_off"
    'a test never starts the real pkexec'
    'password.gate'
    '--qa-sim'
    '--qa-queue'
    'src/runners/sim_script.rs'
    'qa-sim-step'
    'hyprnux-store: simulation'
)

helper_markers+=("$crate_dir")
app_markers+=("$crate_dir")

# The Settings provider is not a simulation: it is a program of its own (a
# crate of its own) that Settings runs as the person, and it shares none of
# the app's code. It is held to the same refusals as the app (every marker
# above: no simulation, no fixture or stand-in runner, no test trust, no
# debug-only flag, no test bus, no window gate), and must hold a string it
# always carries, or an empty search would prove nothing.
provider_control='/proc/self/mountinfo'

# check_packaged_app <path> <source>: the app as the PKGBUILD builds it
# (--features net,pkexec): the control string, none of the markers, and the
# switch's words on. <source> names the file in the messages.
check_packaged_app() {
    local path=$1 source=$2 marker
    if [[ ! -f "$path" ]]; then
        echo "check-release-no-sim: FAIL: no release binary at $source" >&2
        exit 1
    fi

    if ! grep -aqF -e "$control" "$path"; then
        echo "check-release-no-sim: FAIL: the control string '$control' is not in $source;" \
            "the search itself is broken" >&2
        exit 1
    fi

    for marker in "${app_markers[@]}"; do
        if grep -aqF -e "$marker" "$path"; then
            echo "check-release-no-sim: FAIL: the release binary $source contains '$marker':" \
                "a dev-only seam (the sim backend, a fixture runner, the lock files' test trust, the pkexec stand-in, a debug-only QA flag, the simulation, or the test bus), the window gate, or pkexec turned off reached the packaged build" >&2
            exit 1
        fi
    done
    # The switch's own words, on: the packaged store starts the real pkexec.
    if ! grep -aqF -e "$pkexec_on" "$path"; then
        echo "check-release-no-sim: FAIL: '$pkexec_on' is not in $source:" \
            "its release pkexec is off, or the search is broken" >&2
        exit 1
    fi
}

# check_provider_binary <path> <source>: the Settings provider as packaged:
# its control string and none of the app's markers. <source> names the file
# in the messages.
check_provider_binary() {
    local path=$1 source=$2 marker
    if [[ ! -f "$path" ]] || ! grep -aqF -e "$provider_control" "$path"; then
        echo "check-release-no-sim: FAIL: the control string '$provider_control' is not in the Settings provider $source;" \
            "the search itself is broken" >&2
        exit 1
    fi
    for marker in "${app_markers[@]}"; do
        if grep -aqF -e "$marker" "$path"; then
            echo "check-release-no-sim: FAIL: the Settings provider $source contains '$marker':" \
                "a dev-only seam (a simulation, a fixture runner, a test trust, a debug-only QA flag, the test bus or the window gate) reached the packaged build" >&2
            exit 1
        fi
    done
}

# ---- Package mode: the published bytes ----

package_fail() {
    echo "check-release-no-sim: FAIL: $*" >&2
    exit 1
}

package_usage() {
    echo "usage: check-release-no-sim.sh [--package FILE... | --dir DIR]" >&2
    exit 2
}

# package_name <file>: the one `pkgname` in its .PKGINFO. Run in a
# subshell: callers add `|| exit 1`.
package_name() {
    local info name
    if ! info=$(bsdtar -xOf "$1" .PKGINFO 2>/dev/null); then
        package_fail "$1 has no readable .PKGINFO: not a readable package archive"
    fi
    name=$(awk -F' = ' '$1 == "pkgname" { n++; v = $2 } END { if (n == 1) print v }' <<<"$info")
    [[ -n "$name" ]] || package_fail "$1 does not name exactly one package in its .PKGINFO"
    printf '%s\n' "$name"
}

# package_manifest_check <original file> <sha256 of its copy> <required>:
# a MANIFEST next to the package (it must exist when <required> is 1) is
# read whole, and must hold only the lines publish_manifest writes (`commit`,
# `build`, and six tab separated fields per package: name, version, arch,
# channel, file, sha256); it must list this file name once, with this sha256.
# A line of another shape could be a per-file list this script does not
# check, so it is a failure.
package_manifest_check() {
    local file=$1 hash=$2 required=$3 base manifest line n=0 listed=""
    local -a fields
    base=$(basename -- "$file")
    manifest="$(dirname -- "$file")/MANIFEST"
    if [[ ! -e "$manifest" && ! -L "$manifest" ]]; then
        if [[ $required == 1 ]]; then
            package_fail "no MANIFEST next to $file: not a publish --build-only folder"
        fi
        return 0
    fi
    if [[ -L "$manifest" || ! -f "$manifest" ]]; then
        package_fail "$manifest is not a regular file"
    fi
    while IFS= read -r line || [[ -n "$line" ]]; do
        if [[ "$line" =~ ^(commit|build)\ [0-9A-Za-z._-]+$ ]]; then
            continue
        fi
        IFS=$'\t' read -r -a fields <<<"$line"
        if ((${#fields[@]} != 6)) || [[ ! "${fields[5]}" =~ ^[0-9a-f]{64}$ ]]; then
            package_fail "$manifest has a line this gate cannot read: '$line'"
        fi
        if [[ "${fields[4]}" == "$base" ]]; then
            n=$((n + 1))
            listed=${fields[5]}
        fi
    done <"$manifest"
    if ((n == 0)); then
        package_fail "$manifest does not list $base"
    fi
    if ((n > 1)); then
        package_fail "$manifest lists $base $n times"
    fi
    if [[ "$listed" != "$hash" ]]; then
        package_fail "$base has sha256 $hash, and $manifest says $listed"
    fi
}

# package_listing_check <package name> <package file name> <bsdtar -tvf listing>:
# every entry is root's, a file, a folder or a link, has no setuid, setgid
# or sticky bit and no write bit for group or other, is no polkit rules file,
# and is in this package's rows (with their mode and, for a link, target);
# every row but a folder's is in the archive.
package_listing_check() {
    local name=$1 base=$2 listing=$3 line type mode owner group rest path target
    local re='^([-dl])([-rwxsStT]{9}) +[0-9]+ +([^ ]+) +([^ ]+) +[0-9]+ +[A-Za-z]{3} +[0-9]{1,2} +[0-9:]{4,5} (.+)$'
    local row row_package row_kind row_path row_detail want parent tree
    local -A kind=() detail=() dirs=() seen=()
    local -a trees=()
    if grep -qE '\.rules($| -> )|rules\.d' <<<"$listing"; then
        package_fail "$base ships a polkit rules file (a *.rules file or a rules.d folder)"
    fi
    for row in "${package_files[@]}"; do
        IFS='|' read -r row_package row_kind row_path row_detail <<<"$row"
        [[ "$row_package" == "$name" ]] || continue
        if [[ $row_kind == tree ]]; then
            trees+=("$row_path")
        else
            kind[$row_path]=$row_kind
            detail[$row_path]=$row_detail
            # A folder shipped empty on purpose is a folder of the package.
            [[ $row_kind != dir ]] || dirs[$row_path]=1
        fi
        parent=$row_path
        while [[ "$parent" == */* ]]; do
            parent=${parent%/*}
            dirs[$parent]=1
        done
    done
    for path in "${package_metadata[@]}"; do
        kind[$path]=file
    done
    # A tree's own folder, and its parents, are folders too.
    for tree in "${trees[@]}"; do
        dirs[$tree]=1
    done

    while IFS= read -r line; do
        [[ -n "$line" ]] || continue
        if [[ ! "$line" =~ $re ]]; then
            package_fail "$base has an entry this gate cannot read (a device, a hard link or an odd mode?): '$line'"
        fi
        type=${BASH_REMATCH[1]} mode=${BASH_REMATCH[2]} owner=${BASH_REMATCH[3]} group=${BASH_REMATCH[4]} rest=${BASH_REMATCH[5]}
        path=$rest target=""
        if [[ $type == l ]]; then
            path=${rest%% -> *}
            target=${rest#* -> }
            [[ "$rest" == *' -> '* ]] || package_fail "$base has a link without a target: '$line'"
        fi
        path=${path#./}
        path=${path%/}
        if [[ -z "$path" || "$path" == /* || "$path" == ../* || "$path" == */../* || "$path" == */.. || "$path" == */ ]]; then
            package_fail "$base has the path '$path', which is not inside the package"
        fi
        if [[ "$owner" != root || "$group" != root ]]; then
            package_fail "$base has $path owned by $owner:$group, not root:root"
        fi
        if [[ $type != l ]]; then
            if [[ "${mode:2:1}" == [sS] || "${mode:5:1}" == [sS] ]]; then
                package_fail "$base has $path with a setuid or setgid bit ($mode)"
            fi
            if [[ "${mode:8:1}" == [tT] ]]; then
                package_fail "$base has $path with a sticky bit ($mode)"
            fi
            if [[ "${mode:4:1}" == w || "${mode:7:1}" == w ]]; then
                package_fail "$base has $path writable by group or other ($mode)"
            fi
        fi
        if [[ -n "${seen[$path]:-}" ]]; then
            package_fail "$base lists $path twice"
        fi
        seen[$path]=1

        # Inside a tree: plain files and folders only.
        want="" tree=""
        for row_path in "${trees[@]}"; do
            if [[ "$path" == "$row_path"/* ]]; then
                tree=$row_path
            fi
        done
        if [[ -n "$tree" ]]; then
            case $type in
                d) [[ "$mode" == rwxr-xr-x ]] || package_fail "$base has the folder $path with mode $mode, not rwxr-xr-x" ;;
                -) [[ "$mode" == rw-r--r-- ]] || package_fail "$base has $path with mode $mode, not rw-r--r--" ;;
                *) package_fail "$base has $path, a link in a folder of plain files" ;;
            esac
            continue
        fi
        if [[ $type == d ]]; then
            [[ -n "${dirs[$path]:-}" ]] || package_fail "$base ships the folder $path, which is not in the allowlist for $name"
            [[ "$mode" == rwxr-xr-x ]] || package_fail "$base has the folder $path with mode $mode, not rwxr-xr-x"
            continue
        fi
        want=${kind[$path]:-}
        [[ -n "$want" ]] || package_fail "$base ships $path, which is not in the allowlist for $name"
        case $want in
            app | root | provider)
                [[ $type == - && "$mode" == rwxr-xr-x ]] || package_fail "$base has $path as '$type$mode', not a plain rwxr-xr-x file" ;;
            file | policy)
                [[ $type == - && "$mode" == rw-r--r-- ]] || package_fail "$base has $path as '$type$mode', not a plain rw-r--r-- file" ;;
            link)
                [[ $type == l && "$target" == "${detail[$path]}" ]] \
                    || package_fail "$base has $path as '$type' to '$target', not a link to '${detail[$path]}'" ;;
            dir)
                package_fail "$base has $path as '$type$mode', not a folder" ;;
        esac
    done <<<"$listing"

    for path in "${!kind[@]}"; do
        [[ -n "${seen[$path]:-}" ]] || package_fail "$base does not ship $path"
    done
    for tree in "${trees[@]}"; do
        local any=0
        for path in "${!seen[@]}"; do
            [[ "$path" == "$tree"/* ]] && any=1
        done
        ((any)) || package_fail "$base does not ship anything under $tree"
    done
}

# package_xpath <file> <expression>: the value of an XPath expression, or a
# failure when the file does not answer.
package_xpath() {
    local out
    out=$(xmllint --nonet --nocatalogs --xpath "$2" "$1" 2>/dev/null) || return 1
    printf '%s' "$out"
}

# package_policy_check <file> <package file name>: one polkit policy, held to
# the table: its actions are among the `root` rows' actions, each with its
# program's path and nothing else; counted in package_actions_seen.
package_policy_check() {
    local file=$1 base=$2 n i k id value expected grant p
    command -v xmllint >/dev/null || package_fail "no xmllint (libxml2) to read the policy with"
    if (($(stat -c %s -- "$file") > 65536)); then
        package_fail "the policy in $base is larger than 64 KiB"
    fi
    if grep -aqF -e '<!ENTITY' "$file"; then
        package_fail "the policy in $base declares an entity"
    fi
    xmllint --noout --nonet --nocatalogs "$file" 2>/dev/null \
        || package_fail "the policy in $base is not well-formed XML"
    p=/policyconfig
    [[ "$(package_xpath "$file" 'name(/*)')" == policyconfig ]] \
        || package_fail "the policy in $base is not a policyconfig"
    [[ "$(package_xpath "$file" "count($p/*[not(self::vendor or self::vendor_url or self::action)])")" == 0 ]] \
        || package_fail "the policy in $base holds an element other than vendor, vendor_url and action"
    n=$(package_xpath "$file" "count($p/action)") || package_fail "the policy in $base cannot be read"
    [[ "$(package_xpath "$file" 'count(//action)')" == "$n" ]] \
        || package_fail "the policy in $base nests an action"
    # A `_keep` is an authorization that outlives the prompt: the file may
    # hold as many as the table has, and each is checked below on its action.
    k=$({ grep -aoF -e '_keep' "$file" || true; } | wc -l)
    if ((k != grants_kept)); then
        package_fail "the policy in $base holds '_keep' $k times, the table allows $grants_kept: an authorization that outlives the prompt"
    fi
    for ((i = 1; i <= n; i++)); do
        p="/policyconfig/action[$i]"
        id=$(package_xpath "$file" "string($p/@id)") || package_fail "the policy in $base cannot be read"
        expected=${action_path[$id]:-}
        [[ -n "$expected" ]] || package_fail "the policy in $base holds the action '$id', which no root program of this gate has"
        if [[ -n "${package_actions_seen[$id]:-}" ]]; then
            package_fail "the action '$id' is in the policy more than once"
        fi
        package_actions_seen[$id]=1
        [[ "$(package_xpath "$file" "count($p/*[not(self::description or self::message or self::icon_name or self::defaults or self::annotate)])")" == 0 ]] \
            || package_fail "the action '$id' holds an element this gate does not know"
        [[ "$(package_xpath "$file" "count($p/defaults) + count($p/defaults/*)")" == 4 ]] \
            || package_fail "the action '$id' must have one defaults with allow_any, allow_inactive and allow_active"
        grant=${action_grant[$id]:-}
        [[ -n "$grant" ]] || package_fail "the action '$id' has no row in the action_grants table"
        for value in allow_any:no allow_inactive:no "allow_active:$grant"; do
            [[ "$(package_xpath "$file" "count($p/defaults/${value%%:*})")" == 1 \
                && "$(package_xpath "$file" "string($p/defaults/${value%%:*})")" == "${value#*:}" ]] \
                || package_fail "the action '$id' has ${value%%:*} other than '${value#*:}'"
        done
        [[ "$(package_xpath "$file" "count($p/annotate)")" == 1 \
            && "$(package_xpath "$file" "count($p/annotate[@key='org.freedesktop.policykit.exec.path'])")" == 1 ]] \
            || package_fail "the action '$id' must have exactly one annotation, org.freedesktop.policykit.exec.path"
        value=$(package_xpath "$file" "string($p/annotate)") || package_fail "the policy in $base cannot be read"
        [[ "$value" == "$expected" ]] \
            || package_fail "the action '$id' runs '$value', not $expected"
        [[ -n "${package_programs[$value]:-}" ]] \
            || package_fail "the action '$id' runs $value, which no package given ships"
    done
}

# check_package <file> <required MANIFEST: 0|1>: one package, from a private
# copy; sets package_seen[<name>] to its file name.
check_package() {
    local file=$1 required=$2 base copy name hash member dest listing
    local row row_package row_kind row_path row_detail
    base=$(basename -- "$file")
    if [[ -L "$file" || ! -f "$file" || ! -r "$file" ]]; then
        package_fail "$file is not a readable regular file"
    fi
    copy="$package_work/$base"
    cp -- "$file" "$copy" || package_fail "cannot copy $file"
    hash=$(sha256sum -- "$copy" | cut -d' ' -f1)
    echo "check-release-no-sim: package $base sha256 $hash"
    package_manifest_check "$file" "$hash" "$required"

    name=$(package_name "$copy") || exit 1
    if [[ " ${package_names[*]} " != *" $name "* ]]; then
        package_fail "$base is the package '$name', which this gate does not know"
    fi
    if [[ -n "${package_seen[$name]:-}" ]]; then
        package_fail "two packages named '$name': ${package_seen[$name]} and $base"
    fi
    package_seen[$name]=$base

    if ! listing=$(LC_ALL=C bsdtar -tvf "$copy" 2>/dev/null); then
        package_fail "cannot list $base: not a readable package archive"
    fi
    package_listing_check "$name" "$base" "$listing"

    dest="$package_work/extract-$name"
    mkdir -p -- "$dest"
    for row in "${package_files[@]}"; do
        IFS='|' read -r row_package row_kind row_path row_detail <<<"$row"
        [[ "$row_package" == "$name" ]] || continue
        case $row_kind in app | root | policy | provider) ;; *) continue ;; esac
        member=$row_path
        if ! bsdtar -xf "$copy" -C "$dest" --no-same-owner --no-same-permissions -- "$member" 2>/dev/null \
            || [[ -L "$dest/$member" || ! -f "$dest/$member" ]]; then
            package_fail "$base has no regular file $member"
        fi
        case $row_kind in
            app) check_packaged_app "$dest/$member" "$member in $base" ;;
            provider) check_provider_binary "$dest/$member" "$member in $base" ;;
            root)
                check_helper_binary "${member##*/}" "$dest/$member" packaged "$member in $base"
                package_programs["/$member"]=1
                ;;
            policy) package_policies+=("$dest/$member|$base") ;;
        esac
    done
}

# package_mode <required MANIFEST: 0|1> <file>...
package_mode() {
    local required=$1 file name action policy
    shift
    command -v bsdtar >/dev/null || package_fail "no bsdtar to read the packages with"
    package_work=$(mktemp -d "${TMPDIR:-/tmp}/check-release-no-sim.XXXXXX") \
        || package_fail "cannot make a private folder under ${TMPDIR:-/tmp}"
    trap 'rm -rf -- "$package_work"' EXIT
    declare -gA package_seen=() package_programs=() package_actions_seen=()
    declare -ga package_policies=()
    for file in "$@"; do
        check_package "$file" "$required"
    done
    for name in "${package_names[@]}"; do
        [[ -n "${package_seen[$name]:-}" ]] || package_fail "no $name package given"
    done
    # The programs and the policy may be in different packages: the policy is
    # read once every program is known.
    for policy in "${package_policies[@]}"; do
        package_policy_check "${policy%%|*}" "${policy#*|}"
    done
    for action in "${!action_path[@]}"; do
        [[ -n "${package_actions_seen[$action]:-}" ]] || package_fail "no polkit policy gives the action '$action'"
    done
    local kept=() asked=()
    for action in "${!action_grant[@]}"; do
        [[ -n "${action_path[$action]:-}" ]] || package_fail "the action_grants table has a row for '$action', which no root program of this gate has"
        if [[ ${action_grant[$action]} == *_keep ]]; then kept+=("$action=${action_grant[$action]}"); else asked+=("$action=${action_grant[$action]}"); fi
    done
    echo "check-release-no-sim: ok: the published ${package_names[*]} (above): only the allowlisted files, no setuid, rules file or install script; polkit actions bound to their programs; allow_active kept for the session: ${kept[*]:-none}; asked every time: ${asked[*]:-none}"
    echo "check-release-no-sim: ok: no sim, fixture, test-trust or debug-only flag marker in the app; release pkexec on, no window gate"
    echo "check-release-no-sim: ok: no sim, fixture, test-trust or debug-only flag marker in the Settings provider"
    echo "check-release-no-sim: ok: no network, UI, bus or windowing code, test seam or test variable in ${helpers[*]}, as packaged"
}

# package_dir_mode <folder>: the packages of a build-only folder.
package_dir_mode() {
    local dir=$1 name
    local -a found=() files=()
    if [[ -L "$dir" || ! -d "$dir" ]]; then
        package_fail "$dir is not a folder"
    fi
    for name in "${package_names[@]}"; do
        found=()
        mapfile -t found < <(compgen -G "$dir/$name-[0-9]*.pkg.tar.zst" || true)
        if ((${#found[@]} != 1)); then
            package_fail "$dir holds ${#found[@]} files for $name, not one"
        fi
        files+=("${found[0]}")
    done
    package_mode 1 "${files[@]}"
}

# The features cargo turns on for this crate with ARGS, as `a,b,c`
# (`default` and everything it implies, or what --features names).
resolved_features() {
    cargo tree --locked -e normal --depth 0 -f '{f}' "$@" | head -n 1
}

# 0. The packaged app is built with pkexec and never with the window gate,
# and the default features turn on neither.
check_features() {
    local default packaged
    if [[ ! -f $pkgbuild ]]; then
        echo "check-release-no-sim: FAIL: no PKGBUILD here; run from the hyprnux-store folder" >&2
        exit 1
    fi
    if grep -qF -e 'window-gate' "$pkgbuild"; then
        echo "check-release-no-sim: FAIL: the PKGBUILD names the window-gate feature," \
            "the first real run's FIFO bench" >&2
        exit 1
    fi
    if ! grep -qF -e "--features $app_features" "$pkgbuild"; then
        echo "check-release-no-sim: FAIL: the PKGBUILD does not build the app with" \
            "--features $app_features: the packaged store would not start pkexec" >&2
        exit 1
    fi
    default=$(resolved_features)
    if [[ ,$default, == *,window-gate,* || ,$default, == *,pkexec,* ]]; then
        echo "check-release-no-sim: FAIL: the default features turn on '$default'," \
            "pkexec or the window gate among them" >&2
        exit 1
    fi
    packaged=$(resolved_features --no-default-features --features "$app_features")
    if [[ ,$packaged, == *,window-gate,* || ,$packaged, != *,pkexec,* ]]; then
        echo "check-release-no-sim: FAIL: the packaged features resolve to '$packaged':" \
            "pkexec must be on and window-gate off" >&2
        exit 1
    fi
}

case ${1:-} in
    '') ;;
    --package)
        shift
        (($# > 0)) || package_usage
        for arg in "$@"; do [[ "$arg" != -* ]] || package_usage; done
        package_mode 0 "$@"
        exit 0
        ;;
    --dir)
        (($# == 2)) && [[ "$2" != -* ]] || package_usage
        package_dir_mode "$2"
        exit 0
        ;;
    *) package_usage ;;
esac


check_features

# 1. Without `net`: the graph first, then the binary.
network_crates='^(ureq|ureq-proto|rustls|rustls-webpki|rustls-platform-verifier|rustls-native-certs|ring|httpdate) '
if cargo tree --locked --no-default-features -e normal --prefix none | grep -Eq "$network_crates"; then
    echo "check-release-no-sim: FAIL: the build without the net feature depends on an HTTP or TLS crate:" >&2
    cargo tree --locked --no-default-features -e normal --prefix none | grep -E "$network_crates" | sort -u >&2
    exit 1
fi
cargo build --release --locked --no-default-features
if [[ ! -f "$binary" ]] || ! grep -aqF -e "$control" "$binary"; then
    echo "check-release-no-sim: FAIL: no release binary without net at $binary, or the search is broken" >&2
    exit 1
fi
# ureq's and rustls' source paths, which their panic locations carry, and the
# store's own User-Agent. (Not `src/net/`: std's own paths hold it.)
for marker in 'ureq-3.' 'rustls-0.23'; do
    if grep -aqF -e "$marker" "$binary"; then
        echo "check-release-no-sim: FAIL: the release binary without net contains '$marker'" >&2
        exit 1
    fi
done
if grep -aqE 'hyprnux-store/[0-9]' "$binary"; then
    echo "check-release-no-sim: FAIL: the release binary without net holds the store's User-Agent" >&2
    exit 1
fi
check_helpers 'without net'

# 2. The default features: every binary. The helpers are checked with net;
# the app neither starts pkexec nor holds the window gate.
cargo build --release --locked
check_helpers 'with net'
if [[ ! -f "$binary" ]] || ! grep -aqF -e "$pkexec_off" "$binary"; then
    echo "check-release-no-sim: FAIL: the default build's app at $binary does not say" \
        "'$pkexec_off': pkexec is a default feature, or the search is broken" >&2
    exit 1
fi
for marker in "$pkexec_on" "${window_gate_markers[@]}"; do
    if grep -aqF -e "$marker" "$binary"; then
        echo "check-release-no-sim: FAIL: the default build's app $binary contains '$marker'" >&2
        exit 1
    fi
done

# 3. The packaged app, built as the PKGBUILD builds it (its build() reuses
# these bytes).
cargo build --release --locked --no-default-features --features "$app_features" \
    --bin hyprnux-store
check_packaged_app "$binary" "$binary"

echo "check-release-no-sim: ok: no HTTP or TLS code without net; no sim, fixture, test-trust or debug-only flag marker in $binary"
echo "check-release-no-sim: ok: the PKGBUILD builds $binary with --features $app_features: release pkexec on, no window gate; the default features turn on neither"
echo "check-release-no-sim: ok: no network, UI, bus or windowing code, test seam or test variable in ${helpers[*]}, with or without net"
