---
version: alpha
name: HaruIncus
description: One calm, dense control panel for several Incus hosts, on the web and on Android.
omitted:
  - section: motion
    reason: "Only Flutter's own state changes. Pages switch without a transition."
colors:
  console: "#1E1E1E"
  on-console: "#CCCCCC"
  dark:
    primary: "#B4BEFE"
    on-primary: "#1A1C30"
    surface: "#101114"
    surface-container: "#17181C"
    surface-container-highest: "#212329"
    on-surface: "#E6E7EC"
    on-surface-variant: "#A3A6B2"
    outline: "#6A6E7B"
    outline-variant: "#2D2F37"
    error: "#F28B87"
    on-error: "#2A0F0E"
    running: "#6FC48D"
    offline: "#E3B45A"
  light:
    primary: "#4F57B8"
    on-primary: "#FFFFFF"
    surface: "#F7F7F9"
    surface-container: "#FFFFFF"
    surface-container-highest: "#EEEFF3"
    on-surface: "#1A1B21"
    on-surface-variant: "#5B5E6A"
    outline: "#858896"
    outline-variant: "#DEDFE6"
    error: "#B3302E"
    on-error: "#FFFFFF"
    running: "#1D7543"
    offline: "#875800"
typography:
  small:
    fontFamily: Roboto
    fontSize: 12px
    fontWeight: 400
    lineHeight: 1.45
  code:
    fontFamily: JetBrains Mono
    fontSize: 13px
    fontWeight: 400
    fontFeature: '"calt" 0'
  phone:
    title:
      fontFamily: Roboto
      fontSize: 20px
      fontWeight: 600
      lineHeight: 1.25
    heading:
      fontFamily: Roboto
      fontSize: 14px
      fontWeight: 600
      lineHeight: 1.45
    body:
      fontFamily: Roboto
      fontSize: 14px
      fontWeight: 400
      lineHeight: 1.45
    label:
      fontFamily: Roboto
      fontSize: 14px
      fontWeight: 500
      lineHeight: 1.45
    input:
      fontFamily: Roboto
      fontSize: 16px
      fontWeight: 400
      lineHeight: 1.45
  desktop:
    title:
      fontFamily: Roboto
      fontSize: 18px
      fontWeight: 600
      lineHeight: 1.25
    heading:
      fontFamily: Roboto
      fontSize: 13px
      fontWeight: 600
      lineHeight: 1.45
    body:
      fontFamily: Roboto
      fontSize: 13px
      fontWeight: 400
      lineHeight: 1.45
    label:
      fontFamily: Roboto
      fontSize: 13px
      fontWeight: 500
      lineHeight: 1.45
    input:
      fontFamily: Roboto
      fontSize: 13px
      fontWeight: 400
      lineHeight: 1.45
rounded:
  sm: 4px
  md: 6px
  lg: 12px
spacing:
  xs: 4px
  sm: 8px
  md: 12px
  lg: 16px
  xl: 24px
  icon: 20px
  icon-small: 16px
  bar: 6px
  phone:
    margin: 16px
    control: 44px
    row: 48px
  desktop:
    margin: 24px
    control: 32px
    row: 36px
  width:
    wide: 840px
    all-columns: 950px
    dialog: 400px
    dialog-wide: 560px
    page: 720px
    page-wide: 1080px
components:
  page:
    backgroundColor: "{colors.dark.surface}"
    textColor: "{colors.dark.on-surface}"
    typography: "{typography.desktop.body}"
    padding: "{spacing.desktop.margin}"
  card:
    backgroundColor: "{colors.dark.surface-container}"
    textColor: "{colors.dark.on-surface}"
    rounded: "{rounded.md}"
    padding: "{spacing.lg}"
  card-note:
    backgroundColor: "{colors.dark.surface-container}"
    textColor: "{colors.dark.on-surface-variant}"
  row-hover:
    backgroundColor: "{colors.dark.surface-container-highest}"
    textColor: "{colors.dark.on-surface}"
    height: "{spacing.desktop.row}"
  row-hover-note:
    backgroundColor: "{colors.dark.surface-container-highest}"
    textColor: "{colors.dark.on-surface-variant}"
  button-primary:
    backgroundColor: "{colors.dark.primary}"
    textColor: "{colors.dark.on-primary}"
    typography: "{typography.desktop.label}"
    rounded: "{rounded.md}"
    height: "{spacing.desktop.control}"
    padding: "{spacing.md}"
  button-delete:
    backgroundColor: "{colors.dark.error}"
    textColor: "{colors.dark.on-error}"
    rounded: "{rounded.md}"
    height: "{spacing.desktop.control}"
  link:
    backgroundColor: "{colors.dark.surface-container}"
    textColor: "{colors.dark.primary}"
  status-running:
    backgroundColor: "{colors.dark.surface-container}"
    textColor: "{colors.dark.running}"
  status-offline:
    backgroundColor: "{colors.dark.surface-container}"
    textColor: "{colors.dark.offline}"
  status-error:
    backgroundColor: "{colors.dark.surface-container}"
    textColor: "{colors.dark.error}"
  border:
    backgroundColor: "{colors.dark.outline-variant}"
    height: "1px"
  border-control:
    backgroundColor: "{colors.dark.outline}"
    height: "1px"
  page-light:
    backgroundColor: "{colors.light.surface}"
    textColor: "{colors.light.on-surface}"
    typography: "{typography.desktop.body}"
    padding: "{spacing.desktop.margin}"
  card-light:
    backgroundColor: "{colors.light.surface-container}"
    textColor: "{colors.light.on-surface}"
    rounded: "{rounded.md}"
    padding: "{spacing.lg}"
  card-note-light:
    backgroundColor: "{colors.light.surface-container}"
    textColor: "{colors.light.on-surface-variant}"
  row-hover-light:
    backgroundColor: "{colors.light.surface-container-highest}"
    textColor: "{colors.light.on-surface}"
    height: "{spacing.desktop.row}"
  row-hover-note-light:
    backgroundColor: "{colors.light.surface-container-highest}"
    textColor: "{colors.light.on-surface-variant}"
  button-primary-light:
    backgroundColor: "{colors.light.primary}"
    textColor: "{colors.light.on-primary}"
    typography: "{typography.desktop.label}"
    rounded: "{rounded.md}"
    height: "{spacing.desktop.control}"
    padding: "{spacing.md}"
  button-delete-light:
    backgroundColor: "{colors.light.error}"
    textColor: "{colors.light.on-error}"
    rounded: "{rounded.md}"
    height: "{spacing.desktop.control}"
  link-light:
    backgroundColor: "{colors.light.surface-container}"
    textColor: "{colors.light.primary}"
  status-running-light:
    backgroundColor: "{colors.light.surface-container}"
    textColor: "{colors.light.running}"
  status-offline-light:
    backgroundColor: "{colors.light.surface-container}"
    textColor: "{colors.light.offline}"
  status-error-light:
    backgroundColor: "{colors.light.surface-container}"
    textColor: "{colors.light.error}"
  border-light:
    backgroundColor: "{colors.light.outline-variant}"
    height: "1px"
  border-control-light:
    backgroundColor: "{colors.light.outline}"
    height: "1px"
  input:
    backgroundColor: "{colors.dark.surface-container}"
    textColor: "{colors.dark.on-surface}"
    typography: "{typography.desktop.input}"
    rounded: "{rounded.md}"
    height: "{spacing.desktop.control}"
  dialog:
    backgroundColor: "{colors.dark.surface-container}"
    textColor: "{colors.dark.on-surface}"
    rounded: "{rounded.lg}"
    width: "{spacing.width.dialog}"
  usage-bar:
    backgroundColor: "{colors.dark.surface-container-highest}"
    rounded: "{rounded.sm}"
    height: "{spacing.bar}"
  console:
    backgroundColor: "{colors.console}"
    textColor: "{colors.on-console}"
    typography: "{typography.code}"
    rounded: "{rounded.md}"
    padding: "{spacing.md}"
---

# HaruIncus

The tokens above are the source. `frontend/lib/core/tokens.dart` follows them
value for value, and a test compares the two.

## Overview

A control panel for one person who runs containers and virtual machines on a few
hosts, often from a phone. It should feel calm, plain and exact, like the stock
Incus web UI, Proxmox and Grafana, without copying their logos or artwork.

Dense but not cramped: a table shows many instances at once, and every state can
be read without opening anything. Nothing is there for decoration. Dark and light
are equal and follow the system.

## Colors

Neutral greys carry the page. One accent marks what can be done, and three
colours are kept for states.

- **Accent (`primary`, #B4BEFE dark, #4F57B8 light):** lavender. The main action
  of a page, the selected item, graphs and usage bars.
- **Surfaces:** `surface` is behind everything, `surface-container` is cards,
  tables, fields and dialogs, `surface-container-highest` is a hovered or
  selected row and the empty part of a bar.
- **Lines:** `outline-variant` around cards and between rows, `outline` around
  buttons and fields.
- **Text:** `on-surface`, and `on-surface-variant` for what matters less. A
  stopped instance also uses `on-surface-variant`.
- **States:** `running` is running and done. `offline` is offline, an update, a
  needed reboot, and use of 85% or more. `error` is failed, and what deletes
  something.
- **Console:** program output is dark in both themes, like the terminal, whose
  own theme has the same two colours.

The accent is not final. These fit the same greys, and `tokens.dart` switches
between them in one word:

| Accent | Dark | Text on it | Light | Text on it |
|---|---|---|---|---|
| lavender | #B4BEFE | #1A1C30 | #4F57B8 | #FFFFFF |
| blue | #8FBCFF | #0C1D36 | #1D5CB0 | #FFFFFF |
| mono | #E6E7EC | #17181C | #24262E | #FFFFFF |

## Typography

Two families. The interface uses Flutter's own font, Roboto, as in v1. IBM Plex
Sans is proposed and not decided: it would have to be added to the app. JetBrains
Mono, already in the app, is for names, addresses, images, code and logs. The web
build has no generic `monospace` font, so always name JetBrains Mono.

- **title:** a page's or an instance's name. One per page.
- **heading:** a card's title.
- **body:** everything else. **label:** buttons and tabs.
- **input:** what is typed. It is 16 px on a phone, as a phone's browser zooms in
  on less.
- **small:** notes under a name, and axes of a graph.

`desktop` is a wide screen with a mouse, `phone` is everything else.

## Layout

Every gap is one of five steps: `xs` between an icon and its text, `sm` between
buttons, `md` between rows, `lg` inside and between cards, `xl` between sections.

- From 840 px (`width.wide`) there is a sidebar with tables, below it a bottom bar
  with cards.
- `margin` is the page's edge. It goes by the width alone.
- `control` and `row` go by the width and the pointer: a phone on its side can be
  840 px wide, but is still used with a finger, so it keeps the `phone` heights.
- Fields stay within `width.page`, or `width.page-wide` with two columns.
  Tables use the full width.

## Elevation & Depth

Flat. No shadows on cards, dialogs or bars. Depth comes from two surfaces and thin
lines: a card is one step off the page with an `outline-variant` border, and a
dialog has an `outline` border over a dimmed page.

## Shapes

Small corners: `md` for cards, buttons, fields and boxes, `sm` for tags and bars,
`lg` for dialogs and for sheets on a phone. Full circles only for status marks.

## Voice & Content Strategy

- **Tone of voice:** plain and exact, for someone who knows Incus.
- **Capitalization:** sentence case everywhere.
- **Terminology:** host, instance, snapshot, agent, hub, generation. An instance is
  a Container, a VM or OCI, never a server or a machine.
- **Button and action labels:** the verb and, where it is not clear, the thing:
  "Create snapshot", "Update all inputs". The dialog's button repeats the verb of
  its title, never "OK".
- **Empty, loading, and error states:** "No snapshots yet." "Couldn't load hosts:"
  with the reason, and "Try again".
- **Numbers, dates, and units:** "5 min ago" for what is recent, `2026-12-20 12:55`
  for dates, GiB and MiB for sizes, a dash for unknown.

## Components

Components without a suffix are the dark theme, `-light` the light one. Heights are
those of `desktop`; a phone takes `spacing.phone`.

- **Buttons:** one filled button per page or dialog. Others have an `outline`
  border, and in a row of actions none.
- **Status:** always a shape, a colour and a word: a dot for running, a square for
  stopped, a dashed ring for offline, a triangle for an error.
- **Tables:** one line per row, two when a name or state needs a note.
- **Usage bars:** accent on `surface-container-highest`, `offline` from 85%.
- **Graphs:** one accent line per host and one row per host, with the same numbers
  as a table.
- **Dropdowns:** the field stays where it is, and its list opens `xs` below it,
  as wide as the field. It opens above only when there is no room below. The list
  has an `outline` border and rows of `row`; the picked one is accent on
  `surface-container-highest`.
- **Dialogs:** at most `width.dialog`, or `width.dialog-wide` for lists and logs.
  On a phone they are sheets at the bottom.

## Do's and Don'ts

- Do take every colour, gap, corner and text size from the tokens.
- Do show a state with its word and shape, not by colour alone.
- Don't use the state colours for anything but states.
- Don't use the accent for text that can't be pressed.
- Don't add a shadow, a gradient or a third font.
- Don't add a token for one screen. Use the nearest step.
