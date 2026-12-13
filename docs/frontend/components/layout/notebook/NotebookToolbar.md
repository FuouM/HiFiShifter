# NotebookToolbar.tsx

Source: `frontend/src/components/layout/notebook/NotebookToolbar.tsx`

Notebook formatting toolbar + the `/` slash insert menu.

## Two sets of symbols, each with its reason

The Markdown markup-type buttons deliberately use **text glyphs** (B / I / S / `<>` / H1 / • / 1. / { } / ―): the markup is itself text, and the glyph corresponds one-to-one with "what syntax this passage will become".

The **icon-type actions** (link / image / table / timecode / clip reference / stage to the staging area / project info / task list / quote) previously used emoji (🔗 🖼 ▦ ⏱ ✂ 📋 ℹ ☑ ❝) — emoji rendering varies with platform and font (colour glyphs on Windows, another set on macOS), the lightness and size within one row of buttons are uneven, and it clashes with the linear icon language of the other buttons. They have no "syntax self-indication" value, so `@radix-ui/react-icons` is used instead.

All buttons go through `editor.chain()` commands, so in source view (no editor mounted) the toolbar is hidden as a whole — the panel is responsible for that.
