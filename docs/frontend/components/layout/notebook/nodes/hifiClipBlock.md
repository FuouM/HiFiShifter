# hifiClipBlock.ts

Source: `frontend/src/components/layout/notebook/nodes/hifiClipBlock.ts`

The `hifiClipBlock` node: a staging block for a HiFiShifter clipboard payload.

## Design points

The node stores only **one piece of Markdown fence body text** (attr `body`), rather than splitting kind/title/clips/... into a dozen attributes. Three benefits:

1. **Round trips are absolutely lossless**: serialising just writes `body` back into the fence unchanged, with no per-field re-layout; fields added in the future (for example a payload version) will not be eaten by old code.
2. **Single source of truth**: `body` is exactly the text the user can see in source view and edit directly, so "attribute and text disagree" cannot happen.
3. **Isomorphic HTML representation**: `renderHTML` produces `<div data-hifi-clip="<body>">`, and the markdown-it fence render rule produces the same div — so the two paths "Markdown → HTML → ProseMirror" and "ProseMirror → HTML → parse again" are completely identical, and no extra DOM transform hook is needed.

## The NodeView is required, not a nicety

`renderHTML` produces only **an empty div** (the body is entirely in the `data-hifi-clip` attribute), and this node is an `atom: true` leaf — without a NodeView, the body clearly contains a staged payload but the user sees a blank area. So `addNodeView` is the only way to make this node "exist visibly"; see `HifiClipNodeView`.
