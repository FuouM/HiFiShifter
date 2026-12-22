# notebookInsert.ts

Source: `frontend/src/components/layout/notebook/notebookInsert.ts`

Inserting content into the notebook body: images, timecodes, Clip references, project information.

Image insertion is the focus here; the three sources (dropped file / pasted bitmap / toolbar file pick) all converge on the same flow:

```
Blob → prepareImage (decode / scale / encode / hash)
     → putAsset (bytes embedded into the project file's attachment table)
     → src = hifi-asset://<id>.<ext>
     → insert image node
```

Bytes are embedded rather than written to a side directory: the project is self-contained, and copying / sharing / packaging it never loses images. The cost is a larger project file; the countermeasures are applied before writing (long-edge scaling + WebP/JPEG re-encoding + content-hash deduplication).
