#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    #[repr(C)]
    struct AEDesc {
        descriptor_type: u32,
        data_handle: *mut c_void,
    }

    const TYPE_APPLICATION_BUNDLE_ID: u32 = 0x6275_6e64; // 'bund'
    const TYPE_WILD_CARD: u32 = 0x2a2a_2a2a; // '****'
    const PROC_NOT_FOUND: i32 = -600;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
        static kAXTrustedCheckOptionPrompt: *const c_void;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    #[link(name = "CoreServices", kind = "framework")]
    extern "C" {
        fn AECreateDesc(
            type_code: u32,
            data_ptr: *const c_void,
            data_size: isize,
            result: *mut AEDesc,
        ) -> i32;
        fn AEDisposeDesc(the_ae_desc: *mut AEDesc) -> i32;
        fn AEDeterminePermissionToAutomateTarget(
            target: *const AEDesc,
            the_ae_event_class: u32,
            the_ae_event_id: u32,
            ask_user_if_needed: bool,
        ) -> i32;
    }

    pub fn probe_accessibility() -> bool {
        unsafe { AXIsProcessTrusted() }
    }

    pub fn request_accessibility() -> bool {
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let dict = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks as *const c_void,
                &kCFTypeDictionaryValueCallBacks as *const c_void,
            );
            let trusted = if dict.is_null() {
                AXIsProcessTrusted()
            } else {
                let res = AXIsProcessTrustedWithOptions(dict);
                CFRelease(dict);
                res
            };
            trusted
        }
    }

    pub fn probe_screen_recording() -> bool {
        unsafe { CGPreflightScreenCaptureAccess() }
    }

    pub fn request_screen_recording() -> bool {
        unsafe { CGRequestScreenCaptureAccess() }
    }

    fn check_automation_bundle(bundle_id: &str, ask_user: bool) -> i32 {
        unsafe {
            let mut desc = AEDesc {
                descriptor_type: 0,
                data_handle: std::ptr::null_mut(),
            };
            let bytes = bundle_id.as_bytes();
            let rc = AECreateDesc(
                TYPE_APPLICATION_BUNDLE_ID,
                bytes.as_ptr() as *const c_void,
                bytes.len() as isize,
                &mut desc,
            );
            if rc != 0 {
                return rc;
            }
            let status = AEDeterminePermissionToAutomateTarget(
                &desc,
                TYPE_WILD_CARD,
                TYPE_WILD_CARD,
                ask_user,
            );
            let _ = AEDisposeDesc(&mut desc);
            status
        }
    }

    pub fn probe_automation() -> bool {
        let st = check_automation_bundle("com.apple.systemevents", false);
        if st == 0 {
            return true;
        }
        if st == PROC_NOT_FOUND {
            return check_automation_bundle("com.apple.finder", false) == 0;
        }
        false
    }

    pub fn request_automation() -> bool {
        let st = check_automation_bundle("com.apple.systemevents", true);
        if st == 0 {
            return true;
        }
        if st == PROC_NOT_FOUND {
            return check_automation_bundle("com.apple.finder", true) == 0;
        }
        false
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn probe_accessibility() -> bool {
        true
    }
    pub fn request_accessibility() -> bool {
        true
    }
    pub fn probe_screen_recording() -> bool {
        true
    }
    pub fn request_screen_recording() -> bool {
        true
    }
    pub fn probe_automation() -> bool {
        true
    }
    pub fn request_automation() -> bool {
        true
    }
}

pub use imp::{
    probe_accessibility, probe_automation, probe_screen_recording, request_accessibility,
    request_automation, request_screen_recording,
};
