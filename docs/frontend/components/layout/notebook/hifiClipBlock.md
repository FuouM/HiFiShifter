# hifiClipBlock.ts

Source: `frontend/src/components/layout/notebook/hifiClipBlock.ts`

Markdown representation of a HiFiShifter clipboard staging block.

In the body it looks like this:

````
```hifi-clip
id: 7c1e9a4b2d
kind: clips
title: 副歌 A
source: 我的歌
clips: 3
tracks: 1
duration: 4.820
captured: 2026-09-23T10:04:11Z
```
````

## Why a fence instead of custom syntax

A fence is standard Markdown. Any other editor that opens this note shows it as a code block — the content is not lost and does not mess up the document. The payload bytes themselves are stored in the project attachment table (the body holds only a reference), so this representation is very light.

This file is a pure string codec (no DOM, no TipTap) and can be tested directly by vitest; the node extension and the markdown-it render rule both reuse it.
