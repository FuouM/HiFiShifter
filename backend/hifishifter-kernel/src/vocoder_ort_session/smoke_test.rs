//! First-inference smoke test of GPU sessions: probe shapes per role and per-EP timeouts.
//!
//! Design notes: docs/backend/hifishifter-kernel/vocoder_ort_session/smoke_test.md

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use super::disable_coreml;
#[cfg(target_os = "windows")]
use super::disable_directml;
#[cfg(any(
    test,
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use super::OrtSessionRole;
#[cfg(any(
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use ort::session::Session;

/// Mel frame count of the vocoder smoke probe: equal to the production inference length
/// (`CHUNK_MAX_FRAMES_DEFAULT` = 512 frames, about 5.9 s @ hop 512 / 44.1 kHz). The coupling is
/// pinned by `vocoder_smoke_probe_matches_the_render_chunk` in `nsf_hifigan_onnx`; see the docs
/// page for why larger is not safer.
pub(crate) const VOCODER_SMOKE_FRAMES: usize = 512;

/// Mel frame count of the pitch detector (FCPE) smoke probe. FCPE has no production chunk length
/// to align with (it analyses the whole segment) and 4096 frames returned in 3.4 s on an
/// integrated GPU, so the value is kept.
pub(super) const PITCH_SMOKE_FRAMES: usize = 4096;

/// The vocoder probe must be cheaper than the pitch-detection probe. Compile-time assertion.
const _: () = assert!(VOCODER_SMOKE_FRAMES < PITCH_SMOKE_FRAMES);

/// Frame-axis length of the smoke probe (by role). Must satisfy each model's divisibility
/// constraint (HNSEP: `n_frames % 32 == 0`). The whole smoke-helper family is gated to targets
/// with a GPU backend (and `test`, so unit tests pin the convention on any target).
#[cfg(any(
    test,
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(super) fn smoke_probe_frames(role: OrtSessionRole) -> usize {
    match role {
        // 32 frames = one complete segment, the minimum legal length for the model.
        OrtSessionRole::Separator => 32,
        OrtSessionRole::Vocoder => VOCODER_SMOKE_FRAMES,
        OrtSessionRole::PitchDetector => PITCH_SMOKE_FRAMES,
        /*
         * GAME encoder 的 `waveform` 不是 mel 帧数，而是采样点；内部还要做
         * 2048 点 STFT + reflect pad。32/256 个采样点会在 `Pad` 阶段直接失败。
         * 1 秒采样既超过窗口长度，又足以覆盖一次真实推理，且不会让自检
         * 变成对整首歌跑一遍。
         */
        OrtSessionRole::Game => crate::game_onnx::GAME_SAMPLE_RATE as usize,
    }
}

/// Smoke test (first-inference warm-up) timeout. A healthy first inference takes 0.15 to 1.7 s
/// (including DML shader compilation); a timeout means the EP is unusable in this process. It must
/// be far below the freeze a user tolerates (the smoke test is inside the build path). Same GPU
/// smoke family as [`smoke_probe_frames`].
#[cfg(any(
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(super) const SMOKE_TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Per-EP smoke timeout: CoreML's MLProgram first inference includes graph compilation (tens of
/// seconds when healthy, so keep it loose); DirectML/WebGPU take seconds, so hangs are caught fast.
#[cfg(any(
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn smoke_test_timeout(ep_name: &str) -> std::time::Duration {
    if ep_name == "CoreML" {
        std::time::Duration::from_secs(60)
    } else {
        SMOKE_TEST_TIMEOUT
    }
}

/// Runs a minimal inference through a newly created GPU session to verify the EP can really
/// execute (it may register fine yet fail at runtime on WSL2 / Lavapipe / headless systems), so
/// we can fall back to CPU early.
///
/// Same family as [`smoke_probe_frames`]: all call sites are in GPU build branches; targets
/// without a GPU backend do not compile it (avoids dead-code warnings).
#[cfg(any(
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(super) fn smoke_test_gpu_session(
    mut session: Session,
    role: OrtSessionRole,
    ep_name: &str,
    // DirectML device index: timeouts are booked per device (`None` = non-DirectML session).
    dml_device: Option<i32>,
) -> Result<Session, String> {
    // Non-Windows has no DirectML; the placeholder keeps the call signature the same.
    #[cfg(not(target_os = "windows"))]
    let _ = dml_device;
    use ort::value::{Tensor, ValueType};

    // Step logs: if the smoke test hangs (historically it held the global build lock forever),
    // these marks show which step.
    let smoke_started = std::time::Instant::now();
    log::warn!("ort_session[{role:?}]: smoke stage=begin ep={ep_name}");

    // Collect f32 tensor input metadata first so the `session` borrow ends
    // before the session is moved into the helper thread below.
    let mut plans: Vec<(String, Vec<usize>, ort::value::TensorElementType)> = Vec::new();
    for input in session.inputs() {
        let input_name = input.name().to_string();
        let (tensor_ty, shape) = match input.dtype() {
            ValueType::Tensor { ty, shape, .. } => (ty, shape),
            _ => continue,
        };
        /*
         * GAME 的 maskT / maskN 是 Bool。只给 Float32 造探针会让这些输入
         * 缺失，CoreML/WebGPU 自检必然报 `Missing Input: maskN` 并回退 CPU。
         * 自检必须按模型声明的 dtype 造张量，否则“EP 不可用”的结论是假的。
         */
        /*
         * GAME 的 `language` / `radius` 是 Int64 标量或向量。漏掉 Int64 会让
         * 自检缺少真实模型要求的输入，CoreML/WebGPU 被误判为不可用。
         */
        if !matches!(
            *tensor_ty,
            ort::value::TensorElementType::Float32
                | ort::value::TensorElementType::Bool
                | ort::value::TensorElementType::Int64
        ) {
            continue;
        }
        /*
         * 空 shape 是**合法标量**（GAME 的 threshold/radius）。以前这里跳过
         * 零维输入，导致自检缺少模型要求的标量，EP 自检必然失败。
         * 只有形状里真的含 0 才跳过。
         */
        if shape.contains(&0) {
            continue;
        }
        // Replace dynamic dimensions (-1): dim 0 -> 1 (batch), others -> the role's probe length
        // (tiny values collide with the model's fixed intermediate shapes in ORT's buffer reuse).
        let fallback_dim = smoke_probe_frames(role) as i64;
        /*
         * GAME 的 `waveform` 是原始采样轴，其它输入是 10ms 帧轴（`T` / `N`）。
         * 不能把 44.1k 采样长度套到 `maskT` 等帧轴上：那会被自检构造出
         * 44100 帧的巨型跨步张量，既慢又会与模型内部的序列形状错配。
         */
        /*
         * 44.1k / 441 采样一个 10ms 帧，因此只取 1/100 秒的帧轴；
         * `waveform` 是采样轴，保留完整 1 秒。两者差 100 倍，不能共用。
         */
        let game_frame_dim = ((fallback_dim as f64) / 100.0).floor().max(128.0) as i64;
        let test_shape: Vec<usize> = shape
            .iter()
            .enumerate()
            .map(|(i, &d)| {
                if d > 0 {
                    d as usize
                } else if i == 0 {
                    1
                } else {
                    (if role == OrtSessionRole::Game && input_name != "waveform" {
                        game_frame_dim
                    } else {
                        fallback_dim
                    }) as usize
                }
            })
            .collect();
        plans.push((input_name, test_shape, *tensor_ty));
    }
    log::warn!(
        "ort_session[{role:?}]: smoke stage=inputs_planned count={} elapsed_ms={}",
        plans.len(),
        smoke_started.elapsed().as_millis()
    );
    let mut input_pairs: Vec<(String, ort::value::Value)> = Vec::with_capacity(plans.len());
    for (name, test_shape, tensor_ty) in plans {
        let total: usize = test_shape.iter().product::<usize>().max(1);
        // Use a non-zero f0 (440 Hz): an all-zero f0 produces a zero-sized tensor in the Pad
        // "pads" input that crashes ORT's buffer reuse.
        let tensor: ort::value::Value = if tensor_ty == ort::value::TensorElementType::Bool {
            Tensor::from_array((test_shape, vec![true; total].into_boxed_slice()))
                .map_err(|e| format!("smoke test: tensor '{name}' creation failed: {e}"))?
                .into()
        } else if tensor_ty == ort::value::TensorElementType::Int64 {
            // GAME `language` defaults to English id 1; `radius` uses the production default 2.
            let fill = if name == "language" { 1i64 } else { 2i64 };
            Tensor::from_array((test_shape, vec![fill; total].into_boxed_slice()))
                .map_err(|e| format!("smoke test: tensor '{name}' creation failed: {e}"))?
                .into()
        } else {
            let fill = if name == "f0" { 440.0f32 } else { 0.0f32 };
            let data: Vec<f32> = vec![fill; total];
            Tensor::from_array((test_shape, data.into_boxed_slice()))
                .map_err(|e| format!("smoke test: tensor '{name}' creation failed: {e}"))?
                .into()
        };
        input_pairs.push((name, tensor));
    }

    if input_pairs.is_empty() {
        log::warn!("ort_session[{role:?}]: GPU smoke test skipped (no f32 tensor inputs)");
        return Ok(session);
    }

    // CoreML can hang on its first inference (MLProgram compilation is deferred to the first
    // run), and a fresh DML session may hang after a device switch: run the smoke test on a
    // helper thread with a timeout and return an error so the caller falls back. A DirectML
    // timeout also marks DirectML unusable for the process (see disable_directml).
    log::warn!(
        "ort_session[{role:?}]: smoke stage=tensors_ready elapsed_ms={} — spawning inference thread",
        smoke_started.elapsed().as_millis()
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let timeout = smoke_test_timeout(ep_name);
    // NEVER join this thread: the thread sends results and the session through a channel and can
    // end; its exit cleanup (TLS, thread-local allocators, per-thread D3D12 state) can hang, and a
    // join would then hold the global session build lock forever and freeze every build, render
    // and shutdown. The handle is dropped (detached); a hung exit leaks only a useless thread.
    let _run_thread = std::thread::spawn(move || {
        // Scoped so SessionOutputs (which borrow the session) drop before the session moves back.
        let result = {
            let outputs = session.run(input_pairs);
            outputs.map(|_| ())
        };
        let _ = tx.send((result, session));
    });

    match rx.recv_timeout(timeout) {
        Ok((result, session)) => {
            log::warn!(
                "ort_session[{role:?}]: smoke stage=inference_returned elapsed_ms={}",
                smoke_started.elapsed().as_millis()
            );
            match result {
                Ok(_) => {
                    // Success case: info, not error (a working EP is healthy).
                    log::info!("ort_session[{role:?}]: {ep_name} smoke test passed - EP is functional");
                    Ok(session)
                }
                Err(e) => Err(format!(
                    "{ep_name} inference is not functional on this system. The EP registered but compute shader execution failed: {e}. Falling back to CPU."
                )),
            }
        }
        Err(_) => {
            log::error!(
                "ort_session[{role:?}]: smoke stage=timeout elapsed_ms={} (inference did not return within {timeout:?})",
                smoke_started.elapsed().as_millis()
            );
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            disable_coreml(&format!(
                "{ep_name} smoke test exceeded {timeout:?} (first inference hung)"
            ));
            #[cfg(target_os = "windows")]
            if ep_name == "DirectML" {
                // Disable this device only (an integrated GPU must not kill the discrete one).
                disable_directml(
                    dml_device,
                    &format!("DirectML smoke test exceeded {timeout:?} (first inference hung)"),
                );
            }
            Err(format!(
                "{ep_name} smoke test timed out after {timeout:?}. The EP registered but the first inference did not complete. Falling back to WebGPU/CPU."
            ))
        }
    }
}
