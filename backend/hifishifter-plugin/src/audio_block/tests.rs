use super::*;

/// Uses the left and right planes as both input and output: the VEGAS in-place shape.
fn in_place_block<'a>(
    left: &'a mut [f32],
    right: &'a mut [f32],
    output_pointers: &'a mut [*mut f32; 2],
    silence: &'a mut u64,
) -> AudioBlock<'a> {
    output_pointers[0] = left.as_mut_ptr();
    output_pointers[1] = right.as_mut_ptr();
    let input_pointers = output_pointers as *const *mut f32;
    AudioBlock {
        frames: left.len(),
        mode: 0,
        // SAFETY: the pointer array is valid within this test and each plane has `frames` frames.
        input: unsafe { InputBus::new(input_pointers, 2) },
        output: OutputBus::new(output_pointers, silence),
        in_place: true,
    }
}

/// Aliased planes must not be poisoned by the audit sentinel (unit regression of the VEGAS
/// +inf dB case: pass-through never rewrites when `source == target`, so NaN would return to
/// the host).
#[test]
fn poison_outputs_skips_planes_that_alias_input() {
    let mut left = [0.25_f32, -0.5];
    let mut right = [0.75_f32, 0.125];
    let mut pointers = [std::ptr::null_mut(); 2];
    let mut silence = 0_u64;
    {
        let mut block = in_place_block(&mut left, &mut right, &mut pointers, &mut silence);
        assert_eq!(block.poison_outputs(), 2, "两个平面都是别名，必须全部跳过");
        assert_eq!(block.count_unwritten().unwritten, 0);
        assert_eq!(block.count_unwritten().aliased, 2);
    }
    assert_eq!(left, [0.25, -0.5], "输入样本必须逐位不变");
    assert_eq!(right, [0.75, 0.125]);
    assert!(left
        .iter()
        .chain(right.iter())
        .all(|sample| sample.is_finite()));
}

/// Non-aliased output must still be audited (the counter-example of the previous test: alias
/// safety must not degrade into an audit that does nothing).
#[test]
fn poison_outputs_still_marks_unwritten_non_aliased_planes() {
    let input_left = [0.1_f32, 0.2, 0.3];
    let input_right = [0.4_f32, 0.5, 0.6];
    let mut input_pointers = [
        input_left.as_ptr() as *mut f32,
        input_right.as_ptr() as *mut f32,
    ];
    let mut output_left = [9.0_f32; 3];
    let mut output_right = [9.0_f32; 3];
    let mut output_pointers = [output_left.as_mut_ptr(), output_right.as_mut_ptr()];
    let mut silence = 0_u64;
    let mut block = AudioBlock {
        frames: 3,
        mode: 0,
        // SAFETY: the input planes are valid while the block lives, 3 frames each.
        input: unsafe { InputBus::new(input_pointers.as_mut_ptr(), 2) },
        output: OutputBus::new(&mut output_pointers, &mut silence),
        in_place: false,
    };
    assert_eq!(block.poison_outputs(), 0);
    let audit = block.count_unwritten();
    assert_eq!(audit.channels, 2);
    assert_eq!(audit.aliased, 0);
    assert_eq!(audit.unwritten, 6, "两声道各 3 帧都还没写");
    assert_eq!(block.sanitize_non_finite_outputs(), 6);
    assert_eq!(block.count_unwritten().unwritten, 0, "清洗之后不得再有 NaN");
    assert_eq!(output_left, [0.0; 3]);
    assert_eq!(output_right, [0.0; 3]);
}

/// Partial aliasing: only overlapping planes are skipped, the rest are pre-filled as usual.
#[test]
fn poison_outputs_only_skips_the_overlapping_plane() {
    let mut shared = [0.1_f32, 0.2];
    let mut separate = [9.0_f32, 9.0];
    let mut input_pointers = [shared.as_mut_ptr(), std::ptr::null_mut()];
    let mut output_pointers = [shared.as_mut_ptr(), separate.as_mut_ptr()];
    let mut silence = 0_u64;
    {
        let mut block = AudioBlock {
            frames: 2,
            mode: 0,
            // SAFETY: the first input plane has 2 valid frames; the second is null (inactive).
            input: unsafe { InputBus::new(input_pointers.as_mut_ptr(), 2) },
            output: OutputBus::new(&mut output_pointers, &mut silence),
            in_place: false,
        };
        assert_eq!(block.poison_outputs(), 1);
        assert_eq!(shared, [0.1, 0.2], "共享平面必须保持原样");
        assert_eq!(block.count_unwritten().aliased, 1);
        assert_eq!(block.count_unwritten().unwritten, 2, "只有非别名平面被预填");
    }
    assert!(
        separate.iter().all(|sample| sample.is_nan()),
        "非别名平面必须仍被预填成哨兵"
    );
}
