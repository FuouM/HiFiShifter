# useNonPassiveWheel.ts

Source: `frontend/src/utils/useNonPassiveWheel.ts`

Non-passive wheel listener.

React 17+ registers `wheel` as a passive listener on the root: `event.preventDefault()` in a synthetic event is a no-op (the browser prints an intervention warning), causing controls that "adjust the value by wheel" to also scroll scrollable containers. Wherever scrolling must be prevented, the native `addEventListener("wheel", ..., { passive: false })` must be used (consistent with the timeline / piano roll approach).

## Why it returns a callback ref rather than a `RefObject`

It once returned an ordinary ref object and read `ref.current` in `useEffect(..., [])` to attach the listener. That path **works only for unconditionally mounted elements**: for a conditionally mounted control (such as the inline input of the Tempo Map that appears only on double-click) the element does not yet exist when the effect runs, `ref.current` is null, and the effect never re-runs — the listener is never attached; the caller has often already removed React's `onWheel` by then, so the wheel does **nothing at all**.

A callback ref treats "the element appearing" itself as the mount moment: attach as soon as it appears, detach as soon as it is removed, regardless of when the element appears. The mounting logic is extracted into a pure factory `createWheelAttacher`, so it can be tested directly (see the same-named test).

## The handler receives the **native** `WheelEvent`, not a React synthetic event

This was once wrongly written in the types (declared as `ReactWheelEvent`), so callers took `e.nativeEvent` as for a synthetic event — and the native event does not have that property, yielding `undefined`, which then threw when handed to a function that reads `ctrlKey`. The parameter editor's smoothness slider therefore had **no working wheel at all**: the handler blew up on the first line, and the later dispatch never executed. The type now honestly declares a native event, and misuse becomes a compile error directly.
