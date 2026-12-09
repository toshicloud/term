#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    toshi_vt_fuzz::fuzz_encode_paste(data);
});
