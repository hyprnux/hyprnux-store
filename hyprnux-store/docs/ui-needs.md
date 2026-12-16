---
title: "What the store needs from hyprnux-ui"
---

# What the store needs from hyprnux-ui

Which component draws each store screen, what already exists in hyprnux-ui, what has to be added
there, and what stays local to the store. The screens are in `ux-information-architecture.md`;
this file is its checked, deduplicated component list and the specification of each addition.

Everything added to hyprnux-ui is a generic primitive: plain data in (strings, an image handle, an
element slot, an enum of states), messages out. No package, source or job type crosses the
boundary: `source_badge` takes a label and an optional icon, never a source id; `install_button`
takes the label it shows, never an app state.

## 1. Screens, components, status

Status: **E** exists in hyprnux-ui (index of paths below), **C** still to add to hyprnux-ui, **L**
local to the store. Lots A, B and D landed in hyprnux-ui; C is open (`toast_stack`, `rich_text`,
`search_suggestions`; `virtual_grid` is the windowed grid).

| Screen | Component | Status |
|---|---|---|
| Window and navigation | `app_shell_composed`, `sidebar_draggable`, `sidebar_rail`, `nav_item`, `nav_item_rail`, `nav_item_disabled`, `nav_section`, `icon_button`, `search_field`, `circular_progress`, chrome controls | E |
| | count on `nav_item` and `nav_item_rail`, `icon_button` with a badge, `search_field` with an id | E |
| | `search_suggestions` | C |
| | sidebar header slot with the search field, `nav_item_tinted` and its rail form | E |
| | Back/Forward/activity row (built from `icon_button`), history stack, activity indicator | L |
| Discover | `page_with` (wide), `group_header_trailing`, `themed_scrollable_horizontal`, `tile_grid` (category tiles only), `card`, `link_button`, `app_icon_fallback`, `app_icon_loading`, `alert` | E |
| | `app_card`, `install_button`, `skeleton` | E |
| | `app_card` Poster form, tint from an icon | E |
| | `remote_image` | E |
| | shelf, welcome card | L |
| Categories, category page | `tile_grid` (category tiles), `tile_grid_placeholder`, `menu_button`, `empty_state` | E |
| | `app_card`, `skeleton`, `source_badge`, `reflow_grid` | E |
| | `virtual_grid` | E |
| | `app_card` Feature form, `list_header`, `removable_chip`, `popover_panel`, `menu_trigger`, `toggle_pill`, `toggle` with a tag | E |
| | category icons table, filter state | L |
| Search | `search_field`, `disclosure`, `group_header_trailing`, `link_button`, `empty_state` | E |
| | `app_card`, `skeleton`, `source_badge`, `reflow_grid`, `search_field` with an id | E |
| | `search_suggestions` | C |
| | `virtual_grid` | E |
| | `list_header`, `removable_chip`, `popover_panel`, `menu_trigger`, `toggle_pill` | E |
| | typo line, ranking | L |
| App page | `page_with` (wide), `button`, `menu_button`, `option_picker`, `caption_with_icon`, `disclosure`, `key_value`, `tooltip`, `info_tooltip` | E |
| | `install_button`, `source_badge`, `skeleton` | E |
| | `remote_image`, `gallery` | E |
| | `rich_text`, `toast_stack` | C |
| | tint from an icon (the banner) | E |
| | source selector, safety line, technical sheet, offers comparison | L |
| Installed, System components | `list_row_pressable_with`, `grouped_list`, `group_header`, `sub_page_header`, `menu_button`, `empty_state`, `link_button` | E |
| | `app_card` (row layout), `source_badge`, `skeleton` | E |
| | `toast_stack` | C |
| | `virtual_grid` | E |
| Updates, Details | `page_with` (actions), `list_row_with`, `alert`, `button`, `link_button`, `sub_page_header`, `key_value`, `spinner_animated` | E |
| | `install_button`, `source_badge`, `skeleton` | E |
| | `rich_text` | C |
| | system update card, news banner | L |
| Sources | `page_with` (actions), `card`, `status_indicator`, `button`, `link_button`, `confirmation_dialog` | E |
| | `source_badge`, `skeleton` | E |
| | source card, manager card | L |
| Activity | `list_row_with`, `progress_bar`, `disclosure`, `empty_state`, `spinner_animated` | E |
| | `install_button`, `icon_button` with a badge | E |
| | `toast_stack` | C |
| | job row, log view, activity indicator | L |
| Review sheet, consent | `side_sheet`, `side_sheet_header`, `dialog`, `dialog_actions`, `modal_overlay_maybe`, `action_bar`, `key_value`, `confirmation_dialog` | E |
| | `source_badge` | E |
| | change summary | L |

### Existing components, by path

All under `hyprnux-ui/src/`, in the hyprnux-toolkit repository.

| Module | Components |
|---|---|
| `components/layout/` | `app_shell_composed`, `sidebar_draggable`, `sidebar_rail`, `nav_item`, `nav_item_with_badge`, `nav_item_tinted`, `nav_item_rail`, `nav_item_rail_tinted`, `nav_item_disabled`, `nav_section`, `page_with`, `sub_page_header` |
| `components/lists.rs` | `list_row_pressable_with`, `list_row_with`, `grouped_list`, `group_header`, `group_header_trailing` |
| `components/data_display.rs` | `badge`, `status_indicator`, `empty_state`, `key_value` |
| `components/feedback.rs` | `alert`, `dialog`, `dialog_actions`, `confirmation_dialog`, `modal_overlay_maybe` |
| `components/surfaces.rs` | `card` |
| `components/app_card.rs` | `app_card`, `app_card_feature`, `app_card_poster`, `app_card_skeleton` |
| `components/install_button.rs`, `source_badge.rs` | `install_button`, `source_badge` |
| `components/reflow_grid.rs`, `virtual_grid.rs` | `reflow_grid`, `virtual_grid` (the windowed grid) |
| `components/remote_image.rs`, `gallery.rs` | `remote_image`, `gallery` |
| `components/list_header.rs`, `popover_panel.rs` | `list_header`, `popover_panel` |
| `primitives/skeleton.rs`, `count_badge.rs` | `skeleton_line`, `skeleton_block`, `count_badge` |
| `components/tile_grid.rs` | `tile_grid`, `tile_grid_placeholder` |
| `components/app_icon.rs` | `app_icon_fallback`, `app_icon_loading` |
| `components/side_sheet.rs` | `side_sheet`, `side_sheet_header` |
| `components/action_bar.rs`, `disclosure.rs`, `menu_button.rs`, `option_picker.rs`, `tooltip.rs`, `info_tooltip.rs`, `scrollbar.rs` | `action_bar`, `disclosure`, `menu_button`, `option_picker`, `tooltip`, `info_tooltip`, `themed_scrollable_horizontal` |
| `components/focus.rs` | `focusable` (the focus ring and Tab stop every control above wraps itself in) |
| `components/window_chrome.rs`, `chrome/` | window controls (`chrome::Controller`, not a function) |
| `primitives/button.rs` | `button`, `icon_button`, `icon_button_with_badge`, `link_button` |
| `primitives/input.rs` | `search_field`, `search_field_with_id` |
| `primitives/form_controls/toggle.rs` | `toggle_with_tag` |
| `primitives/indicator.rs` | `progress_bar`, `spinner_animated`, `circular_progress` |
| `primitives/selection.rs` | `chip_group`, `removable_chip`, `menu_trigger`, `toggle_pill` |
| `primitives/text.rs` | `caption_with_icon` |

### Corrections to the table in the information architecture

Every name exists, but six do not have the role the table gives them:

- `focus_search` is the option picker's own "focus my search box" task, keyed by a picker
  instance. It cannot focus the sidebar's `search_field`, which has no id. The store needs `/`
  and Ctrl+K, so `search_field` gets an id and a focus task (lot A).
- `toolbar` is the floating raised pill of tools, not a window toolbar row. The Back, Forward
  and activity row is composed in the store from `icon_button`; the search field sits in the
  sidebar header.
- `tile_grid` is a picker of selectable tiles (its own button frame, caption, selection ring). It
  fits category tiles, but it cannot hold an `app_card`: the card would sit inside its button.
  Grids of app cards need a plain reflowing grid, `reflow_grid` (lot A, new).
- `progress_bar_indeterminate` is a static bar at 40 %, not an animation. Nothing in the store
  relies on it; `install_button` animates its own indeterminate state.
- `badge` is a filled semantic-color pill (success, warning...), with no neutral form. It does not
  replace `source_badge`.
- `nav_item` and `icon_button` have no trailing slot or badge; the additions below are siblings
  of them, not new components.

### Local to the store

Each one holds store logic, so it stays out of hyprnux-ui. They are built from the pieces above.

- **history stack**: Back/Forward pages, scroll and focus per entry.
- **activity indicator**: knows jobs, their results and what the person has seen (section 4).
- **shelf, welcome card**: editorial content and first-launch state.
- **category icons table**: the store's own category list.
- **typo line, ranking, filter state**: search and list behavior.
- **source selector, offers comparison, safety line, technical sheet**: sources and trust.
- **system update card, news banner**: update policy.
- **source card, manager card**: source detection and consent.
- **job row, log view**: job model.
- **change summary**: the planner's review of a change.

## 2. Specifications, by lot

Common to every component, from the hyprnux-ui rules: tokens only (no literal color, radius or
size); radii through `radii_for`; every text takes a theme font; strings shown by the component
come through a `_with_labels` sibling with a small `Default` struct; every interactive part is
wrapped in `focusable`; a disabled control is not a Tab stop; the accent comes from the theme;
both `MaterialMode::Glass` and `MaterialMode::Opaque` are supported; text contrast stays inside
the contrast audit. Options are plain structs built with `..Default::default()`, or builder
methods; a new option never changes an existing signature.

Common showcase rule: a component lands with its showcase page in the same commit, and ships 2 or
3 visual variants behind `--variant N` until the look is chosen, then the others are removed. The
QA flags every page must honour: `--page`, `--theme`, `--glass`, `--blur`, `--opaque`,
`--roundness`, `--contrast`, `--text-legibility`, `--text-scale`, `--size`, `--nav`,
`--reduce-motion`, `--focus-index`, `--variant`. A state that needs a pointer (hover, press) has a
QA-only `highlighted` option, as `PressableRowOptions` does.

### Lot A: browsing

#### app_card

- **Purpose.** One app as a tile or a row: icon, title, one line, badges, an optional trailing
  control.
- **API.**
  ```rust
  app_card(
      AppCardContent {
          icon: Element,                    // caller draws it: real icon or app_icon_fallback
          title: String,
          summary: Option<String>,          // one line, cut with an ellipsis
          badges: Vec<Element>,             // source_badge and the like
          trailing: Option<Element>,        // install_button compact, or anything
      },
      AppCardOptions { layout: CardLayout /* Tile | Row */, dimmed: bool, highlighted: bool,
                       ..Default::default() },
      on_press: Message,
      theme,
  ) -> Element
  app_card_skeleton(layout, phase: f32, theme) -> Element   // same geometry, for loading
  ```
  Builder methods for `id(widget::Id)` (so the store can return focus to the card Back opened).
- **States and variants.** Layouts Tile (icon on top or leading, fixed width for shelves,
  fills a column in a grid) and Row (full width, list-like). States: rest, hover, pressed,
  focus-visible, dimmed (inert and `text_disabled`; unavailable apps). The skeleton has the exact
  size of each layout so nothing jumps when data arrives. Variants to choose between: a `Regular`
  card with a quiet hover fill, or a flat tile that only gains its surface on hover.
- **Accessibility.** Tile: one Tab stop for the whole card; Enter and Space press it; the
  trailing control is a pointer shortcut and is not a Tab stop. Row: two stops, the row and its
  trailing control (`trailing` keeps its own `focusable` there). Focus ring follows the card's
  radius. The card is not a `button` around another button: the trailing control sits outside
  the card's press area. Targets are at least 40 px.
- **Theming.** Readable surface: `SurfaceLevel::Regular`, `Elevation::Flat`, through
  `surface_style`, like `card`; never glass over glass. Icon radius from `app_icon_radius`.
- **Showcase.** New page `catalog` (slug), shared with install_button, source_badge, skeleton and
  reflow_grid. Both layouts, every state side by side, long and empty text, a card with and
  without trailing and badges, `--variant 1|2`, `--focus-index`, `--text-scale 1.6`,
  `--reduce-motion`.
- **First needed.** Discover shelves and category pages in the first read-only browsing phase;
  Row on Installed.

#### install_button

- **Purpose.** The one action button of an app or a job, with its progress, in a full and a
  compact form.
- **API.**
  ```rust
  install_button(
      label: &str,                      // chosen by the caller: "Install", "Update", "Open"...
      state: InstallState,
      options: InstallButtonOptions { size: Full | Compact, tab_stop: bool, disabled: bool,
                                      ..Default::default() },
      on_press: Message,
      theme,
  ) -> Element
  install_button_with_labels(.., labels: InstallButtonLabels)  // strings the component adds itself
  enum InstallState {
      Idle,
      Working { progress: Option<f32>, phase: Option<String> },
      Done,
      Failed,
  }
  ```
  The component only emits a press. It does not know what pressing means: for the store the
  caller decides whether it opens a review, Activity or the installed app. The label comes from
  the caller, so one button serves « Installer », « Mettre à jour » and « Ouvrir ».
- **States and variants.** Idle: the label. Working: Full shows a progress ring (determinate when
  `progress` is `Some`, a rotating arc when `None`) and the phase text; Compact shows the ring
  alone. Done: check glyph and label. Failed: warning glyph and label. Every state has an icon or
  text of its own, never color alone. Full is the page's accent button; Compact is the quiet
  pill on cards. Disabled keeps its footprint. All states of one size have the same width
  envelope where the label allows, so a card does not reflow when a job starts. Variants: Compact
  as a tinted pill, or as an outlined pill.
- **Accessibility.** `tab_stop: false` for the pill inside a Tile card (pointer shortcut);
  default true. Enter and Space press. While Working the press still fires, so the caller can
  open Activity. Reduce motion: the rotating arc becomes the static glyph (as `spinner_animated`
  does); a determinate ring is a fill, not motion, and stays.
- **Theming.** Accent from the theme through the button variants; ring and arc reuse
  `circular_progress` and `spinner_animated`, driven by the caller's `spinner_ticks()`
  subscription.
- **Showcase.** Page `catalog`: both sizes by all four states, disabled, long label, progress at
  0, 40, 100 %, indeterminate; `--reduce-motion`, `--theme`, `--contrast`, `--variant 1|2`.
- **First needed.** App page and cards in the first browsing phase (Idle only); Working, Done and
  Failed with the install phase.

#### source_badge

- **Purpose.** A small neutral badge with a label and an optional icon, for anything a card or a
  row states about itself.
- **API.**
  ```rust
  source_badge(label: &str, icon: Option<BadgeIcon>, theme) -> Element
  source_badge_with_tooltip(label, icon, tooltip: &str, theme) -> Element
  enum BadgeIcon { Glyph(IconName), Image(image::Handle) }
  ```
  Used for a source name, a size, « Fourni avec Hyprnux », « Rangé par vous ». It knows none of
  these. The label is required: an icon alone is not a badge.
- **States and variants.** One state; a tooltip form for the longer explanation (an extra tooltip
  never carries the only copy of something). Height from `sizing().badge_height`, label ellipsised
  past a maximum width. Variants: neutral fill, or outline with a leading icon.
- **Accessibility.** Not focusable; the text is always present, the icon is decoration. With a
  tooltip, hover shows it and the badge's parent control carries the keyboard route to the same
  detail.
- **Theming.** Neutral ink on a neutral tint from tokens, not a semantic color (`badge` stays
  for semantic status). Contrast audited in both modes.
- **Showcase.** Page `catalog`: with and without icon, glyph and image icons, long label, on a
  card, on a row, on a sheet; `--theme`, `--contrast`, `--opaque`, `--variant 1|2`.
- **First needed.** Category and search results, App page, Sources, in the first browsing phase.

#### skeleton

- **Purpose.** Placeholders at final size for what has not arrived, so the page never jumps and is
  never blank.
- **API.**
  ```rust
  skeleton_line(width: Length, height: f32, phase: f32, theme) -> Element
  skeleton_block(width: Length, height: Length, radius: f32, phase: f32, theme) -> Element
  skeleton_circle(diameter: f32, phase: f32, theme) -> Element
  skeleton_ticks() -> Subscription<Instant>        // iced::window::frames(), like spinner_ticks
  skeleton_phase(elapsed: Duration) -> f32          // 0..1, the pulse
  ```
  `phase` is owned by the caller, as `angle_deg` is for `spinner_animated`; the component is a
  pure drawing.
- **States and variants.** Line, block and circle. Variants for the movement: a slow pulse of the
  fill, or a soft sweep.
- **Accessibility.** Under `theme.reduce_motion()` the fill is a fixed mid-tone: no pulse, no
  sweep; the caller may drop the subscription. Not focusable. The page announces its loading state
  with its own text where that matters.
- **Theming.** Fill from tokens at low alpha on the surface it sits on (readable on cards, on
  the base tier); never a literal grey.
- **Showcase.** Page `catalog`: the three shapes, a skeleton card per layout, `--reduce-motion`,
  `--variant 1|2`, `--qa-redraw-every-frame`.
- **First needed.** Every list and page that loads, in the first browsing phase.

#### Count and badge on nav_item, nav_item_rail and icon_button

- **Purpose.** A trailing count on a sidebar entry (the Updates count) and a badge on a header
  icon button (the activity indicator), from one small shared drawing. This is a sibling of the
  two existing components, not a new one.
- **API.**
  ```rust
  nav_item_with_badge(icon, label, is_active, badge: Option<NavBadge>, on_press, theme)
  nav_item_rail_with_badge(icon, label, is_active, badge: Option<NavBadge>, on_press, theme)
  icon_button_with_badge(icon, badge: IconBadge, on_press, theme)
  icon_button_with_badge_id(.., id: widget::Id)     // focus can come back to it
  count_badge(text: &str, theme) -> Element          // the shared pill, public
  enum NavBadge { Count(u32), Text(String) }         // Count past 99 shows "99+"
  enum IconBadge { None, Dot, Count(u32), Glyph(IconName) }
  ```
  The badge says nothing about what it counts. The plain `nav_item` and `icon_button` keep their
  signatures.
- **States and variants.** Absent (the item is unchanged and takes no extra room), count, text; on
  the rail the count becomes a small badge on the icon. On `icon_button`: Dot (something new),
  Count, Glyph (a warning or check glyph for a result). A state is never color alone: Count and
  Glyph carry text or an icon; a Dot is only used together with a tooltip and an accessible
  label from the caller.
- **Accessibility.** The item keeps its single Tab stop, and the count is part of its label read
  as "Updates, 3". The caller can pass a `tooltip` to say what a Glyph means. Reduce motion: the
  badge appears without animation.
- **Theming.** Accent fill with `text_on_accent` ink for a count (follows the theme accent); a
  neutral fill for text; `Glyph` follows the semantic color of its meaning plus its shape. Sits
  on the glass sidebar and the glass header: the badge itself is an opaque small pill.
- **Showcase.** Pages `navigation` (sidebar and rail with 0, 1, 12, 120 and text) and `buttons`
  (each `IconBadge`); `--nav sidebar|rail`, `--theme`, `--contrast`, `--text-scale 1.6`.
- **First needed.** Updates count in the first browsing phase; the icon button badge with the
  install phase (activity indicator).

#### reflow_grid

- **Purpose.** A plain grid of arbitrary elements that fits as many columns as the width allows;
  the part of `tile_grid` that app cards need, without its selection frame.
- **API.**
  ```rust
  reflow_grid(
      items: Vec<Element>,
      options: ReflowGridOptions { min_item_width: f32, max_columns: usize, spacing: f32,
                                   ..Default::default() },
      theme,
  ) -> Element
  ```
- **States and variants.** Columns recompute on every layout pass (as `tile_grid` does with
  `responsive`); the last row stays left-aligned; same code path with skeleton items for loading.
- **Accessibility.** Adds no Tab stop of its own; items keep theirs. Arrow keys move between
  items by row and column (`focus_index`); focus keeps its ring when the layout reflows.
- **Theming.** No surface of its own.
- **Showcase.** Page `catalog`: with app cards and with skeletons, narrow and wide `--size`,
  `--text-scale`.
- **First needed.** Category page and search results, in the first browsing phase. It is the
  non-virtualized sibling of `windowed_grid` (lot C), which uses the same column maths.

#### search_field with an id

- **Purpose.** Let an app focus its search field (at the top of the sidebar) from a shortcut and
  receive its key events.
- **API.** `search_field_with_id(.., id: widget::Id)`, a focus task `focus_search_field(id)`; the
  plain `search_field` keeps its signature. The field also reports Up, Down and Escape as
  optional messages (`on_key`), for `search_suggestions`.
- **States and variants.** Unchanged look.
- **Accessibility.** The shortcut itself (`/`, Ctrl+K, Ctrl+F) stays in the app; this only makes
  the field reachable. It does not steal focus on its own.
- **Theming.** Unchanged.
- **Showcase.** Page `inputs`: a button that focuses a field; `--focus-index`, `--search-text`.
- **First needed.** First browsing phase (the search field is on every screen).

### Lot B: rich pages

#### remote_image

- **Purpose.** An image slot with a stable shape that goes from loading to loaded or failed,
  without moving the page.
- **API.**
  ```rust
  remote_image(
      state: RemoteImageState,        // Loading | Loaded(image::Handle) | Failed
      options: RemoteImageOptions { aspect_ratio: f32, fit: Cover | Contain, radius: Option<f32>,
                                    on_retry: Option<Message>, ..Default::default() },
      phase: f32,                     // for the loading placeholder, as skeleton
      theme,
  ) -> Element
  remote_image_with_labels(.., labels)   // the failed text
  ```
  No network inside: the caller fetches and decodes, builds the `Handle` once and keeps it in
  state (a handle built in `view()` re-uploads every frame).
- **States and variants.** Loading: a `skeleton_block` of the final ratio. Loaded: the image,
  clipped to the radius. Failed: a neutral tile with an image glyph, a short text and, if given,
  a retry control. Fixed ratio in all three states.
- **Accessibility.** Decorative by default; an optional `description` is the text a screen reader
  and the failed state show. Retry is a normal focusable control. Reduce motion: no fade from
  placeholder to image.
- **Theming.** Placeholder and failed tile from tokens, readable surface tier; radius from
  `radii_for`.
- **Showcase.** Page `media`: the three states, 16:9, 4:3 and 1:1, cover and contain, a wide and
  a tall source image; `--reduce-motion`, `--theme`, `--roundness`.
- **First needed.** App page screenshots and banners, in the editorial phase.

#### gallery

- **Purpose.** A strip of screenshots and a viewer that opens on one.
- **API.**
  ```rust
  gallery(
      items: Vec<GalleryItem>,         // GalleryItem { image: RemoteImageState, description: Option<String> }
      state: GalleryState { open: Option<usize> },   // owned by the caller
      on_open: impl Fn(usize) -> Message,
      on_step: impl Fn(Step /* Prev | Next */) -> Message,
      on_close: Message,
      theme,
  ) -> Element
  gallery_with_labels(.., labels)      // "Previous", "Next", "Close", "3 of 8"
  ```
- **States and variants.** Strip: a horizontal scroll of `remote_image` thumbnails, each loading,
  loaded or failed. Viewer: the image at its best fit over a scrim, previous and next buttons,
  a counter, a close button; first and last item disable their arrow.
- **Accessibility.** Each thumbnail is a Tab stop. The viewer is modal: focus moves in, stays
  inside, Left and Right step, Escape closes, and focus returns to the thumbnail that opened it
  (`modal_overlay_maybe`, so the page keeps its scroll). No auto-advance. Reduce motion: no slide
  between images.
- **Theming.** The strip sits on the page's readable surface. The viewer is an overlay, so it uses
  the in-app backdrop glass for its controls over a plain scrim; the image itself is never tinted.
- **Showcase.** Page `media`: a strip of 6, one failed, one slow; `--open-viewer N` opens the
  viewer on item N; `--focus-index`, `--reduce-motion`.
- **First needed.** App page, editorial phase.

### Lot C: polish and scale

#### toast

- **Purpose.** A short message after an action, with at most one action such as Undo.
- **API.**
  ```rust
  toast_stack(
      toasts: &[Toast],      // Toast { id: u64, message: String, action: Option<ToastAction>,
                             //   icon: Option<IconName>, duration: Duration }
      on_action: impl Fn(u64) -> Message,
      on_dismiss: impl Fn(u64) -> Message,
      now: Instant,          // driven by toast_ticks(), only while a toast is on screen
      theme,
  ) -> Element
  ```
  `ToastAction { label: String }`. It shows the newest three and the caller keeps the rest.
- **States and variants.** Stack of up to three, newest at the bottom, bottom-centre over the
  page. Expiry reads the frame clock (`iced::window::frames()`), never a timer; it pauses while
  hovered or focused. A toast with an action lives long enough to use it.
- **Accessibility.** It never takes focus. Its action and dismiss are Tab stops after the page
  content; Escape on a focused toast dismisses it. Reduce motion: no slide, no fade, and it still
  expires.
- **Theming.** Floats over content, so `Raised` or `Overlay` elevation on in-app backdrop glass
  (`app_glass_panel`), with a unique `instance_key` per toast.
- **Showcase.** On the existing `feedback` page: 1, 2, 3 and 5 toasts, with and without action,
  long message; `--reduce-motion`, `--theme`, `--glass off`, `--focus-index`.
- **First needed.** Undo for moving an item between apps and system components, and job results
  (until then a line on the page with the same Undo).

#### rich_text

- **Purpose.** Show an app's description with a few safe styles, from data that is not ours.
- **API.**
  ```rust
  rich_text(blocks: &[RichBlock], on_link: impl Fn(&str) -> Message, theme) -> Element
  rich_text_parse(source: &str) -> Vec<RichBlock>   // the restricted subset below
  enum RichBlock { Paragraph(Vec<Span>), List { ordered: bool, items: Vec<Vec<Span>> } }
  enum Span { Text(String), Emphasis(String), Code(String), Link { label: String, url: String } }
  ```
  Subset: paragraphs, lists, emphasis, inline code, http and https links. Never HTML: angle
  brackets and tags are shown as plain text. Any other link scheme is shown as plain text, not as
  a link. `on_link` receives the url; opening it (and any confirmation) is the app's job.
- **States and variants.** Paragraph spacing and a readable line length (capped width); long
  words wrap; a link has an underline besides its accent color.
- **Accessibility.** Links are Tab stops with the focus ring, in reading order. Text scales with
  the theme's text scale. State is never color alone: links are underlined, code is monospace on
  a tinted background.
- **Theming.** Draws no surface: it sits on the caller's readable surface and uses text tokens and
  `theme.accent_text()`. Contrast audited against the three tiers.
- **Showcase.** On the existing `text` page: the full subset, hostile input (tags, scripts, a
  `javascript:` link, very long lines, deeply nested lists), `--text-scale 1.6`,
  `--text-legibility`.
- **First needed.** App page description and release notes; Updates details.

#### search_suggestions

- **Purpose.** A list of suggestions under a search field, in sections, driven by the keyboard.
- **API.**
  ```rust
  search_suggestions(
      sections: &[SuggestionSection],   // { title: String, items: Vec<Suggestion> }
                                        // Suggestion { label: String, detail: Option<String>,
                                        //   leading: Option<Element> }
      state: &SuggestionsState,         // highlighted item and open flag, owned by the caller
      on_pick: impl Fn(SuggestionId) -> Message,   // section and item index
      theme,
  ) -> Element
  search_suggestions::update(state, event) -> SuggestionsOutcome   // pure reducer, as option_picker
  ```
- **States and variants.** Closed, open with items, open with no items (nothing is drawn), a
  highlighted row. Anchored under the field by a controlled `Popover`.
- **Accessibility.** Focus stays in the field. Up and Down move the highlight and wrap, Enter
  picks the highlighted row (or searches the typed text when none), Escape closes before it clears
  the field. Rows are at least 40 px. The highlight has more than a color change (a leading
  marker). Reduce motion: appears without animation.
- **Theming.** It floats, so in-app backdrop glass (like menus) with `Overlay` elevation.
- **Showcase.** On the existing `inputs` page: one, three sections, long labels, no results,
  `--open-select`-style flag `--suggest-open`, `--search-text`, `--theme`, `--glass off`.
- **First needed.** Search, editorial phase or earlier if typing feels slow without it. Needs
  `search_field` with an id and `on_key` (lot A).

#### windowed_grid

- **Purpose.** A grid and a list that build only what is visible, so 20 000 items scroll
  smoothly.
- **API.**
  ```rust
  windowed_grid(
      item_count: usize,
      metrics: GridMetrics { min_item_width: f32, item_height: f32, spacing: f32,
                             max_columns: usize },       // max_columns 1 = a list
      state: &WindowedGridState,                          // scroll offset and active index, caller-owned
      item: impl Fn(usize) -> Element,                    // built only for the visible range
      on_scroll: impl Fn(WindowedGridState) -> Message,
      theme,
  ) -> Element
  ```
  Items have one fixed height. The state is plain data the caller can keep per page, so Back
  restores the scroll and the focused item.
- **States and variants.** Visible range plus a small overscan; skeleton items for an index not
  loaded yet (the item builder may return `skeleton`). Scrollbar from `scrollbar.rs`.
- **Accessibility.** Roving focus: one Tab stop for the grid, arrows move the active item by
  row and column, Home and End jump, Page Up and Page Down scroll a screen, the active item stays
  in view; each item keeps its own internal stop rules (an `app_card` is one). Reduce motion: no
  smooth scrolling to the active item.
- **Theming.** No surface of its own; themed scrollbar.
- **Showcase.** New page `large-lists`: 20 000 `app_card` items as a grid and as a list,
  `--scroll-offset`, `--focus-index`, `--size`, `--qa-redraw-every-frame`; frame time shown on
  the page.
- **First needed.** Category pages and Installed with a large catalog, scale phase.

### Lot D: lists, filters and the sidebar

Needed by the category page, the filtered search, the sidebar and the app page. All are generic:
none knows an app, a source or a licence.

#### removable_chip

- **Purpose.** A chip for a setting that is on, with a control to turn it off, and a quiet chip
  that adds one. Today's `chip` is selectable and has no remove control.
- **API.**
  ```rust
  removable_chip(label: &str, on_remove: Message, theme) -> Element
  add_chip(label: &str, on_press: Message, theme) -> Element   // dashed outline, a plus glyph
  ```
- **States and variants.** Rest, hover, pressed, focus-visible. The remove control is a glyph
  inside the chip, not a second Tab stop. Chips wrap onto a second line when the width runs out.
- **Accessibility.** One Tab stop per chip. Backspace and Delete remove it, and focus moves to
  the next chip, else to the add chip. The chips keep their order when one is removed.
- **Theming.** Accent tint for an active chip, neutral dashed outline for the add chip; icons
  through `icon_text`, never raw text drawing.
- **Showcase.** Page `chips`: one, five and many chips, long label, `--focus-index`,
  `--text-scale 1.6`, `--theme`.
- **First needed.** Category page and search.

#### popover_panel

- **Purpose.** A floating panel opened from a button, holding controls (the Filters window).
  `Popover` is the controlled mechanism; this adds the panel and the focus rules.
- **API.**
  ```rust
  popover_panel(
      trigger: Element,
      content: Element,
      is_open: bool,
      on_open_change: impl Fn(bool) -> Message,
      options: PanelOptions { align: Start | End, width: f32, ..Default::default() },
      theme,
  ) -> Element
  panel_footer(reset: Element, done: Element, theme) -> Element    // two actions, split
  ```
- **States and variants.** Closed, open. Only one popover is open at a time. A click outside
  closes the panel and is captured, so it does not also press what lies under it.
- **Accessibility.** On opening, focus enters the panel; Tab cycles inside it and does not leave;
  Escape closes it and is consumed (it is not a shortcut: it does not clear a search); on
  closing, focus returns to the trigger.
- **Theming.** In-app backdrop glass with `Role::Menu`, never the compositor's; the cards below
  are hidden behind it. Opaque fallback.
- **Showcase.** Page `popovers`: open and closed, a long content, narrow `--size`, `--glass off`,
  `--focus-index`, `--reduce-motion`.
- **First needed.** Category page and search (the Filters window).

#### menu_trigger and checked menu items

- **Purpose.** A pill that opens a menu and shows what is chosen ("Sort: A–Z"), used for the sort
  menu and the Filters button.
- **API.**
  ```rust
  menu_trigger(prefix: Option<&str>, value: &str, count: Option<u32>, active: bool, theme)
      -> Element        // "Sort: A–Z ▾", "Filters ① ▾"
  ```
  `menu_button` accepts a `menu_trigger` as its trigger, and `MenuItem::checked` becomes public
  so a menu can show the chosen row.
- **States and variants.** Rest, hover, open, active (a filter is on), focus-visible. The count is
  a small badge; the chevron comes from the icon set.
- **Accessibility.** One Tab stop; Enter, Space and Down open the menu; the checked item is
  announced as selected; Escape closes and focus returns to the trigger.
- **Theming.** Neutral pill, accent tint when active; the menu is the existing `menu_button`
  panel.
- **Showcase.** Page `menus`: with and without prefix, with a count, open with a checked item,
  `--theme`, `--text-scale 1.6`.
- **First needed.** Category page and search.

#### toggle_pill

- **Purpose.** A switch that is a pill with a glyph and a label (« Choix de Hyprnux »), for a
  setting that sits in a toolbar rather than in a settings row.
- **API.**
  ```rust
  toggle_pill(icon: IconName, label: &str, on: bool, on_toggle: impl Fn(bool) -> Message,
              tooltip: Option<&str>, theme) -> Element
  ```
- **States and variants.** Off, on, hover, focus-visible, disabled. On is told by the switch
  position and the glyph's fill as well as color.
- **Accessibility.** One Tab stop; Space toggles; the tooltip text is also the accessible
  description.
- **Theming.** Neutral pill, accent when on.
- **Showcase.** Page `toggles`: off, on, disabled, with a tooltip, `--theme`, `--contrast`.
- **First needed.** Wired only when the content it filters exists; the component can land earlier.

#### list_header

- **Purpose.** The header of a list page: an overline, a title, a count, tools on the right and a
  row of chips below.
- **API.**
  ```rust
  list_header(overline: Option<&str>, title: &str, count: Option<String>, tools: Vec<Element>,
              chips: Vec<Element>, theme) -> Element
  ```
- **States and variants.** Wide: tools on the title's line. Narrow: tool labels fold to icons
  first, then the tools wrap under the title. The chip row is absent when empty. The title and
  count are never cut.
- **Accessibility.** The title is a heading; tools keep their own stops, in reading order.
- **Theming.** Draws no surface; sits on the page.
- **Showcase.** Page `headers`: with and without chips, long title, narrow `--size`,
  `--text-scale 1.6`.
- **First needed.** Category page and search.

#### Sidebar header and tinted entries

- **Purpose.** A search field at the top of the sidebar, and sidebar entries with a tinted icon
  tile and a quiet count (the ten categories). Siblings of the existing sidebar and `nav_item`.
- **API.**
  ```rust
  sidebar_draggable_with_header(header: Element, ..)      // a slot above the entries
  nav_item_tinted(icon, tint: Color, label, count: Option<u32>, is_active, on_press, theme)
  nav_item_rail_tinted(icon, tint: Color, label, is_active, on_press, theme)
  ```
  The count is plain text at the end of the line, not the accent pill of `nav_item_with_badge`.
- **States and variants.** Active, hover, focus-visible; on the rail only the tile shows, with the
  label as tooltip. The tile's ink keeps its contrast against the tint.
- **Accessibility.** One Tab stop per entry; the label read as "Video, 91".
- **Theming.** Tint from the caller, softened by the theme; the active entry keeps the standard
  active surface. Glass sidebar, as today.
- **Showcase.** Page `navigation`: ten tinted entries with counts, header slot, `--nav
  sidebar|rail`, `--theme`, `--contrast`.
- **First needed.** Sidebar.

#### toggle with a tag

- **Purpose.** A settings-style switch row that carries a small tag such as « Avancé » next to its
  label, to mark a setting that only the Advanced level shows.
- **API.** `toggle` gains a `tag: Option<String>` option; its signature is unchanged otherwise.
- **States and variants.** The tag is a neutral badge after the label; with a description line
  below, the tag stays on the label's line.
- **Accessibility.** The tag is part of the accessible label ("Verified publisher, Advanced").
- **Theming.** Same neutral badge as `source_badge`.
- **Showcase.** Page `toggles`: with and without tag and description, `--text-scale 1.6`.
- **First needed.** Filters window.

#### app_card: Feature and Poster forms, and tint from an icon

- **Purpose.** Two more forms of `app_card`: Feature (a large card for a category page: native
  icon, two lines of summary, a row of meta) and Poster (a tile on a colored plate, for a
  shelf). A helper draws the plate's color from the app's icon.
- **API.**
  ```rust
  CardLayout::{Tile, Row, Feature, Poster}
  AppCardContent { .., meta: Vec<Element> }          // licence, and the source in Advanced
  AppCardOptions { .., backdrop: Option<Color> }     // the plate behind a Poster icon
  tint_from_rgba(pixels: &[u8], width: u32, height: u32, theme) -> Tint { gradient, ink }
  ```
- **States and variants.** The states of `app_card`. An icon is shown at its native pixels divided
  by the display scale, never enlarged; the plate fills the rest. Without a usable icon the tint
  falls back to a theme color.
- **Accessibility.** As `app_card`. `tint_from_rgba` takes the theme and softens the gradient
  inside, then chooses `ink` so that text over the whole gradient, as displayed, reaches 4.5:1.
  The guarantee covers what is drawn, not the raw color, so a caller cannot get unreadable
  text.
- **Theming.** Gradient from the icon's dominant color, softened by the theme before the ink is
  chosen; a plain opaque fallback in opaque mode. Used for the app page banner too.
- **Showcase.** Page `catalog`: each form with light, dark, grey and saturated icons, a missing
  icon, `--variant 1|2`, `--text-scale 1.6`, `--contrast`.
- **First needed.** Category page (Feature), app page banner (tint), shelves (Poster).

## 3. Order and timing

- **Lot A** landed in hyprnux-ui: `app_card`, `install_button`, `source_badge`, `skeleton`, the
  badge on `nav_item` and `icon_button`, `reflow_grid`, `search_field` with an id. No local
  stand-in module exists in the store.
- **Lot B** landed: `remote_image` and `gallery`.
- **Lot C is open**: `toast_stack`, `rich_text`, `search_suggestions`. `virtual_grid` is the
  windowed grid and exists.
- **Lot D** landed: `removable_chip`, `popover_panel`, `menu_trigger`, `toggle_pill`,
  `list_header`, the sidebar header and tinted entries, `toggle` with a tag, the Feature and
  Poster forms of `app_card`.

## 4. Activity indicator and the card's install pill

Two decided behaviors of the store, and what they ask of hyprnux-ui.

**Activity indicator.** It stays local to the store, because it knows jobs and results, but it is
built from hyprnux-ui pieces.

- A job that ended in failure, or that waits for the password, stays visible in the indicator
  until the person has seen it. It shows as a persistent badge that opens the recent activities.
- The state is never carried by color alone: the badge has a glyph or a text label as well.
- The indicator is reachable by keyboard: it is a normal Tab stop in the header.
- It is the target of the close dialog during the critical step of an update, so it must be
  focusable by id from the app.
- hyprnux-ui piece: `icon_button_with_badge` with an id (lot A, in the count and badge ticket),
  plus the existing `spinner_animated` or `circular_progress` for a running job.

**Install pill on a card.** It follows the app's state, with the label « Ouvrir », « Mettre à
jour » or « Installer ». The Install pill opens the app's review; Open starts the installed app and Update opens the app
page (an installed app with nothing to start says « Installé » and opens its page); a community app has no pill, only its « Communauté, non vérifiée par Hyprnux » badge. For hyprnux-ui
this changes nothing beyond the spec above: the compact `install_button` takes its label from the
caller and only emits a press, so every rule about states, sources and review stays in the store.
