#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    scarlett_contract_fuzz::fuzz_js_date(data);
});
