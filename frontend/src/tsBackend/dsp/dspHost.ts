/** The stage F hooks of `SessionHost` that run on the DSP Worker. */

import { trackLineage } from "../kernel/exportPlan.ts";
import type { GlueBakePlan, BakedGlueSource } from "../kernel/glue.ts";
import { PathOps, readWholeFile, type HostFs, type HostFsWrite } from "../kernel/host.ts";
import { newId } from "../kernel/ids.ts";
import { ensureProjectEndSec } from "../kernel/takes.ts";
import { readWavInfo } from "../kernel/wavHeader.ts";
import type {
    Clip,
    TimelineState,
    Track,
    UserStretchAlgorithm,
} from "../serde/kernelSchema.gen.ts";
import type { ExportedMix, ExportMixOptions, SessionHost } from "../session/session.ts";
import { EXPORT_CANCELLED, type DspClient, type SourceRef } from "./dspClient.ts";
import { DspError, type MixdownOptions } from "./dspModule.ts";
import { float32Wav } from "./wavWriter.ts";

/** `bake_glue` renders at this rate, whatever the sources have. */
const GLUE_RATE = 44_100;
const PREVIEW_POINTS = 4096;

export interface DspHostOptions {
    fs: HostFs & HostFsWrite;
    client: DspClient;
    /** `hifishifter_temp_dir`: where baked audio goes. */
    tempDir: string;
    /** Gets the reason when a bake fails and the glue goes on without it. */
    onBakeFailed?(error: Error): void;
}

/** The hooks, to spread into a `SessionHost`. */
export function createDspHost(
    options: DspHostOptions,
): Pick<SessionHost, "bakeGlue" | "exportMix"> {
    const { fs, client, tempDir } = options;
    const paths = new PathOps(fs.flavor);

    async function bakeGlue(
        tl: TimelineState,
        plan: GlueBakePlan,
        stretch: UserStretchAlgorithm,
    ): Promise<BakedGlueSource | null> {
        const scene = glueTimeline(tl, plan);
        let mix;
        try {
            const sources = await sourceRefs(fs, paths, scene.clips);
            mix = await client.mixdown(
                scene,
                {
                    sampleRate: GLUE_RATE,
                    startSec: plan.startSec,
                    endSec: plan.endSec,
                    stretch: mixStretch(stretch, scene.clips),
                },
                sources,
            );
        } catch (e) {
            // As in Rust: a failed bake keeps the first clip's source.
            options.onBakeFailed?.(e instanceof Error ? e : new Error(String(e)));
            return null;
        }
        // The new file would replace the edited clips by audio without the edit.
        if (mix.unpitchedClips > 0)
            throw new DspError("the clips have a pitch edit, but their pitch is not analysed yet");
        const path = paths.join(tempDir, `${newId("glue")}.wav`);
        const bytes = float32Wav(mix.samples, GLUE_RATE, 2);
        await fs.writeFileAtomic(path, bytes);
        const info = readWavInfo(bytes, PREVIEW_POINTS);
        return {
            path,
            info: info && {
                sampleRate: info.sample_rate,
                totalFrames: info.total_frames,
                durationSec: info.duration_sec,
                channels: info.channels,
                waveformPreview: info.waveform_preview,
            },
        };
    }

    async function exportMix(tl: TimelineState, o: ExportMixOptions): Promise<ExportedMix> {
        const endSec = Math.max(o.endSec ?? tl.project_sec, o.startSec);
        const scene = await audibleScene(fs, tl, o.startSec, endSec);
        const heard = scene.clips.filter((c) => !c.muted);
        const bytes = await client.exportFile(
            scene,
            {
                sampleRate: o.sampleRate,
                startSec: o.startSec,
                endSec,
                stretch: mixStretch(o.stretch, heard),
            },
            o.output,
            await sourceRefs(fs, paths, heard),
            o,
        );
        if (o.signal?.aborted) throw new DspError(EXPORT_CANCELLED);
        await fs.writeFileAtomic(o.path, bytes);
        return {
            sampleRate: o.sampleRate,
            durationSec: endSec - o.startSec,
            bytesWritten: bytes.length,
        };
    }
    return { bakeGlue, exportMix };
}

/**
 * `tl` with every clip muted that the export would not play: outside the range, on a silent
 * track, or without its file (the kernel's file mix leaves those out as well). So their audio is
 * not loaded, and nothing about them can fail the export.
 */
async function audibleScene(
    fs: HostFs,
    tl: TimelineState,
    startSec: number,
    endSec: number,
): Promise<TimelineState> {
    const audible = audibleTracks(tl.tracks);
    const heard = (c: Clip): boolean => {
        const from = Math.max(c.start_sec, 0);
        return audible.has(c.track_id) && from < endSec && from + c.length_sec > startSec;
    };
    const missing = new Set<string>();
    for (const path of new Set(tl.clips.map((c) => c.source_path)))
        if (path !== null && (await fs.stat(path)) === null) missing.add(path);
    const clips = tl.clips.map((c) =>
        c.source_path !== null && (missing.has(c.source_path) || !heard(c))
            ? { ...c, muted: true }
            : c,
    );
    return { ...tl, clips };
}

/** `compute_track_output_gains`, without the gains: a solo track is heard even when muted. */
function audibleTracks(tracks: readonly Track[]): Set<string> {
    const anySolo = tracks.some((t) => t.solo);
    const audible = tracks.filter((track) => {
        const line = trackLineage(tracks, track);
        return anySolo ? line.some((t) => t.solo) : !line.some((t) => t.muted);
    });
    return new Set(audible.map((t) => t.id));
}

/** The timeline `bake_glue` renders: only the plan's clips, on an audible track at unity. */
function glueTimeline(tl: TimelineState, plan: GlueBakePlan): TimelineState {
    const scene = structuredClone(tl);
    ensureProjectEndSec(scene, plan.endSec);
    scene.clips = scene.clips.filter((c) => plan.clipIds.has(c.id));
    for (const track of scene.tracks) {
        const glued = track.id === plan.trackId;
        track.muted = !glued;
        track.solo = false;
        track.volume = glued ? 1 : 0;
    }
    return scene;
}

/** The module has no SoundTouch, but without a stretched clip the algorithm does not matter. */
function mixStretch(
    algorithm: UserStretchAlgorithm,
    clips: readonly Clip[],
): MixdownOptions["stretch"] {
    if (algorithm === "Linear") return "linear";
    const stretched = clips.some((c) => c.playback_rate !== 1);
    return algorithm === "Soundtouch" && stretched ? "soundtouch" : "signalsmith";
}

async function sourceRefs(
    fs: HostFs,
    paths: PathOps,
    clips: readonly Clip[],
): Promise<SourceRef[]> {
    const ids = new Set(clips.map((c) => c.source_path).filter((p) => p !== null));
    return Promise.all(
        [...ids].map(async (path) => {
            const stat = await fs.stat(path);
            return {
                id: path,
                version: stat === null ? "missing" : `${stat.size}:${stat.mtimeSec}`,
                read: async () => {
                    const bytes = await readWholeFile(fs, path);
                    if (bytes === null) throw new DspError(`can't read ${path}`);
                    return { file: { bytes, extension: paths.extension(path) ?? "" } };
                },
            };
        }),
    );
}
