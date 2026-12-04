//! The words people type for a job, in French and English, and what they
//! stand for in the catalog.
//!
//! A typed phrase (« traitement de texte », "word processor") rarely is in
//! an app's own text: AppStream says it with a category (`WordProcessor`)
//! or a keyword. Each entry here maps phrases to such targets, so the query
//! is expanded, never pointed at one app: every app the catalog files under
//! the category is found, today's and tomorrow's. Phrases are written as
//! people type them and folded when the index is built (accents and case
//! do not matter); targets are freedesktop.org categories
//! (<https://specifications.freedesktop.org/menu-spec/latest/category-registry.html>)
//! or keywords in English, the language AppStream data is written in. No
//! entry names an app id: each job here has a category or a keyword.
//!
//! Keep it short: a phrase belongs here only when typing it should find
//! apps that never use its words.

use Target::{AllCategories, Category, Keyword};

/// What a phrase stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The apps filed under this category.
    Category(&'static str),
    /// The apps filed under all of these categories (`Video` and `Player`).
    AllCategories(&'static [&'static str]),
    /// The apps with this word in a keyword, a name, an id or a package
    /// name.
    Keyword(&'static str),
}

/// One job: the phrases that name it, and the targets any of them matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Synonym {
    pub phrases: &'static [&'static str],
    pub targets: &'static [Target],
}

/// The table, one job per entry, French phrases first.
pub const SYNONYMS: &[Synonym] = &[
    Synonym {
        phrases: &["traitement de texte", "texteur", "word processor"],
        targets: &[Category("WordProcessor")],
    },
    Synonym {
        phrases: &["tableur", "feuille de calcul", "spreadsheet"],
        targets: &[Category("Spreadsheet")],
    },
    Synonym {
        phrases: &["présentation", "diaporama", "slides"],
        targets: &[Category("Presentation")],
    },
    Synonym {
        phrases: &["navigateur", "navigateur web", "browser", "web browser"],
        targets: &[Category("WebBrowser")],
    },
    Synonym {
        phrases: &["courriel", "messagerie", "mail", "e-mail", "email"],
        targets: &[Category("Email")],
    },
    Synonym {
        phrases: &[
            "messagerie instantanée",
            "instant messaging",
            "messenger",
            "chat",
        ],
        targets: &[Category("InstantMessaging")],
    },
    Synonym {
        phrases: &[
            "retouche photo",
            "retouche d'image",
            "photo editor",
            "image editor",
        ],
        targets: &[Category("RasterGraphics"), Category("Photography")],
    },
    Synonym {
        phrases: &["dessin vectoriel", "vector graphics", "vector drawing"],
        targets: &[
            Category("VectorGraphics"),
            Keyword("vector"),
            Keyword("vectoriel"),
        ],
    },
    Synonym {
        phrases: &[
            "visionneuse d'images",
            "visionneuse",
            "image viewer",
            "photo viewer",
        ],
        targets: &[AllCategories(&["Graphics", "Viewer"])],
    },
    Synonym {
        phrases: &["lecteur vidéo", "video player"],
        targets: &[AllCategories(&["Video", "Player"])],
    },
    Synonym {
        phrases: &[
            "lecteur de musique",
            "lecteur audio",
            "music player",
            "audio player",
        ],
        targets: &[AllCategories(&["Audio", "Player"])],
    },
    Synonym {
        phrases: &["montage vidéo", "éditeur vidéo", "video editor"],
        targets: &[Category("AudioVideoEditing")],
    },
    Synonym {
        phrases: &["calculatrice", "calculette", "calculator"],
        targets: &[Category("Calculator")],
    },
    Synonym {
        phrases: &["éditeur de texte", "bloc-notes", "text editor", "notepad"],
        targets: &[Category("TextEditor")],
    },
    Synonym {
        phrases: &[
            "gestionnaire de fichiers",
            "explorateur de fichiers",
            "file manager",
            "file browser",
        ],
        targets: &[Category("FileManager")],
    },
    Synonym {
        phrases: &["terminal", "émulateur de terminal", "terminal emulator"],
        targets: &[Category("TerminalEmulator")],
    },
    Synonym {
        phrases: &["jeu", "jeux", "jeux vidéo", "game", "games"],
        targets: &[Category("Game")],
    },
    Synonym {
        phrases: &["lecteur pdf", "visionneuse pdf", "pdf reader", "pdf viewer"],
        targets: &[Keyword("pdf")],
    },
    Synonym {
        phrases: &[
            "mot de passe",
            "mots de passe",
            "gestionnaire de mots de passe",
            "password manager",
        ],
        targets: &[Keyword("password")],
    },
    Synonym {
        phrases: &["capture d'écran", "screenshot"],
        targets: &[Keyword("screenshot")],
    },
    Synonym {
        phrases: &["comptabilité", "finances", "accounting", "budget"],
        targets: &[Category("Finance")],
    },
];
