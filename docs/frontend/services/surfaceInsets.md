# surfaceInsets.ts

Source: `frontend/src/services/surfaceInsets.ts`

Safe-area insets: writes the **real** system-bar heights into CSS custom properties.

## Why CSS `env(safe-area-inset-*)` is not enough

That specification only promises two things: the notch (display cutout) and iOS safe areas. The Android WebView implements it as "reflects only the notch" — the heights of the status bar and navigation bar are **not included**. And Tauri's Android template has called `enableEdgeToEdge()` since 2.4 (and Android 15+ enforces edge-to-edge), so the WebView fills the whole screen and content is drawn right under the status bar.

Adding the two together: `env(safe-area-inset-top)` equals 0 on most Android devices, while the hamburger menu, the drawer's close button and the dialog titles fall exactly on the status bar strip — covered by the system bar, and also **untappable** because the system bar eats the touches. This is not "poor styling", it is an unreachable entry.

So the real values are given by the native side (`WindowInsets`), delivered through the backend profile `viewport.insets`, and written as `--qt-inset-*`; `index.css` then takes the larger of that and `env()` to get `--qt-safe-*`. Each end handles one thing: native provides the system bars, CSS provides the notch.
