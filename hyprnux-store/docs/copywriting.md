---
title: "Copywriting"
---

# Copywriting

How the store talks. Basic speaks to someone who has never opened a
terminal; Advanced adds the facts (see `ux-disclosure.md`). When a rule
here and an example elsewhere disagree, this file wins.

## Voice

- Talk about the person and their computer: "Your computer is up to date",
  not "System synchronized".
- Buttons are one verb: Install, Remove, Update, Open, Retry.
- One idea per sentence. No "Error:", no codes, no exclamation marks, no
  blame ("you did", "invalid").
- Never send anyone to a terminal. When a command matters, Advanced shows
  it, ready to copy.
- A label carries the meaning. A description only when it adds something:
  60 characters at most, 50 is better. Anything longer goes in a tooltip.
- A text under a button, a setting or in a dialog: 12 words at most, about
  10 is better. `--check-locales` refuses a longer Settings string or Basic
  string of the app (`long-text`, an error). Six consent and safety texts keep
  a fact a novice must read before saying yes: they may hold 15 words, and are
  listed with their reason in `src/i18n/check.rs` (`LONG_TEXT_EXCEPTIONS`).

## Glossary

Use these words, in both languages, everywhere in Basic.

| Concept | EN | FR |
|---|---|---|
| The app | Store | Boutique |
| Something you can install | app | app |
| Put an app on the computer | Install | Installer |
| Take it off | Remove | Désinstaller |
| Get the newer version | Update | Mettre à jour |
| Newer versions waiting | Updates | Mises à jour |
| Start an installed app | Open | Ouvrir |
| Where an app comes from | source | source |
| A system part that is not an app | system component | composant du système |
| Something an app needs to work | something it needs | un élément nécessaire |
| The machine | your computer | votre ordinateur |
| The base Hyprnux keeps up to date | the system | le système |
| AUR apps | Community apps | Applications de la communauté |
| The password prompt | your password | votre mot de passe |
| What checks that updates are genuine | verification keys | clés de vérification |
| Facts for one transaction | See details | Voir les détails |
| An app the team recommends | Hyprnux pick (the filter: Hyprnux picks) | Choix de Hyprnux |
| The global level | Advanced | Avancé |
| Finish an update | Restart / Log out | Redémarrer / Se déconnecter |

Source names stay as they are: Hyprnux, Flathub, Flatpak, AUR, Snap,
AppImage, a Flatpak remote's own name. pacman is the exception: Basic names
it only in the tag "(pacman)", and only on a source label: "System apps
(pacman)" ("Applications du système (pacman)"). The check accepts the tag in
any Basic string, so keeping it to source labels is the writer's job.

## Words Basic never uses

`--check-locales` refuses these in a Basic string, whole words, any case,
with their plurals.

| EN | FR | Say instead |
|---|---|---|
| package | paquet | app, or system component |
| repository, repo | dépôt | source |
| dependency | dépendance | something it needs (un élément nécessaire) |
| shell | shell | the desktop (le bureau), or nothing |
| terminal | terminal | nothing: Advanced shows the command |
| sudo | sudo | your password (votre mot de passe) |
| pacman | pacman | Hyprnux, or the tag "(pacman)" on a source label |
| keyring | trousseau | verification keys (clés de vérification) |
| archlinux | archlinux | nothing: Advanced names the package |

A name that comes from data (an app, a source, a version) is a
`{{placeholder}}`, never written into the string, so a proper noun like
"GNOME Terminal" never trips the check.

## Words no string uses

Hyprnux recommends apps; it never vouches for one. `--check-locales` refuses
these in every string, Basic and Advanced, Settings pages included: validé,
validated, sceau, seal, certifié, certified, approuvé, approved, endorsed,
and « vérifié par Hyprnux », "verified by Hyprnux", "Hyprnux verified".
« Signature vérifiée à l’installation » and « Hyprnux ne vérifie pas » pass.

## Error messages

Three parts in Basic, then the facts in Advanced.

1. **What happened**, in the person's terms: "The download server isn’t
   answering."
2. **Where things stand**, when it reassures: "Nothing was changed. Your
   computer is fine to use."
3. **One action**: Retry, Try later, Open Settings. Never two buttons that
   both fix it.

Advanced, and "See details" in Basic, add the cause with its facts: names,
versions, the exit status, the exact command and its output.

| | EN | FR |
|---|---|---|
| Basic | Something this needs is not available right now. | Un élément nécessaire n’est pas disponible pour l’instant. |
| Reassurance | Nothing was installed. | Rien n’a été installé. |
| Action | Retry | Réessayer |
| Advanced | pacman cannot satisfy: gnupg>=2.4 (needed by archlinux-keyring). | pacman ne peut pas satisfaire : gnupg>=2.4 (requis par archlinux-keyring). |

## Typography

- The apostrophe is `’`, never `'` (the check refuses it).
- French quotes are « », with plain spaces in the catalog: the store adds
  the no-break spaces itself.
- Short strings end without a period (labels, buttons); sentences end with
  one.
