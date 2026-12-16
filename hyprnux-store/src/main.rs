//! Hyprnux Store: the Hyprnux app store. See `docs/architecture.md` for the
//! design.

// The actions the window starts: the engine, and what each one shows.
mod actions;
// What the Store turns on once it has installed a package: the entries the
// packages ship (`docs/headless-install.md`, section 11).
#[cfg_attr(not(test), allow(dead_code))]
mod activation;
// Whether the person's account is an administrator's (polkit's `wheel`
// rule): who may install Flatpak apps for everyone.
#[cfg(feature = "net")]
mod admin;
mod app;
// Automatic updates: the schedule's timer drop-in (`--apply-schedule`) and,
// with `net`, the person's own Flatpak apps updated (`--auto-update`).
mod autoupdate;
// The AUR shown (`sources.aur.browse` read only, or `sources.aur.enabled`):
// its archive's reader, its cache and, with `net`, the update check's fetch
// of it; and the review an AUR install starts from (its snapshots, kept
// recipes and build request).
mod aur;
// The single instance on the session bus; with `net`, NetworkManager's
// connectivity on the system bus and the update check's notification.
mod bus;
// Detected at startup (`sources`), not wired to a screen yet: the planner
// and the execution seam are the next steps. Tests see the real picture: an
// item no test reaches is flagged there.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod backend;
// An AUR recipe read and judged before anything of it runs: the
// `.SRCINFO` reader, its sources and the rules they must meet, the AUR
// dependency plan and the git pins. Pure: no process, no
// network, no file.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod aur_recipe;
// The AUR checker's code (`hyprnux-store-aurbuild-check`, its own program):
// the app's crate holds it for its tests and for the helper's half of its
// answer.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod aurcheck;
// The separate programs' guard before an `exec` (the checker's plan mode,
// the stage program): the app's crate holds it for its tests.
#[cfg_attr(not(test), allow(dead_code))]
mod cloexec;
// The user's cache folder, behind its seam; the AppStream fetch (`net`
// feature) writes there.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
mod cache_dir;
mod calendar;
// The catalog model, above the backends; the screens read its snapshot.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod catalog;
mod cli;
// The store's own settings and the administrator's locks, followed from
// startup by `sources`; no screen reads them yet.
mod config;
// How a run of the root helper asks for root (pkexec, a test stand-in, or
// nothing), with the entry point checked first; no click starts one yet.
#[cfg_attr(not(test), allow(dead_code))]
mod elevation;
// The edition this system is (os-release's `VARIANT_ID`): the Flathub card
// says from it that Flathub's apps are not held back (`net` feature).
#[cfg_attr(not(feature = "net"), allow(dead_code))]
mod edition;
// The wait on a private FIFO: the window gate's and the debug simulation's
// holds.
#[cfg(any(feature = "window-gate", debug_assertions))]
mod fifo_wait;
// The app's `flock` calls: without waiting, waited for, or waited for up to
// a bound, and let go.
mod flock;
// The root helper's code, built into its own entry points (src/bin/); here
// for its tests and for the protocol types the app's client shares.
#[cfg_attr(not(test), allow(dead_code))]
mod helper;
// `--install-headless` and `--plan`: one listed package installed with no
// window, as Settings runs it (`docs/headless-install.md`).
#[cfg_attr(not(test), allow(dead_code))]
mod headless;
// Hashes and ids in lowercase hex, shared with the root helper.
mod hex;
mod i18n;
// App icons from the local theme, drawn on the cards.
mod icons;
// Validated names, the only way a name reaches an argv.
mod ident;
// The characters no text from outside brings to the screen: one list for
// the links, the Flatpak review and the catalog's text.
mod invisible;
// Flatpak as the user for the automatic updates: its runs' argvs, which
// `process` holds them to.
#[cfg(feature = "net")]
mod flatpak_argv;
// Pages asked for from outside the window (command line, other launches):
// one bounded parser, pages only.
mod link;
// An app page's screenshots: the consent-gated fetch, the `media/` cache
// and the bounded decode (`net` feature).
#[cfg(feature = "net")]
mod media;
// The store's own HTTPS calls, behind one seam (`net` feature); the
// update check's refresh of the private database copy is its first caller.
#[cfg(feature = "net")]
mod net;
// The layer above the backends: the window's installs run through its
// engine; the rest (remove, update) waits for its screens.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod planner;
// A folder private to the user and the atomic writes into it.
mod private_dir;
// The one rule for a seam's real side (network, state folder).
mod seam;
// The one place a process starts; the pacman backend is its first user. Its
// root runs ([`process::Mutation`]) are the root helper's: the app starts
// none.
#[cfg_attr(not(test), allow(dead_code))]
mod process;
// One Store transaction at a time across processes: the root lane's
// `flock` in the runtime folder (headless runs, and the window's root steps).
#[cfg_attr(not(test), allow(dead_code))]
mod root_lane;
// Who may run what the window confirms: decided once at startup.
mod runners;
// Folding for the search; the AppStream search shares it later.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod search_text;
// Basic or Advanced as Settings' switch says, followed by inotify.
mod settings_level;
// Detection of the package managers: the app keeps the registry, no screen
// reads it yet.
mod sources;
// The store's state folder, behind its seam, beside the cache folder; the
// update check's file is its first user.
mod state_dir;
#[cfg(test)]
mod test_support;
// The screens and the pieces they share.
mod ui;
// The URL grammar: the network seam's, and a `.flatpakref`'s Flathub check.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
mod url;

/// The root the closed list is read from: the system's. A debug build run
/// under the test stand-in for the elevation reads that stand-in's sandbox
/// instead, so a process test ships its own entries; a release build never
/// reads a sandbox.
fn headless_root() -> backend::SystemRoot {
    #[cfg(all(debug_assertions, not(test)))]
    {
        if let Some(root) = elevation::Elevation::stand_in_sandbox()
            .and_then(|base| backend::SystemRoot::sandbox(base).ok())
        {
            return root;
        }
    }
    backend::SystemRoot::real()
}

/// `--install-headless <name>` on the real system: its stream on stdout,
/// its controls from stdin and the signals; the exit status.
fn headless_install(name: &ident::PackageName, signals: Option<helper::signals::Signals>) -> u8 {
    use std::io::Write;
    use std::sync::{mpsc, Arc, Mutex};

    use headless::control::{read_controls, Input};

    let (send, inputs) = mpsc::channel::<Input>();
    {
        let send = Mutex::new(send.clone());
        let _ = std::thread::Builder::new()
            .name("headless-stdin".into())
            .spawn(move || {
                read_controls(std::io::stdin().lock(), &|input| {
                    let _ = send
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .send(input);
                });
            });
    }
    match signals {
        Some(signals) => {
            let send = send.clone();
            let _ = std::thread::Builder::new()
                .name("headless-signals".into())
                .spawn(move || {
                    let mut bytes = [0u8; 64];
                    // One byte per signal; the pipe gone or broken, no more.
                    while let Ok(1..) = rustix::io::read(signals.fd(), &mut bytes) {
                        if send.send(Input::Signal).is_err() {
                            return;
                        }
                    }
                });
        }
        None => eprintln!("hyprnux-store: the signals could not be blocked"),
    }
    drop(send);
    let root = rustix::process::geteuid().is_root();
    if root {
        eprintln!("hyprnux-store: --install-headless runs as the user, never as root");
    }
    let system = sources::System::real();
    #[cfg(feature = "net")]
    let network = sources::updates::SystemNetwork;
    let seams = headless::run::Seams {
        list: headless::list::of_system(&headless_root()),
        store_version: env!("CARGO_PKG_VERSION"),
        runtime: if root {
            None
        } else {
            private_dir::RuntimeDir::from_env().ok()
        },
        backend: Box::new(move || headless_backend(&system)),
        #[cfg(feature = "net")]
        network: &network,
        runner: Box::new(|backend| {
            // The window's own decision: a test stand-in only in a debug
            // build, never a fallback to the real prompt.
            match runners::Runners::with_helper(
                elevation::Elevation::from_env(),
                elevation::helper_installed,
            ) {
                runners::Runners::Real(elevation) => Ok(Arc::new(
                    planner::pacman_runner::PacmanRunner::new(Arc::clone(backend), elevation),
                )
                    as Arc<dyn planner::StepRunner>),
                runners::Runners::NoHelper => Err(headless::line::Code::NotInstalled),
                _ => Err(headless::line::Code::Internal),
            }
        }),
        journal: planner::journal::Journal::new(state_dir::StateDir::real()),
        out: Arc::new(|line: &[u8]| {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(line);
            let _ = stdout.flush();
        }),
        plan_cap: headless::PLAN_CAP,
    };
    headless::run::install(name, seams, inputs)
}

/// `--plan <name>` on the real system: its line and its exit status.
fn headless_plan(name: &ident::PackageName) -> (String, u8) {
    if rustix::process::geteuid().is_root() {
        eprintln!("hyprnux-store: --plan runs as the user, never as root");
        return headless::run::refused_as_root();
    }
    let system = sources::System::real();
    headless::run::plan(
        name,
        headless::run::PlanSeams {
            list: headless::list::of_system(&headless_root()),
            backend: Box::new(move || headless_backend(&system)),
            plan_cap: headless::PLAN_CAP,
        },
    )
}

/// pacman's backend for a headless run: refused as `policy` when the
/// settings or the administrator switched the pacman source off.
fn headless_backend(
    system: &sources::System,
) -> Result<std::sync::Arc<backend::pacman::backend::PacmanBackend>, headless::line::Code> {
    let config = system.config.load();
    let on = sources::wanted(&config)
        .iter()
        .any(|&(source, off)| source == ident::SourceId::Pacman && off.is_none());
    if !on {
        return Err(headless::line::Code::Policy);
    }
    system.probe.pacman().map_err(|_| {
        eprintln!("hyprnux-store: pacman is not usable here");
        headless::line::Code::Internal
    })
}

fn main() -> iced::Result {
    hyprnux_ui::allow_compositor();
    // Before anything can log: the shared i18n crate's messages start with
    // this name.
    hyprnux_i18n::log::set_app_name("hyprnux-store");
    // Parsed before anything touches the display: `--help` and every
    // refused command line leave without opening a window.
    let options = match cli::parse_os(std::env::args_os().skip(1)) {
        Ok(cli::Command::Help) => {
            print!("{}", cli::help_text());
            std::process::exit(0);
        }
        Ok(cli::Command::CheckLocales) => {
            let report = i18n::check::check_package();
            print!("{}", report.render());
            std::process::exit(if report.is_ok() { 0 } else { 1 });
        }
        Ok(cli::Command::CheckSources) => match sources::check::check(&sources::System::real()) {
            Ok(report) => {
                print!("{report}");
                std::process::exit(0);
            }
            Err(why) => {
                eprintln!("hyprnux-store: {why}");
                std::process::exit(1);
            }
        },
        Ok(cli::Command::CheckUpdates { await_open }) => {
            // Before the real system is put together: a root run is refused.
            if let Err(why) = sources::updates::refuse_root(rustix::process::geteuid().as_raw()) {
                eprintln!("hyprnux-store: {why}");
                std::process::exit(1);
            }
            let system = sources::System::real();
            let state = state_dir::StateDir::real();
            #[cfg(feature = "net")]
            let notifier = sources::updates::Notifier {
                bus: bus::Bus::session(),
                i18n: || i18n::I18n::resolve(None),
                await_open,
            };
            #[cfg(feature = "net")]
            let checked = sources::updates::run(
                &system,
                &state,
                &cache_dir::CacheDir::real(),
                &sources::updates::SystemNetwork,
                &notifier,
            );
            #[cfg(not(feature = "net"))]
            let checked = {
                // Without the notification there is nothing to wait for.
                let _ = await_open;
                sources::updates::run(&system, &state)
            };
            match checked {
                Ok(checked) => {
                    print!("{}", checked.report);
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                    // `run` has returned: the list is written and the lock,
                    // held inside it, let go. Only then the notification's
                    // « Open » is waited for, bounded.
                    #[cfg(feature = "net")]
                    if let Some(watch) = checked.watch {
                        sources::updates::action::wait(
                            watch,
                            sources::updates::action::ACTION_WAIT_MAX,
                        );
                    }
                    std::process::exit(0);
                }
                Err(why) => {
                    eprintln!("hyprnux-store: {why}");
                    std::process::exit(1);
                }
            }
        }
        Ok(cli::Command::ApplySchedule) => {
            if let Err(why) = autoupdate::apply::refuse_root(rustix::process::geteuid().as_raw()) {
                eprintln!("hyprnux-store: {why}");
                std::process::exit(1);
            }
            let root = backend::SystemRoot::real();
            let config = config::ConfigSource::for_config_home(
                &root,
                i18n::language::user_config_home().as_deref(),
            );
            match autoupdate::apply::run(
                &config,
                &autoupdate::unit_dir::UserUnitDir::real(),
                &bus::Bus::session(),
            ) {
                Ok(report) => {
                    print!("{}", report.render());
                    std::process::exit(if report.failed() { 1 } else { 0 });
                }
                Err(why) => {
                    eprintln!(
                        "hyprnux-store: the schedule was not applied ({}): {why}",
                        why.word()
                    );
                    std::process::exit(1);
                }
            }
        }
        #[cfg(feature = "net")]
        Ok(cli::Command::AutoUpdate) => {
            if let Err(why) = autoupdate::install::refuse_root(rustix::process::geteuid().as_raw())
            {
                eprintln!("hyprnux-store: {why}");
                std::process::exit(1);
            }
            let root = backend::SystemRoot::real();
            let config = config::ConfigSource::for_config_home(
                &root,
                i18n::language::user_config_home().as_deref(),
            );
            // Only a release build updates: a debug build's runs are all
            // refused, so it reads and reports but installs nothing.
            let exec = match seam::real_decision(cfg!(test), cfg!(debug_assertions)) {
                seam::RealDecision::Real => process::Exec::real(),
                seam::RealDecision::Refuse | seam::RealDecision::Panic => process::Exec::Refuse,
            };
            let report = autoupdate::install::run(&autoupdate::install::Seams {
                config: &config,
                network: &|| bus::nm::read_once(&bus::Bus::system()),
                power: &|| autoupdate::power::read_once(&bus::Bus::system()),
                exec: &exec,
                notify: &bus::Bus::session(),
                i18n: || i18n::I18n::resolve(None),
            });
            print!("{}", report.render());
            std::process::exit(if report.failed() { 1 } else { 0 });
        }
        #[cfg(not(feature = "net"))]
        Ok(cli::Command::AutoUpdate) => {
            eprintln!("hyprnux-store: this build has no network: --auto-update does nothing");
            std::process::exit(0);
        }
        Ok(cli::Command::InstallHeadless(name)) => {
            // First, while this is the only thread: every later one inherits
            // the mask, and the children get theirs back (`src/process.rs`).
            let signals = helper::signals::Signals::block().ok();
            std::process::exit(i32::from(headless_install(&name, signals)));
        }
        Ok(cli::Command::ActivationService { settle }) => {
            // First, while this is the only thread (as for a headless run).
            let signals = helper::signals::Signals::block().ok();
            std::process::exit(i32::from(activation::service::run_real(settle, signals)));
        }
        Ok(cli::Command::Plan(name)) => {
            let (line, exit) = headless_plan(&name);
            print!("{line}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            std::process::exit(i32::from(exit));
        }
        Ok(cli::Command::CheckCatalog(options)) => {
            let lang = i18n::I18n::resolve(options.lang.as_deref()).catalog_lang();
            let system = sources::System::real();
            let appstream = catalog::source::AppStreamSource::real(
                system.probe.root(),
                options.qa_appstream_dir.clone(),
            );
            let editorial = catalog::editorial::EditorialSource::real(
                system.probe.root(),
                options.qa_editorial_dir.clone(),
            );
            match catalog::check::check(&system, &appstream, &editorial, &lang) {
                Ok(report) => {
                    print!("{report}");
                    std::process::exit(0);
                }
                Err(why) => {
                    eprintln!("hyprnux-store: {why}");
                    std::process::exit(1);
                }
            }
        }
        Ok(cli::Command::Run(options)) => {
            // A QA folder that cannot be read refuses the run: the system's
            // folder or file is never read in its place.
            if let Some(dir) = &options.qa_appstream_dir {
                let state = catalog::swcatalog::folder_state(dir);
                if !matches!(state, catalog::swcatalog::State::Present) {
                    eprintln!(
                        "hyprnux-store: the AppStream folder given is {}: nothing is read instead",
                        state.word()
                    );
                    std::process::exit(1);
                }
            }
            if let Some(dir) = &options.qa_editorial_dir {
                let editorial = catalog::editorial::EditorialSource::qa(dir.clone());
                if let Some(word) = editorial.qa_refusal() {
                    eprintln!(
                        "hyprnux-store: the editorial file given is {word}: nothing is read instead"
                    );
                    std::process::exit(1);
                }
            }
            options
        }
        Err(why) => {
            eprintln!("hyprnux-store: {why}");
            eprintln!("Try 'hyprnux-store --help'.");
            std::process::exit(2);
        }
    };

    // Who may run what the window confirms, decided before any window: a
    // simulation whose fixture cannot be used refuses the run, and nothing
    // runs in its place.
    let runners = match runners::Runners::from_startup(&options) {
        Ok(runners) => runners,
        Err(why) => {
            eprintln!("hyprnux-store: {why}");
            std::process::exit(2);
        }
    };
    // A simulation keeps out of the session's store: it neither hands its
    // page to a store already running nor answers other launches.
    #[cfg(debug_assertions)]
    let simulated = match runners.simulation() {
        Some(kit) => {
            eprintln!(
                "{}: nothing is really installed (scenario {})",
                runners::sim_script::LOG,
                kit.path().display()
            );
            if let Some(fifo) = kit.hold_fifo() {
                eprintln!(
                    "{}: each hold waits for printf n > {}",
                    runners::sim_script::LOG,
                    fifo.display()
                );
            }
            true
        }
        None => false,
    };
    #[cfg(not(debug_assertions))]
    let simulated = false;

    // One store per session: a store already running gets this launch's page
    // (or is just asked to show itself), and this one leaves without a
    // window. No bus, or no answer: this window opens on its own.
    let token = std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .and_then(|token| link::ActivationToken::parse(&token));
    let served = if simulated {
        None
    } else {
        match bus::application::start(&bus::Bus::session(), options.open.as_ref(), token.as_ref()) {
            bus::application::Startup::Forwarded => std::process::exit(0),
            bus::application::Startup::Window(served) => served,
        }
    };
    // The connection stays open while the window runs; the window reads the
    // requests (taken once, by the one boot).
    let (_connection, requests) = match served {
        Some(served) => (Some(served.connection), Some(served.requests)),
        None => (None, None),
    };
    let requests = std::sync::Mutex::new(requests);

    // One probe at startup (a single bounded `hyprctl` call): whether the
    // compositor blurs behind this window. Outside Hyprland it answers
    // `false`; inside, a `hyprctl` that fails or times out answers `true`
    // (the shared probe assumes the plugin is there), unlike Settings, which
    // takes the opaque look then.
    let has_compositor_blur = hyprnux_ui::hyprland::has_compositor_blur();

    // Where the actions are kept: the user's state folder, in every build
    // but a test. Nothing is opened until an action starts.
    let journal = planner::journal::Journal::new(state_dir::StateDir::real());

    let mut app = iced::daemon(
        move || {
            let requests = requests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            app::StoreApp::new(
                has_compositor_blur,
                options.clone(),
                requests,
                journal.clone(),
                runners.clone(),
            )
        },
        app::StoreApp::update,
        app::StoreApp::view,
    )
    .title(app::StoreApp::title)
    .theme(app::StoreApp::theme)
    .subscription(app::StoreApp::subscription)
    // MUST stay `false`: `iced_wgpu` 0.14.0's MSAA resolve path drops all
    // but a trailing subset of `canvas`-produced mesh geometry whenever
    // more than one canvas-backed widget paints in the same frame — the
    // window-controls cluster draws every chrome glyph as vector canvas
    // geometry (see `hyprnux-ui`'s CONTRIBUTING.md, section
    // "Window chrome"), so this must match the showcase's own setting.
    .antialiasing(false)
    // Before the first frame: a `font::load` task lands a few frames in,
    // and an icon drawn before it stays the wrong glyph while on screen.
    .font(hyprnux_ui::icons::PHOSPHOR_FONT_BYTES);
    // Every face the toolkit ships (each DM Sans weight upright and italic,
    // JetBrains Mono): a bold or italic text missing its face would draw in
    // a fallback font.
    for face in hyprnux_ui::fonts::EMBEDDED {
        app = app.font(face);
    }
    app.run()
}
