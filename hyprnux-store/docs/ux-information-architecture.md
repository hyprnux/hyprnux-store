---
title: "Information architecture and navigation"
---

# Information architecture and navigation

What the store's screens are, how a person moves between them, what each one shows in Basic and
Advanced, and which components draw them. The wording rules are in `copywriting.md` and the
per-screen disclosure split in `ux-disclosure.md`; both win over the examples here. User-facing
strings are given in French and English as examples, never as final catalog text.

## 1. Principles

- **Apps first, system apart.** The person sees the apps they use. Libraries, drivers, fonts and
  runtimes live in one place of their own, « Composants du système » ("System components"), and
  never crowd a list of apps.
- **One way to find anything.** The search field is visible on every screen, finds apps by
  name, by what they do and despite a typo, and always offers a next step when it finds nothing.
- **One clear action per page.** Each screen has at most one accent button. Everything else is
  secondary, folded, or one click away in Advanced.
- **Nothing waits on the network to show.** Every screen draws from what is on the computer and
  improves when editorial data, images or the connection arrive. Empty, offline and loading
  states are designed, never blank.
- **Novices never need Advanced; Advanced only adds.** Basic finishes every task in plain words.
  Advanced shows the sources, names, versions and exact commands next to the same controls,
  never in place of them. Basic and Advanced are the only two levels.
- **Nothing is shown that does not exist.** A filter, a shelf, a badge or a section whose data
  is missing is absent, not greyed out with an apology, unless the person can act on the reason
  (see « Isolée »).
- **Calm glass, readable content.** The sidebar and bars are glass; cards, lists and text sit on
  readable surfaces. Motion is short and stops under reduce motion; nothing auto-advances.

## 2. Navigation map

The window follows the desktop's shell layout (sidebar or rail, flush, card or panels) like every
Hyprnux app; this map is about what the navigation holds, not how it is composed.

```
Hyprnux Store window ("Hyprnux Boutique" / "Hyprnux Store")
|
|- Header (every screen): Back, Forward, activity indicator
|
|- Sidebar
|  |- Rechercher / Search field ............... top of the sidebar (in the header in rail
|  |                                            mode)
|  |- Découvrir / Discover ................... sidebar (start page)
|  |- Mises à jour / Updates (count) ......... sidebar; notification "Open"; desktop badge;
|  |  |                                        deep link `updates`
|  |  '- Détails de la mise à jour du système ... "Voir les détails" on the system row
|  |- Installées / Installed ................. sidebar
|  |  '- Composants du système ............... "Voir les composants du système (N)" link
|  |- section Catégories / Categories ........ ten entries, each with its number of apps
|  |  '- Category page ....................... a sidebar entry, or a category tile on Discover
|  '- footer: Sources ....................... sidebar (built); deep link `sources` (built);
|                                             "Aucune app trouvée" link; Settings' greyed
|                                             toggles (planned)
|
|- Recherche / Search ....................... typing in the field; deep link `search(<text>)`
|
|- Fiche d'application / App page ........... any card or row; search; deep links
|                                             `hyprnux-store://app/<id>`, `appstream:<id>`,
|                                             a Flathub `.flatpakref`
|  '- another app page ...................... "Dans la même catégorie", "Également installé"
|
|- Activité / Activity ...................... activity indicator; job notifications; a job's
|                                             phase on the main button
|
'- Sheets over the current page (not history entries)
   |- review of a change ("Avant de continuer") ... any Install, Update, Remove, Ajouter
   |- image consent, Flathub consent ......... first launch cards, Sources
   '- screenshot viewer ...................... a screenshot on an app page
```

- **Sources** is built: its sidebar entry at the foot and its `sources` deep link
  open it. The links to it from « Aucune app trouvée » and from Settings' greyed toggles are
  not built yet.
- **History.** Back and Forward walk one history of pages: sidebar entries, category pages, app
  pages, search results, Activité and sub-pages. A search session is one entry, updated while
  typing, not one per keystroke. Each entry keeps its scroll position and the focused item, so
  Back lands where the person was. Sheets and dialogs are not entries: Escape closes them.
- **Sidebar entries reset nothing.** Clicking one pushes a page; the previous page stays in
  history.
- **Sort and filters belong to their entry.** A category page and a search keep their sort and
  filters in their history entry, so Back shows the list as it was left.
- **Deep links and IPC only open pages.** A link names a page, never an action: no link
  installs, removes or updates. An unknown app id opens a page that says so and offers a search
  for it.
- **Settings.** « Gérer les sources » and the update preferences open the Settings app on the
  store's pages; Settings' greyed source toggles link back to the store's Sources.

## 3. Screens

Each screen lists its purpose, content, single primary action, states, and the Basic/Advanced
split. "Offline" means NetworkManager reports no connectivity.

### Découvrir / Discover

- **Purpose:** show the store's window onto apps in a few seconds.
- **Content:** a header with the date as an overline. With editorial content: shelves of featured
  apps and collections (« Choix de Hyprnux » / "Hyprnux picks", « Nouveau chez Hyprnux » /
  "New on Hyprnux", and one row per collection), each a row of tiles. Without editorial content: the
  10 category tiles only; no
  shelf is made up. The category tiles are on the page either way. A « Populaires » shelf
  shows only when the signed editorial data has one: a list the editors build from public
  figures (pkgstats, Flathub install counts). The store never ranks apps from its own
  measurements and collects no telemetry, ever.
- **Primary action:** none of its own: a tile or card opens its page. A card's quiet pill is
  secondary. It follows the app's state (« Ouvrir » / "Open", « Mettre à jour » / "Update",
  « Installer » / "Install"). Install opens the same review as the app page; Open starts the
  installed app (and opens no page); Update opens the app's page. An installed app with nothing
  to start (a terminal app, a tool with no launcher) says « Installé » / "Installed" and opens its
  page.
- **Empty (no editorial data):** the category tiles alone. It looks intentional, never like a
  failure.
- **Offline:** the same page from cache; pictures show the shipped placeholders. Planned, not
  built: one line, « Vous êtes hors ligne. Les images reviennent avec la connexion. » / "You’re
  offline. Pictures come back when you reconnect."
- **Loading:** skeleton shelves and tiles at their final size, so nothing jumps.
- **Basic:** all of the above. **Advanced adds:** nothing.

### Catégories / Categories

- **Purpose:** browse by what an app is for.
- **Content:** ten entries in the sidebar, each an icon, a name and the number of apps it holds;
  the same ten are tiles on Découvrir:

  | FR | EN | From the freedesktop categories |
  |---|---|---|
  | Internet | Internet | Network, WebBrowser |
  | Communication | Communication | Chat, Email, InstantMessaging, VideoConference |
  | Bureautique | Office | Office, WordProcessor, Spreadsheet |
  | Photo et dessin | Photos & drawing | Graphics |
  | Musique et son | Music & audio | Audio |
  | Vidéo | Video | Video, AudioVideo |
  | Jeux | Games | Game |
  | Apprendre | Learning | Education, Science |
  | Développement | Development | Development |
  | Utilitaires | Utilities | Utility, Accessibility |

  The editorial `category` wins; an app with no mapped category is only reachable by search.
- **Primary action:** open a category.
- **Empty / offline / loading:** never empty (the list is fixed); offline changes nothing; the
  counts come from the local catalog.
- **Basic:** the ten entries. **Advanced adds:** nothing.

**Category page.** Header with the category's name and its count (« Vidéo · 91 apps »), and
on one line to its right the tools: the sort menu, « Filtres » and, only when the catalog holds a
pick, the « Choix de Hyprnux » switch. A filter that is on is a removable chip under the title, and the
count becomes « 14 résultats » / "14 results". Below, every app of the category as cards: icon,
name, a two-line summary, the licence and « Installer » / « Ouvrir ». The default sort is A–Z.
Primary action: open an app. Empty: « Aucune app dans cette catégorie pour l’instant » / "No apps
in this category yet", without a link (the link to Sources when a manager is absent is planned);
when filters hide everything, the « Aucun résultat » panel (see Recherche). Offline and loading as Discover.
Advanced adds each card's source.

### Tri et filtres / Sort and filters

One toolbar on one line, on every list (a category page, a search): no second bar.

- **Sort menu.** « Trier : A–Z » / "Sort: A–Z". Choices: « Pertinence » / "Relevance"
  (searches only, and their default), « Mises à jour récentes » / "Recently updated" (the
  package's build date), « A–Z » (always available, and it breaks every tie). A category
  page defaults to A–Z.
- **Filters window.** « Filtres » opens a floating panel with « Réinitialiser » / "Reset" and
  « Terminé » / "Done"; its button shows how many filters are on. Escape closes it and focus
  returns to the button.

  | Filter | Shown | Basic | Advanced |
  |---|---|---|---|
  | « Choix de Hyprnux » / "Hyprnux picks" (a toggle in the toolbar, with the tooltip « Une recommandation de l’équipe Hyprnux, rien de plus » / "A recommendation from the Hyprnux team, nothing more") | only when the catalog holds a pick; off by default; on, a removable chip under the title | yes | yes |
  | « Libre uniquement » / "Free software only" | always | yes | yes |
  | « Source » (a chip per active source, with its count) | when more than one source is active | no | yes |

  Planned, not built: « Masquer les apps déjà installées » / "Hide apps I already have",
  « Isolée » / "Sandboxed" (shown when Flatpak is managed, greyed with its reason when it is
  off) and « Éditeur vérifié » / "Verified publisher" (when Flathub is active).

- **Polarity.** Every filter is off by default and narrows when on; with all filters off,
  nothing is hidden. « Libre uniquement » leaves out an app whose licence is unknown and says
  so under the label (« 12 sans information » / "12 with no information").
- **Chips.** A filter that is on becomes a removable chip under the title; the last chip,
  « Ajouter un filtre » / "Add a filter", opens the Filters window (on a search only, today).
  Backspace or Delete on a
  chip removes it and focus moves to the next one.
- **Session.** Sort and filters last as long as the session, and are never written to a file.
  On Back or Forward, the state kept in the history entry wins: the person finds the view they
  left, unchanged. The session's shared state serves only a new navigation to a page: one state
  for all category pages, another for the search.
- **Popularity.** A « Populaires » sort, popularity tiers on cards and a « Popularité » box on
  the app page are shown only when a verified, signed per-app figure exists. None exists
  today, so none is shown; hence the A–Z default. Discover's « Populaires » shelf is an
  editorial list in the signed editorial data, not a figure. The store never counts what
  people look at or install.

### Recherche / Search

- **Purpose:** find a known app, or an app for a job, as fast as typing.
- **Content:** a header « Résultats pour « montage » · 6 résultats » with the sort menu (default
  « Pertinence »), « Filtres » and the removable chips (see « Tri et filtres »). Results as you
  type, one row per app: icon, name, one line, the licence as a badge and « Installer » /
  « Ouvrir ». Apps first, then « Outils » / "Tools", then « Plus de résultats » / "More
  results" folded (system components and items without details). Installed apps say so on
  their row. Under the chips, when a filter hides results, a link such as « Sans le filtre
  Libre : 12 résultats » / "Without the Free filter: 12 results".
- **Primary action:** Enter opens the first result.
- **No result:** never a dead end; the page always offers a way on.
  - *With filters on:* a panel « Aucun résultat avec ces filtres » / "No result with these
    filters" says which filters apply, then one button per removable filter with the count it
    would give (« Sans « Libre » : 1 résultat » / "Without “Free”: 1 result"), then up to three
    apps from the widest of those. The counts are computed on the computer.
  - *Without filters:* « Aucune app trouvée pour « … » » / "No apps found for “…”", a hint
    line and « Parcourir les catégories » / "Browse categories". Planned, not built: a
    spelling suggestion and, when a manager is absent, « Plus d’apps avec d’autres sources » /
    "More apps from other sources" (opens Sources).
- **Typo suggestion** (planned, not built): when the typed words find nothing and a correction does,
  the corrected
  results show at once under « Résultats pour « gimp » · Rechercher plutôt « gipm » » / "Showing
  results for “gimp” · Search for “gipm” instead". When the typed words find little and a
  correction finds more: « Vouliez-vous dire « gimp » ? » / "Did you mean “gimp”?" above the
  results.
- **Offline:** search works on the local catalog; nothing changes.
- **Loading:** while the catalog is first built, skeleton rows and « Préparation de la
  boutique… » / "Getting the store ready…"; later searches are instant.
- **Basic:** apps and tools; system components only on an exact name. **Advanced adds:** each
  result's source; the Advanced filters. « Applications de la communauté (AUR) » /
  "Community apps (AUR)" come last under their own heading, with the community badge, when
  the AUR is on (Basic and Advanced); Advanced also shows them when they are only seen
  (`sources.aur.browse`).

### Fiche d'application / App page

- **Purpose:** decide, then install, open or update one app.
- **Content, top to bottom:**
  1. A label next to Back names the page the person came from (« Vidéo » / "Video", the
     screen's own title).
  2. Banner: a gradient drawn from the icon's color, with the app's own icon, its name, the
     developer, the summary and the main button.
  3. Under the button, « Source : Applications du système (pacman) » / "Source: System apps
     (pacman)" and the size. Right
     after the source line, only when editorial content picks the app, « Choix de Hyprnux » /
     "Hyprnux pick" and its sentence « Une recommandation de l’équipe Hyprnux, rien de plus », in
     Basic and Advanced: the slot a seal would take, and the card's first badge. Only
     when the app has at least two offers, « Une autre source » / "Another source" follows and
     opens the choice of offer, one row each with its source, a safety line and its size; never
     with one source alone. One safety line per offer, worked out from real data (« Signature
     vérifiée à l’installation » / "Signature checked when installing" only when the repository
     requires signatures, never naming who signed;
     « Isolée du reste de l’ordinateur » / "Runs in a sandbox"; « Peut voir tous vos
     fichiers » / "Can see all your files").
  4. « À propos » / "About": the description, folded after a few lines; « Installe aussi Calc,
     Impress… » / "Also installs Calc, Impress…" when one install brings several apps;
     add-ons.
  5. « Informations » / "Information": developer, version, licence, source, category.
  6. « Aperçus » / "Screenshots": absent while the app has no screenshot.
  7. « Du même genre » / "Similar apps": three rows.
  8. The "…" menu: « Désinstaller » / "Remove", « Ranger dans le système » / « Montrer parmi mes
     applications », « Copier le lien » / "Copy link".
  Built so far: the banner, the main button with « Retirer » beside it on an installed app,
  « À propos », « Informations » and « Du même genre ». Planned, not built: the "…" menu,
  « Aperçus », « Installe aussi… » and the folded description.
- **Source choice:** the preselected offer follows the source order, and an installed one always
  wins. Choosing another source for an installed app warns: « Passer à Flathub désinstalle la
  version actuelle. » / "Switching to Flathub removes the current version."
- **Primary action:** one button that follows the app's state: « Installer » / "Install",
  « Ouvrir » / "Open", « Mettre à jour » / "Update", or the running job's phase with its progress.
  Remove is never the primary action.
- **Not shown:** no popularity tier or « Popularité » box unless a verified, signed per-app
  figure exists (none today), and no seal of approval; « Choix de Hyprnux » says only that
  Hyprnux recommends the app. « Validé », "validated", a seal or "certified" appear nowhere in
  v1, at any level: `--check-locales` refuses them.
- **Empty (no details for this app):** name, icon, the main button and « Les détails de cette app
  manquent » / "This app’s details are missing".
- **Needs an absent manager:** the main button reads « Nécessite Flatpak » / "Needs Flatpak" and
  opens that manager's card in Sources.
- **Unknown app (deep link):** « Cette app n’est pas disponible ici » / "This app isn’t
  available here" with a search for its id.
- **Offline:** cached images or placeholders; pressing the main button opens the review, which
  says « Vous êtes hors ligne. » / "You’re offline." with Retry before any password.
- **Loading:** skeleton banner and sections; the main button appears only once its state is known.
- **Basic:** as above. **Advanced adds:** the technical sheet per offer (source, name, version,
  license, sizes, maintainer, what it needs and what needs it, files, install reason), the offers
  side by side, the repository in « Informations », Flatpak permissions (the four warning lines,
  the bus names, features and persistent folders as raw values), the Community app review.

### Installées / Installed

- **Purpose:** see, open and remove what the person has.
- **Content:** first « Installées récemment » / "Recently installed", a short row of the last
  few apps installed, newest first, shown only when there are some. Then a list of rows grouped
  « Applications », then « Outils » / "Tools", by name; each row has the icon, name, size,
  « Fourni avec Hyprnux » / "Came with Hyprnux" when true, and « Ouvrir » / "Open". At the
  bottom: « Voir les composants du système (214) » / "See system components (214)".
  Planned, not built: « Fourni avec Hyprnux » on a row; « Ouvrir » starts the app when it has something to start, and says « Installé » when it has not (a terminal app, a tool with no launcher).
- **Primary action:** none on the page; each row's « Ouvrir » is its one button, the row itself
  opens the app page.
- **Empty:** « Vous n’avez encore installé aucune app » / "You haven’t installed any apps yet"
  with « Découvrir des apps » / "Discover apps".
- **Offline:** unchanged, everything is local.
- **Loading:** skeleton rows.
- **Basic:** apps and tools, the badges, the system link. **Advanced adds** (built so far: the
  detail of the system update's action panel, under « Mettre à jour le système »; planned: each
  row's source, install reason, apps installed from a file, sort by size or date). A row's package
  name is shown at both levels, as the card's caption.

**Composants du système / System components** (sub-page, Back returns to Installées). Groups:
« Polices » / "Fonts", « Pilotes » / "Drivers" (a link from the drivers to the hardware tool is planned, not built),
« Environnements d’exécution » / "Runtimes", « Bibliothèques et outils » / "Libraries and tools",
« Autres composants » / "Other components". A row opens its page. Read-only in Basic; no primary
action. Advanced adds install and remove, leftover configuration files and cleanup (planned: the
page is read only at both levels today).

### Mises à jour / Updates

- **Purpose:** keep the computer up to date in one click, and know what that click does.
- **Content:**
  - news banner when a system news item needs attention;
  - « Mise à jour du système · 350 Mo » / "System update · 350 MB", with one sentence: « Corrections
    de sécurité et améliorations. Vous pouvez continuer à travailler pendant ce temps. » /
    "Security fixes and improvements. Keep working while it runs." Then « Mettre à jour »,
    « Voir les détails » / "See details", and « Redémarrage nécessaire » / "Restart needed"
    when known;
  - one row per app updated on its own (Flatpak, Snap, AppImage), each with « Mettre à jour »;
  - « Applications de la communauté » / "Community apps" when that source is on, run after the
    system.
- **Built so far:** « Tout mettre à jour » with what it covers in one line; the apps that update
  with the system, one line each and no button; the community apps with their own
  « Mettre à jour »; the system folded to « Voir les composants (N) ». Planned, not built: the
  system update card with its size and details page, the news banner, the restart line, one row
  per Flatpak, Snap or AppImage app, and the low-battery and other-update states.
- **Primary action:** « Tout mettre à jour » / "Update everything", in the page header, in the
  order above.
- **Empty:** « Votre ordinateur est à jour » / "Your computer is up to date".
- **Offline:** the last known list and « Vous êtes hors ligne » / "You’re offline";
  buttons say so before any password; a failed check never clears the last good list.
- **Loading:** « Recherche de mises à jour… » / "Checking for updates…" over the last known list.
- **Other states:** another update running (« Une autre mise à jour est en cours. »), low battery
  (« Branchez votre ordinateur d’abord » / "Plug in your computer first", with « Mettre à jour
  quand même » / "Update anyway").

**Détails de la mise à jour du système / System update details** (sub-page; planned, not built).
Basic: what it
brings in plain words (« Inclut Firefox, LibreOffice et 212 composants du système » / "Includes
Firefox, LibreOffice and 212 system components"), the download size, whether a restart or log out
is needed, the news items' titles. Advanced adds every component with its old and new version,
the full news items, the exact command, and a link to the history in Activité.

### Sources

**As built:** the sidebar's foot entry and the `sources` deep link open it.

- « Sur cet ordinateur » / "On this computer": the sources detected as present, one line each
  (« Applications du système (pacman) », « Communauté », « Flatpak »); « Recherche des
  sources… » until the detection answers.
- « Ajouter une source » / "Add a source": only what the store adds itself, today Flatpak, while
  it is absent and the system's apps can be installed. Same words and button as the Flathub card
  (« La Boutique installe Flatpak et ajoute Flathub pour vous. », « Activer Flatpak »), same
  review, same install, then Flathub. Offered even when the card's answer was kept (Flathub added,
  then Flatpak removed). Otherwise « Rien à ajouter pour l’instant. ».
- « Pour choisir vos sources : Réglages › Sources » as plain text, then « Gérer les sources »,
  which opens Settings on that page; no button when Settings is not installed.
- **Advanced adds** « Autres sources »: Snap (not offered here: system setup the store does not
  do), apt (not on this system), AppImage (later), and under Flatpak's offer what the install does.
  Basic names no other manager.

The design below is the target; what it adds beyond the list above is planned.

- **Purpose:** say where apps come from, and get more of them.
- **Content:**
  - one card per source present on this computer: « Applications du système (pacman) » / "System
    apps (pacman)", « Flathub », « Applications de la communauté »… Each says what it brings and
    costs in one sentence and its state: « Activée » / "On", « Désactivée » / "Off", « Défini
    par votre administrateur » / "Set by your administrator". Flatpak without Flathub offers
    « Ajouter Flathub » / "Add Flathub" (after consent);
  - « Ajouter une source » / "Add a source": one card per manager this computer can add
    (Flatpak, Snap, AppImage support), each with one sentence and « Ajouter » / "Add", which opens
    the review of an ordinary planned install;
  - « Gérer les sources » / "Manage sources", which opens Settings.
- **Primary action:** « Gérer les sources » in the page header. Each Ajouter card has its own
  secondary button.
- **Empty:** never: the system's own source is always there.
- **Offline:** unchanged; Ajouter says « Vous êtes hors ligne » in its review.
- **Loading:** skeleton cards while detection runs.
- **Basic:** present sources, addable managers, one line when the administrator manages some
  (« Certaines sources sont gérées par votre administrateur. »). **Advanced adds:** each source's
  manager, its repositories or remotes, the Flatpak scope, sources the administrator blocked,
  managers this system cannot use (apt) with the reason.

### Activité / Activity

- **Purpose:** follow what is running, and what just finished.
- **Content:** the running job with its phase (« Téléchargement… » / "Downloading…",
  « Finalisation… Ne pas éteindre l’ordinateur. » / "Finishing… Don’t turn off the computer.")
  and progress; the queue (« En attente » / "Waiting"); the jobs finished in this session, each
  with one sentence and one action (« Réessayer », « Voir le nouveau plan »; « Redémarrer » is planned).
- **Primary action:** the running job's « Annuler » / "Cancel" while it can be cancelled, else
  the latest result's action.
- **Empty:** « Rien en cours » / "Nothing in progress" with a link to Mises à jour.
- **Offline:** a waiting job says « En attente de connexion » / "Waiting for a connection".
- **Loading:** none: jobs are in memory.
- **Basic:** as above, « Voir les détails » on each job. **Advanced adds:** the live output, the
  log of each finished job, the exact commands, and, planned, the history of past sessions.

**Activity indicator**, in the header: shown while a job runs or a result waits; it opens
Activité. A job that failed, or that waits for the password, keeps it visible until the person has
seen it: a persistent state that opens the recent activity. Its state is carried by an icon and a
label as well as color, it is reachable by keyboard, and it is what the closing dialog points to
while an update is at its critical step.

**Review sheet** ("Avant de continuer" / "Before you continue"), over any page: what changes in
plain words, the download size, « Votre mot de passe peut vous être demandé » / "You may be
asked for your password.", « Redémarrage nécessaire » when known. One primary button repeating the
verb (« Installer »). An offer from Community apps (AUR) is badged « Communauté, non vérifiée par Hyprnux » /
"Community, not checked by Hyprnux" on its card and its page; the AUR review warns in its own words. Advanced adds every component with its version and each step's
command.
« Continuer en arrière-plan » / "Continue in the background" closes it; the job continues in Activité.

### First launch and welcome states

There is no wizard. The first launch opens Découvrir. Planned, not built, except the Flathub card
(built with Flatpak support): the other welcome cards below; today only « Les détails de cette app
manquent » (on a page) and the preparing skeleton exist. At most one welcome card shows at the top
of Découvrir at a time, dismissible, in this order:

| State | What shows | Action |
|---|---|---|
| Catalog being built (first run) | Discover's skeletons and « Préparation de la boutique… » | none; never an empty store |
| App details missing (no AppStream data) | a card: « Les détails des apps manquent » / "App details are missing" | « Installer » (one review) |
| Pictures from the internet unanswered | « Afficher les captures d’écran depuis Internet ? Les sites qui les hébergent sauront quelles apps vous regardez. » / "Show screenshots from the internet? The sites that host them will know which apps you look at." | « Afficher » / "Show", « Pas maintenant » / "Not now" |
| Flatpak installed, Flathub not added, no answer yet | « Plus d’apps avec Flathub » / "More apps with Flathub", two buttons: « Ajouter Flathub (recommandé) » / "Add Flathub (recommended)" and « Pas maintenant » / "Not now" | « Ajouter Flathub (recommandé) » adds Flathub for the person (nothing is added before it); « Pas maintenant » records « no » and runs nothing |
| Flatpak not installed | nothing: no card, no source shown in Basic, no error (the same as any absent manager) | none |
| No editorial data | Discover shows the category tiles only, no card | |
| Offline from the start | the offline line of Discover, no card | |

**The Flathub card** (copy to settle, English and French, plain words: never "remote", « dépôt » or
« paquet » in Basic):

- Title « Plus d’apps avec Flathub » / "More apps with Flathub". Body: « Trouvez des milliers d’apps
  en plus, directement dans la Boutique. » / "Find thousands more apps, right here in the Store.",
  then a line saying Hyprnux does not check them. In Pro and Enterprise it adds that they are not
  held back 7 or 30 days like system updates. When Flathub is already there for the whole computer,
  the body says so and that adding it for the person lets them install without a password.
- Two buttons, no box: the main one, « Ajouter Flathub (recommandé) », adds Flathub; « Pas
  maintenant » means « no »: the card is gone for good and Advanced keeps « Ajouter Flathub ».
  Escape, the close button or a crash adds nothing and the card comes back at the next launch.
  Basic does not say for whom the apps are added; Advanced does (next line).
- Advanced adds one line under the body: what is added, and from which file, for the user only. It
  draws no « Autres sources » / "Other sources" link: the Sources screen is reached from the
  sidebar's foot, and from the card this link is not built.
- A failure keeps the card with « Flathub n’a pas pu être ajouté. Vous pouvez réessayer. », which
  says nothing about what was changed: the remotes are read once more first, and if Flathub is
  there the add counts as done. A source that does not read back as Flathub says so and reads no
  catalog. Nothing is swallowed.
- The card is the same in every edition: Flatpak is not locked in Pro or Enterprise, only the
  note differs. The edition is read from `VARIANT_ID` in `os-release`. The administrator's lock on the Flatpak source removes it. It never appears for an
  absent `flatpak`, and not in a debug build (except `--qa-flathub`).
- An app already installed for the whole computer is listed « Pour tout l’ordinateur » with no
  Remove and no Update. Nothing visual here is done until a maintainer has validated it on screen.

The toolbox is outside these screens: it has no sidebar entry and no card on Découvrir until its entry point is designed, and its `toolbox` deep link stays reserved and opens no page.

## 4. Applications and system components

Every App has one kind: application, tool or system component (`catalog-model.md`).

| Place | Applications and tools | System components |
|---|---|---|
| Découvrir, Catégories, category pages | yes | never |
| Recherche | main results | « Plus de résultats », folded; Basic shows them only on an exact name |
| Installées | the list (tools in their own group) | only the count, in the link |
| Composants du système | never | the grouped list |
| Mises à jour | their own rows when updated on their own | inside « Mise à jour du système », listed only in its Détails |
| App page | full page | the same page, with « Composant du système » / "System component" and no Remove in Basic |

**Moving an item** (planned, not built: no « Ranger dans le système », no « Rangé par vous », no
Undo toast). The automatic sorting is sometimes wrong, so the person can correct it:

- On an app page, in the "…" menu, and on a row of Installées or Composants du système, in its
  "…" menu: « Ranger dans le système » / "Move to system components" for an app, « Montrer parmi
  mes applications » / "Show with my apps" for a component.
- The item moves at once; a toast says « Rangé dans le système » / "Moved to system components"
  with « Annuler » / "Undo" (before toasts exist, one line on the page with the same Undo).
- The choice is the person's, kept per app in the store's own state, and wins over the
  automatic sorting from then on, through updates included. A moved item shows « Rangé par vous »
  / "Moved by you" where it now sits, with the reverse action.
- Moving changes where an item shows, never what it is: removing a component that something
  needs still goes through the review, which says what needs it.
- Advanced adds why the store sorted it (« Classé automatiquement : aucune fenêtre à ouvrir » /
  "Sorted automatically: nothing to open").

## 5. Keyboard and focus

- **Order:** the search field and the sidebar entries, then the header (Back, Forward, activity), then the page,
  top to bottom, left to right. Window controls are mouse-only. A card is one Tab stop: Enter
  opens its page, where the main button is (the pill is a pointer shortcut to the same review).
  A list row is two stops: the row, then its button.
- **Keys:** `/` or Ctrl+K or Ctrl+F focus the search; Escape clears the search, then returns to
  the page before it; arrows move in grids and shelves; Enter opens; Alt+← and Alt+→ (and the
  mouse's back and forward buttons) walk the history; Ctrl+1 to Ctrl+3 open Découvrir, Mises à jour and
  Installées; F5 checks for updates on Mises à jour; Escape closes a sheet or dialog, focus
  returning to what opened it. Planned, not built: F5, the mouse's back and forward buttons and
  `?`.
- **After a navigation** focus goes to the page's first control; after Back, to the item that was
  opened.
- **Focus is always visible** (the focus ring), states are never shown by color alone, and
  targets are at least 40 px. Advanced adds `?` for the list of shortcuts (planned).

## 6. Screens and components

Legend: **E** exists in hyprnux-ui; **A**, **B**, **C**, **D** are generic primitives to add to
hyprnux-ui, by lot; **L** is local to the store, built from the others. Each component's exact
role and contract are in `ui-needs.md`, which wins where the two differ.

| Screen | E (hyprnux-ui) | Add | L (store) |
|---|---|---|---|
| Window and navigation | `app_shell_composed`, `sidebar_draggable`, `sidebar_rail`, `nav_item`, `nav_item_rail`, `nav_section`, `icon_button`, `search_field`, `circular_progress`, chrome controls | `nav_item` count, `icon_button` badge, `search_field` with an id (A), `search_suggestions` (C), a sidebar header slot and tinted entries (D) | header row, history stack, activity indicator |
| Découvrir | `page_with` (wide), `group_header_trailing`, `themed_scrollable_horizontal`, `tile_grid`, `card`, `link_button`, `app_icon_fallback`, `app_icon_loading`, `alert` | `app_card`, `install_button`, `skeleton`, `reflow_grid` (A), `remote_image` (B), Poster `app_card` (D) | shelf, welcome card |
| Catégories, category page | `tile_grid`, `tile_grid_placeholder`, `empty_state`, `menu_button` | `app_card`, `skeleton`, `source_badge`, `reflow_grid` (A), `windowed_grid` (C), `list_header`, `removable_chip`, `popover_panel`, `menu_trigger`, `toggle_pill`, Feature `app_card` (D) | category icons table, filter state |
| Recherche | `search_field`, `disclosure`, `group_header_trailing`, `link_button`, `empty_state` | `app_card`, `skeleton`, `source_badge` (A), `search_suggestions`, `windowed_grid` (C), `list_header`, `removable_chip`, `popover_panel`, `menu_trigger` (D) | typo line, ranking |
| Fiche d'application | `page_with` (wide), `button`, `menu_button`, `option_picker`, `caption_with_icon`, `disclosure`, `key_value`, `tooltip`, `info_tooltip` | `install_button`, `source_badge`, `skeleton` (A), `remote_image`, `gallery` (B), `rich_text`, `toast` (C), tint from an icon (D) | source selector, safety line, technical sheet, offers comparison |
| Installées, Composants du système | `list_row_pressable_with`, `grouped_list`, `group_header`, `sub_page_header`, `menu_button`, `empty_state`, `link_button` | `app_card` tile and row, `source_badge`, `skeleton` (A), `toast`, `windowed_grid` (C) | |
| Mises à jour, Détails | `page_with` (actions), `list_row_with`, `alert`, `button`, `link_button`, `sub_page_header`, `key_value`, `spinner_animated` | `install_button`, `source_badge`, `skeleton` (A), `rich_text` (C) | system update card, news banner |
| Sources | `page_with` (actions), `card`, `status_indicator`, `button`, `link_button`, `confirmation_dialog` | `source_badge`, `skeleton` (A) | source card, manager card |
| Activité | `list_row_with`, `progress_bar`, `progress_bar_indeterminate`, `disclosure`, `empty_state` | `install_button` (A), `toast` (C) | job row, log view |
| Review sheet, consent | `side_sheet`, `side_sheet_header`, `dialog`, `dialog_actions`, `modal_overlay_maybe`, `action_bar`, `key_value` | `source_badge` (A) | change summary |

**What to add to hyprnux-ui, deduplicated, by lot:**

- **Lot A, browsing (first phase: read-only browsing).**
  - `app_card`: icon, title, one line, a row of badges, an optional trailing control; tile and
    row layouts; one Tab stop; a dimmed form.
  - `install_button`: Idle, Working (progress or indeterminate, with a phase label), Done,
    Failed; full and compact (the quiet pill on cards); labels through `_with_labels`.
  - `source_badge`: a small neutral badge with an optional icon and label, used for sources,
    sizes, « Fourni avec Hyprnux » and « Rangé par vous ».
  - `skeleton`: line, block and circle placeholders at final size, with a pulse that reduce
    motion stops.
  - `nav_item` with a trailing count, and `icon_button` with a badge (the Updates count, the
    activity indicator), as siblings.
  - `reflow_grid`: a plain grid of any elements that reflows with the width (`tile_grid` is a
    picker of selectable tiles, not a card grid).
  - `search_field` with an id, so the search keys can focus it.
- **Lot B, rich pages (editorial phase).**
  - `remote_image`: a caller-given image with Loading, Loaded and Failed, a fixed ratio, rounded
    corners and a placeholder; no network inside.
  - `gallery`: a screenshot strip and a viewer (arrows, Escape, focus kept inside).
- **Lot C, polish and scale (editorial phase, or earlier if a large catalog needs the grid).**
  - `toast`: a stack of at most three, with one action such as Undo.
  - `rich_text`: a restricted text subset (paragraphs, lists, emphasis, code, http(s) links the
    app opens), never HTML.
  - `search_suggestions`: a list under a search field, in sections, keyboard-driven.
  - `windowed_grid`: a grid and list that draw only what is visible, for 20 000 items.
- **Lot D, lists, filters and the sidebar.**
  - `removable_chip`, `popover_panel`, `menu_trigger`, `toggle_pill`, `list_header`: the sort
    and filter toolbar, its chips and its Filters window.
  - A sidebar header slot and tinted entries with a count; `toggle` with an « Avancé » tag.
  - The Feature and Poster forms of `app_card`, and a tint drawn from the app's icon with text
    kept readable.

Lots A, B and D have landed in hyprnux-ui; lot C is open (`ui-needs.md` says which names). The
store keeps no local stand-in module, and `windowed_grid` is `virtual_grid`.

## 7. Choices made

Each choice below was weighed against the alternatives listed, which stay possible later.

1. **Navigation layout.** Options: a sidebar led by the search field, then Découvrir, Mises à
   jour, Installées, the ten categories with their counts, and Sources at the bottom; top tabs
   over a full-width page; a sidebar whose Catégories entry unfolds the ten categories.
   **Chosen: the sidebar with the categories listed.** It matches every Hyprnux app and the
   rail mode, and a category is one click away without a page of tiles in between.
2. **Where the search field sits.** Options: in the header next to Back and Forward; at the top
   of the sidebar. **Chosen: the top of the sidebar**, and the header in rail mode, where it
   stays a full field with room for suggestions. `/`, Ctrl+K and Ctrl+F are unchanged.
3. **How an app page opens.** Options: a full page in the history; a side sheet over the list.
   **Chosen: a full page.** Banners and screenshots need the width, one app page leads to
   another, and Back must work like a browser's.
4. **Where Activité lives.** Options: an indicator in the header, shown while a job runs or a
   result waits, that opens the Activité page; a permanent sidebar entry. **Chosen: the
   indicator.** Most of the time nothing runs, and an always-there entry would be empty. A failed
   job, or one waiting for the password, keeps it visible until seen.
5. **Install from a card.** Options: a quiet install pill on every card, which opens the same
   review as the app page; cards that only open the page. **Chosen: the pill.** People
   who know what they want save a step, and the review still shows what will happen before
   anything changes. The pill follows the app's state and never installs by itself.
6. **Sort and filters.** Options: one toolbar line on the page with removable chips under the
   title; a second bar of filters; a permanent filter column. **Chosen: the one line.** It
   takes no room from the apps, works the same on a category and on a search, and every filter
   that is on stays visible and removable. A list never ends empty: it offers to widen.
7. **Popularity.** Options: a ranking from a public counter, shown as it is; a ranking from a
   verified, signed table; none. **Chosen: only signed data.** Today that is the editorial
   « Populaires » list, which the editors build from public figures and ship signed; no sort
   or per-app figure. Public
   counters measure different machines and cannot be compared, and the store sends nothing
   about what a person looks at.
