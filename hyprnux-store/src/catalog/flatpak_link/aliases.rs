//! The editorial aliases: a catalog id (Arch's) and the Flathub id of the
//! same app, each with its proof: the Arch package, then its url
//! (`%URL%`, or the component's homepage) and Flathub's homepage, or why
//! they are one project. Read from archlinux-appstream-data and Flathub's
//! AppStream, 2026-11-13.

/// The aliases of the Flathub remote: rule 3 of the link. They name no
/// other remote's app.
pub const ALIASES: &[(&str, &str)] = &[
    // chromium: chromium.org/Home.
    ("chromium.desktop", "org.chromium.Chromium"),
    // thunderbird: thunderbird.net.
    ("net.thunderbird.Thunderbird", "org.mozilla.thunderbird"),
    // mpv: mpv.io.
    ("io.mpv.mpv", "io.mpv.Mpv"),
    // kicad: kicad.org.
    ("org.kicad.kicad", "org.kicad.KiCad"),
    // mypaint: mypaint.org.
    ("org.mypaint.mypaint", "org.mypaint.MyPaint"),
    // scummvm: scummvm.org.
    ("org.scummvm.scummvm", "org.scummvm.ScummVM"),
    // meld: meld.app.
    ("org.gnome.Meld.desktop", "org.gnome.meld"),
    // pyzo: pyzo.org.
    ("org.pyzo.Pyzo", "org.pyzo.pyzo"),
    // grafx2: grafx2.eu.
    ("eu.grafx2.grafx2", "com.chez.GrafX2"),
    // datovka: datovka.cz.
    ("cz.nic.datovka", "org.cznic.Datovka"),
    // signal-desktop: signal.org.
    ("signal.desktop", "org.signal.Signal"),
    // bitwarden: Bitwarden's desktop client (github bitwarden/clients = bitwarden.com).
    ("bitwarden.desktop", "com.bitwarden.desktop"),
    // drawio-desktop: draw.io desktop by JGraph (drawio.com = about.draw.io).
    ("drawio.desktop", "com.jgraph.drawio.desktop"),
    // deltachat-desktop: Delta Chat desktop (github deltachat = delta.chat).
    ("deltachat-desktop.desktop", "chat.delta.desktop"),
    // discord: discord.com.
    ("discord.desktop", "com.discordapp.Discord"),
    // obsidian: obsidian.md.
    ("obsidian.desktop", "md.obsidian.Obsidian"),
    // libreoffice-fresh: libreoffice.org = libreoffice.org/discover/libreoffice.
    (
        "libreoffice-startcenter.desktop",
        "org.libreoffice.LibreOffice",
    ),
    // kodi: kodi.tv.
    ("org.xbmc.kodi", "tv.kodi.Kodi"),
    // retroarch: retroarch.com.
    ("com.libretro.RetroArch", "org.libretro.RetroArch"),
    // vivaldi: vivaldi.com.
    ("vivaldi-stable.desktop", "com.vivaldi.Vivaldi"),
    // anki: apps.ankiweb.net.
    ("anki.desktop", "net.ankiweb.Anki"),
    // geany: geany.org.
    ("geany.desktop", "org.geany.Geany"),
    // openttd: openttd.org.
    ("openttd.desktop", "org.openttd.OpenTTD"),
    // lmms: lmms.io.
    ("lmms.desktop", "io.lmms.LMMS"),
    // ghidra: ghidra-sre.org.
    ("ghidra.desktop", "org.ghidra_sre.Ghidra"),
    // zettlr: zettlr.com.
    ("zettlr.desktop", "com.zettlr.Zettlr"),
    // sigil: sigil-ebook.com.
    ("sigil.desktop", "com.sigil_ebook.Sigil"),
    // ptyxis: gitlab.gnome.org/chergert/ptyxis.
    ("org.gnome.Ptyxis", "app.devsuite.Ptyxis"),
    // homebank: gethomebank.org.
    ("fr.free.mdoyen.HomeBank", "fr.free.Homebank"),
    // f3d: f3d.app.
    ("app.f3d.F3D", "io.github.f3d_app.f3d"),
    // minder: github.com/phase1geo/Minder = github.com/phase1geo/minder.
    ("com.github.phase1geo.minder", "io.github.phase1geo.minder"),
    // kvirc: kvirc.net.
    ("net.kvirc.KVIrc5", "net.kvirc.KVIrc"),
    // klavaro: klavaro.sourceforge.net.
    ("klavaro.desktop", "net.sourceforge.Klavaro"),
    // teeworlds: teeworlds.com.
    ("teeworlds.desktop", "com.teeworlds.Teeworlds"),
    // bitcoin-qt: bitcoincore.org.
    ("org.bitcoin.bitcoin-qt", "org.bitcoincore.bitcoin-qt"),
    // pragha: pragha-music-player.github.io.
    ("pragha.desktop", "io.github.pragha_music_player.pragha"),
    // codeblocks: codeblocks.org.
    ("codeblocks.desktop", "org.codeblocks.codeblocks"),
    // deluge-gtk: deluge-torrent.org.
    ("deluge.desktop", "org.deluge_torrent.deluge"),
    // warzone2100: wz2100.net.
    ("net.wz2100.warzone2100", "net.wz2100.wz2100"),
    // armagetronad: armagetronad.org.
    (
        "org.armagetronad.armagetronad",
        "org.armagetronad.ArmagetronAdvanced",
    ),
    // dbeaver: dbeaver.io.
    ("io.dbeaver.DBeaver", "io.dbeaver.DBeaverCommunity"),
    // librewolf: librewolf.net.
    ("librewolf.desktop", "io.gitlab.librewolf-community"),
    // mattermost-desktop: Mattermost desktop (github mattermost/desktop = mattermost.com).
    ("mattermost-desktop.desktop", "com.mattermost.Desktop"),
    // quassel-client: quassel-irc.org.
    ("quasselclient.desktop", "org.quassel_irc.QuasselClient"),
    // zaproxy: zaproxy.org.
    ("zaproxy.desktop", "org.zaproxy.ZAP"),
    // dosbox: DOSBox (dosbox.sourceforge.net = dosbox.com, its site).
    ("dosbox.desktop", "com.dosbox.DOSBox"),
    // neovide: Neovide (github neovide/neovide = neovide.dev).
    ("neovide.desktop", "dev.neovide.neovide"),
    // boinc: boinc.berkeley.edu = boinc.berkeley.edu/index.php.
    ("boinc.desktop", "edu.berkeley.BOINC"),
    // stella: stella-emu.github.io.
    ("stella.desktop", "io.github.stella_emu.Stella"),
    // putty: PuTTY by Simon Tatham (putty.software = chiark.greenend.org.uk/~sgtatham).
    ("putty.desktop", "uk.org.greenend.chiark.sgtatham.putty"),
    // hatari: Hatari (hatari-emu.org = hatari.tuxfamily.org, its old home).
    ("hatari.desktop", "org.tuxfamily.hatari"),
    // geogebra: geogebra.org.
    ("geogebra.desktop", "org.geogebra.GeoGebra"),
    // sweethome3d: sweethome3d.com.
    ("sweethome3d.desktop", "com.sweethome3d.Sweethome3d"),
    // teamspeak3: teamspeak.com.
    ("teamspeak3.desktop", "com.teamspeak.TeamSpeak3"),
    // kdiskmark: github.com/JonMagon/KDiskMark.
    ("kdiskmark.desktop", "io.github.jonmagon.kdiskmark"),
    // snes9x-gtk: snes9x.com.
    ("snes9x-gtk.desktop", "com.snes9x.Snes9x"),
    // cinny-desktop: cinny.in.
    ("cinny.desktop", "in.cinny.Cinny"),
    // super-productivity: super-productivity.com.
    (
        "superproductivity.desktop",
        "com.super_productivity.SuperProductivity",
    ),
    // xaos: xaos-project.github.io.
    ("xaos.desktop", "io.github.xaos_project.XaoS"),
    // unison: github.com/bcpierce00/unison.
    ("unison.desktop", "io.github.bcpierce00.unison"),
    // oculante: github.com/woelper/oculante.
    ("oculante.desktop", "io.github.woelper.Oculante"),
    // spek: spek.cc.
    ("spek.desktop", "cc.spek.Spek"),
    // gtkwave: gtkwave.sourceforge.net.
    ("gtkwave.desktop", "io.github.gtkwave.GTKWave"),
    // csoundqt: csoundqt.github.io.
    ("csoundqt.desktop", "io.github.CsoundQt.CsoundQt"),
    // claws-mail: claws-mail.org.
    ("claws-mail.desktop", "org.claws_mail.Claws-Mail"),
    // mame: mamedev.org.
    ("mame.desktop", "org.mamedev.MAME"),
    // netbeans: netbeans.apache.org.
    ("netbeans.desktop", "org.apache.netbeans.desktop"),
    // jadx: github.com/skylot/jadx.
    ("jadx-gui.desktop", "com.github.skylot.jadx"),
    // shattered-pixel-dungeon: shatteredpixel.com/shatteredpd = shatteredpixel.com.
    (
        "shattered-pixel-dungeon.desktop",
        "com.shatteredpixel.shatteredpixeldungeon",
    ),
    // modrinth-app: modrinth.com/app = modrinth.com.
    ("modrinth-app.desktop", "com.modrinth.ModrinthApp"),
    // ares-emu: ares-emu.net.
    ("ares.desktop", "dev.ares.ares"),
    // qflipper: qFlipper (github flipperdevices = flipper.net).
    ("qflipper.desktop", "one.flipperzero.qFlipper"),
    // htmldoc: msweet.org/htmldoc.
    ("htmldoc.desktop", "org.msweet.htmldoc"),
    // rocksndiamonds: artsoft.org/rocksndiamonds.
    ("rocksndiamonds.desktop", "org.artsoft.rocksndiamonds"),
    // protonmail-bridge: Proton Mail Bridge (github ProtonMail = proton.me).
    ("proton-bridge.desktop", "ch.protonmail.protonmail-bridge"),
    // reaper: reaper.fm.
    ("cockos-reaper.desktop", "fm.reaper.Reaper"),
    // vym: insilmaril.de/vym.
    ("vym.desktop", "io.github.insilmaril.vym"),
    // gobby: gobby.github.io.
    ("gobby-0.5.desktop", "de._0x539.gobby"),
    // zint-qt: zint.org.uk.
    ("zint-qt.desktop", "uk.org.zint.zint-qt"),
    // root: root.cern.
    ("root.desktop", "cern.root.ROOT"),
];

/// The aliases of the remotes other than Flathub: (the remote's
/// name as the person's installation has it, a catalog id, that remote's id
/// of the same app), each with its proof as above. Only such a line joins
/// another remote's app to a catalog app; none is proven yet, so each such
/// app is an app of its own.
pub const REMOTE_ALIASES: &[(&str, &str, &str)] = &[];
