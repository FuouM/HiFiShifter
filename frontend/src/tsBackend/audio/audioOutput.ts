/** Where playback sends its blocks: a clock and layers that fade in and out. */

export interface OutputLayer {
    /** Queues a stereo block to start at `at` seconds of the output's clock. */
    play(left: Float32Array<ArrayBuffer>, right: Float32Array<ArrayBuffer>, at: number): void;
    /** Fades out over `fadeSec` from `at`; nothing of the layer is heard after. */
    end(at: number, fadeSec: number): void;
}

export interface AudioOutput {
    readonly sampleRate: number;
    /** Seconds; advances only while the output runs. */
    now(): number;
    /** How long after `now` a sound is heard. */
    latency(): number;
    /** A layer that fades in over `fadeSec` from `at`. Blocks go to the newest one. */
    layer(at: number, fadeSec: number): OutputLayer;
    /** Must be called from a user action the first time, or browsers keep it silent. */
    resume(): void;
    suspend(): void;
}

/** An `AudioOutput` on the system's default device. */
export function webAudioOutput(context: BaseAudioContext = new AudioContext()): AudioOutput {
    const live = context instanceof AudioContext ? context : null;
    return {
        sampleRate: context.sampleRate,
        now: () => context.currentTime,
        latency: () => live?.outputLatency ?? 0,
        layer(from, fadeSec) {
            const fader = context.createGain();
            fader.connect(context.destination);
            // The value too: rounding can put the event a sample after the first block.
            fader.gain.value = 0;
            fader.gain.setValueAtTime(0, from);
            fader.gain.linearRampToValueAtTime(1, from + fadeSec);
            const playing = new Set<AudioBufferSourceNode>();
            return {
                play(left, right, at) {
                    const buffer = context.createBuffer(2, left.length, context.sampleRate);
                    buffer.copyToChannel(left, 0);
                    buffer.copyToChannel(right, 1);
                    const source = context.createBufferSource();
                    source.buffer = buffer;
                    source.connect(fader);
                    source.onended = () => {
                        playing.delete(source);
                        source.disconnect();
                    };
                    playing.add(source);
                    source.start(at);
                },
                end(at, fade) {
                    // Its own fade-in may still be under way: turn round where that is at `at`.
                    // (`cancelAndHoldAtTime` holds nothing once the fade-in is over.)
                    const level = Math.min(Math.max((at - from) / fadeSec, 0), 1);
                    fader.gain.cancelScheduledValues(Math.max(at, from));
                    if (level < 1) fader.gain.linearRampToValueAtTime(level, Math.max(at, from));
                    else fader.gain.setValueAtTime(1, at);
                    fader.gain.linearRampToValueAtTime(0, Math.max(at, from) + fade);
                    for (const source of playing) source.stop(Math.max(at, from) + fade);
                },
            };
        },
        resume: () => void live?.resume(),
        suspend: () => void live?.suspend(),
    };
}
