# notebookLinkUrl.ts

Source: `frontend/src/components/layout/notebook/notebookLinkUrl.ts`

Normalisation of link addresses (notebook).

## The problem to solve

The user types `www.bilibili.com` into "link address", and this string is stored unchanged into the link mark. It has no protocol, so the browser / WebView treats it as a **relative address** and resolves it against the current page's origin — clicking it goes to `tauri.localhost/www.bilibili.com`. After export to HTML it is broken in the same way (relative to the exported file's location).

## Why the Link extension's `defaultProtocol` is not enough

That option applies only to the **automatic recognition** paths (linkify in pasting and input rules); `setLink` stores the original string given by the caller and adds not one character. So adding the protocol must be done by the writer itself.

## Decision order

First recognise "explicit relative forms" (starting with `/` `#` `?` `.`), then recognise a protocol, and only last guess a bare hostname. The order must not be reversed: the `example.com:` in `example.com:8080` looks like a protocol (`^[a-z][a-z0-9+-]*:`), and recognising protocols first would let it through; but per the RFC a protocol name contains no dot, so "a colon prefix containing a dot" is not a protocol — this distinction is exactly the criterion for the order.
