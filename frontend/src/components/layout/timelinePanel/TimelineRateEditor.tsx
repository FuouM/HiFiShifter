/**
 * 右键播放速率角标 → 高级编辑（倍率 + BPM 换算，批量应用）。
 */
import type { ComponentProps } from "react";
import type { ClipInfo } from "../../../features/session/sessionTypes";
import { ClipRateEditorDialog } from "../timeline/ClipRateEditorDialog";

type DialogProps = ComponentProps<typeof ClipRateEditorDialog>;

export function TimelineRateEditor({
    clipId,
    position,
    session,
    selectedClipIds,
    formatCtx,
    commitRate,
    onClose,
}: {
    clipId: string | null;
    position: DialogProps["position"];
    session: { clips: ClipInfo[]; tempoMap: DialogProps["tempoMap"]; bpm: number };
    selectedClipIds: readonly string[];
    formatCtx: DialogProps["formatCtx"];
    commitRate: (
        clipId: string,
        timing: { rate?: number; durationSec?: number; autoLength?: boolean },
    ) => void;
    onClose: () => void;
}) {
    return (
        <ClipRateEditorDialog
            open={clipId != null && position != null}
            clip={clipId ? (session.clips.find((entry) => entry.id === clipId) ?? null) : null}
            tempoMap={session.tempoMap}
            position={position}
            projectBpm={session.bpm}
            targetCount={
                clipId != null && selectedClipIds.includes(clipId) ? selectedClipIds.length : 1
            }
            formatCtx={formatCtx}
            onApply={(rate, adjustLength, durationSec) => {
                if (clipId == null) return;
                commitRate(clipId, {
                    rate,
                    durationSec: durationSec ?? undefined,
                    autoLength: adjustLength,
                });
            }}
            onOpenChange={(open) => {
                if (!open) onClose();
            }}
        />
    );
}
