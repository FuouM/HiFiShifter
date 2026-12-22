# AppRootErrorBoundary.tsx

Source: `frontend/src/components/AppRootErrorBoundary.tsx`

Root-level error boundary — catches exceptions thrown outside the panel subtrees.

## Why it must exist

The app previously had **no root-level ErrorBoundary** (the comments in `App.tsx` and `NotebookErrorBoundary.tsx` each admit this). The dock layer wraps every panel in a `PanelErrorBoundary`, so a single panel crash does not take others down. But render-time exceptions **outside the panels** (while building menu items, while normalizing the dock layout, inside any contribution-point callback) bubble all the way up to the React root, unmount the whole tree, and leave a blank window. The user only sees "the app won't open", with no clue.

## Why it sits inside the Providers and outside App

The boundary needs the theme and the language (UI text, colors), so it must be inside `I18nProvider` / `AppThemeProvider`. But it must wrap the whole `App`, so it is outside `App`.

## Why a class component is required

React only offers `componentDidCatch` / `getDerivedStateFromError` on class components; function components cannot catch render exceptions of their subtree, so this has to be a class.
