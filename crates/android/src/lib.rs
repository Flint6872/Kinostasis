#![cfg(target_os = "android")]

#[no_mangle]
pub extern "C" fn android_main(_app: *mut std::ffi::c_void) {
    // gpui-mobile entry point
}
