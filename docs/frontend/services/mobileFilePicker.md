# mobileFilePicker.ts

Source: `frontend/src/services/mobileFilePicker.ts`

Mobile "pick a file and read it into memory".

## Why it is needed

`<input type="file">` on Android **does nothing when tapped**: wry 0.57's `RustWebChromeClient` does not implement `onShowFileChooser`, and only the host can launch the system file picker. Desktop is unaffected (`<input>` is handled natively by the browser, zero IPC), so this is a replacement path **specific to the mobile form**.

The three call sites (import appearance theme / import layout / insert an image into the notebook) all want "bytes + file name", exactly the same shape as the `File` an `<input>` gives — so callers need no change at all, and `AppFileInput` simply switches to this path internally.

## Why there is a size limit

It has the shape of "stuffing a whole file into one IPC as a base64 string". If a several-hundred-MB audio file is chosen by mistake, a clear error is far better than letting the WebView OOM on one enormous string.
