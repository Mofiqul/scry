# Visual polish plan

Goal: make Scry look slick and beautiful, staying on Rust + GPUI. Changes land in
`specs/scry.md` (mostly Article 4) before code.

## Where things stand

- **The spec copies VS Code on purpose.** Article 4 begins "Everything is drawn after the VS Code
  element named in each section." Much of what makes the app look plain is in the spec, not just
  the code.
- **There's no shared set of design values.** `scry-app` has 308 hand-typed `px(…)` sizes (about
  20 different values), 46 corner-radius calls, 13 shadow calls, and 10 colours hard-coded outside
  `theme.rs` (`quick_open.rs`, `completion.rs`, `hover.rs`, `file_editor.rs`,
  `process_icons.rs`). Each screen picked its own numbers.
- **Already good:** the pill tabs (4.6) and motion (4.9). They're the base to build on.

## Open decisions

1. **Overall direction.**
   - **A (recommended):** keep VS Code's structure, give Scry its own visual style (colours,
     depth, spacing).
   - **B:** follow a reference app's style (Zed, Linear, Warp, Raycast).

   Either way, Article 4's opening line becomes "Scry's own design language", and VS Code stays
   the reference for behaviour.
2. **How panes sit in the window.** Spec 4.3: flush, separated by 1 px lines (like Zed).
   Alternative: cards floating on the window background with ~6 px gaps, 10 px corners and a soft
   shadow (like Arc or Linear). This changes the look more than anything else in the plan.

## Process

Every phase: update the spec → write the code → compare before/after screenshots in dark and
light mode → commit. Sizes: S ≈ half a day, M ≈ 1–2 days, L ≈ 3+ days.

## Phases

Theming (spec 4.2) is built first, so every colour this plan adds is a theme token that user
themes can override. Spacing, radius and text sizes (Phase 1) stay code constants for now, kept
in one place so themes could take them later.

### Phase 0: Reference screenshots (S)

- `scripts/screenshots.sh` launches Scry in a fixed set of states and captures each in dark and
  light mode:
  - one terminal
  - a split terminal and editor
  - the diff view
  - the agent panel mid-thread
  - Quick Open
  - the project switcher
  - a narrow window
- Every later phase is judged against these images.

### Phase 1: Shared design values (M, should look the same)

New spec section **4.2a Design tokens**, implemented in `theme.rs`:

- **Spacing:** 2 · 4 · 6 · 8 · 12 · 16 · 24
- **Corner radius:** 4 (buttons) · 6 (rows) · 10 (cards) · 16 (popovers) · fully round (pills,
  badges)
- **Text:** 11 / 12 / 13 / 15 px, with defined line heights and two weights
- **Surfaces (depth levels):** window → pane → raised (active pill, focused input) → popover, each
  with a background colour and a shadow
- **Text colour levels:** primary, secondary, faint, disabled
- **One accent colour** for focus, selection, the active state and the primary button

Switch the 308 literal sizes and 10 stray colours over to these values. Nothing should look
different: if the screenshots match, the refactor is correct.

### Phase 2: Surfaces and depth (M)

- Apply decision 2 (flush panes or floating cards).
- Remove most 1 px lines, separating areas with surface colour instead. Keep lines only where
  needed to resize (sashes still light up in the focus colour on hover).
- Translucent sidebar on macOS via GPUI's blurred window background.
- Popovers (Quick Open, project switcher, completion, hover) get the popover depth level: shadow,
  subtle border, quick fade-and-scale on open.

### Phase 3: Title bar, tabs and pane headers (M)

- **Pane headers (9.8):**
  - Split/float/full/close buttons show only on hover or when the pane is focused.
  - In a single-pane tab, leave out the header's title, since the tab pill already shows it.
- **Tabs:** project, left-pane and agent-thread tabs use exactly the same pill style and size.
- **Title bar:** round buttons aligned to the spacing values, one icon size (16 px) everywhere.

### Phase 4: Lists in Explorer, Source Control and Quick Open (M)

- 24 px rows with a 6 px-rounded highlight inside the row's padding, not edge to edge.
- Fainter indent guides, stronger only for the hovered folder.
- **Coloured file icons:** change spec 4.7 from monochrome to colour by language (or a tint).
- Source Control status letters and badges as pills drawn from the shared values.

### Phase 5: Agent panel (L)

Taken up as its own plan, after two reference images (spec 14.2: tool cards, running card,
change bar, context chips, prompt toolbar).

- **Readable text:** line length capped at ~75 characters, more line spacing, clear spacing
  between messages.
- **Prompts** in a bubble on the raised surface; **replies** with no background.
- **Tool calls:** compact cards with a status dot, a one-line summary and expandable output; edits
  show a diff preview matching the diff view.
- **Mode switch** (`Manual · Accept edits · Plan · Auto`) becomes a real segmented control,
  styled like the pill track.
- **Prompt box:** raised surface, visible focus ring, send button in the accent colour once
  there's text.

### Phase 6: Terminal and editor (M)

- **Terminal:** 12 px inner padding, softer selection colour, optional bar cursor, cursor fades
  when the pane is unfocused.
- **Editor:** gutter spacing, softer current-line highlight, quieter breadcrumb.
- First check how much of the gpui-kit editor's styling can be changed; note anything it doesn't
  expose as a known limit.

### Phase 7: Status bar (S)

- Left and right clusters with consistent gaps.
- Hover backgrounds on clickable items.
- Possibly slimmer (22 px).
- Vim mode badge in the accent colour, git counts in the status colours.

### Phase 8: Small interactions (M)

- ~80 ms hover fades instead of instant switches.
- One consistent focus ring for keyboard focus.
- Popovers animate in and out.
- Spinners and loading states look the same everywhere.
- All of it respects `animations = false` and macOS Reduce Motion (spec 4.9).

### Phase 9: Light theme and contrast checks (S)

- Comes after theming (spec 4.2, themes as data): the light theme is then a TOML file, and
  every new colour from this plan is a theme token, not a literal.
- Adjust the light theme separately.
- Check every text level / surface pair against WCAG AA contrast.
- Re-take the screenshot set and update the README images.

## Risks

- **GPUI clips content to rectangles** (spec 4.6 works around this). Rounded cards with scrolling
  content need the same trick or a content mask.
- **Shadows and blur cost GPU time.** Check scrolling smoothness after Phase 2.
- **The gpui-kit editor may limit Phase 6.** Fallback: change the kit itself (Apache-2.0).
- **Blur is macOS-only.** Other platforms fall back to a solid colour.

## Order

0 → 1 → 2 → 3 first (biggest visual change for the least effort), then 5 (agent panel), then 4,
6, 7, 8, 9. Roughly 2–3 weeks at the current pace.
