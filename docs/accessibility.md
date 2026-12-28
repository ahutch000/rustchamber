# Accessibility

RustChamber targets keyboard-first use, screen-reader discoverability, adjustable contrast,
and reduced motion without a separate accessibility build.

## Screen readers

The UI is built on `egui`/`eframe` with AccessKit compiled in.
When a screen reader connects, RustChamber publishes roles, names, values, and state for its
controls.

| Platform | Screen reader | Bridge |
| --- | --- | --- |
| Windows | Narrator, NVDA, JAWS | UI Automation via AccessKit |
| macOS | VoiceOver | AppKit accessibility tree via AccessKit |
| Linux | Orca | AT-SPI via AccessKit |

Named controls include push buttons, icon-only buttons, tabs, toggles, radio segments,
sliders, combo boxes, menu items, text fields, settings navigation rows, rail items, and
onboarding tiles. The first-run sheet and product tour are modal dialogs with a role and
title, a scrim, focus kept inside while open, and focus restored to the previous control
when they close.
State such as selected tabs, checked toggles, current slider values, and expanded combo
boxes is reported alongside the name.

## High contrast

Enable **Settings → Accessibility → High contrast**, or start the app with
`RCHAMBER_HIGH_CONTRAST=1`.

The high-contrast palette is derived from the active light or dark theme:

- Primary text and body text are opaque and lifted to at least WCAG AAA contrast.
- Muted, faint, disabled, status, link, and diff text tokens have explicit contrast floors.
- Borders, dividers, focus rings, and field edges are opaque with at least 3:1 contrast.
- The focus ring is an opaque, bright stroke drawn outside focused controls.
- Translucent hover, active, selection, tag, soft badge, and diff fills are flattened onto
  the background.
- Glass popovers and tooltips become opaque surfaces, and scrollbars stay visible.

The Accessibility page shows the live contrast ratios for body text, muted text, borders,
and the focus ring.

## Reduced motion

Enable **Settings → Accessibility → Reduced motion** (or the matching control in
Appearance), or start the app with `RCHAMBER_REDUCED_MOTION=1`.

Reduced motion:

- sets the egui animation time to zero and turns off programmatic scroll animation;
- snaps custom motion helpers (`Motion`, `Animated`, popups) to their target state;
- freezes spinners, busy dots, waiting pulses, skeleton shimmer, and activity markers, and
  stops their periodic repaint requests;
- keeps state changes readable without transitions or scale effects.

## Keyboard map

| Action | Keys |
| --- | --- |
| Move focus | `Tab` / `Shift+Tab` |
| Activate focused control | `Enter` or `Space` |
| Move between menu items or settings pages | `↑` / `↓`, `Home` / `End` |
| Activate a focused settings page | `Enter` |
| Close the top overlay or dialog | `Esc` |
| First-run sheet | `Tab` / `Shift+Tab` traps focus; `←` / `→` moves between Welcome tiles; `Enter` or `Space` activates; `Esc` skips on Welcome, goes back on Local/Remote, finishes on Ready |
| Product tour | `←` / `→` changes slides; dots are named buttons with the current slide marked; `Enter` on Continue advances (`Add project` on the last slide); `Esc` skips |
| Replay tour | `Settings → About → Take the tour` or palette `>` search `Replay tour` |
| Command palette | `⌘K` / `Ctrl+K` |
| Settings | `⌘,` / `Ctrl+,` |
| New session | `⌘N` / `Ctrl+N` |
| Toggle sidebar | `⌘B` / `Ctrl+B` |
| Toggle terminal | `⌘J` / `Ctrl+J` |

Global shortcuts can be reviewed and rebound in **Settings → Shortcuts**.
Settings search accepts `↑` / `↓` to pick a result and `Enter` to open it.
The left settings navigation supports `↑` / `↓` / `Home` / `End` when a page row has focus,
and `Enter` opens the focused page.

## Known gaps

- The terminal is a custom-painted canvas. Keyboard input, selection, and scrolling work,
  but individual cells are not exposed as text to screen readers.
- The git commit graph and diff canvases are painted visuals. Their surrounding controls,
  summaries, and file lists are labeled, but the graph nodes themselves are not.
- Extension panels and agent `openui-lang` blocks expose basic roles for standard buttons,
  labels, and inputs; extension-defined visuals, custom widgets, and colors may miss labels
  or contrast targets.
- Chat streaming and background status updates are not announced as live regions.
- First-run checklist rows, probe banners, and the Ready line are named Status/Alert nodes
  whose text updates with backend state. egui 0.37 has no live-region announcement, so the
  updated text is read when focus reaches the row; full confirmation needs a manual Narrator
  or VoiceOver pass.
- Painted product-tour previews are labelled images as a whole; their mock rows are
  decorative and not separate controls.
- Custom brand accents, syntax themes, and terminal ANSI palettes can fall below contrast
  targets even with high contrast enabled.
- Some older custom-painted surfaces (including sidebar rows and command palette results)
  have not been fully audited and may be announced by role or visible text only.
