/**
 * Port of the transport commands (`commands/playback.rs`) over `SessionHost.player`
 * (`audio/player.ts`).
 */

import type { HostPlayer, Session } from "./session.ts";

type Reply = Record<string, unknown>;

const errorText = (e: unknown): string => (e instanceof Error ? e.message : String(e));
const NO_PLAYER = "audio playback is not available";

function withPlayer(session: Session, run: (player: HostPlayer) => Reply): Reply {
    const { player } = session.host;
    if (player === undefined) return { ok: false, error: NO_PLAYER };
    try {
        return run(player);
    } catch (e) {
        return { ok: false, error: errorText(e) };
    }
}

/**
 * `play_original`: plays on from the player's own position; pressing play twice changes
 * nothing. `start_sec` is where it starts, also after a stop, where the Rust command says 0.
 */
export function playOriginal(session: Session): Reply {
    return withPlayer(session, (player) => {
        const { bpm } = session.timeline;
        if (!(Number.isFinite(bpm) && bpm > 0)) return { ok: false, error: "invalid bpm" };
        const { playing, positionSec } = player.state();
        const reply = { ok: true, playing: "original", start_sec: positionSec };
        if (playing) return { ...reply, noop: true };
        session.timeline.playhead_sec = positionSec;
        player.play();
        return reply;
    });
}

/** `stop_audio`: a pause. The playhead goes to where the sound stopped, if there was any. */
export function stopAudio(session: Session): Reply {
    return withPlayer(session, (player) => {
        const { playing, target, positionSec } = player.state();
        const heard = playing || (target !== null && positionSec > 1e-9);
        if (heard) session.timeline.playhead_sec = positionSec;
        player.stop();
        return { ok: true, stopped_at_sec: heard ? positionSec : null };
    });
}

/** `get_playback_state`. */
export function getPlaybackState(session: Session): Reply {
    const state = session.host.player?.state();
    return {
        ok: true,
        is_playing: state?.playing ?? false,
        waiting_for_render: state?.waiting ?? false,
        target: state?.target ?? null,
        base_sec: 0,
        position_sec: state?.positionSec ?? 0,
        duration_sec: state?.durationSec ?? 0,
    };
}

/** `start_background_render`. */
export function startBackgroundRender(session: Session): Reply {
    return withPlayer(session, (player) => {
        const started = player.prerender();
        return "skipped" in started
            ? { ok: true, skipped: true, reason: "already_active" }
            : { ok: true, ...started };
    });
}

/** `cancel_background_render`. */
export function cancelBackgroundRender(session: Session): Reply {
    return { ok: true, was_active: session.host.player?.cancelPrerender() ?? false };
}
