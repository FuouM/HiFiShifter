/**
 * Bottom-right triangle marking "this button also has a context menu".
 * Shape, position and opacity are defined once (`.app-icon-button__caret` in
 * `styles/app-layer.css`), so icon buttons and text option buttons share one marker.
 */
export function MenuCaret() {
    return (
        <span data-hs-menu-caret="1" aria-hidden="true" className="app-icon-button__caret">
            <svg width="6" height="6" viewBox="0 0 6 6" fill="none">
                <path d="M0 6L6 0V6Z" fill="currentColor" />
            </svg>
        </span>
    );
}
