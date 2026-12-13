# notebookLink.ts

Source: `frontend/src/components/layout/notebook/nodes/notebookLink.ts`

The `link` mark (notebook version).

The built-in link serialiser of tiptap-markdown writes `[text](href "title")` directly and does no escaping of href: an address with spaces or parentheses (`a b`, `a)b`) produces Markdown that cannot be parsed back, and the link mark is silently lost on the next load. Here its `markdown` storage is overridden (tiptap-markdown's `getMarkdownSpec` overrides the built-in spec with the extension's own storage, so its source does not need to be touched).

When the target contains spaces / parentheses / backslashes / angle brackets, it is wrapped in a pair of angle brackets `<...>` per CommonMark: inside an angle-bracket destination, spaces and unbalanced parentheses are legal characters; the inner `\`, `<`, `>` are escaped with a backslash, and newlines are percent-encoded as a fallback (a bare newline is not allowed in a destination). Other addresses are written out unchanged, introducing no needless encoding.
