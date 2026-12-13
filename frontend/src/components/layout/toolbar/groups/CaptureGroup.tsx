/**
 * Toolbar group (plugin mode only): host audio capture control.
 */
import { CaptureControl } from "../../../../features/capture/CaptureControl";
import { AppToolbarGroup } from "../../../../ui/Toolbar";

export function CaptureGroup() {
    return (
        <AppToolbarGroup>
            <span data-toolbar-control="capture" className="contents">
                <CaptureControl />
            </span>
        </AppToolbarGroup>
    );
}
