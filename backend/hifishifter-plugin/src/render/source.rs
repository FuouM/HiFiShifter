//! Reads source PCM inside the ARA authorized-callback scope; the reader never reaches
//! snapshots or the audio thread.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/source.md

use ara2_bridge::core::AraError;
use ara2_bridge::plugin::HostContentScope;

/// Source PCM and the capture runtime share **one type** (alias, not a second definition).
pub(crate) type SourcePcm = hifishifter_capture::CapturePcm;

/// Content-generation stamp of a source PCM: version + first-plane length + FNV of the first
/// 4096 samples. Keep a single implementation (see the design notes for its two readers).
pub(crate) fn source_content_stamp(pcm: &SourcePcm) -> u64 {
    let mut stamp: u64 = 0xcbf2_9ce4_8422_2325;
    for value in pcm.planes.iter().flat_map(|plane| plane.iter()).take(4096) {
        stamp ^= u64::from(value.to_bits());
        stamp = stamp.wrapping_mul(0x0000_0100_0000_01b3);
    }
    stamp ^= (pcm.planes.first().map(Vec::len).unwrap_or(0) as u64) << 1;
    stamp ^= pcm.version.rotate_left(17);
    stamp
}

/// Returns only after a complete read; any failure releases the reader, no partial audio.
pub(crate) fn read_source_pcm(
    host: &HostContentScope<'_, '_>,
    frames: usize,
    channels: usize,
    sample_rate: u32,
    version: u64,
) -> Result<SourcePcm, AraError> {
    let _startup_span = crate::startup::Span::new("ara.source_read", 0, frames as u64);
    // Any sample rate in 8k..=384k is accepted (downstream resamples; this path is offline).
    // Only 1..=2 channels: internal snapshots are stereo, and multichannel needs a downmix
    // policy (a product decision), so it is rejected explicitly. See the design notes.
    if !(8000..=384_000).contains(&sample_rate)
        || !(1..=2).contains(&channels)
        || frames == 0
        || frames > i64::MAX as usize
    {
        return Err(AraError::Unsupported(
            "ARA requires nonempty mono/stereo sources within 8k..=384kHz; multichannel sources need an explicit downmix policy",
        ));
    }
    let source = host
        .current_audio_source()
        .ok_or(AraError::InvalidState("missing source scope"))?;
    let bytes = frames
        .checked_mul(channels)
        .and_then(|n| n.checked_mul(4))
        .ok_or(AraError::InvalidState("PCM memory size overflow"))?;
    let reservation = hifishifter_plugin_core::budget::global_budget()
        .reserve(bytes)
        .ok_or(AraError::InvalidState("PCM memory budget exceeded"))?;
    let mut reader = host.audio_reader::<f32>(source, channels)?;
    let mut planes = Vec::with_capacity(channels);
    for _ in 0..channels {
        let mut plane = Vec::new();
        plane
            .try_reserve_exact(frames)
            .map_err(|_| AraError::InvalidState("PCM allocation failed"))?;
        plane.resize(frames, 0_f32);
        planes.push(plane);
    }
    for start in (0..frames).step_by(4096) {
        let end = (start + 4096).min(frames);
        let mut buffers = planes
            .iter_mut()
            .map(|plane| &mut plane[start..end])
            .collect::<Vec<_>>();
        reader.read(start as i64, &mut buffers)?;
    }
    if planes.iter().flatten().any(|sample| !sample.is_finite()) {
        return Err(AraError::Peer("host returned nonfinite PCM"));
    }
    Ok(SourcePcm {
        sample_rate,
        planes,
        version,
        // The host authorizes the whole source: all of it counts as captured (empty `covered`).
        covered: Vec::new(),
        _reservation: Some(reservation),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ara2_bridge::core::ApiGeneration;
    use ara2_bridge::plugin::{HostAudioSourceRef, HostClients};
    use std::sync::atomic::Ordering;
    /// The real ARA reader reads a 45 s source in 4096-frame windows; tail block and budget
    /// release do not depend on the old 30 s constant.
    #[test]
    fn long_authorized_source_reads_the_tail_and_releases_its_budget() {
        let frames = 44100 * 45 + 17;
        let samples = (0..frames)
            .map(|n| (n % 17) as f32 / 32.)
            .collect::<Vec<_>>();
        let mut fixture = crate::test_host::HostFixture::new(vec![samples]);
        let host = fixture.instance();
        let clients = unsafe { HostClients::from_raw(&host, ApiGeneration::V2Final) }.unwrap();
        let mut identity = 0_u8;
        let source = unsafe { HostAudioSourceRef::from_raw((&raw mut identity).cast()) }.unwrap();
        let baseline = hifishifter_plugin_core::budget::global_budget().used();
        let pcm = clients
            .with_audio_source_management(source, |scope| {
                read_source_pcm(&scope, frames, 1, 44100, 3)
            })
            .unwrap();
        assert_eq!(pcm.planes[0], fixture.planes[0]);
        assert_eq!(pcm.planes[0].len(), frames);
        assert!(hifishifter_plugin_core::budget::global_budget().used() >= baseline + frames * 4);
        drop(pcm);
        assert_eq!(
            hifishifter_plugin_core::budget::global_budget().used(),
            baseline
        );
        assert_eq!(fixture.created.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.destroyed.load(Ordering::Relaxed), 1);
        assert!(clients
            .with_audio_source_management(source, |scope| read_source_pcm(
                &scope,
                usize::MAX / 4,
                2,
                44100,
                4
            ))
            .is_err());
        assert_eq!(
            fixture.created.load(Ordering::Relaxed),
            1,
            "超预算应在打开host reader之前拒绝"
        );
    }

    /// Reads the full data through the real bridge reader and releases it before the scope returns.
    #[test]
    fn scoped_reader_copies_pcm_and_releases_the_host_reader() {
        let mut fixture = crate::test_host::HostFixture::new(vec![
            vec![0.1, 0.2, 0.3, 0.4],
            vec![0.5, 0.6, 0.7, 0.8],
        ]);
        let host = fixture.instance();
        // SAFETY: the fixture and interface storage outlive the clients and the reader.
        let clients = unsafe { HostClients::from_raw(&host, ApiGeneration::V2Final) }.unwrap();
        let mut identity = 0_u8;
        // SAFETY: the source host ref is only an opaque identity within this scope.
        let source = unsafe { HostAudioSourceRef::from_raw((&raw mut identity).cast()) }.unwrap();
        let pcm = clients
            .with_audio_source_management(source, |scope| read_source_pcm(&scope, 4, 2, 44100, 7))
            .unwrap();
        assert_eq!(
            pcm.planes,
            [vec![0.1, 0.2, 0.3, 0.4], vec![0.5, 0.6, 0.7, 0.8]]
        );
        assert_eq!(pcm.version, 7);
        assert_eq!(fixture.created.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.destroyed.load(Ordering::Relaxed), 1);
    }

    /// A host read failure must neither leak the reader nor return silently zero-filled data.
    #[test]
    fn host_read_failure_drops_the_reader_without_publishing_partial_pcm() {
        let mut fixture = crate::test_host::HostFixture::new(vec![vec![0.1, 0.2]]);
        let host = fixture.instance();
        // SAFETY: the fixture outlives the clients.
        let clients = unsafe { HostClients::from_raw(&host, ApiGeneration::V2Final) }.unwrap();
        let mut identity = 0_u8;
        // SAFETY: the opaque identity lives for the duration of the read.
        let source = unsafe { HostAudioSourceRef::from_raw((&raw mut identity).cast()) }.unwrap();
        assert!(clients
            .with_audio_source_management(source, |scope| read_source_pcm(&scope, 4, 1, 44100, 0))
            .is_err());
        assert_eq!(fixture.created.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.destroyed.load(Ordering::Relaxed), 1);
    }
}
