# notebookExtensions.ts

Source: `frontend/src/components/layout/notebook/notebookExtensions.ts`

Assembly of the notebook's TipTap extensions.

## Why `html: false`

The `html` switch of `tiptap-markdown` decides whether markdown-it lets raw HTML through. It is turned off here, for three reasons:

1. **Predictable**: raw HTML is displayed as text unchanged, so the user immediately sees "this part was not parsed", instead of it being quietly interpreted into a half-finished structure;
2. **Zero XSS surface**: the body goes through no HTML interpretation, and the editor's schema is the only whitelist;
3. **Honest round trips**: unsupported structures stay as they are in source view, and the rich-text view presents only the parts it really understands — the fidelity hint (see `notebookFidelity`) tells the user where things were normalised.

The cost is **tables**: the built-in table serialisation of `tiptap-markdown`, on meeting row-spanning / column-spanning or multi-paragraph cells, degrades into a raw HTML node marker (`[markdownHTMLNode]`), which under html:false means the content disappears. So `NotebookTable` overrides it here, writing any table as a GFM table (multiple paragraphs are joined with `<br>`; row/column span information is discarded and this is stated in the fidelity hint).
