//! Every catalog key the code uses, as typed constants.
//!
//! [`Key`] can only be built here, so a view cannot translate a string
//! literal by accident: it has to name a constant, and the constant has to
//! be listed in `locales/en.json` (the tests and `--check-locales` hold the
//! two lists equal, in both directions). Adding a string is three steps:
//! one line in [`keys!`] below, then the English and French text.
//!
//! The path also says who sees the string: under an `advanced` or `detail`
//! segment it is Advanced, anywhere else Basic, where `--check-locales`
//! refuses the technical words ([`super::wording`]). A constant is named
//! after its whole path, `advanced` included: `store.plan.advanced.chosen.key`
//! is `PLAN_ADVANCED_CHOSEN_KEY`, so a name tells who sees the string. A test
//! holds every name to its path.

/// A catalog key. The field is private on purpose: see the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key(&'static str);

impl Key {
    /// The dotted key path (`store.nav.discover`).
    pub const fn path(self) -> &'static str {
        self.0
    }
}

/// Defines each constant and [`ALL`] from one list, so the two cannot
/// drift apart.
macro_rules! keys {
    ($($(#[$doc:meta])* $name:ident = $path:literal;)*) => {
        $($(#[$doc])* pub const $name: Key = Key($path);)*

        /// Every key the code uses, in declaration order.
        pub const ALL: &[Key] = &[$($name),*];

        /// Every constant's name with its key, for the naming test.
        #[cfg(test)]
        const NAMED: &[(&str, Key)] = &[$((stringify!($name), $name)),*];
    };
}

keys! {
    /// The app's name; the window title is `Hyprnux ` followed by it.
    APP_TITLE = "store.app.title";
    /// An app page for an id the catalog does not hold.
    APP_UNAVAILABLE = "store.app.unavailable";
    /// An app page: its sections (About, Information, Similar apps).
    APP_ABOUT = "store.app.about";
    APP_INFO = "store.app.info";
    APP_SIMILAR = "store.app.similar";
    /// The line under the main button: `{{source}}` is the source's name, and
    /// for pacman Basic's own words for it.
    APP_SOURCE = "store.app.source";
    APP_SOURCE_PACMAN = "store.app.source_pacman";
    /// The choice between the offers of an app, shown only when it has two
    /// or more.
    APP_OTHER_SOURCE = "store.app.other_source";
    /// Basic's word for the AUR as a source.
    APP_SOURCE_COMMUNITY = "store.app.source_community";
    /// The source of an app a Flatpak remote other than Flathub offers alone
    ///: `{{source}}` is the source's name, `{{remote}}` the
    /// remote's own.
    APP_SOURCE_FROM_REMOTE = "store.app.source_from_remote";
    /// The choice of an app the AUR offers too, in place of « Une autre
    /// source »: its label and Basic's names of the two versions. Advanced
    /// names the repository instead.
    APP_VERSION_LABEL = "store.app.version.label";
    APP_VERSION_OFFICIAL = "store.app.version.official";
    APP_VERSION_COMMUNITY = "store.app.version.community";
    /// Basic's name of Flathub's version of an app the repositories have
    /// too.
    APP_VERSION_FLATHUB = "store.app.version.flathub";
    /// Under a choice of offers, one line per offer: `{{name}}`
    /// is the offer's name in the choice, `{{about}}` what it is, in a few
    /// plain words, by source (Flathub's says who checked it).
    APP_VERSION_ABOUT_LINE = "store.app.version.about.line";
    APP_VERSION_ABOUT_OFFICIAL = "store.app.version.about.official";
    APP_VERSION_ABOUT_COMMUNITY = "store.app.version.about.community";
    APP_VERSION_ABOUT_FLATHUB = "store.app.version.about.flathub";
    APP_VERSION_ABOUT_FLATPAK = "store.app.version.about.flatpak";
    APP_ADVANCED_VERSION_OFFICIAL = "store.app.advanced.version.official";
    /// The main button of an installed app while another version is shown.
    APP_SWITCH = "store.app.switch";
    /// The question before a change of version (`{{name}}` is the app's
    /// name): to the official version, the app is removed first; to the
    /// community's, only once that version is prepared and checked.
    SWITCH_TITLE = "store.switch.title";
    SWITCH_BODY_COMMUNITY = "store.switch.body_community";
    SWITCH_BODY_OFFICIAL = "store.switch.body_official";
    SWITCH_CONTINUE = "store.switch.continue";
    SWITCH_CANCEL = "store.switch.cancel";
    /// The line over the page once a change of version ended without the
    /// other version: nothing was removed, the removal did not finish, or
    /// the app was removed and not replaced (the community's version is
    /// then prepared again by a new Install).
    SWITCH_END_KEPT = "store.switch.end.kept";
    SWITCH_END_STOPPED = "store.switch.end.stopped";
    SWITCH_END_NOT_REPLACED_OFFICIAL = "store.switch.end.not_replaced_official";
    SWITCH_END_NOT_REPLACED_COMMUNITY = "store.switch.end.not_replaced_community";
    /// The safety line: shown only when the repository's `SigLevel` makes
    /// pacman refuse a package no fully trusted key signed. It never names
    /// who signed: a key the computer trusts is not always the distribution's.
    APP_SIGNATURE = "store.app.signature";
    /// Advanced adds how that is known.
    APP_ADVANCED_SIGNATURE = "store.app.advanced.signature";
    /// An app the catalog may hold twice (a Flathub app and a
    /// system app of the same name and website), never merged: `{{id}}` is
    /// the other app's id.
    APP_ADVANCED_SUGGESTION = "store.app.advanced.suggestion";
    /// Shown instead of About when the app has no description.
    APP_DETAILS_MISSING = "store.app.details_missing";
    /// The labels of the facts in Information; the license is the one the
    /// packager declared.
    APP_INFO_LABEL_PUBLISHER = "store.app.info_label.publisher";
    APP_INFO_LABEL_VERSION = "store.app.info_label.version";
    APP_INFO_LABEL_LICENSE = "store.app.info_label.license";
    APP_INFO_LABEL_SOURCE = "store.app.info_label.source";
    APP_INFO_LABEL_CATEGORY = "store.app.info_label.category";
    APP_INFO_LABEL_UPDATED = "store.app.info_label.updated";
    /// What the app takes on disk once installed.
    APP_INFO_LABEL_SIZE = "store.app.info_label.size";
    /// The sections of the redrawn pages: the screenshots, and
    /// the short list of the description drawn as tiles.
    APP_SCREENSHOTS = "store.app.screenshots";
    APP_HIGHLIGHTS = "store.app.highlights";
    /// How many screenshots there are, beside « Aperçu » when the row
    /// holds fewer: always two or more. `count`.
    APP_SCREENSHOTS_COUNT = "store.app.screenshots_count";
    /// The quiet button under « Aperçu » that gives the image
    /// consent for this session, while `images.remote` is `ask`.
    APP_SCREENSHOTS_ALLOW = "store.app.screenshots_allow";
    /// The strip of facts under the header: the license as a
    /// word (from the declared license), and the line under the size.
    APP_RIBBON_LICENSE = "store.app.ribbon.license";
    APP_RIBBON_FREE = "store.app.ribbon.free";
    APP_RIBBON_NON_FREE = "store.app.ribbon.non_free";
    APP_RIBBON_OTHER = "store.app.ribbon.other";
    APP_RIBBON_UNSPECIFIED = "store.app.ribbon.unspecified";
    APP_RIBBON_SIZE_NOTE = "store.app.ribbon.size_note";
    /// Advanced: the package and the app's id (the repository is in the source row).
    APP_ADVANCED_INFO_LABEL_PACKAGE = "store.app.advanced.info_label.package";
    APP_ADVANCED_INFO_LABEL_ID = "store.app.advanced.info_label.id";
    /// An app of the AUR's: what the AUR says of it in Information.
    /// `orphan` is the maintainer when it has none.
    APP_ADVANCED_AUR_BASE = "store.app.advanced.aur.base";
    APP_ADVANCED_AUR_VOTES = "store.app.advanced.aur.votes";
    APP_ADVANCED_AUR_POPULARITY = "store.app.advanced.aur.popularity";
    APP_ADVANCED_AUR_MAINTAINER = "store.app.advanced.aur.maintainer";
    APP_ADVANCED_AUR_ORPHAN = "store.app.advanced.aur.orphan";
    APP_ADVANCED_AUR_OUT_OF_DATE = "store.app.advanced.aur.out_of_date";
    APP_ADVANCED_AUR_SUBMITTED = "store.app.advanced.aur.submitted";
    APP_ADVANCED_AUR_UPSTREAM = "store.app.advanced.aur.upstream";
    /// A date as a month and a year (`{{month}}`, `{{year}}`), and the
    /// twelve months' names.
    APP_DATE_MONTH_YEAR = "store.app.date.month_year";
    APP_DATE_JANUARY = "store.app.date.january";
    APP_DATE_FEBRUARY = "store.app.date.february";
    APP_DATE_MARCH = "store.app.date.march";
    APP_DATE_APRIL = "store.app.date.april";
    APP_DATE_MAY = "store.app.date.may";
    APP_DATE_JUNE = "store.app.date.june";
    APP_DATE_JULY = "store.app.date.july";
    APP_DATE_AUGUST = "store.app.date.august";
    APP_DATE_SEPTEMBER = "store.app.date.september";
    APP_DATE_OCTOBER = "store.app.date.october";
    APP_DATE_NOVEMBER = "store.app.date.november";
    APP_DATE_DECEMBER = "store.app.date.december";
    /// The sidebar entries and the titles of their pages.
    NAV_DISCOVER = "store.nav.discover";
    NAV_CATEGORIES = "store.nav.categories";
    NAV_INSTALLED = "store.nav.installed";
    NAV_SYSTEM = "store.nav.system";
    /// The Sources screen: its sidebar entry at the foot and its title.
    NAV_SOURCES = "store.nav.sources";
    /// Updates: the sidebar entry, the three buttons, the counts under them
    /// (plural bases `{{count}}`; the two sentences that join them take the
    /// finished pieces), the sentence that they update together (and its
    /// Advanced why), the two groups and their states.
    NAV_UPDATES = "store.nav.updates";
    UPDATES_ALL = "store.updates.all";
    UPDATES_SYSTEM = "store.updates.system";
    UPDATES_APPS = "store.updates.apps";
    UPDATES_COUNT_APPS = "store.updates.count.apps";
    UPDATES_COUNT_SYSTEM = "store.updates.count.system";
    UPDATES_COUNT_BOTH = "store.updates.count.both";
    UPDATES_ADVANCED_WHOLE = "store.updates.advanced.whole";
    UPDATES_GROUP_APPS = "store.updates.group.apps";
    UPDATES_GROUP_SYSTEM = "store.updates.group.system";
    UPDATES_EMPTY = "store.updates.empty";
    UPDATES_UNKNOWN = "store.updates.unknown";
    UPDATES_SYSTEM_SHOW = "store.updates.system_show";
    UPDATES_SYSTEM_HIDE = "store.updates.system_hide";
    /// The person's Flatpak apps: their button while « Tout »
    /// is the community apps' queue, their group, the note on each line,
    /// and the line when Flatpak could not tell what waits.
    UPDATES_FLATPAK_ALL = "store.updates.flatpak_all";
    UPDATES_GROUP_FLATPAK = "store.updates.group.flatpak";
    UPDATES_FLATPAK_READY = "store.updates.flatpak.ready";
    UPDATES_FLATPAK_UNREAD = "store.updates.flatpak.unread";
    /// The apps installed for everyone: the line when their
    /// list could not be read, and in Advanced the word on each line saying
    /// whose installation it is in.
    UPDATES_FLATPAK_UNREAD_EVERYONE = "store.updates.flatpak.unread_everyone";
    UPDATES_FLATPAK_MINE = "store.updates.flatpak.mine";
    UPDATES_FLATPAK_EVERYONE = "store.updates.flatpak.everyone";
    /// The community apps: their group, its buttons and notes, the note
    /// under Applications (they update with the system), and in Advanced
    /// where the lines come from and the development versions.
    UPDATES_WITH_SYSTEM = "store.updates.with_system";
    UPDATES_GROUP_COMMUNITY = "store.updates.group.community";
    UPDATES_COMMUNITY_ALL = "store.updates.community.all";
    UPDATES_COMMUNITY_ONE = "store.updates.community.one";
    UPDATES_COMMUNITY_SYSTEM_FIRST = "store.updates.community.system_first";
    UPDATES_COMMUNITY_ELSEWHERE = "store.updates.community.elsewhere";
    /// A line « Mettre à jour les apps de la communauté » leaves out:
    /// `{{why}}` is one of the reasons below, a few words.
    UPDATES_COMMUNITY_SKIPPED = "store.updates.community.skipped";
    UPDATES_COMMUNITY_WHY_OTHER_RECIPE = "store.updates.community.why.other_recipe";
    UPDATES_COMMUNITY_WHY_RECREATED = "store.updates.community.why.recreated";
    UPDATES_COMMUNITY_WHY_UNKNOWN = "store.updates.community.why.unknown";
    UPDATES_COMMUNITY_WHY_SYNC_REPO = "store.updates.community.why.sync_repo";
    /// What « Tout mettre à jour » does not include: the community apps the
    /// store did not install, under its button.
    UPDATES_LEFT_OUT_ONLY = "store.updates.left_out.only";
    /// What the system's update alone leaves out: every community app (under
    /// « Mettre à jour le système », or « Tout » with `updates.includeApps` off).
    UPDATES_LEFT_OUT_COMMUNITY = "store.updates.left_out.community";
    UPDATES_COMMUNITY_POINTER = "store.updates.community.pointer";
    UPDATES_ADVANCED_COMMUNITY = "store.updates.advanced.community";
    UPDATES_ADVANCED_DEV_TITLE = "store.updates.advanced.dev_title";
    UPDATES_ADVANCED_DEV_LINE = "store.updates.advanced.dev_line";
    /// The queue of « Tout mettre à jour »: the note under its button (a few
    /// words, each app's review says the rest), its line while it runs, and
    /// each of its ends. The group's button says the `_ELSEWHERE` note
    /// instead of the plain one when it takes apps installed outside the
    /// store.
    UPDATES_QUEUE_NOTE = "store.updates.queue.note";
    UPDATES_QUEUE_NOTE_COMMUNITY = "store.updates.queue.note_community";
    UPDATES_QUEUE_NOTE_COMMUNITY_ELSEWHERE = "store.updates.queue.note_community_elsewhere";
    UPDATES_QUEUE_SYSTEM = "store.updates.queue.system";
    UPDATES_QUEUE_READING = "store.updates.queue.reading";
    UPDATES_QUEUE_APP = "store.updates.queue.app";
    UPDATES_QUEUE_STOP = "store.updates.queue.stop";
    UPDATES_QUEUE_END_FINISHED = "store.updates.queue.end.finished";
    UPDATES_QUEUE_END_SYSTEM_NOT_CONFIRMED = "store.updates.queue.end.system_not_confirmed";
    UPDATES_QUEUE_END_SYSTEM_NOT_OPENED = "store.updates.queue.end.system_not_opened";
    UPDATES_QUEUE_END_SYSTEM_FIRST = "store.updates.queue.end.system_first";
    UPDATES_QUEUE_END_SYSTEM_FAILED = "store.updates.queue.end.system_failed";
    UPDATES_QUEUE_END_LIST_UNKNOWN = "store.updates.queue.end.list_unknown";
    UPDATES_QUEUE_END_SYSTEM_STILL_BEHIND = "store.updates.queue.end.system_still_behind";
    UPDATES_QUEUE_END_APP_NOT_OPENED = "store.updates.queue.end.app_not_opened";
    UPDATES_QUEUE_END_APP_NOT_CONFIRMED = "store.updates.queue.end.app_not_confirmed";
    UPDATES_QUEUE_END_APP_FAILED = "store.updates.queue.end.app_failed";
    UPDATES_QUEUE_END_SYSTEM_MOVED = "store.updates.queue.end.system_moved";
    UPDATES_QUEUE_END_STOP_PRESSED = "store.updates.queue.end.stop_pressed";
    UPDATES_QUEUE_END_INTERRUPTED = "store.updates.queue.end.interrupted";
    UPDATES_QUEUE_END_PASSWORD_KEPT = "store.updates.queue.end.password_kept";
    UPDATES_QUEUE_END_KEPT = "store.updates.queue.end.kept";
    UPDATES_QUEUE_END_EXCLUDED = "store.updates.queue.end.excluded";
    UPDATES_QUEUE_END_UPDATED = "store.updates.queue.end.updated";
    UPDATES_QUEUE_END_NOT_UPDATED = "store.updates.queue.end.not_updated";
    UPDATES_QUEUE_END_THE_SYSTEM = "store.updates.queue.end.the_system";
    /// The toolbar: the history buttons' tooltips and the search field's hint.
    TOOLBAR_BACK = "store.toolbar.back";
    TOOLBAR_FORWARD = "store.toolbar.forward";
    TOOLBAR_SEARCH_PLACEHOLDER = "store.toolbar.search_placeholder";
    /// Installed: the two groups, the empty state, and the link to the system
    /// components (plural: `{{count}}`).
    /// The section of the apps installed last, over the list.
    INSTALLED_RECENT = "store.installed.recent";
    INSTALLED_APPS = "store.installed.apps";
    INSTALLED_TOOLS = "store.installed.tools";
    INSTALLED_EMPTY_TITLE = "store.installed.empty.title";
    INSTALLED_EMPTY_ACTION = "store.installed.empty.action";
    /// Under the apps installed last: open the rest of them, fold them again.
    INSTALLED_RECENT_MORE = "store.installed.recent_more";
    INSTALLED_RECENT_LESS = "store.installed.recent_less";
    /// System components: the five groups, in display order.
    SYSTEM_GROUP_FONTS = "store.system.group.fonts";
    SYSTEM_GROUP_DRIVERS = "store.system.group.drivers";
    SYSTEM_GROUP_RUNTIMES = "store.system.group.runtimes";
    SYSTEM_GROUP_LIBRARIES_AND_TOOLS = "store.system.group.libraries_and_tools";
    SYSTEM_GROUP_OTHER = "store.system.group.other";
    /// Shown when the system components list is empty.
    SYSTEM_EMPTY = "store.system.empty";
    /// Results: the title (`{{query}}`), the groups, the loading line and the
    /// no-result state (`{{query}}`).
    SEARCH_TITLE = "store.search.title";
    /// The line over a search's title, and how many results it has (plural
    /// base: `_one`, `_other`, and `_many` in French).
    SEARCH_OVERLINE = "store.search.overline";
    SEARCH_COUNT = "store.search.count";
    SEARCH_TOOLS = "store.search.tools";
    SEARCH_MORE = "store.search.more";
    /// The header of the AUR's apps among the results, while they are shown
    /// (Basic with the AUR on, Advanced always).
    SEARCH_COMMUNITY = "store.search.community";
    SEARCH_NONE_TITLE = "store.search.none.title";
    SEARCH_NONE_TEXT = "store.search.none.text";
    SEARCH_NONE_BROWSE = "store.search.none.browse";
    /// The pill of a card, by the app's state; `CARD_WORKING` is its tooltip
    /// while a job runs.
    CARD_INSTALL = "store.card.install";
    CARD_OPEN = "store.card.open";
    CARD_UPDATE = "store.card.update";
    CARD_WORKING = "store.card.working";
    /// The first badge of an app of the AUR's, on its card and its page,
    /// and its tooltip: never « vérifié » or « validé » without « non ».
    CARD_COMMUNITY = "store.card.community";
    CARD_COMMUNITY_ABOUT = "store.card.community_about";
    /// « Choix de Hyprnux »: the mark of an app the team picked, on its card
    /// and its page; the toolbar's toggle that keeps only those; and the one
    /// sentence of both, which promises nothing more than a recommendation.
    PICK_LABEL = "store.pick.label";
    PICK_FILTER = "store.pick.filter";
    PICK_ABOUT = "store.pick.about";
    /// A size, `{{size}}` being the number in the language's decimal mark.
    SIZE_BYTES = "store.size.bytes";
    SIZE_KILO = "store.size.kilo";
    SIZE_MEGA = "store.size.mega";
    SIZE_GIGA = "store.size.giga";
    SIZE_TERA = "store.size.tera";
    /// Reveals the next part of a long list.
    LIST_SHOW_MORE = "store.list.show_more";
    /// A list's sort menu: the trigger's prefix, then one name per sort
    /// (Relevance is a search's; a category offers A–Z and Updated).
    LIST_SORT_LABEL = "store.list.sort.label";
    LIST_SORT_RELEVANCE = "store.list.sort.relevance";
    LIST_SORT_NAME = "store.list.sort.name";
    LIST_SORT_UPDATED = "store.list.sort.updated";
    /// The Filters button and its window: « Libre uniquement » with where
    /// the answer comes from (the license the packager declared, never a
    /// check of ours) and how many apps declare none (plural base), and the
    /// footer.
    LIST_FILTERS_LABEL = "store.list.filters.label";
    LIST_FILTERS_FREE = "store.list.filters.free";
    LIST_FILTERS_FREE_BASIS = "store.list.filters.free_basis";
    LIST_FILTERS_FREE_UNKNOWN = "store.list.filters.free_unknown";
    LIST_FILTERS_RESET = "store.list.filters.reset";
    LIST_FILTERS_DONE = "store.list.filters.done";
    /// How many results a filtered list has (plural base).
    LIST_RESULTS = "store.list.results";
    /// A list the filters leave empty: the line, and a button per filter
    /// that is on (`{{filter}}`, `{{results}}`).
    LIST_NO_MATCH_TITLE = "store.list.no_match.title";
    LIST_NO_MATCH_WITHOUT = "store.list.no_match.without";
    /// A search the filters leave empty: its own title and hint, and the
    /// title over the apps the widest widening suggests (`{{filter}}`).
    LIST_NO_MATCH_SEARCH_TITLE = "store.list.no_match.search_title";
    LIST_NO_MATCH_SEARCH_HINT = "store.list.no_match.search_hint";
    LIST_NO_MATCH_SUGGEST = "store.list.no_match.suggest";
    /// A search's chip line: the chip that opens the Filters window.
    LIST_SEARCH_ADD_FILTER = "store.list.search.add_filter";
    /// Basic cards: a license the packager only called « custom ».
    LIST_LICENSE_CUSTOM = "store.list.license.custom";
    /// Basic cards: no license declared, or one the store cannot read.
    LIST_LICENSE_UNSPECIFIED = "store.list.license.unspecified";
    /// Advanced only: the Source filter, its tag, and where an app comes
    /// from (`{{repo}}`).
    LIST_ADVANCED_TAG = "store.list.advanced.tag";
    LIST_ADVANCED_SOURCE_TITLE = "store.list.advanced.source.title";
    LIST_ADVANCED_SOURCE_PACMAN = "store.list.advanced.source.pacman";
    LIST_ADVANCED_SOURCE_PACMAN_REPO = "store.list.advanced.source.pacman_repo";
    /// The card shown when the AppStream data is not installed, and the state
    /// when no source of apps works.
    CATALOG_DETAILS_MISSING = "store.catalog.details_missing";
    /// The line over the skeletons while the first catalog is built.
    CATALOG_PREPARING = "store.catalog.preparing";
    CATALOG_UNAVAILABLE_TITLE = "store.catalog.unavailable.title";
    CATALOG_UNAVAILABLE_TEXT = "store.catalog.unavailable.text";
    /// Where the AUR's apps would be while the window's check of their
    /// catalogue runs or failed, its « Réessayer », and in Advanced why
    /// (`{{cause}}`, a fixed word).
    CATALOG_COMMUNITY_LOADING = "store.catalog.community.loading";
    CATALOG_COMMUNITY_FAILED = "store.catalog.community.failed";
    CATALOG_COMMUNITY_OFFLINE = "store.catalog.community.offline";
    CATALOG_COMMUNITY_RETRY = "store.catalog.community.retry";
    CATALOG_COMMUNITY_ADVANCED_CAUSE = "store.catalog.community.advanced.cause";
    /// Discover's overline: the day (`{{weekday}}`, `{{day}}`, `{{month}}`
    /// in the language's order), « 1er » for the first of the month, and the
    /// seven weekdays' names; the month's name is `APP_DATE_*`'s.
    DISCOVER_DATE_FORMAT = "store.discover.date.format";
    DISCOVER_DATE_FIRST = "store.discover.date.first";
    DISCOVER_DATE_SUNDAY = "store.discover.date.sunday";
    DISCOVER_DATE_MONDAY = "store.discover.date.monday";
    DISCOVER_DATE_TUESDAY = "store.discover.date.tuesday";
    DISCOVER_DATE_WEDNESDAY = "store.discover.date.wednesday";
    DISCOVER_DATE_THURSDAY = "store.discover.date.thursday";
    DISCOVER_DATE_FRIDAY = "store.discover.date.friday";
    DISCOVER_DATE_SATURDAY = "store.discover.date.saturday";
    /// Discover's showcase: the overline of a featured app, the shelves'
    /// titles, a collection's overline and the categories' heading.
    DISCOVER_FEATURED = "store.discover.featured";
    DISCOVER_PICKS = "store.discover.picks";
    DISCOVER_POPULAR = "store.discover.popular";
    DISCOVER_NEW = "store.discover.new";
    DISCOVER_COLLECTION = "store.discover.collection";
    DISCOVER_CATEGORIES = "store.discover.categories";
    /// Why Discover's showcase is empty, over the categories: a list of the
    /// system is missing (with the button to the Updates screen), or the
    /// suggestions are not available for another cause.
    DISCOVER_EMPTY_LISTS_MISSING = "store.discover.empty.lists_missing";
    DISCOVER_EMPTY_UPDATE = "store.discover.empty.update";
    DISCOVER_EMPTY_NO_SELECTION = "store.discover.empty.no_selection";
    /// The ten categories' names.
    CATEGORY_INTERNET = "store.category.internet";
    CATEGORY_COMMUNICATION = "store.category.communication";
    CATEGORY_OFFICE = "store.category.office";
    CATEGORY_GRAPHICS = "store.category.graphics";
    CATEGORY_AUDIO = "store.category.audio";
    CATEGORY_VIDEO = "store.category.video";
    CATEGORY_GAMES = "store.category.games";
    CATEGORY_LEARNING = "store.category.learning";
    CATEGORY_DEVELOPMENT = "store.category.development";
    CATEGORY_UTILITIES = "store.category.utilities";
    /// How many apps a category holds (plural base: `_one`, `_other`, and
    /// `_many` in French), and the page of a category with none.
    CATEGORY_COUNT = "store.category.count";
    /// The line over a category page's title.
    CATEGORY_OVERLINE = "store.category.overline";
    CATEGORY_EMPTY = "store.category.empty";
    /// The plural base of the link to the system components: `_one`, `_other`
    /// (and `_many` in French).
    INSTALLED_SYSTEM_LINK = "store.installed.system_link";
    INSTALLED_UPDATE_SYSTEM = "store.installed.update_system";
    /// How many apps the Installées header counts, tools left out: they are a
    /// section of their own (plural base).
    INSTALLED_COUNT = "store.installed.count";
    /// The window controls' menu entries (the hint next to each is the
    /// literal Hyprland shortcut, so it stays untranslated).
    MENU_FULLSCREEN = "store.menu.fullscreen";
    MENU_PIN = "store.menu.pin";
    MENU_FLOAT = "store.menu.float";
    MENU_CLOSE = "store.menu.close";
    /// Shown with an install in Basic whose plan updates the system too
    /// (an install is always the full update form): what it counts, in a
    /// few words. `{{name}}` is what the review installs, `{{count}}` how
    /// many system updates come with it (plural base).
    PLAN_WITH_SYSTEM_UPDATES = "store.plan.with_system_updates";
    /// The offline note when the lists were not refreshed; `{{date}}` is
    /// the date of the oldest system database. Used by the planner (not
    /// written yet).
    PLAN_UP_TO_DATE_AS_OF = "store.plan.up_to_date_as_of";
    /// A plan refused because pacman would have asked, or chosen, something
    /// under `--noconfirm`. Each has a plain `basic` message (Basic, no
    /// technical word) and a `detail` for Advanced, which carries the facts.
    PLAN_REFUSED_PROVIDERS_BASIC = "store.plan.refused.providers.basic";
    /// `{{what}}`, `{{options}}`, `{{default}}`.
    PLAN_REFUSED_PROVIDERS_DETAIL = "store.plan.refused.providers.detail";
    PLAN_REFUSED_CONFLICT_BASIC = "store.plan.refused.conflict.basic";
    /// `{{a}}`, `{{b}}`, `{{reason}}` (with its brackets, or empty).
    PLAN_REFUSED_CONFLICT_DETAIL = "store.plan.refused.conflict.detail";
    /// Under a conflict's sentence, when what is in the way is an app with
    /// a page: `{{b}}`, its name as the page shows it.
    PLAN_REFUSED_CONFLICT_REMOVE_FIRST = "store.plan.refused.conflict.remove_first";
    /// The button that opens that app's page: `{{b}}`.
    PLAN_REFUSED_CONFLICT_SEE = "store.plan.refused.conflict.see";
    /// Under a conflict's sentence, when what is in the way is no app (a
    /// part of the system): `{{b}}`, its package name.
    PLAN_REFUSED_CONFLICT_SYSTEM_PART = "store.plan.refused.conflict.system_part";
    PLAN_REFUSED_UNRESOLVABLE_BASIC = "store.plan.refused.unresolvable.basic";
    /// `{{missing}}`.
    PLAN_REFUSED_UNRESOLVABLE_DETAIL = "store.plan.refused.unresolvable.detail";
    /// One entry of `{{missing}}`: `{{dependency}}`, `{{package}}`.
    PLAN_REFUSED_ADVANCED_NEEDED_BY = "store.plan.refused.advanced.needed_by";
    PLAN_REFUSED_NEEDED_BASIC = "store.plan.refused.needed.basic";
    /// `{{breaks}}`.
    PLAN_REFUSED_NEEDED_DETAIL = "store.plan.refused.needed.detail";
    /// One entry of `{{breaks}}`: `{{package}}`, `{{dependency}}`,
    /// `{{removing}}`.
    PLAN_REFUSED_ADVANCED_BREAKS = "store.plan.refused.advanced.breaks";
    PLAN_REFUSED_CORRUPTED_BASIC = "store.plan.refused.corrupted.basic";
    /// `{{file}}`, `{{reason}}`.
    PLAN_REFUSED_CORRUPTED_DETAIL = "store.plan.refused.corrupted.detail";
    PLAN_REFUSED_KEY_IMPORT_BASIC = "store.plan.refused.key_import.basic";
    /// `{{key}}`, `{{uid}}` (with a leading space, or empty).
    PLAN_REFUSED_KEY_IMPORT_DETAIL = "store.plan.refused.key_import.detail";
    PLAN_REFUSED_IGNORED_BASIC = "store.plan.refused.ignored.basic";
    /// `{{packages}}`.
    PLAN_REFUSED_IGNORED_DETAIL = "store.plan.refused.ignored.detail";
    PLAN_REFUSED_NOT_FOUND_BASIC = "store.plan.refused.not_found.basic";
    /// `{{target}}`.
    PLAN_REFUSED_NOT_FOUND_DETAIL = "store.plan.refused.not_found.detail";
    PLAN_REFUSED_UNKNOWN_REPO_BASIC = "store.plan.refused.unknown_repo.basic";
    /// `{{repo}}`.
    PLAN_REFUSED_UNKNOWN_REPO_DETAIL = "store.plan.refused.unknown_repo.detail";
    PLAN_REFUSED_UNKNOWN_QUESTION_BASIC = "store.plan.refused.unknown_question.basic";
    /// `{{line}}`.
    PLAN_REFUSED_UNKNOWN_QUESTION_DETAIL = "store.plan.refused.unknown_question.detail";
    PLAN_REFUSED_UNREADABLE_BASIC = "store.plan.refused.unreadable.basic";
    /// `{{problem}}`, one of the `PLAN_REFUSED_ADVANCED_PROBLEM_*` words.
    PLAN_REFUSED_UNREADABLE_DETAIL = "store.plan.refused.unreadable.detail";
    PLAN_REFUSED_ADVANCED_PROBLEM_TOO_MANY_BYTES = "store.plan.refused.advanced.problem.too_many_bytes";
    PLAN_REFUSED_ADVANCED_PROBLEM_TOO_MANY_LINES = "store.plan.refused.advanced.problem.too_many_lines";
    PLAN_REFUSED_ADVANCED_PROBLEM_LONG_LINE = "store.plan.refused.advanced.problem.long_line";
    PLAN_REFUSED_ADVANCED_PROBLEM_CONTROL_BYTES = "store.plan.refused.advanced.problem.control_bytes";
    PLAN_REFUSED_ADVANCED_PROBLEM_UNRECOGNISED = "store.plan.refused.advanced.problem.unrecognised";
    /// `{{line}}`.
    PLAN_REFUSED_ADVANCED_PROBLEM_BAD_PLAN = "store.plan.refused.advanced.problem.bad_plan";
    PLAN_REFUSED_FAILED_BASIC = "store.plan.refused.failed.basic";
    /// `{{exit}}`, `{{errors}}`.
    PLAN_REFUSED_FAILED_DETAIL = "store.plan.refused.failed.detail";
    /// The same when pacman was killed by a signal (no exit code):
    /// `{{errors}}`.
    PLAN_REFUSED_ADVANCED_FAILED_SIGNAL = "store.plan.refused.advanced.failed_signal";
    /// `{{errors}}` when pacman printed none.
    PLAN_REFUSED_ADVANCED_NO_MESSAGE = "store.plan.refused.advanced.no_message";
    /// Added to a refusal raised by the commit run, when nothing was
    /// installed and the downloaded files were not touched.
    PLAN_REFUSED_NOTHING_INSTALLED_KEPT = "store.plan.refused.nothing_installed_kept";
    /// The same when a downloaded file was deleted (a corrupted one).
    PLAN_REFUSED_NOTHING_INSTALLED = "store.plan.refused.nothing_installed";
    /// Advanced, with a conflict the commit run raised: root had already
    /// installed the validated package lists when pacman stopped, so the
    /// system is to be updated first; it names no command.
    PLAN_REFUSED_ADVANCED_LISTS_REFRESHED = "store.plan.refused.advanced.lists_refreshed";
    /// A replacement shown with the plan: `{{old}}`, `{{new}}`.
    PLAN_REPLACES = "store.plan.replaces";
    /// What a plan removes, shown with it in Basic (a package another
    /// replaces, or one in conflict): `{{names}}`, the names joined.
    PLAN_REMOVES = "store.plan.removes";
    /// The commit run's report of what pacman answered by itself (Advanced).
    PLAN_ADVANCED_CHOSEN_PROVIDER = "store.plan.advanced.chosen.provider";
    PLAN_ADVANCED_CHOSEN_IGNORED = "store.plan.advanced.chosen.ignored";
    PLAN_ADVANCED_CHOSEN_REPLACED = "store.plan.advanced.chosen.replaced";
    PLAN_ADVANCED_CHOSEN_KEY = "store.plan.advanced.chosen.key";
    PLAN_ADVANCED_CHOSEN_UNKNOWN = "store.plan.advanced.chosen.unknown";
    /// Advanced, with the plan: an ignored dependency another provider took
    /// the place of (`{{ignored}}`, `{{provider}}`); pacman's own warning
    /// line follows it, verbatim.
    PLAN_ADVANCED_IGNORED_REPLACED = "store.plan.advanced.ignored_replaced";
    /// The keyring pre-step's question, while the run waits on it: the
    /// action's line, its one button, the few words under the button, and
    /// what root does, in words (Advanced).
    PLAN_KEYRING_CONSENT_BASIC = "store.plan.keyring.consent.basic";
    PLAN_KEYRING_CONSENT_BUTTON = "store.plan.keyring.consent.button";
    PLAN_KEYRING_CONSENT_HINT = "store.plan.keyring.consent.hint";
    PLAN_KEYRING_CONSENT_DETAIL = "store.plan.keyring.consent.detail";
    /// Advanced, while the run waits on a keyring repair's question (same
    /// line, button and hint as the consent): what root does, in words.
    PLAN_KEYRING_REPAIR_DETAIL = "store.plan.keyring.repair.detail";
    /// When the pre-step cannot run: the update stops.
    PLAN_KEYRING_FALLBACK_BASIC = "store.plan.keyring.fallback.basic";
    /// Advanced: `{{reason}}` (one of the `PLAN_KEYRING_ADVANCED_REASON_*`
    /// sentences), `{{key}}`, `{{uid}}`.
    PLAN_KEYRING_FALLBACK_DETAIL = "store.plan.keyring.fallback.detail";
    /// The keyring install was confirmed and did not finish, and the
    /// system's keys were updated (`keyring_changed`).
    PLAN_KEYRING_CHANGED_BASIC = "store.plan.keyring.changed.basic";
    PLAN_KEYRING_CHANGED_DETAIL = "store.plan.keyring.changed.detail";
    /// The same when whether the keys were updated is unknown
    /// (`keyring_uncertain`).
    PLAN_KEYRING_UNCERTAIN_BASIC = "store.plan.keyring.uncertain.basic";
    PLAN_KEYRING_UNCERTAIN_DETAIL = "store.plan.keyring.uncertain.detail";
    PLAN_KEYRING_ADVANCED_REASON_ALREADY_TRIED = "store.plan.keyring.advanced.reason.already_tried";
    PLAN_KEYRING_ADVANCED_REASON_HELPER_DB = "store.plan.keyring.advanced.reason.helper_db";
    PLAN_KEYRING_ADVANCED_REASON_LOCAL_DB = "store.plan.keyring.advanced.reason.local_db";
    /// `{{package}}`, `{{repo}}`.
    PLAN_KEYRING_ADVANCED_REASON_NOT_IN_REPO = "store.plan.keyring.advanced.reason.not_in_repo";
    PLAN_KEYRING_ADVANCED_REASON_UNREADABLE_ENTRY = "store.plan.keyring.advanced.reason.unreadable_entry";
    PLAN_KEYRING_ADVANCED_REASON_BAD_FILENAME = "store.plan.keyring.advanced.reason.bad_filename";
    PLAN_KEYRING_ADVANCED_REASON_NO_SIGNATURE = "store.plan.keyring.advanced.reason.no_signature";
    PLAN_KEYRING_ADVANCED_REASON_BAD_SIGNATURE = "store.plan.keyring.advanced.reason.bad_signature";
    PLAN_KEYRING_ADVANCED_REASON_NO_CHECKSUM = "store.plan.keyring.advanced.reason.no_checksum";
    PLAN_KEYRING_ADVANCED_REASON_BAD_CHECKSUM = "store.plan.keyring.advanced.reason.bad_checksum";
    /// `{{package}}`.
    PLAN_KEYRING_ADVANCED_REASON_NOT_INSTALLED = "store.plan.keyring.advanced.reason.not_installed";
    /// `{{offered}}`, `{{installed}}`.
    PLAN_KEYRING_ADVANCED_REASON_NOT_NEWER = "store.plan.keyring.advanced.reason.not_newer";
    /// `{{dependency}}`.
    PLAN_KEYRING_ADVANCED_REASON_UNMET_DEPENDENCY = "store.plan.keyring.advanced.reason.unmet_dependency";
    /// `{{other}}`.
    PLAN_KEYRING_ADVANCED_REASON_CONFLICT = "store.plan.keyring.advanced.reason.conflict";
    /// `{{other}}`.
    PLAN_KEYRING_ADVANCED_REASON_REPLACES = "store.plan.keyring.advanced.reason.replaces";
    PLAN_KEYRING_ADVANCED_REASON_FILE_MISSING = "store.plan.keyring.advanced.reason.file_missing";
    PLAN_KEYRING_ADVANCED_REASON_FILE_NOT_REGULAR = "store.plan.keyring.advanced.reason.file_not_regular";
    PLAN_KEYRING_ADVANCED_REASON_FILE_OWNER = "store.plan.keyring.advanced.reason.file_owner";
    PLAN_KEYRING_ADVANCED_REASON_FILE_TOO_LARGE = "store.plan.keyring.advanced.reason.file_too_large";
    PLAN_KEYRING_ADVANCED_REASON_FILE_CHECKSUM = "store.plan.keyring.advanced.reason.file_checksum";
    PLAN_KEYRING_ADVANCED_REASON_FILE_PKGINFO_UNREADABLE = "store.plan.keyring.advanced.reason.file_pkginfo_unreadable";
    PLAN_KEYRING_ADVANCED_REASON_FILE_PKGINFO_MISMATCH = "store.plan.keyring.advanced.reason.file_pkginfo_mismatch";
    PLAN_KEYRING_ADVANCED_REASON_FILE_IO = "store.plan.keyring.advanced.reason.file_io";
    PLAN_KEYRING_ADVANCED_REASON_SIGNATURE_NOT_WRITTEN = "store.plan.keyring.advanced.reason.signature_not_written";

    /// The Sources screen: the sources found on this computer
    /// (while they are looked for, none), then the block that adds one
    /// (Flatpak's install, the Flathub card's words; else nothing to add).
    SOURCES_PRESENT_TITLE = "store.sources.present.title";
    SOURCES_PRESENT_DETECTING = "store.sources.present.detecting";
    SOURCES_PRESENT_NONE = "store.sources.present.none";
    SOURCES_ADD_TITLE = "store.sources.add.title";
    SOURCES_ADD_NONE = "store.sources.add.none";
    /// Where the sources are chosen, as plain text (no link, no command),
    /// then the button that opens Settings there, and what a press that
    /// opened nothing says.
    SOURCES_SETTINGS_HINT = "store.sources.settings.hint";
    SOURCES_SETTINGS_MANAGE = "store.sources.settings.manage";
    SOURCES_SETTINGS_FAILED = "store.sources.settings.failed";
    SOURCES_SETTINGS_STILL_OPEN = "store.sources.settings.still_open";
    /// Advanced, on the Sources screen: the managers the Store does not add,
    /// each with its one reason.
    SOURCES_ADVANCED_OTHER_TITLE = "store.sources.advanced.other.title";
    SOURCES_ADVANCED_OTHER_SNAP = "store.sources.advanced.other.snap";
    SOURCES_ADVANCED_OTHER_APT = "store.sources.advanced.other.apt";
    SOURCES_ADVANCED_OTHER_APPIMAGE = "store.sources.advanced.other.appimage";
    /// Advanced, on the Sources card: why the repositories’ order, read from
    /// `pacman-conf`’s dump, is unknown. Each says what pacman-conf did;
    /// `{{why}}` of the process errors is the I/O or spawn error kind.
    SOURCES_ADVANCED_REPO_ORDER_PROGRAM_MISSING = "store.sources.advanced.repo_order.program_missing";
    SOURCES_ADVANCED_REPO_ORDER_REFUSED = "store.sources.advanced.repo_order.refused";
    SOURCES_ADVANCED_REPO_ORDER_TIMED_OUT = "store.sources.advanced.repo_order.timed_out";
    SOURCES_ADVANCED_REPO_ORDER_TOO_LARGE = "store.sources.advanced.repo_order.too_large";
    /// `{{why}}`.
    SOURCES_ADVANCED_REPO_ORDER_SPAWN = "store.sources.advanced.repo_order.spawn";
    /// `{{why}}`.
    SOURCES_ADVANCED_REPO_ORDER_IO = "store.sources.advanced.repo_order.io";
    /// `{{code}}`, `{{message}}` (its first error line, or `PLAN_REFUSED_ADVANCED_NO_MESSAGE`).
    SOURCES_ADVANCED_REPO_ORDER_FAILED_EXIT = "store.sources.advanced.repo_order.failed_exit";
    /// `{{signal}}`, `{{message}}`.
    SOURCES_ADVANCED_REPO_ORDER_FAILED_SIGNAL = "store.sources.advanced.repo_order.failed_signal";
    /// `{{why}}`, one of the `SOURCES_ADVANCED_REPO_ORDER_DUMP_*` sentences.
    SOURCES_ADVANCED_REPO_ORDER_UNEXPECTED = "store.sources.advanced.repo_order.unexpected";
    /// What pacman-conf printed on its error stream although it worked:
    /// `{{text}}`.
    SOURCES_ADVANCED_REPO_ORDER_WARNINGS = "store.sources.advanced.repo_order.warnings";
    SOURCES_ADVANCED_REPO_ORDER_DUMP_NOT_UTF8 = "store.sources.advanced.repo_order.dump.not_utf8";
    SOURCES_ADVANCED_REPO_ORDER_DUMP_NO_FINAL_NEWLINE = "store.sources.advanced.repo_order.dump.no_final_newline";
    SOURCES_ADVANCED_REPO_ORDER_DUMP_NO_OPTIONS = "store.sources.advanced.repo_order.dump.no_options";
    /// `{{line}}`.
    SOURCES_ADVANCED_REPO_ORDER_DUMP_EMPTY_LINE = "store.sources.advanced.repo_order.dump.empty_line";
    /// `{{line}}`.
    SOURCES_ADVANCED_REPO_ORDER_DUMP_CONTROL = "store.sources.advanced.repo_order.dump.control";
    /// `{{line}}`.
    SOURCES_ADVANCED_REPO_ORDER_DUMP_BAD_LINE = "store.sources.advanced.repo_order.dump.bad_line";
    /// `{{line}}`.
    SOURCES_ADVANCED_REPO_ORDER_DUMP_BAD_NAME = "store.sources.advanced.repo_order.dump.bad_name";
    /// `{{line}}`, `{{repo}}`.
    SOURCES_ADVANCED_REPO_ORDER_DUMP_DUPLICATE = "store.sources.advanced.repo_order.dump.duplicate";
    /// `{{line}}`, `{{repo}}`.
    SOURCES_ADVANCED_REPO_ORDER_DUMP_BAD_USAGE = "store.sources.advanced.repo_order.dump.bad_usage";
    /// `{{max}}`.
    SOURCES_ADVANCED_REPO_ORDER_DUMP_OVER_LIMIT = "store.sources.advanced.repo_order.dump.over_limit";
    /// Advanced, with an install whose target names the package alone
    /// because the repository could not be told: the reason and what
    /// happens. `{{why}}` is one of the `SOURCES_ADVANCED_REPO_ORDER_*` sentences.
    SOURCES_ADVANCED_REPO_ORDER_UNPINNED_ORDER = "store.sources.advanced.repo_order.unpinned.order";
    /// `{{repo}}`.
    SOURCES_ADVANCED_REPO_ORDER_UNPINNED_UNREAD_BEFORE = "store.sources.advanced.repo_order.unpinned.unread_before";
    /// `{{repo}}`.
    SOURCES_ADVANCED_REPO_ORDER_UNPINNED_PARTIAL_BEFORE = "store.sources.advanced.repo_order.unpinned.partial_before";
    SOURCES_ADVANCED_REPO_ORDER_UNPINNED_STALE = "store.sources.advanced.repo_order.unpinned.stale";
    /// Advanced, on the Sources card: the lists of packages wait for another
    /// update to finish (pacman holds its lock).
    SOURCES_ADVANCED_LOCK_WAITING = "store.sources.advanced.lock.waiting";
    /// The same once the lock is old: it may be left over. `{{path}}`.
    SOURCES_ADVANCED_LOCK_LEFT_OVER = "store.sources.advanced.lock.left_over";
    /// Advanced, the line that says why an app is listed where it is, one
    /// per rule of `catalog::classify::Reason`.
    CATALOG_ADVANCED_SORTED_EDITORIAL = "store.catalog.advanced.sorted.editorial";
    CATALOG_ADVANCED_SORTED_APPSTREAM_APPLICATION = "store.catalog.advanced.sorted.appstream_application";
    CATALOG_ADVANCED_SORTED_ADDON = "store.catalog.advanced.sorted.addon";
    CATALOG_ADVANCED_SORTED_CONSOLE_APPLICATION = "store.catalog.advanced.sorted.console_application";
    CATALOG_ADVANCED_SORTED_TERMINAL_DESKTOP_FILE = "store.catalog.advanced.sorted.terminal_desktop_file";
    CATALOG_ADVANCED_SORTED_BINARIES_WITHOUT_DESKTOP_FILE = "store.catalog.advanced.sorted.binaries_without_desktop_file";
    CATALOG_ADVANCED_SORTED_OTHER_APPSTREAM_TYPE = "store.catalog.advanced.sorted.other_appstream_type";
    CATALOG_ADVANCED_SORTED_DEBUG_PACKAGE = "store.catalog.advanced.sorted.debug_package";
    CATALOG_ADVANCED_SORTED_LAUNCHABLE_DESKTOP_FILE = "store.catalog.advanced.sorted.launchable_desktop_file";
    CATALOG_ADVANCED_SORTED_FLATPAK_APP = "store.catalog.advanced.sorted.flatpak_app";
    CATALOG_ADVANCED_SORTED_SNAP_WITH_DESKTOP_FILE = "store.catalog.advanced.sorted.snap_with_desktop_file";
    CATALOG_ADVANCED_SORTED_UNMAPPED_COMMUNITY_PACKAGE = "store.catalog.advanced.sorted.unmapped_community_package";
    CATALOG_ADVANCED_SORTED_OTHER_SYSTEM_COMPONENT = "store.catalog.advanced.sorted.other_system_component";
    /// A network failure, for everyone: offline, a network sign-in page,
    /// a proxy the store cannot use, and every other failure.
    NET_OFFLINE = "store.net.offline";
    NET_CAPTIVE_PORTAL = "store.net.captive_portal";
    NET_PROXY_UNSUPPORTED = "store.net.proxy_unsupported";
    NET_UNREACHABLE = "store.net.unreachable";
    /// Advanced and Details, the exact cause of a network failure, one per
    /// case of `net::error::FetchError`. `{{kind}}` is a call kind's word.
    NET_ADVANCED_REFUSED_SEAM = "store.net.advanced.refused.seam";
    NET_ADVANCED_REFUSED_NO_FIXTURE = "store.net.advanced.refused.no_fixture";
    NET_ADVANCED_REFUSED_CONSENT = "store.net.advanced.refused.consent";
    NET_ADVANCED_REFUSED_SOURCE_OFF = "store.net.advanced.refused.source_off";
    NET_ADVANCED_POLICY_SCHEME = "store.net.advanced.policy.scheme";
    NET_ADVANCED_POLICY_PORT = "store.net.advanced.policy.port";
    NET_ADVANCED_POLICY_IP_LITERAL = "store.net.advanced.policy.ip_literal";
    NET_ADVANCED_POLICY_HOST_NOT_ALLOWED = "store.net.advanced.policy.host_not_allowed";
    /// `{{class}}`, the address block's name (`private`, `loopback`…).
    NET_ADVANCED_POLICY_NON_PUBLIC_ADDRESS = "store.net.advanced.policy.non_public_address";
    /// `{{max}}`, the redirects followed at most.
    NET_ADVANCED_POLICY_TOO_MANY_REDIRECTS = "store.net.advanced.policy.too_many_redirects";
    NET_ADVANCED_POLICY_DOWNGRADE = "store.net.advanced.policy.downgrade";
    NET_ADVANCED_POLICY_BAD_LOCATION = "store.net.advanced.policy.bad_location";
    NET_ADVANCED_POLICY_BAD_URL = "store.net.advanced.policy.bad_url";
    NET_ADVANCED_OFFLINE = "store.net.advanced.offline";
    NET_ADVANCED_CAPTIVE_PORTAL = "store.net.advanced.captive_portal";
    /// `{{variable}}`, the environment variable that names the proxy.
    NET_ADVANCED_PROXY_SOCKS = "store.net.advanced.proxy.socks";
    NET_ADVANCED_PROXY_HTTPS = "store.net.advanced.proxy.https";
    NET_ADVANCED_PROXY_OTHER = "store.net.advanced.proxy.other";
    NET_ADVANCED_PROXY_MALFORMED = "store.net.advanced.proxy.malformed";
    NET_ADVANCED_DNS = "store.net.advanced.dns";
    NET_ADVANCED_CONNECT = "store.net.advanced.connect";
    NET_ADVANCED_TLS_UNKNOWN_ISSUER = "store.net.advanced.tls.unknown_issuer";
    NET_ADVANCED_TLS_NAME_MISMATCH = "store.net.advanced.tls.name_mismatch";
    NET_ADVANCED_TLS_EXPIRED = "store.net.advanced.tls.expired";
    NET_ADVANCED_TLS_REVOKED = "store.net.advanced.tls.revoked";
    NET_ADVANCED_TLS_OTHER = "store.net.advanced.tls.other";
    NET_ADVANCED_TIMED_OUT_RESOLVE = "store.net.advanced.timed_out.resolve";
    NET_ADVANCED_TIMED_OUT_CONNECT = "store.net.advanced.timed_out.connect";
    NET_ADVANCED_TIMED_OUT_TOTAL = "store.net.advanced.timed_out.total";
    NET_ADVANCED_STALLED = "store.net.advanced.stalled";
    /// `{{bytes}}`, the kind's cap.
    NET_ADVANCED_TOO_LARGE = "store.net.advanced.too_large";
    /// `{{code}}`, the HTTP status.
    NET_ADVANCED_STATUS = "store.net.advanced.status";
    NET_ADVANCED_PROTOCOL_UNASKED_NOT_MODIFIED = "store.net.advanced.protocol.unasked_not_modified";
    NET_ADVANCED_PROTOCOL_CONTENT_ENCODING = "store.net.advanced.protocol.content_encoding";
    NET_ADVANCED_PROTOCOL_HEADERS_TOO_LARGE = "store.net.advanced.protocol.headers_too_large";
    NET_ADVANCED_PROTOCOL_TRUNCATED = "store.net.advanced.protocol.truncated";
    NET_ADVANCED_PROTOCOL_PROXY_REFUSED = "store.net.advanced.protocol.proxy_refused";
    NET_ADVANCED_PROTOCOL_MALFORMED = "store.net.advanced.protocol.malformed";
    NET_ADVANCED_HASH_MISMATCH = "store.net.advanced.hash_mismatch";
    NET_ADVANCED_CANCELLED = "store.net.advanced.cancelled";
    /// `{{why}}`, the system's word for the failure.
    NET_ADVANCED_IO = "store.net.advanced.io";
    /// The update check's notification: how many updates are ready (plural,
    /// `{{count}}`; never a name), then what to do (plural, without the count).
    NOTIFY_UPDATES_SUMMARY = "store.notify.updates.summary";
    NOTIFY_UPDATES_BODY = "store.notify.updates.body";
    NOTIFY_UPDATES_OPEN = "store.notify.updates.open";
    /// The automatic updates' notification (`--auto-update`): how many apps
    /// were updated, could not be, or wait for the person (plural,
    /// `{{count}}`; never a name).
    NOTIFY_AUTO_UPDATED = "store.notify.auto.updated";
    NOTIFY_AUTO_FAILED = "store.notify.auto.failed";
    NOTIFY_AUTO_WAITING = "store.notify.auto.waiting";
    /// A link opened nothing (`link/`): the `.flatpakref` it names comes
    /// from a source the store does not know, or cannot be read as one.
    LINK_UNKNOWN_SOURCE = "store.link.unknown_source";
    LINK_UNREADABLE = "store.link.unreadable";
    /// Advanced: why, under the line.
    LINK_ADVANCED_UNREADABLE = "store.link.advanced.unreadable";
    LINK_ADVANCED_LINK = "store.link.advanced.link";
    LINK_ADVANCED_NOT_REGULAR = "store.link.advanced.not_regular";
    /// `{{max}}`: the size limit in KiB.
    LINK_ADVANCED_TOO_LARGE = "store.link.advanced.too_large";
    LINK_ADVANCED_NOT_TEXT = "store.link.advanced.not_text";
    LINK_ADVANCED_MALFORMED = "store.link.advanced.malformed";
    LINK_ADVANCED_NAME = "store.link.advanced.name";
    /// `{{flathub}}`: the only repository URL accepted.
    LINK_ADVANCED_OTHER_SOURCE = "store.link.advanced.other_source";
    /// « Ouvrir » did not start the app (`app/launch_flow.rs`): the line over
    /// the page, `{{name}}` the app's name.
    LAUNCH_FAILED = "store.launch.failed";
    /// Advanced: why, under the line. The launcher file is gone or is not an
    /// ordinary file.
    LAUNCH_ADVANCED_NO_LAUNCHER = "store.launch.advanced.no_launcher";
    /// `{{program}}`: the program that is not there.
    LAUNCH_ADVANCED_MISSING = "store.launch.advanced.missing";
    LAUNCH_ADVANCED_NO_SESSION = "store.launch.advanced.no_session";
    /// The launch was refused before anything started.
    LAUNCH_ADVANCED_REFUSED = "store.launch.advanced.refused";
    /// `{{detail}}`: what the user's service manager answered, one line.
    LAUNCH_ADVANCED_FAILED = "store.launch.advanced.failed";
    /// `{{detail}}`: why nothing started (a timeout, a refused run).
    LAUNCH_ADVANCED_NOT_STARTED = "store.launch.advanced.not_started";
    /// A root action waits, before the password is asked, for another
    /// package manager to let go of its lock.
    ACTION_WAITING_FOR_LOCK = "store.action.waiting_for_lock";
    /// The button beside a failure worth trying again (an authentication
    /// that did not succeed).
    ACTION_RETRY = "store.action.retry";
    /// Why a root action failed, one text per
    /// [`HelperFailure`](crate::planner::HelperFailure).
    ACTION_FAILURE_LAUNCH = "store.action.failure.launch";
    ACTION_FAILURE_AUTH_FAILED = "store.action.failure.auth_failed";
    ACTION_FAILURE_NOT_ADMIN = "store.action.failure.not_admin";
    ACTION_FAILURE_VERSION_MISMATCH = "store.action.failure.version_mismatch";
    ACTION_FAILURE_PROTOCOL = "store.action.failure.protocol";
    ACTION_FAILURE_REQUEST = "store.action.failure.request";
    ACTION_FAILURE_POLICY = "store.action.failure.policy";
    ACTION_FAILURE_LOCKS_UNUSABLE = "store.action.failure.locks_unusable";
    ACTION_FAILURE_PROTECTED = "store.action.failure.protected";
    ACTION_FAILURE_BUSY = "store.action.failure.busy";
    ACTION_FAILURE_QUESTION = "store.action.failure.question";
    ACTION_FAILURE_UNREADABLE_OUTPUT = "store.action.failure.unreadable_output";
    ACTION_FAILURE_KEY_NEEDED = "store.action.failure.key_needed";
    ACTION_FAILURE_KEYRING_NEEDED = "store.action.failure.keyring_needed";
    ACTION_FAILURE_KEYRING_UPDATED = "store.action.failure.keyring_updated";
    ACTION_FAILURE_KEYRING_UNCERTAIN = "store.action.failure.keyring_uncertain";
    /// The system's key files failed the repair's checks (`keyring_files`).
    ACTION_FAILURE_KEYRING_FILES = "store.action.failure.keyring_files";
    ACTION_FAILURE_STOPPED = "store.action.failure.stopped";
    ACTION_FAILURE_UNSAFE_INSTALL = "store.action.failure.unsafe_install";
    ACTION_FAILURE_UNSIGNED_SOURCE = "store.action.failure.unsigned_source";
    ACTION_FAILURE_NOT_INSTALLED = "store.action.failure.not_installed";
    ACTION_FAILURE_AUR_NOT_INSTALLED = "store.action.failure.aur_not_installed";
    ACTION_FAILURE_FAILED = "store.action.failure.failed";
    ACTION_FAILURE_BUILD_STOPPED_MISMATCH = "store.action.failure.build_stopped.mismatch";
    ACTION_FAILURE_BUILD_STOPPED_UNSAFE = "store.action.failure.build_stopped.unsafe";
    ACTION_FAILURE_BUILD_STOPPED_MACHINE = "store.action.failure.build_stopped.machine";
    ACTION_FAILURE_BUILD_STOPPED_SYSTEM_OUTDATED = "store.action.failure.build_stopped.system_outdated";
    ACTION_FAILURE_BUILD_STOPPED_NETWORK = "store.action.failure.build_stopped.network";
    ACTION_FAILURE_BUILD_STOPPED_SANDBOX = "store.action.failure.build_stopped.sandbox";
    ACTION_FAILURE_BUILD_STOPPED_OTHER = "store.action.failure.build_stopped.other";
    ACTION_FAILURE_BUILD_FAILED = "store.action.failure.build_failed";
    ACTION_FAILURE_INCOMPLETE = "store.action.failure.incomplete";
    ACTION_FAILURE_UNSETTLED = "store.action.failure.unsettled";
    /// The one-verb buttons of an action: its review's.
    ACTION_VERB_INSTALL = "store.action.verb.install";
    ACTION_VERB_REMOVE = "store.action.verb.remove";
    ACTION_VERB_UPDATE = "store.action.verb.update";
    ACTION_VERB_CANCEL = "store.action.verb.cancel";
    /// Where a started action is, one line under its bar.
    ACTION_QUEUED = "store.action.queued";
    /// The action waits for the administrator's permission. Whether a
    /// prompt is on screen is not known (a kept grant shows none), so the
    /// line only says it waits.
    ACTION_PASSWORD = "store.action.password";
    ACTION_CANCELLING = "store.action.cancelling";
    ACTION_PHASE_PREPARING = "store.action.phase.preparing";
    ACTION_PHASE_DOWNLOADING = "store.action.phase.downloading";
    ACTION_PHASE_APPLYING_INSTALL = "store.action.phase.applying_install";
    ACTION_PHASE_APPLYING_REMOVE = "store.action.phase.applying_remove";
    ACTION_PHASE_APPLYING_UPDATE = "store.action.phase.applying_update";
    ACTION_PHASE_FINISHING = "store.action.phase.finishing";
    /// Past the point of no return: Cancel is refused.
    ACTION_CRITICAL = "store.action.critical";
    /// Why Cancel is off: too late, or a cancel that applies when the step
    /// lets go.
    ACTION_CANCEL_TOO_LATE = "store.action.cancel_too_late";
    ACTION_CANCEL_PENDING = "store.action.cancel_pending";
    /// The plan read again at the head of the queue is another: the button
    /// opens its review.
    ACTION_PLAN_CHANGED = "store.action.plan_changed";
    ACTION_SEE_NEW_PLAN = "store.action.see_new_plan";
    /// A Flatpak install stopped before anything was installed: the app is
    /// no longer the one that was reviewed.
    ACTION_FLATPAK_CHANGED_SINCE_REVIEW = "store.action.flatpak.changed_since_review";
    /// Installed, in a newer version than the reviewed one, and that version
    /// asks for more (the list and a « Remove » button follow).
    ACTION_FLATPAK_INSTALLED_ASKS_MORE = "store.action.flatpak.installed_asks_more";
    /// Installed, but the installed version could not be read.
    ACTION_FLATPAK_INSTALLED_UNREAD = "store.action.flatpak.installed_unread";
    /// Advanced: installed in a newer version that asks for nothing more.
    ACTION_FLATPAK_ADVANCED_INSTALLED_NEWER = "store.action.flatpak.advanced.installed_newer";
    /// Advanced: `{{reviewed}}` and `{{installed}}` are the full checksums.
    ACTION_FLATPAK_ADVANCED_COMMITS = "store.action.flatpak.advanced.commits";
    /// The button that opens the usual removal review; it removes nothing by itself.
    ACTION_FLATPAK_REMOVE = "store.action.flatpak.remove";
    /// Installed for everyone in another version than the reviewed one
    ///: said in Basic, with the « Remove » button.
    ACTION_FLATPAK_INSTALLED_MISMATCH = "store.action.flatpak.installed_mismatch";
    /// A change for everyone this account may not make, or polkit refused.
    ACTION_FLATPAK_EVERYONE_REFUSED = "store.action.flatpak.everyone_refused";
    /// How an action ended.
    ACTION_END_INSTALLED = "store.action.end.installed";
    ACTION_END_REMOVED = "store.action.end.removed";
    ACTION_END_UPDATED = "store.action.end.updated";
    ACTION_END_PROBLEMS = "store.action.end.problems";
    ACTION_END_PARTIAL = "store.action.end.partial";
    ACTION_END_CANCELLED_NOTHING = "store.action.end.cancelled_nothing";
    ACTION_END_CANCELLED_PARTIAL = "store.action.end.cancelled_partial";
    ACTION_END_CANCELLED_UNKNOWN = "store.action.end.cancelled_unknown";
    ACTION_END_PASSWORD_DISMISSED = "store.action.end.password_dismissed";
    /// The line under an end whose history could not be written.
    ACTION_END_NOT_RECORDED = "store.action.end.not_recorded";
    /// Advanced: the hooks that failed (`{{numbers}}`), the configuration
    /// files kept aside (`{{paths}}`).
    ACTION_END_DETAIL_HOOKS = "store.action.end.detail.hooks";
    ACTION_END_DETAIL_PACNEW = "store.action.end.detail.pacnew";
    /// Advanced, under a keyring end: what the store does to update the
    /// keys, in words.
    ACTION_END_DETAIL_KEYRING = "store.action.end.detail.keyring";
    /// Advanced: the lock files tried in order (`{{files}}`); the source
    /// not signed, named on the last line; pacman's output that could not
    /// be read, shown above the refusal; the AUR building package that is
    /// not installed.
    ACTION_END_DETAIL_LOCKS_UNUSABLE = "store.action.end.detail.locks_unusable";
    ACTION_END_DETAIL_UNSIGNED_SOURCE = "store.action.end.detail.unsigned_source";
    ACTION_END_DETAIL_UNREADABLE_OUTPUT = "store.action.end.detail.unreadable_output";
    ACTION_END_DETAIL_AUR_NOT_INSTALLED = "store.action.end.detail.aur_not_installed";
    /// Advanced: the step running, `{{step}}` of `{{total}}`.
    ACTION_DETAIL_STEP = "store.action.detail.step";
    /// The review of an action, shown before anything changes.
    REVIEW_TITLE = "store.review.title";
    /// While the plan is made (it can take a few seconds).
    REVIEW_PREPARING = "store.review.preparing";
    /// What an install does, in a count (plural base): the same with the
    /// size to download (`{{size}}`) when every item says it.
    REVIEW_INSTALL_SUMMARY = "store.review.install_summary";
    REVIEW_INSTALL_SUMMARY_SIZE = "store.review.install_summary_size";
    /// An install that changes nothing.
    REVIEW_NOTHING = "store.review.nothing";
    /// A step needs the administrator's permission: the password may be
    /// asked (a kept grant asks nothing the second time).
    REVIEW_PASSWORD = "store.review.password";
    /// A change that takes effect after a restart.
    REVIEW_RESTART = "store.review.restart";
    /// The button that opens the Advanced facts of this review.
    REVIEW_SEE_DETAILS = "store.review.see_details";
    /// Where things stand when the plan could not be made.
    REVIEW_NOTHING_CHANGED = "store.review.nothing_changed";
    /// The plan could not be made for a reason with no sentence of its own.
    REVIEW_FAILED = "store.review.failed";
    /// Why the button that confirms is off: this build starts no
    /// installation.
    REVIEW_BLOCKED_BASIC = "store.review.blocked.basic";
    REVIEW_BLOCKED_DETAIL = "store.review.blocked.detail";
    /// Why it is off: the root helper is not installed.
    REVIEW_BLOCKED_NO_HELPER_BASIC = "store.review.blocked.no_helper.basic";
    REVIEW_BLOCKED_NO_HELPER_DETAIL = "store.review.blocked.no_helper.detail";
    /// Advanced: the facts of one review.
    REVIEW_ADVANCED_CHANGES = "store.review.advanced.changes";
    REVIEW_ADVANCED_SOURCE = "store.review.advanced.source";
    REVIEW_ADVANCED_STATE = "store.review.advanced.state";
    REVIEW_ADVANCED_COMMAND = "store.review.advanced.command";
    REVIEW_ADVANCED_RUNS_AS_ROOT = "store.review.advanced.runs_as_root";
    REVIEW_ADVANCED_RUNS_AS_USER = "store.review.advanced.runs_as_user";
    /// An app that asks for more access than before, and a part of the
    /// system the change touches: `{{name}}`.
    REVIEW_ADVANCED_WARNING_NEW_PERMISSIONS = "store.review.advanced.warning.new_permissions";
    REVIEW_ADVANCED_WARNING_PROTECTED = "store.review.advanced.warning.protected";
    /// The cause of a plan that could not be made, when the manager's own
    /// words are all there is.
    REVIEW_ADVANCED_CAUSE = "store.review.advanced.cause";
    /// Advanced: the root helper a run goes to, and what it is asked
    /// (its verb and the names it is given).
    REVIEW_ADVANCED_HELPER = "store.review.advanced.helper";
    REVIEW_ADVANCED_HELPER_REQUEST = "store.review.advanced.helper_request";
    REVIEW_ADVANCED_DISK = "store.review.advanced.disk";
    /// The review of a removal: its title (`{{name}}`, the app), what goes
    /// in a count (plural base), the same with the room it frees
    /// (`{{size}}`) when every item says it, a removal with nothing to do,
    /// and why its confirm button is off in this build.
    REVIEW_UPDATE_TITLE = "store.review.update.title";
    /// « Tout mettre à jour »'s review with the person's Flatpak apps: their
    /// plan being made, their names, how many wait for their own review
    /// (plural base `{{count}}`), and their plan refused.
    REVIEW_FLATPAK_UPDATES_PREPARING = "store.review.flatpak_updates.preparing";
    REVIEW_FLATPAK_UPDATES_APPS = "store.review.flatpak_updates.apps";
    REVIEW_FLATPAK_UPDATES_LEFT = "store.review.flatpak_updates.left";
    REVIEW_FLATPAK_UPDATES_FAILED = "store.review.flatpak_updates.failed";
    REVIEW_UPDATE_SUMMARY = "store.review.update.summary";
    REVIEW_UPDATE_SUMMARY_SIZE = "store.review.update.summary_size";
    REVIEW_UPDATE_NOTHING = "store.review.update.nothing";
    REVIEW_UPDATE_BLOCKED = "store.review.update.blocked";
    REVIEW_UPDATE_PROTECTED = "store.review.update.protected";
    /// An update of one app only: pacman updates the whole system, so the
    /// review says so and offers « Tout mettre à jour ».
    REVIEW_UPDATE_PARTIAL = "store.review.update.partial";
    REVIEW_UPDATE_ALL = "store.review.update.all";
    REVIEW_UPDATE_ADVANCED_PARTIAL = "store.review.update.advanced.partial";
    REVIEW_UPDATE_ADVANCED_PROTECTED_ELSEWHERE = "store.review.update.advanced.protected_elsewhere";
    REVIEW_UPDATE_ADVANCED_PROTECTED_REMOVED = "store.review.update.advanced.protected_removed";
    REVIEW_REMOVE_TITLE = "store.review.remove.title";
    REVIEW_REMOVE_SUMMARY = "store.review.remove.summary";
    REVIEW_REMOVE_SUMMARY_SIZE = "store.review.remove.summary_size";
    REVIEW_REMOVE_NOTHING = "store.review.remove.nothing";
    REVIEW_REMOVE_BLOCKED = "store.review.remove.blocked";
    /// A removal the store refuses because it would take a part of the
    /// system; Advanced names it (`{{name}}`), asked for or taken along.
    REVIEW_REMOVE_PROTECTED = "store.review.remove.protected";
    REVIEW_REMOVE_ADVANCED_PROTECTED_DIRECT = "store.review.remove.advanced.protected_direct";
    REVIEW_REMOVE_ADVANCED_PROTECTED_DEPENDENCY = "store.review.remove.advanced.protected_dependency";
    /// An AUR app's page while the AUR is on but AUR building is not
    /// installed: where Install would be. Advanced names the package.
    AUR_MISSING_BASIC = "store.aur.missing.basic";
    AUR_MISSING_DETAIL = "store.aur.missing.detail";
    /// An AUR app's page while `base-devel` is not installed: the build
    /// begins by offering to add the tools (the install's own question,
    /// `AUR_CONFIRM_DEPS_*`), said before any press.
    AUR_BUILD_TOOLS = "store.aur.build_tools";
    /// The AUR review (`ui/review/aur`): what a person reads before an
    /// AUR package is built. Plural bases carry their forms in the catalogs.
    AUR_REVIEW_TITLE = "store.aur.review.title";
    AUR_REVIEW_SUMMARY = "store.aur.review.summary";
    AUR_REVIEW_PASSWORD = "store.aur.review.password";
    AUR_REVIEW_META_MAINTAINER = "store.aur.review.meta.maintainer";
    AUR_REVIEW_META_ORPHAN = "store.aur.review.meta.orphan";
    AUR_REVIEW_META_VOTES = "store.aur.review.meta.votes";
    AUR_REVIEW_META_UPDATED = "store.aur.review.meta.updated";
    AUR_REVIEW_OUT_OF_DATE = "store.aur.review.out_of_date";
    AUR_REVIEW_FILES_HEADING = "store.aur.review.files.heading";
    AUR_REVIEW_FILES_TOTAL = "store.aur.review.files.total";
    AUR_REVIEW_FILES_READ = "store.aur.review.files.read";
    AUR_REVIEW_FILES_CLOSE = "store.aur.review.files.close";
    AUR_REVIEW_FILES_READ_MARK = "store.aur.review.files.read_mark";
    AUR_REVIEW_FILES_KIND_PKGBUILD = "store.aur.review.files.kind.pkgbuild";
    AUR_REVIEW_FILES_KIND_INSTALL = "store.aur.review.files.kind.install";
    AUR_REVIEW_FILES_KIND_PATCH = "store.aur.review.files.kind.patch";
    AUR_REVIEW_FILES_KIND_OTHER = "store.aur.review.files.kind.other";
    AUR_REVIEW_FILES_BINARY = "store.aur.review.files.binary";
    AUR_REVIEW_DEPS_HEADING = "store.aur.review.deps.heading";
    AUR_REVIEW_TRUST_ROOT = "store.aur.review.trust.root";
    AUR_REVIEW_TRUST_DEP = "store.aur.review.trust.dep";
    AUR_REVIEW_NETWORK_LABEL = "store.aur.review.network.label";
    AUR_REVIEW_NETWORK_WARNING_DETAIL = "store.aur.review.network.warning.detail";
    AUR_REVIEW_NETWORK_EMPHASIZED_DETAIL = "store.aur.review.network.emphasized.detail";
    AUR_REVIEW_NETWORK_FETCHERS_DETAIL = "store.aur.review.network.fetchers.detail";
    /// A recipe that names neither x86_64 nor `any`: the tick that builds
    /// it anyway (`ignore_arch`), and why it may not build or work.
    AUR_REVIEW_OTHER_ARCH_LABEL = "store.aur.review.other_arch.label";
    AUR_REVIEW_OTHER_ARCH_REASON = "store.aur.review.other_arch.reason";
    AUR_REVIEW_CONFIRM = "store.aur.review.confirm";
    AUR_REVIEW_BLOCKED_UNREAD = "store.aur.review.blocked.unread";
    AUR_REVIEW_BLOCKED_NOT_TRUSTED = "store.aur.review.blocked.not_trusted";
    AUR_REVIEW_BLOCKED_NOT_TRUSTED_DEP = "store.aur.review.blocked.not_trusted_dep";
    AUR_REVIEW_BLOCKED_REFUSED = "store.aur.review.blocked.refused";
    AUR_REVIEW_BLOCKED_OTHER_ARCH = "store.aur.review.blocked.other_arch";
    AUR_REVIEW_BLOCKED_NOT_FOR_THIS_COMPUTER = "store.aur.review.blocked.not_for_this_computer";
    AUR_REVIEW_BLOCKED_STARTED = "store.aur.review.blocked.started";
    AUR_REVIEW_REFUSAL_UNPINNED = "store.aur.review.refusal.unpinned";
    AUR_REVIEW_REFUSAL_WEAK_SUM = "store.aur.review.refusal.weak_sum";
    AUR_REVIEW_REFUSAL_INSECURE = "store.aur.review.refusal.insecure";
    AUR_REVIEW_REFUSAL_SIGNED = "store.aur.review.refusal.signed";
    AUR_REVIEW_REFUSAL_UNUSABLE = "store.aur.review.refusal.unusable";
    AUR_REVIEW_REFUSAL_TOO_MANY_SOURCES = "store.aur.review.refusal.too_many_sources";
    AUR_REVIEW_REFUSAL_INSTALL_NOT_TEXT = "store.aur.review.refusal.install_not_text";
    AUR_REVIEW_ADVANCED_SOURCES = "store.aur.review.advanced.sources";
    AUR_REVIEW_ADVANCED_SOURCE_KIND_ARCHIVE = "store.aur.review.advanced.source.kind.archive";
    AUR_REVIEW_ADVANCED_SOURCE_KIND_FILE = "store.aur.review.advanced.source.kind.file";
    AUR_REVIEW_ADVANCED_SOURCE_KIND_GIT = "store.aur.review.advanced.source.kind.git";
    AUR_REVIEW_ADVANCED_SOURCE_KIND_OTHER = "store.aur.review.advanced.source.kind.other";
    AUR_REVIEW_ADVANCED_SOURCE_ALLOWED = "store.aur.review.advanced.source.allowed";
    AUR_REVIEW_ADVANCED_SOURCE_PINNED = "store.aur.review.advanced.source.pinned";
    AUR_REVIEW_ADVANCED_SOURCE_PINNED_DOWNLOAD = "store.aur.review.advanced.source.pinned_download";
    AUR_REVIEW_ADVANCED_SOURCE_REFUSED = "store.aur.review.advanced.source.refused";
    AUR_REVIEW_ADVANCED_SOURCE_NO_SUM = "store.aur.review.advanced.source.no_sum";
    AUR_REVIEW_ADVANCED_TREE = "store.aur.review.advanced.tree";
    AUR_REVIEW_ADVANCED_NETWORK_ALLOWED = "store.aur.review.advanced.network.allowed";
    AUR_REVIEW_ADVANCED_NETWORK_DENIED = "store.aur.review.advanced.network.denied";
    AUR_REVIEW_ADVANCED_FETCHERS = "store.aur.review.advanced.fetchers";
    AUR_REVIEW_ADVANCED_ACTION = "store.aur.review.advanced.action";
    /// Closing the window while an action runs: the status while the
    /// actions stop (the window closes when they have), and the question
    /// asked while a step past its point of no return still runs.
    CLOSE_STOPPING = "store.close.stopping";
    CLOSE_QUESTION_TITLE = "store.close.question.title";
    /// What the question says of a commit, by what it is for, and of the
    /// keyring's install.
    CLOSE_QUESTION_COMMIT_INSTALL = "store.close.question.commit.install";
    CLOSE_QUESTION_COMMIT_UPDATE = "store.close.question.commit.update";
    CLOSE_QUESTION_COMMIT_REMOVE = "store.close.question.commit.remove";
    CLOSE_QUESTION_COMMIT_OTHER = "store.close.question.commit.other";
    CLOSE_QUESTION_KEYRING = "store.close.question.keyring";
    /// The question's buttons: the first does nothing else, the second
    /// closes the window at once.
    CLOSE_STAY = "store.close.stay";
    CLOSE_NOW = "store.close.now";
    /// The variants of one AUR app (`src/ui/variant_picker.rs`): the
    /// control's label, one segment per kind, the note under the author's
    /// binary, and the question « Installer » asks when the preferred kind
    /// is not one the app has.
    VARIANT_LABEL = "store.variant.label";
    VARIANT_KIND_BINARY = "store.variant.kind.binary";
    VARIANT_KIND_BUILD = "store.variant.kind.build";
    VARIANT_KIND_NIGHTLY = "store.variant.kind.nightly";
    VARIANT_BINARY_NOTE = "store.variant.binary_note";
    VARIANT_ASK_TITLE = "store.variant.ask.title";
    VARIANT_ASK_BODY = "store.variant.ask.body";
    VARIANT_ASK_CANCEL = "store.variant.ask.cancel";
    /// Advanced: the package the chosen variant installs.
    VARIANT_ADVANCED_PACKAGE = "store.variant.advanced.package";
    /// An AUR recipe refused before any build (`src/aur_recipe/policy.rs`):
    /// each reason has a plain `basic` sentence and an Advanced `detail`.
    /// Every source detail takes `{{source}}`, the entry as written.
    RECIPE_REFUSED_NOT_HTTPS_BASIC = "store.recipe.refused.not_https.basic";
    /// `{{scheme}}`.
    RECIPE_REFUSED_NOT_HTTPS_DETAIL = "store.recipe.refused.not_https.detail";
    RECIPE_REFUSED_UNSUPPORTED_VCS_BASIC = "store.recipe.refused.unsupported_vcs.basic";
    /// `{{vcs}}`.
    RECIPE_REFUSED_UNSUPPORTED_VCS_DETAIL = "store.recipe.refused.unsupported_vcs.detail";
    RECIPE_REFUSED_MALFORMED_URL_BASIC = "store.recipe.refused.malformed_url.basic";
    RECIPE_REFUSED_MALFORMED_URL_DETAIL = "store.recipe.refused.malformed_url.detail";
    RECIPE_REFUSED_UNSAFE_HOST_BASIC = "store.recipe.refused.unsafe_host.basic";
    RECIPE_REFUSED_UNSAFE_HOST_DETAIL = "store.recipe.refused.unsafe_host.detail";
    RECIPE_REFUSED_BAD_FILE_NAME_BASIC = "store.recipe.refused.bad_file_name.basic";
    RECIPE_REFUSED_BAD_FILE_NAME_DETAIL = "store.recipe.refused.bad_file_name.detail";
    RECIPE_REFUSED_BAD_FRAGMENT_BASIC = "store.recipe.refused.bad_fragment.basic";
    RECIPE_REFUSED_BAD_FRAGMENT_DETAIL = "store.recipe.refused.bad_fragment.detail";
    RECIPE_REFUSED_NOT_IN_RECIPE_BASIC = "store.recipe.refused.not_in_recipe.basic";
    RECIPE_REFUSED_NOT_IN_RECIPE_DETAIL = "store.recipe.refused.not_in_recipe.detail";
    RECIPE_REFUSED_DUPLICATE_FILE_BASIC = "store.recipe.refused.duplicate_file.basic";
    /// `{{file}}`.
    RECIPE_REFUSED_DUPLICATE_FILE_DETAIL = "store.recipe.refused.duplicate_file.detail";
    RECIPE_REFUSED_NO_CHECKSUM_BASIC = "store.recipe.refused.no_checksum.basic";
    RECIPE_REFUSED_NO_CHECKSUM_DETAIL = "store.recipe.refused.no_checksum.detail";
    RECIPE_REFUSED_SKIPPED_CHECKSUM_BASIC = "store.recipe.refused.skipped_checksum.basic";
    RECIPE_REFUSED_SKIPPED_CHECKSUM_DETAIL = "store.recipe.refused.skipped_checksum.detail";
    RECIPE_REFUSED_WEAK_CHECKSUM_BASIC = "store.recipe.refused.weak_checksum.basic";
    /// `{{algorithms}}`.
    RECIPE_REFUSED_WEAK_CHECKSUM_DETAIL = "store.recipe.refused.weak_checksum.detail";
    RECIPE_REFUSED_SIGNED_SOURCE_BASIC = "store.recipe.refused.signed_source.basic";
    RECIPE_REFUSED_SIGNED_SOURCE_DETAIL = "store.recipe.refused.signed_source.detail";
    RECIPE_REFUSED_ARCHITECTURE_BASIC = "store.recipe.refused.architecture.basic";
    /// `{{architectures}}` (no `{{source}}`).
    RECIPE_REFUSED_ARCHITECTURE_DETAIL = "store.recipe.refused.architecture.detail";
    RECIPE_REFUSED_SIGNING_KEYS_BASIC = "store.recipe.refused.signing_keys.basic";
    /// `{{fingerprints}}` (no `{{source}}`).
    RECIPE_REFUSED_SIGNING_KEYS_DETAIL = "store.recipe.refused.signing_keys.detail";
    RECIPE_REFUSED_TOO_MANY_SOURCES_BASIC = "store.recipe.refused.too_many_sources.basic";
    /// `{{count}}`, `{{max}}`.
    RECIPE_REFUSED_TOO_MANY_SOURCES_DETAIL = "store.recipe.refused.too_many_sources.detail";
    RECIPE_REFUSED_TOO_MANY_GIT_BASIC = "store.recipe.refused.too_many_git.basic";
    /// `{{count}}`, `{{max}}`.
    RECIPE_REFUSED_TOO_MANY_GIT_DETAIL = "store.recipe.refused.too_many_git.detail";
    /// The sandboxed evaluation declares other sources than the reviewed
    /// `.SRCINFO` (`sources_mismatch`).
    RECIPE_REFUSED_SOURCES_MISMATCH_BASIC = "store.recipe.refused.sources_mismatch.basic";
    /// `{{reviewed}}`, `{{evaluated}}`: both lists, untrusted text.
    RECIPE_REFUSED_SOURCES_MISMATCH_DETAIL = "store.recipe.refused.sources_mismatch.detail";
    /// An AUR build plan refused (`src/aur_recipe/deps.rs`): too deep, a
    /// cycle, too big, or a need nobody meets.
    RECIPE_PLAN_TOO_DEEP_BASIC = "store.recipe.plan.too_deep.basic";
    /// `{{chain}}`.
    RECIPE_PLAN_TOO_DEEP_DETAIL = "store.recipe.plan.too_deep.detail";
    RECIPE_PLAN_CYCLE_BASIC = "store.recipe.plan.cycle.basic";
    /// `{{chain}}`.
    RECIPE_PLAN_CYCLE_DETAIL = "store.recipe.plan.cycle.detail";
    RECIPE_PLAN_TOO_MANY_BASIC = "store.recipe.plan.too_many.basic";
    /// `{{max}}`.
    RECIPE_PLAN_TOO_MANY_DETAIL = "store.recipe.plan.too_many.detail";
    RECIPE_PLAN_TOO_MANY_NEEDS_BASIC = "store.recipe.plan.too_many_needs.basic";
    /// `{{max}}`.
    RECIPE_PLAN_TOO_MANY_NEEDS_DETAIL = "store.recipe.plan.too_many_needs.detail";
    RECIPE_PLAN_UNRESOLVED_BASIC = "store.recipe.plan.unresolved.basic";
    /// `{{dep}}`, `{{chain}}`.
    RECIPE_PLAN_UNRESOLVED_DETAIL = "store.recipe.plan.unresolved.detail";
    /// The banner of a debug simulation (`--qa-sim`): nothing is installed.
    /// Only debug code shows them; the keys stay in every build.
    QA_SIM_BANNER = "store.qa.sim.banner";
    /// Advanced: the scenario's file, `{{path}}`.
    QA_SIM_DETAIL = "store.qa.sim.detail";
    /// The AUR flow of one app: its review being prepared, then
    /// why it could not be. Each cause has its own plain sentence; `detail`
    /// carries the exact cause, `{{error}}`, in Advanced.
    AUR_FLOW_PREPARING = "store.aur.flow.preparing";
    AUR_FLOW_FAILED_NOT_FOUND = "store.aur.flow.failed.not_found";
    AUR_FLOW_FAILED_SERVER = "store.aur.flow.failed.server";
    AUR_FLOW_FAILED_OFF = "store.aur.flow.failed.off";
    AUR_FLOW_FAILED_DEV_BUILD = "store.aur.flow.failed.dev_build";
    AUR_FLOW_FAILED_TOO_LARGE = "store.aur.flow.failed.too_large";
    AUR_FLOW_FAILED_UNSAFE_DOWNLOAD = "store.aur.flow.failed.unsafe_download";
    AUR_FLOW_FAILED_CACHE = "store.aur.flow.failed.cache";
    AUR_FLOW_FAILED_STOPPED = "store.aur.flow.failed.stopped";
    AUR_FLOW_FAILED_UNSAFE = "store.aur.flow.failed.unsafe";
    AUR_FLOW_FAILED_UNREADABLE = "store.aur.flow.failed.unreadable";
    AUR_FLOW_FAILED_WRONG = "store.aur.flow.failed.wrong";
    AUR_FLOW_FAILED_TOO_BIG = "store.aur.flow.failed.too_big";
    AUR_FLOW_FAILED_NO_FOLDER = "store.aur.flow.failed.no_folder";
    AUR_FLOW_FAILED_SYSTEM = "store.aur.flow.failed.system";
    AUR_FLOW_FAILED_NO_MANAGER = "store.aur.flow.failed.no_manager";
    AUR_FLOW_FAILED_NO_INDEX = "store.aur.flow.failed.no_index";
    AUR_FLOW_FAILED_NO_NETWORK = "store.aur.flow.failed.no_network";
    AUR_FLOW_FAILED_INTERNAL = "store.aur.flow.failed.internal";
    /// An app installed outside the store, checked again before its
    /// review: no longer one the group's button takes, or a recipe that
    /// would replace a part of the system.
    AUR_FLOW_FAILED_NOT_ELIGIBLE = "store.aur.flow.failed.not_eligible";
    AUR_FLOW_FAILED_SYNC_REPO = "store.aur.flow.failed.sync_repo";
    AUR_FLOW_FAILED_DETAIL = "store.aur.flow.failed.detail";
    /// A reviewed file changed before the build: the review again, of the
    /// recipe as it is now. Advanced names the file.
    AUR_FLOW_CHANGED_BASIC = "store.aur.flow.changed.basic";
    AUR_FLOW_CHANGED_DETAIL = "store.aur.flow.changed.detail";
    /// Above the review of an app installed outside the store: its author
    /// may have changed; and when its recipe was created again after the
    /// install, that it may not be the same app.
    AUR_FLOW_ELSEWHERE = "store.aur.flow.elsewhere";
    AUR_FLOW_RECREATED = "store.aur.flow.recreated";
    /// The action did not start from the review.
    AUR_FLOW_REFUSED = "store.aur.flow.refused";
    AUR_FLOW_OTHER_VARIANTS = "store.aur.flow.other_variants";
    /// An AUR action's phases in the action panel; `confirm` while it waits
    /// on a question. The install's last three are the action's own.
    AUR_FLOW_PHASE_PREPARING = "store.aur.flow.phase.preparing";
    AUR_FLOW_PHASE_FETCHING = "store.aur.flow.phase.fetching";
    AUR_FLOW_PHASE_EVALUATING = "store.aur.flow.phase.evaluating";
    AUR_FLOW_PHASE_BUILDING = "store.aur.flow.phase.building";
    AUR_FLOW_PHASE_SYNCING = "store.aur.flow.phase.syncing";
    AUR_FLOW_PHASE_CHECKING = "store.aur.flow.phase.checking";
    AUR_FLOW_PHASE_CONFIRM = "store.aur.flow.phase.confirm";
    /// The action panel's Advanced lines: the recipe a phase is at, and the
    /// network allowed to a build.
    AUR_FLOW_ADVANCED_NODE = "store.aur.flow.advanced.node";
    AUR_FLOW_ADVANCED_NETWORK = "store.aur.flow.advanced.network";
    /// The build's plan, asked before the build: each recipe with its
    /// version and network, the `-bin` line (`prebuilt`), and the downloads
    /// the store pinned itself under the pinned warning (`pinned_warning`,
    /// verbatim), each on its own line with its sha256 and `pinned_no_check`.
    /// One « Construire » confirms them all.
    AUR_CONFIRM_BUILD_TITLE = "store.aur.confirm.build.title";
    AUR_CONFIRM_BUILD_SUBTITLE = "store.aur.confirm.build.subtitle";
    AUR_CONFIRM_BUILD_HEADLINE = "store.aur.confirm.build.headline";
    AUR_CONFIRM_BUILD_NETWORK_ON = "store.aur.confirm.build.network_on";
    AUR_CONFIRM_BUILD_NETWORK_OFF = "store.aur.confirm.build.network_off";
    AUR_CONFIRM_BUILD_PREBUILT = "store.aur.confirm.build.prebuilt";
    /// A recipe not made for this computer, built anyway: the review's own
    /// tick, repeated here without one.
    AUR_CONFIRM_BUILD_IGNORE_ARCH = "store.aur.confirm.build.ignore_arch";
    AUR_CONFIRM_BUILD_PASSWORD = "store.aur.confirm.build.password";
    AUR_CONFIRM_BUILD_PINNED_HEADING = "store.aur.confirm.build.pinned_heading";
    AUR_CONFIRM_BUILD_PINNED_WARNING = "store.aur.confirm.build.pinned_warning";
    AUR_CONFIRM_BUILD_PINNED_WEAK = "store.aur.confirm.build.pinned_weak";
    AUR_CONFIRM_BUILD_PINNED_SHA256 = "store.aur.confirm.build.pinned_sha256";
    AUR_CONFIRM_BUILD_PINNED_NO_CHECK = "store.aur.confirm.build.pinned_no_check";
    AUR_CONFIRM_BUILD_CONFIRM = "store.aur.confirm.build.confirm";
    AUR_CONFIRM_BUILD_BINARY_UNCHECKED = "store.aur.confirm.build.binary_unchecked";
    /// A recipe: `{{name}}` and `{{version}}`.
    AUR_CONFIRM_NODE = "store.aur.confirm.node";
    /// The build plan's exact facts, then the install's.
    AUR_CONFIRM_ADVANCED_PACKAGES = "store.aur.confirm.advanced.packages";
    AUR_CONFIRM_ADVANCED_SOURCE = "store.aur.confirm.advanced.source";
    AUR_CONFIRM_ADVANCED_SOURCE_PINNED = "store.aur.confirm.advanced.source_pinned";
    AUR_CONFIRM_ADVANCED_GIT = "store.aur.confirm.advanced.git";
    AUR_CONFIRM_ADVANCED_COMMIT = "store.aur.confirm.advanced.commit";
    AUR_CONFIRM_ADVANCED_TREE = "store.aur.confirm.advanced.tree";
    AUR_CONFIRM_ADVANCED_NETWORK = "store.aur.confirm.advanced.network";
    AUR_CONFIRM_ADVANCED_NETWORK_ON = "store.aur.confirm.advanced.network_on";
    AUR_CONFIRM_ADVANCED_NETWORK_OFF = "store.aur.confirm.advanced.network_off";
    AUR_CONFIRM_ADVANCED_FETCHERS = "store.aur.confirm.advanced.fetchers";
    AUR_CONFIRM_ADVANCED_AFTER = "store.aur.confirm.advanced.after";
    AUR_CONFIRM_ADVANCED_REPO_DEPS = "store.aur.confirm.advanced.repo_deps";
    AUR_CONFIRM_ADVANCED_BUILD = "store.aur.confirm.advanced.build";
    AUR_CONFIRM_ADVANCED_FETCHED = "store.aur.confirm.advanced.fetched";
    AUR_CONFIRM_ADVANCED_DOWNLOAD = "store.aur.confirm.advanced.download";
    AUR_CONFIRM_ADVANCED_BASE_TREE = "store.aur.confirm.advanced.base_tree";
    AUR_CONFIRM_ADVANCED_BASE_TREE_CURRENT = "store.aur.confirm.advanced.base_tree_current";
    AUR_CONFIRM_ADVANCED_BASE_TREE_UPDATED = "store.aur.confirm.advanced.base_tree_updated";
    AUR_CONFIRM_ADVANCED_BASE_TREE_CREATED = "store.aur.confirm.advanced.base_tree_created";
    AUR_CONFIRM_ADVANCED_RESOLVERS = "store.aur.confirm.advanced.resolvers";
    AUR_CONFIRM_ADVANCED_RESOLVERS_NONE = "store.aur.confirm.advanced.resolvers_none";
    AUR_CONFIRM_ADVANCED_TRANSACTION = "store.aur.confirm.advanced.transaction";
    AUR_CONFIRM_ADVANCED_SUMMARY = "store.aur.confirm.advanced.summary";
    AUR_CONFIRM_ADVANCED_INSTALL_SCRIPT = "store.aur.confirm.advanced.install_script";
    AUR_CONFIRM_ADVANCED_SHA256 = "store.aur.confirm.advanced.sha256";
    AUR_CONFIRM_ADVANCED_TAKEN = "store.aur.confirm.advanced.taken";
    /// The install, asked once the build is done: what was built and what
    /// it needs from the system's sources, with sizes.
    AUR_CONFIRM_INSTALL_TITLE = "store.aur.confirm.install.title";
    AUR_CONFIRM_INSTALL_SUBTITLE = "store.aur.confirm.install.subtitle";
    AUR_CONFIRM_INSTALL_HEADLINE = "store.aur.confirm.install.headline";
    AUR_CONFIRM_INSTALL_BUILT = "store.aur.confirm.install.built";
    AUR_CONFIRM_INSTALL_NEEDED = "store.aur.confirm.install.needed";
    AUR_CONFIRM_INSTALL_REMOVALS = "store.aur.confirm.install.removals";
    AUR_CONFIRM_INSTALL_SCRIPT = "store.aur.confirm.install.script";
    AUR_CONFIRM_INSTALL_SETID = "store.aur.confirm.install.setid";
    AUR_CONFIRM_INSTALL_UNITS = "store.aur.confirm.install.units";
    AUR_CONFIRM_INSTALL_HOOKS = "store.aur.confirm.install.hooks";
    /// A local run: the warning before the download, the question about the
    /// repository items its builds need, and the one about each built app
    /// (asked before any password).
    AUR_FLOW_WARNING_BASIC = "store.aur.flow.warning.basic";
    AUR_FLOW_WARNING_NEXT = "store.aur.flow.warning.next";
    AUR_FLOW_WARNING_CONTINUE = "store.aur.flow.warning.continue";
    AUR_FLOW_NOT_FOR_THIS_COMPUTER = "store.aur.flow.not_for_this_computer";
    /// Advanced: what stopped it (the build asked to ignore the architecture).
    AUR_FLOW_OTHER_ARCH_DETAIL = "store.aur.flow.other_arch.detail";
    AUR_FLOW_PHASE_LOCAL_DEPS = "store.aur.flow.phase.local_deps";
    AUR_FLOW_PHASE_LOCAL_BUILDING = "store.aur.flow.phase.local_building";
    AUR_CONFIRM_LOCAL_WARNING = "store.aur.confirm.local.warning";
    AUR_CONFIRM_LOCAL_ROOT_SCRIPTS = "store.aur.confirm.local.root_scripts";
    AUR_CONFIRM_LOCAL_FINGERPRINT = "store.aur.confirm.local.fingerprint";
    AUR_CONFIRM_LOCAL_NEEDED = "store.aur.confirm.local.needed";
    AUR_CONFIRM_DEPS_TITLE = "store.aur.confirm.deps.title";
    AUR_CONFIRM_DEPS_SUBTITLE = "store.aur.confirm.deps.subtitle";
    AUR_CONFIRM_DEPS_HEADLINE = "store.aur.confirm.deps.headline";
    AUR_CONFIRM_DEPS_NEEDED = "store.aur.confirm.deps.needed";
    AUR_CONFIRM_DEPS_UPDATES = "store.aur.confirm.deps.updates";
    AUR_CONFIRM_DEPS_PASSWORD = "store.aur.confirm.deps.password";
    /// A change of version to the community's: the removal of the app,
    /// asked once its other version is built and confirmed (`{{name}}` is
    /// the app's name). Each line is an item removed: the app, or what
    /// goes with it.
    AUR_CONFIRM_REMOVE_SUBTITLE = "store.aur.confirm.remove.subtitle";
    AUR_CONFIRM_REMOVE_HEADLINE = "store.aur.confirm.remove.headline";
    AUR_CONFIRM_REMOVE_TARGET = "store.aur.confirm.remove.target";
    AUR_CONFIRM_REMOVE_WITH = "store.aur.confirm.remove.with";
    AUR_CONFIRM_REMOVE_KEPT = "store.aur.confirm.remove.kept";
    AUR_CONFIRM_REMOVE_THEN = "store.aur.confirm.remove.then";
    AUR_CONFIRM_REMOVE_PASSWORD = "store.aur.confirm.remove.password";
    AUR_CONFIRM_REMOVE_CONFIRM = "store.aur.confirm.remove.confirm";
    AUR_CONFIRM_ADVANCED_LOCAL_RECIPE = "store.aur.confirm.advanced.local_recipe";
    AUR_CONFIRM_ADVANCED_LOCAL_RECIPE_ORPHAN = "store.aur.confirm.advanced.local_recipe_orphan";
    /// The two limits of a local AUR install, in Details.
    AUR_CONFIRM_ADVANCED_LOCAL_UNCHECKED = "store.aur.confirm.advanced.local_unchecked";
    AUR_CONFIRM_ADVANCED_LOCAL_STAYS = "store.aur.confirm.advanced.local_stays";
    /// The Activity screen and the header's indicator (`src/ui/activity.rs`):
    /// the title, its three groups, the empty state and its link, the name
    /// of the system's own actions, the words that name the work, what the
    /// indicator's tip and label say (one line per count; a wait for the
    /// password says what the action's own panel says, `ACTION_PASSWORD`),
    /// « Continuer en arrière-plan » and the closing question's way to the
    /// screen. Advanced adds the commands and the output.
    ACTIVITY_TITLE = "store.activity.title";
    ACTIVITY_GROUP_RUNNING = "store.activity.group.running";
    ACTIVITY_GROUP_WAITING = "store.activity.group.waiting";
    ACTIVITY_GROUP_FINISHED = "store.activity.group.finished";
    ACTIVITY_EMPTY_TITLE = "store.activity.empty.title";
    ACTIVITY_EMPTY_ACTION = "store.activity.empty.action";
    ACTIVITY_SYSTEM = "store.activity.system";
    /// A headless install Settings ran (`--install-headless`), as its
    /// journal record names who started it.
    ACTIVITY_SETTINGS = "store.activity.settings";
    ACTIVITY_APP_UNKNOWN = "store.activity.app_unknown";
    ACTIVITY_WORK_INSTALL = "store.activity.work.install";
    ACTIVITY_WORK_REMOVE = "store.activity.work.remove";
    ACTIVITY_WORK_UPDATE = "store.activity.work.update";
    ACTIVITY_INDICATOR_FAILED = "store.activity.indicator.failed";
    ACTIVITY_INDICATOR_ATTENTION = "store.activity.indicator.attention";
    ACTIVITY_INDICATOR_RUNNING = "store.activity.indicator.running";
    ACTIVITY_INDICATOR_QUEUED = "store.activity.indicator.queued";
    ACTIVITY_INDICATOR_DONE = "store.activity.indicator.done";
    ACTIVITY_BACKGROUND = "store.activity.background";
    ACTIVITY_SEE = "store.activity.see";
    ACTIVITY_ADVANCED_SHOW = "store.activity.advanced.show";
    ACTIVITY_ADVANCED_HIDE = "store.activity.advanced.hide";
    ACTIVITY_ADVANCED_JUMP = "store.activity.advanced.jump";
    ACTIVITY_ADVANCED_COPY = "store.activity.advanced.copy";
    /// The Flathub card (first run): its title, then the line about what Flathub brings to the Store.
    WELCOME_FLATHUB_TITLE = "store.welcome.flathub.title";
    WELCOME_FLATHUB_BODY = "store.welcome.flathub.body";
    /// The one claim about Hyprnux: a denial, never a promise.
    WELCOME_FLATHUB_UNREVIEWED = "store.welcome.flathub.unreviewed";
    /// The card when Flathub exists only for the whole computer.
    WELCOME_FLATHUB_SYSTEM_ONLY = "store.welcome.flathub.system_only";
    /// Edition notes under the card (Pro: 7 days, Enterprise: 30 days).
    WELCOME_FLATHUB_NOTE_PRO = "store.welcome.flathub.note_pro";
    WELCOME_FLATHUB_NOTE_ENTERPRISE = "store.welcome.flathub.note_enterprise";
    /// The main button: adds Flathub.
    WELCOME_FLATHUB_ADD = "store.welcome.flathub.add";
    /// The other button: a kept « no ».
    WELCOME_FLATHUB_NOT_NOW = "store.welcome.flathub.not_now";
    WELCOME_FLATHUB_ADDING = "store.welcome.flathub.adding";
    /// Says nothing about what was or was not changed: the failure can come after Flathub was written.
    WELCOME_FLATHUB_NOT_ADDED = "store.welcome.flathub.not_added";
    /// Advanced: `{{file}}` is the file the source is read from.
    WELCOME_FLATHUB_ADVANCED_DETAIL = "store.welcome.flathub.advanced.detail";
    /// The Flathub card without Flatpak: the line that says the Store does all of it.
    WELCOME_FLATPAK_BODY = "store.welcome.flatpak.body";
    /// Its main button: opens the review of Flatpak's install.
    WELCOME_FLATPAK_ENABLE = "store.welcome.flatpak.enable";
    WELCOME_FLATPAK_INSTALLING = "store.welcome.flatpak.installing";
    /// The install did not end well: nothing claimed about what changed.
    WELCOME_FLATPAK_NOT_INSTALLED = "store.welcome.flatpak.not_installed";
    /// Flatpak is there and Flathub is not: offered again, alone.
    WELCOME_FLATPAK_FLATHUB_NOT_ADDED = "store.welcome.flatpak.flathub_not_added";
    /// The name of Flatpak's install, in its review and in Activity.
    WELCOME_FLATPAK_NAME = "store.welcome.flatpak.name";
    /// Advanced: `{{file}}` is the file the source is read from.
    WELCOME_FLATPAK_ADVANCED_DETAIL = "store.welcome.flatpak.advanced.detail";
    /// The banner over Discover: the offer goes on after « Pas maintenant ».
    WELCOME_BANNER_TEXT = "store.welcome.banner.text";
    /// Its one button: the card's main action, whatever it is for this system.
    WELCOME_BANNER_ENABLE = "store.welcome.banner.enable";
    /// The line over the page when the add ended on something that is not Flathub.
    FLATHUB_ALERT_NOT_FLATHUB = "store.flathub.alert.not_flathub";
    /// The line over the page when « Ajouter » was pressed on the card of `--qa-flathub`: nothing was added.
    /// Only debug code shows it; the key stays in every build.
    FLATHUB_ALERT_SIMULATED = "store.flathub.alert.simulated";
    /// The line over the page when a review was asked from a source that is gone, off, or called flathub without being Flathub.
    FLATHUB_ALERT_SOURCE_UNUSABLE_BASIC = "store.flathub.alert.source_unusable.basic";
    FLATHUB_ALERT_SOURCE_UNUSABLE_DETAIL = "store.flathub.alert.source_unusable.detail";
    /// The permissions block of a Flatpak review: its heading, then one line per kind of access.
    REVIEW_FLATPAK_HEADING = "store.review.flatpak.heading";
    /// The install's box: unchecked, the app is for everyone.
    REVIEW_FLATPAK_ONLY_ME = "store.review.flatpak.only_me";
    /// Under the box of a standard account, which installs for itself.
    REVIEW_FLATPAK_ADMIN_ONLY = "store.review.flatpak.admin_only";
    /// Under the box, unchecked: who the app is for.
    REVIEW_FLATPAK_FOR_EVERYONE = "store.review.flatpak.for_everyone";
    /// Under it, when the install for everyone also adds Flathub to the whole machine.
    REVIEW_FLATPAK_ADDS_FLATHUB = "store.review.flatpak.adds_flathub";
    /// Under the review of an install that was to be for everyone and is for the person only: the source for everyone cannot be used.
    REVIEW_FLATPAK_FELL_BACK_BASIC = "store.review.flatpak.fell_back.basic";
    /// Same place, for an app that does not come from Flathub: the source is fine, so the line says it is the app.
    REVIEW_FLATPAK_FELL_BACK_BASIC_NOT_FLATHUB = "store.review.flatpak.fell_back.basic_not_flathub";
    /// Advanced, after the line above: the system's `flathub` is at another address.
    REVIEW_FLATPAK_FELL_BACK_DETAIL_ELSEWHERE = "store.review.flatpak.fell_back.detail.elsewhere";
    /// Advanced: the system's `flathub` has its signature checks off.
    REVIEW_FLATPAK_FELL_BACK_DETAIL_UNSIGNED = "store.review.flatpak.fell_back.detail.unsigned";
    /// Advanced: the system's `flathub` is switched off.
    REVIEW_FLATPAK_FELL_BACK_DETAIL_DISABLED = "store.review.flatpak.fell_back.detail.disabled";
    /// Advanced: the app does not come from Flathub, so it is never installed for everyone.
    REVIEW_FLATPAK_FELL_BACK_DETAIL_NOT_FLATHUB = "store.review.flatpak.fell_back.detail.not_flathub";
    REVIEW_FLATPAK_NONE = "store.review.flatpak.none";
    REVIEW_FLATPAK_NETWORK = "store.review.flatpak.network";
    REVIEW_FLATPAK_FILES_HOME = "store.review.flatpak.files_home";
    REVIEW_FLATPAK_FILES_ALL = "store.review.flatpak.files_all";
    /// Plural: `{{count}}` is the number of other places.
    REVIEW_FLATPAK_FILES_SOME = "store.review.flatpak.files_some";
    REVIEW_FLATPAK_DEVICES_ALL = "store.review.flatpak.devices_all";
    REVIEW_FLATPAK_DEVICES_SOME = "store.review.flatpak.devices_some";
    REVIEW_FLATPAK_SOUND = "store.review.flatpak.sound";
    REVIEW_FLATPAK_SCREEN = "store.review.flatpak.screen";
    REVIEW_FLATPAK_PROGRAMS = "store.review.flatpak.programs";
    /// The warning lines, shown first: reaching past its own space, loosening it for developer tools, saved keys and smart cards, files that run at sign-in.
    REVIEW_FLATPAK_ESCAPES = "store.review.flatpak.escapes";
    REVIEW_FLATPAK_DEVEL = "store.review.flatpak.devel";
    REVIEW_FLATPAK_SECRETS = "store.review.flatpak.secrets";
    REVIEW_FLATPAK_STARTUP = "store.review.flatpak.startup";
    REVIEW_FLATPAK_PRINTING = "store.review.flatpak.printing";
    REVIEW_FLATPAK_HARDWARE = "store.review.flatpak.hardware";
    /// The banner over the list when an update asks for more.
    REVIEW_FLATPAK_ADDED = "store.review.flatpak.added";
    REVIEW_FLATPAK_UNREVIEWED = "store.review.flatpak.unreviewed";
    /// The last line of the permission list when it was cut short: the app asks for more than the list shows.
    REVIEW_FLATPAK_MORE = "store.review.flatpak.more";
    /// A line of the permission list when the app asks for access the store does not read (a group or a key of its metadata the summary leaves out).
    REVIEW_FLATPAK_UNLISTED = "store.review.flatpak.unlisted";
    /// Advanced: the raw permission values, one label per kind.
    REVIEW_FLATPAK_ADVANCED_HEADING = "store.review.flatpak.advanced.heading";
    REVIEW_FLATPAK_ADVANCED_LABEL_NETWORK = "store.review.flatpak.advanced.label_network";
    REVIEW_FLATPAK_ADVANCED_LABEL_FILESYSTEMS = "store.review.flatpak.advanced.label_filesystems";
    REVIEW_FLATPAK_ADVANCED_LABEL_DEVICES = "store.review.flatpak.advanced.label_devices";
    /// A technical term on purpose.
    REVIEW_FLATPAK_ADVANCED_LABEL_SOCKETS = "store.review.flatpak.advanced.label_sockets";
    REVIEW_FLATPAK_ADVANCED_LABEL_SESSION_BUS = "store.review.flatpak.advanced.label_session_bus";
    REVIEW_FLATPAK_ADVANCED_LABEL_SYSTEM_BUS = "store.review.flatpak.advanced.label_system_bus";
    REVIEW_FLATPAK_ADVANCED_LABEL_FEATURES = "store.review.flatpak.advanced.label_features";
    REVIEW_FLATPAK_ADVANCED_LABEL_PERSISTENT = "store.review.flatpak.advanced.label_persistent";
    REVIEW_FLATPAK_ADVANCED_YES = "store.review.flatpak.advanced.yes";
    REVIEW_FLATPAK_ADVANCED_NO = "store.review.flatpak.advanced.no";
    REVIEW_FLATPAK_ADVANCED_NONE = "store.review.flatpak.advanced.none";
    /// The badge of a Flatpak app installed for everyone on this computer.
    FLATPAK_SYSTEM_BADGE = "store.flatpak.system_badge";
    /// The badge’s tooltip.
    FLATPAK_SYSTEM_BADGE_ABOUT = "store.flatpak.system_badge_about";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_lives_in_the_store_namespace() {
        for key in ALL {
            assert!(key.path().starts_with("store."), "{}", key.path());
        }
    }

    #[test]
    fn no_key_is_declared_twice() {
        let mut paths: Vec<&str> = ALL.iter().map(|key| key.path()).collect();
        paths.sort_unstable();
        let before = paths.len();
        paths.dedup();
        assert_eq!(before, paths.len());
    }

    /// A name is its path without `store.`, upper-cased, dots as
    /// underscores: `advanced` and `detail` segments show in the name.
    #[test]
    fn every_constant_is_named_after_its_path() {
        for (name, key) in NAMED {
            let expected = key.path()["store.".len()..]
                .replace('.', "_")
                .to_uppercase();
            assert_eq!(*name, expected, "{}", key.path());
        }
        assert_eq!(NAMED.len(), ALL.len());
    }
}
