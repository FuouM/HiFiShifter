//! `process` 的缓冲布局、非法输入与总线协商测试（从 `audio_boundary_tests` 纯搬出）。

use super::*;

/// 用真实接口子对象调用 process，避免测试绕过产品 vtable。
fn run(data: *mut ProcessData) -> TResult {
    let mut processor = Processor::create().unwrap();
    // SAFETY: 本测试持有处理器与 SDK 同布局数据，调用期间缓冲存活。
    unsafe { (AUDIO_VTBL.process)(audio_ptr(&mut *processor), data.cast()) }
}

/// 空实现留下旧音频；写错块长则越界覆盖尾哨兵。
#[test]
fn process_clears_exactly_the_requested_frames() {
    let mut left = [0.75_f32, 0.75, 123.0];
    let mut right = [-0.5_f32, -0.5, 456.0];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let mut data = ProcessData {
        num_samples: 2,
        num_outputs: 1,
        outputs: &raw mut output,
        ..Default::default()
    };
    assert_eq!(run(&raw mut data), K_RESULT_OK);
    assert_eq!(left, [0.0, 0.0, 123.0]);
    assert_eq!(right, [0.0, 0.0, 456.0]);
    assert_eq!(output.silence_flags, 3);
}

/// 非法宿主数据不能被空实现伪报成功。
#[test]
fn process_rejects_invalid_counts_and_missing_bus_storage() {
    assert_eq!(run(std::ptr::null_mut()), K_INVALID_ARGUMENT);
    for data in [
        ProcessData {
            num_samples: -1,
            ..Default::default()
        },
        ProcessData {
            num_outputs: -1,
            ..Default::default()
        },
        ProcessData {
            num_inputs: -1,
            ..Default::default()
        },
        ProcessData {
            num_samples: 1,
            num_outputs: 1,
            ..Default::default()
        },
        ProcessData {
            num_samples: 1,
            num_inputs: 1,
            ..Default::default()
        },
    ] {
        let mut data = data;
        assert_eq!(run(&raw mut data), K_INVALID_ARGUMENT);
    }
}

/// 零帧参数 flush 与无总线合法，不应解引用空地址。
#[test]
fn process_accepts_zero_frame_flush_and_no_output() {
    let mut flush = ProcessData {
        num_outputs: 1,
        ..Default::default()
    };
    assert_eq!(run(&raw mut flush), K_RESULT_OK);
    let mut empty = ProcessData {
        num_samples: 32,
        ..Default::default()
    };
    assert_eq!(run(&raw mut empty), K_RESULT_OK);
}

/// 64 位样本不支持处理，但**不能**让宿主把插件踢出链路：按实际宽度静音、返回 OK，
/// 且绝不按 f32 解引用 f64 平面（那会写出破坏的样本）。
#[test]
fn process_silences_sample64_instead_of_leaving_the_chain() {
    let mut samples = [0.25_f64, 0.5];
    let mut planes = [samples.as_mut_ptr(), samples.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr().cast(),
    };
    let mut data = ProcessData {
        symbolic_sample_size: 1,
        num_samples: 2,
        num_outputs: 1,
        outputs: &raw mut output,
        ..Default::default()
    };
    assert_eq!(run(&raw mut data), K_RESULT_OK);
    assert_eq!(samples, [0.0, 0.0]);
    assert_eq!(output.silence_flags, 3);
}

/// SDK 允许 inactive plane 为 null，但有通道时 plane 数组不能缺失。
#[test]
fn process_skips_inactive_planes_but_rejects_missing_arrays() {
    let mut samples = [1.0_f32, 2.0];
    let mut planes = [samples.as_mut_ptr(), std::ptr::null_mut()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let mut data = ProcessData {
        num_samples: 2,
        num_outputs: 1,
        outputs: &raw mut output,
        ..Default::default()
    };
    assert_eq!(run(&raw mut data), K_RESULT_OK);
    assert_eq!(samples, [0.0, 0.0]);
    assert_eq!(output.silence_flags, 3);
    output.channel_buffers = std::ptr::null_mut();
    data.outputs = &raw mut output;
    assert_eq!(run(&raw mut data), K_INVALID_ARGUMENT);
}

/// 所有输入形状先校验，非法输入不能导致输出缓冲被部分写入。
#[test]
fn process_rejects_invalid_input_before_touching_output() {
    // 三个 plane：下面的用例会声明 3 声道输入（宽总线现在被接受）。
    let mut input_planes = [
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    ];
    for (channels, missing_array, expected) in [
        (-1, false, K_INVALID_ARGUMENT),
        // 单声道是**合法**总线形状（人声轨常见）；此前被拒 ⇒ 宿主静默旁路插件。
        (1, false, K_RESULT_OK),
        (2, true, K_INVALID_ARGUMENT),
        (2, false, K_RESULT_OK),
        (0, true, K_RESULT_OK),
        // 宽于立体声的输入**接受**：拒绝会让宿主把插件踢出插槽（5.1 / 7.1 轨道）。
        // 我们只读前两个声道，其余不参与处理。
        (3, false, K_RESULT_OK),
    ] {
        let mut left = [0.25_f32, 0.5];
        let mut right = [0.75_f32, 1.0];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: channels,
            silence_flags: 0,
            channel_buffers: if missing_array {
                std::ptr::null_mut()
            } else {
                input_planes.as_mut_ptr()
            },
        };
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut data = ProcessData {
            num_samples: 2,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            ..Default::default()
        };
        assert_eq!(run(&raw mut data), expected);
        if expected != K_RESULT_OK {
            assert_eq!(left, [0.25, 0.5]);
            assert_eq!(right, [0.75, 1.0]);
            assert_eq!(output.silence_flags, 0);
        } else {
            assert_eq!(left, [0.0, 0.0]);
            assert_eq!(right, [0.0, 0.0]);
        }
    }
}

/// 未实现多总线或非 stereo 时不能假装完成协商。
#[test]
fn bus_negotiation_rejects_unsupported_arrangements() {
    let mut processor = Processor::create().unwrap();
    let mut stereo = 3_u64;
    let mut mono = 1_u64;
    let mut surround = 0x3F_u64;
    // SAFETY: 真实处理器和布局数组在协商期间存活。
    unsafe {
        let this = audio_ptr(&mut *processor);
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut stereo, 1, &raw mut stereo, 1),
            K_RESULT_OK
        );
        // 单声道入/出、以及单声道入 + 立体声出都接受：人声轨单声道极常见，此前
        // 一律拒绝会让宿主把插件踢出链路。
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut mono, 1, &raw mut mono, 1),
            K_RESULT_OK
        );
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut mono, 1, &raw mut stereo, 1),
            K_RESULT_OK
        );
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut stereo, 0, &raw mut stereo, 1),
            K_RESULT_FALSE
        );
        assert_eq!(
            audio_set_bus_arrangements(this, std::ptr::null_mut(), 1, &raw mut stereo, 1),
            K_INVALID_ARGUMENT
        );
        // `getBusInfo` 必须如实回吐协商后的声道数。此前无条件写死 2 ⇒ 单声道轨道上
        // 宿主按 2 声道组织缓冲，而插件只填/读 1 声道（对宿主撒谎）。最后一次成功
        // 协商是 mono 入 + stereo 出，故输入 1、输出 2。
        let component = (&mut *processor) as *mut Processor as *mut c_void;
        let mut input_info = std::mem::zeroed::<BusInfo>();
        assert_eq!(
            component_get_bus_info(component, 0, 0, 0, &raw mut input_info),
            K_RESULT_OK
        );
        assert_eq!(
            input_info.channel_count, 1,
            "协商为单声道输入 ⇒ 报告 1 声道"
        );
        let mut output_info = std::mem::zeroed::<BusInfo>();
        assert_eq!(
            component_get_bus_info(component, 0, 1, 0, &raw mut output_info),
            K_RESULT_OK
        );
        assert_eq!(
            output_info.channel_count, 2,
            "协商为立体声输出 ⇒ 报告 2 声道"
        );

        // 环绕声**接受**（放在最后，避免影响上面的"最后一次成功协商"断言）：
        // 此前拒绝，而多数宿主在 `kResultFalse` 时把插件**踢出插槽** ——
        // 5.1 / 7.1 轨道上用户看到的是"插件不见了"，没有任何提示。
        // 现在的取舍是"部分工作、留在插槽里"：内部只处理前两个声道
        // （见 `PlaybackSnapshot::copy_block` / `audio_abi::clear_outputs`）。
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut surround, 1, &raw mut surround, 1),
            K_RESULT_OK
        );
    }
}

/// 非法 setup 不能让后续回调使用无效采样率或块尺寸。
#[test]
fn setup_rejects_invalid_rate_block_and_format() {
    let mut processor = Processor::create().unwrap();
    // SAFETY: 真实处理器和 setup POD 在调用期间存活。
    unsafe {
        let this = audio_ptr(&mut *processor);
        assert_eq!(
            audio_setup_processing(this, std::ptr::null_mut()),
            K_INVALID_ARGUMENT
        );
        for (rate, block, format, expected) in [
            (44100.0, 512, 0, K_RESULT_OK),
            (f64::NAN, 512, 0, K_INVALID_ARGUMENT),
            (0.0, 512, 0, K_INVALID_ARGUMENT),
            (44100.0, -1, 0, K_INVALID_ARGUMENT),
            // 非 32-bit 浮点现在**接受**：process 侧按实际宽度静音并留在链路里
            // （见 `silence_unsupported_sample_size`）。此前 `kResultFalse` 会让宿主
            // 把插件整条踢出链路。
            (44100.0, 512, 1, K_RESULT_OK),
            // 96k 现在**接受**（内部按 44.1/48k 出快照，输出线性重采样）—— 此前
            // 返回 `kResultFalse` 会让宿主把插件整条踢出链路。
            (96000.0, 512, 0, K_RESULT_OK),
            (192000.0, 512, 0, K_RESULT_OK),
            // 低于 44.1k 现在也**接受**（接受域与 `render::source` 的 8k 下限对齐）：
            // 内部快照仍按 44.1/48k 出，输出走线性重采样（降采样、有镜像，记警告）。
            // 此前返回 `kResultFalse` 会让宿主把插件整条踢出链路。
            (8000.0, 512, 0, K_RESULT_OK),
            (22050.0, 512, 0, K_RESULT_OK),
            // 超出源读取域的率仍然拒绝：重采样比例会大到没有意义。
            (4000.0, 512, 0, K_RESULT_FALSE),
            (768000.0, 512, 0, K_RESULT_FALSE),
        ] {
            let mut setup = ProcessSetup {
                process_mode: 0,
                symbolic_sample_size: format,
                max_samples_per_block: block,
                sample_rate: rate,
            };
            assert_eq!(audio_setup_processing(this, &raw mut setup), expected);
        }
    }
}
