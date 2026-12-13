# ListRow.tsx

Source: `frontend/src/ui/ListRow.tsx`

List-row primitive — row appearance and selected state for compact lists (file browser / quick search / action log / track header).

## The problem it solves

The audit found that the two states "selected" and "hover" had **three mutually unrecognised encodings** across four lists:

- `color-mix(in oklab, var(--qt-highlight) N%, transparent)`, with N being 10/12/20/25 (file browser, quick search)
- `bg-qt-highlight/20` + `font-medium` (action log)
- `bg-qt-button-hover` **used for both hover and selected** (track header) — so in the track header "selected" and "hover" were visually indistinguishable, hinted only by the opacity of a 4px colour bar

And three row paddings: `py-[3px]`, `py-[4px]`, Radix `py="1"`.

This primitive normalises each of the two states to a single level: hover 10%, selected 22%, with row height and padding taken from tokens. The selected state additionally adds `data-selected` for external styles to hook onto.

## The keyboard cursor is a third state, on another channel

`active` means "which row the keyboard is currently on" (the active row of the roving tabindex), and it is **not** the selected state: there may be 0..N selected, while the cursor is always exactly one. The background channel is already filled by hover/selected/playing, and squeezing in one more level would make them indistinguishable, so the cursor is expressed by a 1px inset accent outline (the border channel) — orthogonal to the background, stackable and each distinguishable.
