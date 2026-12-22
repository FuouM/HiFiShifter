use super::*;
#[repr(C)]
struct Stream {
    vtbl: *const StreamVtbl,
    bytes: Vec<u8>,
    position: usize,
    /// Simulates a host IBStream returning a real read failure (`result < 0, actual == 0`).
    fail_read: bool,
}
unsafe extern "system" fn query(_: *mut c_void, _: *const u8, _: *mut *mut c_void) -> i32 {
    {
        // FFI guard: a panic crossing this host-called entry would abort the host; catch it,
        // return `0` and log (uniform rule for all entries, thread-model.md).
        crate::guard_ffi(0, || 1)
    }
}
unsafe extern "system" fn refs(_: *mut c_void) -> u32 {
    {
        // FFI guard: a panic crossing this host-called entry would abort the host; catch it,
        // return `0` and log (uniform rule for all entries, thread-model.md).
        crate::guard_ffi(0, || 1)
    }
}
unsafe extern "system" fn read(
    ptr: *mut c_void,
    buffer: *mut c_void,
    count: i32,
    actual: *mut i32,
) -> i32 {
    {
        // FFI guard: a panic crossing this host-called entry would abort the host; catch it,
        // return `0` and log (uniform rule for all entries, thread-model.md).
        crate::guard_ffi(0, || {
            let stream = unsafe { &mut *ptr.cast::<Stream>() };
            if stream.fail_read {
                unsafe { *actual = 0 };
                return -1;
            }
            let size = (count as usize)
                .min(3)
                .min(stream.bytes.len() - stream.position);
            unsafe {
                std::ptr::copy_nonoverlapping(
                    stream.bytes.as_ptr().add(stream.position),
                    buffer.cast(),
                    size,
                );
                *actual = size as i32;
            }
            stream.position += size;
            if size == 0 {
                1
            } else {
                0
            }
        })
    }
}
unsafe extern "system" fn write(
    ptr: *mut c_void,
    buffer: *mut c_void,
    count: i32,
    actual: *mut i32,
) -> i32 {
    {
        // FFI guard: a panic crossing this host-called entry would abort the host; catch it,
        // return `0` and log (uniform rule for all entries, thread-model.md).
        crate::guard_ffi(0, || {
            let stream = unsafe { &mut *ptr.cast::<Stream>() };
            let size = (count as usize).min(2);
            stream.bytes.extend_from_slice(unsafe {
                std::slice::from_raw_parts(buffer.cast::<u8>(), size)
            });
            unsafe {
                *actual = size as i32;
            }
            0
        })
    }
}
unsafe extern "system" fn seek(_: *mut c_void, _: i64, _: i32, _: *mut i64) -> i32 {
    {
        // FFI guard: a panic crossing this host-called entry would abort the host; catch it,
        // return `0` and log (uniform rule for all entries, thread-model.md).
        crate::guard_ffi(0, || 1)
    }
}
unsafe extern "system" fn tell(_: *mut c_void, _: *mut i64) -> i32 {
    {
        // FFI guard: a panic crossing this host-called entry would abort the host; catch it,
        // return `0` and log (uniform rule for all entries, thread-model.md).
        crate::guard_ffi(0, || 1)
    }
}
static VTABLE: StreamVtbl = StreamVtbl {
    query,
    add_ref: refs,
    release: refs,
    read,
    write,
    seek,
    tell,
};

#[test]
fn real_stream_callbacks_round_trip_partial_reads_and_writes() {
    let mut stream = Stream {
        vtbl: &VTABLE,
        bytes: Vec::new(),
        position: 0,
        fail_read: false,
    };
    let ptr = (&raw mut stream).cast();
    unsafe {
        write_state(ptr, b"state curves").unwrap();
    }
    assert_eq!(&stream.bytes[..4], &[12, 0, 0, 0]);
    assert_eq!(unsafe { read_state(ptr).unwrap() }, b"state curves");
    stream.bytes = vec![7, 0, 0, 0, b'{'];
    stream.position = 0;
    assert!(unsafe { read_state(ptr) }.is_err());
}

/// `result < 0, actual == 0` is a read failure, not an empty state: restore must report an
/// error instead of silently dropping the project state.
#[test]
fn a_failed_empty_read_is_not_an_empty_state() {
    let mut stream = Stream {
        vtbl: &VTABLE,
        bytes: Vec::new(),
        position: 0,
        fail_read: true,
    };
    let ptr = (&raw mut stream).cast();
    let result = unsafe { read_state(ptr) };
    assert!(result.is_err(), "read failure must surface as an error");
    assert!(
        !matches!(result, Ok(ref bytes) if bytes.is_empty()),
        "an empty Ok would silently drop the component state"
    );

    // Control: an empty stream the host reports as successful (result >= 0) is a legal empty state.
    stream.fail_read = false;
    assert_eq!(unsafe { read_state(ptr).unwrap() }, Vec::<u8>::new());
}
