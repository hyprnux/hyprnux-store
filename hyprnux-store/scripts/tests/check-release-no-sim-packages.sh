#!/usr/bin/env bash
# Tests of `check-release-no-sim.sh --package` and `--dir`, on fake packages
# built with bsdtar from tiny stub files (no cargo, no makepkg, nothing is
# built or installed), and the table-against-PKGBUILD check.
#
#   hyprnux-store/scripts/tests/check-release-no-sim-packages.sh
#
# The PKGBUILD it reads is in the hyprnux-packages repository, not in this
# one: run anywhere else, the script says so and stops.
#
# CHECK_SCRIPT (the script under test) and TABLE_SCRIPT (the script whose
# allowlist builds the fake packages) default to the script next to this
# folder. Temp files go under $TMPDIR (mktemp), removed on exit.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT="${CHECK_SCRIPT:-$HERE/../check-release-no-sim.sh}"
TABLE_SCRIPT="${TABLE_SCRIPT:-$HERE/../check-release-no-sim.sh}"
PKGBUILD_FILE="${PKGBUILD_FILE:-$HERE/../../PKGBUILD}"

if [[ ! -f "$PKGBUILD_FILE" ]]; then
    echo "skipped: hyprnux-store/PKGBUILD is only in the hyprnux-packages repository" >&2
    exit 0
fi

command -v bsdtar >/dev/null || { echo "bsdtar is needed" >&2; exit 2; }
command -v xmllint >/dev/null || { echo "xmllint (libxml2) is needed" >&2; exit 2; }

WORK=$(mktemp -d "${TMPDIR:-/tmp}/check-release-no-sim-test.XXXXXX")
trap 'chmod -R u+rwX "$WORK" 2>/dev/null || true; rm -rf -- "$WORK"' EXIT
mkdir -p "$WORK/bin" "$WORK/cwd" "$WORK/tmp"
# A cargo that records it was called: package mode never builds.
printf '#!/bin/sh\necho called >> "%s/cargo-called"\nexit 99\n' "$WORK" >"$WORK/bin/cargo"
chmod +x "$WORK/bin/cargo"

# The allowlist the script holds: the fake packages are made from it.
table=$(sed -n '/^# BEGIN allowlist$/,/^# END allowlist$/p' "$TABLE_SCRIPT")
[[ -n "$table" ]] || { echo "no allowlist in $TABLE_SCRIPT" >&2; table="package_files=()"; }
eval "$table"
declare -A action_grant=()
for row in "${action_grants[@]}"; do
    IFS='|' read -r a g <<<"$row"
    action_grant[$a]=$g
done
package_names=()
for row in "${package_files[@]}"; do
    IFS='|' read -r p _ _ _ <<<"$row"
    [[ " ${package_names[*]:-} " == *" $p "* ]] || package_names+=("$p")
done

APP=hyprnux-store
HELPER=hyprnux-store-helper
LIB=usr/lib/hyprnux-store
POLICY=usr/share/polkit-1/actions/org.hyprnux.store.policy
PROVIDER=usr/lib/hyprnux-store-settings/settings-provider
EMPTY_DIR=usr/share/hyprnux/store/activation.d

short() {
    case $1 in
        "$APP") echo app ;;
        "$HELPER") echo helper ;;
        *) echo "$1" ;;
    esac
}

# ---- The clean stage ----

gen_policy() {
    local row p k path detail
    cat <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE policyconfig PUBLIC "-//freedesktop//DTD polkit Policy Configuration 1.0//EN"
 "http://www.freedesktop.org/software/polkit/policyconfig-1.dtd">
<policyconfig>
  <vendor>Hyprnux</vendor>
  <vendor_url>https://hyprnux.org</vendor_url>
XML
    for row in "${package_files[@]}"; do
        IFS='|' read -r p k path detail <<<"$row"
        [[ $k == root && $detail != - ]] || continue
        cat <<XML

  <action id="$detail">
    <description>Do $detail</description>
    <message>Needs your password</message>
    <icon_name>system-software-install</icon_name>
    <defaults>
      <allow_any>no</allow_any>
      <allow_inactive>no</allow_inactive>
      <allow_active>${action_grant[$detail]}</allow_active>
    </defaults>
    <annotate key="org.freedesktop.policykit.exec.path">/$path</annotate>
  </action>
XML
    done
    echo '</policyconfig>'
}

make_stage() { # <dir>: one folder per package, as makepkg's $pkgdir plus metadata
    local dir=$1 row p k path detail s
    for p in "${package_names[@]}"; do
        s="$dir/$(short "$p")"
        mkdir -p "$s"
        printf 'pkgname = %s\npkgver = 0.1.0-1\narch = x86_64\n' "$p" >"$s/.PKGINFO"
        echo "buildinfo" >"$s/.BUILDINFO"
        echo "mtree" >"$s/.MTREE"
        chmod 644 "$s/.PKGINFO" "$s/.BUILDINFO" "$s/.MTREE"
    done
    for row in "${package_files[@]}"; do
        IFS='|' read -r p k path detail <<<"$row"
        s="$dir/$(short "$p")"
        mkdir -p "$s/$(dirname "$path")"
        case $k in
            app) printf -- '--check-locales\nhyprnux-store: release pkexec is on\n' >"$s/$path"; chmod 755 "$s/$path" ;;
            root)
                printf 'PKEXEC_UID\n' >"$s/$path"
                [[ $path != */hyprnux-store-helper-install-aur ]] || printf 'install_aur is unavailable in this build\n' >>"$s/$path"
                chmod 755 "$s/$path"
                ;;
            provider) printf '/proc/self/mountinfo\n' >"$s/$path"; chmod 755 "$s/$path" ;;
            dir) mkdir -p "$s/$path" ;;
            policy) gen_policy >"$s/$path"; chmod 644 "$s/$path" ;;
            file) echo "data" >"$s/$path"; chmod 644 "$s/$path" ;;
            link) ln -s "$detail" "$s/$path" ;;
            tree)
                mkdir -p "$s/$path/sub"
                echo '{}' >"$s/$path/a.json"
                echo '{}' >"$s/$path/sub/b.json"
                chmod 644 "$s/$path/a.json" "$s/$path/sub/b.json"
                ;;
        esac
    done
    # Folders as makepkg makes them.
    find "$dir" -type d -exec chmod 755 {} +
}

pack() { # <stage dir> <out dir>: the packages and a MANIFEST
    local stage=$1 out=$2 p s file hash
    local uid=${PACK_UID:-0} uname=${PACK_UNAME:-root}
    local -a members
    mkdir -p "$out"
    {
        printf 'commit 0123456789abcdef\nbuild 7\n'
        for p in "${package_names[@]}"; do
            s="$stage/$(short "$p")"
            [[ -d "$s" ]] || continue
            mapfile -t members < <(cd "$s" && find . -mindepth 1 -maxdepth 1 -printf '%P\n' | LC_ALL=C sort)
            file="$p-0.1.0-1-x86_64.pkg.tar.zst"
            bsdtar --zstd -cf "$out/$file" -C "$s" --uid "$uid" --gid 0 --uname "$uname" --gname root "${members[@]}"
            hash=$(sha256sum "$out/$file" | cut -d' ' -f1)
            printf '%s\t0.1.0-1\tx86_64\tcore\t%s\t%s\n' "$p" "$file" "$hash"
        done
    } >"$out/MANIFEST"
}

make_stage "$WORK/clean"

# ---- Running ----

fresh() { # sets T: a copy of the clean stage, its packages not yet packed
    T=$(mktemp -d "$WORK/t.XXXXXX")
    cp -a "$WORK/clean" "$T/stage"
    S=$T/stage
}

run_check() { # args...: sets RC, OUT, ERR
    rm -f "$WORK/cargo-called"
    RC=0
    (cd "$WORK/cwd" && TMPDIR="$WORK/tmp" PATH="$WORK/bin:$PATH" "$SCRIPT" "$@") >"$WORK/out" 2>"$WORK/err" || RC=$?
    OUT=$(<"$WORK/out")
    ERR=$(<"$WORK/err")
}

pass=0
failures=0
note_fail() {
    failures=$((failures + 1))
    echo "FAIL  $1: $2"
    [[ -z "${ERR:-}" ]] || echo "      stderr: ${ERR:0:300}"
}

verdict() { # <name> <expected rc> <substring of stderr/stdout> <args...>
    local name=$1 want=$2 needle=$3
    shift 3
    run_check "$@"
    if [[ $RC != "$want" ]]; then note_fail "$name" "exit $RC, wanted $want"; return; fi
    if [[ -e "$WORK/cargo-called" ]]; then note_fail "$name" "cargo was called"; return; fi
    if [[ $want == 1 && "$ERR" != *"check-release-no-sim: FAIL: "* ]]; then note_fail "$name" "no FAIL line from the gate"; return; fi
    if [[ -n "$needle" && "$ERR$OUT" != *"$needle"* ]]; then note_fail "$name" "no '$needle' in the output"; return; fi
    if compgen -G "$WORK/tmp/check-release-no-sim.*" >/dev/null; then note_fail "$name" "the private folder was left behind"; return; fi
    if [[ $want == 0 && -n "$ERR" ]]; then note_fail "$name" "wrote to stderr"; return; fi
    pass=$((pass + 1))
    echo "ok    $name"
}

# <name> <needle> <mutation of $S, run in a subshell with cwd $S>: must fail.
refuse() {
    local name=$1 needle=$2 mutation=$3
    fresh
    (cd "$S" && eval "$mutation")
    pack "$S" "$T/pkgs"
    verdict "$name" 1 "$needle" --package "$T"/pkgs/*.pkg.tar.zst
}

# ---- Tests ----

echo "== clean sets"
fresh
pack "$S" "$T/pkgs"
before=$(ls -la --time-style=+ "$T/pkgs")
verdict "clean set by --package passes" 0 "ok: the published" --package "$T"/pkgs/*.pkg.tar.zst
for f in "$T"/pkgs/*.pkg.tar.zst; do
    h=$(sha256sum "$f" | cut -d' ' -f1)
    [[ "$OUT" == *"$(basename "$f") sha256 $h"* ]] && { pass=$((pass + 1)); echo "ok    sha256 of $(basename "$f") printed"; } \
        || note_fail "sha256 of $(basename "$f") printed" "not in the output"
done
[[ $RC == 0 && "$(ls -la --time-style=+ "$T/pkgs")" == "$before" ]] && { pass=$((pass + 1)); echo "ok    nothing written next to the packages"; } \
    || note_fail "nothing written next to the packages" "the folder changed"
verdict "clean set by --dir passes (other packages and .sig files ignored)" 0 "ok: the published" --dir "$T/pkgs"
fresh
pack "$S" "$T/pkgs"
printf 'junk' >"$T/pkgs/hyprnux-store-editorial-1.0-1-any.pkg.tar.zst"
printf 'junk' >"$T/pkgs/hyprnux-store-0.1.0-1-x86_64.pkg.tar.zst.sig"
verdict "--dir ignores other packages and signatures" 0 "ok: the published" --dir "$T/pkgs"
verdict "no argument takes the rebuild path (no PKGBUILD here)" 1 "no PKGBUILD here"
verdict "an unknown flag is refused, not rebuilt" 2 "usage:" --bogus
verdict "--package without a file is refused" 2 "usage:" --package
verdict "--package with a flag is refused" 2 "usage:" --package --dir
verdict "--dir with two folders is refused" 2 "usage:" --dir "$T/pkgs" "$T/pkgs"

# The policy file the package installs, in place of the generated one.
fresh
cp "$HERE/../../data/polkit/org.hyprnux.store.policy" "$S/helper/$POLICY"
pack "$S" "$T/pkgs"
verdict "the shipped polkit policy passes" 0 "ok: the published" --package "$T"/pkgs/*.pkg.tar.zst

echo "== MANIFEST"
fresh
pack "$S" "$T/pkgs"
rm "$T/pkgs/MANIFEST"
verdict "--dir without a MANIFEST fails" 1 "no MANIFEST next to" --dir "$T/pkgs"
verdict "--package without a MANIFEST passes" 0 "ok: the published" --package "$T"/pkgs/*.pkg.tar.zst
fresh
pack "$S" "$T/pkgs"
sed -i "s/\t[0-9a-f]\{64\}\$/\t$(printf '0%.0s' {1..64})/" "$T/pkgs/MANIFEST"
verdict "a sha256 that is not the MANIFEST's fails (--package)" 1 "and $T/pkgs/MANIFEST says" --package "$T"/pkgs/*.pkg.tar.zst
verdict "a sha256 that is not the MANIFEST's fails (--dir)" 1 "says" --dir "$T/pkgs"
fresh
pack "$S" "$T/pkgs"
sed -i "/^$HELPER\t/d" "$T/pkgs/MANIFEST"
verdict "a package the MANIFEST does not list fails" 1 "does not list $HELPER-" --package "$T"/pkgs/*.pkg.tar.zst
fresh
pack "$S" "$T/pkgs"
printf '%s\n' "$(grep "^$APP"$'\t' "$T/pkgs/MANIFEST")" >>"$T/pkgs/MANIFEST"
verdict "a package listed twice fails" 1 "times" --package "$T"/pkgs/*.pkg.tar.zst
fresh
pack "$S" "$T/pkgs"
printf 'usr/bin/x\t%s\n' "$(printf 'a%.0s' {1..64})" >>"$T/pkgs/MANIFEST"
verdict "a MANIFEST line this gate cannot read fails" 1 "cannot read" --package "$T"/pkgs/*.pkg.tar.zst
fresh
pack "$S" "$T/pkgs"
printf 'x' >>"$T/pkgs/$APP-0.1.0-1-x86_64.pkg.tar.zst"
verdict "a package changed after the MANIFEST fails" 1 "says" --package "$T"/pkgs/*.pkg.tar.zst

echo "== packages, names, archives"
fresh
pack "$S" "$T/pkgs"
verdict "a missing package fails" 1 "no $HELPER package given" --package "$T/pkgs/$APP-0.1.0-1-x86_64.pkg.tar.zst"
verdict "a missing file fails" 1 "not a readable regular file" --package "$T/pkgs/none.pkg.tar.zst" "$T"/pkgs/*.pkg.tar.zst
verdict "a package given twice fails" 1 "two packages named" --package "$T"/pkgs/*.pkg.tar.zst "$T/pkgs/$APP-0.1.0-1-x86_64.pkg.tar.zst"
ln -s "$T/pkgs/$APP-0.1.0-1-x86_64.pkg.tar.zst" "$T/pkgs/link.pkg.tar.zst"
verdict "a symbolic link as a package fails" 1 "not a readable regular file" --package "$T/pkgs/link.pkg.tar.zst"
fresh
pack "$S" "$T/pkgs"
printf 'this is not an archive' >"$T/pkgs/$APP-0.1.0-1-x86_64.pkg.tar.zst"
rm "$T/pkgs/MANIFEST"
verdict "an unreadable archive fails" 1 "not a readable package archive" --package "$T"/pkgs/*.pkg.tar.zst
fresh
sed -i 's/^pkgname = .*/pkgname = hyprnux-store-editorial/' "$S/app/.PKGINFO"
pack "$S" "$T/pkgs"
verdict "an unknown package name fails" 1 "does not know" --package "$T"/pkgs/*.pkg.tar.zst
fresh
printf 'pkgname = a\npkgname = b\n' >"$S/app/.PKGINFO"
pack "$S" "$T/pkgs"
verdict "two package names in one .PKGINFO fail" 1 "exactly one package" --package "$T"/pkgs/*.pkg.tar.zst
fresh
rm "$S/app/.PKGINFO"
pack "$S" "$T/pkgs"
verdict "a package without .PKGINFO fails" 1 "no readable .PKGINFO" --package "$T"/pkgs/*.pkg.tar.zst
fresh
pack "$S" "$T/pkgs"
rm "$T/pkgs/$HELPER-0.1.0-1-x86_64.pkg.tar.zst" "$T/pkgs/MANIFEST"
verdict "--dir with a package missing fails" 1 "holds 0 files for $HELPER" --dir "$T/pkgs"

echo "== binaries"
refuse "no app binary fails" "does not ship usr/bin/hyprnux-store" 'rm app/usr/bin/hyprnux-store'
refuse "no helper program fails" "does not ship $LIB/hyprnux-store-commit" "rm helper/$LIB/hyprnux-store-commit"
refuse "no install-aur program fails" "does not ship $LIB/hyprnux-store-helper-install-aur" "rm helper/$LIB/hyprnux-store-helper-install-aur"
refuse "an install-aur that does not refuse install_aur fails" "lacks 'install_aur is unavailable in this build'" \
    "printf 'PKEXEC_UID\n' > helper/$LIB/hyprnux-store-helper-install-aur"
refuse "no policy fails" "does not ship $POLICY" "rm helper/$POLICY"
refuse "no Settings provider fails" "does not ship $PROVIDER" "rm app/$PROVIDER"
refuse "a Settings provider without its control string fails" "control string '/proc/self/mountinfo' is not in the Settings provider" \
    "printf 'nothing\n' > app/$PROVIDER"
refuse "app without the pkexec-on words fails" "is not in" 'printf -- "--check-locales\n" > app/usr/bin/hyprnux-store'
refuse "app with pkexec turned off fails" "contains 'hyprnux-store: release pkexec is off'" 'echo "hyprnux-store: release pkexec is off" >> app/usr/bin/hyprnux-store'
refuse "app without the control string fails" "control string" 'printf "hyprnux-store: release pkexec is on\n" > app/usr/bin/hyprnux-store'
for marker in '--qa-sim' 'src/backend/sim.rs' 'Trust::for_tests:' 'HYPRNUX_STORE_ROOT' 'FAKE_PKEXEC' 'hyprnux-store: window gate' '--qa-open' '--variant' '--qa-page'; do
    refuse "app holding '$marker' fails" "contains '$marker'" "echo '$marker' >> app/usr/bin/hyprnux-store"
done
# The provider is no simulation, and every sim marker is still refused in it.
for marker in '--qa-sim' 'src/backend/sim.rs' 'no fixture for ' 'Trust::for_tests:' 'HYPRNUX_STORE_ROOT' 'FAKE_PKEXEC' 'hyprnux-store: window gate' '--qa-open' '--variant' '--qa-page' 'hyprnux-store: simulation'; do
    refuse "the Settings provider holding '$marker' fails" "the Settings provider $PROVIDER in $APP-0.1.0-1-x86_64.pkg.tar.zst contains '$marker'" \
        "echo '$marker' >> app/$PROVIDER"
done
for row in "${package_files[@]}"; do
    IFS='|' read -r p k path detail <<<"$row"
    [[ $k == root ]] || continue
    for marker in iced zbus 'ureq-3.' 'hyprnux-store: release pkexec is on' '/usr/bin/pkexec' 'hyprnux-store: window gate' 'HYPRNUX_STORE_ELEVATE_CMD'; do
        refuse "${path##*/} holding '$marker' fails" "root helper ${path##*/} (packaged) contains '$marker'" \
            "echo '$marker' >> $(short "$p")/$path"
    done
    refuse "${path##*/} without PKEXEC_UID fails" "no ${path##*/} (packaged)" "echo nothing > $(short "$p")/$path"
done

echo "== polkit policy"
# Mutations of the helper's policy, run by refuse in the stage's folder.
pol() { sed -i "$1" "$S/helper/$POLICY"; }
# pol_active <action> <value>: the allow_active of that action alone.
pol_active() { pol "/<action id=\"$1\">/,/<\/action>/s#<allow_active>[^<]*</allow_active>#<allow_active>$2</allow_active>#"; }
UPDATE=org.hyprnux.store.update
# The second action (install), gone: update, the first, is the one with a _keep.
pol_drop_action() { awk '/<action /{n++; skip=(n==2)} !skip{print} /<\/action>/{if(skip){skip=0;done=1}}' "$S/helper/$POLICY" >"$S/p.new" && mv "$S/p.new" "$S/helper/$POLICY"; }
# The second action (install), twice: update, the first, is the one with a _keep.
pol_dup_action() { awk '/<action /{n++; if(n==2)grab=1} grab{blk=blk $0 "\n"} /<\/action>/{if(grab){grab=0;done=1}} /<\/policyconfig>/{printf "%s", blk} {print}' "$S/helper/$POLICY" >"$S/p.new" && mv "$S/p.new" "$S/helper/$POLICY"; }
pol_add_action() {
    sed -i '/<\/policyconfig>/d' "$S/helper/$POLICY"
    cat >>"$S/helper/$POLICY" <<'XML'
  <action id="org.hyprnux.store.evil">
    <defaults><allow_any>no</allow_any><allow_inactive>no</allow_inactive><allow_active>auth_admin</allow_active></defaults>
    <annotate key="org.freedesktop.policykit.exec.path">/bin/sh</annotate>
  </action>
</policyconfig>
XML
}
refuse "allow_any yes fails" "allow_any other than 'no'" "pol '0,/<allow_any>no/s//<allow_any>yes/'"
refuse "allow_any auth_admin fails" "allow_any other than 'no'" "pol '0,/<allow_any>no/s//<allow_any>auth_admin/'"
refuse "allow_inactive yes fails" "allow_inactive other than 'no'" "pol '0,/<allow_inactive>no/s//<allow_inactive>yes/'"
# allow_active: update's and install-aur's are auth_admin_keep, every other
# action's auth_admin.
INSTALL_AUR=org.hyprnux.store.install-aur
for action in org.hyprnux.store.{install,remove}; do
    refuse "a _keep on ${action#org.hyprnux.store.} fails" "holds '_keep' 3 times, the table allows 2" "pol_active $action auth_admin_keep"
    refuse "allow_active yes on ${action#org.hyprnux.store.} fails" "allow_active other than 'auth_admin'" "pol_active $action yes"
    refuse "allow_active auth_self on ${action#org.hyprnux.store.} fails" "allow_active other than 'auth_admin'" "pol_active $action auth_self"
    # A keep moved from update to this action: one _keep, on the wrong action.
    refuse "the keep moved from update to ${action#org.hyprnux.store.} fails" "the action '$UPDATE' has allow_active other than 'auth_admin_keep'" \
        "pol_active $UPDATE auth_admin && pol_active $action auth_admin_keep"
    # install-aur comes last in the policy: the action that took its keep is
    # the first one read wrong.
    refuse "the keep moved from install-aur to ${action#org.hyprnux.store.} fails" "the action '$action' has allow_active other than 'auth_admin'" \
        "pol_active $INSTALL_AUR auth_admin && pol_active $action auth_admin_keep"
done
for action in "$UPDATE" "$INSTALL_AUR"; do
    refuse "${action#org.hyprnux.store.} with a plain auth_admin fails" "holds '_keep' 1 times, the table allows 2" "pol_active $action auth_admin"
    refuse "${action#org.hyprnux.store.} with auth_self_keep fails" "allow_active other than 'auth_admin_keep'" "pol_active $action auth_self_keep"
    refuse "${action#org.hyprnux.store.} with auth_self fails" "holds '_keep' 1 times" "pol_active $action auth_self"
done
refuse "update with yes (and a keep elsewhere) fails" "allow_active other than 'auth_admin_keep'" "pol_active $UPDATE yes && pol_active org.hyprnux.store.install auth_admin_keep"
refuse "an action without exec.path fails" "exactly one annotation" "pol '0,/<annotate/{/<annotate/d}'"
refuse "an action with a second annotation fails" "exactly one annotation" "pol '0,/<annotate/s//<annotate key=\x22org.freedesktop.policykit.exec.allow_gui\x22>true<\/annotate><annotate/'"
refuse "an exec.path that points at an unshipped file fails" "not /$LIB/" "pol '0,/>\/usr[^<]*<\/annotate>/s//>\/usr\/lib\/hyprnux-store\/nothing<\/annotate>/'"
refuse "an exec.path that points at another shipped program fails" "not /$LIB/" "pol '0,/>\/usr[^<]*<\/annotate>/s//>\/usr\/lib\/hyprnux-store\/hyprnux-store-commit<\/annotate>/'"
refuse "an exec.path outside the packages fails" "not /$LIB/" "pol '0,/>\/usr[^<]*<\/annotate>/s//>\/bin\/sh<\/annotate>/'"
refuse "an action with a second defaults fails" "one defaults" "pol '0,/<defaults>/s//<defaults><allow_any>no<\/allow_any><\/defaults><defaults>/'"
refuse "an action that no program has fails" "which no root program" "pol_add_action"
refuse "maintain's action fails (not shipped)" "the action 'org.hyprnux.store.maintain', which no root program" \
    "pol 's#\"org.hyprnux.store.remove\"#\"org.hyprnux.store.maintain\"#; s#helper-remove<#helper-maintain<#'"
refuse "an action missing from the policy fails" "no polkit policy gives the action" "pol_drop_action"
refuse "an action twice fails" "more than once" "pol_dup_action"
refuse "a policy that is not XML fails" "not well-formed" "echo '<policyconfig><action>' > helper/$POLICY"
refuse "a policy with a stray element fails" "other than vendor" "pol 's/<vendor>/<defaults\/><vendor>/'"
refuse "a policy declaring an entity fails" "declares an entity" "pol 's/<vendor>/<!ENTITY e \x22v\x22><vendor>/'"
refuse "a policy of another root fails" "not a policyconfig" "echo '<x/>' > helper/$POLICY"

echo "== file list"
refuse "a polkit rules file fails" "a polkit rules file" 'mkdir -p helper/usr/share/polkit-1/rules.d && echo x > helper/usr/share/polkit-1/rules.d/49-hyprnux.rules && chmod 644 helper/usr/share/polkit-1/rules.d/49-hyprnux.rules'
refuse "a rules file in the app fails" "a polkit rules file" 'mkdir -p app/etc/polkit-1/rules.d && echo x > app/etc/polkit-1/rules.d/10.rules && chmod 644 app/etc/polkit-1/rules.d/10.rules'
refuse "an extra file in the app fails" "not in the allowlist for $APP" 'mkdir -p app/usr/share/doc && echo x > app/usr/share/doc/extra && chmod 644 app/usr/share/doc/extra'
refuse "an app file under /usr/lib/hyprnux-store fails" "not in the allowlist for $APP" "mkdir -p app/$LIB && echo x > app/$LIB/protected-packages.json && chmod 644 app/$LIB/protected-packages.json"
refuse "a program of the helper in the app fails" "not in the allowlist for $APP" "mkdir -p app/$LIB && cp helper/$LIB/hyprnux-store-commit app/$LIB/"
refuse "an extra file in the helper fails" "not in the allowlist for $HELPER" "echo x > helper/$LIB/extra && chmod 644 helper/$LIB/extra"
refuse "an extra program in the helper fails" "not in the allowlist for $HELPER" "cp helper/$LIB/hyprnux-store-commit helper/$LIB/hyprnux-store-stage"
# AUR building in a build account is not shipped: none of its files.
refuse "the AUR build entry point in the helper fails" "not in the allowlist for $HELPER" "cp helper/$LIB/hyprnux-store-helper-install-aur helper/$LIB/hyprnux-store-helper-build"
# Not shipped until its unlock verb is written
# (docs/privileged-helper.md section 4).
refuse "the maintain entry point in the helper fails" "not in the allowlist for $HELPER" "cp helper/$LIB/hyprnux-store-helper-remove helper/$LIB/hyprnux-store-helper-maintain"
refuse "the AUR checker in the helper fails" "not in the allowlist for $HELPER" "cp helper/$LIB/hyprnux-store-commit helper/$LIB/hyprnux-store-aurbuild-check"
refuse "the AUR build account in the helper fails" "not in the allowlist for $HELPER" "mkdir -p helper/usr/lib/sysusers.d && echo x > helper/usr/lib/sysusers.d/hyprnux-store-aurbuild.conf && chmod 644 helper/usr/lib/sysusers.d/hyprnux-store-aurbuild.conf"
refuse "an install script fails" "not in the allowlist for $APP" 'echo "post_install() { :; }" > app/.INSTALL && chmod 644 app/.INSTALL'
refuse "an extra folder fails" "ships the folder" 'mkdir -p app/usr/share/empty'
refuse "a file in the activation entries folder fails" "not in the allowlist for $APP" "echo '{}' > app/$EMPTY_DIR/x.json && chmod 644 app/$EMPTY_DIR/x.json"
refuse "a folder in the activation entries folder fails" "ships the folder" "mkdir -p app/$EMPTY_DIR/sub"
refuse "the activation entries folder missing fails" "does not ship $EMPTY_DIR" "rmdir app/$EMPTY_DIR"
refuse "the activation entries folder as a file fails" "not a folder" "rmdir app/$EMPTY_DIR && echo x > app/$EMPTY_DIR && chmod 644 app/$EMPTY_DIR"
refuse "an activation entries folder that is not 755 fails" "with mode" "chmod 700 app/$EMPTY_DIR"
refuse "a Settings provider that is not executable fails" "not a plain rwxr-xr-x file" "chmod 644 app/$PROVIDER"
refuse "a setuid Settings provider fails" "setuid or setgid" "chmod 4755 app/$PROVIDER"
refuse "a Settings provider replaced by a link fails" "not a plain rwxr-xr-x file" "rm app/$PROVIDER && ln -s /bin/sh app/$PROVIDER"
refuse "an extra program beside the Settings provider fails" "not in the allowlist for $APP" "cp app/$PROVIDER app/${PROVIDER}-two"
refuse "a missing activation unit fails" "does not ship usr/lib/systemd/user/hyprnux-store-activation.path" 'rm app/usr/lib/systemd/user/hyprnux-store-activation.path'
refuse "a missing activation link fails" "does not ship usr/lib/systemd/user/hyprnux-session.target.wants/hyprnux-store-activation.service" 'rm app/usr/lib/systemd/user/hyprnux-session.target.wants/hyprnux-store-activation.service'
refuse "a setuid program fails" "setuid or setgid" "chmod 4755 helper/$LIB/hyprnux-store-helper-update"
refuse "a setgid program fails" "setuid or setgid" "chmod 2755 helper/$LIB/hyprnux-store-commit"
refuse "a setuid app fails" "setuid or setgid" 'chmod 4755 app/usr/bin/hyprnux-store'
refuse "a setuid install-aur fails" "setuid or setgid" "chmod 4755 helper/$LIB/hyprnux-store-helper-install-aur"
refuse "a sticky bit fails" "sticky" 'chmod 1755 app/usr/share'
refuse "a group-writable program fails" "writable by group or other" "chmod 775 helper/$LIB/hyprnux-store-helper-remove"
refuse "a world-writable file fails" "writable by group or other" "chmod 666 helper/$LIB/protected-packages.json"
refuse "a program that is not executable fails" "not a plain rwxr-xr-x file" "chmod 644 helper/$LIB/hyprnux-store-helper-install"
refuse "a data file that is executable fails" "not a plain rw-r--r-- file" "chmod 755 helper/$LIB/protected-packages.json"
refuse "a link to another target fails" "not a link to" "ln -sf ../other app/usr/lib/systemd/user/hyprnux-session.target.wants/hyprnux-store-updates.timer"
refuse "a program replaced by a link fails" "not a plain rwxr-xr-x file" "rm helper/$LIB/hyprnux-store-commit && ln -s /bin/sh helper/$LIB/hyprnux-store-commit"
refuse "a link inside the settings folder fails" "a link in a folder" 'ln -s /etc/passwd app/usr/share/hyprnux/settings.d/hyprnux-store/passwd'
refuse "an executable inside the settings folder fails" "not rw-r--r--" 'chmod 755 app/usr/share/hyprnux/settings.d/hyprnux-store/a.json'
refuse "an empty settings folder fails" "does not ship anything under" 'rm -r app/usr/share/hyprnux/settings.d/hyprnux-store/*'
refuse "a missing data file fails" "does not ship" "rm helper/$LIB/protected-packages.json"
fresh
PACK_UID=1000 PACK_UNAME=bob pack "$S" "$T/pkgs"
verdict "a file owned by another user fails" 1 "owned by bob:root" --package "$T"/pkgs/*.pkg.tar.zst
fresh
mkdir -p "$S/app/usr/share/hyprnux/settings.d/hyprnux-store/more"
echo '{}' >"$S/app/usr/share/hyprnux/settings.d/hyprnux-store/more/c.json"
chmod 644 "$S/app/usr/share/hyprnux/settings.d/hyprnux-store/more/c.json"
chmod 755 "$S/app/usr/share/hyprnux/settings.d/hyprnux-store/more"
pack "$S" "$T/pkgs"
verdict "more plain files in the settings folder pass" 0 "ok: the published" --package "$T"/pkgs/*.pkg.tar.zst

echo "== the allowlist against the PKGBUILD"
# pkgbuild_rows <PKGBUILD>: what its package functions install, as the
# allowlist's rows would say, by running them with install, ln, cp and find
# replaced. "package class path detail", sorted.
pkgbuild_rows() {
    (
        set +e
        fake=$(mktemp -d "$WORK/pkgb.XXXXXX")
        mkdir -p "$fake/a/b"
        out="$fake/rows"
        : >"$out"
        current=""
        # The folder checks at the top of the PKGBUILD only run in a checkout.
        startdir=""
        # shellcheck disable=SC1090
        source "$1" >/dev/null 2>&1
        startdir="$fake/a/b"
        srcdir="$fake/src"
        strip() { local p=${1#"$pkgdir"}; p=${p#/}; echo "${p%/}"; }
        install() {
            local arg mode="" dir=0 dest=""
            for arg in "$@"; do
                case $arg in
                    -*) [[ $arg == *d* && $arg != -m* ]] && dir=1
                        [[ $arg =~ m([0-7]+) ]] && mode=${BASH_REMATCH[1]} ;;
                    *) dest=$arg ;;
                esac
            done
            if ((dir)) && [[ $* != *-D* ]]; then
                # A folder: kept as a row, then dropped below when it is only
                # the parent of another row (or the row's own folder).
                printf '%s dir %s -\n' "$current" "$(strip "$dest")" >>"$out"
                return 0
            fi
            printf '%s %s %s -\n' "$current" "$mode" "$(strip "$dest")" >>"$out"
        }
        ln() { printf '%s link %s %s\n' "$current" "$(strip "${@: -1}")" "${@: -2:1}" >>"$out"; }
        cp() { printf '%s tree %s -\n' "$current" "$(strip "${@: -1}")" >>"$out"; }
        find() { :; }
        chmod() { :; }
        for current in "${package_names[@]}"; do
            pkgdir="$fake/pkg-$current"
            # makepkg runs each package function with pkgname set to its
            # own package (the licence paths name it).
            pkgname=$current
            mkdir -p "$pkgdir"
            if declare -F "package_$current" >/dev/null; then
                "package_$current" >/dev/null 2>&1
            else
                echo "$current missing-package-function - -" >>"$out"
            fi
        done
        # A folder row stays only when it is an empty folder: not the parent
        # of another row of its package, nor the folder of a tree.
        local -a all=() kept=()
        local r rp rc rpath rd
        mapfile -t all < <(LC_ALL=C sort "$out")
        for r in "${all[@]}"; do
            read -r rp rc rpath rd <<<"$r"
            if [[ $rc == dir ]]; then
                local used=0 o op oc opath od
                for o in "${all[@]}"; do
                    read -r op oc opath od <<<"$o"
                    [[ $op == "$rp" && $opath == "$rpath"/* ]] && used=1
                    [[ $op == "$rp" && $oc == tree && $opath == "$rpath" ]] && used=1
                done
                ((used)) && continue
            fi
            kept+=("$r")
        done
        printf '%s\n' "${kept[@]}" | LC_ALL=C sort
    )
}

table_rows() { # the allowlist as pkgbuild_rows prints it
    local row p k path detail class
    for row in "${package_files[@]}"; do
        IFS='|' read -r p k path detail <<<"$row"
        case $k in
            app | root) class=755 ;;
            file | policy) class=644 ;;
            link) class=link ;;
            tree) class=tree ;;
            provider) class=755 ;;
            dir) class=dir ;;
        esac
        [[ $k == link ]] || detail=-
        printf '%s %s %s %s\n' "$p" "$class" "$path" "$detail"
    done | LC_ALL=C sort
}

drift() { # <PKGBUILD>: the lines that differ, or nothing
    local a b
    a=$(pkgbuild_rows "$1")
    b=$(table_rows)
    [[ "$a" == "$b" ]] || LC_ALL=C comm -3 <(printf '%s\n' "$a") <(printf '%s\n' "$b")
}

d=$(drift "$PKGBUILD_FILE")
if [[ -z "$d" && -n "$(pkgbuild_rows "$PKGBUILD_FILE")" ]]; then
    pass=$((pass + 1))
    echo "ok    the allowlist is what the PKGBUILD installs"
else
    ERR=""
    note_fail "the allowlist is what the PKGBUILD installs" "differs (PKGBUILD left, table right):"
    printf '%s\n' "$d" | sed 's/^/      /'
fi
mutated="$WORK/PKGBUILD.more"
sed 's|^\(    install -Dm755 "\$release/hyprnux-store" .*\)$|\1\n    install -Dm644 data/x "$pkgdir/usr/share/x"|' "$PKGBUILD_FILE" >"$mutated"
d=$(drift "$mutated")
if [[ "$d" == *usr/share/x* ]]; then
    pass=$((pass + 1)); echo "ok    a file the PKGBUILD installs and the allowlist lacks is seen"
else
    ERR=""; note_fail "an extra install line is seen" "no difference reported"
fi
sed 's|^\(    hyprnux-store-helper-remove\)$|# gone|' "$PKGBUILD_FILE" >"$WORK/PKGBUILD.less"
d=$(drift "$WORK/PKGBUILD.less")
if [[ "$d" == *hyprnux-store-helper-remove* ]]; then
    pass=$((pass + 1)); echo "ok    a program the allowlist has and the PKGBUILD no longer installs is seen"
else
    ERR=""; note_fail "a removed entry point is seen" "no difference reported"
fi

echo
echo "$pass passed, $failures failed"
[[ $failures == 0 ]]
