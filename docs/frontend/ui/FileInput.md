# FileInput.tsx

Source: `frontend/src/ui/FileInput.tsx`

A hidden file-selection input.

## Why unification is needed

This repo has four "click a button → pick a file" places: import theme (JSON), import layout (JSON), import vibrato preset (JSON), and insert an image into the notebook. Each of the four hand-wrote an `<input type="file">`, and so each missed or got wrong some part:

- **`value` must be cleared**: the browser fires `change` only when "the value changed". If the user picks `a.json` the first time and the same file again the second time, without clearing it `change` **does not fire again** — showing up as "clicked, nothing happened". One of the four missed this.
- The hiding method was not uniform (`className="hidden"` / `style={{display:"none"}}`), so there was no single place to explain "why it must be hidden yet still stay mounted".
- The values of `accept` and `multiple` were scattered, with no shared default.

## Why a component + an external ref, not a built-in button

The triggers of the four have different shapes: three are ordinary buttons, and the other (layout import) has its trigger in a **menu item** — closing a menu unmounts the menu subtree, and during file selection somebody must receive the `change` event. So the input is rendered by a **resident host** and the trigger only calls `click()` through a ref. The component is responsible only for the input itself; what the trigger looks like is up to the caller.

## Why mobile switches to the native picker

Android WebView **does not** handle `<input type="file">` by itself: it requires the host to implement `WebChromeClient.onShowFileChooser`, and wry 0.57 does not implement it. So on mobile this input does **nothing at all** when tapped (no error, no log), and all four import entries stop working. The native picker (SAF) can only be launched by the backend, so in the mobile form the click is intercepted and goes through `services/mobileFilePicker`, then calls back with the same `File` object — callers do not change a single line.
