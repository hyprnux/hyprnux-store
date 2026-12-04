#!/usr/bin/env bash
# Records the catalog fixtures (tests/fixtures/catalog/root/ and
# tests/fixtures/catalog/appstream/) from this machine's PUBLIC data: the
# archlinux-appstream-data XML and the sync databases. Dev-only, run by hand,
# never by a test.
#
# What it reads, read-only: <swcatalog>/xml/{core,extra,multilib}.xml.gz and
# <sync>/{core,extra,multilib}.db. It never reads /var/lib/pacman/local (the
# installed set describes this machine): the local entries it writes are
# synthesized from public sync entries, with fixed dates. It never runs
# pacman, sudo or pkexec, and writes only a staging folder and the fixture
# folder.
#
# Every output file is checked before it lands: no $HOME, user name,
# hostname or machine id in its bytes (gzip'd files decompressed), and the
# whole tree under 200 KB. A failed check leaves the fixtures untouched.
#
# Usage, from the hyprnux-store folder:
#   scripts/record-fixtures.sh [--swcatalog DIR] [--sync DIR] [--appstream-only]
# --swcatalog defaults to /usr/share/swcatalog (an unpacked copy of the
# package works the same); --sync defaults to /var/lib/pacman/sync.
# --appstream-only rewrites appstream/ alone, from the XML alone, and leaves
# root/ as it was recorded.
#
# The hand-made cases (tests/fixtures/catalog/handmade/) and PROVENANCE.md
# are written by hand; update PROVENANCE.md after a new recording.
set -euo pipefail

swcatalog=/usr/share/swcatalog
sync=/var/lib/pacman/sync
mode=all

while (($#)); do
    case "$1" in
        --swcatalog) swcatalog="${2:?--swcatalog needs a folder}"; shift 2 ;;
        --sync) sync="${2:?--sync needs a folder}"; shift 2 ;;
        --appstream-only) mode=appstream; shift ;;
        -h|--help) sed -n '2,27p' "$0"; exit 0 ;;
        *) echo "record-fixtures: unknown argument '$1'" >&2; exit 2 ;;
    esac
done

if ((EUID == 0)); then
    echo "record-fixtures: refusing to run as root" >&2
    exit 1
fi
case "$sync" in
    */local|*/local/*) echo "record-fixtures: the local database is never read" >&2; exit 1 ;;
esac

package="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target="$package/tests/fixtures/catalog/root"
excerpt_target="$package/tests/fixtures/catalog/appstream"
scratch="$package/target"
mkdir -p "$scratch"
staging="$(mktemp -d -p "$scratch" record-fixtures.XXXXXX)"
trap 'rm -rf -- "$staging"' EXIT

python3 - "$swcatalog/xml" "$sync" "$staging" "$mode" <<'PY'
import gzip, io, os, re, socket, sys, tarfile
import xml.etree.ElementTree as ET

xml_dir, sync_dir, staging, mode = sys.argv[1:5]
out = os.path.join(staging, "root")

# AppStream components kept, per catalog file, by id.
COMPONENTS = {
    "core": [],
    "extra": [
        "org.mozilla.firefox",   # source screenshots, no thumbnail
        "org.videolan.vlc",
        "org.gimp.GIMP",         # Arabic name first; provides gimp.desktop
        "org.gnome.cantarell",   # a font
        "blobby",                # a legacy id with no domain at all
        "acme.desktop",          # a desktop-file id, no translation
    ],
    "multilib": ["com.valvesoftware.Steam.desktop"],
}
# More components, written apart (appstream/<name>.xml.gz) with the same
# trimming, for the kinds root/'s extract lacks.
EXCERPTS = {
    "extra-kinds": ("extra", [
        "org.freedesktop.appstream.cli",  # console application, <em> and <code>
        "io.github.syllo.nvtop",          # console application, no translation
        "fr.apdu.pcsclite",               # no type at all: generic, a library
        "org.gtk.Gtk3theme.elementary",   # runtime
        "org.pwmt.zathura-pdf-poppler",   # addon, extends another component
    ]),
}
# The search's golden corpus (appstream/search-corpus.xml.gz): common apps
# per job (browsers, mail, office, graphics, video, audio, files, terminals),
# cut to what the search reads (SEARCH_KEPT, untranslated and `fr` only).
SEARCH_CORPUS = ("extra", [
    "chromium.desktop", "org.gnome.Epiphany",
    "net.thunderbird.Thunderbird", "org.gnome.Evolution.desktop", "org.gnome.Geary.desktop",
    "org.kde.kmail2",
    "libreoffice-startcenter.desktop", "libreoffice-writer.desktop", "libreoffice-calc.desktop",
    "libreoffice-impress.desktop", "org.gnumeric.gnumeric",
    "org.inkscape.Inkscape", "org.kde.krita", "org.darktable.darktable",
    "com.github.PintaProject.Pinta", "org.gnome.Loupe",
    "io.mpv.mpv", "io.github.celluloid_player.Celluloid", "org.gnome.Showtime",
    "org.kde.kdenlive.desktop", "org.shotcut.Shotcut", "com.obsproject.Studio",
    "org.audacityteam.Audacity", "org.gnome.Rhythmbox3.desktop",
    "org.strawberrymusicplayer.strawberry",
    "org.gnome.Calculator", "org.gnome.TextEditor", "org.gnome.Nautilus",
    "org.kde.dolphin.desktop", "org.xfce.thunar", "org.keepassxc.KeePassXC.desktop",
    "org.flameshot.Flameshot", "org.qbittorrent.qBittorrent", "org.gnome.Papers",
    "org.pwmt.zathura", "org.alacritty.Alacritty", "kitty.desktop", "org.gnome.Ptyxis",
    "org.telegram.desktop", "org.blender.Blender", "org.gnucash.GnuCash", "net.lutris.Lutris",
])
SEARCH_KEPT = {"id", "pkgname", "name", "summary", "categories", "keywords"}
SEARCH_LANGS = {"fr"}
# Translations kept; the untranslated value always stays.
LANGS = {"ar", "de", "fr", "pt-BR"}
# Releases kept per component, newest first as the data lists them.
RELEASES = 3

# Sync entries kept, `desc` byte for byte.
SYNC = {
    "core": ["zlib"],
    "extra": ["archlinux-appstream-data", "blobby2", "cantarell-fonts", "firefox",
              "gimp", "plan9port", "vlc"],
    "multilib": ["steam"],
}

# Installed packages to synthesize: (name, reason), reason 1 = dependency.
LOCAL = [("cantarell-fonts", 1), ("firefox", 0), ("zlib", 1)]
INSTALLDATE = "1790000000"
# Hand-written file lists for the synthesized entries (`files`).
FILES = {
    "firefox": ["usr/", "usr/bin/", "usr/bin/firefox", "usr/lib/", "usr/lib/firefox/",
                "usr/lib/firefox/firefox", "usr/share/", "usr/share/applications/",
                "usr/share/applications/firefox.desktop", "usr/share/metainfo/",
                "usr/share/metainfo/org.mozilla.firefox.metainfo.xml"],
    "zlib": ["usr/", "usr/include/", "usr/include/zlib.h", "usr/lib/", "usr/lib/libz.so",
             "usr/lib/libz.so.1", "usr/lib/libz.so.1.3.2", "usr/share/", "usr/share/licenses/",
             "usr/share/licenses/zlib/", "usr/share/licenses/zlib/LICENSE"],
    "cantarell-fonts": ["usr/", "usr/share/", "usr/share/fonts/", "usr/share/fonts/cantarell/",
                        "usr/share/fonts/cantarell/Cantarell-VF.otf", "usr/share/metainfo/",
                        "usr/share/metainfo/org.gnome.cantarell.metainfo.xml"],
}

def fail(why):
    sys.exit(f"record-fixtures: {why}")

def write(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "xb") as f:
        f.write(data)

def gz(data):
    buf = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=buf, mtime=0, compresslevel=9) as f:
        f.write(data)
    return buf.getvalue()

# ------------------------------------------------------------- AppStream

LANG_OPEN = re.compile(r'^\s*<([a-z_]+) xml:lang="([^"]*)"')

def trim(lines):
    """Drops translations outside LANGS and releases past RELEASES."""
    kept, skip_to, releases, in_releases = [], None, 0, False
    for line in lines:
        if skip_to:
            if skip_to in line:
                skip_to = None
            continue
        m = LANG_OPEN.match(line)
        if m and m.group(2) not in LANGS:
            close = f"</{m.group(1)}>"
            if close not in line:
                skip_to = close
            continue
        stripped = line.strip()
        if stripped == "<releases>":
            in_releases, releases = True, 0
        elif stripped == "</releases>":
            in_releases = False
        elif in_releases and stripped.startswith("<release "):
            releases += 1
            if releases > RELEASES:
                if not stripped.endswith("/>"):
                    skip_to = "</release>"
                continue
        kept.append(line)
    return kept

CHILD_OPEN = re.compile(r'^  <([a-z_]+)(?: xml:lang="([^"]*)")?[ >/]')

def trim_search(lines):
    """Keeps the component's SEARCH_KEPT children, untranslated or in
    SEARCH_LANGS, their text unchanged; drops every other child."""
    kept, skipping, close = [lines[0]], False, None
    for line in lines[1:-1]:
        if close is None:
            m = CHILD_OPEN.match(line)
            if not m:
                fail(f"unexpected component line: {line!r}")
            tag, lang = m.group(1), m.group(2)
            skipping = tag not in SEARCH_KEPT or (lang is not None and lang not in SEARCH_LANGS)
            if f"</{tag}>" not in line and not line.rstrip().endswith("/>"):
                close = f"  </{tag}>"
        elif line.startswith(close):
            close = None
        if not skipping:
            kept.append(line)
    return kept + [lines[-1]]

def record_catalog(repo, wanted, dest=None, trim=trim):
    path = os.path.join(xml_dir, f"{repo}.xml.gz")
    with gzip.open(path, "rt", encoding="utf-8") as f:
        lines = f.read().splitlines(keepends=True)
    head, found, comp, started = [], {}, None, False
    for line in lines:
        if comp is None and line.startswith(("<component ", "<component>")):
            comp, started = [line], True
        elif comp is not None:
            comp.append(line)
            if line.startswith("</component>"):
                ident = next((l.strip()[4:-5] for l in comp if l.startswith("  <id>")), None)
                if ident in wanted:
                    found[ident] = trim(comp)
                comp = None
        elif not started:
            head.append(line)
    missing = [i for i in wanted if i not in found]
    if missing:
        fail(f"{repo}.xml.gz has no component {missing}: pick others")
    text = "".join(head) + "".join("".join(found[i]) for i in wanted) + "</components>\n"
    if not wanted:
        text = "".join(lines)
    ET.fromstring(text.encode())  # well-formed, or the run fails
    dest = dest or os.path.join(out, "usr/share/swcatalog/xml", f"{repo}.xml.gz")
    write(dest, gz(text.encode()))

# ------------------------------------------------------------ pacman

def desc_sections(text):
    sections, name = {}, None
    for line in text.split("\n"):
        if line.startswith("%") and line.endswith("%") and name is None:
            name = line[1:-1]
            sections[name] = []
        elif line == "":
            name = None
        elif name is not None:
            sections[name].append(line)
    return sections

def tar_of(entries):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for folder, desc in entries:
            info = tarfile.TarInfo(folder)
            info.type, info.mode, info.mtime = tarfile.DIRTYPE, 0o755, 0
            tar.addfile(info)
            info = tarfile.TarInfo(folder + "desc")
            info.size, info.mode, info.mtime = len(desc), 0o644, 0
            tar.addfile(info, io.BytesIO(desc))
    return buf.getvalue()

# A sync database is unsigned, so its member names are a mirror's choice.
# Every folder written under local/ is rebuilt from the entry's own NAME and
# VERSION, each checked to be one plain path component.
PKG_NAME = re.compile(r"[a-z0-9@_+][a-z0-9@._+-]*")
PKG_VERSION = re.compile(r"[A-Za-z0-9._+:~-]+")

def entry_folder(name, version):
    if not (PKG_NAME.fullmatch(name) and PKG_VERSION.fullmatch(version)):
        fail(f"unexpected package name or version: {name!r} {version!r}")
    return f"{name}-{version}/"

for bad in ("../x", "a/b", "", ".hidden", "/abs"):
    assert not PKG_NAME.fullmatch(bad), bad
assert not PKG_VERSION.fullmatch("1.0/../../x")

sync_entries = {}

def record_sync(repo, wanted):
    path = os.path.join(sync_dir, f"{repo}.db")
    found = {}
    with tarfile.open(path, "r:*") as tar:
        for member in tar:
            if not (member.isfile() and member.name.endswith("/desc")):
                continue
            data = tar.extractfile(member).read()
            sections = desc_sections(data.decode())
            name = sections["NAME"][0]
            if name in wanted:
                found[name] = (entry_folder(name, sections["VERSION"][0]), data)
    missing = [n for n in wanted if n not in found]
    if missing:
        fail(f"{repo}.db has no package {missing}")
    entries = [found[n] for n in sorted(wanted)]
    sync_entries.update(found)
    write(os.path.join(out, "var/lib/pacman/sync", f"{repo}.db"), gz(tar_of(entries)))

LOCAL_ORDER = [("NAME", "NAME"), ("VERSION", "VERSION"), ("BASE", "BASE"), ("DESC", "DESC"),
               ("GROUPS", "GROUPS"), ("URL", "URL"), ("ARCH", "ARCH"),
               ("BUILDDATE", "BUILDDATE"), ("INSTALLDATE", None), ("PACKAGER", "PACKAGER"),
               ("SIZE", "ISIZE"), ("REASON", None), ("LICENSE", "LICENSE"),
               ("VALIDATION", None), ("REPLACES", "REPLACES"), ("DEPENDS", "DEPENDS"),
               ("OPTDEPENDS", "OPTDEPENDS"), ("CONFLICTS", "CONFLICTS"),
               ("PROVIDES", "PROVIDES"), ("XDATA", "XDATA")]

def record_local():
    for name, reason in LOCAL:
        folder, data = sync_entries[name]
        sync = desc_sections(data.decode())
        made = {"INSTALLDATE": [INSTALLDATE], "VALIDATION": ["pgp"]}
        if reason:
            made["REASON"] = [str(reason)]
        text = ""
        for header, source in LOCAL_ORDER:
            items = made.get(header) if source is None else sync.get(source)
            if items:
                text += f"%{header}%\n" + "\n".join(items) + "\n\n"
        base = os.path.join(out, "var/lib/pacman/local", folder)
        write(os.path.join(base, "desc"), text.encode())
        write(os.path.join(base, "files"), ("%FILES%\n" + "\n".join(FILES[name]) + "\n\n").encode())
    write(os.path.join(out, "var/lib/pacman/local/ALPM_DB_VERSION"), b"9\n")

if mode == "all":
    for repo, wanted in COMPONENTS.items():
        record_catalog(repo, wanted)
    for repo, wanted in SYNC.items():
        record_sync(repo, wanted)
    record_local()
for name, (repo, wanted) in EXCERPTS.items():
    record_catalog(repo, wanted, os.path.join(staging, "appstream", f"{name}.xml.gz"))
repo, wanted = SEARCH_CORPUS
record_catalog(repo, wanted, os.path.join(staging, "appstream", "search-corpus.xml.gz"),
               trim=trim_search)

# ------------------------------------------------------------ the checks

def personal():
    values = {os.environ.get("USER", ""), os.environ.get("LOGNAME", ""), socket.gethostname()}
    home = os.environ.get("HOME", "")
    if home.count("/") >= 2:
        values.add(home)
    values.add(os.path.basename(home.rstrip("/")))
    for path in ("/etc/hostname", "/etc/machine-id"):
        try:
            with open(path) as f:
                values.add(f.read().strip())
        except OSError:
            pass
    return {v for v in values if len(v) >= 3 and v not in ("root", "/root")}

# A value is found as a whole token (a run of `[A-Za-z0-9._-]`, the
# characters of a user or host name), so a host named `arch` does not match
# `archlinux`; a path is found anywhere.
TOKEN = re.compile(rb"[A-Za-z0-9._-]+")
needles = [v.encode() for v in personal()]
total = 0
for folder, _, files in os.walk(staging):
    for file in files:
        path = os.path.join(folder, file)
        data = open(path, "rb").read()
        total += len(data)
        texts = [data, os.path.relpath(path, staging).encode()]
        if data[:2] == b"\x1f\x8b":
            texts.append(gzip.decompress(data))
        tokens = {t for text in texts for t in TOKEN.findall(text)}
        for needle in needles:
            if (needle in tokens) if b"/" not in needle else any(needle in t for t in texts):
                fail(f"{os.path.relpath(path, staging)} names this machine or its user; nothing written")
if total >= 200_000:
    fail(f"the fixtures would be {total} bytes, over 200 KB; nothing written")
print(f"record-fixtures: {total} bytes recorded")
PY

if [[ $mode == all ]]; then
    rm -rf -- "$target"
    mkdir -p "$(dirname "$target")"
    mv -- "$staging/root" "$target"
    echo "record-fixtures: wrote $(realpath --relative-to="$package" "$target")"
fi
rm -rf -- "$excerpt_target"
mv -- "$staging/appstream" "$excerpt_target"
echo "record-fixtures: wrote $(realpath --relative-to="$package" "$excerpt_target")"
