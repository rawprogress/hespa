//! `config.toml`: the full config schema (including `[[routes]]`) and `deliver_to`
//! target lists. Whatever parses must render back to the same targets.
#![no_main]

use hespa_proto::{DeliveryTarget, HespaConfig};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = toml::from_str::<HespaConfig>(text);
    if let Ok(targets) = DeliveryTarget::parse_list(text) {
        let again = DeliveryTarget::parse_list(&DeliveryTarget::join(&targets));
        assert_eq!(again.as_ref(), Ok(&targets), "deliver_to round trip changed");
    }
});
