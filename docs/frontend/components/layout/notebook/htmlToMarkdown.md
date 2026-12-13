# htmlToMarkdown.ts

Source: `frontend/src/components/layout/notebook/htmlToMarkdown.ts`

Pasted rich text → Markdown.

The requirement is: "when the clipboard holds rich text, pasting must convert it correctly into suitable Markdown". The implementation has two steps:

1. **DOMPurify sanitising**: HTML copied from Word / web pages / email is mixed with `<script>`, `onclick`, `style` and even `javascript:` links. Turndown drops some of these itself, but "sanitising" should be an explicit step with a single responsibility, not something that depends on side effects of the converter.
2. **Turndown conversion**: HTML → Markdown. Tables, task lists and code blocks are filled in by `turndown-plugin-gfm` (GFM tables are a high-frequency scenario in this app: pasting a parameter comparison table from a document).

The result is then handed to TipTap to parse and store, so what finally lands in the body is always canonical Markdown.
