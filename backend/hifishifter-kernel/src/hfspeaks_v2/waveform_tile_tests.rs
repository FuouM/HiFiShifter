use super::*;

fn fixture() -> HfsPeakFile {
    let mut file = HfsPeakFile::new(1, 4, 5, 12, 34);
    let data = MipmapData {
        channels: 1,
        min: vec![-1.0, -0.5, 0.0, 0.5, 1.0],
        max: vec![1.0, 0.5, 0.0, -0.5, -1.0],
    };
    file.add_mipmap(1, data);
    file
}

#[test]
fn waveform_peak_cache_evicts_by_bytes_and_respects_pins() {
    let mut cache = WaveformPeakCache::new(10);
    let first = std::sync::Arc::new(fixture());
    let second = std::sync::Arc::new(fixture());
    let pinned = first.clone();

    cache.insert("a", first);
    cache.insert("b", second);
    assert!(cache.len() <= 1);

    drop(pinned);
    let third = std::sync::Arc::new(fixture());
    cache.insert("c", third);
    assert!(cache.len() <= 1);
}

#[test]
fn waveform_peak_cache_tracks_weights_and_clear() {
    let mut cache = WaveformPeakCache::new(10);
    let value = std::sync::Arc::new(fixture());
    let weight = value.estimated_byte_size();
    let pinned = value.clone();
    cache.insert("a", value);
    assert!(weight > 0);
    assert_eq!(cache.total_bytes(), weight);
    drop(pinned);
    assert!(cache.total_bytes() > 0);
    cache.clear();
    assert_eq!(cache.total_bytes(), 0);
    assert!(cache.is_empty());
}

#[test]
fn mipmap_data_channel_slices_and_envelope() {
    let data = MipmapData {
        channels: 2,
        // channel-major: [ch0 p0, ch0 p1, ch1 p0, ch1 p1]
        min: vec![-1.0, -0.5, -0.2, 0.0],
        max: vec![1.0, 0.5, 0.2, 0.1],
    };
    assert_eq!(data.len(), 2);
    assert_eq!(data.channel_min(0), &[-1.0, -0.5][..]);
    assert_eq!(data.channel_min(1), &[-0.2, 0.0][..]);
    assert_eq!(data.channel_max(0), &[1.0, 0.5][..]);
    assert_eq!(data.channel_max(1), &[0.2, 0.1][..]);
    assert_eq!(data.data_size(), 4 * 4 * 2);
}

#[test]
fn calculator_accumulates_per_channel() {
    let mut calc = MipmapPeakCalculator::new(44100, 2);
    let mut buffers: Vec<PerChannelPeakBuffer> = vec![PerChannelPeakBuffer::new(2)];
    let mut cb = |level: usize, min: &[f32], max: &[f32]| {
        if level == 0 {
            buffers[0].push(min, max);
        }
    };
    // 2 frames per wave (div=16 is too large to emit, so check the flush output directly).
    // Left decreases, right increases: checks the channel extremes do not bleed together.
    for f in 0..3u32 {
        let l = 0.5 - f as f32 * 0.1;
        let r = -0.5 + f as f32 * 0.1;
        calc.process_frame(&[l, r], &[l, r], &mut cb);
    }
    calc.flush(&mut cb);
    let data = buffers.pop().unwrap().into_mipmap_data();
    assert_eq!(data.channels, 2);
    assert_eq!(data.len(), 1);
    // L: 0.5, 0.4, 0.3 → min 0.3 / max 0.5; R: -0.5, -0.4, -0.3 → min -0.5 / max -0.3.
    assert_eq!(data.channel_min(0), &[0.3][..]);
    assert_eq!(data.channel_max(0), &[0.5][..]);
    assert_eq!(data.channel_min(1), &[-0.5][..]);
    assert_eq!(data.channel_max(1), &[-0.3][..]);
}

#[test]
fn hsp_roundtrip_preserves_per_channel_peaks() {
    // Regression: in v2 the writer wrote one cross-channel extreme set while the reader read
    // `channels` times as much, so a stereo file's disk cache could never be read back. Since
    // v3 writes per channel, save → load must round-trip losslessly.
    let tmp = std::env::temp_dir().join(format!("hfs_stereo_test_{}.hsp", std::process::id()));
    let mut file = HfsPeakFile::new(2, 44100, 4, 100, 200);
    file.add_mipmap(
        1,
        MipmapData {
            channels: 2,
            min: vec![-1.0, -0.3, -0.5, 0.0],
            max: vec![1.0, 0.3, 0.5, 0.1],
        },
    );
    file.save(&tmp).expect("save hsp");

    let loaded = HfsPeakFile::load(&tmp).expect("load hsp");
    let _ = std::fs::remove_file(&tmp);

    // `header` is `#[repr(packed)]`: copy fields out by value before comparing; a direct
    // `assert_eq!(loaded.header.channels, ..)` creates an unaligned reference (E0793, UB).
    let channels = loaded.header.channels;
    assert_eq!(channels, 2);
    assert_eq!(loaded.mipmap_data[0].channels, 2);
    assert_eq!(loaded.mipmap_data[0].len(), 2);
    assert_eq!(loaded.mipmap_data[0].channel_min(0), &[-1.0, -0.3][..]);
    assert_eq!(loaded.mipmap_data[0].channel_min(1), &[-0.5, 0.0][..]);
    assert_eq!(loaded.mipmap_data[0].channel_max(0), &[1.0, 0.3][..]);
    assert_eq!(loaded.mipmap_data[0].channel_max(1), &[0.5, 0.1][..]);
}

#[test]
fn wfpk_v2_layout_carries_channels_and_per_channel_blocks() {
    let mut file = HfsPeakFile::new(2, 48000, 2, 10, 20);
    file.add_mipmap(
        1,
        MipmapData {
            channels: 2,
            min: vec![-1.0, -0.25, -0.5, -0.125],
            max: vec![1.0, 0.25, 0.5, 0.125],
        },
    );
    let bytes = file.to_binary_level(0);

    assert_eq!(&bytes[0..4], b"WFPK");
    assert_eq!(
        u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        WFPK_FORMAT_VERSION
    );
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 48000);
    assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(bytes[20..24].try_into().unwrap()), 0);
    assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 2);

    // ch0_min, ch0_max, ch1_min, ch1_max
    let expect: Vec<Vec<f32>> = vec![
        vec![-1.0, -0.25],
        vec![1.0, 0.25],
        vec![-0.5, -0.125],
        vec![0.5, 0.125],
    ];
    let mut offset = 28;
    for block in &expect {
        for v in block {
            let raw: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
            assert_eq!(f32::from_le_bytes(raw), *v);
            offset += 4;
        }
    }
    assert_eq!(bytes.len(), offset);
}

#[test]
fn compute_mipmap_peaks_wav_is_per_channel() {
    // Write a 2-channel wav: L decreasing, R increasing; checks per-channel peaks do not mix.
    let path = std::env::temp_dir().join(format!("hfs_ch_test_{}.wav", std::process::id()));
    {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for f in 0..512i16 {
            let l = 8000 - (f % 256) * 30;
            let r = -8000 + (f % 256) * 30;
            // hound's write_sample interleaves channels in write order.
            writer.write_sample(l).unwrap();
            writer.write_sample(r).unwrap();
        }
        writer.finalize().unwrap();
    }

    let file = compute_mipmap_peaks(&path).expect("compute peaks");
    let _ = std::fs::remove_file(&path);

    // `header` is `#[repr(packed)]`: copy fields out by value before comparing; a direct
    // `assert_eq!(file.header.channels, ..)` creates an unaligned reference (E0793, UB).
    let channels = file.header.channels;
    assert_eq!(channels, 2);
    let l0 = &file.mipmap_data[0];
    assert_eq!(l0.channels, 2);
    // The L channel max should be positive, the R channel min negative.
    let l_max = l0
        .channel_max(0)
        .iter()
        .fold(f32::NEG_INFINITY, |a, &b| a.max(b));
    let r_min = l0
        .channel_min(1)
        .iter()
        .fold(f32::INFINITY, |a, &b| a.min(b));
    assert!(l_max > 0.2, "L channel max should be positive, got {l_max}");
    assert!(
        r_min < -0.2,
        "R channel min should be negative, got {r_min}"
    );
}
